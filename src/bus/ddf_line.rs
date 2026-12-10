//! Per-line bitplane DDF sequencer tracking: walks the
//! [`crate::chipset::ddf_sequencer`] flop model once per scanline and serves
//! the resulting fetch table to the slot arbiter and the DMA capture loop.
//!
//! The walked table replaces the value-range window logic for FMODE=0
//! fetches: missed or invalid DDFSTRT/DDFSTOP comparators, stop drains
//! through the final fetch unit, and runs carried across line boundaries all
//! fall out of the flop walk. Wide-FMODE (AGA quantum > 1) fetches keep the
//! value-window plan: vAmiga, the flop model's hardware-verified source, only
//! gained an AGA setup in 5.0, so the flop walk has never been transcribed
//! for it.

use super::*;
use crate::chipset::ddf_sequencer::{self as seq, DdfSignal, DdfState};

/// Widest line the fetch table covers (PAL 227, NTSC long 228).
pub(super) const DDF_SEQ_MAX_LINE_CCKS: usize = 232;

/// Colour clocks between a DDFSTRT/DDFSTOP write slot and the clock where the
/// new value reaches the comparators (vAmiga's `DMA_CYCLES(4)` poke delay).
/// The wide-FMODE value-window path shares it so both fetch models classify a
/// mid-line DDF rewrite against the same effect clock.
pub(super) const DDF_WRITE_COMMIT_CCK: u16 = 4;
const DDF_SEQ_SLOT_PLANE_MASK: u16 = 0x000F;
const DDF_SEQ_SLOT_MODULO: u16 = 0x0010;
const DDF_SEQ_SLOT_WORD_SHIFT: u32 = 5;
const DDF_TRACE_STRT: u8 = 1;
const DDF_TRACE_STOP: u8 = 2;
const DDF_TRACE_STOP2: u8 = 4;

/// A register write or vertical display transition reaching the DDF
/// sequencer during the current line, at the clock where it takes effect.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct DdfSeqWrite {
    pub effect_cck: u16,
    pub kind: DdfSeqWriteKind,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub(super) enum DdfSeqWriteKind {
    Ddfstrt(u16),
    Ddfstop(u16),
    Bplcon0(u16),
    BmapenSet,
    BmapenClr,
    VerticalOpen(bool),
}

/// Complete input identity for a scanline with no mid-line sequencer writes.
///
/// The carried flop state is part of the key: lines only share a plan once
/// the sequencer itself has reached the same state, including unusual runs
/// carried through horizontal blanking. Vertical-window changes are folded
/// into `state.bpv`, so entering or leaving the display cannot reuse an
/// interior line by accident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DdfSeqStaticKey {
    state: DdfState,
    line_ccks: u16,
    ddfstrt: u16,
    ddfstop: u16,
    hard_stop: u16,
    aga: bool,
    ecs: bool,
}

/// One line's walked bitplane fetch table.
#[derive(Clone)]
pub(super) struct DdfSeqLine {
    pub vpos: u32,
    static_key: Option<DdfSeqStaticKey>,
    /// Plane index + 1 fetching at each colour clock; 0 = no bitplane slot.
    pub plane_at: [u8; DDF_SEQ_MAX_LINE_CCKS],
    /// The plane's modulo applies after the fetch at this colour clock
    /// (final-unit slot).
    pub modulo_at: [bool; DDF_SEQ_MAX_LINE_CCKS],
    /// Words each plane fetches over the whole line.
    pub words_per_plane: [u16; 8],
    /// Highest per-plane word count (the capture row width).
    pub words_per_row: u16,
    /// DMA plane count implied by the table (highest plane with a slot).
    pub dma_planes: u8,
    /// The fetching plane's word ordinal at each slot colour clock (holes
    /// keep their position when DMA enables mid-line: the ordinal counts
    /// table slots, and unfetched earlier slots stay zero words).
    pub word_idx_at: [u16; DDF_SEQ_MAX_LINE_CCKS],
    /// Comparator strobes at each colour clock (start, programmable stop,
    /// hard stop). Kept beside the fetch plan because mid-line DDF writes
    /// use the same delayed-signal reconstruction.
    event_at: [u8; DDF_SEQ_MAX_LINE_CCKS],
    /// First fetch colour clock of the line, if any.
    pub first_fetch_cck: Option<u16>,
    /// Start of the first run that supplies data. Its leading unfetched
    /// slots still occupy word positions in the row. `None`
    /// when the line began inside a run carried across the line wrap: the
    /// continuation tail is not a comparator-anchored origin (its unit
    /// counter carries over mid-word), so the renderer keeps the register
    /// view for such lines.
    pub run_origin_cck: Option<u16>,
    /// Sequencer state after the line's walk (becomes the next line's
    /// initial state).
    pub end_state: DdfState,
}

impl DdfSeqLine {
    fn empty(vpos: u32, state: DdfState, static_key: Option<DdfSeqStaticKey>) -> Self {
        Self {
            vpos,
            static_key,
            plane_at: [0; DDF_SEQ_MAX_LINE_CCKS],
            modulo_at: [false; DDF_SEQ_MAX_LINE_CCKS],
            words_per_plane: [0; 8],
            words_per_row: 0,
            dma_planes: 0,
            word_idx_at: [0; DDF_SEQ_MAX_LINE_CCKS],
            event_at: [0; DDF_SEQ_MAX_LINE_CCKS],
            first_fetch_cck: None,
            run_origin_cck: None,
            end_state: state,
        }
    }

