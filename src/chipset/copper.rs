// SPDX-License-Identifier: GPL-3.0-or-later

//! OCS Copper instruction decode and persistent execution state.
//!
//! The Copper runs from Agnus beam time and consumes grants from the
//! pragmatic chip-bus arbiter. The arbiter is slot-ordered, but it is
//! still not an exact 68000-cycle model.

#[cfg(test)]
use super::agnus::{COLORCLOCKS_PER_LINE, PAL_LINES};
use super::dma_ram::{AsDmaRam, DmaRam};

pub const DMACON_COPEN: u16 = 1 << 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopperInstruction {
    Move { register: u16, value: u16 },
    Wait(CopperWait),
    Skip(CopperWait),
}

impl CopperInstruction {
    pub fn decode(first: u16, second: u16) -> Self {
        if first & 1 == 0 {
            return Self::Move {
                register: first & 0x01FE,
                value: second,
            };
        }

        let wait = CopperWait::new(first, second);
        if second & 1 == 0 {
            Self::Wait(wait)
        } else {
            Self::Skip(wait)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopperFetch {
    Idle,
    FirstWord {
        pc: u32,
        word: u16,
    },
    Instruction {
        pc: u32,
        first: u16,
        second: u16,
        instruction: CopperInstruction,
    },
    SkippedMove {
        pc: u32,
        first: u16,
        second: u16,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CopperWait {
    first: u16,
    second: u16,
}

impl CopperWait {
    pub fn new(first: u16, second: u16) -> Self {
        Self { first, second }
    }

    pub fn is_end_of_list(self) -> bool {
        if self.second & 1 != 0 {
            return false;
        }
        if self.first == 0xFFFF && self.second == 0xFFFE {
            return true;
        }

        let mask = self.compare_mask();
        let target = self.position_bits() & mask;
        let vertical_mask = mask & 0xFF00;
        if vertical_mask != 0xFF00 || target & vertical_mask != vertical_mask {
            return false;
        }

        // The comparator tests the masked beam against the masked target, so
        // the WAIT can release on line 255 only if some reachable horizontal
        // position, once masked, reaches the target. Masking is not monotonic
        // in hpos: with HE = $D6 the last position $E2 masks to $C2, but the
        // earlier $D6 masks to $D6, so `WAIT $FFDF,$FFD6` releases at h=$D6.
        let horizontal_mask = mask & 0x00FE;
        let target_h = target & horizontal_mask;
        let max_reachable_h = max_masked_value_up_to(0x00E2, horizontal_mask);
        target_h > max_reachable_h
    }

    pub fn blitter_wait_enabled(self) -> bool {
        self.second & 0x8000 == 0
    }

    pub fn position_bits(self) -> u16 {
        self.first & 0xFFFE
    }

    pub fn compare_mask(self) -> u16 {
        // IR2 bit 15 is BFD, not a vertical mask bit. VP7 is always
        // included in the position comparison; bits 14..1 are VE/HE.
        (self.second & 0x7FFE) | 0x8000
    }

    /// Whether the WAIT/SKIP comparator output is true at beam color clock
    /// `(vpos, hpos)`.
    ///
    /// The horizontal count Agnus feeds the comparator runs two color clocks
    /// ahead of the bus cycle, so a sleeping WAIT wakes two color clocks
    /// before its masked horizontal target and the first fetch of the next
    /// instruction lands exactly on the target color clock (vAmiga
    /// `runHorizontalComparator`; confirmed against the real-A500
    /// vAmigaTS spritedma/interfere photos, where a MOVE behind
    /// `WAIT $4721` writes SPR0CTL at hpos $22). At the end of the line the
    /// comparator's horizontal input wraps through zero early: during the
    /// last color clocks it presents the next line's first positions while
    /// the vertical count still holds the current line, so waits cannot
    /// release in the line-end tail.
    pub fn comparator_is_satisfied(self, vpos: u32, hpos: u32) -> bool {
        self.is_satisfied(vpos, Self::comparator_hpos(hpos))
    }

    /// The horizontal position the WAIT/SKIP comparator sees at beam color
    /// clock `hpos` (see [`CopperWait::comparator_is_satisfied`]).
    pub fn comparator_hpos(hpos: u32) -> u32 {
        if hpos < 0xE0 {
            hpos + 2
        } else {
            hpos - 0xE0
        }
    }

    pub fn is_satisfied(self, vpos: u32, hpos: u32) -> bool {
        if self.is_end_of_list() {
            return false;
        }
        let mask = self.compare_mask();
        let target = self.position_bits() & mask;
        if mask == 0xFFFE {
            let target_v = ((target >> 8) & 0x00FF) as u32;
            let target_h = (target & 0x00FE) as u32;
            let vlow = vpos & 0x00FF;
            return vlow > target_v || (vlow == target_v && hpos >= target_h);
        }

        let beam = (((vpos as u16) & 0x00FF) << 8) | ((hpos as u16) & 0x00FE);
        let beam = beam & mask;
        if beam == target {
            true
        } else if mask == 0x80FE && target & 0x8000 != 0 && vpos >= 0x100 {
            // VP7-only waits can be fetched just after the 8-bit
            // vertical phase rolls from 255 to 256; the high phase has
            // already passed even though VP7 is low again.
            true
        } else {
            // A copper wait fires once the beam reaches OR passes the
            // masked compare position, not only on an exact match. VP7
            // occupies bit 15, so comparing the masked beam against the
            // masked target as a combined value preserves raster order
            // (vertical phase first, then horizontal). Without the
            // greater-than case, a horizontal-only wait (vertical bits
            // masked out) that the chip-bus scheduler does not land on at
            // the exact target colorclock would never be satisfied on that
            // line and would stall until VP7 flipped at vpos 128.
            beam > target
        }
    }

    #[cfg(test)]
    pub fn cck_until_satisfied(self, start_vpos: u32, start_hpos: u32) -> Option<u32> {
        if self.is_end_of_list() {
            return None;
        }
        if self.comparator_is_satisfied(start_vpos, start_hpos) {
            return Some(0);
        }

        let mut vpos = start_vpos;
        let mut hpos = start_hpos;
        let frame_cck = PAL_LINES * COLORCLOCKS_PER_LINE;
        for delta in 1..=frame_cck {
            hpos += 1;
            if hpos >= COLORCLOCKS_PER_LINE {
                hpos = 0;
                vpos += 1;
                if vpos >= PAL_LINES {
                    vpos = 0;
                }
            }
            if self.comparator_is_satisfied(vpos, hpos) {
                return Some(delta);
            }
        }
        None
    }
}

/// The largest value `value & mask` takes for any `value` in `0..=limit`.
///
/// Masking does not preserve order, so `limit & mask` is not always the
/// largest: a smaller value can keep a mask bit that `limit` lacks. Every
/// value below `limit` matches it down to some bit that is set in `limit`
/// and clear in the value; the largest such value then has every lower bit
/// set. So the result is the largest of `limit & mask` and, for each bit set
/// in `limit`, that candidate masked.
const fn max_masked_value_up_to(limit: u16, mask: u16) -> u16 {
    let mut best = limit & mask;
    let mut bit: u16 = 1 << 15;
    while bit != 0 {
        if limit & bit != 0 {
            let below = bit - 1;
            let candidate = ((limit & !(bit | below)) | below) & mask;
            if candidate > best {
                best = candidate;
            }
        }
        bit >>= 1;
    }
    best
}

/// The Copper's WAIT comparator cannot release a wait during the last color
/// clocks of a scanline. On hardware the comparison acts on the position of
/// the next color clock (which wraps to 0 at the line end) and a WAIT spends
/// dead cycles after its second instruction-word fetch before the comparator
/// output can take effect, so a wait whose horizontal condition is already
/// true near the line end does not release there; it releases on a following
/// line when its comparison is true at that line's positions. This matches
/// WinUAE/FS-UAE and the documented "WAIT for HP >= $E0 never matches on
/// that line" quirk.
///
/// Evidence: a dense 42-MOVE copper blast separated by `WAIT $8033,$80FE`
/// (VP7 set, h >= $32) can reach the wait at hpos ~220. On hardware each
/// blast therefore starts at h=$32 of the next line, landing interleaved
/// COLOR00 and BPLCON1 writes at the same hpos on every line. Releasing the
/// wait at the line end instead starts the next blast ~54 color clocks early,
/// so same-line scroll and color writes land at the wrong positions.
const WAIT_RELEASE_LINE_END_BLACKOUT_CCK: u32 = 4;

/// Whether a WAIT comparator that is satisfied at `(vpos, hpos)` must still be
/// held off because the beam is in the last few color clocks of the line.
///
/// The blackout models a wait whose horizontal condition became true *earlier*
/// on the line: the copper reaches such an already-true WAIT near the line end,
/// and on hardware the comparison acts on the next color clock's position
/// (which wraps to 0), so the wait releases at its target position on a
/// following line rather than at the line end. It must NOT, however, hold off a
/// WAIT whose compare position lies *inside* the blackout itself (for example
/// `WAIT $80E1,$80FE`, h >= $E0 on a 227-cck line):
/// that position is the only color clock where the wait is ever true, so
/// blacking it out would stall the copper forever. Such a wait -- not yet
/// satisfied at the color clock just before the blackout begins -- releases at
/// its target.
fn wait_release_blocked_at_line_end(wait: CopperWait, vpos: u32, hpos: u32, line_cck: u32) -> bool {
    if hpos.saturating_add(WAIT_RELEASE_LINE_END_BLACKOUT_CCK) < line_cck {
        return false;
    }
    // In the blackout. Block only if the comparator was already satisfied at
    // the color clock immediately before the blackout (an already-true wait
    // reached late); a wait that first becomes true inside the blackout
    // releases there.
    let pre_blackout_hpos = line_cck.saturating_sub(WAIT_RELEASE_LINE_END_BLACKOUT_CCK + 1);
    wait.is_satisfied(vpos, pre_blackout_hpos)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum CopperState {
    Running,
    Waiting {
        wait: CopperWait,
        phase: CopperWaitPhase,
    },
    /// A SKIP that has been fetched and is spending its two non-bus tail cycles
    /// before the comparator output takes effect. On real Agnus a SKIP runs the
    /// identical 4-cycle FETCH1/FETCH2/WAITSKIP1/WAITSKIP2 sequence as a WAIT
    /// (Minimig Copper.v): a dummy cycle then the compare cycle, both bus-free.
    /// The decision is sampled at the next instruction's first-word fetch.
    Skipping {
        skip: CopperWait,
        phase: CopperSkipPhase,
    },
    /// A Copper MOVE to COPJMP1/COPJMP2 spends two more Copper cycles after
    /// its second-word fetch (vAmiga COP_JMP1/COP_JMP2) before the program
    /// counter is reloaded from the live location register; the first fetch
    /// from the new list lands one Copper cycle after that. (vAmiga's
    /// "$E0 continues in $E1" sub-quirk of COP_JMP1 is not modelled.)
    Jumping {
        second_list: bool,
        phase: CopperJumpPhase,
    },
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum CopperWaitPhase {
    InstructionTail,
    Waiting,
    Wakeup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum CopperJumpPhase {
    /// COP_JMP1: a first bus-free tail cycle after the strobe's second
    /// instruction-word fetch.
    First,
    /// COP_JMP2: the cycle that loads the program counter from the (live)
    /// COP1LC/COP2LC, after which the Copper fetches from the new list.
    Second,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum CopperSkipPhase {
    /// WAITSKIP1: the dummy cycle that requests no DMA.
    Dummy,
    /// WAITSKIP2: the comparator cycle that decides whether the next MOVE is
    /// skipped, after which the Copper fetches the next instruction.
    Compare,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
struct CopperFirstWord {
    pc: u32,
    word: u16,
}

/// What the Copper did with one Copper-eligible chip-bus color clock, as
/// reported by [`Copper::step_eligible_slot`]. The bus owner and any register
/// write are applied by the caller (the bus owns custom-register state and the
/// COPCON gate), so this is the single primitive shared by the live execution
/// path and the blitter-deadline predictor's cloned simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopperSlotAction {
    /// The Copper did not use the bus this color clock (its idle half-cycle, an
    /// asleep WAIT comparator check, or stopped). The slot is free for the
    /// blitter/CPU.
    Idle,
    /// The Copper used the bus this color clock but produced no register write
    /// the caller must apply (a first-word fetch, an applied COPJMP/WAIT/SKIP).
    /// `subtype` is 0 for a first word/MOVE/COPJMP, 1 for WAIT, and 2 for
    /// SKIP; `word` is the word fetched in this exact slot.
    BusUsed { subtype: u8, word: u16 },
    /// The Copper fetched a MOVE that an active SKIP suppresses. The write is
    /// omitted, but the register still passes through the illegal-address
    /// decode: a MOVE the Copper may not perform stops it even when skipped
    /// (real-Agnus behaviour, vAmigaTS Copper/Skip/copskip4).
    SkippedMove { register: u16, value: u16 },
    /// The Copper used the bus and decoded a `MOVE`; the caller applies the
    /// custom-register write (subject to COPCON) or stops the Copper.
    Move { register: u16, value: u16 },
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Copper {
    pc: u32,
    state: CopperState,
    pending_first: Option<CopperFirstWord>,
    skip_next_move: bool,
    /// A SKIP whose condition is still to be sampled: the compare cycle only
    /// hands control back, and the decision samples the comparator at the
    /// next instruction's first-word fetch color clock (vAmiga evaluates the
    /// skip flag inside COP_FETCH). A line-end SKIP whose fetch is pushed
    /// past the line wrap by the copper bus lockout therefore sees the next
    /// line's vertical phase.
    skip_eval: Option<CopperWait>,
    /// A CPU access to COPJMP1/COPJMP2 has reloaded the program counter and
    /// the Copper still owes the bus-request cycle that precedes its first
    /// fetch from the new list (see [`Copper::cpu_strobe`]).
    #[serde(default)]
    strobe_request_pending: bool,
    /// Monotonic count of completed instructions (a MOVE applied or
    /// skipped, a WAIT/SKIP/COPJMP started). Debugger-only bookkeeping
    /// for copper single-stepping; transient, never serialized.
    #[serde(skip)]
    instructions_retired: u64,
}

impl Default for Copper {
    fn default() -> Self {
        Self::new()
    }
}

impl Copper {
    pub fn new() -> Self {
        Self {
            pc: 0,
            state: CopperState::Stopped,
            pending_first: None,
            skip_next_move: false,
            skip_eval: None,
            strobe_request_pending: false,
            instructions_retired: 0,
        }
    }

    /// Completed-instruction count (see the field note). Monotonic within
    /// a session; the debugger only compares differences.
    pub fn instructions_retired(&self) -> u64 {
        self.instructions_retired
    }

    pub fn frame_start(&mut self, cop1lc: u32) {
        self.jump(cop1lc);
    }

    pub fn jump(&mut self, address: u32) {
        self.pc = address & !1;
        self.pending_first = None;
        self.skip_next_move = false;
        self.skip_eval = None;
        self.strobe_request_pending = false;
        self.state = CopperState::Running;
    }

    /// A CPU bus access to COPJMP1/COPJMP2 (read or write). The program
    /// counter reloads at once, but the Copper was not fetching: it first
    /// spends one access-parity cycle requesting the bus, with no memory
    /// cycle, and fetches the first word of the new list on the Copper
    /// cycle after that (vAmiga's COP_REQ_DMA before COP_FETCH).
    ///
    /// The cycle matters when the strobe comes twice. A read-modify-write
    /// instruction on the strobe address (CLR, or any instruction whose
    /// write is preceded by a read) accesses it in two bus cycles four
    /// colour clocks apart. The second strobe has to arrive before the
    /// first MOVE of the new list takes effect, or a list that begins by
    /// rewriting its own location register is restarted from a half
    /// written address.
    pub fn cpu_strobe(&mut self, address: u32) {
        self.jump(address);
        self.strobe_request_pending = true;
    }

    pub fn stop(&mut self) {
        self.pending_first = None;
        self.skip_next_move = false;
        self.skip_eval = None;
        self.strobe_request_pending = false;
        self.state = CopperState::Stopped;
    }

    #[cfg(test)]
    pub fn wait(&mut self, wait: CopperWait) {
        self.pending_first = None;
        self.skip_next_move = false;
        self.state = CopperState::Waiting {
            wait,
            phase: CopperWaitPhase::Waiting,
        };
    }

    pub fn start_wait_instruction(&mut self, wait: CopperWait) {
        self.pending_first = None;
        self.skip_next_move = false;
        self.state = CopperState::Waiting {
            wait,
            phase: CopperWaitPhase::InstructionTail,
        };
    }

    /// Begin a COPJMP strobe's two bus-free tail cycles (COP_JMP1/COP_JMP2).
    /// The program counter reloads on the second tail cycle, from the live
    /// COP1LC/COP2LC at that moment.
    fn start_jump_tail(&mut self, second_list: bool) {
        self.pending_first = None;
        self.skip_next_move = false;
        self.skip_eval = None;
        self.state = CopperState::Jumping {
            second_list,
            phase: CopperJumpPhase::First,
        };
    }

    /// Advance a COPJMP strobe's tail: each phase elapses on an access-parity
    /// color clock, and the second one performs the jump.
    fn advance_jump_free_cycle(&mut self, hpos: u32, cop1lc: u32, cop2lc: u32) {
        let CopperState::Jumping { second_list, phase } = self.state else {
            return;
        };
        if !Self::hpos_is_access_cycle(hpos) {
            return;
        }
        match phase {
            CopperJumpPhase::First => {
                self.state = CopperState::Jumping {
                    second_list,
                    phase: CopperJumpPhase::Second,
                };
            }
            CopperJumpPhase::Second => {
                self.jump(if second_list { cop2lc } else { cop1lc });
            }
        }
    }

    /// Begin a SKIP's two bus-free tail cycles (WAITSKIP1/WAITSKIP2). The skip
    /// decision is deferred to the compare cycle so a SKIP occupies the same
    /// four Copper cycles as a WAIT, matching real Agnus timing.
    pub fn start_skip_instruction(&mut self, skip: CopperWait) {
        self.pending_first = None;
        self.skip_next_move = false;
        self.state = CopperState::Skipping {
            skip,
            phase: CopperSkipPhase::Dummy,
        };
    }

    pub fn waiting(&self) -> Option<CopperWait> {
        match self.state {
            CopperState::Waiting { wait, .. } => Some(wait),
            _ => None,
        }
    }

    /// The WAIT comparator's steady sleeping phase. Instruction-tail and
    /// wake-up phases also carry a `CopperWait`, but still need their
    /// individual free-cycle transitions; only this phase may be advanced
    /// directly to the exact comparator deadline.
    pub fn sleeping_wait(&self) -> Option<CopperWait> {
        match self.state {
            CopperState::Waiting {
                wait,
                phase: CopperWaitPhase::Waiting,
            } => Some(wait),
            _ => None,
        }
    }

    /// The word the Copper reads at `pc`, or `None` past the end of memory.
    ///
    /// On a board that routes Agnus's second DRAM bank separately, the PC
    /// decodes as Agnus does there: A19 picks the bank, the first bank
    /// repeats smaller chip RAM, and the 20-bit address wraps
    /// (crate::chipset::dma_ram).
    #[inline]
    fn list_word(ram: &DmaRam<'_>, pc: u32) -> Option<u16> {
        ram.routed_word(pc).or_else(|| {
            let pc = pc as usize;
            let bytes = ram.chip.get(pc..pc + 2)?;
            Some(u16::from_be_bytes([bytes[0], bytes[1]]))
        })
    }

    /// How many colour clocks of the list ahead cannot affect anything but
    /// the picture, looking no further than `limit`: a lower bound on when
    /// the first other instruction could complete, counted from when the
    /// next one can.
    ///
    /// A MOVE takes two Copper cycles and a WAIT at least three, so each
    /// instruction passed over counts four colour clocks. Passed over are
    /// WAITs and MOVEs to the display window, fetch, bitplane, sprite and
    /// colour registers, to FMODE and to the empty $1FE: none raises an
    /// interrupt, starts a DMA channel or moves the beam. BPLCON0 is not
    /// among them, because its ERSY and LPEN bits reach the beam counters.
    /// Any other MOVE, a SKIP and the end of the list stop the search.
    ///
    /// The answer holds while nothing rewrites the list, which is for the
    /// caller to know.
    pub fn quiet_cck<M: AsDmaRam + ?Sized>(&self, ram: &M, limit: u32) -> u32 {
        const LOOK_AHEAD: u32 = 48;
        if !matches!(
            self.state,
            CopperState::Running | CopperState::Waiting { .. }
        ) {
            return 0;
        }
        let ram = ram.dma_ram();
        let mut pc = self.pc & !1;
        let mut next_word = || {
            let word = Self::list_word(&ram, pc);
            pc = pc.wrapping_add(2);
            word
        };
        let mut fetched = self.pending_first.as_ref().map(|first| first.word);
        let mut quiet = 0;
        while quiet < limit.min(LOOK_AHEAD * 4) {
            let (Some(first), Some(second)) = (fetched.take().or_else(&mut next_word), next_word())
            else {
                break;
            };
            let passed_over = match CopperInstruction::decode(first, second) {
                CopperInstruction::Move { register, .. } => matches!(
                    register,
                    0x08E..=0x094 | 0x0E0..=0x0FE | 0x102..=0x1BE | 0x1FC | 0x1FE
                ),
                CopperInstruction::Wait(wait) => !wait.is_end_of_list(),
                CopperInstruction::Skip(_) => false,
            };
            if !passed_over {
                break;
            }
            quiet += 4;
        }
        quiet
    }

    /// Whether the Copper has halted (illegal register write): it fetches
    /// nothing further until a COPJMP strobe or vertical blank restarts it.
    pub fn is_stopped(&self) -> bool {
        matches!(self.state, CopperState::Stopped)
    }

    pub fn advance_wait_free_cycle(
        &mut self,
        vpos: u32,
        hpos: u32,
        blitter_busy: bool,
        line_cck: u32,
        copper_cycle_free: bool,
    ) {
        let CopperState::Waiting { wait, phase } = self.state else {
            return;
        };

        match phase {
            CopperWaitPhase::Wakeup => {
                // The dummy wake-up is a real Copper cycle: it occupies an
                // access-parity color clock that fixed DMA does not own
                // (vAmiga's COP_REQ_DMA reschedules until the bus is free).
                // Under a 6-plane lores fetch, where bitplanes own six of
                // every eight color clocks, this is what pushes the woken
                // instruction's fetches one free slot later -- Shadow of the
                // Beast's title band tucks its COLOR00 toggles against the
                // display window edges only because of that extra slot.
                if copper_cycle_free && Self::hpos_is_access_cycle(hpos) {
                    self.state = CopperState::Running;
                }
            }
            CopperWaitPhase::InstructionTail => {
                // A WAIT spends two bus-free tail cycles after its second
                // instruction-word fetch (WAITSKIP1/WAITSKIP2 in Minimig,
                // COP_WAIT1/COP_WAIT2 in vAmiga at fetch2+2/fetch2+4) before
                // the comparator output can act: the tail runs to the next
                // access-parity color clock and the comparator takes over on
                // the following one, so an immediately-true WAIT's next fetch
                // lands at fetch2+6, exactly one Copper cycle later than a
                // sleeping wait's post-wake fetch.
                if Self::hpos_is_access_cycle(hpos) {
                    self.state = CopperState::Waiting {
                        wait,
                        phase: CopperWaitPhase::Waiting,
                    };
                }
            }
            CopperWaitPhase::Waiting => {
                // The comparator cannot release a wait in the line-end blackout
                // (see WAIT_RELEASE_LINE_END_BLACKOUT_CCK); the wait keeps
                // sleeping and is re-evaluated at the next line's positions.
                let released = !wait_release_blocked_at_line_end(wait, vpos, hpos, line_cck)
                    && wait_comparator_released(wait, vpos, hpos, blitter_busy);
                if released {
                    // The color clock where the comparator goes true is the
                    // wake-up cycle itself (no DMA request); the next access
                    // cycle already fetches. A match evaluated on a free
                    // access cycle therefore resumes Running directly, so the
                    // fetch lands one Copper cycle (2 ccks) after the match --
                    // vAmiga's COP_WAKEUP -> COP_FETCH spacing. A match on an
                    // off-parity color clock, or on one owned by fixed DMA
                    // (see the Wakeup phase above), spends the next free
                    // access cycle as the wake-up cycle instead.
                    self.state = if copper_cycle_free && Self::hpos_is_access_cycle(hpos) {
                        CopperState::Running
                    } else {
                        CopperState::Waiting {
                            wait,
                            phase: CopperWaitPhase::Wakeup,
                        }
                    };
                }
            }
        }
    }

    /// Advance a SKIP through its two bus-free tail cycles
    /// (WAITSKIP1/WAITSKIP2). The compare cycle hands control back with the
    /// decision still pending; the condition is sampled at the next
    /// instruction's first-word fetch (see `Copper::step_eligible_slot`).
    pub fn advance_skip_free_cycle(&mut self, hpos: u32) {
        let CopperState::Skipping { skip, phase } = self.state else {
            return;
        };

        match phase {
            CopperSkipPhase::Dummy => {
                // Like a WAIT's tail, the dummy cycle runs to the next
                // access-parity color clock (fetch2+2); the compare cycle is
                // the access cycle after it (fetch2+4), so the post-SKIP
                // fetch lands at fetch2+6 -- the same footprint as a WAIT.
                if Self::hpos_is_access_cycle(hpos) {
                    self.state = CopperState::Skipping {
                        skip,
                        phase: CopperSkipPhase::Compare,
                    };
                }
            }
            CopperSkipPhase::Compare => {
                if Self::hpos_is_access_cycle(hpos) {
                    // The compare cycle only hands control back; the SKIP
                    // decision samples the comparator at the next
                    // instruction's first-word fetch (vAmiga evaluates the
                    // skip flag inside COP_FETCH). A line-end SKIP whose
                    // fetch is pushed past the line wrap by the copper bus
                    // lockout therefore sees the next line's vertical phase,
                    // which is what lets a `SKIP vp,$E0`-style list switch
                    // fire at the end of a full blast line.
                    self.skip_eval = Some(skip);
                    self.state = CopperState::Running;
                }
            }
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, CopperState::Running)
    }

    /// The OCS Copper is a two-cycle processor: it can take a chip-bus memory
    /// cycle only on every other color clock, and that cadence is locked to the
    /// beam's horizontal parity rather than to a free-running internal phase.
    /// The Copper accesses on even in-line color clocks; the odd ones are its
    /// mandatory idle halves, left free for the blitter/CPU. Anchoring to the
    /// beam (not a carried-over flip-flop) is what makes a back-to-back colour
    /// MOVE list land its writes at the same hpos on every line, so a
    /// Copper-driven horizontal gradient produces vertically aligned bands
    /// instead of per-line shimmer.
    pub fn hpos_is_access_cycle(hpos: u32) -> bool {
        hpos & 1 == 0
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// Coarse state name (run/wait/skip/jump/stop) for diagnostics and
    /// the waveform export; the phase detail stays private.
    pub fn state_label(&self) -> &'static str {
        match self.state {
            CopperState::Running => "run",
            CopperState::Waiting { .. } => "wait",
            CopperState::Skipping { .. } => "skip",
            CopperState::Jumping { .. } => "jump",
            CopperState::Stopped => "stop",
        }
    }

    /// Whether the first word of an instruction has been fetched but not
    /// its second (the PC points at the second word). Lets the debugger
    /// anchor its listing on the current instruction's start address.
    pub fn mid_instruction(&self) -> bool {
        self.pending_first.is_some()
    }

    #[cfg(test)]
    fn skip_next_move(&mut self) {
        self.skip_next_move = true;
    }

    pub fn fetch_decode<M: AsDmaRam + ?Sized>(&mut self, ram: &M) -> CopperFetch {
        if !self.is_running() {
            return CopperFetch::Idle;
        }
        let ram = ram.dma_ram();
        let word_pc = self.pc & !1;
        let Some(word) = Self::list_word(&ram, word_pc) else {
            self.stop();
            return CopperFetch::Idle;
        };
        self.pc = self.pc.wrapping_add(2) & !1;

        if let Some(first) = self.pending_first.take() {
            let instruction = CopperInstruction::decode(first.word, word);
            self.instructions_retired = self.instructions_retired.wrapping_add(1);
            if self.skip_next_move {
                self.skip_next_move = false;
                if matches!(instruction, CopperInstruction::Move { .. }) {
                    return CopperFetch::SkippedMove {
                        pc: first.pc,
                        first: first.word,
                        second: word,
                    };
                }
            }
            return CopperFetch::Instruction {
                pc: first.pc,
                first: first.word,
                second: word,
                instruction,
            };
        }

        self.pending_first = Some(CopperFirstWord { pc: word_pc, word });
        CopperFetch::FirstWord { pc: word_pc, word }
    }

    /// Advance the Copper by one Copper-eligible chip-bus color clock and report
    /// what it did with the slot. This is the single cadence primitive used by
    /// both the live bus path and the blitter-deadline predictor's cloned
    /// simulation, so they cannot drift apart.
    ///
    /// The OCS Copper accesses the bus on every *other* color clock, locked to
    /// the beam's horizontal parity (see [`Copper::hpos_is_access_cycle`]): it
    /// fetches on even in-line color clocks and idles on the odd ones, so a
    /// MOVE/SKIP spans 4 color clocks and a WAIT 6 (its load tail is the third
    /// memory cycle), with the alternate cycles left free for the blitter/CPU.
    /// Because the cadence follows the beam rather than a carried-over flip-flop,
    /// a back-to-back MOVE list writes at the same hpos on every line.
    ///
    /// `cop1lc`/`cop2lc` resolve COPJMP strobes; `allow_fetch` is false when a
    /// forced owner (a granted CPU access) already holds this color clock, so
    /// the Copper only consumes its idle half here, never a fetch.
    /// `copper_cycle_free` is false when fixed DMA (bitplane/sprite/disk/
    /// audio/refresh) owns this color clock: the comparator still runs, but
    /// the post-WAIT wake-up cycle cannot be spent there.
    pub fn step_eligible_slot<M: AsDmaRam + ?Sized>(
        &mut self,
        ram: &M,
        vpos: u32,
        hpos: u32,
        blitter_busy: bool,
        cop1lc: u32,
        cop2lc: u32,
        allow_fetch: bool,
        line_cck: u32,
        copper_cycle_free: bool,
    ) -> CopperSlotAction {
        match self.state {
            CopperState::Stopped => CopperSlotAction::Idle,
            CopperState::Waiting { .. } => {
                // A waiting Copper releases the bus: it spends each eligible
                // color clock checking the comparator. After a match, real
                // Agnus spends a dummy wake-up Copper cycle with no DMA request
                // before fetching the next instruction, so the blitter/CPU keep
                // that cycle too -- but the wake-up itself must land on a
                // color clock that fixed DMA leaves free.
                self.advance_wait_free_cycle(vpos, hpos, blitter_busy, line_cck, copper_cycle_free);
                CopperSlotAction::Idle
            }
            CopperState::Skipping { .. } => {
                // A SKIP's two tail cycles request no DMA, exactly like a WAIT's
                // tail, so the blitter/CPU keep them. The decision is sampled
                // later, at the next instruction's first-word fetch.
                self.advance_skip_free_cycle(hpos);
                CopperSlotAction::Idle
            }
            CopperState::Jumping { .. } => {
                // A COPJMP strobe's two tail cycles request no DMA either; the
                // program counter reloads on the second one, so the first fetch
                // from the new list lands three Copper cycles after the strobe
                // (vAmiga COP_JMP1/COP_JMP2 then COP_FETCH).
                self.advance_jump_free_cycle(hpos, cop1lc, cop2lc);
                CopperSlotAction::Idle
            }
            CopperState::Running => {
                // The Copper can only take a memory cycle on its access-parity
                // color clock; the odd ones are its mandatory idle halves. A
                // forced owner (a granted CPU access) likewise blocks the fetch.
                if !allow_fetch || !Self::hpos_is_access_cycle(hpos) {
                    return CopperSlotAction::Idle;
                }
                if self.strobe_request_pending {
                    // The bus-request cycle after a CPU strobe: the slot is
                    // the Copper's to use, but no word is fetched in it.
                    self.strobe_request_pending = false;
                    return CopperSlotAction::Idle;
                }
                // A pending SKIP decision samples the comparator on the
                // color clock of the next instruction's first-word fetch.
                if self.pending_first.is_none() {
                    if let Some(skip) = self.skip_eval.take() {
                        if wait_comparator_released(skip, vpos, hpos, blitter_busy) {
                            self.skip_next_move = true;
                        }
                    }
                }
                match self.fetch_decode(ram) {
                    CopperFetch::Idle => CopperSlotAction::Idle,
                    CopperFetch::FirstWord { word, .. } => {
                        CopperSlotAction::BusUsed { subtype: 0, word }
                    }
                    CopperFetch::SkippedMove { first, second, .. } => {
                        CopperSlotAction::SkippedMove {
                            register: first & 0x01FE,
                            value: second,
                        }
                    }
                    CopperFetch::Instruction {
                        second,
                        instruction,
                        ..
                    } => {
                        match instruction {
                            CopperInstruction::Move {
                                register: 0x088, ..
                            } => {
                                self.start_jump_tail(false);
                                CopperSlotAction::BusUsed {
                                    subtype: 0,
                                    word: second,
                                }
                            }
                            CopperInstruction::Move {
                                register: 0x08A, ..
                            } => {
                                self.start_jump_tail(true);
                                CopperSlotAction::BusUsed {
                                    subtype: 0,
                                    word: second,
                                }
                            }
                            CopperInstruction::Move { register, value } => {
                                CopperSlotAction::Move { register, value }
                            }
                            CopperInstruction::Wait(wait) => {
                                if wait.is_end_of_list() {
                                    self.stop();
                                } else {
                                    self.start_wait_instruction(wait);
                                }
                                CopperSlotAction::BusUsed {
                                    subtype: 1,
                                    word: second,
                                }
                            }
                            CopperInstruction::Skip(skip) => {
                                // The SKIP comparator does not act immediately:
                                // the Copper spends two more bus-free cycles
                                // (WAITSKIP1/WAITSKIP2) before the decision takes
                                // effect, matching a WAIT's timing.
                                self.start_skip_instruction(skip);
                                CopperSlotAction::BusUsed {
                                    subtype: 2,
                                    word: second,
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Whether the WAIT/SKIP comparator (with its two-color-clock horizontal
/// lookahead, see [`CopperWait::comparator_is_satisfied`]) releases at
/// `(vpos, hpos)`, including the blitter-finished gate for BFD-clear waits.
fn wait_comparator_released(wait: CopperWait, vpos: u32, hpos: u32, blitter_busy: bool) -> bool {
    wait.comparator_is_satisfied(vpos, hpos) && (!wait.blitter_wait_enabled() || !blitter_busy)
}

#[cfg(test)]
mod tests {
    use super::{max_masked_value_up_to, Copper, CopperFetch, CopperInstruction, CopperWait};
    use crate::chipset::agnus::COLORCLOCKS_PER_LINE;

    #[test]
    fn decodes_move_wait_skip_and_end_wait() {
        assert_eq!(
            CopperInstruction::decode(0x0180, 0x0ABC),
            CopperInstruction::Move {
                register: 0x0180,
                value: 0x0ABC
            }
        );

        let wait = CopperWait::new(0x5007, 0xFFFE);
        assert_eq!(
            CopperInstruction::decode(0x5007, 0xFFFE),
            CopperInstruction::Wait(wait)
        );
        assert_eq!(
            CopperInstruction::decode(0x5007, 0xFFFF),
            CopperInstruction::Skip(CopperWait::new(0x5007, 0xFFFF))
        );
        assert!(CopperWait::new(0xFFFF, 0xFFFE).is_end_of_list());
    }

    /// The colour clocks `Copper::quiet_cck` finds in a list of words.
    fn quiet(words: &[u16], limit: u32) -> u32 {
        let ram: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
        let mut copper = Copper::new();
        copper.jump(0);
        copper.quiet_cck(&ram, limit)
    }

    #[test]
    fn the_quiet_look_ahead_passes_over_display_writes_and_waits_only() {
        const SOFTINT: [u16; 2] = [0x009C, 0x8004];
        // Every register, one MOVE each, then the interrupt request.
        for register in (0..0x200u16).step_by(2) {
            let display = matches!(
                register,
                0x08E..=0x094 // DIW, DDF
                    | 0x0E0..=0x0FE // BPLxPT
                    | 0x102..=0x1BE // BPLCON1 to COLOR31
                    | 0x1FC // FMODE
                    | 0x1FE // no register
            );
            let words = [register, 0x0123, SOFTINT[0], SOFTINT[1]];
            assert_eq!(
                quiet(&words, 100),
                u32::from(display) * 4,
                "{register:#05x}"
            );
        }
        assert_eq!(quiet(&[0x5001, 0xFFFE, 0x0180, 0, 0x009C, 0], 100), 8);
        // A SKIP, the end of the list and the end of memory stop it.
        assert_eq!(quiet(&[0x0180, 0, 0x5001, 0xFFFF, 0x0180, 0], 100), 4);
        assert_eq!(quiet(&[0x0180, 0, 0xFFFF, 0xFFFE, 0x0180, 0], 100), 4);
        assert_eq!(quiet(&[0x0180, 0, 0x0180], 100), 4);
        // So do the caller's limit and the search's own.
        assert_eq!(quiet(&[0x0180; 400], 10), 12);
        assert_eq!(quiet(&[0x0180; 400], u32::MAX), 192);
    }

    #[test]
    fn the_quiet_look_ahead_starts_at_a_half_fetched_instruction() {
        let ram: Vec<u8> = [0x0180u16, 0x0123, 0x0182, 0x0456, 0x009C, 0x8004]
            .iter()
            .flat_map(|word| word.to_be_bytes())
            .collect();
        let mut copper = Copper::new();
        copper.jump(0);
        assert!(matches!(
            copper.fetch_decode(&ram),
            CopperFetch::FirstWord { .. }
        ));
        assert_eq!(copper.quiet_cck(&ram, 100), 8);
        copper.stop();
        assert_eq!(copper.quiet_cck(&ram, 100), 0);
    }

    #[test]
    fn masked_unreachable_waits_are_end_of_list() {
        assert!(CopperWait::new(0xFFFF, 0xFFFC).is_end_of_list());
        assert!(CopperWait::new(0xFFFF, 0xFFF8).is_end_of_list());
        assert!(!CopperWait::new(0xFFFF, 0xFFFF).is_end_of_list());

        let reachable_last_visible_slot = CopperWait::new(0xFFE1, 0xFFFE);
        assert!(!reachable_last_visible_slot.is_end_of_list());
        assert!(reachable_last_visible_slot.is_satisfied(0xFF, 0xE0));
    }

    #[test]
    fn sparse_horizontal_mask_wait_on_line_255_releases_before_line_end() {
        // HE = $D6 masks the last position $E2 down to $C2, below the masked
        // target $D6, but the earlier position $D6 keeps every mask bit and
        // meets it. The comparator releases there on line 255; the WAIT is
        // not an unreachable end-of-list.
        let wait = CopperWait::new(0xFFDF, 0xFFD6);
        assert!(!wait.is_end_of_list());
        assert!(!wait.is_satisfied(0xFF, 0xD4));
        assert!(wait.is_satisfied(0xFF, 0xD6));
        assert!(wait.is_satisfied(0xFF, 0xDE));
        // The comparator orders masked values, not raw beam positions: $E2
        // masks to $C2, below the target again.
        assert!(!wait.is_satisfied(0xFF, 0xE2));
        assert!(!wait.is_satisfied(0xFE, 0xDE));
        assert_eq!(wait.cck_until_satisfied(0xFF, 0x00), Some(0xD4));
    }

    #[test]
    fn max_masked_value_scans_values_below_the_limit() {
        for mask in (0u16..=0xFE).step_by(2) {
            let brute = (0u16..=0xE2).map(|h| h & mask).max().unwrap();
            assert_eq!(
                max_masked_value_up_to(0xE2, mask),
                brute,
                "mask {mask:#04x}"
            );
        }
    }

    #[test]
    fn wait_uses_masks_and_keeps_bfd_out_of_position_compare() {
        let wait = CopperWait::new(0x8001, 0x7FFE);
        assert!(wait.blitter_wait_enabled());
        assert_eq!(wait.compare_mask() & 0x8000, 0x8000);
        assert!(!wait.is_satisfied(0x7F, 0));
        assert!(wait.is_satisfied(0x80, 0));

        let masked_h = CopperWait::new(0x5021, 0xFFF0);
        assert!(!masked_h.is_satisfied(0x50, 0x10));
        assert!(masked_h.is_satisfied(0x50, 0x20));
    }

    #[test]
    fn partial_mask_wait_is_satisfied_once_beam_reaches_or_passes_position() {
        // A copper wait fires when the beam reaches OR passes the masked
        // compare position (Amiga "wait until beam >= position"), not only on
        // an exact match. With the vertical phase masked out (mask 0x80FE),
        // any horizontal position at or beyond the target satisfies the wait
        // while VP7 still matches the target.
        let wait_next_line = CopperWait::new(0x0029, 0x80FE);
        assert!(wait_next_line.is_satisfied(0x00, 0xE0));
        assert!(wait_next_line.is_satisfied(0x00, 0x40));
        // Still unsatisfied before the target horizontal position is reached.
        assert!(!wait_next_line.is_satisfied(0x00, 0x10));
        // The comparator's two-color-clock horizontal lookahead releases the
        // sleeping wait at h = $26, two before the masked target $28.
        assert_eq!(wait_next_line.cck_until_satisfied(0x49, 0x0E), Some(0x18));
        assert!(wait_next_line.is_satisfied(0x100, 0x28));
        assert!(wait_next_line.is_satisfied(0x80, 0xE0));

        let wait_high_half = CopperWait::new(0x8029, 0x80FE);
        assert!(!wait_high_half.is_satisfied(0x00, 0x28));
        assert!(wait_high_half.is_satisfied(0x80, 0x28));
        assert!(wait_high_half.is_satisfied(0x100, 0x00));

        let wait_low_nibble = CopperWait::new(0x0F01, 0x8F00);
        assert!(wait_low_nibble.is_satisfied(0x0F, 0));
        assert!(!wait_low_nibble.is_satisfied(0x10, 0));
        assert!(wait_low_nibble.is_satisfied(0x80, 0));
    }

    #[test]
    fn full_mask_waits_stay_satisfied_after_target_beam_position() {
        let wait = CopperWait::new(0x5021, 0xFFFE);

        // Sleeping release happens two color clocks before the target (the
        // comparator's horizontal input runs two ahead of the beam).
        assert_eq!(wait.cck_until_satisfied(0x50, 0x10), Some(0x0E));
        assert_eq!(wait.cck_until_satisfied(0x50, 0x20), Some(0));
        assert_eq!(wait.cck_until_satisfied(0x50, 0x22), Some(0));
        assert_eq!(wait.cck_until_satisfied(0x51, 0x00), Some(0));
    }

    #[test]
    fn full_mask_wait_compares_eight_vertical_bits_across_line_255() {
        let wait = CopperWait::new(0x1B01, 0xFFFE);

        // On line 255 the vertical low byte is $FF, past every other line:
        // the wait is satisfied wherever on that line it is evaluated.
        assert!(wait.is_satisfied(0xFE, 0x08));
        assert!(wait.is_satisfied(0xFF, 0x08));
        assert!(wait.is_satisfied(0xFF, 0xDF));
        // Once the low byte has wrapped it waits for line 256 + $1B.
        assert!(!wait.is_satisfied(0x100, 0));
        assert!(!wait.is_satisfied(0x11A, COLORCLOCKS_PER_LINE - 1));
        assert!(wait.is_satisfied(0x11B, 0));
        assert!(wait.is_satisfied(0x11C, 0));
        assert_eq!(wait.cck_until_satisfied(0xFF, 0x08), Some(0));
        assert_eq!(
            wait.cck_until_satisfied(0x100, 0),
            Some(0x1B * COLORCLOCKS_PER_LINE)
        );
    }

    #[test]
    fn full_mask_high_half_wait_remains_satisfied_late_on_line_255() {
        let wait = CopperWait::new(0xFC01, 0xFFFE);

        assert!(wait.is_satisfied(0xFC, 0x04));
        assert!(wait.is_satisfied(0xFF, COLORCLOCKS_PER_LINE - 1));
        assert_eq!(
            wait.cck_until_satisfied(0xFF, COLORCLOCKS_PER_LINE - 1),
            Some(0)
        );
    }

    #[test]
    fn high_half_wait_remains_satisfied_after_line_255_rollover() {
        let wait = CopperWait::new(0x8021, 0x80FE);

        assert!(!wait.is_satisfied(0x7F, 0x20));
        assert!(wait.is_satisfied(0x80, 0x20));
        assert!(wait.is_satisfied(0x100, 0x00));
        // At the last color clock of line 255 the comparator's wrapped
        // horizontal input already presents the next line's first positions
        // (0..2), below the $20 target, so the release waits for the
        // rollover color clock where the VP7 phase has passed.
        assert_eq!(
            wait.cck_until_satisfied(0xFF, COLORCLOCKS_PER_LINE - 1),
            Some(1)
        );
    }

    #[test]
    fn wait_release_is_blocked_in_line_end_blackout() {
        // A VP7-masked horizontal wait (`WAIT $8033,$80FE`: VP7 set, h >= $32)
        // whose condition is already true late in a line must
        // not release in the last color clocks of that line; it releases at
        // the target hpos of the next line instead.
        let wait = CopperWait::new(0x8033, 0x80FE);
        let mut copper = Copper::new();

        copper.start_wait_instruction(wait);
        // Line-end positions: comparator blocked even though h >= 0x32.
        for hpos in (COLORCLOCKS_PER_LINE - 4)..COLORCLOCKS_PER_LINE {
            copper.advance_wait_free_cycle(136, hpos, false, COLORCLOCKS_PER_LINE, true);
            assert!(
                !copper.is_running(),
                "wait must not release at line-end hpos {hpos}"
            );
        }
        // Next line, before the horizontal target: still waiting (the
        // comparator input runs two color clocks ahead of the beam).
        copper.advance_wait_free_cycle(137, 0x10, false, COLORCLOCKS_PER_LINE, true);
        assert!(!copper.is_running());
        copper.advance_wait_free_cycle(137, 0x2E, false, COLORCLOCKS_PER_LINE, true);
        assert!(!copper.is_running());
        // Two color clocks before the target the comparator matches; the
        // match color clock is the bus-free wake-up cycle and the Copper
        // resumes so its first fetch lands exactly on the $32 target.
        copper.advance_wait_free_cycle(137, 0x30, false, COLORCLOCKS_PER_LINE, true);
        assert!(copper.is_running());

        // An already-true wait still pays the WAIT1/WAIT2 tail after its
        // second-word fetch (here on the access cycle 0x80): the tail runs
        // through the next access cycle (0x82), the comparator matches on
        // 0x83, the wake-up spends the 0x84 access cycle, and the next fetch
        // lands at fetch2+6.
        let mut copper = Copper::new();
        copper.start_wait_instruction(wait);
        for hpos in [0x81, 0x82, 0x83] {
            copper.advance_wait_free_cycle(136, hpos, false, COLORCLOCKS_PER_LINE, true);
            assert!(
                !copper.is_running(),
                "still in the instruction tail or wakeup at hpos {hpos}"
            );
        }
        copper.advance_wait_free_cycle(136, 0x84, false, COLORCLOCKS_PER_LINE, true);
        assert!(copper.is_running());
    }

    #[test]
    fn wait_whose_target_is_inside_the_line_end_blackout_still_releases_there() {
        // A right-edge raster bar can use `WAIT $80E1,$80FE` (VP7 set,
        // h >= $E0 = 224) on a 227-cck line, so the wait's only true positions
        // ($E0..$E2) lie inside the line-end blackout. The blackout only defers
        // a wait that was already true *before* the blackout, so this wait must
        // still release at its target rather than stalling forever.
        let wait = CopperWait::new(0x80E1, 0x80FE);
        assert!(wait.is_satisfied(200, 0xE0));
        // Just before the blackout the wait is not yet satisfied, so it is not
        // deferred. The comparator's lookahead sees the $E0 target two color
        // clocks early, so the wake-up cycle is $DE and the first fetch lands
        // on the $E0 target itself.
        let mut copper = Copper::new();
        copper.wait(wait);
        copper.advance_wait_free_cycle(200, 0xDC, false, COLORCLOCKS_PER_LINE, true);
        assert!(!copper.is_running());
        copper.advance_wait_free_cycle(200, 0xDE, false, COLORCLOCKS_PER_LINE, true);
        assert!(
            copper.is_running(),
            "wait whose target is in the blackout must release at that target"
        );
    }

    #[test]
    fn wait_wakeup_match_cycle_is_the_dummy_cycle() {
        // The color clock where the comparator goes true is the bus-free
        // wake-up cycle: a match evaluated on an access cycle resumes the
        // Copper immediately (its next fetch lands one Copper cycle later),
        // while a match on an off-parity color clock spends the following
        // access cycle waking up instead.
        let wait = CopperWait::new(0x0033, 0x80FE);
        let mut copper = Copper::new();

        copper.wait(wait);
        copper.advance_wait_free_cycle(0, 0x34, false, COLORCLOCKS_PER_LINE, true);
        assert!(copper.is_running());

        let mut copper = Copper::new();
        copper.wait(wait);
        copper.advance_wait_free_cycle(0, 0x35, false, COLORCLOCKS_PER_LINE, true);
        assert!(!copper.is_running());
        copper.advance_wait_free_cycle(0, 0x36, false, COLORCLOCKS_PER_LINE, true);
        assert!(copper.is_running());
    }

    #[test]
    fn skip_condition_matches_wait_condition() {
        let skip = CopperWait::new(0x7F01, 0xFF01);
        assert!(!skip.is_satisfied(0x7E, 0));
        assert!(skip.is_satisfied(0x7F, 0));
    }

    #[test]
    fn a19_pc_fetches_from_separately_routed_second_bank() {
        // An 8372A strapped for 512 KiB of chip RAM: a Copper list at
        // $080000 lives in the trapdoor RAM that is Agnus's second bank.
        let chip = vec![0u8; super::super::dma_ram::DRAM_BANK_BYTES];
        let bank = [0x01, 0x80, 0x0A, 0xBC];
        let ram = super::super::dma_ram::DmaRam::new(&chip, Some(&bank), 0);
        let mut copper = Copper::new();
        copper.jump(0x0008_0000);
        assert_eq!(
            copper.fetch_decode(&ram),
            CopperFetch::FirstWord {
                pc: 0x0008_0000,
                word: 0x0180
            }
        );
        assert!(matches!(
            copper.fetch_decode(&ram),
            CopperFetch::Instruction {
                instruction: CopperInstruction::Move {
                    register: 0x0180,
                    value: 0x0ABC
                },
                ..
            }
        ));
    }

    #[test]
    fn routed_pc_repeats_smaller_chip_ram_and_wraps_at_20_bits() {
        use super::super::dma_ram::{DmaRam, DRAM_BANK_BYTES};
        // 256 KiB of chip RAM on a board that routes the second bank
        // separately repeats through the first bank: a list at $040000
        // runs from $000000 instead of stopping the Copper.
        let mut chip = vec![0u8; 256 * 1024];
        chip[..4].copy_from_slice(&[0x01, 0x80, 0x0A, 0xBC]);
        let bank = vec![0u8; DRAM_BANK_BYTES];
        let ram = DmaRam::new(&chip, Some(&bank), 0);
        let mut copper = Copper::new();
        copper.jump(0x0004_0000);
        assert_eq!(
            copper.fetch_decode(&ram),
            CopperFetch::FirstWord {
                pc: 0x0004_0000,
                word: 0x0180
            }
        );

        // A MOVE whose first word is the last word of the second bank takes
        // its second word from $000000: an 8372A has no A20.
        let chip = [0x0A, 0xBC, 0x00, 0x00];
        let mut bank = vec![0u8; DRAM_BANK_BYTES];
        bank[DRAM_BANK_BYTES - 2..].copy_from_slice(&[0x01, 0x80]);
        let ram = DmaRam::new(&chip, Some(&bank), 0);
        let mut copper = Copper::new();
        copper.jump(0x000F_FFFE);
        assert!(matches!(
            copper.fetch_decode(&ram),
            CopperFetch::FirstWord { word: 0x0180, .. }
        ));
        assert!(matches!(
            copper.fetch_decode(&ram),
            CopperFetch::Instruction {
                instruction: CopperInstruction::Move {
                    register: 0x0180,
                    value: 0x0ABC
                },
                ..
            }
        ));
    }

    #[test]
    fn step_eligible_slot_still_takes_a_bare_chip_ram_slice() {
        let chip_ram: &[u8] = &[0x01, 0x80, 0x0A, 0xBC];
        let mut copper = Copper::new();
        copper.jump(0);
        let action = copper.step_eligible_slot(chip_ram, 0, 2, false, 0, 0, true, 0, true);
        assert!(matches!(
            action,
            super::CopperSlotAction::BusUsed { word: 0x0180, .. }
        ));
    }

    #[test]
    fn dma_fetches_one_instruction_word_per_slot() {
        let mut copper = Copper::new();
        let chip_ram = [0x01, 0x80, 0x0A, 0xBC, 0x01, 0x82, 0x04, 0x56];
        copper.jump(0);
        assert_eq!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::FirstWord {
                pc: 0,
                word: 0x0180
            }
        );
        assert_eq!(copper.pc(), 2);
        assert_eq!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::Instruction {
                pc: 0,
                first: 0x0180,
                second: 0x0ABC,
                instruction: CopperInstruction::Move {
                    register: 0x0180,
                    value: 0x0ABC
                }
            }
        );
        assert_eq!(copper.pc(), 4);

        copper.jump(4);
        assert_eq!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::FirstWord {
                pc: 4,
                word: 0x0182
            }
        );
        assert_eq!(copper.pc(), 6);
        assert_eq!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::Instruction {
                pc: 4,
                first: 0x0182,
                second: 0x0456,
                instruction: CopperInstruction::Move {
                    register: 0x0182,
                    value: 0x0456
                }
            }
        );
        assert_eq!(copper.pc(), 8);
    }

    #[test]
    fn skip_latch_discards_only_a_fetched_move_instruction() {
        let mut copper = Copper::new();
        let chip_ram = [0x00, 0x00, 0x01, 0x80, 0x0A, 0xBC, 0x01, 0x82, 0x04, 0x56];
        copper.jump(2);
        copper.skip_next_move();

        assert!(matches!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::FirstWord {
                pc: 2,
                word: 0x0180
            }
        ));
        assert_eq!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::SkippedMove {
                pc: 2,
                first: 0x0180,
                second: 0x0ABC
            }
        );
        assert_eq!(copper.pc(), 6);
        assert!(matches!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::FirstWord {
                pc: 6,
                word: 0x0182
            }
        ));
    }

    #[test]
    fn skip_latch_does_not_discard_wait_or_skip_instruction() {
        let mut copper = Copper::new();
        let chip_ram = [0x00, 0x00, 0x50, 0x21, 0xFF, 0xFE, 0x01, 0x82, 0x04, 0x56];
        copper.jump(2);
        copper.skip_next_move();

        assert!(matches!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::FirstWord {
                pc: 2,
                word: 0x5021
            }
        ));
        assert_eq!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::Instruction {
                pc: 2,
                first: 0x5021,
                second: 0xFFFE,
                instruction: CopperInstruction::Wait(CopperWait::new(0x5021, 0xFFFE))
            }
        );
    }

    #[test]
    fn jump_clears_partially_fetched_instruction() {
        let mut copper = Copper::new();
        let chip_ram = [0x01, 0x80, 0x0A, 0xBC, 0x01, 0x82, 0x04, 0x56];
        copper.jump(0x0002);
        assert!(matches!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::FirstWord { .. }
        ));

        copper.jump(0x0004);
        assert_eq!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::FirstWord {
                pc: 4,
                word: 0x0182
            }
        );
        assert_eq!(
            copper.fetch_decode(&chip_ram),
            CopperFetch::Instruction {
                pc: 4,
                first: 0x0182,
                second: 0x0456,
                instruction: CopperInstruction::Move {
                    register: 0x0182,
                    value: 0x0456
                }
            }
        );
    }

    #[test]
    fn finds_future_beam_time_for_waits() {
        // The comparator's horizontal input runs two color clocks ahead of
        // the beam, so a sleeping wait releases two color clocks before its
        // masked horizontal target (the fetch then lands on the target).
        let same_line = CopperWait::new(0x5021, 0xFFFE);
        assert_eq!(same_line.cck_until_satisfied(0x50, 0x10), Some(0x0E));

        let later_line = CopperWait::new(0x5101, 0xFFFE);
        assert_eq!(
            later_line.cck_until_satisfied(0x50, COLORCLOCKS_PER_LINE - 2),
            Some(2)
        );

        assert_eq!(
            CopperWait::new(0xFFFF, 0xFFFE).cck_until_satisfied(0, 0),
            None
        );
    }
}
