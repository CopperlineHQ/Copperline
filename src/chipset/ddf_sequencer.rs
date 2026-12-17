//! Agnus bitplane DDF sequencer: the per-colour-clock start/stop flop model.
//!
//! The bitplane fetch window is NOT a simple [DDFSTRT, DDFSTOP] value range.
//! Agnus runs a small synchronous state machine on comparator EDGES: DDFSTRT
//! and DDFSTOP matches set/clear flip-flops, the hardwired window ($18/$D8)
//! gates and force-stops runs, a stop request drains through one final fetch
//! unit (which applies the modulos), and the whole state carries across line
//! boundaries. Missed comparators (values rewritten too late, or values that
//! never match) therefore produce fetch runs that a value-range model cannot
//! express: runs to the hardware stop, runs that wrap through horizontal
//! blanking into the next line, and lines with no run at all.
//!
//! The flop semantics are transcribed from vAmiga 4.4's Sequencer (OCS and
//! ECS variants, hardware-verified by the vAmigaTS Agnus/DDF suite). The
//! aggregate behaviour is pinned to real hardware by the
//! Agnus/DDF/DDF/oldhwstop1-4 A500 photos: the colour-swatch band below the
//! experiment rows encodes every preceding row's fetched word count through
//! the bitplane pointer progression, and the photos match this model's
//! output.
//!
//! This module is deliberately free-standing (no Bus/Agnus state): callers
//! feed a signal list for one line and the carried [`DdfState`], and receive
//! the per-cck fetch events.

/// One horizontal line's colour-clock count is supplied by the caller (PAL
/// 227; programmable modes differ). The hardwired fetch window is fixed.
pub const DDF_HARD_START_CCK: u16 = 0x18;
pub const DDF_HARD_STOP_CCK: u16 = 0xD8;

/// Signal bits, mirroring the hardware comparator strobes. Multiple signals
/// can coincide on one colour clock (e.g. DDFSTRT == DDFSTOP), which the
/// flop logic decodes as a distinct case.
pub mod sig {
    pub const SHW: u32 = 1 << 0;
    pub const RHW: u32 = 1 << 1;
    pub const BPHSTART: u32 = 1 << 2;
    pub const BPHSTOP: u32 = 1 << 3;
    pub const BMAPEN_CLR: u32 = 1 << 4;
    pub const BMAPEN_SET: u32 = 1 << 5;
    pub const VFLOP_SET: u32 = 1 << 6;
    pub const VFLOP_CLR: u32 = 1 << 7;
    pub const CON: u32 = 1 << 8;
    pub const DONE: u32 = 1 << 9;
}

/// A signal strobe at a colour clock. `bplcon0` carries the new control
/// value for `sig::CON` strobes (BPLCON0 writes reaching Agnus).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DdfSignal {
    pub cck: u16,
    pub bits: u32,
    pub bplcon0: u16,
}

/// The sequencer flip-flops. Carried across line boundaries; a line's walk
/// starts from the previous line's final state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DdfState {
    /// Vertical DIW flip-flop (bitplane DMA enabled vertically).
    pub bpv: bool,
    /// DMACON master+bitplane DMA enable.
    pub bmapen: bool,
    /// Past the hardwired start ($18). OCS: cleared when a fetch unit
    /// completes; ECS: cleared at end of line.
    pub shw: bool,
    /// Past the hardwired stop ($D8).
    pub rhw: bool,
    /// DDFSTRT comparator flip-flop.
    pub bphstart: bool,
    /// DDFSTOP comparator flip-flop.
    pub bphstop: bool,
    /// Bitplane fetch running.
    pub bprun: bool,
    /// The final fetch unit (modulos apply) is in progress.
    pub last_fu: bool,
    /// A stop was requested; honoured at the next fetch-unit boundary.
    pub stopreq: bool,
    /// Fetch-unit position counter (2 colour clocks per step, 4 steps).
    pub cnt: u8,
    /// The BPLCON0 value the sequencer currently sees.
    pub bplcon0: u16,
}

/// One bitplane fetch slot produced by the walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DdfFetch {
    pub cck: u16,
    /// 0-based plane index.
    pub plane: u8,
    /// Fetch-unit ordinal across all of the line's runs.
    pub unit_ord: u16,
    /// Offset of the transfer within its eight-colour-clock fetch unit.
    pub counter: u8,
    /// Row word position, accumulated using the resolution at each slot.
    pub word_idx: u16,
    /// Start of the first run that supplies data, including its empty slots.
    pub origin_cck: u16,
    /// This is the plane's fetch in the final unit: the plane's modulo is
    /// added after the word (BPLxMOD).
    pub apply_modulo: bool,
}