    fn record_fetch(&mut self, fetch: seq::DdfFetch, carried: bool) {
        let idx = usize::from(fetch.cck);
        if idx >= DDF_SEQ_MAX_LINE_CCKS {
            return;
        }
        let plane = usize::from(fetch.plane).min(7);
        self.plane_at[idx] = fetch.plane + 1;
        self.modulo_at[idx] = fetch.apply_modulo;
        let word_idx = if let Some(key) = self.static_key.filter(|_| carried) {
            // Static continuation rows keep the register-based layout. The
            // wrapped tail has no display origin on this line.
            let words_per_unit = if bitplane_shres(key.state.bplcon0) {
                4
            } else if bitplane_hires(key.state.bplcon0) {
                2
            } else {
                1
            };
            fetch.unit_ord * words_per_unit + u16::from(fetch.counter) / (8 / words_per_unit)
        } else {
            // A resolution change within a word interval can schedule the
            // same plane twice. Preserve both words in transfer order.
            fetch.word_idx.max(self.words_per_plane[plane])
        };
        self.word_idx_at[idx] = word_idx;
        self.words_per_plane[plane] = self.words_per_plane[plane].max(word_idx + 1);
        if self.first_fetch_cck.is_none() {
            self.first_fetch_cck = Some(fetch.cck);
            if !carried {
                self.run_origin_cck = Some(fetch.origin_cck);
            }
        }
    }

    fn finish(&mut self, state: DdfState) {
        self.end_state = state;
        self.words_per_row = self.words_per_plane.iter().copied().max().unwrap_or(0);
        self.dma_planes = self.plane_at.iter().copied().max().unwrap_or(0);
    }
}

/// Read-mostly projection of `DdfSeqLine` for the per-colour-clock paths.
///
/// A packed slot holds the plane number plus one in bits 0..3, the modulo
/// flag in bit 4, and the word index above it. The line walk bounds the word
/// index far below the remaining eleven bits. `valid` is published last so a
/// reader never observes a partially refreshed projection.
pub(super) struct DdfSeqHotLine {
    valid: std::cell::Cell<bool>,
    vpos: std::cell::Cell<u32>,
    slot_at: [std::cell::Cell<u16>; DDF_SEQ_MAX_LINE_CCKS],
    event_at: [std::cell::Cell<u8>; DDF_SEQ_MAX_LINE_CCKS],
    words_per_row: std::cell::Cell<u16>,
    dma_planes: std::cell::Cell<u8>,
    run_origin_cck: std::cell::Cell<Option<u16>>,
    /// Identity of the slot array currently stored in `slot_at`. A line
    /// rollover invalidates the vpos but deliberately retains this identity,
    /// allowing an identical static plan to publish the new line without
    /// rewriting all 232 cells.
    static_key: std::cell::Cell<Option<DdfSeqStaticKey>>,
}

impl DdfSeqHotLine {
    pub(super) fn new() -> Self {
        Self {
            valid: std::cell::Cell::new(false),
            vpos: std::cell::Cell::new(0),
            slot_at: std::array::from_fn(|_| std::cell::Cell::new(0)),
            event_at: std::array::from_fn(|_| std::cell::Cell::new(0)),
            words_per_row: std::cell::Cell::new(0),
            dma_planes: std::cell::Cell::new(0),
            run_origin_cck: std::cell::Cell::new(None),
            static_key: std::cell::Cell::new(None),
        }
    }

    fn is_current(&self, vpos: u32) -> bool {
        self.valid.get() && self.vpos.get() == vpos
    }

    fn refresh(&self, line: &DdfSeqLine) {
        self.valid.set(false);
        let slots_unchanged = line.static_key.is_some() && self.static_key.get() == line.static_key;
        if !slots_unchanged {
            for (cck, slot) in self.slot_at.iter().enumerate() {
                let mut packed = u16::from(line.plane_at[cck]);
                if line.modulo_at[cck] {
                    packed |= DDF_SEQ_SLOT_MODULO;
                }
                packed |= line.word_idx_at[cck] << DDF_SEQ_SLOT_WORD_SHIFT;
                slot.set(packed);
                self.event_at[cck].set(line.event_at[cck]);
            }
        }
        self.words_per_row.set(line.words_per_row);
        self.dma_planes.set(line.dma_planes);
        self.run_origin_cck.set(line.run_origin_cck);
        self.static_key.set(line.static_key);
        self.vpos.set(line.vpos);
        self.valid.set(true);
    }

    fn invalidate(&self) {
        self.valid.set(false);
    }
}

impl Default for DdfSeqHotLine {
    fn default() -> Self {
        Self::new()
    }
}

impl Bus {
    /// Whether the flop-walked fetch table drives bitplane DMA for the
    /// current display settings (FMODE=0-style single-word fetches).
    pub(super) fn ddf_seq_active(&self) -> bool {
        crate::chipset::agnus::bitplane_fetch_quantum(self.agnus.fmode()) == 1
    }

    fn ddf_seq_ecs_rules(&self) -> bool {
        !matches!(self.agnus.revision(), AgnusRevision::Ocs)
    }

    /// The DDF comparator strobe positions for one register over the line,
    /// honouring mid-line rewrites: within each written-value's reign, the
    /// comparator fires if its position falls inside that span. The edge
    /// semantics mirror vAmiga's sequencer pokes: a rewritten value only
    /// fires strictly after its commit colour clock, and an old DDFSTOP
    /// value still fires ON the commit clock (`invalidate(posh + 1)`) while
    /// an old DDFSTRT does not (`invalidate(posh)`).
    fn comparator_strobes(
        line_start_value: u16,
        writes: &[(u16, u16)],
        line_ccks: u16,
        old_fires_on_commit_cck: bool,
        out: &mut Vec<u16>,
    ) {
        let mut active = line_start_value;
        let mut span_start = 0u16;
        for &(effect_cck, value) in writes {
            let span_end = if old_fires_on_commit_cck {
                effect_cck.saturating_add(1)
            } else {
                effect_cck
            }
            .min(line_ccks);
            if active >= span_start && active < span_end {
                out.push(active);
            }
            span_start = span_start.max(effect_cck.saturating_add(1));
            active = value;
        }
        if active >= span_start && active < line_ccks {
            out.push(active);
        }
    }