fn plane_count(bplcon0: u16, aga: bool) -> u8 {
    // The flop walker is the FMODE=0 path. Alice's narrow HIRES/SHRES tables
    // therefore use the mode-0 bandwidth ceilings here as well.
    crate::chipset::agnus::bitplane_dma_planes_for_fmode(bplcon0, 0, aga) as u8
}

/// Per-unit fetch layout: `slots[counter]` = Some(plane) when a DMA slot for
/// that plane sits at unit offset `counter` (0..7 colour clocks; hires
/// fetches two words per unit per plane; SHRES four).
fn unit_slot(planes: u8, word_ccks: u8, counter: u8) -> Option<u8> {
    let has = |p: u8| -> Option<u8> { (planes >= p).then_some(p - 1) };
    if word_ccks == 2 {
        match counter & 1 {
            0 => has(2),
            _ => has(1),
        }
    } else if word_ccks == 4 {
        match counter & 3 {
            0 => has(4),
            1 => has(2),
            2 => has(3),
            _ => has(1),
        }
    } else {
        // Lo-res: the fetch unit is eight colour clocks with eight usable
        // DMA slots. OCS/ECS Agnus drives six of them (planes 1-6) and
        // leaves unit offsets 0 and 4 free for the CPU/Copper/blitter,
        // which is why a lo-res screen tops out at six bitplanes there.
        // Alice drives those two remaining slots as well once BPLCON0's
        // BPU3 (or BPU=7) asks for more than six planes: plane 8 takes
        // offset 0 and plane 7 offset 4, giving the full lo-res order
        // 8,4,6,2,7,3,5,1 and leaving no spare bitplane slot in the unit.
        // `bitplane_dma_planes` caps OCS/ECS at six planes, so `has(7)` and
        // `has(8)` can only fire on Alice.
        match counter {
            0 => has(8),
            1 => has(4),
            2 => has(6),
            3 => has(2),
            4 => has(7),
            5 => has(3),
            6 => has(5),
            7 => has(1),
            _ => None,
        }
    }
}

/// Emulate the flop updates for one signal strobe. Transcribed from
/// vAmiga's `Sequencer::processSignal` (OCS and ECS variants).
fn process_signal(ecs: bool, signal: &DdfSignal, state: &mut DdfState) {
    let bits = signal.bits;

    if bits & sig::CON != 0 {
        state.bplcon0 = signal.bplcon0;
    }

    if ecs {
        process_signal_ecs(bits, state);
    } else {
        process_signal_ocs(bits, state);
    }
}

fn process_signal_ocs(bits: u32, state: &mut DdfState) {
    match bits & (sig::BMAPEN_CLR | sig::BMAPEN_SET) {
        x if x == sig::BMAPEN_CLR => {
            state.bmapen = false;
            state.bprun = false;
            state.cnt = 0;
        }
        x if x == sig::BMAPEN_SET => {
            state.bmapen = true;
        }
        _ => {}
    }
    match bits & (sig::VFLOP_SET | sig::VFLOP_CLR) {
        x if x == sig::VFLOP_SET => {
            state.bpv = true;
        }
        x if x == sig::VFLOP_CLR => {
            state.bpv = false;
            state.bprun = false;
            state.cnt = 0;
        }
        _ => {}
    }
    match bits & (sig::SHW | sig::RHW) {
        x if x == sig::SHW => {
            state.shw = true;
        }
        x if x == sig::RHW => {
            state.rhw |= state.bprun;
            state.stopreq |= state.bprun;
        }
        _ => {}
    }
    match bits & (sig::BPHSTART | sig::BPHSTOP) {
        x if x == sig::BPHSTART | sig::BPHSTOP => {
            if state.bprun {
                state.bphstart &= !state.bprun;
                state.bphstop |= state.bprun;
                state.stopreq |= state.bprun;
            } else {
                state.bphstart = state.bphstart || state.shw;
                state.bprun = (state.bprun || state.shw) && state.bpv && state.bmapen;
            }
        }
        x if x == sig::BPHSTART => {
            state.bphstart |= state.shw && state.bmapen;
            state.bprun = (state.bprun || state.shw) && state.bpv && state.bmapen;
        }
        x if x == sig::BPHSTOP => {
            state.bphstart &= !state.bprun;
            state.bphstop |= state.bprun;
            state.stopreq |= state.bprun;
        }
        _ => {}
    }
    if bits & sig::DONE != 0 {
        state.rhw = false;
        state.stopreq = false;
    }
}

fn process_signal_ecs(bits: u32, state: &mut DdfState) {
    match bits & (sig::VFLOP_SET | sig::VFLOP_CLR) {
        x if x == sig::VFLOP_SET => {
            state.bpv = true;
        }
        x if x == sig::VFLOP_CLR => {
            state.bpv = false;
            state.bprun = false;
            state.cnt = 0;
        }
        _ => {}
    }
    match bits & (sig::SHW | sig::RHW) {
        x if x == sig::SHW => {
            state.shw = true;
            // A missed DDFSTOP leaves BPHSTART latched across lines, but
            // restarting at the hard window still requires both DMA gates.
            state.bprun |= state.bphstart && state.bpv && state.bmapen && bits & sig::BPHSTOP == 0;
        }
        x if x == sig::RHW => {
            state.rhw = true;
            state.stopreq |= state.bprun;
        }
        _ => {}
    }
    match bits & (sig::BPHSTART | sig::BPHSTOP | sig::SHW | sig::RHW) {
        x if x == sig::BPHSTART | sig::BPHSTOP | sig::SHW => {
            state.bphstart = true;
            state.bprun = (state.bprun || state.shw) && state.bpv && state.bmapen;
        }
        x if x == sig::BPHSTART | sig::BPHSTOP | sig::RHW => {
            state.bphstop |= state.bprun;
            state.stopreq |= state.bprun;
            state.bphstart = true;
        }
        x if x == sig::BPHSTART | sig::BPHSTOP => {
            state.bphstop |= state.bprun;
            state.stopreq |= state.bprun;
            // vAmiga: "likely fix for test case arosddf2 and arosddf4".
            state.bphstart = state.bpv;
            state.bprun = (state.bprun || state.shw) && state.bpv && state.bmapen;
        }
        x if x == sig::BPHSTART
            || x == sig::BPHSTART | sig::SHW
            || x == sig::BPHSTART | sig::RHW =>
        {
            state.bphstart = true;
            state.bprun = (state.bprun || state.shw) && state.bpv && state.bmapen;
        }
        x if x == sig::BPHSTOP || x == sig::BPHSTOP | sig::SHW || x == sig::BPHSTOP | sig::RHW => {
            state.bphstart = false;
            state.bphstop |= state.bprun;
            state.stopreq |= state.bprun;
        }
        _ => {}
    }
    match bits & (sig::BMAPEN_CLR | sig::BMAPEN_SET) {
        x if x == sig::BMAPEN_CLR => {
            state.bmapen = false;
            state.bprun = false;
            state.cnt = 0;
        }
        x if x == sig::BMAPEN_SET => {
            state.bmapen = true;
            state.bprun = (state.bprun || state.shw) && state.bpv && state.bphstart;
        }
        _ => {}
    }
    if bits & sig::DONE != 0 {
        state.rhw = false;
        state.shw = false;
        state.bphstop = false;
    }
}

#[derive(Default)]
struct LineWords {
    origin_cck: Option<u16>,
    index: u16,
    has_fetch: bool,
    unit_ord: Option<u16>,
}