    /// Build (or rebuild) the fetch table for the current line from the
    /// carried sequencer state and this line's register-write log.
    pub(super) fn ddf_seq_build_line(&self) -> DdfSeqLine {
        let vpos = self.agnus.vpos;
        let line_ccks = self.agnus.current_line_cck() as u16;
        let revision = self.agnus.revision();
        let mask = crate::chipset::agnus::ddf_register_mask(revision);

        let mut state = self.ddf_seq_line_initial.get();

        // The first vertical transition was logged only if the gate changed.
        // Recover its previous value so a replay does not give earlier
        // DDFSTRT matches the new gate state.
        let writes = self.ddf_seq_writes.borrow();
        state.bpv = writes
            .iter()
            .find_map(|write| match write.kind {
                DdfSeqWriteKind::VerticalOpen(open) => Some(!open),
                _ => None,
            })
            .unwrap_or_else(|| self.diw_vertical_open_at(vpos));
        // A closed vertical flop cancels a fetch carried across the line
        // boundary: Agnus drops BPRUN with the flop, so a run that was still
        // active at the end of the last display line never fetches on the
        // first line outside the window (vAmiga clears bprun/cnt here too).
        if !state.bpv {
            state.bprun = false;
            state.cnt = 0;
        }

        // Runtime writes always land in the log, so when the log carries no
        // DMACON/BPLCON0 strobes the live values equal the line-start values;
        // reading them live also keeps direct register pokes in unit tests
        // coherent without a rollover.
        let has_bmapen_write = writes.iter().any(|w| {
            matches!(
                w.kind,
                DdfSeqWriteKind::BmapenSet | DdfSeqWriteKind::BmapenClr
            )
        });
        let has_con_write = writes
            .iter()
            .any(|w| matches!(w.kind, DdfSeqWriteKind::Bplcon0(_)));
        let start_ctl = self.ddf_seq_line_start_ctl.get();
        state.bmapen = if has_bmapen_write {
            start_ctl.0
        } else {
            self.agnus.dmacon & (DMACON_DMAEN | DMACON_BPLEN) == (DMACON_DMAEN | DMACON_BPLEN)
        };
        state.bplcon0 = if has_con_write {
            start_ctl.1
        } else {
            self.denise.bplcon0
        };
        // A disabled hard stop (`harddis_active`) relaxes the hardwired stop.
        let (_, hard_stop) = crate::chipset::agnus::ddf_hard_bounds(self.harddis_active());

        if writes.is_empty() {
            let aga = self.aga_enabled();
            let ecs = self.ddf_seq_ecs_rules();
            let ddfstrt = self.denise.ddfstrt & mask;
            let ddfstop = self.denise.ddfstop & mask;
            let key = DdfSeqStaticKey {
                state,
                line_ccks,
                ddfstrt,
                ddfstop,
                hard_stop,
                aga,
                ecs,
            };

            // Stable display bands commonly repeat this exact state for
            // hundreds of lines. The walk's slots and end state are pure
            // functions of the key, so carry the previous line's fixed
            // arrays forward and only retag its beam row.
            if let Ok(cached) = self.ddf_seq_line.try_borrow() {
                if let Some(cached) = cached.as_ref().filter(|line| line.static_key == Some(key)) {
                    let mut line = cached.clone();
                    line.vpos = vpos;
                    return line;
                }
            }

            drop(writes);
            let carried = state.bprun;
            let mut line = DdfSeqLine::empty(vpos, state, Some(key));
            if usize::from(ddfstrt) < DDF_SEQ_MAX_LINE_CCKS {
                line.event_at[usize::from(ddfstrt)] |= DDF_TRACE_STRT;
            }
            if usize::from(ddfstop) < DDF_SEQ_MAX_LINE_CCKS {
                line.event_at[usize::from(ddfstop)] |= DDF_TRACE_STOP;
            }
            if usize::from(hard_stop) < DDF_SEQ_MAX_LINE_CCKS {
                line.event_at[usize::from(hard_stop)] |= DDF_TRACE_STOP2;
            }
            seq::walk_static_line_into(
                aga,
                ecs,
                ddfstrt,
                ddfstop,
                hard_stop,
                line_ccks,
                &mut state,
                |fetch| line.record_fetch(fetch, carried),
            );
            line.finish(state);
            return line;
        }

        let mut strt_writes: Vec<(u16, u16)> = Vec::new();
        let mut stop_writes: Vec<(u16, u16)> = Vec::new();
        let mut extra: Vec<DdfSignal> = Vec::new();
        for w in writes.iter() {
            match w.kind {
                DdfSeqWriteKind::Ddfstrt(v) => strt_writes.push((w.effect_cck, v & mask)),
                DdfSeqWriteKind::Ddfstop(v) => stop_writes.push((w.effect_cck, v & mask)),
                DdfSeqWriteKind::Bplcon0(v) => extra.push(DdfSignal {
                    cck: w.effect_cck.min(line_ccks.saturating_sub(1)),
                    bits: seq::sig::CON,
                    bplcon0: v,
                }),
                DdfSeqWriteKind::BmapenSet => extra.push(DdfSignal {
                    cck: w.effect_cck.min(line_ccks.saturating_sub(1)),
                    bits: seq::sig::BMAPEN_SET,
                    bplcon0: 0,
                }),
                DdfSeqWriteKind::BmapenClr => extra.push(DdfSignal {
                    cck: w.effect_cck.min(line_ccks.saturating_sub(1)),
                    bits: seq::sig::BMAPEN_CLR,
                    bplcon0: 0,
                }),
                DdfSeqWriteKind::VerticalOpen(open) if w.effect_cck < line_ccks => {
                    extra.push(DdfSignal {
                        cck: w.effect_cck,
                        bits: if open {
                            seq::sig::VFLOP_SET
                        } else {
                            seq::sig::VFLOP_CLR
                        },
                        bplcon0: 0,
                    });
                }
                DdfSeqWriteKind::VerticalOpen(_) => {}
            }
        }
        // Runtime writes always land in the log (custom_regs hooks), so a
        // register with no logged write is unchanged since line start; use
        // the live value then. This also keeps direct register pokes in
        // unit tests coherent without a line rollover. First writes snapshot
        // the pre-write value into ddf_seq_line_start_regs.
        let logged = self.ddf_seq_line_start_regs.get();
        let start_regs = (
            if strt_writes.is_empty() {
                self.denise.ddfstrt
            } else {
                logged.0
            },
            if stop_writes.is_empty() {
                self.denise.ddfstop
            } else {
                logged.1
            },
        );
        let mut strt_strobes = Vec::new();
        let mut stop_strobes = Vec::new();
        Self::comparator_strobes(
            start_regs.0 & mask,
            &strt_writes,
            line_ccks,
            false,
            &mut strt_strobes,
        );
        Self::comparator_strobes(
            start_regs.1 & mask,
            &stop_writes,
            line_ccks,
            true,
            &mut stop_strobes,
        );
        for &cck in &strt_strobes {
            extra.push(DdfSignal {
                cck,
                bits: seq::sig::BPHSTART,
                bplcon0: 0,
            });
        }
        for &cck in &stop_strobes {
            extra.push(DdfSignal {
                cck,
                bits: seq::sig::BPHSTOP,
                bplcon0: 0,
            });
        }
        drop(writes);

        // The static strt/stop strobes are already covered by the log-based
        // reconstruction above, so pass never-matching values to the default
        // list builder and merge everything through `extra`.
        let signals =
            seq::line_signals_with_hard_stop(0xFFFF, 0xFFFF, hard_stop, line_ccks, &extra);
        // A line that begins with BPRUN already up continues a run carried
        // across the line wrap; its first fetches are a mid-unit tail, not
        // a comparator-anchored run origin.
        let run_carried_in = state.bprun;
        let fetches = seq::walk_line(
            self.aga_enabled(),
            self.ddf_seq_ecs_rules(),
            &signals,
            &mut state,
        );

        let mut line = DdfSeqLine::empty(vpos, state, None);
        for cck in strt_strobes {
            if usize::from(cck) < DDF_SEQ_MAX_LINE_CCKS {
                line.event_at[usize::from(cck)] |= DDF_TRACE_STRT;
            }
        }
        for cck in stop_strobes {
            if usize::from(cck) < DDF_SEQ_MAX_LINE_CCKS {
                line.event_at[usize::from(cck)] |= DDF_TRACE_STOP;
            }
        }
        if usize::from(hard_stop) < DDF_SEQ_MAX_LINE_CCKS {
            line.event_at[usize::from(hard_stop)] |= DDF_TRACE_STOP2;
        }
        for fetch in fetches {
            line.record_fetch(fetch, run_carried_in);
        }
        line.finish(state);
        line
    }

    /// The walked table for the current line, building it on first use.
    pub(super) fn ddf_seq_line_table(&self) -> std::cell::Ref<'_, DdfSeqLine> {
        {
            let cached = self.ddf_seq_line.borrow();
            if let Some(line) = cached.as_ref().filter(|line| line.vpos == self.agnus.vpos) {
                if !self.ddf_seq_hot_line.is_current(line.vpos) {
                    self.ddf_seq_hot_line.refresh(line);
                }
                return std::cell::Ref::map(cached, |line| line.as_ref().unwrap());
            }
        }
        let built = self.ddf_seq_build_line();
        self.ddf_seq_hot_line.refresh(&built);
        *self.ddf_seq_line.borrow_mut() = Some(built);
        std::cell::Ref::map(self.ddf_seq_line.borrow(), |line| line.as_ref().unwrap())
    }

    fn ddf_seq_ensure_hot_line(&self) {
        if !self.ddf_seq_hot_line.is_current(self.agnus.vpos) {
            drop(self.ddf_seq_line_table());
        }
    }

    pub(super) fn ddf_seq_slot_active_at(&self, hpos: u32) -> bool {
        let Some(slot) = self.ddf_seq_hot_line.slot_at.get(hpos as usize) else {
            return false;
        };
        self.ddf_seq_ensure_hot_line();
        slot.get() & DDF_SEQ_SLOT_PLANE_MASK != 0
    }

    /// First actual fetch in a same-line interval. The cached sequencer
    /// already includes delayed register edges and end-of-fetch drains.
    pub(super) fn ddf_seq_next_fetch(&self, start: u32, end: u32) -> Option<u32> {
        self.ddf_seq_ensure_hot_line();
        (start..end.min(DDF_SEQ_MAX_LINE_CCKS as u32)).find(|&hpos| {
            self.ddf_seq_hot_line.slot_at[hpos as usize].get() & DDF_SEQ_SLOT_PLANE_MASK != 0
        })
    }

    /// OCS/ECS Agnus reads a plane counter before its DMA data slot. A
    /// register half-write in that preceding CCK loses to the counter update.
    /// The A500 kind73 low/high-half and plane-selection controls constrain
    /// this window; Alice's wider fetch pipeline is not covered by that probe.
    pub(super) fn bitplane_pointer_write_conflicts_with_dma(
        &self,
        plane: usize,
        write_slot: (u32, u32),
    ) -> bool {
        if self.aga_enabled()
            || write_slot.0 != self.agnus.vpos
            || !self.bitplane_dma_capture_active_at(write_slot.0)
            || self.mem.chip_ram.is_empty()
        {
            return false;
        }
        let Some(slot) = self
            .ddf_seq_hot_line
            .slot_at
            .get(write_slot.1.saturating_add(1) as usize)
        else {
            return false;
        };
        self.ddf_seq_ensure_hot_line();
        usize::from(slot.get() & DDF_SEQ_SLOT_PLANE_MASK) == plane + 1
    }

    pub(super) fn ddf_trace_events_at(&self, hpos: u32) -> u32 {
        let Some(event) = self.ddf_seq_hot_line.event_at.get(hpos as usize) else {
            return 0;
        };
        self.ddf_seq_ensure_hot_line();
        let event = event.get();
        (if event & DDF_TRACE_STRT != 0 {
            BUS_EVENT_DDFSTRT
        } else {
            0
        }) | (if event & DDF_TRACE_STOP != 0 {
            BUS_EVENT_DDFSTOP
        } else {
            0
        }) | (if event & DDF_TRACE_STOP2 != 0 {
            BUS_EVENT_DDFSTOP2
        } else {
            0
        })
    }

    /// Invalidate the current line's table (a register write changed the
    /// remaining signals). Already-consumed word counters are preserved by
    /// the capture loop keying on colour clocks, not indices.
    pub(super) fn ddf_seq_invalidate_line(&self) {
        self.ddf_seq_hot_line.invalidate();
        *self.ddf_seq_line.borrow_mut() = None;
        self.wide_bitplane_hot_line.invalidate();
        self.wide_bitplane_dynamic_vpos.set(Some(self.agnus.vpos));
    }

    /// Record a register write reaching the sequencer this line.
    pub(super) fn ddf_seq_record_write(&self, kind: DdfSeqWriteKind, delay_cck: u16) {
        let effect_cck = (self.agnus.hpos as u16).saturating_add(delay_cck);
        {
            let mut writes = self.ddf_seq_writes.borrow_mut();
            // First control write of the line: snapshot the pre-write value
            // as the line-start state (the log-empty fast path reads live
            // registers, which just changed).
            if matches!(
                kind,
                DdfSeqWriteKind::BmapenSet | DdfSeqWriteKind::BmapenClr
            ) && !writes.iter().any(|w| {
                matches!(
                    w.kind,
                    DdfSeqWriteKind::BmapenSet | DdfSeqWriteKind::BmapenClr
                )
            }) {
                let mut ctl = self.ddf_seq_line_start_ctl.get();
                ctl.0 = matches!(kind, DdfSeqWriteKind::BmapenClr);
                self.ddf_seq_line_start_ctl.set(ctl);
            }
            writes.push(DdfSeqWrite { effect_cck, kind });
        }
        self.ddf_seq_invalidate_line();
    }

    /// Record a BPLCON0 write, snapshotting the pre-write value on the first
    /// control write of the line.
    pub(super) fn ddf_seq_record_bplcon0_write(&self, value: u16, previous: u16, delay_cck: u16) {
        {
            let writes = self.ddf_seq_writes.borrow();
            if !writes
                .iter()
                .any(|w| matches!(w.kind, DdfSeqWriteKind::Bplcon0(_)))
            {
                let mut ctl = self.ddf_seq_line_start_ctl.get();
                ctl.1 = previous;
                self.ddf_seq_line_start_ctl.set(ctl);
            }
        }
        self.ddf_seq_record_write(DdfSeqWriteKind::Bplcon0(value), delay_cck);
    }

    /// Record a DDFSTRT/DDFSTOP write, snapshotting the pre-write values on
    /// the first DDF write of the line.
    pub(super) fn ddf_seq_record_ddf_write(
        &self,
        kind: DdfSeqWriteKind,
        previous: u16,
        delay_cck: u16,
    ) {
        {
            let writes = self.ddf_seq_writes.borrow();
            let (had_strt, had_stop) = writes.iter().fold((false, false), |acc, w| match w.kind {
                DdfSeqWriteKind::Ddfstrt(_) => (true, acc.1),
                DdfSeqWriteKind::Ddfstop(_) => (acc.0, true),
                _ => acc,
            });
            let mut regs = self.ddf_seq_line_start_regs.get();
            match kind {
                DdfSeqWriteKind::Ddfstrt(_) if !had_strt => regs.0 = previous,
                DdfSeqWriteKind::Ddfstop(_) if !had_stop => regs.1 = previous,
                _ => {}
            }
            if !had_strt && !had_stop {
                // The other register was untouched this line: its line-start
                // value is the live one.
                if matches!(kind, DdfSeqWriteKind::Ddfstrt(_)) {
                    regs.1 = self.denise.ddfstop;
                } else {
                    regs.0 = self.denise.ddfstrt;
                }
            }
            self.ddf_seq_line_start_regs.set(regs);
        }
        self.ddf_seq_record_write(kind, delay_cck);
    }

    /// FMODE=0 bitplane DMA capture driven by the walked fetch table:
    /// fetches the assigned plane's word at each table slot, feeds Denise,
    /// advances the plane pointer, and applies the plane's modulo at its
    /// final-unit fetch. Replaces the value-window capture loop wholesale
    /// when the sequencer table is active.
    pub(super) fn capture_bitplane_dma_words_fsm(
        &mut self,
        vpos: u32,
        old_hpos: u32,
        new_hpos: u32,
        old_emulated_cck: u64,
    ) {
        if self.mem.chip_ram.is_empty() {
            return;
        }
        let fb_y = visible_framebuffer_y(
            vpos,
            self.current_frame_visible_start_vpos,
            self.current_frame_geometry.visible_lines,
        );
        // OCS/ECS can fetch between the end of vertical blank and the first
        // captured row. Run those slots live so a partial fetch group can
        // advance its planes by different amounts. Alice may change FMODE
        // in this span and keeps the clipped-row replay used by wide fetches.
        if fb_y.is_none() && self.aga_enabled() {
            return;
        }
        if vpos < self.current_frame_visible_start_vpos {
            self.display_dma_clipped_rows_advanced = true;
        }
        // This runs on every chip-bus quantum (a single colour clock). Use the
        // compact hot-line projection: the authoritative table is still built
        // lazily, but steady-state slot reads need neither a dynamic borrow nor
        // a copy of its ~1KB arrays.
        // Most colour clocks carry no plane slot: consult the line's slot
        // table before decoding the display mode for the ones that do.
        let end = new_hpos.min(DDF_SEQ_MAX_LINE_CCKS as u32);
        self.ddf_seq_ensure_hot_line();
        if !(old_hpos..end).any(|hpos| {
            self.ddf_seq_hot_line.slot_at[hpos as usize].get() & DDF_SEQ_SLOT_PLANE_MASK != 0
        }) {
            return;
        }
        let display_bplcon0 = self.effective_bitplane_bplcon0_at(old_emulated_cck);
        let display_planes =
            BitplaneMode::from_bplcon0(display_bplcon0, self.aga_enabled()).display_planes();
        let words_per_row = usize::from(self.ddf_seq_hot_line.words_per_row.get());
        let dma_planes = usize::from(self.ddf_seq_hot_line.dma_planes.get());
        let run_origin = self.ddf_seq_hot_line.run_origin_cck.get();
        if words_per_row == 0 {
            return;
        }
        let addr_mask = self.chip_dma_mask;
        let mut slots = 0usize;
        let mut rows_started = 0usize;
        for hpos in old_hpos..end {
            let packed = self.ddf_seq_hot_line.slot_at[hpos as usize].get();
            let slot = packed & DDF_SEQ_SLOT_PLANE_MASK;
            if slot == 0 {
                continue;
            }
            let plane = usize::from(slot - 1);
            let word_idx = usize::from(packed >> DDF_SEQ_SLOT_WORD_SHIFT);
            let apply_modulo = packed & DDF_SEQ_SLOT_MODULO != 0;
            if plane == 0 {
                self.record_sprite_display_enable_for_bitplane_dma(vpos);
            }
            let addr = self.display_dma_bplpt[plane] & addr_mask;
            if self.mem_watches_armed() {
                self.note_dma_read(crate::debugger::WatchSource::Bitplane(plane as u8), addr, 2);
            }
            let fetched = self.dma_read_word_wrapping(addr);
            self.data_bus = fetched;
            self.annotate_bus_slot(
                vpos,
                hpos,
                BUS_RECORD_BITPLANE,
                plane as u8 + 1,
                0x0110 + plane as u16 * 2,
                addr,
                u64::from(fetched),
                2,
                0,
            );
            self.current_frame_bus_trace
                .annotate_at(vpos, hpos, |record| {
                    record.events |= BUS_EVENT_BPL_FETCH_UPDATE;
                });
            if let Some(y) = fb_y {
                if self.capture_bitplane_fetch_word(
                    y,
                    display_planes,
                    dma_planes,
                    words_per_row,
                    plane,
                    word_idx.min(words_per_row.saturating_sub(1)),
                    fetched,
                ) {
                    rows_started += 1;
                }
                if let Some(row) = self.current_frame_bitplane_rows[y].as_mut() {
                    row.first_bpl1dat = match row.first_bpl1dat {
                        loaded @ Bpl1DatCapture::Loaded { .. } => loaded,
                        _ if plane == 0 => Bpl1DatCapture::Loaded {
                            hpos: hpos as u16,
                            word_idx: word_idx as u16,
                        },
                        _ => Bpl1DatCapture::Pending,
                    };
                }
            }
            self.denise.write_bpldat(plane, fetched);
            self.display_dma_bplpt[plane] =
                self.display_dma_bplpt[plane].wrapping_add(2) & addr_mask;
            if apply_modulo {
                let modulo = self.display_dma_modulo_for_plane(plane, vpos);
                self.display_dma_bplpt[plane] =
                    ((self.display_dma_bplpt[plane] as i64).wrapping_add(modulo as i64) as u32)
                        & addr_mask;
            }
            slots += 1;
        }
        if slots != 0 {
            if let Some(row) = fb_y.and_then(|y| self.current_frame_bitplane_rows[y].as_mut()) {
                row.fetch_origin_cck = run_origin;
            }
            self.record_bitplane_fetch_timing(slots, rows_started, 0, None);
        }
    }

    /// Line rollover: finalize the ending line's walk, carry the sequencer
    /// state, and reset the per-line write log. `ended_vpos` is the line
    /// that just finished.
    pub(super) fn ddf_seq_on_line_rollover(&mut self, ended_vpos: u32) {
        let end_state = {
            let cached = self.ddf_seq_line.borrow();
            match cached.as_ref() {
                Some(line) if line.vpos == ended_vpos => Some(line.end_state),
                _ => None,
            }
        };
        let end_state = end_state.unwrap_or_else(|| {
            // The table was never built (or was invalidated) for the ended
            // line: walk it now, against the ended line's vpos, so the
            // carried state stays exact.
            let vpos_backup = self.agnus.vpos;
            self.agnus.vpos = ended_vpos;
            let line = self.ddf_seq_build_line();
            self.agnus.vpos = vpos_backup;
            line.end_state
        });
        self.ddf_seq_line_initial.set(end_state);
        self.ddf_seq_line_start_regs
            .set((self.denise.ddfstrt, self.denise.ddfstop));
        self.ddf_seq_line_start_ctl.set((
            self.agnus.dmacon & (DMACON_DMAEN | DMACON_BPLEN) == (DMACON_DMAEN | DMACON_BPLEN),
            self.denise.bplcon0,
        ));
        self.ddf_seq_writes.borrow_mut().clear();
        // A fetch-control write in the last colour clocks can keep Agnus's
        // delayed BPLCON0/DMACON view live across the line boundary. Do not
        // publish one whole-line wide-FMODE plan from that transient value;
        // the dynamic path follows the delayed transition exactly.
        let delayed_control_crosses_line = self
            .bitplane_bplcon0_delay
            .is_some_and(|delay| self.emulated_cck.saturating_sub(delay.changed_at_cck) < 3)
            || self
                .bitplane_dmacon_delay
                .is_some_and(|delay| self.emulated_cck.saturating_sub(delay.changed_at_cck) < 2);
        self.wide_bitplane_dynamic_vpos
            .set(delayed_control_crosses_line.then_some(self.agnus.vpos));
        self.wide_bitplane_hot_line.invalidate();
        // Keep the completed line as the candidate for static-plan reuse.
        // Only its vpos publication becomes stale at the rollover.
        self.ddf_seq_hot_line.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::empty_bus;
    use super::*;

    #[test]
    fn standard_window_table_matches_value_model() {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2CC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x00D0;
        bus.denise.bplcon0 = 0x4200; // 4 planes lores
        bus.agnus.vpos = 0x50;
        bus.ddf_seq_on_line_rollover(0x4F);

        let table = bus.ddf_seq_line_table();
        assert_eq!(table.first_fetch_cck, Some(0x39));
        assert_eq!(table.words_per_plane[0], 20);
        assert_eq!(table.words_per_plane[3], 20);
        assert_eq!(table.words_per_plane[4], 0);
        // Plane 1 fetches at the end of each unit ($3F, $47, ...).
        assert_eq!(table.plane_at[0x3F], 1);
        assert_eq!(table.plane_at[0x38], 0);
    }

    #[test]
    fn enabling_planes_after_the_first_group_keeps_the_ddf_origin() {
        for revision in [AgnusRevision::Ocs, AgnusRevision::Ecs8372Rev4] {
            let mut bus = empty_bus();
            bus.set_chipset_revisions(revision, DeniseRevision::Ocs);
            bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
            bus.denise.diwstrt = 0x2C81;
            bus.denise.diwstop = 0xF4C1;
            bus.denise.ddfstrt = 0x0020;
            bus.denise.ddfstop = 0x00D8;
            bus.agnus.vpos = 0x50;
            bus.agnus.hpos = 0x24;
            bus.ddf_seq_on_line_rollover(0x4F);

            bus.write_custom_word_from(0x100, 0x2200, BeamWriteSource::Copper);

            {
                let table = bus.ddf_seq_line_table();
                assert_eq!(table.first_fetch_cck, Some(0x2B), "{revision:?}");
                assert_eq!(table.word_idx_at[0x2B], 1, "{revision:?}");
                assert_eq!(table.run_origin_cck, Some(0x20), "{revision:?}");
            }
            let y = (0x50 - bus.current_frame_visible_start_vpos) as usize;
            bus.advance_chipset(8);
            assert_eq!(
                bus.current_frame_bitplane_rows[y]
                    .as_ref()
                    .unwrap()
                    .first_bpl1dat,
                Bpl1DatCapture::Pending
            );
            bus.advance_chipset(4);
            assert_eq!(
                bus.current_frame_bitplane_rows[y]
                    .as_ref()
                    .unwrap()
                    .first_bpl1dat
                    .load(),
                Some((0x2F, 1)),
                "{revision:?}"
            );
        }
    }

    #[test]
    fn empty_ecs_run_does_not_anchor_a_later_run() {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ocs);
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0xF4C1;
        bus.denise.ddfstrt = 0x0020;
        bus.denise.ddfstop = 0x0038;
        bus.agnus.vpos = 0x50;
        bus.agnus.hpos = 0x58;
        bus.ddf_seq_on_line_rollover(0x4F);

        bus.write_custom_word_from(0x092, 0x0080, BeamWriteSource::Copper);
        bus.write_custom_word_from(0x094, 0x00A0, BeamWriteSource::Copper);
        bus.write_custom_word_from(0x100, 0x2200, BeamWriteSource::Copper);

        let table = bus.ddf_seq_line_table();
        assert_eq!(table.first_fetch_cck, Some(0x83));
        assert_eq!(table.word_idx_at[0x83], 0);
        assert_eq!(table.run_origin_cck, Some(0x80));
    }

    #[test]
    fn hires_words_keep_their_indices_when_the_line_switches_to_lores() {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0xF4C1;
        bus.denise.ddfstrt = 0x0020;
        bus.denise.ddfstop = 0x00D8;
        bus.denise.bplcon0 = 0xA200;
        bus.agnus.vpos = 0x50;
        bus.agnus.hpos = 0x5C;
        bus.ddf_seq_on_line_rollover(0x4F);

        bus.write_custom_word_from(0x100, 0x2200, BeamWriteSource::Copper);

        let table = bus.ddf_seq_line_table();
        let indices = table
            .plane_at
            .iter()
            .zip(table.word_idx_at)
            .filter_map(|(&plane, word)| (plane == 1).then_some(word))
            .collect::<Vec<_>>();
        assert_eq!(indices, (0..32).collect::<Vec<_>>());
        assert_eq!(table.words_per_row, 32);
        assert_eq!(table.word_idx_at[0x5F], 15);
        assert_eq!(table.word_idx_at[0x67], 16);
    }

    #[test]
    fn identical_static_scanline_reuses_the_complete_plan_key() {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0xF4C1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x00D0;
        bus.denise.bplcon0 = 0x4200;
        bus.agnus.vpos = 0x50;
        bus.ddf_seq_on_line_rollover(0x4F);

        let first = (*bus.ddf_seq_line_table()).clone();
        let first_key = first.static_key.expect("ordinary line has a static key");
        bus.ddf_seq_on_line_rollover(0x50);
        bus.agnus.vpos = 0x51;
        let second = bus.ddf_seq_line_table();

        assert_eq!(second.static_key, Some(first_key));
        assert_eq!(second.plane_at, first.plane_at);
        assert_eq!(second.word_idx_at, first.word_idx_at);
        assert_eq!(second.end_state, first.end_state);
    }

    #[test]
    fn invalid_stop_extends_the_run_to_the_hard_stop() {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2CC1;
        bus.denise.ddfstrt = 0x0060;
        bus.denise.ddfstop = 0x00FF; // never matches ($FC-masked to $FC, still past the line's RHW drain)
        bus.denise.bplcon0 = 0x4200;
        bus.agnus.vpos = 0x50;
        bus.ddf_seq_on_line_rollover(0x4F);

        let table = bus.ddf_seq_line_table();
        // Run from $60 to the hard-stop drain: ($D8 - $60) / 8 = 15 units,
        // then the $D8 unit drains as the final unit: 16 words.
        assert_eq!(table.words_per_plane[0], 16);
        assert!(table.plane_at[0xDF] != 0);
    }

    #[test]
    fn vertical_window_gates_the_walk() {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2CC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x00D0;
        bus.denise.bplcon0 = 0x4200;
        bus.agnus.vpos = 0x10; // above DIWSTRT.V
        bus.ddf_seq_on_line_rollover(0x0F);

        let table = bus.ddf_seq_line_table();
        assert_eq!(table.first_fetch_cck, None);
    }

    #[test]
    fn same_line_diw_start_does_not_replay_an_earlier_ddf_start() {
        for revision in [AgnusRevision::Ocs, AgnusRevision::Ecs8372Rev4] {
            let mut bus = empty_bus();
            bus.set_chipset_revisions(revision, DeniseRevision::Ocs);
            bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
            bus.denise.bplcon0 = 0x4200;
            bus.denise.diwstrt = 0x7081;
            bus.denise.diwstop = 0xDDD1;
            bus.denise.ddfstrt = 0x0038;
            bus.denise.ddfstop = 0x00D0;
            bus.current_frame_display_snapshot_taken = true;
            bus.agnus.vpos = 0xF3;
            bus.agnus.hpos = 0x5C;
            bus.diw_vertical_open = Some(false);

            bus.write_custom_word_from(0x08E, 0xF384, BeamWriteSource::Copper);
            bus.write_custom_word_from(0x090, 0x25D1, BeamWriteSource::Copper);
            bus.write_custom_word_from(0x092, 0x0020, BeamWriteSource::Copper);
            bus.write_custom_word_from(0x094, 0x00DF, BeamWriteSource::Copper);
            assert!(bus.diw_vertical_open_at(0xF3));
            assert_eq!(
                bus.ddf_seq_line_table().first_fetch_cck,
                None,
                "{revision:?}"
            );

            while bus.agnus.vpos == 0xF3 {
                bus.advance_chipset(1);
            }
            assert_eq!(
                bus.ddf_seq_line_table().words_per_plane[0],
                24,
                "{revision:?}"
            );
        }
    }

    #[test]
    fn run_carried_across_the_line_wrap_reports_no_origin() {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2CC1;
        // A start past the hardware stop arms a run the missed RHW cannot
        // stop: it wraps through horizontal blanking into the next line.
        bus.denise.ddfstrt = 0x00E0;
        bus.denise.ddfstop = 0x00FF;
        bus.denise.bplcon0 = 0x4200;
        // Roll over from a line above the vertical window so the armed
        // line starts from a clean (not carried) state.
        bus.agnus.vpos = 0x2C;
        bus.ddf_seq_on_line_rollover(0x2B);
        {
            let table = bus.ddf_seq_line_table();
            assert_eq!(table.run_origin_cck, Some(0xE0));
            assert!(table.end_state.bprun, "run carries across the wrap");
        }
        bus.agnus.vpos = 0x2D;
        bus.ddf_seq_on_line_rollover(0x2C);
        let table = bus.ddf_seq_line_table();
        // The wrapped line fetches from its start, but the tail is not a
        // comparator-anchored origin: the renderer keeps the register view.
        assert!(table.first_fetch_cck.is_some());
        assert_eq!(table.run_origin_cck, None);
    }

    #[test]
    fn closed_vertical_flop_cancels_a_run_carried_across_the_wrap() {
        // Hires $3C/$DC: the stop request lands mid-unit at the $D8 hard
        // stop, so the final unit sits at $DC..$E3 and overruns the
        // 227-clock line with BPRUN still set. Inside the window the
        // carried unit finishes on the next line before DDFSTRT can match;
        // on the DIWSTOP.V line the flop's reset drops the run and nothing
        // is fetched (the AROS boot-screen stray-line regression class,
        // probe ddfprobe-vspill).
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x9081; // open at 144
        bus.denise.diwstop = 0xC8C1; // close at 200
        bus.denise.ddfstrt = 0x003C;
        bus.denise.ddfstop = 0x00DC;
        bus.denise.bplcon0 = 0x9200; // one plane, hires
        bus.agnus.vpos = 198;
        bus.ddf_seq_on_line_rollover(197);
        {
            let table = bus.ddf_seq_line_table();
            assert_eq!(
                table.words_per_plane[0], 41,
                "41 words fit before the line ends"
            );
            assert!(
                table.end_state.bprun,
                "the final unit is still running at the line end"
            );
        }
        bus.agnus.vpos = 199;
        bus.ddf_seq_on_line_rollover(198);
        {
            let table = bus.ddf_seq_line_table();
            let first = table
                .first_fetch_cck
                .expect("the carried unit fetches on the next line");
            assert!(
                first < 0x3C,
                "carried unit finishes before DDFSTRT matches (first at {first:#x})"
            );
            assert!(table.end_state.bprun, "line 199 ends carried as well");
        }
        // Line 200 is DIWSTOP.V: the flop is closed when the line starts.
        bus.agnus.vpos = 200;
        bus.ddf_seq_on_line_rollover(199);
        let table = bus.ddf_seq_line_table();
        assert_eq!(
            table.first_fetch_cck, None,
            "a closed flop cancels the carried run"
        );
        assert_eq!(table.words_per_plane[0], 0);
        assert!(!table.end_state.bprun);
    }

    #[test]
    fn start_below_hard_window_reports_its_raw_origin_on_the_armed_line() {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2CC1;
        bus.denise.ddfstrt = 0x0010;
        bus.denise.ddfstop = 0x0010;
        bus.denise.bplcon0 = 0x4200;
        // The rolled-over line (above the vertical window) fires the $10
        // comparator with SHW still down, so nothing fetches; SHW armed at
        // $18 survives into this line.
        bus.agnus.vpos = 0x2C;
        bus.ddf_seq_on_line_rollover(0x2B);
        {
            // The surviving SHW latch arms the run at the raw $10 grid and
            // the missed stop drains through the hardware stop.
            let table = bus.ddf_seq_line_table();
            assert_eq!(table.run_origin_cck, Some(0x10));
            assert_eq!(table.words_per_plane[0], 26);
        }
        bus.agnus.vpos = 0x2D;
        bus.ddf_seq_on_line_rollover(0x2C);
        // The completed run cleared SHW: the next line starts nothing.
        let table = bus.ddf_seq_line_table();
        assert_eq!(table.first_fetch_cck, None);
    }

    #[test]
    fn mid_line_stop_rewrite_reaches_the_walk() {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2CC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x00D0;
        bus.denise.bplcon0 = 0x4200;
        bus.agnus.vpos = 0x50;
        bus.ddf_seq_on_line_rollover(0x4F);
        // Beam early in the line: rewrite DDFSTOP to $60.
        bus.agnus.hpos = 0x20;
        bus.denise.ddfstop = 0x0060;
        bus.ddf_seq_record_write(DdfSeqWriteKind::Ddfstop(0x0060), 4);

        let table = bus.ddf_seq_line_table();
        // Stop at $60: units $38..$60 = 5, plus the $60 drain unit: 6 words.
        assert_eq!(table.words_per_plane[0], 6);
    }
}