/// Emulate the fetch logic for colour clocks `[start, stop)`, appending
/// produced DMA slots. Transcribed from vAmiga's
/// `Sequencer::computeBplEvents`.
fn walk_span(
    aga: bool,
    ecs: bool,
    start: u16,
    stop: u16,
    state: &mut DdfState,
    words: &mut LineWords,
    emit: &mut impl FnMut(DdfFetch),
) {
    let planes = plane_count(state.bplcon0, aga);
    let word_ccks = if crate::chipset::agnus::bitplane_shres(state.bplcon0) {
        2
    } else if crate::chipset::agnus::bitplane_hires(state.bplcon0) {
        4
    } else {
        8
    };
    for j in start..stop {
        let counter = (state.cnt << 1) | (j & 1) as u8;

        if counter == 0 {
            if state.last_fu {
                state.bprun = false;
                state.last_fu = false;
                state.bphstop = false;
                if !ecs {
                    state.shw = false;
                }
            }
            if state.stopreq {
                state.stopreq = false;
                state.last_fu = true;
            }
            if state.bprun {
                words.unit_ord = Some(words.unit_ord.map_or(0, |ord| ord + 1));
            }
        }

        if state.bprun {
            let origin_cck = *words.origin_cck.get_or_insert_with(|| {
                words.index = u16::from(counter / word_ccks);
                j.saturating_sub(u16::from(counter))
            });
            if let Some(plane) = unit_slot(planes, word_ccks, counter) {
                words.has_fetch = true;
                emit(DdfFetch {
                    cck: j,
                    plane,
                    unit_ord: words.unit_ord.unwrap_or(0),
                    counter,
                    word_idx: words.index,
                    origin_cck,
                    // Only the last word interval in the final eight-clock unit
                    // applies the plane's modulo.
                    apply_modulo: state.last_fu && counter >= 8 - word_ccks,
                });
            }
            // Unfetched word intervals still occupy positions in the run.
            if counter & (word_ccks - 1) == word_ccks - 1 {
                words.index += 1;
            }
            if j & 1 == 1 {
                state.cnt = (state.cnt + 1) & 3;
            }
        } else {
            state.cnt = 0;
            // If this run never supplied data, the next run starts with its
            // own origin and word indices. The gap is outside both runs.
            if !words.has_fetch {
                words.origin_cck = None;
            }
        }
    }
}

/// Build the default signal list for a line with static register values.
/// Mid-line register writes append extra signals via `extra` (already
/// positioned at the colour clock where the write reaches the sequencer);
/// same-cck signals are merged like the hardware strobes.
pub fn line_signals(
    ddfstrt: u16,
    ddfstop: u16,
    line_ccks: u16,
    extra: &[DdfSignal],
) -> Vec<DdfSignal> {
    line_signals_with_hard_stop(ddfstrt, ddfstop, DDF_HARD_STOP_CCK, line_ccks, extra)
}

/// [`line_signals`] with a caller-supplied hardware-stop position
/// (BEAMCON0.HARDDIS relaxes the hardwired stop).
pub fn line_signals_with_hard_stop(
    ddfstrt: u16,
    ddfstop: u16,
    hard_stop_cck: u16,
    line_ccks: u16,
    extra: &[DdfSignal],
) -> Vec<DdfSignal> {
    let mut signals: Vec<DdfSignal> = Vec::with_capacity(5 + extra.len());
    let mut push = |cck: u16, bits: u32, bplcon0: u16| {
        if let Some(existing) = signals.iter_mut().find(|s| s.cck == cck) {
            existing.bits |= bits;
            if bits & sig::CON != 0 {
                existing.bplcon0 = bplcon0;
            }
            return;
        }
        signals.push(DdfSignal { cck, bits, bplcon0 });
    };
    push(DDF_HARD_START_CCK, sig::SHW, 0);
    if ddfstrt < line_ccks {
        push(ddfstrt, sig::BPHSTART, 0);
    }
    if ddfstop < line_ccks {
        push(ddfstop, sig::BPHSTOP, 0);
    }
    push(hard_stop_cck, sig::RHW, 0);
    for s in extra {
        push(s.cck, s.bits, s.bplcon0);
    }
    push(line_ccks, sig::DONE, 0);
    signals.sort_by_key(|s| s.cck);
    signals
}

/// Walk one full line. `state` carries across lines: pass the previous
/// line's final state (with `bpv`/`bmapen`/`bplcon0` refreshed by the caller
/// for line-granular changes) and receive this line's final state in place.
pub fn walk_line(
    aga: bool,
    ecs: bool,
    signals: &[DdfSignal],
    state: &mut DdfState,
) -> Vec<DdfFetch> {
    let mut fetches = Vec::new();
    walk_line_into(aga, ecs, signals, state, |fetch| fetches.push(fetch));
    fetches
}

/// Allocation-free form of [`walk_line`]. The caller consumes each fetch
/// while the sequencer walks the line, which lets hot users build their
/// fixed-size slot tables without first materializing a temporary vector.
pub fn walk_line_into(
    aga: bool,
    ecs: bool,
    signals: &[DdfSignal],
    state: &mut DdfState,
    mut emit: impl FnMut(DdfFetch),
) {
    let mut cycle = 0u16;
    let mut words = LineWords::default();
    for signal in signals {
        walk_span(aga, ecs, cycle, signal.cck, state, &mut words, &mut emit);
        process_signal(ecs, signal, state);
        if signal.bits & sig::DONE != 0 {
            break;
        }
        cycle = signal.cck;
    }
}

/// Walk a line whose DDF/control registers do not change mid-line.
///
/// The five possible strobes fit on the stack. Coincident strobes are merged
/// before the walk exactly as in [`line_signals_with_hard_stop`], avoiding
/// both the signal-list and fetch-list allocations on ordinary scanlines.
pub fn walk_static_line_into(
    aga: bool,
    ecs: bool,
    ddfstrt: u16,
    ddfstop: u16,
    hard_stop_cck: u16,
    line_ccks: u16,
    state: &mut DdfState,
    emit: impl FnMut(DdfFetch),
) {
    const EMPTY: DdfSignal = DdfSignal {
        cck: 0,
        bits: 0,
        bplcon0: 0,
    };
    let mut signals = [EMPTY; 5];
    let mut len = 0usize;
    let mut push = |cck: u16, bits: u32| {
        if let Some(existing) = signals[..len].iter_mut().find(|signal| signal.cck == cck) {
            existing.bits |= bits;
        } else {
            signals[len] = DdfSignal {
                cck,
                bits,
                bplcon0: 0,
            };
            len += 1;
        }
    };
    push(DDF_HARD_START_CCK, sig::SHW);
    if ddfstrt < line_ccks {
        push(ddfstrt, sig::BPHSTART);
    }
    if ddfstop < line_ccks {
        push(ddfstop, sig::BPHSTOP);
    }
    push(hard_stop_cck, sig::RHW);
    push(line_ccks, sig::DONE);
    signals[..len].sort_unstable_by_key(|signal| signal.cck);
    walk_line_into(aga, ecs, &signals[..len], state, emit);
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: u16 = 227;

    fn lores4() -> u16 {
        0x4200 // 4 planes, lores, COLOR on
    }

    fn ready_state(bplcon0: u16) -> DdfState {
        DdfState {
            bpv: true,
            bmapen: true,
            bplcon0,
            ..DdfState::default()
        }
    }

    fn words_for_plane(fetches: &[DdfFetch], plane: u8) -> usize {
        fetches.iter().filter(|f| f.plane == plane).count()
    }

    fn walk_static(ecs: bool, ddfstrt: u16, ddfstop: u16, state: &mut DdfState) -> Vec<DdfFetch> {
        let signals = line_signals(ddfstrt, ddfstop, LINE, &[]);
        walk_line(false, ecs, &signals, state)
    }

    #[test]
    fn standard_lores_window_fetches_twenty_words_after_stop_drain() {
        // $38/$D0: the stop request lands at $D0 (a unit boundary), the
        // final unit drains with modulos: 20 words per plane, plane 1's
        // last fetch at $D7.
        for ecs in [false, true] {
            let mut state = ready_state(lores4());
            let fetches = walk_static(ecs, 0x38, 0xD0, &mut state);
            assert_eq!(words_for_plane(&fetches, 0), 20, "ecs={ecs}");
            assert_eq!(
                fetches.first().map(|f| f.cck),
                Some(0x39),
                "first slot (plane 4) one cck into the unit; ecs={ecs}"
            );
            assert_eq!(fetches.last().map(|f| (f.cck, f.plane)), Some((0xD7, 0)));
            assert!(!state.bprun, "run stops before the line ends; ecs={ecs}");
            let mods: Vec<_> = fetches.iter().filter(|f| f.apply_modulo).collect();
            assert_eq!(mods.len(), 4, "each plane takes its modulo once");
            assert!(mods.iter().all(|f| f.cck >= 0xD0));
        }
    }

    #[test]
    fn missed_stop_runs_to_the_hardware_stop() {
        // DDFSTOP that never matches ($FF is beyond the line): RHW at $D8
        // requests the stop, one further unit drains with modulos.
        for ecs in [false, true] {
            let mut state = ready_state(lores4());
            let fetches = walk_static(ecs, 0x38, 0xFF, &mut state);
            // Units at $38..$D0 = 20, then the $D8 unit drains as the final
            // unit (the RHW strobe lands exactly on its boundary): 21 words.
            assert_eq!(words_for_plane(&fetches, 0), 21, "ecs={ecs}");
            assert_eq!(fetches.last().map(|f| f.cck), Some(0xDF), "ecs={ecs}");
            assert!(!state.bprun, "ecs={ecs}");
        }
    }

    #[test]
    fn missed_start_produces_no_fetch_on_ocs() {
        let mut state = ready_state(lores4());
        let fetches = walk_static(false, 0xFF, 0xA0, &mut state);
        assert!(fetches.is_empty());
        assert!(!state.bprun);
    }

    #[test]
    fn ecs_latched_start_restarts_at_the_hard_window() {
        // ECS: BPHSTART is a latch surviving the line end. A start that
        // matched on an earlier line keeps starting runs at SHW ($18) even
        // when DDFSTRT never matches again.
        let mut state = ready_state(lores4());
        state.bphstart = true;
        let fetches = walk_static(true, 0xFF, 0xA0, &mut state);
        assert!(!fetches.is_empty());
        assert_eq!(
            fetches.first().map(|f| f.cck),
            Some(0x19),
            "run starts at the hard window start"
        );
        // The $A0 stop still matches and drains the run.
        assert!(fetches.last().map(|f| f.cck).unwrap() < 0xB0);
    }

    #[test]
    fn ecs_latched_start_waits_for_vertical_window_and_dma_enable() {
        // In hires the gap between SHW ($18) and DDFSTRT ($2C) would
        // otherwise consume five words per plane on every closed line.
        for (bpv, bmapen) in [(false, true), (true, false)] {
            let mut state = ready_state(0xA200);
            state.bpv = bpv;
            state.bmapen = bmapen;
            for _ in 0..3 {
                assert!(walk_static(true, 0x2C, 0xF0, &mut state).is_empty());
                assert!(state.bphstart);
                assert!(!state.bprun);
            }
            state.bpv = true;
            state.bmapen = true;
            let fetches = walk_static(true, 0x2C, 0xF0, &mut state);
            assert_eq!(fetches[0].origin_cck, DDF_HARD_START_CCK);
            assert_eq!(words_for_plane(&fetches, 0), 50);
            assert_eq!(words_for_plane(&fetches, 1), 50);
        }
    }

    #[test]
    fn ocs_start_flop_does_not_restart_without_a_match() {
        // Same scenario on OCS: the latched BPHSTART flop alone does not
        // start a run; OCS needs the comparator edge.
        let mut state = ready_state(lores4());
        state.bphstart = true;
        let fetches = walk_static(false, 0xFF, 0xA0, &mut state);
        assert!(fetches.is_empty());
    }

    #[test]
    fn late_start_past_the_hard_stop_wraps_into_the_next_line_on_ocs() {
        // A DDFSTRT match after $D8 starts a run that the missed RHW can no
        // longer stop: fetching continues through the line end, wraps into
        // the next line (through horizontal blanking) and stops after the
        // next line's $D8 drain.
        let mut state = ready_state(lores4());
        let fetches = walk_static(false, 0xE0, 0xFF, &mut state);
        assert!(!fetches.is_empty());
        assert!(state.bprun, "run carries across the line boundary");

        let next = walk_static(false, 0xE0, 0xFF, &mut state);
        assert_eq!(
            next.first().map(|f| f.cck),
            Some(0x01),
            "the carried run fetches from the start of the next line"
        );
        // ($E0 matches again on this line while the run is already up, and
        // the next-line stop drain repeats; the run keeps cycling.)
        assert!(words_for_plane(&next, 0) > 20);
    }

    #[test]
    fn stop_without_running_fetch_is_ignored() {
        for ecs in [false, true] {
            let mut state = ready_state(lores4());
            let fetches = walk_static(ecs, 0xFF, 0xA0, &mut state);
            assert!(!state.bphstop, "stop flop only latches while running");
            let _ = fetches;
        }
    }

    #[test]
    fn dma_disabled_produces_no_fetches() {
        for ecs in [false, true] {
            let mut state = ready_state(lores4());
            state.bmapen = false;
            let fetches = walk_static(ecs, 0x38, 0xD0, &mut state);
            assert!(fetches.is_empty(), "ecs={ecs}");
        }
    }

    #[test]
    fn vertical_flop_off_produces_no_fetches() {
        for ecs in [false, true] {
            let mut state = ready_state(lores4());
            state.bpv = false;
            let fetches = walk_static(ecs, 0x38, 0xD0, &mut state);
            assert!(fetches.is_empty(), "ecs={ecs}");
        }
    }

    #[test]
    fn hires_window_fetches_two_words_per_unit() {
        // Standard hires $3C/$D4: 8-cck units carry two words per plane.
        let mut state = ready_state(0x8200 | 0x4000); // hires es, 4 planes
        let fetches = walk_static(true, 0x3C, 0xD4, &mut state);
        let plane0 = words_for_plane(&fetches, 0);
        assert_eq!(plane0 % 2, 0);
        assert_eq!(plane0, 40, "20 units, two words per unit");
    }

    #[test]
    fn equal_start_and_stop_stops_a_running_fetch_from_a_prior_line() {
        // DDFSTRT == DDFSTOP: the combined strobe requests a stop when a
        // run is up, and starts one otherwise (OCS).
        let mut state = ready_state(lores4());
        let signals = line_signals(0x60, 0x60, LINE, &[]);
        let fetches = walk_line(false, false, &signals, &mut state);
        // Starts at $60 (no run was up), then RHW stops it.
        assert!(!fetches.is_empty());
        assert_eq!(fetches.first().map(|f| f.cck), Some(0x61));
    }

    #[test]
    fn ocs_start_below_hard_window_runs_on_alternating_lines_from_its_raw_grid() {
        // DDFSTRT below the hardwired start ($10 < $18): the comparator
        // fires while SHW is still down, so a fresh line starts no run. SHW
        // set at $18 survives the line end on OCS (only a completed fetch
        // run clears it), so the NEXT line's $10 match arms a run anchored
        // at the raw $10 grid; the missed DDFSTOP leaves it to the RHW
        // drain ($D8 unit). The run then alternates: line with run clears
        // SHW, line without re-arms it. Hardware-verified by the vAmigaTS
        // Agnus/DDF oldhwstop3/4 A500 photos (via the vAmiga sequencer).
        let mut state = ready_state(lores4());
        // Preceding line with a standard window: its completed run leaves
        // SHW cleared.
        let _ = walk_static(false, 0x60, 0xA0, &mut state);
        assert!(!state.shw);

        let first = walk_static(false, 0x10, 0x10, &mut state);
        assert!(first.is_empty(), "fresh line: SHW still down at $10");
        assert!(state.shw, "SHW armed at $18 survives the line end");

        let second = walk_static(false, 0x10, 0x10, &mut state);
        assert_eq!(
            second.first().map(|f| f.cck),
            Some(0x11),
            "run anchors at the raw $10 unit, not the hard start"
        );
        assert_eq!(second.last().map(|f| f.cck), Some(0xDF), "RHW drain");
        assert_eq!(words_for_plane(&second, 0), 26);
        assert!(!state.shw, "the completed run clears SHW again");

        let third = walk_static(false, 0x10, 0x10, &mut state);
        assert!(third.is_empty(), "alternating lines stay empty");

        // A reachable DDFSTOP still ends the armed run at its position.
        let stopped = walk_static(false, 0x10, 0xA0, &mut state);
        assert_eq!(stopped.first().map(|f| f.cck), Some(0x11));
        assert_eq!(stopped.last().map(|f| f.cck), Some(0xA7));
        assert_eq!(words_for_plane(&stopped, 0), 19);
    }

    #[test]
    fn ecs_start_below_hard_window_latches_and_runs_every_line_from_shw() {
        // Same registers on ECS: BPHSTART is a latch, so the $10 match arms
        // it every line and the run starts at the hard window ($18) on
        // every line (SHW is cleared at each line end on ECS).
        let mut state = ready_state(lores4());
        let _ = walk_static(true, 0x60, 0xA0, &mut state);

        for line in 0..3 {
            let fetches = walk_static(true, 0x10, 0xA0, &mut state);
            assert_eq!(
                fetches.first().map(|f| f.cck),
                Some(0x19),
                "line {line}: run starts at the hard window start"
            );
            assert_eq!(fetches.last().map(|f| f.cck), Some(0xA7), "line {line}");
        }
    }

    /// Unit offset (0..7) of every slot in the first complete fetch unit,
    /// paired with the 1-based plane number Agnus drives there.
    fn first_unit_slot_order(fetches: &[DdfFetch], unit_ord: u16) -> Vec<(u8, u8)> {
        fetches
            .iter()
            .filter(|f| f.unit_ord == unit_ord)
            .map(|f| (f.counter, f.plane + 1))
            .collect()
    }

    #[test]
    fn ocs_lores_leaves_two_free_slots_in_every_fetch_unit() {
        // OCS/ECS Agnus drives six of the eight lo-res unit slots; offsets
        // 0 and 4 stay free for the CPU/Copper/blitter, which is why lo-res
        // tops out at six bitplanes there. BPU=6, lo-res, COLOR on.
        for ecs in [false, true] {
            let mut state = ready_state(0x6200);
            let fetches = walk_static(ecs, 0x38, 0xD0, &mut state);
            assert_eq!(
                first_unit_slot_order(&fetches, 1),
                vec![(1, 4), (2, 6), (3, 2), (5, 3), (6, 5), (7, 1)],
                "ecs={ecs}"
            );
            for plane in 0..6 {
                assert_eq!(words_for_plane(&fetches, plane), 20, "ecs={ecs}");
            }
        }
    }

    #[test]
    fn aga_lores_eight_planes_drive_every_slot_of_the_fetch_unit() {
        // Alice fills the two slots OCS/ECS leaves free: plane 8 at unit
        // offset 0 and plane 7 at offset 4, completing the lo-res order
        // 8,4,6,2,7,3,5,1. An eight-bitplane lo-res screen therefore leaves
        // no spare bitplane slot in the eight-colour-clock unit.
        // BPLCON0 BPU3 (bit 4) selects eight planes with BPU2-0 clear.
        let mut state = ready_state(0x0210);
        let signals = line_signals(0x38, 0xD0, LINE, &[]);
        let fetches = walk_line(true, true, &signals, &mut state);
        assert_eq!(
            first_unit_slot_order(&fetches, 1),
            vec![
                (0, 8),
                (1, 4),
                (2, 6),
                (3, 2),
                (4, 7),
                (5, 3),
                (6, 5),
                (7, 1)
            ]
        );
        for plane in 0..8 {
            assert_eq!(
                words_for_plane(&fetches, plane),
                20,
                "plane {} fetches a full row",
                plane + 1
            );
        }
        // Every plane takes its modulo exactly once, in the final unit.
        assert_eq!(fetches.iter().filter(|f| f.apply_modulo).count(), 8);
    }

    #[test]
    fn aga_lores_seven_planes_keep_the_first_unit_slot_free() {
        // BPU=7 with BPU3 clear is seven planes: plane 7 takes unit offset
        // 4, offset 0 stays free because there is no plane 8 to drive it.
        let mut state = ready_state(0x7200);
        let signals = line_signals(0x38, 0xD0, LINE, &[]);
        let fetches = walk_line(true, true, &signals, &mut state);
        assert_eq!(
            first_unit_slot_order(&fetches, 1),
            vec![(1, 4), (2, 6), (3, 2), (4, 7), (5, 3), (6, 5), (7, 1)]
        );
        assert_eq!(words_for_plane(&fetches, 6), 20, "plane 7 fetches");
        assert_eq!(words_for_plane(&fetches, 7), 0, "no plane 8 stream");
    }

    #[test]
    fn aga_fmode_zero_rejects_overprogrammed_hires_and_shres_counts() {
        let signals = line_signals(0x38, 0xD0, LINE, &[]);

        let mut hires4 = ready_state(0xC200);
        let fetches = walk_line(true, true, &signals, &mut hires4);
        assert!(fetches.iter().any(|fetch| fetch.plane == 3));
        let mut hires5 = ready_state(0xD200);
        assert!(walk_line(true, true, &signals, &mut hires5).is_empty());

        let mut shres2 = ready_state(0x2241);
        let fetches = walk_line(true, true, &signals, &mut shres2);
        assert!(fetches.iter().any(|fetch| fetch.plane == 1));
        let mut shres3 = ready_state(0x3241);
        assert!(walk_line(true, true, &signals, &mut shres3).is_empty());
    }

    #[test]
    fn mid_line_stop_rewrite_before_match_moves_the_stop() {
        // A DDFSTOP rewrite landing before the old value matches replaces
        // the stop position: the walk uses the merged signal list.
        let mut state = ready_state(lores4());
        let extra = [DdfSignal {
            cck: 0x80,
            bits: sig::BPHSTOP,
            bplcon0: 0,
        }];
        // Old stop $D0 removed by the caller; new stop $80 as an extra.
        let signals = line_signals(0x38, 0xFF, LINE, &extra);
        let fetches = walk_line(false, false, &signals, &mut state);
        let last = fetches.last().unwrap().cck;
        assert!(
            last < 0x90,
            "run drains at the rewritten stop, got {last:#x}"
        );
    }
}
