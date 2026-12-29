// SPDX-License-Identifier: GPL-3.0-or-later

//! M68K CPU wrapper and CPU-visible Amiga bus adapter.

use crate::bus::{Bus, CpuBusAccessKind};
use crate::chipset::paula::{pending_ipl, INT_MASTER};
use crate::config::CpuModel;
use crate::memory::{
    ACCEL_RAM_BASE, AUTOCONFIG_BASE, AUTOCONFIG_SIZE, CHIP_RAM_BASE, CHIP_WINDOW_SIZE, ROM_BASE,
    SLOW_RAM_BASE, WCS_BASE,
};
use crate::savestate::{board_rom, chunk, split};
use anyhow::{anyhow, bail, Result};
use log::{debug, trace};
use m68k::core::memory::{BusFault, BusFaultKind};
use m68k::{
    AddressBus, BatchExit, CpuCore, CpuType, FastMem, FastMemRegion, StepResult,
    MAX_FAST_MEM_REGIONS,
};

mod ec030_acu;
mod jit;
mod wait_loop;
use jit::JitBatchTiming;
pub(crate) use wait_loop::{LoopFingerprint, LoopKey};

pub const CIA_A_BASE: u32 = 0x00BF_E000;
pub const CIA_A_SIZE: u32 = 0x0000_1000;
pub const CIA_B_BASE: u32 = 0x00BF_D000;
pub const CIA_B_SIZE: u32 = 0x0000_1000;
pub const CUSTOM_BASE: u32 = 0x00DF_F000;
/// Fat Gary's interrupt-enable latch answers throughout these four pages.
const FAT_GARY_IENA: std::ops::Range<u32> = 0x00DF_8000..0x00DF_C000;
/// Gary's /VPA decode: the 6800-style peripheral cycle the two CIAs live in.
const GARY_VPA: std::ops::Range<u32> = 0x00A0_0000..0x00C0_0000;
pub const CUSTOM_SIZE: u32 = 0x0000_1000;
pub const RTC_BASE: u32 = 0x00DC_0000;
pub const RTC_SIZE: u32 = 0x0001_0000;
/// Gayle gate array: IDE + status/interrupt registers at $DA0000-$DAFFFF
/// and the ID shift register page at $DE1000.
pub const GAYLE_BASE: u32 = 0x00DA_0000;
pub const GAYLE_SIZE: u32 = 0x0001_0000;
pub const GAYLE_ID_BASE: u32 = 0x00DE_1000;
pub const GAYLE_ID_SIZE: u32 = 0x0000_1000;
/// CDTV battery-backed bookmark RAM (top half of the RTC page).
pub const CDTV_BATTRAM_BASE: u32 = 0x00DC_8000;
pub const CDTV_BATTRAM_SIZE: u32 = 0x0000_8000;

const ADDRESS_MASK_24BIT: u32 = 0x00FF_FFFF;
const ADDRESS_MASK_32BIT: u32 = 0xFFFF_FFFF;
const AUTOVECTOR_SENTINEL: u32 = 0xFFFF_FFFF;
/// Safety cap on COPPERLINE_DBG_TRACE output so an un-windowed trace cannot run away.
const DEBUG_TRACE_LINE_CAP: u64 = 200_000;

fn sync_cck_enabled_setting() -> bool {
    #[cfg(feature = "internal-diagnostics")]
    {
        !crate::envcfg::flag("COPPERLINE_NO_SYNC_CCK")
    }
    #[cfg(not(feature = "internal-diagnostics"))]
    {
        true
    }
}

fn diag_cpu_sync_on() -> bool {
    use std::sync::OnceLock;
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| crate::envcfg::flag("COPPERLINE_DIAG_CPU_SYNC"))
}

fn diag_cpu_sync_pc_ranges() -> &'static [(u32, u32)] {
    use std::sync::OnceLock;
    static V: OnceLock<Vec<(u32, u32)>> = OnceLock::new();
    V.get_or_init(|| {
        let Some(spec) = crate::envcfg::var("COPPERLINE_DIAG_CPU_SYNC_PC") else {
            return Vec::new();
        };
        spec.split(',')
            .filter_map(|part| {
                let part = part.trim();
                if let Some((lo, hi)) = part.split_once(':') {
                    let lo = crate::envcfg::parse_u32(lo)?;
                    let hi = crate::envcfg::parse_u32(hi)?;
                    Some((lo.min(hi), lo.max(hi)))
                } else {
                    let pc = crate::envcfg::parse_u32(part)?;
                    Some((pc, pc))
                }
            })
            .collect()
    })
}

fn diag_cpu_sync_pc_matches(pc: u32) -> bool {
    let ranges = diag_cpu_sync_pc_ranges();
    ranges.is_empty() || ranges.iter().any(|(lo, hi)| (*lo..=*hi).contains(&pc))
}

/// Entries kept in the debugger's recent-PC ring.
pub const UI_PC_HISTORY_CAP: usize = 64;

/// A runtime instruction trace started from the console: disassembled
/// lines with beam positions, written through a buffered file.
struct UiTrace {
    writer: std::io::BufWriter<std::fs::File>,
    path: std::path::PathBuf,
    lines: u64,
    cap: u64,
}

/// A pending `--coverage` arm: the program to catch and which of its
/// hunks are code.
struct CoverageArm {
    name: String,
    code_hunks: Vec<bool>,
    tracker: crate::amigaos::LibraryTracker,
}

/// The program a caught `--coverage` arm is counting: the longword that
/// names its seglist while it runs (its CLI's cli_Module), and that seglist.
#[derive(Clone, Copy)]
struct CoverageOwner {
    slot: u32,
    seglist: u32,
}

pub struct M68kMachine {
    cpu: CpuCore,
    snapshot_drives: crate::cdrom::host::SnapshotDrives,
    bus: CpuBus,
    fpu_enabled: bool,
    /// Fast batch/trace-JIT execution (`[cpu] jit`). When set and no
    /// per-instruction debug hook is armed, `step_slice` runs the core's
    /// instruction-budgeted batch path instead of cycle-stepping, billing
    /// each instruction a flat bus-cycle cost. Configuration, not machine
    /// state: like `fpu_enabled` it is never serialized.
    jit_enabled: bool,
    /// `[cpu] speed = "fastest"`: the CPU clocks the JIT path bills, as a
    /// 16.16 fraction of the clocks it retired. `JIT_CLOCK_DIVISOR_UNITY`
    /// (the fixed clock) except while the emulator's speed governor runs
    /// the regular JIT workload below `clock_mhz`; a transient zero divisor
    /// is used only inside a spare-time burst; dividing the CPU's own clocks is
    /// exactly a faster CPU clock, while chip-bus and CIA accesses keep
    /// their bus-time costs. Host configuration, never serialized.
    jit_clock_divisor_q16: u32,
    /// Sub-clock remainder of the scaled billing (16.16), carried across
    /// batches so a fractional divisor bills exactly over time.
    jit_clock_carry_q16: u32,
    /// Last CACR value pushed into the cache models, so the per-instruction
    /// sync is a single compare when nothing changed.
    last_cacr: u32,
    // BTreeMap, not HashMap: the diagnostic dumps sort by count only, so
    // equal-count entries must fall back to a deterministic PC order.
    dbg_pc_hist: std::collections::BTreeMap<u32, u64>,
    dbg_pc_cyc: std::collections::HashMap<u32, u64>,
    dbg_pc_on: bool,
    dbg_in_window: bool,
    dbg_pc_dumped: bool,
    // COPPERLINE_DIAG_IPL: per-frame CPU cycles spent in interrupt handlers (SR IPL
    // mask > 0) vs main code (IPL 0), to see how much of the per-frame budget
    // interrupts consume.
    dbg_ipl_main_cyc: u64,
    dbg_ipl_irq_cyc: u64,
    dbg_ipl_last_frame: u64,
    // COPPERLINE_DIAG_CRASH: ring buffer of (pc, opcode, a7) used to dump the
    // execution path when the CPU first runs into zero-opcode memory.
    dbg_crash_ring: std::collections::VecDeque<(u32, u16, u32)>,
    dbg_crash_on: bool,
    dbg_crash_dumped: bool,
    // COPPERLINE_DBG_*: interactive-style debugger (breakpoints/watchpoints/trace).
    dbg: Option<crate::debugger::Debugger>,
    // Debugger-window breakpoints/watchpoints. Owned here so they stay
    // armed while the window is closed; ui_stop is the pending hit the
    // window polls and surfaces (pause + reopen the debugger).
    ui_breaks: crate::debugger::InteractiveBreaks,
    ui_stop: Option<crate::debugger::DebugStop>,
    /// The access behind the most recently taken MMIO watch stop, so a
    /// stop report built from the stop's reason string can still carry the
    /// structured access (`exec::stop_snapshot`). Debug-only state.
    ui_last_mmio_stop: Option<crate::debugger::MmioAccess>,
    /// The exception behind the most recently taken catch stop, kept for
    /// the stop report the same way. Debug-only state.
    ui_last_exception_stop: Option<crate::debugger::CaughtException>,
    /// ThisTask pointer at the last armed task-catch check, so only a
    /// reschedule (a change) can fire the catch. Debug-only state.
    ui_last_this_task: Option<u32>,
    /// LoadSeg observer behind the armed loadseg catch. Debug-only
    /// state, never serialized; reset whenever the catch is toggled.
    ui_loadseg_tracker: crate::amigaos::LibraryTracker,
    /// Recent retired-instruction PCs, a debugger-only ring recorded
    /// while a debug window is open ("how did I get here").
    ui_pc_history: [u32; UI_PC_HISTORY_CAP],
    ui_pc_history_next: usize,
    ui_pc_history_len: usize,
    ui_pc_history_enabled: bool,
    /// Console-started instruction trace (TRACE START/STOP), None when
    /// off; per-instruction cost only while tracing.
    ui_trace: Option<UiTrace>,
    /// Host-side precise CPU sampler used by `profile.start`. Like the other
    /// debugger observers it never enters a save state and forces the precise
    /// instruction loop while armed.
    #[cfg(feature = "control")]
    profile_samples: Option<crate::profile::samples::InstructionSampler>,
    /// Host-side coverage counter (`profile.start {"coverage": true}` and
    /// `--run PROG --coverage FILE`): one hit per retired instruction PC.
    /// Never serialized; forces the precise loop while armed.
    coverage: Option<crate::coverage::CoverageCollector>,
    /// A `--coverage` run waiting for its program: checked before every
    /// instruction (like the loadseg catch) so counting starts at the
    /// program's first instruction, not at the next frame boundary.
    coverage_arm: Option<CoverageArm>,
    /// The segments the arm observed, for the owner to relocate by.
    coverage_loaded: Option<Vec<(u32, u32)>>,
    /// The caught program, checked at every retired instruction: once
    /// its seglist slot stops naming it, the program has returned and the
    /// counters close, so a command the CLI loads over its freed hunks is
    /// not counted as the program.
    coverage_owner: Option<CoverageOwner>,
    // COPPERLINE_DBG_SPREN: previous DMACON, to detect the instruction that
    // clears the sprite-DMA-enable bit.
    dbg_prev_dmacon: u16,
    // COPPERLINE_DBG_FC=ADDR(hex): previous value of a watched word read via the
    // CPU's own address decode, to measure how often a watched frame counter
    // increments (and at what rate).
    dbg_prev_fc: u16,
    dbg_fc_count: u64,
    // COPPERLINE_DIAG_SCHED: trace a cooperative scheduler loop. Logs the beam
    // position and frame counter at the loop top and at the frame-skip nudge
    // check, so we can see how much of a frame one scheduler iteration consumes
    // and whether it crosses a vblank.
    // When set, advance the chipset clock through each instruction's CPU-internal
    // cycles (not just its bus accesses) so bus_cck tracks cpu_cck -- DMA phase and
    // frame timing then match real hardware. Diagnostic builds can disable this
    // for A/B comparison. Validated against the timing-test ROM
    // (shift/multiply/per-frame throughput now match FS-UAE) and
    // cycle-sensitive display DMA workloads.
    sync_cck_on: bool,
    /// CPU clocks per colour clock. A stock 68000 is 2 (7.09 MHz / 3.55 MHz);
    /// an accelerated CPU advances the chipset by fewer colour clocks per CPU
    /// cycle, so chip/slow RAM stays chip-bus bound while fast RAM and CPU
    /// internal work run at the higher clock. Defaults to 2.
    cpu_clocks_per_cck: u32,
    /// Sub-cck remainder from converting per-instruction CPU clocks to colour
    /// clocks. Carried across instructions so an accelerated CPU (many clocks
    /// per cck) is not rounded up to a whole cck on every instruction.
    cpu_clock_carry: u32,
    /// Parity of the 68000 STOP polling grid in colour clocks.
    stop_poll_phase: Option<u8>,
    dbg_sched_on: bool,
    dbg_sched_top_vpos: u32,
    dbg_sched_top_frame: u64,
    dbg_sched_top_counter: u16,
    dbg_sched_render_vpos: u32,
    dbg_sched_render_frame: u64,
    dbg_sched_b8_vpos: u32,
    dbg_sched_b8_frame: u64,
    // Histogram of PCs executed during the render-done -> task-B-return span, to
    // see what the second cooperative task does while the window overruns.
    dbg_sched_capturing: bool,
    dbg_sched_bhist: std::collections::BTreeMap<u32, u64>,
    dbg_sched_bhist_dumped: bool,
    dbg_sched_loop_dumped: bool,
    // Interrupt handler-duration probe: per-IPL-level entry state (index =
    // level, vector = level + 24; return_pc == 0 means not in flight), plus
    // a per-PC cck billing table for the level-6 body with its one-shot
    // cost-table dump.
    dbg_sched_vec_return_pc: [u32; 8],
    dbg_sched_vec_entry_cck: [u64; 8],
    dbg_sched_vec_entry_vpos: [u32; 8],
    dbg_sched_vec_entry_hpos: [u32; 8],
    dbg_sched_vec30_prev_pc: u32,
    dbg_sched_vec30_prev_cck: u64,
    dbg_sched_vec30_cost: std::collections::HashMap<u32, (u64, u64)>,
    dbg_sched_vec30_runs: u32,
    dbg_sched_vec30_cost_dumped: bool,
    // Cached per-instruction diagnostic gates (read from the environment once at
    // construction). These run on every instruction, so they must not do a live
    // std::env lookup -- that lock+scan, millions of times a second, drops the
    // emulator well below real time. None/false disables with a single branch.
    dbg_fc_addr: Option<u32>,
    dbg_ipl_on: bool,
    dbg_spren_on: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct CpuStepSlice {
    pub instructions: usize,
    pub cpu_cycles: u32,
    pub cpu_cck: u32,
    pub bus_advanced_cck: u32,
    pub stopped: bool,
}

#[derive(Debug, Clone, Copy)]
struct IrqDispatch {
    cycles: i32,
    #[cfg(feature = "control")]
    level: u8,
    #[cfg(feature = "control")]
    vector: u16,
}

/// Exact FP0-FP7 extended values followed by FPCR, FPSR and FPIAR.
pub type DebugFpuRegisters = ([(u16, u64); 8], u32, u32, u32);

/// Bincode wrappers naming the save-state component in errors (bincode's
/// boxed error does not satisfy anyhow's `.context` bounds directly).
fn serialize_component<W: std::io::Write, T: serde::Serialize>(
    w: &mut W,
    value: &T,
    what: &str,
) -> Result<()> {
    bincode::serialize_into(w, value).map_err(|e| anyhow!("serializing {what}: {e}"))
}

fn deserialize_component<R: std::io::Read, T: serde::de::DeserializeOwned>(
    r: &mut R,
    what: &str,
) -> Result<T> {
    crate::savestate::deserialize_from_state(r).map_err(|e| anyhow!("reading {what}: {e}"))
}

/// The CPU-level diagnostic observers `M68kMachine::arm_diagnostic_hooks`
/// switches on, one field per environment knob. All default to off.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DiagnosticHooks {
    /// `COPPERLINE_DBG_MEMW`: CPU-write watch on one word.
    pub memw_addr: Option<u32>,
    /// `COPPERLINE_DBG_FC`: log every change of the word at this address.
    pub frame_counter_addr: Option<u32>,
    /// `COPPERLINE_DBG_SPREN`: report DMACON sprite-enable clears.
    pub spren_clear: bool,
    /// `COPPERLINE_DBG_IRQ` with its `(after, until)` window in seconds.
    pub irq_window: Option<(f64, f64)>,
    /// `COPPERLINE_DIAG_IPL`: per-frame handler/main cycle split.
    pub ipl_split: bool,
    /// `COPPERLINE_DIAG_PCHIST`: PC histogram over its window.
    pub pc_histogram: bool,
    /// `COPPERLINE_DIAG_CRASH`: recent-PC ring for crash context.
    pub crash_ring: bool,
}

/// Machine-level runtime state outside `CpuCore` and `Bus` that a save
/// state must carry: cache-sync memo, timing carries, and clock scaling.
/// The `dbg_*` fields are host instrumentation and stay live across a load.
#[derive(serde::Serialize, serde::Deserialize)]
struct MachineRuntimeState {
    last_cacr: u32,
    sync_cck_on: bool,
    cpu_clocks_per_cck: u32,
    cpu_clock_carry: u32,
    #[serde(default)]
    stop_poll_phase: Option<u8>,
    /// `CpuBus::jit_window_bank`: the bank the JIT fastmem window covers
    /// while code runs outside fast RAM. It decides which fast-RAM accesses
    /// allocate cache lines, and so which chip-RAM lines they evict. Saves
    /// from before it existed read None: the largest bank until code runs
    /// from a fast bank, as those builds always chose.
    #[serde(default)]
    jit_window_bank: Option<u32>,
    /// `CpuBus::sampled_irq_level` and `ipl_sample_held`: the interrupt
    /// level the last instruction's accesses latched, which the next
    /// instruction boundary compares the live level against. They are live
    /// state at the boundary a state is taken on: without them an interrupt
    /// recognisable exactly there is taken one instruction late after a
    /// load. Saves from before they were written read None and resume with
    /// the reset values, as a fresh process loading them always did.
    #[serde(default)]
    sampled_irq_level: Option<u8>,
    #[serde(default)]
    ipl_sample_held: Option<bool>,
    /// `CpuBus::ipl_latched_level`, live at a boundary like the sample.
    #[serde(default)]
    ipl_latched_level: Option<u8>,
}

/// Same-process rollback restores the interrupt sample alongside the bus
/// latches it captures; a file state carries the same two values in
/// [`MachineRuntimeState`].
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct MachineRollbackState {
    bus: crate::bus::RollbackState,
    sampled_irq_level: u8,
    ipl_sample_held: bool,
    #[serde(default)]
    ipl_latched_level: u8,
}

/// The components a state parses into before the machine swaps onto them.
struct RestoredState {
    cpu: CpuCore,
    runtime: MachineRuntimeState,
    icache: Option<Box<crate::cache::CpuCache>>,
    dcache: Option<Box<crate::cache::CpuCache>>,
    bus: Bus,
}

/// The value chunks of a state file, collected while the `Bus` streams in.
#[derive(Default)]
struct Components {
    cpu: Option<CpuCore>,
    runtime: Option<MachineRuntimeState>,
    icache: Option<Option<Box<crate::cache::CpuCache>>>,
    dcache: Option<Option<Box<crate::cache::CpuCache>>>,
    /// The built-in board firmware the state records; `None` for a state
    /// written before the chunk existed.
    board_roms: Option<board_rom::BoardRoms>,
    /// Why the recorded firmware was refused. The sink stops the load with
    /// a short error; this is the full one the load reports instead.
    board_rom_mismatch: Option<anyhow::Error>,
}

impl chunk::ValueSink for Components {
    fn value(&mut self, spec: &'static chunk::ChunkSpec, payload: Vec<u8>) -> Result<()> {
        if spec.tag == chunk::CPU.tag {
            self.cpu = Some(chunk::decode(&payload)?);
        } else if spec.tag == chunk::MACH.tag {
            self.runtime = Some(chunk::decode(&payload)?);
        } else if spec.tag == chunk::ICAC.tag {
            self.icache = Some(chunk::decode(&payload)?);
        } else if spec.tag == chunk::DCAC.tag {
            self.dcache = Some(chunk::decode(&payload)?);
        } else if spec.tag == chunk::BROM.tag {
            let recorded: board_rom::BoardRoms = chunk::decode(&payload)?;
            if let Err(mismatch) = recorded.check() {
                self.board_rom_mismatch = Some(mismatch);
                bail!("the built-in board firmware differs from this build's");
            }
            self.board_roms = Some(recorded);
        } else {
            bail!(
                "unexpected {} chunk in the state body",
                chunk::tag_name(spec.tag)
            );
        }
        Ok(())
    }
}

impl Components {
    fn need<T>(part: Option<T>, spec: &chunk::ChunkSpec) -> Result<T> {
        part.ok_or_else(|| {
            anyhow!(
                "state has no {} chunk ({})",
                chunk::tag_name(spec.tag),
                spec.name
            )
        })
    }
}

/// Longest 68000-family instruction worth attributing to one PC when
/// marking executed code: opcode plus full extension words. A larger
/// jump between instruction boundaries is a branch or an exception, not
/// a straight-line advance, so only the opcode word is marked.
const MAX_INSTRUCTION_BYTES: u32 = 12;

/// Maximum native batch size; the actual budget also stops at the next
/// hardware deadline. Slow bus accesses request an earlier host boundary.
const JIT_BATCH_INSTRUCTIONS: usize = 4096;

/// Instruction budget of a batch that carries on an IDE data transfer
/// (`CpuBus::jit_data_port_cycle`), further limited to a quarter of the time
/// to the deadline. The transfer's bus cycles fill that time; copy loops
/// spend one or two instructions on each, and at most 32 fit before the
/// batch ceiling.
const JIT_DATA_RUN_INSTRUCTIONS: usize = 128;

/// Batch size for code fetched from chip or slow RAM. Its CPU clocks are
/// billed in one lump after the batch, and interrupts are recognized between
/// batches, so this bounds their latency there instead of modelling it.
const JIT_SHARED_BATCH_INSTRUCTIONS: usize = 64;

/// Flat CPU-clock cost billed per instruction retired by the JIT slice.
/// The batch path reports no cycle counts, so this constant sets the JIT
/// machine's nominal speed: one instruction per clock models an ideal
/// pipelined accelerator, making guest throughput track `[cpu] clock_mhz`
/// directly (a 50 MHz 68040 runs ~50 MIPS in fast RAM). Deterministic by
/// construction at a fixed clock; the opt-in, host-dependent
/// `[cpu] speed = "fastest"` scales the billed clocks instead (see
/// `M68kMachine::set_jit_speed_factor`), never this constant.
const JIT_CPU_CLOCKS_PER_INSTRUCTION: u32 = 1;

/// Unity value of `M68kMachine::jit_clock_divisor_q16` (16.16 fixed
/// point): the JIT path bills its CPU clocks unscaled, so it runs at
/// exactly `[cpu] clock_mhz`.
const JIT_CLOCK_DIVISOR_UNITY: u32 = 1 << 16;

struct CpuBus {
    bus: Bus,
    address_mask: u32,
    // COPPERLINE_DBG_MEMW=ADDR(hex): watch a 16-bit word in chip/slow RAM and record
    // the last CPU write that touches it, so the run loop can log the writer PC.
    dbg_memw_addr: Option<u32>,
    dbg_memw_hit: Option<u16>,
    /// 68020/030 instruction cache model, present only when `[cpu] icache`
    /// opts in (the calibrated default timing assumes no cache model).
    icache: Option<Box<crate::cache::CpuCache>>,
    /// 68030 data cache model (`[cpu] dcache`).
    dcache: Option<Box<crate::cache::CpuCache>>,
    /// COPPERLINE_DBG_IRQ cached time window. Interrupt acknowledge can be hot
    /// during IRQ storms, so parse the environment once at construction.
    dbg_irq_window: Option<(f64, f64)>,
    /// Set by the sized-access fall-through around the recursive byte read
    /// for the odd second byte of an aligned word: an unmapped byte read
    /// with this set rides the 16-bit bus cycle its even partner already
    /// billed. Live only inside one access, never carried across a save
    /// state.
    unmapped_read_continues_word: bool,
    /// Whether the most recent instruction-stream read hit the icache
    /// model. The 68060 timing model gates superscalar pairing and branch
    /// folding on a cached fetch stream. Recomputed on every fetch, never
    /// carried across a save state.
    last_fetch_cache_hit: bool,
    /// True only if every opcode/extension/immediate fetch in the current
    /// instruction hit the icache. The 68020 timing tables' cache case is
    /// defined for the complete instruction being resident, not merely its
    /// opcode word.
    instruction_fetches_cached: bool,
    /// IPL level eligible for the next instruction-boundary decision, sampled
    /// at a CPU bus access. Bus-side deadline qualification and core poll
    /// markers determine which sample is consumed. Transient: re-sampled on
    /// every access, never serialized in file saves (a loaded state re-samples
    /// within one instruction).
    /// Exact rollback captures it in `MachineRollbackState`.
    sampled_irq_level: u8,
    /// Ordinary operand-read poll sample for stock 68000 instructions. The
    /// board's boundary-qualification sample remains separate above; this
    /// earlier candidate is used only by core-marked operand poll points.
    sampled_operand_irq_level: u8,
    /// The CPU model, rather than the active bus clock ratio, gates the
    /// additional 68000 poll candidates. The 68010 has the 68000's bus
    /// interface and samples its IPL pins at the same point of a bus cycle,
    /// so it takes them too. The Bus helper itself limits early candidates
    /// to the stock two-CPU-clocks-per-CCK path.
    m68000_ipl_poll: bool,
    /// The CPU has the 68020 family's pending-interrupt latch (see
    /// `ipl_latched_level`): every model from the 68EC020 up.
    ipl_latches_requests: bool,
    /// Set by the core's `ipl_hold_sample` poll-point marker: the current
    /// `sampled_irq_level` is the instruction's microcode poll value and
    /// later accesses in the same instruction must not re-latch it (e.g.
    /// RMW instructions poll during the final prefetch, BEFORE their
    /// writeback). Cleared when the boundary decision consumes the sample.
    /// File-save transient like `sampled_irq_level`; captured for rollback.
    ipl_sample_held: bool,
    /// 68020+ pending-interrupt latch (IPEND): the highest level above the
    /// status-register mask that an access sampled since the last
    /// instruction boundary. The processor takes a request it has
    /// recognised at the next boundary even if the IPL pins have dropped
    /// by then; a 68000 or 68010 only acts on the level it polls. Consumed
    /// by `refresh_irq_line`; saved like `sampled_irq_level`.
    ipl_latched_level: u8,
    /// The status register's interrupt mask at the last instruction
    /// boundary, which the latch above compares samples against. An
    /// instruction that lowers the mask (RTE, a move to SR) does so as it
    /// ends, so its own accesses still see the old mask.
    sr_ipl_mask: u8,
    /// Start PC of the instruction currently inside the core, used only by
    /// `COPPERLINE_DIAG_CPU_SYNC` to filter internal-cycle trace lines.
    diag_current_pc: u32,
    /// Mirror of `M68kMachine::jit_enabled` so `fast_mem` can gate the
    /// zero-cost fastmem window without reaching back up to the machine.
    jit_enabled: bool,
    /// The fastmem window, as (base, len), that the cache models keep no
    /// lines for: the core reads and writes it directly, past every
    /// `CpuBus` method, so a line held there would go stale. Set when
    /// `fast_mem` hands the window to a batch (dropping the lines it
    /// overlaps) and lifted after a batch that ran without it. Host-side
    /// bookkeeping, never serialized: a restore clears it, and the next
    /// window capture drops whatever lines the restored caches hold there.
    cache_free_window: Option<(u32, u32)>,
    cache_free_regions: [Option<(u32, u32)>; MAX_FAST_MEM_REGIONS],
    /// Whether `fast_mem` handed out the window during the current batch.
    window_offered: bool,
    /// Base of the fast-RAM bank the fastmem window covered last, which
    /// the window keeps while code runs outside fast RAM (`jit_fast_mem`).
    /// Emulated state: it decides which fast-RAM accesses allocate cache
    /// lines, so save states carry it (`MachineRuntimeState`).
    jit_window_bank: Option<u32>,
    /// Whether CACR has the 68040/060 layout (`cacr_040_layout`). Follows
    /// the core's CPU type like `address_mask`, so `cache_control` can
    /// decode CACR inside a JIT batch.
    cacr_040_layout: bool,
    /// Transient accounting inside one run_batch call, never snapshotted.
    jit_batch: Option<JitBatchTiming>,
    /// Cache exclusions, and the list of additional regions they mirror
    /// (`jit_recapture_extra_regions`), may be reused only within one CPU
    /// slice, until a peripheral write other than to the custom chips,
    /// RESET or a primary-bank change. Never caches a pointer.
    jit_cache_exclusions_current: bool,
    jit_bus_boundary: bool,
    /// The local memory the running batch was offered, for the accesses the
    /// core still sends through this bus (`jit_local_read`). Empty outside
    /// `run_batch`; descriptors only, never a pointer.
    jit_local: JitLocalMap,
    /// Address of the IDE data register the batch path is moving a DRQ
    /// block through (`latch_jit_data_port`), while the ordinary decode of
    /// that address still stands: any other shared-bus access, RESET, a
    /// batch without a data cycle or the end of the CPU slice drops it.
    /// Host bookkeeping, never serialized.
    jit_data_port: Option<u32>,
    /// Counts the accesses whose cost or effect depends on more than the
    /// CPU's own state and the bytes it reads: every write, chip-bus and
    /// device access, and every cycle the expansion bus or Ramsey times. An
    /// instruction that leaves it unchanged read only cache lines and
    /// plain ROM or fast RAM. The wait-loop skip proves its loops with it
    /// (`src/cpu/wait_loop.rs`). Host bookkeeping, never serialized.
    wait_impure: u32,
    /// The plain-memory reads that missed the cache models, as (address,
    /// size, value), recorded only while a wait loop is being proven.
    wait_reads: Option<Vec<(u32, u8, u32)>>,
}

/// Where a region the batch path reads directly lives.
#[derive(Clone, Copy)]
enum JitLocalBacking {
    Rom,
    ExtendedRom,
    MbRam,
    AccelRam,
    ZorroRam(usize),
    /// A device slot's plain boot ROM (`ZorroDevice::plain_rom`).
    BoardRom(usize),
}

#[derive(Clone, Copy)]
struct JitLocalRegion {
    base: u32,
    len: u32,
    writable: bool,
    backing: JitLocalBacking,
}

/// The primary window and the additional regions of one batch, in the
/// order the core was given them. `count` is zero outside `run_batch`.
#[derive(Clone, Copy)]
struct JitLocalMap {
    count: usize,
    regions: [JitLocalRegion; MAX_FAST_MEM_REGIONS + 1],
    /// Whether slot 0 holds the primary window; the additional regions
    /// follow it, or start there when the batch has no primary window.
    primary: bool,
    /// The additional regions as last captured in full, which later batches
    /// reuse while `CpuBus::jit_cache_exclusions_current` holds.
    captured_extra: [Option<JitLocalRegion>; MAX_FAST_MEM_REGIONS],
}

impl Default for JitLocalMap {
    fn default() -> Self {
        Self {
            count: 0,
            regions: [JitLocalRegion {
                base: 0,
                len: 0,
                writable: false,
                backing: JitLocalBacking::Rom,
            }; MAX_FAST_MEM_REGIONS + 1],
            primary: false,
            captured_extra: [None; MAX_FAST_MEM_REGIONS],
        }
    }
}

impl JitLocalMap {
    #[inline(always)]
    fn find(&self, addr: u32, size: u32) -> Option<(JitLocalRegion, usize)> {
        for region in &self.regions[..self.count] {
            let off = addr.wrapping_sub(region.base);
            if off < region.len && region.len - off >= size {
                return Some((*region, off as usize));
            }
        }
        None
    }

    #[inline]
    fn clear(&mut self) {
        self.count = 0;
        self.primary = false;
    }

    fn set_primary(&mut self, region: JitLocalRegion) {
        if !self.primary {
            // The additional regions arrived first: make room in slot 0.
            self.regions.copy_within(0..self.count, 1);
            self.count += 1;
            self.primary = true;
        }
        self.regions[0] = region;
    }

    fn set_extra(&mut self, extra: &[Option<JitLocalRegion>]) {
        self.count = usize::from(self.primary);
        for region in extra.iter().flatten() {
            self.regions[self.count] = *region;
            self.count += 1;
        }
    }
}

/// A fast-RAM bank the JIT fastmem window can cover (`CpuBus::jit_fast_mem`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FastRamBank {
    /// A configured Zorro RAM board's window.
    Zorro { base: u32, len: u32, idx: usize },
    /// Ramsey motherboard RAM.
    Motherboard,
    /// CPU-slot accelerator RAM.
    Accel,
}

pub fn build(
    bus: Bus,
    cpu_model: CpuModel,
    fpu_enabled: bool,
    cpu_clocks_per_cck: u32,
    unimplemented: crate::config::UnimplementedPolicy,
    _track_stopped_slice_progress: bool,
) -> Result<M68kMachine> {
    let mut machine = M68kMachine::new(bus, cpu_model, fpu_enabled)?;
    apply_unimplemented_policy(&mut machine.cpu, cpu_model, fpu_enabled, unimplemented);
    machine.cpu_clocks_per_cck = cpu_clocks_per_cck.max(1);
    machine
        .bus
        .bus
        .set_cpu_clocks_per_cck(machine.cpu_clocks_per_cck);
    Ok(machine)
}

/// Apply `[cpu] unimplemented` to the core. The 68060 dropped integer and
/// floating-point instructions from silicon for its 68060.library; the
/// 68040's FPU leaves the transcendental instructions, FMOVECR, packed
/// decimal and denormalized or unnormalized operands to the M68040FPSP in
/// 68040.library. "trap" raises their exceptions with the state frames those
/// packages read; "native" executes them in the core. The 68040 flag acts
/// only on a 68040 whose FPU is fitted.
fn apply_unimplemented_policy(
    cpu: &mut CpuCore,
    cpu_model: CpuModel,
    fpu_enabled: bool,
    unimplemented: crate::config::UnimplementedPolicy,
) {
    let native = unimplemented == crate::config::UnimplementedPolicy::Native;
    cpu.emulate_unimplemented_060 = native;
    cpu.emulate_unimplemented_040 = native;
    if native {
        return;
    }
    if cpu_model.is_68060() {
        log::info!(
            "68060 unimplemented instructions will trap faithfully: the OS \
             needs 68060.library (or set [cpu] unimplemented = \"native\")"
        );
    } else if cpu_model == CpuModel::M68040 && fpu_enabled {
        log::info!(
            "68040 unimplemented floating-point instructions and data types \
             will trap faithfully: the OS needs 68040.library (or set [cpu] \
             unimplemented = \"native\")"
        );
    }
}

impl M68kMachine {
    pub fn new(bus: Bus, cpu_model: CpuModel, fpu_enabled: bool) -> Result<Self> {
        let mut cpu = CpuCore::new();
        cpu.set_cpu_type(cpu_type_for_model(cpu_model));
        // The EC parts have no paged MMU, but the core types they run on
        // (060, LC040) may carry one. With it removed, translation never
        // engages: the EC060's TC, URP and SRP still take MOVEC without an
        // exception (the E/P bits are simply undefined), its PFLUSH is a
        // no-op and PLPA never changes An (MC68060UM appendix B.2).
        if !cpu_model.has_mmu() {
            cpu.has_pmmu = false;
        }
        cpu.address_mask = address_mask_for_model(cpu_model);
        // The 060 FPU (fitted or absent) is gated by PCR.DFP, which
        // `reset_cpu` sets on every reset -- including the one below.
        // Without an FPU the core models the MC68LC060/MC68EC060: PCR
        // identification $0431 and DFP held set against MOVEC writes.
        // A 68020/030 without an attached 68881/68882 routes cpID-1 F-line
        // opcodes to the Line-F exception inside the core. The precise path
        // additionally pre-empts them with `force_fpu_line_f_if_needed`
        // (which also covers the 68040, where the core models FPU absence
        // via the LC/EC types instead of this flag); the core-side flag is
        // what makes the batch/JIT path honour a missing FPU.
        cpu.fpu_present = fpu_enabled;

        let cacr_040 = cacr_040_layout(cpu.cpu_type);
        let mut machine = Self {
            cpu,
            snapshot_drives: Default::default(),
            bus: CpuBus {
                bus,
                address_mask: address_mask_for_model(cpu_model),
                dbg_memw_addr: crate::envcfg::var_os("COPPERLINE_DBG_MEMW").and_then(|s| {
                    s.to_str()
                        .map(|s| s.trim().trim_start_matches("0x"))
                        .and_then(|s| u32::from_str_radix(s, 16).ok())
                }),
                dbg_memw_hit: None,
                icache: None,
                dcache: None,
                dbg_irq_window: debug_irq_window_setting(),
                unmapped_read_continues_word: false,
                last_fetch_cache_hit: false,
                instruction_fetches_cached: false,
                sampled_irq_level: 0,
                sampled_operand_irq_level: 0,
                m68000_ipl_poll: matches!(cpu_model, CpuModel::M68000 | CpuModel::M68010),
                ipl_latches_requests: !matches!(cpu_model, CpuModel::M68000 | CpuModel::M68010),
                ipl_sample_held: false,
                ipl_latched_level: 0,
                sr_ipl_mask: 7,
                diag_current_pc: 0,
                jit_enabled: false,
                cache_free_window: None,
                cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
                window_offered: false,
                jit_window_bank: None,
                cacr_040_layout: cacr_040,
                jit_batch: None,
                jit_cache_exclusions_current: false,
                jit_bus_boundary: false,
                jit_local: JitLocalMap::default(),
                jit_data_port: None,
                wait_impure: 0,
                wait_reads: None,
            },
            fpu_enabled,
            jit_enabled: false,
            jit_clock_divisor_q16: JIT_CLOCK_DIVISOR_UNITY,
            jit_clock_carry_q16: 0,
            last_cacr: 0,
            dbg_ipl_main_cyc: 0,
            dbg_ipl_irq_cyc: 0,
            dbg_ipl_last_frame: 0,
            dbg_pc_hist: std::collections::BTreeMap::new(),
            dbg_pc_cyc: std::collections::HashMap::new(),
            dbg_in_window: false,
            dbg_pc_on: crate::envcfg::flag("COPPERLINE_DIAG_PCHIST"),
            dbg_pc_dumped: false,
            dbg_crash_ring: std::collections::VecDeque::with_capacity(65),
            dbg_crash_on: crate::envcfg::flag("COPPERLINE_DIAG_CRASH"),
            dbg_crash_dumped: false,
            dbg: crate::debugger::Debugger::from_env(address_mask_for_model(cpu_model)),
            ui_breaks: crate::debugger::InteractiveBreaks::new(address_mask_for_model(cpu_model)),
            ui_stop: None,
            ui_last_mmio_stop: None,
            ui_last_exception_stop: None,
            ui_last_this_task: None,
            ui_loadseg_tracker: crate::amigaos::LibraryTracker::default(),
            coverage: None,
            coverage_arm: None,
            coverage_loaded: None,
            coverage_owner: None,
            ui_pc_history: [0; UI_PC_HISTORY_CAP],
            ui_pc_history_next: 0,
            ui_pc_history_len: 0,
            ui_pc_history_enabled: false,
            ui_trace: None,
            #[cfg(feature = "control")]
            profile_samples: None,
            dbg_prev_dmacon: 0,
            dbg_prev_fc: 0,
            dbg_fc_count: 0,
            sync_cck_on: sync_cck_enabled_setting(),
            cpu_clocks_per_cck: 2,
            cpu_clock_carry: 0,
            stop_poll_phase: None,
            dbg_sched_on: crate::envcfg::flag("COPPERLINE_DIAG_SCHED"),
            dbg_sched_top_vpos: 0,
            dbg_sched_top_frame: 0,
            dbg_sched_top_counter: 0,
            dbg_sched_render_vpos: 0,
            dbg_sched_render_frame: 0,
            dbg_sched_b8_vpos: 0,
            dbg_sched_b8_frame: 0,
            dbg_sched_capturing: false,
            dbg_sched_bhist: std::collections::BTreeMap::new(),
            dbg_sched_bhist_dumped: false,
            dbg_sched_loop_dumped: false,
            dbg_sched_vec_return_pc: [0; 8],
            dbg_sched_vec_entry_cck: [0; 8],
            dbg_sched_vec_entry_vpos: [0; 8],
            dbg_sched_vec_entry_hpos: [0; 8],
            dbg_sched_vec30_prev_pc: 0,
            dbg_sched_vec30_prev_cck: 0,
            dbg_sched_vec30_cost: std::collections::HashMap::new(),
            dbg_sched_vec30_runs: 0,
            dbg_sched_vec30_cost_dumped: false,
            dbg_fc_addr: crate::envcfg::var("COPPERLINE_DBG_FC")
                .and_then(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()),
            dbg_ipl_on: crate::envcfg::flag("COPPERLINE_DIAG_IPL"),
            dbg_spren_on: crate::envcfg::flag("COPPERLINE_DBG_SPREN"),
        };
        // The 68020+ has a 3-clock chip-bus cycle (vs the 68000's 4); tell the
        // bus so it bills the shorter post-grant tail (write-posting).
        let short_bus = !machine.cpu.is_pre_68020;
        machine.bus.bus.set_cpu_short_bus_cycle(short_bus);
        machine.sync_dbg_mmio_watches();
        machine.reset_cpu();
        Ok(machine)
    }

    /// Mirror the headless debugger's `COPPERLINE_DBG_MMIO` ranges into the
    /// Bus, whose CPU access path records their hits.
    fn sync_dbg_mmio_watches(&mut self) {
        let watches = self
            .dbg
            .as_ref()
            .map(|dbg| dbg.mmio.clone())
            .unwrap_or_default();
        self.bus.bus.set_dbg_mmio_watches(&watches);
    }

    /// COPPERLINE_DBG_MMIO: log each CPU access the last instruction made
    /// to a watched range, stamped where the access happened. Each line
    /// counts as a hit against COPPERLINE_DBG_MAXHITS, and the
    /// AFTER/UNTIL window applies to the access time.
    fn debug_log_mmio_hits(&mut self) {
        if self.dbg.as_ref().is_none_or(|dbg| dbg.mmio.is_empty()) {
            return;
        }
        for hit in self.bus.bus.take_dbg_mmio_hits() {
            let Some(dbg) = self.dbg.as_mut() else {
                return;
            };
            let secs = hit.seconds();
            if !dbg.enabled_at(secs) {
                continue;
            }
            dbg.hits += 1;
            log::info!("DBG {} t={secs:.6}", hit.describe());
        }
    }

    // COPPERLINE_DIAG_PCHIST: histogram the CPU PC during the gear/loading window
    // (38..42s emulated) to locate the DMS decrunch hot loop, then dump the top
    // PCs (with the instruction words there) once the window closes.
    fn dbg_record_pc(&mut self) {
        let secs = self.bus.bus.emulated_seconds();
        let start = crate::envcfg::var("COPPERLINE_DIAG_PCHIST_START")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(38.0);
        self.dbg_in_window = (start..start + 4.0).contains(&secs);
        if self.dbg_in_window {
            *self.dbg_pc_hist.entry(self.cpu.pc).or_insert(0) += 1;
        } else if secs >= start + 4.0 && !self.dbg_pc_dumped && !self.dbg_pc_hist.is_empty() {
            self.dbg_pc_dumped = true;
            let total: u64 = self.dbg_pc_hist.values().sum();
            let mut top: Vec<(u32, u64)> =
                self.dbg_pc_hist.iter().map(|(&pc, &n)| (pc, n)).collect();
            top.sort_by_key(|b| std::cmp::Reverse(b.1));
            log::info!(
                "pchist gear-window total_samples={total} unique_pc={}",
                top.len()
            );
            for (pc, n) in top.iter().take(30) {
                let w0 = self.bus.bus.peek_word_any(*pc);
                let w1 = self.bus.bus.peek_word_any(pc.wrapping_add(2));
                let pct = *n as f64 / total as f64 * 100.0;
                let cyc = self.dbg_pc_cyc.get(pc).copied().unwrap_or(0);
                let cyc_per = cyc as f64 / *n as f64;
                log::info!("pchist PC={pc:#010X} n={n:8} ({pct:5.2}%) cyc/instr={cyc_per:5.2} words={w0:04X} {w1:04X}");
            }
        }
    }

    // COPPERLINE_DIAG_CRASH: keep a short history of (pc, opcode, A7) and dump
    // it when the CPU executes a sustained run of zero opcodes from chip RAM
    // (real empty memory -- a single 0x0000 opcode is a valid ORI.B #imm,D0) or
    // when a blit is armed to write low memory. Catches "demo jumped into empty
    // memory" and exception-vector corruption crashes with the path that led
    // there.
    fn dbg_record_crash_path(&mut self) {
        if self.dbg_crash_dumped {
            return;
        }
        let pc = self.cpu.pc;
        let opcode = self.bus.bus.peek_word_any(pc);
        // Require a run of zero words at and after the PC: 8 consecutive zero
        // words cannot be real code (ORI.B #0,D0 spam), only empty memory.
        let pc_in_chip_ram = (pc as usize) < self.bus.bus.mem.chip_ram.len();
        let in_empty_memory = pc_in_chip_ram
            && opcode == 0
            && (1..8).all(|k| self.bus.bus.peek_chip_word(pc as usize + k * 2) == 0);
        let came_from_code = self
            .dbg_crash_ring
            .back()
            .map(|&(_, op, _)| op != 0)
            .unwrap_or(false);
        // Also trigger when the bus flags a blit aimed at the vector table /
        // low memory: dump the code path that programmed it.
        let lowmem_blit = self.bus.bus.diag_lowmem_blit;
        if lowmem_blit {
            self.bus.bus.diag_lowmem_blit = false;
        }
        if lowmem_blit || (in_empty_memory && came_from_code) {
            self.dbg_crash_dumped = true;
            let secs = self.bus.bus.emulated_seconds();
            let reason = if lowmem_blit {
                "low-memory blitter destination"
            } else {
                "zero-opcode chip RAM"
            };
            log::warn!(
                "CRASH: {reason} at PC={:#010X} t={:.4}s SR={:#06X}",
                pc,
                secs,
                self.cpu.get_sr(),
            );
            log::warn!(
                "  INTREQ={:#06X} INTENA={:#06X} DMACON={:#06X} blitter_busy={}",
                self.bus.bus.paula.intreq,
                self.bus.bus.paula.intena,
                self.bus.bus.agnus.dmacon,
                self.bus.bus.blitter.busy,
            );
            if lowmem_blit {
                let b = &self.bus.bus.blitter;
                let line = b.bltcon1 & 0x0001 != 0;
                let writes = if line { "C-gated line" } else { "D-channel" };
                log::warn!(
                    "  blit {writes} con0={:#06X} con1={:#06X} apt={:#08X} bpt={:#08X} cpt={:#08X} dpt={:#08X} dmod={}",
                    b.bltcon0,
                    b.bltcon1,
                    b.bltapt,
                    b.bltbpt,
                    b.bltcpt,
                    b.bltdpt,
                    b.bltdmod,
                );
            }
            for reg in 0..8 {
                log::warn!(
                    "  D{reg}={:#010X} A{reg}={:#010X}",
                    self.cpu.d(reg),
                    self.cpu.a(reg)
                );
            }
            let sp = self.cpu.a(7);
            let mut stack = String::new();
            for k in 0..24 {
                stack.push_str(&format!(
                    "{:04X} ",
                    self.bus.bus.peek_word_any(sp.wrapping_add(k * 2))
                ));
            }
            log::warn!("  stack @A7={sp:#010X}: {stack}");
            // Hexdump the code around the crash site and around the most recent
            // distinct PC pages in the history, so operands (not just opcodes)
            // are visible.
            let mut bases: Vec<u32> = self
                .dbg_crash_ring
                .iter()
                .map(|&(p, _, _)| p & !0x3F)
                .collect();
            bases.push(pc & !0x3F);
            bases.sort_unstable();
            bases.dedup();
            for base in bases {
                let mut row = String::new();
                for k in 0..32 {
                    row.push_str(&format!(
                        "{:04X} ",
                        self.bus.bus.peek_word_any(base.wrapping_add(k * 2))
                    ));
                }
                log::warn!("  mem {base:#010X}: {row}");
            }
            for &(p, op, a7) in self.dbg_crash_ring.iter() {
                log::warn!("  path: PC={p:#010X} op={op:04X} A7={a7:#010X}");
            }
        }
        self.dbg_crash_ring.push_back((pc, opcode, self.cpu.a(7)));
        if self.dbg_crash_ring.len() > 64 {
            self.dbg_crash_ring.pop_front();
        }
    }

    /// COPPERLINE_DBG_*: per-instruction debugger work done before the CPU steps.
    /// Handles instruction tracing and PC breakpoints, and (when watchpoints
    /// are configured) returns a snapshot of the watched memory words so the
    /// post-step pass can detect writes. Returns `Some(empty)` when an Exec-list
    /// check still needs the post-step pass, and `None` when no post-step work
    /// is active.
    fn debug_before_step(&mut self) -> Option<Vec<(u32, u16)>> {
        let secs = self.bus.bus.emulated_seconds();
        if !self.dbg.as_ref().is_some_and(|d| d.enabled_at(secs)) {
            return None;
        }
        self.maybe_dump_copper(secs);
        self.maybe_dump_ram(secs);
        self.maybe_arm_headless_alert_break(secs);
        self.debug_check_headless_exception(secs);
        let pc = self.cpu.pc;

        if let Some((trace_full, lo, hi)) = self
            .dbg
            .as_ref()
            .filter(|d| d.trace)
            .map(|d| (d.trace_full, d.trace_lo, d.trace_hi))
        {
            let in_window = pc >= lo && pc <= hi;
            let trace_lines = self.dbg.as_ref().map(|d| d.trace_lines).unwrap_or(0);
            if in_window && trace_lines < DEBUG_TRACE_LINE_CAP {
                let bus = &self.bus.bus;
                let (text, _len) = crate::disasm::disassemble(
                    |addr| bus.peek_word_any(addr),
                    pc,
                    self.cpu.cpu_type,
                );
                if trace_full {
                    // COPPERLINE_DBG_TRACE_FULL: a fixed-width, all-hex record of
                    // the full register file and CCR, for line-by-line diffing
                    // against a reference 68000 trace. `op` is the raw opcode word.
                    let op = self.bus.bus.peek_word_any(pc);
                    let d: Vec<String> = (0..8).map(|i| format!("{:08X}", self.cpu.d(i))).collect();
                    let a: Vec<String> = (0..8).map(|i| format!("{:08X}", self.cpu.a(i))).collect();
                    log::info!(
                        "ft pc={pc:06X} op={op:04X} ccr={:02X} \
                         d={} {} {} {} {} {} {} {} a={} {} {} {} {} {} {} {} | {text}",
                        self.cpu.get_ccr(),
                        d[0],
                        d[1],
                        d[2],
                        d[3],
                        d[4],
                        d[5],
                        d[6],
                        d[7],
                        a[0],
                        a[1],
                        a[2],
                        a[3],
                        a[4],
                        a[5],
                        a[6],
                        a[7],
                    );
                } else {
                    log::info!(
                        "dbg trace t={secs:.5} pc={pc:#010X} {text:<30} \
                         d0={:#X} d1={:#X} d2={:#X} d7={:#X} a0={:#X} a1={:#X} a2={:#X} a4={:#X} a7={:#X}",
                        self.cpu.d(0),
                        self.cpu.d(1),
                        self.cpu.d(2),
                        self.cpu.d(7),
                        self.cpu.a(0),
                        self.cpu.a(1),
                        self.cpu.a(2),
                        self.cpu.a(4),
                        self.cpu.a(7),
                    );
                }
                if let Some(d) = self.dbg.as_mut() {
                    d.trace_lines += 1;
                }
            }
        }

        if self.dbg.as_ref().is_some_and(|d| d.alert_break == Some(pc)) {
            let code = self.cpu.d(7);
            let decoded = crate::debugger::guru_decode(code);
            self.debug_report(
                &format!("ALERT pc={pc:#010X} code={code:#010X} {decoded}"),
                secs,
            );
        } else if self.dbg.as_ref().is_some_and(|d| d.is_breakpoint(pc)) {
            self.debug_report(&format!("BREAK pc={pc:#010X}"), secs);
        }

        let watch_words: Vec<u32> = self
            .dbg
            .as_ref()
            .map(|d| {
                d.watches
                    .iter()
                    .flat_map(|w| {
                        let base = w.addr & !1;
                        let count = ((w.addr & 1) + w.len).div_ceil(2);
                        (0..count).map(move |k| base + k * 2)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let listcheck_pending = self
            .dbg
            .as_ref()
            .is_some_and(|d| !d.listcheck.is_empty() && !d.listcheck_reported);
        if watch_words.is_empty() && !listcheck_pending {
            return None;
        }
        Some(
            watch_words
                .into_iter()
                .map(|addr| (addr, self.bus.bus.peek_word_any(addr)))
                .collect(),
        )
    }

    fn debug_check_headless_exception(&mut self, secs: f64) {
        let Some(vector) = self.cpu.last_exception_vector else {
            return;
        };
        let Ok(vector) = u16::try_from(vector) else {
            return;
        };
        if !self.dbg.as_ref().is_some_and(|d| d.catches_vector(vector)) {
            return;
        }
        self.cpu.last_exception_vector = None;
        let name = crate::debugger::exception_vector_name(vector);
        let frame = self.debug_exception_frame_summary(vector);
        self.debug_report(&format!("CATCH {name} vector={vector} {frame}"), secs);
    }

    fn debug_exception_frame_summary(&self, vector: u16) -> String {
        let sp = self.cpu.a(7);
        let word = |off: u32| self.bus.bus.peek_word_any(sp.wrapping_add(off));
        let stacked_sr = word(0);
        let stacked_pc = (u32::from(word(2)) << 16) | u32::from(word(4));
        let opcode = self.bus.bus.peek_word_any(stacked_pc);
        let mut stack = String::new();
        for k in 0..8 {
            stack.push_str(&format!(" {:04X}", word(k * 2)));
        }

        if matches!(vector, 2 | 3) && self.cpu.cpu_type == CpuType::M68000 {
            let access = (u32::from(word(6)) << 16) | u32::from(word(8));
            return format!(
                "frame_sr={stacked_sr:#06X} frame_pc={stacked_pc:#010X} \
                 frame_op={opcode:04X} access={access:#010X} stack@a7={sp:#010X}:{stack}"
            );
        }

        if self.cpu.cpu_type == CpuType::M68000 {
            return format!(
                "frame_sr={stacked_sr:#06X} frame_pc={stacked_pc:#010X} \
                 frame_op={opcode:04X} stack@a7={sp:#010X}:{stack}"
            );
        }

        let format_vector = word(6);
        format!(
            "frame_sr={stacked_sr:#06X} frame_pc={stacked_pc:#010X} \
             frame_op={opcode:04X} fmtvec={format_vector:#06X} stack@a7={sp:#010X}:{stack}"
        )
    }

    fn maybe_arm_headless_alert_break(&mut self, secs: f64) {
        if !self
            .dbg
            .as_ref()
            .is_some_and(|d| d.catch_alert && d.alert_break.is_none())
        {
            return;
        }
        let bus = &self.bus.bus;
        let peek8 = |addr: u32| {
            let word = bus.peek_word_any(addr & !1);
            if addr & 1 == 0 {
                (word >> 8) as u8
            } else {
                word as u8
            }
        };
        let peek32 = |addr: u32| {
            (u32::from(bus.peek_word_any(addr)) << 16)
                | u32::from(bus.peek_word_any(addr.wrapping_add(2)))
        };
        let os = crate::amigaos::OsMemory {
            peek8: &peek8,
            peek32: &peek32,
        };
        let Ok(execbase) = os.exec_base() else {
            return;
        };
        // exec.library Alert() is at LVO -108. The jump-table entry itself
        // executes with D7 holding the alert code, so a PC break there reports
        // the same information as the interactive CATCHALERT command.
        let pc = execbase.wrapping_sub(108) & self.cpu.address_mask;
        if let Some(dbg) = self.dbg.as_mut() {
            dbg.alert_break = Some(pc);
        }
        log::info!(
            "dbg catchalert armed: execbase={execbase:#010X} alert_pc={pc:#010X} t={secs:.5}"
        );
    }

    /// COPPERLINE_DBG_COPPER: disassemble the active Copper list once, the first
    /// time the debugger is active. Reads through the CPU's own memory decode
    /// so chip-RAM mirrors resolve, and stops at the end-of-list WAIT.
    fn maybe_dump_copper(&mut self, secs: f64) {
        let Some(req) = self
            .dbg
            .as_ref()
            .filter(|d| !d.copper_dumped)
            .and_then(|d| d.copper_dump.clone())
        else {
            return;
        };
        let cop1lc = self.bus.bus.agnus.cop1lc;
        let coppc = self.bus.bus.copper.pc();
        // "auto" prefers the COP1LC reload pointer (the list start); if a
        // program has not set it yet, fall back to the live Copper PC.
        let start = req.addr.unwrap_or(if cop1lc != 0 { cop1lc } else { coppc });
        let bus = &self.bus.bus;
        let lines = crate::disasm::dump_copper_list(
            |addr| bus.peek_copper_word(addr),
            start,
            req.count as usize,
        );
        log::info!(
            "dbg copper list @ {start:#010X} ({} instrs) cop1lc={cop1lc:#010X} coppc={coppc:#010X} t={secs:.5}",
            lines.len()
        );
        for (addr, text) in &lines {
            log::info!("  {addr:#010X}: {text}");
        }
        if let Some(d) = self.dbg.as_mut() {
            d.copper_dumped = true;
        }
    }

    /// COPPERLINE_DBG_RAMDUMP: write a memory region to a file once, the first
    /// time the debugger is active. Reads through the CPU's own memory decode
    /// so chip-RAM mirrors resolve.
    fn maybe_dump_ram(&mut self, secs: f64) {
        let Some(req) = self
            .dbg
            .as_ref()
            .filter(|d| !d.ram_dumped)
            .and_then(|d| d.ram_dump.clone())
        else {
            return;
        };
        let bus = &self.bus.bus;
        let mut data = Vec::with_capacity(req.len as usize);
        let mut addr = req.addr & !1;
        while (data.len() as u32) < req.len {
            let word = bus.peek_word_any(addr);
            data.push((word >> 8) as u8);
            data.push(word as u8);
            addr = addr.wrapping_add(2);
        }
        data.truncate(req.len as usize);
        match std::fs::write(&req.path, &data) {
            Ok(()) => log::info!(
                "dbg ram dump: {} bytes from {:#08X} -> {} t={secs:.5}",
                req.len,
                req.addr,
                req.path
            ),
            Err(e) => log::warn!("dbg ram dump to {} failed: {e}", req.path),
        }
        if let Some(d) = self.dbg.as_mut() {
            d.ram_dumped = true;
        }
    }

    /// Compare watched memory against the pre-step snapshot and report writes.
    /// COPPERLINE_DBG_SPREN: when the DMACON sprite-DMA-enable bit transitions from
    /// set to clear, log the instruction that did it (ppc) and the full register
    /// set, so the scene-transition trigger that kills the wolf can be traced.
    /// Bounded by COPPERLINE_DBG_AFTER/UNTIL emulated seconds.
    /// COPPERLINE_DBG_FC=ADDR(hex): log every change of the 16-bit word at ADDR
    /// (read via the CPU's own address decode, so memory mirrors are honored),
    /// with emulated time, plus a running change count. Used to measure a demo
    /// frame counter's increment rate. Bounded by COPPERLINE_DBG_AFTER/UNTIL.
    fn debug_check_frame_counter(&mut self) {
        let Some(addr) = self.dbg_fc_addr else {
            return;
        };
        let val = self.bus.peek_word(addr);
        if val == self.dbg_prev_fc {
            return;
        }
        self.dbg_prev_fc = val;
        let secs = self.bus.bus.emulated_seconds();
        let after = crate::envcfg::var("COPPERLINE_DBG_AFTER")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        let until = crate::envcfg::var("COPPERLINE_DBG_UNTIL")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(f64::INFINITY);
        if secs >= after && secs < until {
            self.dbg_fc_count += 1;
            log::info!(
                "fc {addr:#08X}={val:#06X} ({val}) secs={secs:.5} f={} writer_pc={:#010X} change#{}",
                self.bus.bus.emulated_frames(),
                self.cpu.ppc,
                self.dbg_fc_count,
            );
        }
    }

    /// COPPERLINE_DBG_MEMW=ADDR(hex): when the watched word is written by the CPU,
    /// log the writer PC, the new value, emulated time and frame. Bounded by
    /// COPPERLINE_DBG_AFTER/UNTIL. Catches the actual instruction (self.cpu.ppc is
    /// the PC of the instruction that just executed the write).
    fn debug_check_memw(&mut self) {
        let Some(val) = self.bus.dbg_memw_hit.take() else {
            return;
        };
        let secs = self.bus.bus.emulated_seconds();
        let after = crate::envcfg::var("COPPERLINE_DBG_AFTER")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        let until = crate::envcfg::var("COPPERLINE_DBG_UNTIL")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(f64::INFINITY);
        if secs >= after && secs < until {
            let addr = self.bus.dbg_memw_addr.unwrap_or(0);
            log::info!(
                "memw {addr:#08X}={val:#06X} ({val}) secs={secs:.5} f={} writer_pc={:#010X}",
                self.bus.bus.emulated_frames(),
                self.cpu.ppc,
            );
        }
    }

    /// COPPERLINE_DIAG_IPL: accumulate CPU cycles by whether the instruction ran in
    /// an interrupt handler (IPL mask > 0) or main code (IPL 0), and log the split
    /// at each frame boundary. Bounded by COPPERLINE_DBG_AFTER/UNTIL.
    fn debug_check_ipl(&mut self, ipl_before: u16, cycles: u32) {
        if !self.dbg_ipl_on {
            return;
        }
        if ipl_before > 0 {
            self.dbg_ipl_irq_cyc = self.dbg_ipl_irq_cyc.saturating_add(cycles as u64);
        } else {
            self.dbg_ipl_main_cyc = self.dbg_ipl_main_cyc.saturating_add(cycles as u64);
        }
        let frame = self.bus.bus.emulated_frames();
        if frame != self.dbg_ipl_last_frame {
            let secs = self.bus.bus.emulated_seconds();
            let after = crate::envcfg::var("COPPERLINE_DBG_AFTER")
                .and_then(|s| s.trim().parse::<f64>().ok())
                .unwrap_or(0.0);
            let until = crate::envcfg::var("COPPERLINE_DBG_UNTIL")
                .and_then(|s| s.trim().parse::<f64>().ok())
                .unwrap_or(f64::INFINITY);
            if secs >= after && secs < until {
                log::info!(
                    "ipl frame={} main_cyc={} irq_cyc={}",
                    self.dbg_ipl_last_frame,
                    self.dbg_ipl_main_cyc,
                    self.dbg_ipl_irq_cyc,
                );
            }
            self.dbg_ipl_main_cyc = 0;
            self.dbg_ipl_irq_cyc = 0;
            self.dbg_ipl_last_frame = frame;
        }
    }

    /// COPPERLINE_DIAG_SCHED: trace a cooperative scheduler iteration. Called
    /// with the PC about to execute. At the loop top it snapshots the beam and
    /// frame counter; at the frame-skip nudge check it logs how far the beam
    /// advanced during the callback and whether the iteration crossed a vblank.
    fn debug_check_sched(&mut self, pc: u32) {
        if !self.dbg_sched_on {
            return;
        }
        const LOOP_TOP: u32 = 0x00C0_3374;
        const NUDGE: u32 = 0x00C0_33BE;
        // 0xC035D2: the VERTB server's `addq.l #1,$C09580` -- the instant the
        // frame counter increments. Logging its beam position tells us the
        // vblank->loop-top startup latency that eats the frame budget.
        const COUNTER_INC: u32 = 0x00C0_35D2;
        // 0xC0339C: instruction right after `jsr (a1)` returns -- the render
        // callback is done. 0xC033B8: after the SET SOFT yield to task B has
        // returned. Together they split the per-frame window into render time and
        // task-B time.
        const RENDER_DONE: u32 = 0x00C0_339C;
        const SOFTINT_RET: u32 = 0x00C0_33B8;
        // 0xC03702: the RTE that completes the cooperative switch INTO task B
        // (the loader). The top of the freshly-loaded task-B stack holds SR then
        // the loader's resume PC -- logging it reveals the loader's main loop /
        // yield point, which sizes each decrunch slice.
        const SWITCH_B_RTE: u32 = 0x00C0_3702;
        let is_bp = pc == LOOP_TOP
            || pc == NUDGE
            || pc == COUNTER_INC
            || pc == RENDER_DONE
            || pc == SOFTINT_RET
            || pc == SWITCH_B_RTE;
        // Exception entries surface here at the handler's first instruction
        // (the dispatch already pushed [SR][return PC] at a7).
        let vec_entry = self.cpu.last_exception_vector.take();
        let in_flight = self.dbg_sched_vec_return_pc.iter().any(|&p| p != 0);
        // Fast path: when not capturing the task-B span nor timing an
        // interrupt handler, only the five breakpoint PCs and exception
        // entries matter.
        if !self.dbg_sched_capturing && !is_bp && vec_entry.is_none() && !in_flight {
            return;
        }
        let secs = self.bus.bus.emulated_seconds();
        let after = crate::envcfg::var("COPPERLINE_DBG_AFTER")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        let until = crate::envcfg::var("COPPERLINE_DBG_UNTIL")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(f64::INFINITY);
        if secs < after || secs >= until {
            return;
        }
        if let Some(vector) = vec_entry {
            let sp = self.cpu.a(7);
            let return_pc = (u32::from(self.bus.bus.peek_word_any(sp.wrapping_add(2))) << 16)
                | u32::from(self.bus.bus.peek_word_any(sp.wrapping_add(4)));
            log::info!(
                "sched vec={} secs={secs:.5} v={} h={} return_pc={return_pc:#010X}",
                vector,
                self.bus.bus.agnus.vpos,
                self.bus.bus.agnus.hpos,
            );
            // Autovectors 25..31 = IPL levels 1..7.
            if (25..=31).contains(&vector) {
                let level = (vector - 24) as usize;
                self.dbg_sched_vec_return_pc[level] = return_pc;
                self.dbg_sched_vec_entry_cck[level] = self.bus.bus.emulated_cck();
                self.dbg_sched_vec_entry_vpos[level] = self.bus.bus.agnus.vpos;
                self.dbg_sched_vec_entry_hpos[level] = self.bus.bus.agnus.hpos;
                if level == 6 {
                    self.dbg_sched_vec30_prev_pc = pc;
                    self.dbg_sched_vec30_prev_cck = self.dbg_sched_vec_entry_cck[level];
                }
            }
        } else if in_flight {
            let now_cck = self.bus.bus.emulated_cck();
            if self.dbg_sched_vec_return_pc[6] != 0 {
                // Bill the level-6 instruction that just retired (prev_pc)
                // with the cck the bus advanced since it started;
                // slice-boundary chipset catch-up rides on whichever
                // instruction spans it.
                let cost = self
                    .dbg_sched_vec30_cost
                    .entry(self.dbg_sched_vec30_prev_pc)
                    .or_insert((0, 0));
                cost.0 += 1;
                cost.1 += now_cck.saturating_sub(self.dbg_sched_vec30_prev_cck);
                if pc != self.dbg_sched_vec_return_pc[6] {
                    self.dbg_sched_vec30_prev_pc = pc;
                    self.dbg_sched_vec30_prev_cck = now_cck;
                }
            }
            for level in 1..8usize {
                if self.dbg_sched_vec_return_pc[level] == 0
                    || pc != self.dbg_sched_vec_return_pc[level]
                {
                    continue;
                }
                self.dbg_sched_vec_return_pc[level] = 0;
                log::info!(
                    "sched vecdur level={level} secs={secs:.5} cck={} entry(v={} h={}) exit(v={} h={})",
                    now_cck.saturating_sub(self.dbg_sched_vec_entry_cck[level]),
                    self.dbg_sched_vec_entry_vpos[level],
                    self.dbg_sched_vec_entry_hpos[level],
                    self.bus.bus.agnus.vpos,
                    self.bus.bus.agnus.hpos,
                );
                if level != 6 {
                    continue;
                }
                self.dbg_sched_vec30_runs += 1;
                if self.dbg_sched_vec30_runs == 40 && !self.dbg_sched_vec30_cost_dumped {
                    self.dbg_sched_vec30_cost_dumped = true;
                    let mut rows: Vec<(u32, u64, u64)> = self
                        .dbg_sched_vec30_cost
                        .iter()
                        .map(|(&p, &(n, cck))| (p, n, cck))
                        .collect();
                    rows.sort_by_key(|r| r.0);
                    log::info!("sched vec30-cost over {} runs:", self.dbg_sched_vec30_runs);
                    for (p, n, cck) in rows {
                        log::info!(
                            "sched vec30-cost PC={p:#010X} op={:04X} n={n} avg_cck={:.2}",
                            self.bus.bus.peek_word_any(p),
                            cck as f64 / n as f64,
                        );
                    }
                }
            }
        }
        // While inside the render-done -> task-B-return span, histogram every PC
        // so we can see what task B (and the interrupt handlers that fire in the
        // window) actually execute.
        if self.dbg_sched_capturing {
            *self.dbg_sched_bhist.entry(pc).or_insert(0) += 1;
        }
        if !is_bp {
            return;
        }
        // $C09580 is the VERTB-incremented frame counter watched by this diagnostic.
        let counter = self.bus.peek_word(0x00C0_9582); // low word of the long
        let vpos = self.bus.bus.agnus.vpos;
        let hpos = self.bus.bus.agnus.hpos;
        let frame = self.bus.bus.emulated_frames();
        if pc == COUNTER_INC {
            log::info!("sched vertb-inc secs={secs:.5} f={frame} v={vpos} h={hpos}");
            return;
        }
        if pc == SWITCH_B_RTE {
            // a7 -> [SR][resume PC]; the loader resumes at the longword at a7+2.
            // The loader's registers are live here (the switch restored them), so
            // a1/a3 are the decrunch dest/source: their per-frame deltas measure
            // how much the loader decrunches per beam-bounded slice.
            let sp = self.cpu.a(7);
            let hi = self.bus.bus.peek_word_any(sp.wrapping_add(2));
            let lo = self.bus.bus.peek_word_any(sp.wrapping_add(4));
            let resume = (u32::from(hi) << 16) | u32::from(lo);
            log::info!(
                "sched loader-resume secs={secs:.5} pc={resume:#010X} dest={:#010X} src={:#010X} end={:#010X}",
                self.cpu.a(1),
                self.cpu.a(3),
                self.cpu.a(2),
            );
            return;
        }
        if pc == LOOP_TOP {
            if !self.dbg_sched_loop_dumped {
                self.dbg_sched_loop_dumped = true;
                let mut words = String::new();
                for i in 0..56u32 {
                    let a = LOOP_TOP.wrapping_add(i * 2);
                    words.push_str(&format!(" {:04X}", self.bus.bus.peek_word_any(a)));
                }
                log::info!("sched loop-code {LOOP_TOP:#010X}..:{words}");
                let mut words = String::new();
                for i in 0..72u32 {
                    let a = 0x00C0_3580u32.wrapping_add(i * 2);
                    words.push_str(&format!(" {:04X}", self.bus.bus.peek_word_any(a)));
                }
                log::info!("sched vertb-code 0x00C03580..:{words}");
            }
            self.dbg_sched_top_vpos = vpos;
            self.dbg_sched_top_frame = frame;
            self.dbg_sched_top_counter = counter;
            return;
        }
        if pc == RENDER_DONE {
            self.dbg_sched_render_vpos = vpos;
            self.dbg_sched_render_frame = frame;
            // Start histogramming the task-B (depacker) window: render-done -> b8.
            self.dbg_sched_capturing = true;
            return;
        }
        if pc == SOFTINT_RET {
            self.dbg_sched_b8_vpos = vpos;
            self.dbg_sched_b8_frame = frame;
            self.dbg_sched_capturing = false;
            if !self.dbg_sched_bhist_dumped && !self.dbg_sched_bhist.is_empty() {
                self.dbg_sched_bhist_dumped = true;
                let total: u64 = self.dbg_sched_bhist.values().sum();
                let mut top: Vec<(u32, u64)> =
                    self.dbg_sched_bhist.iter().map(|(&p, &n)| (p, n)).collect();
                top.sort_by_key(|b| std::cmp::Reverse(b.1));
                log::info!("sched taskB-window total={total} unique_pc={}", top.len());
                for (p, n) in top.iter().take(25) {
                    let w0 = self.bus.bus.peek_word_any(*p);
                    let w1 = self.bus.bus.peek_word_any(p.wrapping_add(2));
                    let pct = *n as f64 / total as f64 * 100.0;
                    log::info!(
                        "sched taskB PC={p:#010X} n={n:6} ({pct:5.2}%) words={w0:04X} {w1:04X}"
                    );
                }
            }
            return;
        }
        // pc == NUDGE: report the iteration span and its render / task-B split,
        // plus the pacing-gate state: the live frame counter, d2 (the target
        // the wait loop compares against), and the scene descriptor's step.
        let frame_delta = frame.wrapping_sub(self.dbg_sched_top_frame);
        let counter_delta = counter.wrapping_sub(self.dbg_sched_top_counter);
        let peek_long = |bus: &crate::bus::Bus, addr: u32| -> u32 {
            (u32::from(bus.peek_word_any(addr)) << 16)
                | u32::from(bus.peek_word_any(addr.wrapping_add(2)))
        };
        let counter_live = peek_long(&self.bus.bus, 0x00C0_9580);
        let descriptor = peek_long(&self.bus.bus, 0x00C0_9578);
        let step = if descriptor != 0 {
            peek_long(&self.bus.bus, descriptor)
        } else {
            0
        };
        log::info!(
            "sched iter secs={secs:.5} top(f={} v={}) render(f={} v={}) b8(f={} v={}) \
             nudge(f={} v={}) frame_delta={} counter_delta={} crossed_vblank={} d2={:#X} \
             counter={counter_live:#X} step={step} desc={descriptor:#010X}",
            self.dbg_sched_top_frame,
            self.dbg_sched_top_vpos,
            self.dbg_sched_render_frame,
            self.dbg_sched_render_vpos,
            self.dbg_sched_b8_frame,
            self.dbg_sched_b8_vpos,
            frame,
            vpos,
            frame_delta,
            counter_delta,
            frame_delta > 0,
            self.cpu.d(2),
        );
    }

    fn debug_check_spren_clear(&mut self) {
        if !self.dbg_spren_on {
            return;
        }
        const SPREN: u16 = 0x0020;
        let dmacon = self.bus.bus.debug_dmacon();
        let prev = self.dbg_prev_dmacon;
        self.dbg_prev_dmacon = dmacon;
        if prev & SPREN != 0 && dmacon & SPREN == 0 {
            let secs = self.bus.bus.emulated_seconds();
            let after = crate::envcfg::var("COPPERLINE_DBG_AFTER")
                .and_then(|s| s.trim().parse::<f64>().ok())
                .unwrap_or(0.0);
            let until = crate::envcfg::var("COPPERLINE_DBG_UNTIL")
                .and_then(|s| s.trim().parse::<f64>().ok())
                .unwrap_or(f64::INFINITY);
            if secs >= after && secs < until {
                self.debug_report(
                    &format!(
                        "SPREN-CLEAR dmacon {prev:#06X}->{dmacon:#06X} writer_pc={:#010X}",
                        self.cpu.ppc
                    ),
                    secs,
                );
            }
        }
    }

    fn debug_after_step(&mut self, snapshot: Vec<(u32, u16)>) {
        let secs = self.bus.bus.emulated_seconds();
        for (addr, old) in snapshot {
            let new = self.bus.bus.peek_word_any(addr);
            if new != old {
                // ppc is the PC of the instruction that just executed (and
                // therefore did the write).
                let writer = self.cpu.ppc;
                self.debug_report(
                    &format!("WATCH {addr:#010X} {old:04X}->{new:04X} by pc={writer:#010X}"),
                    secs,
                );
            }
        }
        self.debug_check_exec_lists(secs);
    }

    /// COPPERLINE_DBG_LISTCHECK: after each instruction in the window, walk
    /// the configured exec List headers and report the first instruction
    /// after which a node is linked twice (within one list or across the
    /// listed lists) or a chain no longer terminates.
    fn debug_check_exec_lists(&mut self, secs: f64) {
        const NODE_LIMIT: usize = 4096;
        let headers: Vec<u32> = match self.dbg.as_ref() {
            Some(d) if !d.listcheck.is_empty() && !d.listcheck_reported => d.listcheck.clone(),
            _ => return,
        };
        let violation = crate::debugger::find_exec_list_violation(&headers, NODE_LIMIT, |addr| {
            (u32::from(self.bus.bus.peek_word_any(addr)) << 16)
                | u32::from(self.bus.bus.peek_word_any(addr.wrapping_add(2)))
        });
        if let Some(violation) = violation {
            let text = match violation {
                crate::debugger::ExecListViolation::Duplicate {
                    node,
                    first_head,
                    second_head,
                } => format!(
                    "LISTCHECK node {node:#010X} linked twice (lists {first_head:#010X} and {second_head:#010X}) by pc={:#010X}",
                    self.cpu.ppc
                ),
                crate::debugger::ExecListViolation::Unterminated { head, limit } => format!(
                    "LISTCHECK list {head:#010X} unterminated (>{limit} nodes) by pc={:#010X}",
                    self.cpu.ppc
                ),
            };
            self.debug_report(&text, secs);
            if let Some(d) = self.dbg.as_mut() {
                d.listcheck_reported = true;
            }
        }
    }

    /// Emit a debugger hit: the event line, full register set, configured
    /// memory dumps, and (when COPPERLINE_DBG_SHOT is set) a screenshot of the
    /// current frame. Counts toward the hit budget.
    fn debug_report(&mut self, detail: &str, secs: f64) {
        let frame = self.bus.bus.emulated_frames();
        log::info!(
            "DBG {detail} t={secs:.5} f={frame} v={} h={} sr={:#06X} pc={:#010X}",
            self.bus.bus.agnus.vpos,
            self.bus.bus.agnus.hpos,
            self.cpu.get_sr(),
            self.cpu.pc,
        );
        for reg in 0..8 {
            log::info!(
                "  D{reg}={:#010X}  A{reg}={:#010X}",
                self.cpu.d(reg),
                self.cpu.a(reg)
            );
        }
        log::info!("  {}", self.bus.bus.debug_display_state());
        let dumps: Vec<(u32, u32)> = self
            .dbg
            .as_ref()
            .map(|d| d.dumps.clone())
            .unwrap_or_default();
        for (addr, words) in dumps {
            let mut row = String::new();
            for k in 0..words {
                row.push_str(&format!(
                    "{:04X} ",
                    self.bus.bus.peek_word_any(addr + k * 2)
                ));
            }
            log::info!("  mem {addr:#010X}: {row}");
        }
        self.debug_screenshot();
        if let Some(d) = self.dbg.as_mut() {
            d.hits += 1;
        }
    }

    /// Render the current (last completed) frame and save it, if COPPERLINE_DBG_SHOT
    /// is configured. Used to capture exactly what is on screen at a hit.
    fn debug_screenshot(&mut self) {
        let Some(path) = self.dbg.as_mut().and_then(|d| d.next_shot_path()) else {
            return;
        };
        let mut fb = vec![0u32; crate::video::MAX_CANVAS_PIXELS];
        crate::video::bitplane::render(&mut self.bus.bus, &mut fb);
        let geometry = self.bus.bus.frame_geometry();
        let canvas_scale = self.bus.bus.frame_canvas_scale();
        let canvas_width = crate::video::FB_WIDTH * canvas_scale;
        let mut present_rows = geometry.visible_lines;
        if !geometry.programmable {
            let visible_start = self.bus.bus.frame_visible_start_vpos();
            crate::video::present_common::center_present_frame_for_visible_start(
                &mut fb,
                visible_start,
            );
        } else {
            if let Some((src_x0, src_w)) = self.bus.bus.frame_presentation_h_window() {
                crate::screenshot::stretch_rows_x_window(
                    &mut fb,
                    canvas_width,
                    geometry.visible_lines,
                    src_x0 * canvas_scale as i32,
                    src_w * canvas_scale as u32,
                );
            } else if geometry.line_cck != 227 {
                crate::screenshot::stretch_rows_x(
                    &mut fb,
                    canvas_width,
                    geometry.visible_lines,
                    geometry.line_cck,
                    227,
                );
            }
            present_rows = crate::video::present_common::apply_presentation_v_window(
                &mut fb,
                canvas_width,
                geometry.visible_lines,
                self.bus.bus.frame_presentation_v_window(),
            );
        }
        match crate::screenshot::save_scaled_y(
            std::path::Path::new(&path),
            &fb,
            canvas_width as u32,
            present_rows as u32,
            (crate::video::capture_height() * canvas_scale) as u32,
        ) {
            Ok(()) => log::info!("  screenshot: {path}"),
            Err(e) => log::warn!("  screenshot failed ({path}): {e:#}"),
        }
    }

    pub fn bus(&self) -> &Bus {
        &self.bus.bus
    }

    pub fn bus_mut(&mut self) -> &mut Bus {
        &mut self.bus.bus
    }

    fn runtime_state(&self) -> MachineRuntimeState {
        MachineRuntimeState {
            last_cacr: self.last_cacr,
            sync_cck_on: self.sync_cck_on,
            cpu_clocks_per_cck: self.cpu_clocks_per_cck,
            cpu_clock_carry: self.cpu_clock_carry,
            stop_poll_phase: self.stop_poll_phase,
            jit_window_bank: self.bus.jit_window_bank,
            // A JIT machine keeps no sample (CpuBus::sample_ipl), but the
            // state it writes may be resumed by the precise core, whose
            // first boundary holds the live level to this one. Hand it the
            // level a sample taken now would latch, as switching JIT off
            // does.
            sampled_irq_level: Some(if self.jit_enabled {
                self.bus.ipl_sample_now()
            } else {
                self.bus.sampled_irq_level
            }),
            ipl_sample_held: Some(self.bus.ipl_sample_held),
            ipl_latched_level: Some(self.bus.ipl_latched_level),
        }
    }

    /// Serialize the machine's emulated state (CPU core, timing carries,
    /// cache models, Bus) into `w` as positional bincode, in the fixed
    /// component order `apply_state` reads back. This is the in-process
    /// snapshot form (reverse debugging, run-ahead, netplay rollback): fast,
    /// unframed, and only ever read by the build that wrote it. Files use
    /// `write_chunks`. Host-side state (debugger instrumentation, sinks,
    /// trace files) is not written. Any instruction boundary will do,
    /// mid-frame included: `apply_state` clears the renderer's capture
    /// buffers and blocks the field it resumes inside (see the module doc in
    /// src/savestate.rs), while the rollback form (`write_rollback_state`)
    /// keeps them, so a rewind inside a field still presents that field.
    pub(crate) fn write_state<W: std::io::Write>(&self, w: &mut W) -> Result<()> {
        serialize_component(w, &self.cpu, "CPU core")?;
        serialize_component(w, &self.runtime_state(), "machine runtime")?;
        serialize_component(w, &self.bus.icache, "icache")?;
        serialize_component(w, &self.bus.dcache, "dcache")?;
        self.snapshot_drives
            .scope(|| serialize_component(w, &self.bus.bus, "bus"))?;
        Ok(())
    }

    /// The file-format counterpart of `write_state`: the same components as
    /// tagged, versioned chunks, with the `Bus` split by subsystem
    /// (`savestate::chunk` lists them) and streamed chunk by chunk, so the
    /// save holds at most one block of payload beyond the machine itself.
    /// Same snapshot-point rules. Hands the writer back for `finish`.
    pub(crate) fn write_chunks<W: std::io::Write>(
        &self,
        mut out: chunk::ChunkWriter<W>,
    ) -> Result<chunk::ChunkWriter<W>> {
        out.value(&chunk::CPU, &self.cpu)?;
        out.value(&chunk::MACH, &self.runtime_state())?;
        out.value(&chunk::ICAC, &self.bus.icache)?;
        out.value(&chunk::DCAC, &self.bus.dcache)?;
        out.value(&chunk::BROM, &board_rom::BoardRoms::of(&self.bus.bus))?;
        split::BusSplitter::split(&self.bus.bus, out).map_err(|e| anyhow!("serializing bus: {e}"))
    }

    /// Counterpart of `write_chunks`: decode every chunk as it arrives on
    /// `stream` (upgrading chunks written at older versions through
    /// `migrations`), then swap the machine onto the restored state exactly
    /// as `apply_state` does. The live machine is untouched if any chunk
    /// fails to decode.
    pub(crate) fn apply_chunks<R: std::io::Read>(
        &mut self,
        stream: R,
        migrations: &[chunk::Migration],
    ) -> Result<()> {
        self.apply_chunks_with_rollback(stream, migrations, None)
    }

    pub(crate) fn apply_chunks_with_rollback<R: std::io::Read>(
        &mut self,
        stream: R,
        migrations: &[chunk::Migration],
        rollback: Option<MachineRollbackState>,
    ) -> Result<()> {
        let mut components = Components::default();
        let mut joiner = split::BusJoiner::new(stream, migrations, &mut components);
        let restored: std::result::Result<Bus, _> = serde::Deserialize::deserialize(&mut joiner);
        let seen = joiner.seen().to_vec();
        let bus = match restored {
            Ok(bus) => {
                joiner.finish()?;
                bus
            }
            Err(e) => {
                drop(joiner);
                // Refused firmware stopped the stream: report why in full.
                if let Some(mismatch) = components.board_rom_mismatch.take() {
                    return Err(mismatch);
                }
                // serde reports a required field a chunk lacks as "missing
                // field `name`"; say which chunk should have carried it,
                // or that the chunk itself is absent.
                let text = e.to_string();
                let field = text
                    .strip_prefix("missing field `")
                    .and_then(|rest| rest.strip_suffix('`'));
                return Err(match field {
                    Some(field) => {
                        let spec = chunk::chunk_for_field(field);
                        let name = chunk::tag_name(spec.tag);
                        if seen.contains(&spec.tag) {
                            anyhow!("the {name} chunk ({}) has no `{field}` field", spec.name)
                        } else {
                            anyhow!("state has no {name} chunk ({})", spec.name)
                        }
                    }
                    None => anyhow!("restoring the bus from its chunks: {text}"),
                });
            }
        };
        // A required chunk whose fields all happened to default would have
        // slipped past the visitor; name it anyway.
        if let Some(missing) =
            chunk::bus_chunks().find(|spec| spec.required && !seen.contains(&spec.tag))
        {
            bail!(
                "state has no {} chunk ({})",
                chunk::tag_name(missing.tag),
                missing.name
            );
        }
        let cpu = Components::need(components.cpu, &chunk::CPU)?;
        let runtime = Components::need(components.runtime, &chunk::MACH)?;
        let icache = Components::need(components.icache, &chunk::ICAC)?;
        let dcache = Components::need(components.dcache, &chunk::DCAC)?;
        let unchecked = board_rom::unchecked_warning(&bus, components.board_roms.as_ref());
        self.adopt_state(
            RestoredState {
                cpu,
                runtime,
                icache,
                dcache,
                bus,
            },
            rollback,
        )?;
        if let Some(warning) = unchecked {
            log::warn!("{warning}");
        }
        Ok(())
    }

    pub(crate) fn rollback_latches(&self) -> MachineRollbackState {
        MachineRollbackState {
            bus: self.bus.bus.rollback_state(),
            sampled_irq_level: self.bus.sampled_irq_level,
            ipl_sample_held: self.bus.ipl_sample_held,
            ipl_latched_level: self.bus.ipl_latched_level,
        }
    }

    pub(crate) fn write_rollback_state<W: std::io::Write>(&self, w: &mut W) -> Result<()> {
        serialize_component(w, &self.rollback_latches(), "rollback latches")?;
        self.write_state(w)
    }

    pub(crate) fn apply_rollback_state<R: std::io::Read>(&mut self, r: &mut R) -> Result<()> {
        let runtime = deserialize_component(r, "rollback latches")?;
        self.apply_state_inner(r, Some(runtime))
    }

    /// Counterpart of `write_state`: parse every component from `r`, then
    /// swap the machine onto the restored state. The live machine is left
    /// untouched if any component fails to parse. Host resources (audio and
    /// serial sinks, blitter trace file) move across to the restored Bus;
    /// debugger state and breakpoints stay live.
    pub(crate) fn apply_state<R: std::io::Read>(&mut self, r: &mut R) -> Result<()> {
        self.apply_state_inner(r, None)
    }

    fn apply_state_inner<R: std::io::Read>(
        &mut self,
        r: &mut R,
        rollback: Option<MachineRollbackState>,
    ) -> Result<()> {
        let state = RestoredState {
            cpu: deserialize_component(r, "CPU core")?,
            runtime: deserialize_component(r, "machine runtime")?,
            icache: deserialize_component(r, "icache")?,
            dcache: deserialize_component(r, "dcache")?,
            bus: self
                .snapshot_drives
                .scope(|| deserialize_component(r, "bus"))?,
        };
        self.adopt_state(state, rollback)
    }

    /// Swap the machine onto a fully parsed state. Host resources (audio
    /// and serial sinks, blitter trace file) move across to the restored
    /// Bus; debugger state and breakpoints stay live.
    fn adopt_state(
        &mut self,
        state: RestoredState,
        rollback: Option<MachineRollbackState>,
    ) -> Result<()> {
        let RestoredState {
            cpu,
            runtime,
            icache,
            dcache,
            mut bus,
        } = state;

        bus.wire_buster()?;
        bus.adopt_host_resources(&mut self.bus.bus)?;
        bus.adopt_ui_debug_state(&mut self.bus.bus);
        // The interrupt sample belongs to the restored timeline, never to
        // the one being abandoned: take it from the state, or the reset
        // values for a state that predates the fields.
        self.bus.sampled_irq_level = runtime.sampled_irq_level.unwrap_or(0);
        self.bus.ipl_sample_held = runtime.ipl_sample_held.unwrap_or(false);
        self.bus.ipl_latched_level = runtime.ipl_latched_level.unwrap_or(0);
        if let Some(rollback) = rollback {
            bus.restore_rollback_state(rollback.bus);
            self.bus.sampled_irq_level = rollback.sampled_irq_level;
            self.bus.ipl_sample_held = rollback.ipl_sample_held;
            self.bus.ipl_latched_level = rollback.ipl_latched_level;
        } else {
            bus.reset_transient_video_after_state_load();
        }
        bus.reset_transient_diagnostics_after_state_load();
        // The CPU model travels with the state (cpu_type, timing tables, and
        // address_mask all live in CpuCore); keep the bus adapter's mask copy
        // in step so external decode agrees with the restored core.
        self.bus.address_mask = cpu.address_mask;
        self.bus.cacr_040_layout = cacr_040_layout(cpu.cpu_type);
        self.cpu = cpu;
        self.bus.m68000_ipl_poll = matches!(self.cpu.cpu_type, CpuType::M68000 | CpuType::M68010);
        self.bus.ipl_latches_requests =
            !matches!(self.cpu.cpu_type, CpuType::M68000 | CpuType::M68010);
        self.bus.sampled_operand_irq_level = 0;
        self.bus.bus = bus;
        // The cache is silicon, not dynamic state: a CPU that has one keeps it
        // across a restore. Snapshots taken with the cache modelled carry warm
        // line contents (used as-is for byte-identical replay); ones that
        // predate cache modelling - or were captured with it disabled - have
        // None, so we keep the live machine's (cold) cache rather than dropping
        // it, then re-derive its enable/freeze flags from the restored CACR.
        self.bus.icache = icache.or_else(|| self.bus.icache.take());
        self.bus.dcache = dcache.or_else(|| self.bus.dcache.take());
        // The restored caches may hold lines for the window bank (a state
        // saved by a precise run, or between JIT batches that ran without
        // the window, caches it), so forget the cache-free window: the next
        // capture drops those lines before the core writes the window.
        self.bus.cache_free_window = None;
        self.bus.cache_free_regions = [None; MAX_FAST_MEM_REGIONS];
        self.bus.jit_cache_exclusions_current = false;
        self.last_cacr = runtime.last_cacr;
        self.sync_cck_on = runtime.sync_cck_on;
        self.cpu_clocks_per_cck = runtime.cpu_clocks_per_cck;
        self.cpu_clock_carry = runtime.cpu_clock_carry;
        self.stop_poll_phase = runtime.stop_poll_phase;
        self.bus.jit_window_bank = runtime.jit_window_bank;
        // The short-bus-cycle flag is derived from the (restored) CPU model and
        // not serialized, so re-establish it here.
        let short_bus = !self.cpu.is_pre_68020;
        self.bus.bus.set_cpu_short_bus_cycle(short_bus);
        // apply_state runs outside the per-instruction loop that pushes CACR
        // into the cache models, so force a re-sync now: a cache kept cold from
        // above still holds power-on (disabled) flags until CACR is applied.
        if self.bus.icache.is_some() || self.bus.dcache.is_some() {
            self.last_cacr = !self.cpu.cacr;
            self.apply_cacr_updates();
        }
        // Re-baseline the interactive stop conditions on the restored
        // timeline: watch compare values and the scheduled-task pointer
        // describe state, so carrying pre-restore baselines over would
        // fire phantom hits on the first step after a restore.
        self.ui_rebaseline_watches();
        self.ui_last_this_task = self.ui_peek_this_task();
        let addrs: Vec<u32> = self.ui_breaks.watches.iter().map(|w| w.addr).collect();
        self.bus.bus.set_ui_mem_watches(&addrs);
        Ok(())
    }

    pub fn pc(&self) -> u32 {
        self.cpu.pc
    }

    /// PC of the most recently retired instruction (the "previous PC").
    /// Reverse debugging credits a watched-memory change to this PC, matching
    /// the `COPPERLINE_DBG_WATCH` writer attribution.
    pub fn ppc(&self) -> u32 {
        self.cpu.ppc
    }

    pub fn sr(&self) -> u16 {
        self.cpu.get_sr()
    }

    /// The vector base register (always 0 on a 68000).
    pub fn vbr(&self) -> u32 {
        self.cpu.vbr
    }

    /// Press the freezer cartridge's button: the bus snapshots the
    /// register shadows, points the level-7 vector under the current VBR
    /// at the monitor and raises the non-maskable interrupt, taken at the
    /// next instruction boundary. Returns the monitor's entry address.
    pub fn cartridge_freeze(&mut self) -> Result<u32, crate::cartridge::FreezeError> {
        let vbr = self.cpu.vbr;
        self.bus.bus.cartridge_freeze(vbr)
    }

    pub fn a(&self, reg: usize) -> u32 {
        self.cpu.a(reg)
    }

    /// The user stack pointer: A7 in user mode, the banked USP while the
    /// CPU is in supervisor mode. AmigaOS tasks run in user mode, so this
    /// is the running task's own stack pointer even when the snapshot
    /// lands inside an interrupt.
    pub fn usp(&self) -> u32 {
        self.cpu.get_usp()
    }

    /// The master stack pointer, on the CPUs that bank one (the 68020,
    /// 68030 and 68040 families; the 68060 has a single supervisor
    /// stack): A7 in master mode, else the banked MSP. An interrupt taken
    /// in master mode leaves its real frame on this stack.
    pub fn msp(&self) -> Option<u32> {
        matches!(
            self.cpu.cpu_type,
            CpuType::M68EC020
                | CpuType::M68020
                | CpuType::M68EC030
                | CpuType::M68030
                | CpuType::M68EC040
                | CpuType::M68LC040
                | CpuType::M68040
        )
        .then(|| {
            if self.cpu.s_flag != 0 && self.cpu.m_flag != 0 {
                self.cpu.a(7)
            } else {
                self.cpu.sp[6]
            }
        })
    }

    pub fn d(&self, reg: usize) -> u32 {
        self.cpu.d(reg)
    }

    /// Return one GDB-style core register: D0-D7, A0-A7, SR, PC.
    pub fn debug_register(&self, reg: usize) -> Option<u32> {
        match reg {
            0..=7 => Some(self.cpu.d(reg)),
            8..=15 => Some(self.cpu.a(reg - 8)),
            16 => Some(u32::from(self.cpu.get_sr())),
            17 => Some(self.cpu.pc),
            _ => None,
        }
    }

    /// Raw 80-bit FPU registers and the three control registers, when an
    /// FPU is fitted. The `(sign+exponent, mantissa)` form is exact and
    /// stable for debugger protocols.
    pub fn debug_fpu_registers(&self) -> Option<DebugFpuRegisters> {
        self.fpu_enabled.then(|| {
            (
                self.cpu.fpr.map(|f| (f.sign_exp, f.mantissa)),
                self.cpu.fpcr,
                self.cpu.fpsr,
                self.cpu.fpiar,
            )
        })
    }

    /// Restore the architectural CPU state from a WinUAE save state.
    pub(crate) fn import_uss_cpu(&mut self, state: &crate::uss::CpuState) {
        for (reg, &value) in state.registers.iter().enumerate() {
            self.cpu.dar[reg] = value;
        }
        self.cpu.set_sr(state.sr);
        self.cpu.write_control_register(0x800, state.usp);
        self.cpu.write_control_register(0x804, state.isp);
        self.cpu.write_control_register(0x803, state.msp);
        self.cpu.dfc = state.dfc;
        self.cpu.sfc = state.sfc;
        self.cpu.vbr = state.vbr;
        self.cpu.caar = state.caar;
        self.cpu.cacr = state.cacr;
        self.cpu.jump(state.pc);
        self.cpu.invalidate_prefetch();
        self.cpu.stopped = u32::from(state.stopped);
        self.cpu_clock_carry = 0;
        self.stop_poll_phase = None;
    }

    /// Set one GDB-style core register: D0-D7, A0-A7, SR, PC.
    pub fn debug_set_register(&mut self, reg: usize, value: u32) -> bool {
        match reg {
            0..=7 => self.cpu.set_d(reg, value),
            8..=15 => self.cpu.set_a(reg - 8, value),
            16 => self.cpu.set_sr(value as u16),
            17 => {
                self.cpu.pc = value & self.bus.address_mask;
                self.cpu.invalidate_prefetch();
            }
            _ => return false,
        }
        true
    }

    /// Side-effect-free CPU-visible memory read for remote debuggers. This
    /// respects the current address width and boot ROM overlay, but does not
    /// access device registers or charge bus time.
    pub fn debug_read_memory(&self, addr: u32, len: usize) -> Vec<u8> {
        (0..len)
            .map(|idx| self.bus.peek_byte(addr.wrapping_add(idx as u32)))
            .collect()
    }

    /// Side-effect-free CPU-visible memory write for remote debuggers. Only
    /// RAM-backed regions are mutated; ROM, overlay ROM, and device windows are
    /// ignored. Returns the number of bytes actually written.
    pub fn debug_write_memory(&mut self, addr: u32, bytes: &[u8]) -> usize {
        let mut written = 0usize;
        for (idx, byte) in bytes.iter().enumerate() {
            if self
                .bus
                .debug_write_byte(addr.wrapping_add(idx as u32), *byte)
            {
                written += 1;
            }
        }
        written
    }

    /// Whether `debug_write_memory` would change the byte at `addr`: true
    /// for the RAM banks and the freezer cartridge's bank, false for ROM,
    /// overlay ROM, WCS, and device windows. Lets an editor refuse a
    /// read-only byte before anything is typed into it.
    pub fn debug_memory_writable(&self, addr: u32) -> bool {
        self.bus.debug_memory_writable(addr)
    }

    pub fn cpu_type(&self) -> CpuType {
        self.cpu.cpu_type
    }

    /// CPU clocks per colour clock for the running machine. Restored by
    /// `apply_state`, so the host pacing math can be re-derived after a load
    /// that swaps in a differently-clocked CPU.
    pub fn cpu_clocks_per_cck(&self) -> u32 {
        self.cpu_clocks_per_cck
    }

    #[cfg(feature = "control")]
    fn profile_registers(&self) -> [u32; crate::profile::samples::REGISTER_COUNT] {
        let mut registers = [0; crate::profile::samples::REGISTER_COUNT];
        for reg in 0..8 {
            registers[reg] = self.cpu.d(reg);
            registers[reg + 8] = self.cpu.a(reg);
        }
        registers[16] = u32::from(self.cpu.get_sr());
        registers
    }

    #[cfg(feature = "control")]
    fn profile_sample_start(
        &self,
        pc: u32,
        bus_wait_cck: u64,
    ) -> Option<crate::profile::samples::SampleStart> {
        self.profile_samples.as_ref().map(|sampler| {
            sampler.start(
                pc & self.cpu.address_mask,
                self.profile_registers(),
                bus_wait_cck,
                self.bus.bus.slice_bus_advanced_cck(),
            )
        })
    }

    #[cfg(feature = "control")]
    fn profile_finish_instruction_sample(
        &mut self,
        start: crate::profile::samples::SampleStart,
        instruction_cck: u32,
    ) {
        if let Some(sampler) = self.profile_samples.as_mut() {
            sampler.finish_instruction(start, instruction_cck, &self.bus.bus);
        }
    }

    #[cfg(feature = "control")]
    fn profile_finish_irq_sample(
        &mut self,
        start: crate::profile::samples::SampleStart,
        instruction_cck: u32,
        level: u8,
        vector: u16,
    ) {
        if let Some(sampler) = self.profile_samples.as_mut() {
            sampler.finish_irq(
                start,
                instruction_cck,
                crate::profile::samples::IrqInfo { level, vector },
                &self.bus.bus,
            );
        }
    }

    #[cfg(feature = "control")]
    pub fn start_profile_samples(
        &mut self,
        unwind: Option<crate::profile::samples::CompactUnwindTable>,
        code_ranges: Vec<(u32, u32)>,
        registers: bool,
    ) {
        self.profile_samples = Some(crate::profile::samples::InstructionSampler::new(
            unwind,
            code_ranges,
            registers,
        ));
        self.note_jit_debug_fallback();
    }

    #[cfg(feature = "control")]
    pub fn stop_profile_samples(&mut self) {
        self.profile_samples = None;
    }

    #[cfg(feature = "control")]
    pub fn profile_samples_dropped(&self) -> u64 {
        self.profile_samples
            .as_ref()
            .map_or(0, crate::profile::samples::InstructionSampler::dropped)
    }

    #[cfg(feature = "control")]
    pub fn take_profile_samples(&mut self) -> Vec<crate::profile::samples::InstructionSample> {
        self.profile_samples
            .as_mut()
            .map(crate::profile::samples::InstructionSampler::take)
            .unwrap_or_default()
    }

    #[cfg(feature = "control")]
    pub fn discard_profile_samples(&mut self) {
        if let Some(sampler) = self.profile_samples.as_mut() {
            sampler.clear();
        }
    }

    /// Arm the coverage counter over `ranges` (`(base, size)` runtime
    /// extents; empty counts every address, bounded). Returns false, and
    /// leaves the running collector alone, when one is already armed: the
    /// CLI run and a `profile.start` capture cannot share the counters.
    pub fn start_coverage(&mut self, ranges: &[(u32, u32)]) -> bool {
        if self.coverage.is_some() {
            return false;
        }
        self.coverage = Some(crate::coverage::CoverageCollector::new(ranges));
        self.coverage_owner = None;
        self.note_jit_debug_fallback();
        true
    }

    /// Disarm and hand back the counters.
    pub fn stop_coverage(&mut self) -> Option<crate::coverage::CoverageCollector> {
        self.coverage_owner = None;
        self.coverage.take()
    }

    pub fn coverage_active(&self) -> bool {
        self.coverage.is_some()
    }

    /// The counters so far, while armed.
    pub fn coverage_snapshot(&self) -> Option<crate::coverage::CoverageData> {
        self.coverage
            .as_ref()
            .map(crate::coverage::CoverageCollector::snapshot)
    }

    #[cfg(test)]
    pub fn coverage_hit_for_test(&mut self, pc: u32) {
        if let Some(coverage) = self.coverage.as_mut() {
            coverage.hit(pc);
        }
    }

    /// Start counting the moment the guest loads program `name`
    /// (case-insensitive command name): the collector is created over the
    /// segments whose hunk index `code_hunks` marks as code (every segment
    /// when none is). Returns false when the counters are busy.
    pub fn arm_coverage_on_load(&mut self, name: String, code_hunks: Vec<bool>) -> bool {
        if self.coverage.is_some() || self.coverage_arm.is_some() {
            return false;
        }
        let mut tracker = crate::amigaos::LibraryTracker::default();
        crate::amigaos::with_bus_memory(&self.bus.bus, |os| tracker.arm(os));
        self.coverage_arm = Some(CoverageArm {
            name,
            code_hunks,
            tracker,
        });
        self.coverage_loaded = None;
        self.note_jit_debug_fallback();
        true
    }

    pub fn cancel_coverage_arm(&mut self) {
        self.coverage_arm = None;
    }

    /// The segments of the program an arm just caught, once.
    pub fn take_coverage_loaded(&mut self) -> Option<Vec<(u32, u32)>> {
        self.coverage_loaded.take()
    }

    /// Before an instruction: did the guest just load the awaited program?
    /// Side-effect-free peeks, paid only while an arm is pending.
    fn coverage_check_load(&mut self) {
        let Some(arm) = self.coverage_arm.as_mut() else {
            return;
        };
        let tracker = &mut arm.tracker;
        let name = &arm.name;
        let caught = crate::amigaos::with_bus_memory(&self.bus.bus, |os| {
            let module = tracker
                .observe(os)
                .filter(|module| module.name.eq_ignore_ascii_case(name))?;
            let segments = module
                .segments
                .iter()
                .map(|seg| (seg.start, seg.size))
                .collect::<Vec<(u32, u32)>>();
            let owner = os
                .process_seglist_slot(module.task)
                .map(|slot| CoverageOwner {
                    slot,
                    seglist: module.seglist,
                });
            Some((segments, owner))
        });
        let Some((segments, owner)) = caught else {
            return;
        };
        let mut ranges: Vec<(u32, u32)> = segments
            .iter()
            .enumerate()
            .filter(|(index, _)| arm.code_hunks.get(*index).copied().unwrap_or(true))
            .map(|(_, range)| *range)
            .collect();
        if ranges.is_empty() {
            ranges = segments.clone();
        }
        self.coverage = Some(crate::coverage::CoverageCollector::new(&ranges));
        self.coverage_loaded = Some(segments);
        self.coverage_owner = owner;
        self.coverage_arm = None;
    }

    /// One retired instruction at `pc` for an armed coverage counter.
    #[inline]
    fn coverage_retire(&mut self, pc: u32) {
        let Some(coverage) = self.coverage.as_mut() else {
            return;
        };
        if let Some(owner) = self.coverage_owner {
            let bus = &self.bus.bus;
            let named = (u32::from(bus.peek_word_any(owner.slot)) << 16)
                | u32::from(bus.peek_word_any(owner.slot.wrapping_add(2)));
            if named != owner.seglist {
                self.coverage_owner = None;
                coverage.close();
            }
        }
        coverage.hit(pc & self.cpu.address_mask);
    }

    /// Whether the CPU is halted in STOP waiting for an interrupt.
    pub fn stopped(&self) -> bool {
        self.cpu.stopped != 0
    }

    /// The debugger window's breakpoint/watchpoint set (read-only view).
    /// Enable/disable the recent-PC ring (cleared on enable). Recording
    /// costs one array write per retired instruction, so it only runs
    /// while a debug window has it on.
    pub fn ui_set_pc_history_enabled(&mut self, enabled: bool) {
        if enabled && !self.ui_pc_history_enabled {
            self.ui_pc_history_len = 0;
            self.ui_pc_history_next = 0;
        }
        self.ui_pc_history_enabled = enabled;
    }

    /// Whether the recent-PC ring is recording. The debug workspace reports
    /// it per inspector: the ring is armed on the machine, so a machine
    /// built after the inspector opened comes up without it.
    pub fn ui_pc_history_enabled(&self) -> bool {
        self.ui_pc_history_enabled
    }

    /// The recent-PC ring, oldest first.
    pub fn ui_pc_history(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.ui_pc_history_len);
        let start = (self.ui_pc_history_next + UI_PC_HISTORY_CAP - self.ui_pc_history_len)
            % UI_PC_HISTORY_CAP;
        for i in 0..self.ui_pc_history_len {
            out.push(self.ui_pc_history[(start + i) % UI_PC_HISTORY_CAP]);
        }
        out
    }

    /// Reset every word watchpoint's compare value to the live memory
    /// contents (used after timeline jumps).
    pub fn ui_rebaseline_watches(&mut self) {
        for i in 0..self.ui_breaks.watches.len() {
            let addr = self.ui_breaks.watches[i].addr;
            self.ui_breaks.watches[i].last = self.bus.bus.peek_word_any(addr);
        }
    }

    /// Start a runtime instruction trace to `path`, replacing any
    /// running one. `cap` bounds the file (a final marker line notes a
    /// cap-stop). Costs a disassembly and a buffered write per retired
    /// instruction while active.
    pub fn ui_trace_start(&mut self, path: std::path::PathBuf, cap: u64) -> std::io::Result<()> {
        crate::paths::ensure_parent(&path)?;
        let file = std::fs::File::create(&path)?;
        self.ui_trace = Some(UiTrace {
            writer: std::io::BufWriter::new(file),
            path,
            lines: 0,
            cap: cap.max(1),
        });
        Ok(())
    }

    /// Stop the runtime trace, flushing it. Returns (path, lines).
    pub fn ui_trace_stop(&mut self) -> Option<(std::path::PathBuf, u64)> {
        use std::io::Write;
        let mut trace = self.ui_trace.take()?;
        let _ = trace.writer.flush();
        Some((trace.path, trace.lines))
    }

    /// The running trace's path and line count, if one is active.
    pub fn ui_trace_status(&self) -> Option<(&std::path::Path, u64)> {
        self.ui_trace
            .as_ref()
            .map(|trace| (trace.path.as_path(), trace.lines))
    }

    /// Arm a waveform (VCD) capture on the machine, replacing any
    /// existing one. See src/waveform.rs.
    pub fn ui_wave_start(&mut self, opts: crate::waveform::WaveOptions) -> std::io::Result<()> {
        self.bus.bus.wave_arm(opts)
    }

    /// Stop and discard the waveform capture, returning its final status.
    pub fn ui_wave_stop(&mut self) -> Option<crate::waveform::WaveStatus> {
        self.bus.bus.wave_stop()
    }

    /// Status of the waveform capture (armed/capturing/done), if any.
    pub fn ui_wave_status(&self) -> Option<crate::waveform::WaveStatus> {
        self.bus.bus.wave_status()
    }

    fn ui_trace_record(&mut self, pc: u32) {
        use std::io::Write;
        let (text, _) = crate::disasm::disassemble(
            |addr| self.bus.bus.peek_word_any(addr),
            pc,
            self.cpu_type(),
        );
        let vpos = self.bus.bus.agnus.vpos;
        let hpos = self.bus.bus.agnus.hpos;
        let Some(trace) = self.ui_trace.as_mut() else {
            return;
        };
        let _ = writeln!(trace.writer, "{pc:06X} [{vpos:3},{hpos:3}]  {text}");
        trace.lines += 1;
        if trace.lines >= trace.cap {
            let _ = writeln!(
                trace.writer,
                "-- trace stopped at the {} line cap --",
                trace.cap
            );
            let _ = trace.writer.flush();
            self.ui_trace = None;
        }
    }

    /// Whether the CPU halted on a double fault (a bus/address error
    /// during exception processing) -- the hardware condition behind a
    /// dead machine that software alerts cannot even report.
    pub fn cpu_double_faulted(&self) -> bool {
        self.cpu.is_halted()
    }

    /// Force the halted state (tests of the surfacing path only; on the
    /// plain 68000 model the double fault is reachable via MMU-fault
    /// recursion, which is heavy to stage in a unit test).
    #[cfg(test)]
    pub fn test_force_double_fault(&mut self) {
        self.cpu.stopped = 1;
        self.cpu.run_mode = 1; // RUN_MODE_BERR_AERR_RESET
    }

    pub fn ui_breaks(&self) -> &crate::debugger::InteractiveBreaks {
        &self.ui_breaks
    }

    /// The CPU model's address-bus mask, for debugger surfaces that
    /// normalize or display CPU addresses (A0-A23 on 24-bit models,
    /// full 32 bits on 020+).
    pub fn ui_addr_mask(&self) -> u32 {
        self.cpu.address_mask
    }

    /// Toggle a PC breakpoint carrying an optional condition and ignore count.
    /// Returns true when the breakpoint is now set.
    pub fn ui_set_breakpoint(
        &mut self,
        addr: u32,
        cond: Option<crate::debugger::BreakCond>,
        ignore: u32,
    ) -> bool {
        self.ui_breaks.toggle_breakpoint_full(addr, cond, ignore)
    }

    /// Evaluate the breakpoint gate at `pc` against live register/memory state.
    /// Disjoint field borrows let the breakpoint set update its hit counter
    /// while reading the CPU core and bus.
    fn ui_breakpoint_stops(&mut self, pc: u32) -> bool {
        let ctx = MachineBreakContext {
            cpu: &self.cpu,
            bus: &self.bus.bus,
        };
        self.ui_breaks.breakpoint_stops(pc, &ctx)
    }

    /// Toggle a word watchpoint at `addr` (word-aligned), baselining it on
    /// the current memory contents. Returns true when now set.
    pub fn ui_toggle_watch(&mut self, addr: u32) -> bool {
        self.ui_toggle_watch_filtered(addr, None)
    }

    /// Like [`Self::ui_toggle_watch`], stopping only on writes from
    /// `filter`'s source when set. The watched addresses are mirrored
    /// into the bus (and its DMA engines) for writer attribution.
    pub fn ui_toggle_watch_filtered(
        &mut self,
        addr: u32,
        filter: Option<crate::debugger::WatchSource>,
    ) -> bool {
        self.ui_toggle_watch_qualified(addr, filter, None)
    }

    /// A watch further qualified by the instruction that made the
    /// access: with `pc` set it stops only when that PC was executing.
    /// Watching a word a dozen routines poke is otherwise a matter of
    /// stopping repeatedly until the interesting caller comes round.
    pub fn ui_toggle_watch_qualified(
        &mut self,
        addr: u32,
        filter: Option<crate::debugger::WatchSource>,
        pc: Option<u32>,
    ) -> bool {
        self.ui_toggle_watch_access(addr, filter, pc, crate::debugger::WatchAccess::Write)
    }

    /// Toggle a word watch with an explicit read/write access class.
    pub fn ui_toggle_watch_access(
        &mut self,
        addr: u32,
        filter: Option<crate::debugger::WatchSource>,
        pc: Option<u32>,
        access: crate::debugger::WatchAccess,
    ) -> bool {
        let addr = addr & self.cpu.address_mask & !1;
        let current = self.bus.bus.peek_word_any(addr);
        // Even, like every instruction address: an odd qualifier could
        // never match a writer PC and the watch would never fire.
        let pc = pc.map(|pc| pc & self.cpu.address_mask & !1);
        let added = self
            .ui_breaks
            .toggle_watch(addr, current, filter, pc, access);
        let addrs: Vec<u32> = self.ui_breaks.watches.iter().map(|w| w.addr).collect();
        self.bus.bus.set_ui_mem_watches(&addrs);
        added
    }

    /// Toggle a custom chipset register write watch (a word offset into
    /// $DFF000; a full $DFFxxx address is normalized). Returns true when
    /// now set. The offsets are mirrored into the Bus, whose register
    /// write path records hits from every writer (CPU and Copper).
    pub fn ui_toggle_reg_watch(&mut self, off: u16) -> bool {
        let added = self.ui_breaks.toggle_reg_watch(off);
        self.bus.bus.set_ui_reg_watches(&self.ui_breaks.reg_watches);
        added
    }

    /// Add an MMIO (CPU access) watch, or remove the one over the same
    /// range. Returns true when now set. The list is mirrored into the Bus,
    /// whose CPU access path records the hits.
    pub fn ui_toggle_mmio_watch(&mut self, watch: crate::debugger::MmioWatch) -> bool {
        let added = self.ui_breaks.toggle_mmio_watch(watch);
        self.bus
            .bus
            .set_ui_mmio_watches(&self.ui_breaks.mmio_watches);
        self.note_jit_debug_fallback();
        added
    }

    /// Arm or clear the scheduled-task catch: stop when exec's ThisTask
    /// changes to a task whose name contains `target` (matched
    /// case-insensitively). Arming baselines on the currently scheduled
    /// task so the catch fires on the next reschedule, not instantly.
    pub fn ui_set_task_catch(&mut self, target: Option<String>) {
        self.ui_last_this_task = self.ui_peek_this_task();
        self.ui_breaks
            .set_task_catch(target.map(|t| t.to_ascii_uppercase()));
    }

    /// Toggle the loadseg catch: stop when the guest OS loads a program
    /// (a new seglist appearing in the scheduled process; `name` limits
    /// it to that basename, case-insensitive). Returns true when now
    /// set. Arming resets the observer and baselines it immediately on
    /// the running task world, so programs already loaded never fire --
    /// and a program loaded by the very next instruction does.
    pub fn ui_toggle_loadseg_catch(&mut self, name: Option<String>) -> bool {
        self.ui_loadseg_tracker = crate::amigaos::LibraryTracker::default();
        if self.ui_breaks.loadseg_catch.is_some() {
            self.ui_breaks.set_loadseg_catch(None);
            false
        } else {
            let tracker = &mut self.ui_loadseg_tracker;
            crate::amigaos::with_bus_memory(&self.bus.bus, |os| tracker.arm(os));
            self.ui_breaks
                .set_loadseg_catch(Some(crate::debugger::LoadSegCatch { name }));
            true
        }
    }

    /// The programs the armed loadseg catch has seen loaded, oldest
    /// first (empty while no catch is armed).
    pub fn ui_loadseg_modules(&self) -> &[crate::amigaos::TrackedModule] {
        self.ui_loadseg_tracker.modules()
    }

    /// ExecBase->ThisTask via side-effect-free peeks, when plausible.
    fn ui_peek_this_task(&self) -> Option<u32> {
        let peek32 = |addr: u32| {
            (u32::from(self.bus.bus.peek_word_any(addr)) << 16)
                | u32::from(self.bus.bus.peek_word_any(addr.wrapping_add(2)))
        };
        let execbase = peek32(4);
        if !crate::amigaos::plausible_ptr(execbase) {
            return None;
        }
        let task = peek32(execbase.wrapping_add(0x114));
        crate::amigaos::plausible_ptr(task).then_some(task)
    }

    /// The name a task node points at, uppercased for matching.
    fn ui_task_name(&self, task: u32) -> String {
        let peek32 = |addr: u32| {
            (u32::from(self.bus.bus.peek_word_any(addr)) << 16)
                | u32::from(self.bus.bus.peek_word_any(addr.wrapping_add(2)))
        };
        let name_ptr = peek32(task.wrapping_add(10));
        // Names may live in ROM or at odd addresses (the ROM devices' node
        // names are Kickstart strings), so no plausible_ptr bound here;
        // unmapped pointers read as zero bytes and end the string at once.
        if name_ptr == 0 {
            return String::new();
        }
        let mut name = String::new();
        for i in 0..30u32 {
            let addr = name_ptr.wrapping_add(i);
            let word = self.bus.bus.peek_word_any(addr & !1);
            let byte = if addr & 1 == 0 {
                (word >> 8) as u8
            } else {
                word as u8
            };
            if byte == 0 {
                break;
            }
            name.push(if (0x20..0x7F).contains(&byte) {
                byte as char
            } else {
                '.'
            });
        }
        name
    }

    /// Fire the loadseg catch when the guest OS loads a matching
    /// program. The tracker's own scheduled-task/module probe is the
    /// cheap pre-filter -- a ThisTask-change cache would miss a
    /// same-task cli_Module swap, which is exactly how the shell runs a
    /// command -- so the per-instruction cost is a handful of
    /// side-effect-free peeks, paid only while a catch is armed.
    fn ui_check_loadseg_catch(&mut self) {
        let Some(catch) = &self.ui_breaks.loadseg_catch else {
            return;
        };
        let tracker = &mut self.ui_loadseg_tracker;
        let event = crate::amigaos::with_bus_memory(&self.bus.bus, |os| {
            if !tracker.armed() {
                // Defensive re-baseline for any path that reset the
                // observer while the catch stayed set; the normal arm
                // happens in ui_toggle_loadseg_catch, before the next
                // instruction can install a module unobserved.
                tracker.arm(os);
            }
            tracker.observe(os).map(|module| {
                (
                    module.name.clone(),
                    module.segments.first().map_or(0, |seg| seg.start),
                )
            })
        });
        let Some((name, addr)) = event else { return };
        let matched = catch
            .name
            .as_deref()
            .is_none_or(|target| name.eq_ignore_ascii_case(target));
        if matched {
            self.ui_stop = Some(crate::debugger::DebugStop::LoadSeg { name, addr });
        }
    }

    /// Fire the task catch when exec reschedules to a matching task.
    fn ui_check_task_catch(&mut self) {
        if self.ui_breaks.task_catch.is_none() {
            return;
        }
        let Some(task) = self.ui_peek_this_task() else {
            return;
        };
        if self.ui_last_this_task == Some(task) {
            return;
        }
        self.ui_last_this_task = Some(task);
        let name = self.ui_task_name(task);
        let matched = self
            .ui_breaks
            .task_catch
            .as_deref()
            .is_some_and(|target| name.to_ascii_uppercase().contains(target));
        if matched {
            self.ui_stop = Some(crate::debugger::DebugStop::Task { name, addr: task });
        }
    }

    /// Toggle an exception catchpoint (stop when the CPU enters the
    /// vector). Returns true when now set. Arming clears any stale
    /// recorded exception so an old entry cannot fire immediately.
    pub fn ui_toggle_catch(&mut self, vector: u16) -> bool {
        let added = self.ui_breaks.toggle_catch(vector);
        if added {
            self.cpu.last_exception_vector = None;
        }
        added
    }

    pub fn ui_breaks_clear(&mut self) {
        self.ui_breaks.clear();
        self.ui_loadseg_tracker = crate::amigaos::LibraryTracker::default();
        self.bus.bus.set_ui_reg_watches(&[]);
        self.bus.bus.set_ui_mem_watches(&[]);
        self.bus.bus.set_ui_mmio_watches(&[]);
        self.bus.bus.ui_clear_beam_traps();
        self.bus.bus.ui_clear_copper_breaks();
        self.ui_stop = None;
    }

    /// Take the pending interactive break/watch hit, if any.
    pub fn take_ui_debug_stop(&mut self) -> Option<crate::debugger::DebugStop> {
        self.ui_promote_reg_hit();
        let stop = self.ui_stop.take();
        if let Some(stop) = &stop {
            self.ui_last_mmio_stop = match stop {
                crate::debugger::DebugStop::Mmio(access) => Some(*access),
                _ => None,
            };
            self.ui_last_exception_stop = match *stop {
                crate::debugger::DebugStop::Exception {
                    vector,
                    pc,
                    fault_pc,
                } => Some(crate::debugger::CaughtException {
                    vector,
                    handler: pc,
                    fault_pc,
                }),
                _ => None,
            };
        }
        stop
    }

    /// The access behind the most recently taken stop, when that stop was
    /// an MMIO watch hit.
    pub fn ui_last_mmio_stop(&self) -> Option<crate::debugger::MmioAccess> {
        self.ui_last_mmio_stop
    }

    /// The exception behind the most recently taken stop, when that stop
    /// was a catch.
    pub fn ui_last_exception_stop(&self) -> Option<crate::debugger::CaughtException> {
        self.ui_last_exception_stop
    }

    /// Whether an interactive break/watch hit is waiting to be surfaced.
    /// Also promotes a register-watch hit recorded by the bus (which can
    /// land without an instruction retiring, e.g. a Copper write while
    /// the CPU sits in STOP).
    pub fn ui_debug_stop_pending(&mut self) -> bool {
        self.ui_promote_reg_hit();
        self.ui_stop.is_some()
    }

    /// Whether an interactive debugger condition could stop inside a
    /// speculative frame. Run-ahead remains off while one is armed so the
    /// debugger always stops on the committed timeline.
    pub fn ui_debug_stops_armed(&self) -> bool {
        self.ui_breaks.armed()
    }

    /// Whether the environment-driven headless debugger is observing the
    /// machine. Its counters, traces, and screenshots are host-side and must
    /// not see frames that will be rewound.
    pub fn headless_debugger_armed(&self) -> bool {
        self.dbg.is_some()
    }

    /// Arm (or, with `None`, disarm) the environment-style headless debugger
    /// programmatically. The debugger is a pure observer: its per-instruction
    /// hooks read machine state through side-effect-free peeks and never
    /// bill bus time, so arming it must not move the emulated timeline
    /// (tests/debugger_transparency.rs holds that guarantee). The one
    /// documented exception is a `[cpu] jit` machine, which drops back to
    /// the precise per-instruction loop while any hook is armed.
    pub fn arm_headless_debugger(&mut self, dbg: Option<crate::debugger::Debugger>) {
        self.dbg = dbg;
        self.sync_dbg_mmio_watches();
        self.note_jit_debug_fallback();
    }

    /// Arm the CPU-level diagnostic observers the environment normally arms
    /// (`COPPERLINE_DBG_MEMW`, `DBG_FC`, `DBG_SPREN`, `DBG_IRQ`,
    /// `DIAG_IPL`, `DIAG_PCHIST`, `DIAG_CRASH`), programmatically. Like the
    /// headless debugger they are pure observers -- peeks and host-side
    /// counters only -- and tests/debugger_transparency.rs holds them to
    /// that. The bus-level log-only knobs (`DBG_CIA`, `DBG_DSKLEN`,
    /// `DBG_BLIT`, `DBG_FRAMESTATE`) read the environment at their log
    /// sites and have no programmatic switch.
    pub fn arm_diagnostic_hooks(&mut self, hooks: DiagnosticHooks) {
        self.bus.dbg_memw_addr = hooks.memw_addr;
        self.dbg_fc_addr = hooks.frame_counter_addr;
        self.dbg_spren_on = hooks.spren_clear;
        self.bus.dbg_irq_window = hooks.irq_window;
        self.dbg_ipl_on = hooks.ipl_split;
        self.dbg_pc_on = hooks.pc_histogram;
        self.dbg_crash_on = hooks.crash_ring;
        self.note_jit_debug_fallback();
    }

    /// Log once when a JIT-enabled machine has been pushed onto the precise
    /// loop by a debug or diagnostic hook: the batch model bills time
    /// differently, so the run's timeline is no longer the undebugged JIT
    /// run's. Silent otherwise.
    fn note_jit_debug_fallback(&self) {
        if self.jit_enabled
            && !matches!(self.cpu.cpu_type, CpuType::M68000 | CpuType::M68010)
            && self.debug_hooks_armed()
        {
            log::warn!(
                "cpu jit: a debug or diagnostic hook is armed, so this run uses the \
                 precise per-instruction loop instead of the batch path; its \
                 timeline differs from an undebugged [cpu] jit run (drop jit to \
                 keep runs comparable)"
            );
        }
    }

    /// Why interactive or environment-driven debugger state cannot observe
    /// speculative frames. Unlike CPU and chipset state, these counters,
    /// files, and rolling views intentionally survive a machine restore.
    pub fn runahead_debug_block_reason(&self) -> Option<&'static str> {
        if self.ui_debug_stops_armed() {
            return Some("debugger stop conditions armed");
        }
        if let Some(reason) = self.bus.bus.runahead_debug_block_reason() {
            return Some(reason);
        }
        if self.headless_debugger_armed() {
            return Some("COPPERLINE_DBG_* debugger armed");
        }
        if self.ui_trace.is_some() {
            return Some("instruction trace active");
        }
        if self.ui_pc_history_enabled {
            return Some("debugger PC history active");
        }
        if self.coverage.is_some() || self.coverage_arm.is_some() {
            // Re-emulated speculative frames would count every instruction
            // twice.
            return Some("coverage collection armed");
        }
        None
    }

    /// Promote a custom-register watch or beam-trap hit recorded by the
    /// bus (which sees every writer and every colour clock, including
    /// while the CPU sits in STOP) into the machine-level stop reason.
    fn ui_promote_reg_hit(&mut self) {
        if self.ui_stop.is_some() {
            return;
        }
        if let Some(hit) = self.bus.bus.take_ui_reg_hit() {
            self.ui_stop = Some(crate::debugger::DebugStop::ChipReg {
                off: hit.off,
                value: hit.value,
                source: hit.source,
                vpos: hit.vpos,
                hpos: hit.hpos,
            });
            return;
        }
        if let Some((vpos, hpos)) = self.bus.bus.take_ui_beam_hit() {
            self.ui_stop = Some(crate::debugger::DebugStop::Beam { vpos, hpos });
            return;
        }
        if let Some((pc, vpos, hpos)) = self.bus.bus.take_ui_copper_hit() {
            self.ui_stop = Some(crate::debugger::DebugStop::CopperBreak { pc, vpos, hpos });
        }
    }

    /// Post-instruction interactive break/watch check. Breakpoints match
    /// the NEXT instruction's address, i.e. the machine stops before the
    /// breakpointed instruction executes (and resuming does not re-trip
    /// it). Memory watches compare the live word against the value seen
    /// when the watch was set or last hit, so writes by any bus master
    /// (CPU, Copper, blitter, disk DMA) are caught; the reported writer PC
    /// is the instruction that just retired.
    fn ui_check_breaks_after_step(&mut self) {
        use crate::debugger::DebugStop;
        let pc = self.cpu.pc & self.cpu.address_mask;
        // Drain read latches even when a higher-priority stop wins, so a
        // breakpoint cannot leave a stale read to fire after resume.
        let read_hits = self.bus.bus.take_ui_mem_reads();
        let mmio_hit = self.bus.bus.take_ui_mmio_hit();
        // Exception catchpoints: the core records every exception entry
        // (trap, fault, or interrupt) as it loads the handler vector;
        // drain it here so a hit stops at the handler's first
        // instruction.
        if let Some(vector) = self.cpu.last_exception_vector.take() {
            let vector = vector.min(u32::from(u16::MAX)) as u16;
            if self.ui_breaks.catches.contains(&vector) {
                // PPC still holds the start of the instruction that raised
                // the exception: the core latches it as each instruction
                // begins, and the handler has not started one yet.
                let fault_pc = (!crate::debugger::exception_vector_is_interrupt(vector))
                    .then_some(self.cpu.ppc & self.cpu.address_mask);
                self.ui_stop = Some(DebugStop::Exception {
                    vector,
                    pc,
                    fault_pc,
                });
                return;
            }
        }
        if self.ui_breakpoint_stops(pc) {
            self.ui_stop = Some(DebugStop::Breakpoint { pc });
            return;
        }
        self.ui_check_task_catch();
        if self.ui_stop.is_some() {
            return;
        }
        self.ui_check_loadseg_catch();
        if self.ui_stop.is_some() {
            return;
        }
        self.ui_promote_reg_hit();
        if self.ui_stop.is_some() {
            return;
        }
        if let Some(access) = mmio_hit {
            self.ui_stop = Some(DebugStop::Mmio(access));
            return;
        }
        let writer_pc = self.cpu.ppc & self.cpu.address_mask;
        // A read-side DMA channel touching a watched word leaves the
        // value alone, so the compare loop below can never see it; the
        // channels latch the access on the bus and it is promoted here.
        for hit in read_hits {
            if let Some(index) = self.ui_breaks.watches.iter().position(|w| {
                w.addr == hit.addr
                    && w.access.reads()
                    && (w.pc.is_none()
                        || (hit.source == crate::debugger::WatchSource::Cpu
                            && w.pc == Some(writer_pc)))
            }) {
                let watch = &self.ui_breaks.watches[index];
                if watch.filter.is_none_or(|f| f.accepts(hit.source)) {
                    let value = self.bus.bus.peek_word_any(hit.addr);
                    // A read-modify-write instruction has completed its write
                    // by this boundary too. The read stop wins, but that write
                    // must not become a second stale stop on resume.
                    self.ui_breaks.watches[index].last = value;
                    let _ = self.bus.bus.ui_take_mem_writer(hit.addr);
                    self.ui_stop = Some(DebugStop::Watch {
                        addr: hit.addr,
                        old: value,
                        new: value,
                        writer_pc,
                        source: hit.source,
                        vpos: hit.vpos,
                        hpos: hit.hpos,
                        access: crate::debugger::WatchAccess::Read,
                    });
                    return;
                }
            }
        }
        for i in 0..self.ui_breaks.watches.len() {
            let addr = self.ui_breaks.watches[i].addr;
            let new = self.bus.bus.peek_word_any(addr);
            if new == self.ui_breaks.watches[i].last {
                continue;
            }
            let old = self.ui_breaks.watches[i].last;
            self.ui_breaks.watches[i].last = new;
            if !self.ui_breaks.watches[i].access.writes() {
                continue;
            }
            // Attribute the change: a DMA engine that flagged a write to
            // this word wins over the default CPU story.
            let writer = self.bus.bus.ui_take_mem_writer(addr);
            let (source, vpos, hpos) = match writer {
                Some(w) => (w.source, w.vpos, w.hpos),
                None => (
                    crate::debugger::WatchSource::Cpu,
                    self.bus.bus.agnus.vpos.min(u32::from(u16::MAX)) as u16,
                    self.bus.bus.agnus.hpos.min(u32::from(u16::MAX)) as u16,
                ),
            };
            if let Some(filter) = self.ui_breaks.watches[i].filter {
                if !filter.accepts(source) {
                    // Filtered out: the baseline moved on, no stop.
                    continue;
                }
            }
            if let Some(want) = self.ui_breaks.watches[i].pc {
                // The PC qualifier only speaks for CPU writes; a DMA
                // engine's write has no instruction behind it.
                if !matches!(source, crate::debugger::WatchSource::Cpu) || want != writer_pc {
                    continue;
                }
            }
            self.ui_stop = Some(DebugStop::Watch {
                addr,
                old,
                new,
                writer_pc,
                source,
                vpos,
                hpos,
                access: crate::debugger::WatchAccess::Write,
            });
            return;
        }
    }

    pub fn reset_after_bus_reset(&mut self) {
        self.reset_cpu();
    }

    pub fn refresh_irq_line(&mut self) -> u8 {
        // Apply any timed-device color clocks the last instruction's bus
        // accesses deferred before sampling the interrupt line. This runs at the
        // top of `service_pending_irq_cycles`, i.e. before every instruction, so
        // a device interrupt that came due during the previous instruction is
        // recognized at the correct boundary even within a multi-instruction
        // core slice.
        self.bus.flush_timed_devices_dcache_coherent();
        let mut level = self.pending_irq_level();
        if self.cpu.is_stopped()
            && self.cpu.cpu_type == CpuType::M68000
            && self.cpu_clocks_per_cck == 2
            && self.bus.bus.irq_latency_setting != 0
        {
            let now = self.bus.bus.emulated_cck();
            let phase = *self.stop_poll_phase.get_or_insert((now & 1) as u8);
            if level > ((self.cpu.get_sr() >> 8) & 7) as u8 && now & 1 != u64::from(phase) {
                // Observation never advances time. Dispatch owns and accounts
                // for the wait to STOP's next four-CPU-clock poll.
                level = 0;
            }
        } else if !self.cpu.is_stopped() {
            self.stop_poll_phase = None;
        }
        // The boundary decision uses the previous instruction's qualified
        // sample (CpuBus::sample_ipl), not the latest live level. A STOPped
        // CPU continues polling and wakes from the currently eligible level.
        // min() so a level that dropped since the sample (e.g. the
        // instruction's own INTREQ clear) is never delivered stale.
        // COPPERLINE_IRQ_LATENCY_CCK=0 disables this with the IPL pipe, giving
        // mechanism tests the raw immediate model.
        // JIT batches run whole stretches of instructions without per-access
        // IPL latching, so the sampled level can be arbitrarily stale there;
        // a JIT machine takes the live level instead (the raw model).
        if self.bus.bus.irq_latency_setting != 0 && !self.cpu.is_stopped() && !self.jit_enabled {
            level = level.min(self.bus.sampled_irq_level);
            // A 68020+ takes the request it latched during the instruction
            // even when the pins have dropped since (IPEND).
            level = level.max(self.bus.ipl_latched_level);
        }
        // The boundary decision consumed the sample: release any poll-point
        // hold so the next instruction's accesses latch normally.
        self.bus.ipl_sample_held = false;
        self.bus.ipl_latched_level = 0;
        self.bus.sr_ipl_mask = ((self.cpu.get_sr() >> 8) & 7) as u8;
        self.cpu.set_irq(level);
        level
    }

    pub fn disable_overlay(&mut self) {
        self.bus.bus.mem.overlay = false;
        self.bus.bus.overlay_disable_pending = false;
        debug!("overlay disabled (chip RAM mapped at $0)");
    }

    /// Enable the fast batch/trace-JIT execution mode (`[cpu] jit`). Inert
    /// on the 68000/68010: their shared-bus float model needs the precise
    /// core (see `jit_fast_path_ok`), so neither the batch path nor the
    /// JIT's zero-wait external billing may engage there.
    pub fn set_jit_enabled(&mut self, on: bool) {
        if on && matches!(self.cpu.cpu_type, CpuType::M68000 | CpuType::M68010) {
            log::info!(
                "cpu jit: the 68000/68010 shared-bus float model needs the \
                 precise per-instruction core; [cpu] jit has no effect on \
                 this CPU (use a 68020 or later)"
            );
            return;
        }
        let was_on = self.jit_enabled;
        self.jit_enabled = on;
        self.bus.jit_enabled = on;
        if was_on && !on {
            // The precise core decides interrupts from the sampled level,
            // which a JIT machine does not keep (CpuBus::sample_ipl).
            self.bus.sample_ipl();
        }
        self.note_jit_debug_fallback();
    }

    pub fn jit_enabled(&self) -> bool {
        self.jit_enabled
    }

    /// Whether `step_slice` currently takes the batch/JIT path: JIT on and
    /// no debug hook or model property forcing the precise core.
    pub fn jit_batch_path_active(&self) -> bool {
        self.jit_enabled && self.jit_fast_path_ok()
    }

    /// Run the JIT path `factor` times faster than the configured clock
    /// (`[cpu] speed = "fastest"`): every CPU clock it bills -- the flat
    /// per-instruction cost, exception and interrupt entry -- is divided by
    /// `factor`, which is exactly a faster CPU clock. Chip-bus and CIA
    /// accesses keep their bus-time costs, as on a real accelerator. A
    /// factor of 1 restores the fixed clock, whose billing path is then the
    /// unscaled one. The paced governor never chooses a factor below 1. The
    /// precise core never reads this.
    pub fn set_jit_speed_factor(&mut self, factor: f64) {
        let divisor = if factor.is_finite() && factor > 0.0 {
            ((f64::from(JIT_CLOCK_DIVISOR_UNITY) / factor).round() as u32)
                .clamp(1, JIT_CLOCK_DIVISOR_UNITY * 1024)
        } else {
            JIT_CLOCK_DIVISOR_UNITY
        };
        if divisor == JIT_CLOCK_DIVISOR_UNITY {
            self.jit_clock_carry_q16 = 0;
        }
        self.jit_clock_divisor_q16 = divisor;
    }

    /// The JIT speed factor in effect (1.0 = the configured clock).
    pub fn jit_speed_factor(&self) -> f64 {
        f64::from(JIT_CLOCK_DIVISOR_UNITY) / f64::from(self.jit_clock_divisor_q16)
    }

    /// CPU clocks the JIT path bills for `clocks` retired at the configured
    /// clock (see `set_jit_speed_factor`). Identity at the fixed clock.
    #[inline]
    fn jit_scaled_clocks(&mut self, clocks: u32) -> u32 {
        if self.jit_clock_divisor_q16 == JIT_CLOCK_DIVISOR_UNITY {
            return clocks;
        }
        let total = u64::from(clocks) * u64::from(self.jit_clock_divisor_q16)
            + u64::from(self.jit_clock_carry_q16);
        self.jit_clock_carry_q16 = (total & 0xFFFF) as u32;
        (total >> 16) as u32
    }

    /// Whether `step_slice` may take the batch/JIT path right now: every
    /// per-instruction debug or diagnostic hook the precise loop services
    /// must be idle, and the FPU-absence shim must not be needed (the
    /// 68040 is the one model whose missing FPU only the host shim
    /// covers; everywhere else the core handles it natively).
    ///
    /// The 68000/68010 never take the batch path at all. On the small-box
    /// machines every CPU cycle drives the one bus shared with Agnus, and
    /// the floating-bus model (`note_cpu_data_bus`) is PREFETCH-ORDER
    /// dependent: Kickstart's diagnostic-ROM probe (`CMPI.W #$1111,(A1)`
    /// against unmapped $F00000) relies on the prefetch queue having
    /// fetched the following words so the float is NOT the immediate just
    /// read. The batch contract runs without prefetch, the float lands on
    /// the immediate, and the probe false-matches -- Kickstart jumps into
    /// empty space. `[cpu] jit` on these CPUs falls back to the precise
    /// loop (logged once at build).
    ///
    /// DeMoN II also needs the precise loop to observe its bus triggers,
    /// shadow CPU writes to custom registers and hide its bank on an
    /// instruction fetch outside the cartridge.
    fn jit_fast_path_ok(&self) -> bool {
        if matches!(self.cpu.cpu_type, CpuType::M68000 | CpuType::M68010) {
            return false;
        }
        !(self.debug_hooks_armed()
            || (!self.fpu_enabled && self.cpu.cpu_type == CpuType::M68040)
            || self
                .bus
                .bus
                .cartridge
                .as_ref()
                .is_some_and(|c| c.model() == crate::cartridge::CartridgeModel::Demon2))
    }

    /// Whether any per-instruction debug or diagnostic hook is armed: the
    /// headless debugger, the CPU-level `COPPERLINE_DBG_*`/`DIAG_*`
    /// observers, the interactive debugger's stops and traces, the
    /// waveform PC trigger and the self-modifying-code tracker. Each of
    /// these is serviced only by the precise loop, so together they are
    /// what pushes a JIT machine off the batch path (`jit_fast_path_ok`)
    /// and what `note_jit_debug_fallback` reports; the FPU-absence shim is
    /// a model property, not a hook, and is kept out of this predicate.
    fn debug_hooks_armed(&self) -> bool {
        self.dbg.is_some()
            || self.dbg_pc_on
            || self.dbg_crash_on
            || self.dbg_sched_on
            || self.dbg_fc_addr.is_some()
            || self.dbg_ipl_on
            || self.dbg_spren_on
            || self.bus.dbg_memw_addr.is_some()
            || self.bus.bus.mmio_watch_armed()
            || self.ui_breaks.armed()
            || self.ui_pc_history_enabled
            || self.ui_trace.is_some()
            || {
                #[cfg(feature = "control")]
                {
                    self.profile_samples.is_some()
                }
                #[cfg(not(feature = "control"))]
                {
                    false
                }
            }
            || self.coverage.is_some()
            || self.coverage_arm.is_some()
            || self.bus.bus.wave_pc_trigger
            || self.bus.bus.smc.is_some()
    }

    /// Select the diagnostic-capable precise loop once per slice instead of
    /// asking the same inactive questions after every retired instruction.
    /// The const-generic split below gives LLVM a branch-free normal build
    /// while preserving the exact existing path whenever any hook is armed.
    #[inline]
    fn precise_debug_hooks_active(&self) -> bool {
        self.dbg.is_some()
            || self.dbg_pc_on
            || self.dbg_crash_on
            || self.dbg_sched_on
            || self.dbg_fc_addr.is_some()
            || self.dbg_ipl_on
            || self.dbg_spren_on
            || self.bus.dbg_memw_addr.is_some()
            || self.bus.bus.mmio_watch_armed()
            || self.ui_breaks.armed()
            || self.ui_stop.is_some()
            || self.ui_pc_history_enabled
            || self.ui_trace.is_some()
            || {
                #[cfg(feature = "control")]
                {
                    self.profile_samples.is_some()
                }
                #[cfg(not(feature = "control"))]
                {
                    false
                }
            }
            || self.coverage.is_some()
            || self.coverage_arm.is_some()
            || self.bus.bus.wave_pc_trigger
            || self.bus.bus.smc.is_some()
            || diag_cpu_sync_on()
    }

    pub fn step_slice(&mut self, count: usize) -> Result<CpuStepSlice> {
        if self.jit_enabled && self.jit_fast_path_ok() {
            return self.step_slice_jit(count);
        }
        if self.precise_debug_hooks_active() {
            self.step_slice_precise::<true>(count)
        } else {
            self.step_slice_precise::<false>(count)
        }
    }

    fn step_slice_precise<const DEBUG_HOOKS: bool>(
        &mut self,
        count: usize,
    ) -> Result<CpuStepSlice> {
        self.bus.bus.begin_cpu_slice();
        self.bus.bus.slice_preempted = false;
        self.bus.bus.set_cpu_bus_arbitration_enabled(true);
        // This slice charges every instruction as it retires, so the shared
        // chip clock phase is current at each access.
        self.bus.bus.set_cpu_access_phase_sync(true);

        let mut instructions = 0usize;
        let mut cpu_cycles = 0u32;
        let mut cpu_cck = 0u32;
        let mut stopped = false;

        while instructions < count {
            let bus_before = self.bus.bus.slice_bus_advanced_cck();
            let cpu_cck_before = cpu_cck;
            #[cfg(feature = "control")]
            let irq_profile_start =
                self.profile_sample_start(self.cpu.pc, self.bus.bus.cpu_wait_cck_total());
            if let Some(irq) = self.service_pending_irq_cycles() {
                cpu_cycles = cpu_cycles.saturating_add(positive_cpu_cycles(irq.cycles));
                let irq_cck = self.charge_cpu_clocks_less_bus_overlap(irq.cycles);
                cpu_cck = cpu_cck.saturating_add(irq_cck);
                #[cfg(feature = "control")]
                if let Some(start) = irq_profile_start {
                    self.profile_finish_irq_sample(start, irq_cck, irq.level, irq.vector);
                }
                // An interrupt dispatch can land the PC on a breakpoint or
                // a caught vector; stop before the handler's first
                // instruction executes.
                if DEBUG_HOOKS && self.ui_breaks.armed() {
                    let pc = self.cpu.pc & self.cpu.address_mask;
                    // Drain the dispatch's MMIO hit even when a catch or
                    // breakpoint wins, as ui_check_breaks_after_step does:
                    // left pending, the stale vector fetch would stop the
                    // machine again after the handler's first instruction.
                    let mmio_hit = self.bus.bus.take_ui_mmio_hit();
                    if let Some(vector) = self.cpu.last_exception_vector.take() {
                        let vector = vector.min(u32::from(u16::MAX)) as u16;
                        if self.ui_breaks.catches.contains(&vector) {
                            // An interrupt arrives between instructions:
                            // no instruction raised it.
                            self.ui_stop = Some(crate::debugger::DebugStop::Exception {
                                vector,
                                pc,
                                fault_pc: None,
                            });
                            break;
                        }
                    }
                    if self.ui_breakpoint_stops(pc) {
                        self.ui_stop = Some(crate::debugger::DebugStop::Breakpoint { pc });
                        break;
                    }
                    // An MMIO watch over the stack or the vector table
                    // stops here too, before the handler's first
                    // instruction runs.
                    if let Some(access) = mmio_hit {
                        self.ui_stop = Some(crate::debugger::DebugStop::Mmio(access));
                        break;
                    }
                }
            }
            #[cfg(feature = "control")]
            let profile_start =
                self.profile_sample_start(self.cpu.pc, self.bus.bus.cpu_wait_cck_total());
            if let Some(cart) = &mut self.bus.bus.cartridge {
                cart.instruction_at(self.cpu.pc & self.cpu.address_mask);
            }
            let coverage_pc = self.cpu.pc;
            if DEBUG_HOOKS && self.coverage_arm.is_some() {
                self.coverage_check_load();
            }
            if self.force_fpu_line_f_if_needed() {
                if DEBUG_HOOKS {
                    self.coverage_retire(coverage_pc);
                }
                instructions = instructions.saturating_add(1);
                cpu_cycles = cpu_cycles.saturating_add(34);
                // The forced exception performs the same stack writes as an
                // IRQ or a core-raised exception. Consume any posted-write
                // overlap inside this exception's charge so it cannot leak
                // into the handler's first instruction.
                let instruction_cck = self.charge_cpu_clocks_less_bus_overlap(34);
                cpu_cck = cpu_cck.saturating_add(instruction_cck);
                #[cfg(feature = "control")]
                if let Some(start) = profile_start {
                    self.profile_finish_instruction_sample(start, instruction_cck);
                }
            } else {
                let dbg_pc_before = self.cpu.pc;
                let dbg_ipl_before = if DEBUG_HOOKS {
                    (self.cpu.get_sr() >> 8) & 7
                } else {
                    0
                };
                if DEBUG_HOOKS && self.dbg_pc_on {
                    self.dbg_record_pc();
                }
                if DEBUG_HOOKS && self.dbg_crash_on {
                    self.dbg_record_crash_path();
                }
                if DEBUG_HOOKS && self.dbg_sched_on {
                    self.debug_check_sched(dbg_pc_before);
                }
                let dbg_watch_snapshot = if DEBUG_HOOKS && self.dbg.is_some() {
                    self.debug_before_step()
                } else {
                    None
                };
                self.bus.diag_current_pc = dbg_pc_before;
                self.bus.bus.cpu_pc = dbg_pc_before;
                let cpu_was_stopped = self.cpu.is_stopped();
                // The no-op handler declines every trap, so the CPU takes the
                // real exception -- the plain step() would surface traps as
                // StepResults instead of raising them. That is what an EC030
                // PMMU instruction needs: the core reports it as Line-F and
                // the access control unit model completes it.
                let step = if self.ec030_acu_instruction_next() {
                    match self.cpu.step(&mut self.bus) {
                        StepResult::FlineTrap { opcode } => StepResult::Ok {
                            cycles: self.service_fline_trap(opcode),
                        },
                        other => other,
                    }
                } else {
                    self.cpu
                        .step_with_hle_handler(&mut self.bus, &mut m68k::NoOpHleHandler)
                };
                match step {
                    StepResult::Ok { cycles } => {
                        if DEBUG_HOOKS && self.bus.bus.smc.is_some() {
                            // Mark the instruction just retired as code.
                            // Its own span is the honest answer: the
                            // prefetch queue also reads a word past the
                            // stream, which the CPU may never execute.
                            let after = self.cpu.pc & self.cpu.address_mask;
                            let span = after.wrapping_sub(dbg_pc_before);
                            let len = if span > 0 && span <= MAX_INSTRUCTION_BYTES {
                                span
                            } else {
                                2
                            };
                            if let Some(smc) = self.bus.bus.smc.as_mut() {
                                smc.mark_executed(dbg_pc_before, len);
                            }
                        }
                        if self.bus.icache.is_some() || self.bus.dcache.is_some() {
                            self.apply_cacr_updates();
                        }
                        instructions = instructions.saturating_add(1);
                        cpu_cycles = cpu_cycles.saturating_add(positive_cpu_cycles(cycles));
                        let instruction_cck = self.charge_cpu_clocks_less_bus_overlap(cycles);
                        cpu_cck = cpu_cck.saturating_add(instruction_cck);
                        #[cfg(feature = "control")]
                        if let Some(start) = profile_start {
                            self.profile_finish_instruction_sample(start, instruction_cck);
                        }
                        if DEBUG_HOOKS {
                            self.coverage_retire(dbg_pc_before);
                            if let Some(snapshot) = dbg_watch_snapshot {
                                self.debug_after_step(snapshot);
                            }
                            self.debug_log_mmio_hits();
                            self.debug_check_spren_clear();
                            self.debug_check_frame_counter();
                            self.debug_check_memw();
                            if self.ui_pc_history_enabled {
                                self.ui_pc_history[self.ui_pc_history_next] = dbg_pc_before;
                                self.ui_pc_history_next =
                                    (self.ui_pc_history_next + 1) % UI_PC_HISTORY_CAP;
                                self.ui_pc_history_len =
                                    (self.ui_pc_history_len + 1).min(UI_PC_HISTORY_CAP);
                            }
                            if self.ui_trace.is_some() {
                                self.ui_trace_record(dbg_pc_before);
                            }
                            if self.bus.bus.wave_pc_trigger {
                                self.bus
                                    .bus
                                    .wave_note_pc(dbg_pc_before & self.cpu.address_mask);
                            }
                            self.debug_check_ipl(dbg_ipl_before, positive_cpu_cycles(cycles));
                            if self.ui_breaks.armed() {
                                self.ui_check_breaks_after_step();
                            }
                            if self.dbg_pc_on && self.dbg_in_window {
                                *self.dbg_pc_cyc.entry(dbg_pc_before).or_insert(0) +=
                                    u64::from(positive_cpu_cycles(cycles));
                            }
                        }
                    }
                    StepResult::Stopped => {
                        if !cpu_was_stopped {
                            self.bus.bus.note_cpu_stop(false);
                        }
                        stopped = true;
                        break;
                    }
                    other => {
                        return Err(anyhow!(
                            "unexpected m68k step result {:?} at PC={:#010X}",
                            other,
                            self.cpu.pc
                        ));
                    }
                }
            }

            // A 020+ shares one clock timeline with the chip bus: the charge
            // above already advanced the chipset through the execution time
            // that did not overlap an access, and each access credited its own
            // clocks back, so there is nothing left to reconcile. The 68000
            // keeps its two timelines and the reconciliation below, which can
            // only ever add time.
            if self.sync_cck_on && !self.bus.bus.cpu_short_bus_cycle() {
                // Advance the chipset through this instruction's CPU-internal
                // cycles (cpu_cck minus the cycles already spent on the bus) so
                // the beam and DMA track the CPU's full instruction time.
                let cpu_cck_iter = cpu_cck.saturating_sub(cpu_cck_before);
                let bus_iter = self
                    .bus
                    .bus
                    .slice_bus_advanced_cck()
                    .saturating_sub(bus_before);
                if DEBUG_HOOKS && diag_cpu_sync_on() && diag_cpu_sync_pc_matches(self.cpu.pc) {
                    eprintln!(
                        "CPUSYNC boundary pc={:08x} cpu_cck={} bus_cck={} rem_cck={} v={:03x} h={:02x}",
                        self.cpu.pc,
                        cpu_cck_iter,
                        bus_iter,
                        cpu_cck_iter.saturating_sub(bus_iter),
                        self.bus.bus.agnus.vpos,
                        self.bus.bus.agnus.hpos,
                    );
                }
                self.bus
                    .bus
                    .advance_cpu_internal_cycles(cpu_cck_iter.saturating_sub(bus_iter));
            }

            // Stop the slice at an interactive breakpoint/watch hit; the
            // emulator ends the frame early and the window pauses.
            if DEBUG_HOOKS && self.ui_stop.is_some() {
                break;
            }

            if self.bus.bus.slice_preempted {
                break;
            }
        }

        // Apply the final instruction's deferred timed-device color clocks
        // (per-instruction flushes happen at the top of the next
        // `refresh_irq_line`, so the last one would otherwise stay pending).
        // This keeps `pending_device_cck` zero at every slice boundary, where
        // save states are taken -- the accumulator is not serialized.
        self.bus.flush_timed_devices_dcache_coherent();
        self.bus.bus.set_cpu_bus_arbitration_enabled(false);
        if self.cpu.is_stopped() && self.stop_poll_phase.is_none() {
            self.stop_poll_phase = Some((self.bus.bus.emulated_cck() & 1) as u8);
        }
        let (bus_advanced_cck, _bus_tick) = self.bus.bus.take_slice_bus_advance();
        if stopped {
            trace!(
                "m68k CPU stopped at PC={:#010X} SR={:#06X}",
                self.pc(),
                self.sr()
            );
        }
        Ok(CpuStepSlice {
            instructions,
            cpu_cycles,
            cpu_cck,
            bus_advanced_cck,
            stopped,
        })
    }

    /// Convert an instruction's CPU clocks to colour clocks of chipset time at
    /// the configured clock ratio. Sub-cck remainders carry across calls so an
    /// accelerated CPU (many clocks per cck) accumulates fractional cck
    /// instead of being rounded up to a whole cck per instruction.
    #[cfg(test)]
    fn charge_cpu_clocks(&mut self, cycles: i32) -> u32 {
        self.charge_cpu_clock_value(positive_cpu_cycles(cycles))
    }

    /// Charge instruction clocks less the transfer clocks a posted chip write
    /// overlapped with execution on the decoupled 020+ bus unit -- the beam
    /// must not advance for time the bus unit hid under the instruction.
    fn charge_cpu_clocks_less_bus_overlap(&mut self, cycles: i32) -> u32 {
        let overlap = self.bus.bus.take_cpu_bus_overlap_clocks();
        self.charge_cpu_clock_value(positive_cpu_cycles(cycles).saturating_sub(overlap))
    }

    fn charge_cpu_clock_value(&mut self, clocks: u32) -> u32 {
        if self.bus.bus.cpu_short_bus_cycle() && self.bus.bus.cpu_access_phase_sync() {
            // The 020+ shares one clock timeline with the chip bus, so the
            // sub-colour-clock phase lives there and an access can see where
            // in the colour clock the CPU is; see `Bus::cpu_chip_clock_phase`.
            return self.bus.bus.charge_cpu_clocks_to_cck(clocks);
        }
        let total = clocks + self.cpu_clock_carry;
        let cck = total / self.cpu_clocks_per_cck;
        self.cpu_clock_carry = total % self.cpu_clocks_per_cck;
        cck
    }

    /// Install the 68020/030/040 cache models. These default on for CPUs that
    /// have them (see `CpuModel::has_instruction_cache`/`has_data_cache`),
    /// matching real silicon where AmigaOS enables the cache via CACR; `[cpu]
    /// icache = false`/`dcache = false` opt out. With both false, CACR writes
    /// are tracked but have no effect. The cache is sized for the CPU: 256
    /// bytes (64 longwords) on the 020/030, 4 KB (1024) on the 040.
    pub fn set_cache_emulation(&mut self, icache: bool, dcache: bool) {
        let lines = cache_lines_for_cpu_type(self.cpu.cpu_type);
        self.bus.icache = icache.then(|| Box::new(crate::cache::CpuCache::new(lines)));
        self.bus.dcache = dcache.then(|| Box::new(crate::cache::CpuCache::new(lines)));
        self.last_cacr = 0;
        self.apply_cacr_updates();
        if icache || dcache {
            log::info!(
                "cpu cache emulation: icache={} dcache={} (CACR-controlled)",
                icache,
                dcache
            );
        }
    }

    /// Push CACR state into the cache models and run any pending clear
    /// strobes. Called after every instruction; a single compare when
    /// nothing changed.
    fn apply_cacr_updates(&mut self) {
        let ops = std::mem::take(&mut self.cpu.cacr_pending_ops);
        let cacr = self.cpu.cacr;
        if ops == 0 && cacr == self.last_cacr {
            return;
        }
        self.last_cacr = cacr;
        self.bus.apply_cache_control(cacr, self.cpu.caar, ops);
    }

    fn reset_cpu(&mut self) {
        self.cpu.reset(&mut self.bus);
        self.cpu.set_sr(0x2700);
        if self.cpu.is_060() {
            // Reset clears PCR.DFP, enabling the 060's FPU, but that FPU is
            // not 68040-compatible: every FSAVE/FRESTORE frame, NULL
            // included, is three long words, while exec's hand-built task
            // contexts carry the one-long NULL frame of the 68881/68882/
            // 68040. A 060 accelerator's boot ROM therefore disables the
            // FPU on every reset, and 68060.library re-enables it once it
            // has converted exec's context switch; model that firmware
            // here. An FPU-less LC/EC060 presents the same way (its core
            // reset already sets DFP, and holds it), so FP instructions
            // take the format $4 FPU-disabled exception instead of the
            // host's generic Line-F shim.
            self.cpu.pcr |= m68k::PCR_DFP;
        }
        self.apply_cacr_updates();
        debug!(
            "reset vector: SP={:#010X} PC={:#010X} SR={:#06X}",
            self.cpu.sp(),
            self.cpu.pc,
            self.cpu.get_sr()
        );
    }

    fn service_pending_irq_cycles(&mut self) -> Option<IrqDispatch> {
        let mut poll_wait_cycles = 0;
        if self.cpu.is_stopped()
            && self.cpu.cpu_type == CpuType::M68000
            && self.cpu_clocks_per_cck == 2
            && self.bus.bus.irq_latency_setting != 0
        {
            // STOP may advance to its next poll before refresh_irq_line. Other
            // paths use that method's flush, with no duplicate empty flush.
            self.bus.flush_timed_devices_dcache_coherent();
            let now = self.bus.bus.emulated_cck();
            let phase = *self.stop_poll_phase.get_or_insert((now & 1) as u8);
            if self.pending_irq_level() > ((self.cpu.get_sr() >> 8) & 7) as u8
                && now & 1 != u64::from(phase)
            {
                self.bus.bus.advance_cpu_internal_cycles(1);
                // This wait precedes exception execution. Include it in both
                // clock accounts so reconciliation cannot subtract it from
                // the exception's nominal internal cycles.
                poll_wait_cycles = self.cpu_clocks_per_cck as i32;
            }
        }
        let level = self.refresh_irq_line();
        if !self.cpu.check_interrupts() {
            return None;
        }
        let was_stopped = self.cpu.is_stopped();
        // Recognition belongs to this instruction boundary. Exception stack
        // writes and vector fetches advance the bus, so emitting afterwards
        // incorrectly stamps the event at the end of dispatch.
        self.bus.bus.note_cpu_irq_recognized(level);
        if was_stopped {
            self.bus.bus.note_cpu_stop(true);
        }
        let cycles = self.cpu.execute(&mut self.bus, 0);
        #[cfg(feature = "control")]
        let vector = self
            .cpu
            .last_exception_vector
            .unwrap_or(u32::from(level) + 24)
            .min(u32::from(u16::MAX)) as u16;
        Some(IrqDispatch {
            cycles: cycles.saturating_add(poll_wait_cycles),
            #[cfg(feature = "control")]
            level,
            #[cfg(feature = "control")]
            vector,
        })
    }

    fn pending_irq_level(&self) -> u8 {
        let bus = &self.bus.bus;
        // A freezer cartridge's button drives IPL to 7: non-maskable, so
        // Paula's INTENA and the SR mask have no say. The vector was just
        // written, so the bring-up guard below does not apply.
        if bus.cartridge_nmi_pending() {
            return 7;
        }
        if bus.gary_interrupts_disabled() {
            return 0;
        }
        let pulse = bus.cpu_masked_irq_pulse();
        if bus.paula.intena & INT_MASTER == 0 && pulse == 0 {
            return 0;
        }
        let enabled = if bus.paula.intena & INT_MASTER != 0 {
            bus.paula.intena & bus.cpu_visible_intreq()
        } else {
            0
        };
        let pending = enabled | pulse;
        let level = pending_ipl(pending);
        if level == 0 {
            return 0;
        }

        // Bring-up guard for the accelerated CPU path: hold off a vector whose handler slot still
        // reads zero. The peek is untranslated, so it only means anything
        // while the MMU is off (with translation enabled, VBR holds a
        // virtual address and the physical bytes under it are unrelated --
        // Linux/m68k maps its vector table high while low chip RAM is
        // cleared, and the guard would silence every interrupt for good).
        // A 68000 must acknowledge even an uninitialized handler. Its ROM
        // supplies the vector byte; suppressing delivery hides broken ROMs.
        if self.bus.bus.cpu_short_bus_cycle() && !self.cpu.tc_enable() {
            let vector_addr = self
                .cpu
                .vbr
                .wrapping_add(u32::from(bus.quick_vector(level).unwrap_or(24 + level)) * 4);
            if self.bus.peek_long(vector_addr) == 0 {
                return 0;
            }
        }
        level
    }

    fn force_fpu_line_f_if_needed(&mut self) -> bool {
        if self.fpu_enabled {
            return false;
        }
        // The 060 models FPU absence in the core via PCR.DFP (set on
        // every reset), with the proper format $4 disabled frame.
        if self.cpu.is_060() {
            return false;
        }
        let pc = self.cpu.pc;
        let opword = self.bus.peek_word(pc);
        if !is_fpu_instruction_family(opword) {
            return false;
        }

        let _ = self.bus.read_immediate_word(pc);
        self.cpu.ppc = pc;
        self.cpu.sr_save = self.cpu.get_sr();
        self.cpu.ir = opword as u32;
        let _cycles = self.cpu.take_fline_exception(&mut self.bus);
        true
    }
}

/// Which plain-memory region a CPU-visible address falls in, and the byte
/// offset into that region's backing store. Shared by every access path
/// (peek/debug-write for the debugger, and the real uncached read/write)
/// so the plain-memory part of the address map -- overlay ROM, chip RAM,
/// Zorro RAM, slow RAM, motherboard RAM, accelerator RAM, ROM, WCS,
/// extended ROM -- is only
/// decoded in one place. I/O regions (CIA, RTC, Gayle, custom chips, Zorro devices,
/// autoconfig) are not plain memory and stay in `read_sized_uncached` /
/// `write_sized`, which only reach them once this classifier returns
/// `None`.
enum PlainMemRegion {
    OverlayRom(usize),
    ChipRam(usize),
    ZorroRam(usize, usize),
    SlowRam(usize),
    MbRam(usize),
    AccelRam(usize),
    Rom(usize),
    Wcs(usize),
    ExtendedRom(usize),
    /// The freezer cartridge's RAM bank (`crate::cartridge`).
    Cartridge(usize),
}

impl CpuBus {
    fn mask(&self, address: u32) -> u32 {
        address & self.address_mask
    }

    /// Flush deferred timed-device colour clocks, then drop the data-cache
    /// model if any device's tick DMA'd into guest memory (copperhf
    /// draining a completed read into the caller's fast-RAM buffer, a
    /// plugin board writing a buffer). This is the asynchronous
    /// counterpart of the `clear_all` the synchronous device-access path
    /// below already performs on `DeviceHost::touched_memory`: without it,
    /// the DMA'd data reads back stale through the modelled 030/040/060
    /// data cache (PFS3 on a 68040 read corrupted file data through
    /// copperhf until this existed). Checked unconditionally -- the flag
    /// can be pending from an idle-CPU device advance even when no colour
    /// clocks are.
    fn flush_timed_devices_dcache_coherent(&mut self) {
        self.bus.flush_timed_devices();
        if self.bus.take_devices_wrote_memory() {
            if let Some(dcache) = self.dcache.as_deref_mut() {
                dcache.clear_all();
            }
        }
    }

    /// Which plain memory, if any, holds `addr..addr+size`, in the address
    /// decoders' priority order.
    ///
    /// Every CPU access that misses the cache models decodes here, so a
    /// board whose selects are fixed -- no Buster choosing windows, no
    /// expansion board asserting /OVR, no freezer cartridge bank -- takes
    /// [`Self::classify_fixed_select_memory`], which tries the same regions
    /// in the same order without the tests for those parts, and makes no
    /// calls: decoding stays as cheap as the motherboard's own selects.
    #[inline]
    fn classify_plain_memory(&self, addr: u32, size: usize) -> Option<PlainMemRegion> {
        if self.bus.mem.zorro.fixed_selects() && self.bus.cartridge.is_none() {
            self.classify_fixed_select_memory(addr, size)
        } else {
            self.classify_selected_memory(addr, size)
        }
    }

    /// [`Self::classify_plain_memory`] for a board with fixed selects: no
    /// /OVR board and no Buster on the Zorro chain, and no cartridge.
    fn classify_fixed_select_memory(&self, addr: u32, size: usize) -> Option<PlainMemRegion> {
        if let Some(off) = self.overlay_rom_offset(addr, size) {
            return Some(PlainMemRegion::OverlayRom(off));
        }
        if let Some(off) = self.chip_window_offset(addr, size) {
            return Some(PlainMemRegion::ChipRam(off));
        }
        if let Some((board, off)) = self.bus.mem.zorro.fixed_region_at(addr, size) {
            return Some(PlainMemRegion::ZorroRam(board, off));
        }
        if let Some(off) = region_offset(self.bus.mem.slow_ram.len(), SLOW_RAM_BASE, addr, size) {
            return Some(PlainMemRegion::SlowRam(off));
        }
        if let Some(off) = region_offset(
            self.bus.mem.mb_ram.len(),
            self.bus.mem.mb_ram_base(),
            addr,
            size,
        ) {
            return Some(PlainMemRegion::MbRam(off));
        }
        if let Some(off) = region_offset(self.bus.mem.accel_ram.len(), ACCEL_RAM_BASE, addr, size) {
            return Some(PlainMemRegion::AccelRam(off));
        }
        if let Some(off) = region_offset(self.bus.mem.rom.len(), ROM_BASE, addr, size) {
            return Some(PlainMemRegion::Rom(off));
        }
        if let Some(off) = region_offset(self.bus.mem.wcs.len(), WCS_BASE, addr, size) {
            return Some(PlainMemRegion::Wcs(off));
        }
        if let Some(off) = region_offset(
            self.bus.mem.extended_rom.len(),
            self.bus.mem.extended_rom_base,
            addr,
            size,
        ) {
            return Some(PlainMemRegion::ExtendedRom(off));
        }
        self.rom_mirror_region(addr, size)
    }

    /// [`Self::classify_plain_memory`] with every select a Buster, an /OVR
    /// board or a cartridge adds.
    #[inline(never)]
    fn classify_selected_memory(&self, addr: u32, size: usize) -> Option<PlainMemRegion> {
        if let Some((idx, off)) = self.bus.mem.zorro.override_ram(addr, size) {
            return Some(PlainMemRegion::ZorroRam(idx, off));
        }
        if let Some(off) = self.overlay_rom_offset(addr, size) {
            return Some(PlainMemRegion::OverlayRom(off));
        }
        if let Some(off) = self.chip_window_offset(addr, size) {
            return Some(PlainMemRegion::ChipRam(off));
        }
        if let Some((board, off)) = self.bus.mem.zorro.region_at(addr, size) {
            return Some(PlainMemRegion::ZorroRam(board, off));
        }
        if let Some(off) = region_offset(self.bus.mem.slow_ram.len(), SLOW_RAM_BASE, addr, size) {
            return Some(PlainMemRegion::SlowRam(off));
        }
        if let Some(off) = region_offset(
            self.bus.mem.mb_ram.len(),
            self.bus.mem.mb_ram_base(),
            addr,
            size,
        ) {
            return Some(PlainMemRegion::MbRam(off));
        }
        if let Some(off) = region_offset(self.bus.mem.accel_ram.len(), ACCEL_RAM_BASE, addr, size) {
            return Some(PlainMemRegion::AccelRam(off));
        }
        if let Some(off) = region_offset(self.bus.mem.rom.len(), ROM_BASE, addr, size) {
            return Some(PlainMemRegion::Rom(off));
        }
        if let Some(off) = region_offset(self.bus.mem.wcs.len(), WCS_BASE, addr, size) {
            return Some(PlainMemRegion::Wcs(off));
        }
        if let Some(off) = region_offset(
            self.bus.mem.extended_rom.len(),
            self.bus.mem.extended_rom_base,
            addr,
            size,
        ) {
            return Some(PlainMemRegion::ExtendedRom(off));
        }
        let cart = self.bus.cartridge.as_ref();
        let cartridge_region = cart
            .and_then(|c| c.offset(addr, size))
            .map(PlainMemRegion::Cartridge);
        // The sidecar asserts /OVR while its bank is visible. The UAE
        // HRTMon mapping retains the motherboard's ROM mirror priority.
        if cartridge_region.is_some()
            && cart.is_some_and(|c| c.model() == crate::cartridge::CartridgeModel::Demon2)
        {
            return cartridge_region;
        }
        self.rom_mirror_region(addr, size).or(cartridge_region)
    }

    /// The Kickstart images a board's address decoder adds beside the
    /// canonical selects.
    ///
    /// Gary's ROM select also answers at $E00000-$E7FFFF (the PALEN /ROMEN
    /// equation it absorbed), and Gayle's at $E00000-$E7FFFF and
    /// $A80000-$B7FFFF (Gayle specification 2.0), each presenting the same
    /// 512 KiB part. The A1000 and CDTV boards and Fat Gary have no such
    /// select, and a second ROM fitted at $E00000 takes the place of the
    /// mirror there. Gayle's 1 MiB select at $A80000-$B7FFFF passes A19 to
    /// the ROM, so with such a second ROM the half that answers at $E00000
    /// (A19 low) answers at $B00000 and the $F80000 half at $A80000.
    ///
    /// Only three 512 KiB blocks can hold a mirror, and the canonical
    /// selects are tried first, so no ordinary fetch pays for this. Kept
    /// inline: the plain-memory decode around it makes no calls.
    #[inline(always)]
    fn rom_mirror_region(&self, addr: u32, size: usize) -> Option<PlainMemRegion> {
        let block = addr >> 19;
        if !matches!(block, 0x15 | 0x16 | 0x1c) {
            return None;
        }
        let gayle = self.bus.gayle.is_some();
        let gary = !gayle
            && self.bus.gary.is_none()
            && self.bus.ramsey.is_none()
            && self.bus.akiko.is_none()
            && self.bus.cdtv.is_none()
            && self.bus.mem.wcs.is_empty();
        let rom = self.bus.mem.rom.len();
        let second = self.bus.mem.extended_rom.len();
        let second_at_e0 = second != 0 && self.bus.mem.extended_rom_base == 0x00E0_0000;
        match block {
            // $E00000-$E7FFFF
            0x1c if (gary || gayle) && second == 0 => {
                region_offset(rom, 0x00E0_0000, addr, size).map(PlainMemRegion::Rom)
            }
            // $A80000-$AFFFFF
            0x15 if gayle => region_offset(rom, 0x00A8_0000, addr, size).map(PlainMemRegion::Rom),
            // $B00000-$B7FFFF
            0x16 if gayle && second_at_e0 => {
                region_offset(second, 0x00B0_0000, addr, size).map(PlainMemRegion::ExtendedRom)
            }
            0x16 if gayle => region_offset(rom, 0x00B0_0000, addr, size).map(PlainMemRegion::Rom),
            _ => None,
        }
    }

    /// CPU-side chip RAM decode. The motherboard address decode (Gary and
    /// equivalents) routes the whole $000000-$1FFFFF window to Agnus, and
    /// Agnus only decodes as many address bits as it is wired to see
    /// (cpu_chip_decode_mask): an OCS 8370/8371 ignores A19/A20, so its
    /// 512 KiB image repeats at $080000/$100000/$180000; the 1 MiB 8372A
    /// ignores A20, repeating its 1 MiB image at $100000, and with only
    /// 512 KiB of chip RAM its A19 input is strapped to A23, so it repeats
    /// the first bank like OCS; the 2 MiB 8375/Alice decode the full window
    /// with no repeat. Within one image, addresses past the fitted RAM
    /// select no DRAM bank and stay open bus (e.g. $0C0000-$0FFFFF on an
    /// 8372A with 768 KiB fitted). Kickstart's chip sizing copes: it
    /// detects the wrap by checking whether a probe write aliased the
    /// bottom of RAM.
    fn chip_window_offset(&self, addr: u32, size: usize) -> Option<usize> {
        let len = self.bus.mem.chip_ram.len();
        if len == 0 || u64::from(addr) >= CHIP_WINDOW_SIZE {
            return None;
        }
        let off = (addr & self.bus.agnus.revision().cpu_chip_decode_mask(len)) as usize;
        (off.checked_add(size)? <= len).then_some(off)
    }

    /// Canonical custom-register page offset for a CPU access that the
    /// motherboard address decode routes to the custom chips: the canonical
    /// $DFF000 page on every machine, plus the mirrors Gary's coarse decode
    /// creates on the small-box machines (A1000/A500/A2000/CDTV). There the
    /// whole chip-register space answers custom-register accesses wherever
    /// no RAM or motherboard device claims the address: the empty
    /// trapdoor/"ranger" space above slow RAM in $C00000-$D7FFFF, the
    /// reserved $D80000-$DBFFFF pages, and $DE0000-$DFEFFF. Kickstart's
    /// slow-RAM sizing depends on the mirror to find the end of trapdoor
    /// RAM: exec writes INTENA at $xxF09A and reads INTENAR at $xxF01C at
    /// each 256K step, extending RAM until the mirror answers with the bits
    /// it just cleared. KS 1.2 trusts that test alone, so a floating bus
    /// there makes it size RAM to $DC0000 and crash into unmapped space
    /// (yellow screen); KS 1.3 added a write/read-back check that also
    /// stops on a floating bus. Gayle does not select these aliases. Fat
    /// Gary selects custom registers in the $C0-$CF and $DFC-$DFF pages.
    ///
    /// Whichever part asserts the select, the chips themselves only receive
    /// the register address lines RGA8-RGA1, so the bank repeats every $200
    /// inside any selected page: $DFF200 is $DFF000 again.
    fn custom_reg_page_offset(&self, addr: u32) -> Option<u32> {
        if self.bus.gary.is_some() {
            return ((0x00df_c000..0x00e0_0000).contains(&addr)
                || (0x00c0_0000..0x00d0_0000).contains(&addr))
            .then_some(addr & 0x1ff);
        }
        if range_contains(CUSTOM_BASE, CUSTOM_SIZE, addr) {
            return Some(addr & 0x1ff);
        }
        if self.bus.gayle.is_some() || self.bus.ramsey.is_some() {
            return None;
        }
        let ranger = (0x00C0_0000..0x00D8_0000).contains(&addr)
            && region_offset(self.bus.mem.slow_ram.len(), SLOW_RAM_BASE, addr, 1).is_none();
        let reserved = (0x00D8_0000..0x00DC_0000).contains(&addr);
        // $DC0000 stays carved out for the RTC select (floating when no
        // clock answers) and $DD0000 is undecoded, as on real boards.
        let below_canonical = (0x00DE_0000..CUSTOM_BASE).contains(&addr);
        (ranger || reserved || below_canonical).then_some(addr & 0x1ff)
    }

    /// The `$DC0000` clock page, a byte lane at a time.
    ///
    /// Both clock parts (MSM6242 and RP5C01) are four-bit chips wired to the
    /// low byte lane alone, so they answer on odd addresses and the even lane
    /// floats -- with or without a chip in the socket, since nothing else
    /// drives it either.
    ///
    /// The register select is A2-A5, so A1 does not reach the decode and each
    /// register answers at *both* of its odd bytes: register 0 at `+1` and
    /// `+3`, register 1 at `+5` and `+7`, and so on. AmigaOS addresses them at
    /// `base + N * 4 + 3` by convention, not because the part is deaf at `+1`.
    fn rtc_page_read(&mut self, addr: u32, size: usize) -> u32 {
        let mut value = 0u32;
        for i in 0..size {
            let byte = self.rtc_page_byte(addr.wrapping_add(i as u32));
            value = (value << 8) | u32::from(byte);
        }
        value
    }

    fn rtc_page_byte(&mut self, addr: u32) -> u8 {
        if addr & 1 == 0 {
            // The clock never drives this lane; it keeps the bus's charge.
            return (self.bus.data_bus >> 8) as u8;
        }
        if !self.bus.rtc_present() {
            return crate::rtc::EMPTY_SOCKET_LANE;
        }
        let secs = self.bus.emulated_seconds();
        self.bus.rtc.read(u64::from(addr - RTC_BASE), 1, secs) as u8
    }

    /// Writes take the same lanes as reads: a byte aimed at the even lane
    /// reaches nothing, and a wider access lands only its odd bytes.
    fn rtc_page_write(&mut self, addr: u32, size: usize, value: u32) {
        for i in 0..size {
            let addr = addr.wrapping_add(i as u32);
            if addr & 1 == 0 {
                continue;
            }
            let byte = u64::from(value >> (8 * (size - 1 - i)) & 0xFF);
            let secs = self.bus.emulated_seconds();
            self.bus
                .rtc
                .write(u64::from(addr - RTC_BASE), 1, byte, secs);
        }
    }

    fn peek_word(&self, address: u32) -> u16 {
        let addr = self.mask(address);
        ((self.peek_byte(addr) as u16) << 8) | self.peek_byte(addr.wrapping_add(1)) as u16
    }

    /// If COPPERLINE_DBG_MEMW is armed and this write [addr, addr+size) covers the
    /// watched word, record the post-write word value so the run loop can log
    /// the writer PC. Reads back via the same address decode as the CPU.
    fn dbg_note_memw(&mut self, addr: u32, size: usize) {
        let Some(watch) = self.dbg_memw_addr else {
            return;
        };
        let lo = self.mask(addr);
        let hi = lo.wrapping_add(size as u32);
        if watch >= lo && watch < hi {
            self.dbg_memw_hit = Some(self.peek_word(watch));
        }
    }

    fn peek_long(&self, address: u32) -> u32 {
        let addr = self.mask(address);
        ((self.peek_word(addr) as u32) << 16) | self.peek_word(addr.wrapping_add(2)) as u32
    }

    fn peek_byte(&self, address: u32) -> u8 {
        let addr = self.mask(address);
        match self.classify_plain_memory(addr, 1) {
            Some(PlainMemRegion::OverlayRom(off) | PlainMemRegion::Rom(off)) => {
                self.bus.mem.rom[off]
            }
            Some(PlainMemRegion::ChipRam(off)) => self.bus.mem.chip_ram[off],
            Some(PlainMemRegion::ZorroRam(board, off)) => self.bus.mem.zorro.board_ram(board)[off],
            Some(PlainMemRegion::SlowRam(off)) => self.bus.mem.slow_ram[off],
            Some(PlainMemRegion::MbRam(off)) => self.bus.mem.mb_ram[off],
            Some(PlainMemRegion::AccelRam(off)) => self.bus.mem.accel_ram[off],
            Some(PlainMemRegion::Wcs(off)) => self.bus.mem.wcs[off],
            Some(PlainMemRegion::ExtendedRom(off)) => self.bus.mem.extended_rom[off],
            Some(PlainMemRegion::Cartridge(off)) => self
                .bus
                .cartridge
                .as_ref()
                .map_or(0xFF, |c| c.read_byte(off, self.bus.data_bus)),
            None => {
                if crate::uaelib::UaeLib::decodes(addr) {
                    if let Some(b) = self
                        .bus
                        .uaelib
                        .as_ref()
                        .and_then(|u| u.peek_byte(addr - crate::uaelib::UAELIB_BASE))
                    {
                        return b;
                    }
                }
                0xFF
            }
        }
    }

    /// The regions `debug_write_byte` mutates; keep the two in step.
    fn debug_memory_writable(&self, address: u32) -> bool {
        match self.classify_plain_memory(self.mask(address), 1) {
            Some(PlainMemRegion::Cartridge(off)) => self
                .bus
                .cartridge
                .as_ref()
                .is_some_and(|c| c.ram_writable(off)),
            Some(
                PlainMemRegion::ChipRam(_)
                | PlainMemRegion::ZorroRam(..)
                | PlainMemRegion::SlowRam(_)
                | PlainMemRegion::MbRam(_)
                | PlainMemRegion::AccelRam(_),
            ) => true,
            _ => false,
        }
    }

    fn debug_write_byte(&mut self, address: u32, value: u8) -> bool {
        let addr = self.mask(address);
        match self.classify_plain_memory(addr, 1) {
            Some(PlainMemRegion::ChipRam(off)) => {
                self.bus.mem.chip_ram[off] = value;
                self.invalidate_debug_write(addr, 1);
                true
            }
            Some(PlainMemRegion::ZorroRam(board, off)) => {
                self.bus.mem.zorro.board_ram_mut(board)[off] = value;
                self.invalidate_debug_write(addr, 1);
                true
            }
            Some(PlainMemRegion::SlowRam(off)) => {
                self.bus.mem.slow_ram[off] = value;
                self.invalidate_debug_write(addr, 1);
                true
            }
            Some(PlainMemRegion::MbRam(off)) => {
                self.bus.mem.mb_ram[off] = value;
                self.invalidate_debug_write(addr, 1);
                true
            }
            Some(PlainMemRegion::AccelRam(off)) => {
                self.bus.mem.accel_ram[off] = value;
                self.invalidate_debug_write(addr, 1);
                true
            }
            Some(PlainMemRegion::Cartridge(off)) => {
                if let Some(cartridge) = self.bus.cartridge.as_mut() {
                    if !cartridge.ram_writable(off) {
                        return false;
                    }
                    cartridge.write_byte(off, value);
                }
                self.invalidate_debug_write(addr, 1);
                true
            }
            // Overlay ROM/ROM/WCS/extended ROM are not debugger-writable.
            _ => false,
        }
    }

    fn invalidate_debug_write(&mut self, addr: u32, size: usize) {
        if let Some(cache) = self.icache.as_deref_mut() {
            cache.invalidate_write(addr, size);
        }
        if let Some(cache) = self.dcache.as_deref_mut() {
            cache.invalidate_write(addr, size);
        }
    }

    /// Word-granular bus cycles for a CPU access of `size` bytes (the 68000
    /// performs one bus cycle per 16-bit word).
    fn access_words(size: usize) -> u32 {
        size.max(1).div_ceil(2) as u32
    }

    /// Bill an external-bus (fast RAM/ROM/WCS) access. In JIT mode the CPU
    /// models an ideal accelerator with zero-wait external memory -- the
    /// batch path bills one flat clock per instruction instead -- so these
    /// accesses cost nothing; chip/slow RAM (shared silicon, arbitrated)
    /// and the E-clock devices keep their real costs either way.
    fn bill_external_access(&mut self, size: usize) {
        if self.jit_enabled {
            return;
        }
        self.bus.cpu_external_access(Self::access_words(size));
    }

    /// Bill a ROM read: the generic external-bus cost, or Fat Gary's own
    /// cycle on the boards that have one. Every ROM fetch on every machine
    /// comes through here, so a board without a Fat Gary pays one test.
    #[inline]
    fn bill_rom(&mut self, addr: u32, size: usize, kind: CpuBusAccessKind) {
        if self.bus.gary.is_some() {
            self.bill_fat_gary_rom(addr, size, kind);
        } else {
            self.bill_external_access(size);
        }
    }

    /// Fat Gary runs the ROM cycle itself and ends it with *STERM after the
    /// number of board clocks its two jumpers select, 5 to 8 (Fat Gary
    /// specification, "ROM Timing"). The ROM is a 32-bit port, so one cycle
    /// delivers an aligned longword whatever the operand size, and an
    /// operand that straddles two longwords takes two. The CPU fetches
    /// opcodes a longword at a time: the second word of a longword it has
    /// just fetched costs no cycle. A Fat Gary whose jumpers were never
    /// recorded keeps the generic external-bus cost.
    #[inline(never)]
    fn bill_fat_gary_rom(&mut self, addr: u32, size: usize, kind: CpuBusAccessKind) {
        if self.jit_enabled {
            return;
        }
        let Some(gary) = self
            .bus
            .gary
            .as_mut()
            .filter(|gary| gary.rom_cycle_clocks().is_some())
        else {
            self.bus.cpu_external_access(Self::access_words(size));
            return;
        };
        let first = addr & !3;
        let last = addr.wrapping_add(size.max(1) as u32 - 1) & !3;
        if matches!(kind, CpuBusAccessKind::Fetch) {
            if size <= 2 && first == last && gary.rom_fetch_latch == Some(first) {
                return;
            }
            gary.rom_fetch_latch = Some(last);
        }
        self.bus
            .fat_gary_rom_cycles((last.wrapping_sub(first) >> 2) + 1);
    }

    fn bill_motherboard_ram(&mut self, addr: u32, size: usize) {
        if addr < 0x0700_0000 || self.bus.ramsey.is_none() {
            self.bill_external_access(size);
        } else if !self.jit_enabled {
            let last = (addr + size as u32 - 1) & !3;
            for beat in ((addr & !3)..=last).step_by(4) {
                self.bus.ramsey_access(beat, false);
            }
        }
    }

    /// Bill an access to Zorro board `board`'s RAM. Without a Buster that is
    /// the generic external-bus cost, decided before the board's bus
    /// version is even looked up: every fast-RAM access that misses the
    /// caches on an A500, A600 or A1200 comes through here.
    #[inline]
    fn bill_zorro_ram(&mut self, board: usize, addr: u32, size: usize) {
        if self.bus.buster.revision == crate::buster::Revision::Absent {
            self.bill_external_access(size);
            return;
        }
        let version = self.bus.mem.zorro.ram_version(board);
        self.bill_zorro(version, addr, size, true);
    }

    /// Bill an access to the I/O window of the Zorro board in device slot
    /// `slot`, as [`Self::bill_zorro_ram`] does for RAM.
    #[inline]
    fn bill_zorro_device(&mut self, slot: usize, addr: u32, size: usize) {
        if self.bus.buster.revision == crate::buster::Revision::Absent {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            return;
        }
        let version = self
            .bus
            .mem
            .zorro
            .device_version(slot)
            .expect("mapped board");
        self.bill_zorro(version, addr, size, false);
    }

    #[inline(never)]
    fn bill_zorro(
        &mut self,
        version: crate::zorro::ZorroVersion,
        addr: u32,
        size: usize,
        ram: bool,
    ) {
        if self.bus.buster.revision == crate::buster::Revision::Absent {
            if ram {
                self.bill_external_access(size);
            } else {
                self.bus.cpu_slow_external_access(Self::access_words(size));
            }
            return;
        }
        let width = version.width();
        let beats = ((addr as usize & (width - 1)) + size).div_ceil(width) as u32;
        let clocks = if width == 2 || self.bus.buster.revision == crate::buster::Revision::Rev7 {
            2
        } else {
            1
        };
        let clocks = clocks + self.bus.mem.zorro.slave_wait(addr);
        if width == 4 && self.bus.buster.revision == crate::buster::Revision::Rev9 {
            // Only requests raised during this strobe overlap its first CCK.
            self.flush_timed_devices_dcache_coherent();
            self.bus.buster.slave_start = true;
            self.bus.cpu_peripheral_clocks(1);
            self.bus.buster.slave_start = false;
            if beats * clocks > 1 {
                self.bus.cpu_peripheral_clocks(beats * clocks - 1);
            }
        } else {
            self.bus.cpu_peripheral_clocks(beats * clocks);
        }
    }

    /// Latch the last word the CPU drove onto (or sampled from) the shared
    /// data bus: undriven (unmapped) reads float to this value. A byte
    /// cycle drives one lane while the other keeps its previous charge.
    /// DMA fetches latch through their own paths (dma_slots /
    /// frame_capture); cache hits perform no bus cycle and do not latch.
    fn note_cpu_data_bus(&mut self, addr: u32, size: usize, value: u32) {
        // Only the 68000 shares the 16-bit chip data bus directly with
        // Agnus, which is the float-to-last-value behavior modeled here
        // (and what the vAmigaTS uninit tests pin down). The 020+ run on
        // their own wider local bus with different undriven behavior;
        // KS3.1-era memory probing misdetects if their reads echo here.
        if self.bus.cpu_short_bus_cycle() {
            return;
        }
        self.bus.data_bus = if size == 1 {
            let b = (value & 0xFF) as u16;
            if addr & 1 == 0 {
                (self.bus.data_bus & 0x00FF) | (b << 8)
            } else {
                (self.bus.data_bus & 0xFF00) | b
            }
        } else {
            // The last word of the transfer stays on the bus.
            (value & 0xFFFF) as u16
        };
    }

    /// A physical select collision or an injected fault raises BERR before
    /// the responding devices can consume this access.
    #[inline(always)]
    fn check_bus_fault(&mut self, address: u32, len: u32, write: bool) -> Result<(), BusFault> {
        // Without Buster there are no select collisions; with no injected
        // fault armed either, no access can fault here.
        if self.bus.buster.revision == crate::buster::Revision::Absent
            && !self.bus.bus_faults_armed()
        {
            return Ok(());
        }
        self.check_bus_fault_slow(address, len, write)
    }

    #[inline(never)]
    fn check_bus_fault_slow(
        &mut self,
        address: u32,
        len: u32,
        write: bool,
    ) -> Result<(), BusFault> {
        let addr = self.mask(address);
        if self
            .bus
            .mem
            .zorro
            .collision(self.bus.buster.revision, addr, len)
            || (self.bus.bus_faults_armed() && self.bus.take_injected_fault(addr, len, write))
        {
            return Err(BusFault {
                kind: BusFaultKind::BusError,
                address: addr,
            });
        }
        Ok(())
    }

    /// Report a CPU write that lands on memory already fetched as code.
    fn note_self_modifying_write(&mut self, addr: u32, len: u32) {
        let pc = self.diag_current_pc;
        let Some(smc) = self.bus.smc.as_mut() else {
            return;
        };
        if let Some(report) = smc.note_write(addr, len, pc) {
            log::warn!("smc: {}", crate::smc::SmcTracker::describe(&report));
        }
    }

    fn read_sized(&mut self, address: u32, size: usize, kind: CpuBusAccessKind) -> u32 {
        let value = self.read_sized_unobserved(address, size, kind);
        // MMIO watches see data reads with the value they returned;
        // instruction fetches are not register accesses.
        if kind != CpuBusAccessKind::Fetch && self.bus.mmio_watch_armed() {
            let addr = self.mask(address);
            self.bus.note_mmio_access(addr, size as u32, value, false);
        }
        value
    }

    fn read_sized_unobserved(&mut self, address: u32, size: usize, kind: CpuBusAccessKind) -> u32 {
        self.note_jit_bus_access(
            address,
            size,
            if kind == CpuBusAccessKind::Fetch {
                jit::JitAccess::Fetch
            } else {
                jit::JitAccess::Read
            },
        );
        let addr = self.mask(address);
        if kind == CpuBusAccessKind::Read {
            self.bus
                .ui_note_memory_read(crate::debugger::WatchSource::Cpu, addr, size as u32);
        }
        if self.bus.heat_map_armed() {
            // Instruction fetches count as reads: seeing where the CPU is
            // executing is half of what the map is for.
            self.bus
                .note_heat(addr, size as u32, crate::heatmap::Toucher::CpuRead);
        }
        let locked_read = self.bus.buster.cpu_locked && kind == CpuBusAccessKind::Read;
        if let (true, Some(cache)) = (locked_read, self.dcache.as_deref_mut()) {
            if self.cacr_040_layout {
                // MC68040UM 7.4.5 / MC68060UM 7.7.5: evict each matching
                // 16-byte line before the uncached operand transfer.
                let first = addr & !15;
                let last = addr.wrapping_add(size as u32 - 1) & !15;
                for offset in (0..last.wrapping_sub(first) + 16).step_by(4) {
                    cache.invalidate_write(first.wrapping_add(offset), 4);
                }
            } else {
                // MC68030UM 6.1.2.2: force a miss, then refresh the operand.
                cache.invalidate_write(addr, size);
            }
        }
        if !locked_read && (self.icache.is_some() || self.dcache.is_some()) {
            // Consume the tick-path DMA latch before any data-cache lookup:
            // under the JIT batch path a slow MMIO access mid-batch flushes
            // timed devices (whose tick can DMA into guest memory) without
            // passing the instruction-boundary coherent flush, so a driver
            // polling a completion register could otherwise hit a stale
            // line over the freshly DMA'd bytes later in the same batch.
            if kind == CpuBusAccessKind::Read
                && self.dcache.is_some()
                && self.bus.take_devices_wrote_memory()
            {
                if let Some(dcache) = self.dcache.as_deref_mut() {
                    dcache.clear_all();
                }
            }
            // 68020/030 cache models: a hit costs no bus cycle at all; a
            // miss goes through the normal (billed) path and then fills
            // the line from backing memory.
            if let Some(value) = self.cache_read(addr, size, kind) {
                if kind == CpuBusAccessKind::Fetch {
                    self.last_fetch_cache_hit = true;
                }
                return value;
            }
            let value = self.read_sized_uncached(addr, size, kind);
            self.cache_fill_after_miss(addr, size, kind);
            if kind == CpuBusAccessKind::Fetch {
                self.last_fetch_cache_hit = false;
                self.instruction_fetches_cached = false;
            }
            self.note_cpu_data_bus(addr, size, value);
            return value;
        }
        if kind == CpuBusAccessKind::Fetch {
            self.last_fetch_cache_hit = false;
            self.instruction_fetches_cached = false;
        }
        let value = self.read_sized_uncached(addr, size, kind);
        if locked_read && !self.cacr_040_layout && self.dcache.is_some() {
            self.cache_fill_after_miss(addr, size, kind);
        }
        self.note_cpu_data_bus(addr, size, value);
        value
    }

    #[inline]
    fn cache_read(&self, addr: u32, size: usize, kind: CpuBusAccessKind) -> Option<u32> {
        if size > 4 {
            return None;
        }
        match kind {
            CpuBusAccessKind::Fetch => self.icache.as_deref()?.read(addr, size),
            CpuBusAccessKind::Read => self.dcache.as_deref()?.read(addr, size),
            _ => None,
        }
    }

    /// Allocate the line a cache miss just read, when the cache may hold
    /// it. Every access the cache models miss comes through here, so the
    /// common case stays small enough to inline: a cache that is absent,
    /// disabled or frozen allocates nothing and skips the address decode,
    /// and only a board that bursts a line (Ramsey, or a Zorro III Buster)
    /// reaches the out-of-line burst fill.
    #[inline]
    fn cache_fill_after_miss(&mut self, addr: u32, size: usize, kind: CpuBusAccessKind) {
        let accepts = |cache: &Option<Box<crate::cache::CpuCache>>| {
            cache
                .as_deref()
                .is_some_and(|cache| cache.enabled && !cache.frozen)
        };
        let accepts = match kind {
            CpuBusAccessKind::Fetch => accepts(&self.icache),
            CpuBusAccessKind::Read => accepts(&self.dcache),
            _ => false,
        };
        if size > 4 || !accepts || self.in_cache_free_window(addr, size) {
            return;
        }
        let cacheable = match kind {
            CpuBusAccessKind::Fetch => self.icache_cacheable(addr),
            CpuBusAccessKind::Read => self.dcache_cacheable(addr),
            _ => false,
        };
        if !cacheable {
            return;
        }
        // Take the cache out so the fill closure can peek backing memory
        // through &self without a borrow conflict.
        let mut cache = match kind {
            CpuBusAccessKind::Fetch => self.icache.take(),
            CpuBusAccessKind::Read => self.dcache.take(),
            _ => None,
        };
        if let Some(cache) = cache.as_deref_mut() {
            cache.fill_after_miss(addr, size, |long| self.peek_long(long));
            // Only Ramsey and a Zorro III Buster burst the rest of a line.
            if cache.burst && (self.bus.ramsey.is_some() || self.bus.buster.revision.z3_master()) {
                self.burst_fill_line(cache, addr, kind);
            }
        }
        match kind {
            CpuBusAccessKind::Fetch => self.icache = cache,
            CpuBusAccessKind::Read => self.dcache = cache,
            _ => {}
        }
    }

    /// The follow-up longwords of a burst line fill after the demand
    /// longword `addr`, from Ramsey's motherboard RAM or a Zorro III board
    /// that acknowledges bursts through Buster.
    #[inline(never)]
    fn burst_fill_line(
        &mut self,
        cache: &mut crate::cache::CpuCache,
        addr: u32,
        kind: CpuBusAccessKind,
    ) {
        if self.bus.buster.cpu_locked || !cache.enabled || cache.frozen {
            return;
        }
        let line = addr & !15;
        let ramsey_ram = (0x0700_0000..0x0800_0000).contains(&line)
            && matches!(
                self.classify_plain_memory(line, 16),
                Some(PlainMemRegion::MbRam(_))
            );
        let follows = if ramsey_ram {
            let now = self.bus.ramsey_clock();
            self.bus.ramsey.as_mut().map_or(0, |r| {
                r.advance_to(now);
                r.burst_followups(addr)
            })
        } else if self.bus.buster.revision.z3_master() && self.bus.mem.zorro.burst_ram(line) {
            3
        } else {
            0
        };
        // The first longword was billed by the demand read. Buster
        // increments EA3:2, wrapping within the same 16-byte line.
        // All four data strobes share one /FCS. No other master
        // can acquire the bus between the demand and the wrap.
        let driving = std::mem::replace(&mut self.bus.buster.cpu_driving, true);
        for step in 1..=follows {
            let next = line | ((addr.wrapping_add(4 * step)) & 12);
            if ramsey_ram {
                if !self.jit_enabled {
                    self.bus.ramsey_access(next, true);
                }
                cache.fill_after_miss(next, 4, |long| self.peek_long(long));
            } else {
                cache.fill_after_miss(next, 4, |long| self.read_bus_cycle(long, 4, kind));
            }
        }
        self.bus.buster.cpu_driving = driving;
    }

    /// What the instruction cache may hold: any RAM or ROM. The boot-time
    /// overlay window is excluded so entries never alias the ROM image at
    /// chip addresses. Like real silicon, cached lines go stale if anyone
    /// (CPU or DMA) rewrites the backing memory; software clears via CACR.
    fn icache_cacheable(&self, addr: u32) -> bool {
        if self.overlay_rom_offset(addr, 1).is_some() {
            return false;
        }
        self.chip_window_offset(addr, 1).is_some()
            || self.bus.mem.zorro.cacheable_ram(addr)
            || region_offset(self.bus.mem.slow_ram.len(), SLOW_RAM_BASE, addr, 1).is_some()
            || region_offset(
                self.bus.mem.mb_ram.len(),
                self.bus.mem.mb_ram_base(),
                addr,
                1,
            )
            .is_some()
            || region_offset(self.bus.mem.accel_ram.len(), ACCEL_RAM_BASE, addr, 1).is_some()
            || region_offset(self.bus.mem.rom.len(), ROM_BASE, addr, 1).is_some()
            || region_offset(
                self.bus.mem.extended_rom.len(),
                self.bus.mem.extended_rom_base,
                addr,
                1,
            )
            .is_some()
            || self.rom_mirror_region(addr, 1).is_some()
            || self.bus.cartridge.as_ref().is_some_and(|c| c.decodes(addr))
    }

    /// What the data cache may hold: expansion RAM, motherboard RAM,
    /// accelerator RAM, and ROM only. Chip and slow RAM are excluded (CIIN),
    /// as on real Amigas, because DMA writes them behind the CPU's back.
    fn dcache_cacheable(&self, addr: u32) -> bool {
        if self.overlay_rom_offset(addr, 1).is_some() {
            return false;
        }
        self.bus.mem.zorro.cacheable_ram(addr)
            || region_offset(
                self.bus.mem.mb_ram.len(),
                self.bus.mem.mb_ram_base(),
                addr,
                1,
            )
            .is_some()
            || region_offset(self.bus.mem.accel_ram.len(), ACCEL_RAM_BASE, addr, 1).is_some()
            || region_offset(self.bus.mem.rom.len(), ROM_BASE, addr, 1).is_some()
            || region_offset(
                self.bus.mem.extended_rom.len(),
                self.bus.mem.extended_rom_base,
                addr,
                1,
            )
            .is_some()
            || self.rom_mirror_region(addr, 1).is_some()
            || self.bus.cartridge.as_ref().is_some_and(|c| c.decodes(addr))
    }

    fn first_memory_beat(&self, addr: u32, size: usize) -> usize {
        if self.bus.mem.overlay && (addr & 0x7ffff) + size as u32 > 0x80000 {
            if let Some(off) = self.overlay_rom_offset(addr, 1) {
                return (self.bus.mem.rom.len() - off).min(size);
            }
        }
        if self.bus.buster.revision != crate::buster::Revision::Absent {
            return self.bus.zorro_first_beat(addr, size);
        }
        size
    }

    /// No boot overlay and no Buster: the operand cannot straddle the
    /// overlay ROM image or split at a Zorro port width, and no expansion
    /// master holds a grant to finish first. The access goes straight to
    /// `read_bus_cycle`/`write_bus_cycle`, which still run any cycles the
    /// target itself needs (an AGA custom register longword is two word
    /// cycles there).
    #[inline(always)]
    fn skips_overlay_split_and_buster(&self) -> bool {
        !self.bus.mem.overlay
            && self.bus.buster.revision == crate::buster::Revision::Absent
            && !self.bus.buster.wired
    }

    #[inline(always)]
    fn read_sized_uncached(&mut self, address: u32, size: usize, kind: CpuBusAccessKind) -> u32 {
        if self.skips_overlay_split_and_buster() {
            return self.read_bus_cycle(address, size, kind);
        }
        self.read_sized_uncached_split(address, size, kind)
    }

    #[inline(never)]
    fn read_sized_uncached_split(
        &mut self,
        address: u32,
        size: usize,
        kind: CpuBusAccessKind,
    ) -> u32 {
        if size > 1 && (size > 2 || address & 1 != 0) {
            let addr = self.mask(address);
            let first = self.first_memory_beat(addr, size);
            if first < size {
                let hi = self.read_sized_uncached(address, first, kind);
                let lo = self.read_sized_uncached(
                    address.wrapping_add(first as u32),
                    size - first,
                    kind,
                );
                return (hi << ((size - first) * 8)) | lo;
            }
        }
        if !self.bus.buster.wired || self.bus.buster.cpu_driving {
            return self.read_bus_cycle(address, size, kind);
        }
        // Buster arbitrates the cycle against the other bus masters.
        self.note_wait_impure();
        self.bus.begin_buster_cpu_cycle();
        let value = self.read_bus_cycle(address, size, kind);
        self.bus.buster.cpu_driving = false;
        value
    }

    fn read_bus_cycle(&mut self, address: u32, size: usize, kind: CpuBusAccessKind) -> u32 {
        let addr = self.mask(address);
        if let Some(value) = self
            .bus
            .cartridge
            .as_mut()
            .and_then(|c| c.observe_read(addr, size, kind == CpuBusAccessKind::Fetch))
        {
            self.note_wait_impure();
            self.bill_external_access(size);
            return value;
        }
        match self.classify_plain_memory(addr, size) {
            Some(PlainMemRegion::OverlayRom(off)) => {
                self.bill_rom(addr, size, kind);
                let value = read_be(&self.bus.mem.rom, off, size);
                self.note_wait_read(addr, size, value);
                return value;
            }
            Some(PlainMemRegion::ChipRam(off)) => {
                self.note_wait_impure();
                let mut sampled = None;
                self.bus
                    .grant_cpu_bus_access_sampled(Some(addr), size, kind, |bus, start, len| {
                        let value = read_be(&bus.mem.chip_ram, off + start, len);
                        sampled = Some(match sampled {
                            Some(previous) => (previous << (len * 8)) | value,
                            None => value,
                        });
                    });
                return sampled.unwrap_or_else(|| read_be(&self.bus.mem.chip_ram, off, size));
            }
            Some(PlainMemRegion::ZorroRam(board, off)) => {
                if self.bus.buster.revision != crate::buster::Revision::Absent {
                    // Buster times the cycle against the other masters.
                    self.note_wait_impure();
                }
                self.bill_zorro_ram(board, addr, size);
                let value = read_be(self.bus.mem.zorro.board_ram(board), off, size);
                self.note_wait_read(addr, size, value);
                return value;
            }
            Some(PlainMemRegion::MbRam(off)) => {
                if addr >= 0x0700_0000 && self.bus.ramsey.is_some() {
                    // Ramsey's page and refresh state follow the clock.
                    self.note_wait_impure();
                }
                self.bill_motherboard_ram(addr, size);
                let value = read_be(&self.bus.mem.mb_ram, off, size);
                self.note_wait_read(addr, size, value);
                return value;
            }
            Some(PlainMemRegion::AccelRam(off)) => {
                // CPU-slot (accelerator) fast RAM: local RAM on the CPU
                // board, off the chip bus, at uncontended external speed.
                self.bill_external_access(size);
                let value = read_be(&self.bus.mem.accel_ram, off, size);
                self.note_wait_read(addr, size, value);
                return value;
            }
            Some(PlainMemRegion::SlowRam(off)) => {
                self.note_wait_impure();
                // "Slow"/trapdoor RAM at $C00000 is decoded by Gary and reached
                // through Agnus on the chip bus, so the CPU contends for it cycle
                // by cycle exactly like chip RAM (that is why it is "slow" and does
                // not accelerate chip-bus-bound code). Arbitrate it like chip RAM,
                // not as uncontended external memory, and sample it at the
                // granted slot like chip RAM too: on an 8372A strapped for
                // 512 KiB of chip RAM it is Agnus's second DRAM bank, which
                // DMA can write in the bus cycle's trailing colour clock.
                let mut sampled = None;
                self.bus
                    .grant_cpu_bus_access_sampled(Some(addr), size, kind, |bus, start, len| {
                        let value = read_be(&bus.mem.slow_ram, off + start, len);
                        sampled = Some(match sampled {
                            Some(previous) => (previous << (len * 8)) | value,
                            None => value,
                        });
                    });
                return sampled.unwrap_or_else(|| read_be(&self.bus.mem.slow_ram, off, size));
            }
            Some(PlainMemRegion::Rom(off)) => {
                self.bill_rom(addr, size, kind);
                let value = read_be(&self.bus.mem.rom, off, size);
                self.note_wait_read(addr, size, value);
                return value;
            }
            // A1000 WCS at $FC0000 (empty -> no match on other machines): the
            // 256 KiB writable control store the boot ROM loads Kickstart into.
            Some(PlainMemRegion::Wcs(off)) => {
                self.bill_external_access(size);
                let value = read_be(&self.bus.mem.wcs, off, size);
                self.note_wait_read(addr, size, value);
                return value;
            }
            Some(PlainMemRegion::ExtendedRom(off)) => {
                self.bill_rom(addr, size, kind);
                let value = read_be(&self.bus.mem.extended_rom, off, size);
                self.note_wait_read(addr, size, value);
                return value;
            }
            Some(PlainMemRegion::Cartridge(off)) => {
                self.note_wait_impure();
                // The freezer cartridge's bank: RAM on the expansion bus,
                // off the chip bus, at external-bus cost like Zorro RAM.
                self.bill_external_access(size);
                return self.bus.cartridge.as_ref().map_or(0xFFFF_FFFF, |c| {
                    (0..size).fold(0, |v, i| {
                        v << 8 | u32::from(c.read_byte(off + i, self.bus.data_bus))
                    })
                });
            }
            None => self.note_wait_impure(),
        }
        self.read_device_cycle(addr, size, kind)
    }

    /// The rest of [`Self::read_bus_cycle`]: an access no plain memory
    /// answers, decoded by the CIA, custom-register and I/O device selects.
    /// Out of line, so the plain-memory reads before it -- most of a
    /// program's cache misses -- keep a small frame instead of setting up
    /// this whole decode.
    #[inline(never)]
    fn read_device_cycle(&mut self, addr: u32, size: usize, kind: CpuBusAccessKind) -> u32 {
        if let Some((cia_a, cia_b)) = self.gary_vpa_select(addr) {
            if size == 4 {
                // A long operand is two word cycles, each with its own
                // decode, chip selects and byte lanes.
                let hi = self.read_bus_cycle(addr, 2, kind);
                let lo = self.read_bus_cycle(addr.wrapping_add(2), 2, kind);
                return (hi << 16) | (lo & 0xffff);
            }
            // The E-clock cycle runs for the whole /VPA range, whether or
            // not either chip select follows.
            self.bus.cpu_cia_access(Self::access_words(size));
            let off = u64::from(addr & 0xfff);
            // CIA-B drives D15-D8 and CIA-A D7-D0. A lane no selected chip
            // drives floats, and a chip whose lane the CPU is not reading
            // is not read: its register side effects do not happen.
            let floating = u32::from(self.bus.data_bus);
            let upper = size == 2 || addr & 1 == 0;
            let lower = size == 2 || addr & 1 != 0;
            let mut value = 0;
            if upper {
                let byte = if cia_b {
                    // A word read returns CIA-B's byte already in D15-D8.
                    self.bus.cia_b_read(off, size) as u32 >> ((size - 1) * 8)
                } else {
                    floating >> 8
                };
                value = byte & 0xff;
            }
            if lower {
                let byte = if cia_a {
                    self.bus.cia_a_read(off, size) as u32
                } else {
                    floating
                };
                value = (value << 8) | (byte & 0xff);
            }
            self.bus.cpu_cia_access_finish();
            return value;
        }
        if range_contains(CIA_A_BASE, CIA_A_SIZE, addr) {
            self.bus.cpu_cia_access(Self::access_words(size));
            let value = self.bus.cia_a_read(u64::from(addr - CIA_A_BASE), size) as u32;
            self.bus.cpu_cia_access_finish();
            return value;
        }
        if range_contains(CIA_B_BASE, CIA_B_SIZE, addr) {
            self.bus.cpu_cia_access(Self::access_words(size));
            let value = self.bus.cia_b_read(u64::from(addr - CIA_B_BASE), size) as u32;
            self.bus.cpu_cia_access_finish();
            return value;
        }
        if self.bus.cdtv.is_some() && range_contains(CDTV_BATTRAM_BASE, CDTV_BATTRAM_SIZE, addr) {
            // CDTV battery-backed bookmark RAM overlays the top half of
            // the RTC page.
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if let Some(cdtv) = self.bus.cdtv.as_ref() {
                return cdtv.battram_read(addr - CDTV_BATTRAM_BASE, size);
            }
        }
        if range_contains(RTC_BASE, RTC_SIZE, addr) {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            return self.rtc_page_read(addr, size);
        }
        if self.bus.gayle.is_some()
            && (range_contains(GAYLE_BASE, GAYLE_SIZE, addr)
                || range_contains(GAYLE_ID_BASE, GAYLE_ID_SIZE, addr))
        {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if let Some(gayle) = self.bus.gayle.as_mut() {
                let value = gayle.read(addr, size);
                if gayle.take_activity() {
                    self.bus.note_hdd_activity();
                }
                self.latch_jit_data_port(addr);
                return value;
            }
        }
        // Gayle's PCMCIA slot windows. Zorro II RAM configured over the
        // common window has already been claimed above (`classify_plain_
        // memory`), so the card never answers an address a board owns; an
        // empty or disabled socket leaves the address unmapped.
        if self.bus.gayle.is_some() && crate::pcmcia::decodes(addr) {
            if let Some(value) = self.bus.pcmcia_read(addr, size) {
                self.bus.cpu_slow_external_access(Self::access_words(size));
                if self.bus.take_pcmcia_activity() {
                    self.bus.note_hdd_activity();
                }
                return value;
            }
        }
        if self.bus.uaelib.is_some() && crate::uaelib::UaeLib::decodes(addr) {
            // The uaelib trap stub (crate::uaelib): ROM-like memory (WinUAE's
            // rtarea is a plain ROM bank) the CPU also fetches instructions
            // from, so it costs what the Kickstart ROM costs.
            self.bill_external_access(size);
            if let Some(uaelib) = self.bus.uaelib.as_ref() {
                return uaelib.read(addr - crate::uaelib::UAELIB_BASE, size);
            }
        }
        if size == 1 && self.bus.ramsey.is_some() && crate::ramsey::decodes(addr) {
            self.bus.cpu_slow_external_access(1);
            let now = self.bus.ramsey_clock();
            if let Some(ramsey) = self.bus.ramsey.as_mut() {
                ramsey.advance_to(now);
                return u32::from(ramsey.read_byte(addr));
            }
        }
        if size == 1 && self.bus.gary.is_some() && crate::gary::decodes(addr) {
            self.bus.cpu_slow_external_access(1);
            if let Some(gary) = self.bus.gary.as_ref() {
                return u32::from(gary.read_byte(addr));
            }
        }
        if size == 1 && self.bus.sdmac.is_some() && crate::sdmac::Sdmac::decodes(addr) {
            self.bus.cpu_slow_external_access(1);
            let value = self
                .bus
                .sdmac
                .as_mut()
                .map(|sdmac| (u32::from(sdmac.read_byte(addr)), sdmac.take_activity()));
            if let Some((value, activity)) = value {
                if activity {
                    self.bus.note_hdd_activity();
                }
                return value;
            }
        }
        if self.bus.ide_a4000.is_some() && crate::ide_a4000::IdeA4000::decodes(addr) {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if let Some(ide) = self.bus.ide_a4000.as_mut() {
                let value = ide.read(addr, size);
                if ide.take_activity() {
                    self.bus.note_hdd_activity();
                }
                self.latch_jit_data_port(addr);
                return value;
            }
        }
        // A configured functional Zorro board window (registers, boot ROM, DMA
        // strobes): the chain maps it to a device slot. Off the chip bus like
        // Gayle.
        if let Some((crate::zorro::BoardBacking::Device(slot), off)) =
            self.bus.mem.zorro.device_region_at(addr, size)
        {
            // The batch path runs a board's plain boot ROM as zero-wait
            // local memory, like Kickstart ROM (`board_plain_rom`).
            if let Some(rom) = self.board_plain_rom(addr, size) {
                return read_be(rom, 0, size);
            }
            self.bill_zorro_device(slot, addr, size);
            #[cfg(feature = "wasm-boards")]
            if let Some(v) = self
                .bus
                .wasm_board_call(slot, crate::wasmboard::BoardCall::Read(off, size))
            {
                return v;
            }
            let (value, activity) = {
                let mem = &mut self.bus.mem;
                let dev = &mut self.bus.devices[slot];
                let mut host = crate::zorro_device::DeviceHost::for_slot(mem, slot);
                // MEMZ2 asserts both read strobes. IOZ2 preserves the CPU byte lanes.
                let v = if size == 1
                    && self.bus.buster.revision.super_buster()
                    && crate::buster::Z2_MEMORY.contains(&addr)
                    && !dev.whole_operand()
                {
                    let word = crate::zorro_device::ZorroDevice::read(dev, off & !1, 2, &mut host);
                    if off & 1 == 0 {
                        (word >> 8) & 0xff
                    } else {
                        word & 0xff
                    }
                } else {
                    crate::zorro_device::ZorroDevice::read(dev, off, size, &mut host)
                };
                (v, crate::zorro_device::ZorroDevice::take_activity(dev))
            };
            self.bus.sample_buster_requests();
            if activity {
                self.bus.note_hdd_activity();
            }
            return value;
        }
        if self.bus.akiko.is_some()
            && range_contains(crate::akiko::AKIKO_BASE, crate::akiko::AKIKO_SIZE, addr)
        {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            let now = self.bus.emulated_cck();
            if let Some(akiko) = self.bus.akiko.as_mut() {
                akiko.set_trace_clock(now);
                return akiko.read(addr, size, &mut self.bus.mem);
            }
        }
        if self
            .bus
            .cdtv
            .as_ref()
            .is_some_and(|cdtv| cdtv.maps_address(addr))
        {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if let Some(cdtv) = self.bus.cdtv.as_mut() {
                // The CDTV self-decodes its 64K window; pass the window offset
                // through the ZorroDevice boundary (its read ignores memory).
                let mut host = crate::zorro_device::DeviceHost::new(&mut self.bus.mem);
                return crate::zorro_device::ZorroDevice::read(
                    cdtv,
                    addr & 0xFFFF,
                    size,
                    &mut host,
                );
            }
        }
        if let Some(off) = self.custom_reg_page_offset(addr) {
            if size == 4 {
                // The registers are a 16-bit port on every board, so a long
                // access is two word cycles. Each is decoded and sampled on
                // its own, so the second word comes one cycle later and
                // from whatever its address selects.
                if addr & 1 != 0 {
                    // Only a 68020 or later runs a long at an odd address
                    // (the 68000 and 68010 take an address error first).
                    // Its bus sizing moves it through a 16-bit port as a
                    // byte, a word and a byte (MC68020UM 5.2.2).
                    let first = self.read_bus_cycle(addr, 1, kind);
                    let middle = self.read_bus_cycle(addr.wrapping_add(1), 2, kind);
                    let last = self.read_bus_cycle(addr.wrapping_add(3), 1, kind);
                    return ((first & 0xff) << 24) | ((middle & 0xffff) << 8) | (last & 0xff);
                }
                let hi = self.read_bus_cycle(addr, 2, kind);
                let lo = self.read_bus_cycle(addr.wrapping_add(2), 2, kind);
                return (hi << 16) | (lo & 0xffff);
            }
            // Custom registers live on the chip bus; custom_read itself
            // grants the contended chip-bus slot.
            return self.bus.custom_read(u64::from(off), size) as u32;
        }
        if self.bus.buster.revision.super_buster() && self.bus.mem.zorro.native_config(addr) {
            self.bill_zorro(crate::zorro::ZorroVersion::III, addr, size, false);
            return self.bus.mem.zorro.config_read(u64::from(addr), size) as u32;
        }
        if range_contains(AUTOCONFIG_BASE as u32, AUTOCONFIG_SIZE as u32, addr) {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            // The CDTV DMAC sits first in the autoconfig daisy chain.
            if let Some(cdtv) = self.bus.cdtv.as_ref() {
                if cdtv.in_config_space() {
                    return cdtv.config_read(addr, size);
                }
            }
            return self.bus.mem.zorro.config_read(u64::from(addr), size) as u32;
        }

        if size > 1 {
            let mut value = 0u32;
            for idx in 0..size {
                let byte_addr = addr.wrapping_add(idx as u32);
                // One 16-bit bus cycle covers both bytes of an aligned word.
                // If this byte lands in unmapped space, bill it only when it
                // starts a new cycle (the access's first byte, or an even
                // address continuing it); the odd second byte of the same
                // word rides the cycle already paid for. Without this, a
                // word read of unmapped space costs two full bus cycles --
                // exec's ROMTAG scan of the empty FMV/expansion window
                // ($A80000+) is a word-read loop and paid double, starting
                // the CD32 boot show seconds late.
                self.unmapped_read_continues_word = idx != 0 && byte_addr & 1 == 1;
                value = (value << 8) | self.read_sized_uncached(byte_addr, 1, kind);
            }
            self.unmapped_read_continues_word = false;
            return value;
        }

        if !self.unmapped_read_continues_word {
            // Real-CD32 probe measurement (tools/cd32-probe rows URD/ROMRD):
            // a word-read loop over the empty $A80000 expansion window runs
            // at exactly the Kickstart-ROM pace, 12.0 CPU clocks per
            // iteration -- unmapped space is auto-acknowledged at ordinary
            // external-cycle speed, not at the slower CIA/peripheral pace.
            self.bus.cpu_external_access(1);
        }
        // Undriven (unmapped) read: float to the last value the chip data bus
        // carried (display/audio DMA), as on the Agnus-arbitrated chip bus --
        // not a fixed all-ones pattern. `size` is always 1 here (size>1 recurses
        // to byte reads); a 68000 byte read takes the high data-bus byte at even
        // addresses, the low byte at odd.
        let data_bus = self.bus.data_bus;
        let value = if addr & 1 == 0 {
            u32::from(data_bus >> 8)
        } else {
            u32::from(data_bus & 0xFF)
        };
        if self
            .bus
            .log_unmapped
            .as_ref()
            .is_some_and(|r| r.contains(&addr))
        {
            log::info!("unmapped rd {addr:#08X}.b -> {value:#04X} (floating bus)");
        }
        value
    }

    /// Whether a three-byte operand at `address` lands entirely inside plain
    /// memory, and so can be moved as one sized access.
    ///
    /// This is the 68020's dynamic bus sizing decided in advance. The
    /// processor requests the whole operand and the addressed port answers
    /// with its own width: a 32-bit port (A3000 or Alice chip RAM, fast RAM)
    /// takes all three bytes in one cycle, while a 16-bit port makes the
    /// processor run a word cycle and then a byte cycle for the remainder.
    /// Plain memory is a byte array whichever width it answers at, so a
    /// single sized access carries the right data and `grant_cpu_bus_access_at`
    /// already bills it by port width. Every device port on an Amiga is 16
    /// bits, and a device decodes a register per access rather than a byte
    /// range -- one three-byte read of $DFFxxx is not a register -- so those
    /// keep the split cycles, which is both what the silicon runs and what
    /// preserves each register's own read/write side effects.
    ///
    /// A span crossing out of a region also lands here: `region_offset` only
    /// matches when the whole operand fits, so the split path handles the
    /// halves through their own decodes.
    fn three_byte_operand_is_plain_memory(&self, address: u32) -> bool {
        self.classify_plain_memory(self.mask(address), 3).is_some()
    }

    fn read_three_bytes_plain(&mut self, address: u32) -> u32 {
        self.sample_ipl();
        self.read_sized(address, 3, CpuBusAccessKind::Read)
    }

    fn write_three_bytes_plain(&mut self, address: u32, value: u32) {
        self.sample_ipl();
        self.write_sized(address, 3, value);
    }

    fn write_sized(&mut self, address: u32, size: usize, value: u32) {
        self.note_jit_bus_access(address, size, jit::JitAccess::Write);
        self.write_sized_unobserved(address, size, value);
        // MMIO watches see the write once it has landed, stamped like a
        // read: at the end of the access, when the device has it.
        if self.bus.mmio_watch_armed() {
            let addr = self.mask(address);
            self.bus.note_mmio_access(addr, size as u32, value, true);
        }
    }

    #[inline(always)]
    fn write_sized_unobserved(&mut self, address: u32, size: usize, value: u32) {
        self.note_wait_impure();
        if self.skips_overlay_split_and_buster() {
            self.write_bus_cycle(address, size, value);
            return;
        }
        self.write_sized_unobserved_split(address, size, value);
    }

    #[inline(never)]
    fn write_sized_unobserved_split(&mut self, address: u32, size: usize, value: u32) {
        if size > 1 && (size > 2 || address & 1 != 0) {
            let addr = self.mask(address);
            let first = self.first_memory_beat(addr, size);
            if first < size {
                self.write_sized_unobserved(address, first, value >> ((size - first) * 8));
                self.write_sized_unobserved(
                    address.wrapping_add(first as u32),
                    size - first,
                    value,
                );
                return;
            }
        }
        if !self.bus.buster.wired || self.bus.buster.cpu_driving {
            self.write_bus_cycle(address, size, value);
            return;
        }
        self.bus.begin_buster_cpu_cycle();
        self.write_bus_cycle(address, size, value);
        self.bus.buster.cpu_driving = false;
    }

    fn write_bus_cycle(&mut self, address: u32, size: usize, value: u32) {
        let addr = self.mask(address);
        if let Some(cart) = &mut self.bus.cartridge {
            cart.observe_write(addr, size, value);
        }
        self.note_cpu_data_bus(addr, size, value);
        if self.bus.smc.is_some() {
            self.note_self_modifying_write(addr, size as u32);
        }
        if self.bus.heat_map_armed() {
            self.bus
                .note_heat(addr, size as u32, crate::heatmap::Toucher::CpuWrite);
        }
        if let Some(dcache) = self.dcache.as_deref_mut() {
            // Write-through with invalidate-on-hit: the write itself goes
            // to memory below; later reads refill. (The instruction cache
            // intentionally does NOT snoop writes, like real silicon.)
            dcache.invalidate_write(addr, size);
        }
        match self.classify_plain_memory(addr, size) {
            Some(PlainMemRegion::OverlayRom(_)) => {
                self.bill_external_access(size);
                return;
            }
            Some(PlainMemRegion::ChipRam(off)) => {
                let mut committed = false;
                self.bus.grant_cpu_bus_access_sampled(
                    Some(addr),
                    size,
                    CpuBusAccessKind::Write,
                    |bus, start, len| {
                        let part = value >> ((size - start - len) * 8);
                        bus.record_cpu_chip_ram_write(off + start, len, part);
                        write_be(&mut bus.mem.chip_ram, off + start, len, part);
                        committed = true;
                    },
                );
                // Unclocked debugger/setup accesses and the 020+ posted-write
                // path do not invoke the classic transfer callback.
                if !committed {
                    self.bus.record_cpu_chip_ram_write(off, size, value);
                    write_be(&mut self.bus.mem.chip_ram, off, size, value);
                }
                self.bus.ui_note_cpu_ram_write(addr, size);
                self.dbg_note_memw(addr, size);
                if off as u32 != addr {
                    // The write landed through an Agnus image repeat: note
                    // the canonical chip address as well as the CPU's bus
                    // address, so watchpoints and UI highlights fire
                    // whichever alias of the RAM cell they were set on.
                    self.bus.ui_note_cpu_ram_write(off as u32, size);
                    self.dbg_note_memw(off as u32, size);
                }
                return;
            }
            Some(PlainMemRegion::ZorroRam(board, off)) => {
                self.bill_zorro_ram(board, addr, size);
                write_be(self.bus.mem.zorro.board_ram_mut(board), off, size, value);
                return;
            }
            Some(PlainMemRegion::MbRam(off)) => {
                self.bill_motherboard_ram(addr, size);
                write_be(&mut self.bus.mem.mb_ram, off, size, value);
                return;
            }
            Some(PlainMemRegion::AccelRam(off)) => {
                self.bill_external_access(size);
                write_be(&mut self.bus.mem.accel_ram, off, size, value);
                return;
            }
            Some(PlainMemRegion::SlowRam(off)) => {
                // Slow/trapdoor RAM at $C00000 is on the chip bus (reached through
                // Agnus), so CPU writes contend cycle by cycle like chip RAM rather
                // than running at uncontended external-memory speed. They land
                // at the granted slot, as chip RAM writes do, because DMA can
                // reach this RAM as Agnus's second DRAM bank (see the read path).
                let mut committed = false;
                self.bus.grant_cpu_bus_access_sampled(
                    Some(addr),
                    size,
                    CpuBusAccessKind::Write,
                    |bus, start, len| {
                        let part = value >> ((size - start - len) * 8);
                        bus.record_cpu_second_bank_write(off + start, len, part);
                        write_be(&mut bus.mem.slow_ram, off + start, len, part);
                        committed = true;
                    },
                );
                if !committed {
                    self.bus.record_cpu_second_bank_write(off, size, value);
                    write_be(&mut self.bus.mem.slow_ram, off, size, value);
                }
                self.bus
                    .update_last_cpu_trace_data(u64::from(value), size.min(4) as u8);
                self.bus.ui_note_cpu_ram_write(addr, size);
                self.dbg_note_memw(addr, size);
                return;
            }
            Some(PlainMemRegion::Rom(_)) => {
                self.bill_external_access(size);
                // A1000: a CPU write anywhere in the boot-ROM window ($F80000-
                // $FBFFFF) flips the latch to write-protect the WCS. The boot code
                // does this once the Kickstart image is in place at $FC0000.
                if !self.bus.mem.wcs.is_empty() {
                    self.bus.mem.wcs_write_protected = true;
                }
                return;
            }
            // A1000 WCS at $FC0000: writable until the boot ROM locks the latch.
            Some(PlainMemRegion::Wcs(off)) => {
                self.bill_external_access(size);
                if !self.bus.mem.wcs_write_protected {
                    write_be(&mut self.bus.mem.wcs, off, size, value);
                    self.dbg_note_memw(addr, size);
                }
                return;
            }
            Some(PlainMemRegion::ExtendedRom(_)) => {
                self.bill_external_access(size);
                return;
            }
            Some(PlainMemRegion::Cartridge(off)) => {
                self.bill_external_access(size);
                if let Some(cartridge) = self.bus.cartridge.as_mut() {
                    for i in 0..size {
                        cartridge.write_byte(off + i, (value >> (8 * (size - 1 - i))) as u8);
                    }
                }
                self.dbg_note_memw(addr, size);
                return;
            }
            None => {}
        }
        self.write_device_cycle(addr, size, value);
    }

    /// The rest of [`Self::write_bus_cycle`], as [`Self::read_device_cycle`]
    /// is for reads.
    #[inline(never)]
    fn write_device_cycle(&mut self, addr: u32, size: usize, value: u32) {
        // Ordinary memory stores above change bytes, not mappings. Autoconfig
        // and peripheral writes below can change decode, so recapture cache
        // exclusions before the next batch. RESET and slice entry also do so.
        // The custom chips are the exception: no register of theirs moves a
        // CPU mapping, and OS code writes INTENA far too often to pay a
        // recapture for each Disable and Enable.
        let exclusions_were_current = self.jit_cache_exclusions_current;
        self.jit_cache_exclusions_current = false;

        if self.bus.uaelib.is_some() && crate::uaelib::debug_port::decodes(addr) {
            // Emulator service in the otherwise unused CIA page. It is
            // write-only; ordinary reads and neighbouring addresses keep
            // their hardware decode, and the write keeps the timing of
            // that decode. On a Gary board the page is /VPA space with
            // neither CIA selected: an E-clock cycle for each word.
            // Elsewhere it is unmapped: preserve the posted-write credits
            // of that path (which splits into byte writes).
            if self.gary_vpa_select(addr).is_some() {
                for _ in 0..Self::access_words(size) {
                    self.bus.cpu_cia_access(1);
                    self.bus.cpu_cia_access_finish();
                }
            } else {
                for _ in 0..size {
                    self.bus.credit_cpu_posted_void_write();
                }
            }
            if let Some(uaelib) = self.bus.uaelib.as_mut() {
                uaelib.write_debug_port(addr, size, value, &self.bus.mem, self.address_mask);
            }
            return;
        }
        if let Some((cia_a, cia_b)) = self.gary_vpa_select(addr) {
            if size == 4 {
                // Two word cycles, as for a read.
                self.write_bus_cycle(addr, 2, value >> 16);
                self.write_bus_cycle(addr.wrapping_add(2), 2, value & 0xffff);
                return;
            }
            // One E-clock cycle reaches every selected chip. A word gives
            // CIA-B its high byte and CIA-A its low one; a byte is on both
            // halves of the data bus, so whichever chips are selected latch
            // it. With neither selected the cycle still runs.
            self.bus.cpu_cia_access(Self::access_words(size));
            let off = u64::from(addr & 0xfff);
            if cia_b {
                self.cia_b_cycle_write(off, size, value);
            }
            if cia_a {
                self.cia_a_cycle_write(off, size, value);
            }
            self.bus.cpu_cia_access_finish();
            return;
        }
        if range_contains(CIA_A_BASE, CIA_A_SIZE, addr) {
            self.bus.cpu_cia_access(Self::access_words(size));
            self.cia_a_cycle_write(u64::from(addr - CIA_A_BASE), size, value);
            self.bus.cpu_cia_access_finish();
            return;
        }
        if range_contains(CIA_B_BASE, CIA_B_SIZE, addr) {
            self.bus.cpu_cia_access(Self::access_words(size));
            self.cia_b_cycle_write(u64::from(addr - CIA_B_BASE), size, value);
            self.bus.cpu_cia_access_finish();
            return;
        }
        if self.bus.cdtv.is_some() && range_contains(CDTV_BATTRAM_BASE, CDTV_BATTRAM_SIZE, addr) {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if let Some(cdtv) = self.bus.cdtv.as_mut() {
                cdtv.battram_write(addr - CDTV_BATTRAM_BASE, size, value);
            }
            return;
        }
        if range_contains(RTC_BASE, RTC_SIZE, addr) {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            // An empty clock socket answers the cycle but latches nothing.
            if self.bus.rtc_present() {
                self.rtc_page_write(addr, size, value);
            }
            return;
        }
        if self.bus.gayle.is_some()
            && (range_contains(GAYLE_BASE, GAYLE_SIZE, addr)
                || range_contains(GAYLE_ID_BASE, GAYLE_ID_SIZE, addr))
        {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if let Some(gayle) = self.bus.gayle.as_mut() {
                gayle.write(addr, size, value);
                if gayle.take_activity() {
                    self.bus.note_hdd_activity();
                }
                self.latch_jit_data_port(addr);
            }
            return;
        }
        if self.bus.gayle.is_some()
            && crate::pcmcia::decodes(addr)
            && self.bus.pcmcia_write(addr, size, value)
        {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if self.bus.take_pcmcia_activity() {
                self.bus.note_hdd_activity();
            }
            return;
        }
        if self.bus.uaelib.is_some() && crate::uaelib::UaeLib::decodes(addr) {
            // The uaelib trap doorbell (crate::uaelib): the call is serviced
            // inside this write, like a services-board DosPacket.
            self.bill_external_access(size);
            let address_mask = self.address_mask;
            let cck = self.bus.emulated_cck();
            let frame = self.bus.emulated_frames();
            let touched_memory = {
                let mem = &mut self.bus.mem;
                self.bus.uaelib.as_mut().is_some_and(|uaelib| {
                    uaelib.write(
                        addr - crate::uaelib::UAELIB_BASE,
                        size,
                        value,
                        mem,
                        address_mask,
                        cck,
                        frame,
                    )
                })
            };
            // Function 82 cleared the caller's out buffer behind the data
            // cache (the filesys packet case below does the same): drop it.
            if touched_memory {
                if let Some(dcache) = self.dcache.as_mut() {
                    dcache.clear_all();
                }
            }
            return;
        }
        if self.bus.gary.is_some() && FAT_GARY_IENA.contains(&addr) {
            // Fat Gary's interrupt-enable latch. The specification places it
            // at offset $09A of the four 4 KiB pages $DF8000-$DFBFFF, but
            // the part has no A2-A11 pins (only A0, A1 and A12-A31), so it
            // cannot tell that offset from any other in the range: every
            // write cycle there loads the latch from D31, the one data line
            // Gary sees. The range is a 16-bit port, so D31 carries the top
            // bit of the byte on the upper data strobe. A long write runs
            // two cycles and the second one wins; a lone odd byte is on the
            // lower strobe and never reaches the latch.
            self.bill_external_access(size);
            let mut enable = None;
            for idx in 0..size {
                let byte_addr = addr.wrapping_add(idx as u32);
                if byte_addr & 1 == 0 && FAT_GARY_IENA.contains(&byte_addr) {
                    enable = Some((value >> ((size - 1 - idx) * 8)) & 0x80 != 0);
                }
            }
            if let Some(enable) = enable {
                self.bus.gary.as_mut().unwrap().interrupts_disabled = !enable;
                self.bus.slice_preempted = true;
            }
            return;
        }
        if size == 1 && self.bus.gary.is_some() && crate::gary::decodes(addr) {
            self.bus.cpu_slow_external_access(1);
            if let Some(gary) = self.bus.gary.as_mut() {
                gary.write_byte(addr, value as u8);
                return;
            }
        }
        if size == 1 && self.bus.ramsey.is_some() && crate::ramsey::decodes(addr) {
            self.bus.cpu_slow_external_access(1);
            let now = self.bus.ramsey_clock();
            if let Some(ramsey) = self.bus.ramsey.as_mut() {
                ramsey.write_at(addr, value as u8, now);
            }
            return;
        }
        if size == 1 && self.bus.sdmac.is_some() && crate::sdmac::Sdmac::decodes(addr) {
            self.bus.cpu_slow_external_access(1);
            if let Some(sdmac) = self.bus.sdmac.as_mut() {
                sdmac.write_byte(addr, value as u8);
                self.bus.sample_buster_requests();
            }
            return;
        }
        if self.bus.ide_a4000.is_some() && crate::ide_a4000::IdeA4000::decodes(addr) {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if let Some(ide) = self.bus.ide_a4000.as_mut() {
                ide.write(addr, size, value);
                if ide.take_activity() {
                    self.bus.note_hdd_activity();
                }
                self.latch_jit_data_port(addr);
            }
            return;
        }
        if let Some((crate::zorro::BoardBacking::Device(slot), off)) =
            self.bus.mem.zorro.device_region_at(addr, size)
        {
            self.bill_zorro_device(slot, addr, size);
            #[cfg(feature = "wasm-boards")]
            if self
                .bus
                .wasm_board_call(slot, crate::wasmboard::BoardCall::Write(off, size, value))
                .is_some()
            {
                return;
            }
            let (activity, touched_memory) = {
                let mem = &mut self.bus.mem;
                let dev = &mut self.bus.devices[slot];
                let mut host = crate::zorro_device::DeviceHost::for_slot(mem, slot);
                crate::zorro_device::ZorroDevice::write(dev, off, size, value, &mut host);
                (
                    crate::zorro_device::ZorroDevice::take_activity(dev),
                    host.touched_memory(),
                )
            };
            self.bus.sample_buster_requests();
            if activity {
                self.bus.note_hdd_activity();
            }
            // A device that reached into guest memory (the filesys board
            // handling a packet) wrote behind the data cache: drop it, or
            // cached lines over the DMA'd RAM read back stale.
            if touched_memory {
                if let Some(dcache) = self.dcache.as_mut() {
                    dcache.clear_all();
                }
            }
            return;
        }
        if self.bus.akiko.is_some()
            && range_contains(crate::akiko::AKIKO_BASE, crate::akiko::AKIKO_SIZE, addr)
        {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            let now = self.bus.emulated_cck();
            if let Some(akiko) = self.bus.akiko.as_mut() {
                akiko.set_trace_clock(now);
                akiko.write(addr, size, value, &mut self.bus.mem);
            }
            return;
        }
        if self
            .bus
            .cdtv
            .as_ref()
            .is_some_and(|cdtv| cdtv.maps_address(addr))
        {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            if let Some(mut cdtv) = self.bus.cdtv.take() {
                // Taken out to split the borrow from `mem`; routed through the
                // ZorroDevice boundary with the self-decoded window offset.
                let mut host = crate::zorro_device::DeviceHost::new(&mut self.bus.mem);
                crate::zorro_device::ZorroDevice::write(
                    &mut cdtv,
                    addr & 0xFFFF,
                    size,
                    value,
                    &mut host,
                );
                self.bus.cdtv = Some(cdtv);
            }
            return;
        }
        if size == 4 && self.custom_reg_page_offset(addr).is_some() {
            // The registers are a 16-bit port on every board, so a long
            // write is two word cycles: each word is decoded and lands on
            // its own cycle, the first one whole cycle before the second.
            // Each cycle settles the translation-cache exclusions for what
            // it reaches.
            self.jit_cache_exclusions_current = exclusions_were_current;
            if addr & 1 != 0 {
                // A 68020 or later at an odd address: a byte, a word and a
                // byte (MC68020UM 5.2.2).
                self.write_bus_cycle(addr, 1, value >> 24);
                self.write_bus_cycle(addr.wrapping_add(1), 2, (value >> 8) & 0xffff);
                self.write_bus_cycle(addr.wrapping_add(3), 1, value & 0xff);
                return;
            }
            self.write_bus_cycle(addr, 2, value >> 16);
            self.write_bus_cycle(addr.wrapping_add(2), 2, value & 0xffff);
            return;
        }
        if let Some(off) = self.custom_reg_page_offset(addr) {
            self.jit_cache_exclusions_current = exclusions_were_current;
            // Custom registers live on the chip bus; custom_write itself
            // grants the contended chip-bus slot.
            if self
                .bus
                .custom_write(u64::from(off), size, u64::from(value))
            {
                self.bus.slice_preempted = true;
            }
            return;
        }
        if self.bus.buster.revision.super_buster() && self.bus.mem.zorro.native_config(addr) {
            self.bill_zorro(crate::zorro::ZorroVersion::III, addr, size, false);
            self.bus
                .mem
                .zorro
                .config_write(u64::from(addr), size, u64::from(value));
            return;
        }
        if range_contains(AUTOCONFIG_BASE as u32, AUTOCONFIG_SIZE as u32, addr) {
            self.bus.cpu_slow_external_access(Self::access_words(size));
            // The CDTV DMAC sits first in the autoconfig daisy chain.
            if let Some(cdtv) = self.bus.cdtv.as_mut() {
                if cdtv.in_config_space() {
                    cdtv.config_write(addr, size, value);
                    return;
                }
            }
            self.bus
                .mem
                .zorro
                .config_write(u64::from(addr), size, u64::from(value));
            return;
        }

        if size > 1 {
            for idx in 0..size {
                let shift = (size - 1 - idx) * 8;
                self.write_sized_unobserved(
                    addr.wrapping_add(idx as u32),
                    1,
                    (value >> shift) & 0xFF,
                );
            }
            return;
        }
        // Dropped (unmapped) write: the 020+ posts the cycle and execution
        // continues under it. Real-CD32 probe measurement (tools/cd32-probe
        // row UWR): a word-write loop over $A80000 runs at 8.0 CPU clocks
        // per iteration, the same as the posted chip-write cadence -- two
        // clocks less than the core's nominal charge, so credit that
        // overlap here. TODO: back-to-back streams (no loop overhead) may
        // run slightly faster than a real bus-limited write stream; a
        // dedicated probe row would pin the streaming case.
        self.bus.credit_cpu_posted_void_write();
        if self
            .bus
            .log_unmapped
            .as_ref()
            .is_some_and(|r| r.contains(&addr))
        {
            log::info!("unmapped wr {addr:#08X}.b <- {value:#04X} (dropped)");
        }
    }

    /// Gary's /VPA cycle: which chips it selects, as (CIA-A, CIA-B).
    ///
    /// Gary asserts /VPA for all of $A00000-$BFFFFF (PALEN: `/VPA =
    /// /AS*A23*/A22*A21`), so the CPU runs a 6800-style cycle there
    /// whatever the low address bits are. The chip selects come straight
    /// from two address lines: CIA-A wherever A12 is low, CIA-B wherever
    /// A13 is low, both where both are and neither where both are high.
    /// $BFE001 and $BFD000 are only the addresses that select exactly one.
    /// Gayle and Fat Gary decode the two standard pages alone.
    fn gary_vpa_select(&self, addr: u32) -> Option<(bool, bool)> {
        if !GARY_VPA.contains(&addr)
            || self.bus.gary.is_some()
            || self.bus.ramsey.is_some()
            || self.bus.gayle.is_some()
            || self.bus.akiko.is_some()
        {
            return None;
        }
        Some((addr & 0x1000 == 0, addr & 0x2000 == 0))
    }

    /// The CIA-A half of a CPU write cycle, with what the write does to the
    /// overlay. The caller brackets it with the E-clock billing.
    fn cia_a_cycle_write(&mut self, off: u64, size: usize, value: u32) {
        let effect = self.bus.cia_a_write(off, size, u64::from(value));
        // Gayle keeps OVL in an internal latch that reset sets and the
        // first write to CIA-A clears, whichever register it names:
        // Kickstart 2 and 3 open with CLR.B $BFE001 while the port is still
        // all inputs, which could not pull a pin-driven OVL low. (The Gayle
        // specification says CIA1 at $BFD000 here; no Kickstart writes that
        // chip before it needs chip RAM at zero.)
        let gayle_latch = self.bus.gayle.is_some() && self.bus.mem.overlay;
        if effect.disable_overlay || gayle_latch {
            // Gary's overlay flip-flop clears the moment the CIA drives
            // OVL low: the guest's very next access may already expect
            // chip RAM at $0. Flip it here rather than only at the slice
            // boundary -- the batch/JIT path retires many instructions
            // per slice, so the historical end-of-slice deferral would
            // leave the bootstrap writing its vectors into the ROM
            // mirror. The pending flag still ends the slice so the run
            // loop logs the transition.
            self.bus.mem.overlay = false;
            self.bus.overlay_disable_pending = true;
            self.bus.slice_preempted = true;
        }
        if effect.enable_overlay
            && self.bus.gayle.is_none()
            && self.bus.akiko.is_none()
            && self.bus.mem.wcs.is_empty()
        {
            self.bus.mem.overlay = true;
            self.bus.overlay_disable_pending = false;
            self.bus.slice_preempted = true;
        }
        if effect.timer_started {
            self.bus.slice_preempted = true;
        }
    }

    /// The CIA-B half of a CPU write cycle.
    fn cia_b_cycle_write(&mut self, off: u64, size: usize, value: u32) {
        let effect = self.bus.cia_b_write(off, size, u64::from(value));
        if effect.timer_started {
            self.bus.slice_preempted = true;
        }
    }

    fn overlay_rom_offset(&self, addr: u32, size: usize) -> Option<usize> {
        if !self.bus.mem.overlay {
            return None;
        }
        // Gary (specification 2.1.3) and Gayle (specification 2.0) select
        // the ROM for all of $000000-$1FFFFF while OVL is asserted, and the
        // ROM's own address pins repeat its 512 KiB image through the bank.
        // Fat Gary selects it for $000000-$07FFFF only. The discrete PALEN
        // of the first A2000 boards differs again (ROM in the first and
        // last 512 KiB, nothing in between); no profile models that board.
        let whole_bank = self.bus.gary.is_none()
            && self.bus.ramsey.is_none()
            && self.bus.akiko.is_none()
            && self.bus.mem.wcs.is_empty();
        let rom_addr = if whole_bank && u64::from(addr) < CHIP_WINDOW_SIZE {
            addr & 0x7ffff
        } else {
            addr
        };
        region_offset(self.bus.mem.rom.len(), CHIP_RAM_BASE, rom_addr, size)
    }
}

impl CpuBus {
    /// Refresh the boundary-qualified and operand-poll candidates during a
    /// CPU bus access. The bus applies recognition-deadline eligibility at
    /// each candidate's poll point; the core's poll marker selects which one
    /// `refresh_irq_line` consumes.
    #[inline]
    /// The levels a sample taken now latches: the qualified poll and the
    /// operand poll (`sampled_irq_level`, `sampled_operand_irq_level`).
    fn ipl_sample_levels(&self, nmi: bool, master_enabled: bool) -> (u8, u8) {
        let qualified_lead = if self.m68000_ipl_poll { 2 } else { 0 };
        let operand_lead = if self.m68000_ipl_poll { 4 } else { 0 };
        // A source masked again before its unmask reached the pins is still
        // on its way there (Bus::note_cpu_masked_irq_sources).
        let pulse = self.bus.cpu_masked_irq_pulse();
        let level = |lead_cck| {
            if nmi {
                7
            } else if master_enabled {
                pending_ipl(self.bus.paula.intena & self.bus.cpu_poll_intreq(lead_cck) | pulse)
            } else {
                pending_ipl(pulse)
            }
        };
        (level(qualified_lead), level(operand_lead))
    }

    /// The level `sample_ipl` would latch at this instant, without the
    /// device flush: for a machine that keeps no sample of its own.
    fn ipl_sample_now(&self) -> u8 {
        let nmi = self.bus.cartridge_nmi_pending();
        if !nmi && self.bus.gary_interrupts_disabled() {
            return 0;
        }
        let master_enabled = self.bus.paula.intena & INT_MASTER != 0;
        self.ipl_sample_levels(nmi, master_enabled).0
    }

    fn sample_ipl(&mut self) {
        // A poll-point hold (AddressBus::ipl_hold_sample) pins the sample
        // taken at the instruction's microcode poll access; accesses after
        // the poll point (e.g. an RMW writeback) do not re-latch.
        if self.ipl_sample_held {
            return;
        }
        // A JIT machine recognizes interrupts from the live level
        // (M68kMachine::refresh_irq_line) and never reads the sampled or
        // latched levels, so the only part of a sample it can observe is
        // the staged CIA request reaching Paula below. Keep that, under the
        // same conditions, and skip the two INTREQ polls.
        if self.jit_enabled {
            if self.bus.paula.intena & INT_MASTER != 0
                && self.bus.cia_irq_forwarding_due()
                && (self.bus.cartridge_nmi_pending() || !self.bus.gary_interrupts_disabled())
            {
                self.flush_timed_devices_dcache_coherent();
            }
            return;
        }
        let nmi = self.bus.cartridge_nmi_pending();
        if !nmi && self.bus.gary_interrupts_disabled() {
            self.sampled_irq_level = 0;
            self.sampled_operand_irq_level = 0;
            return;
        }
        let master_enabled = self.bus.paula.intena & INT_MASTER != 0;
        if master_enabled && self.bus.cia_irq_forwarding_due() {
            self.flush_timed_devices_dcache_coherent();
        }
        (self.sampled_irq_level, self.sampled_operand_irq_level) =
            self.ipl_sample_levels(nmi, master_enabled);
        // 68020+ IPEND: a level above the mask that the processor has
        // sampled stays pending until the instruction boundary. The 68010
        // polls like the 68000 and has no such latch.
        if self.ipl_latches_requests && self.sampled_irq_level > self.sr_ipl_mask {
            self.ipl_latched_level = self.ipl_latched_level.max(self.sampled_irq_level);
        }
    }

    /// Primary local-RAM window: the bank the batch starts executing in,
    /// else the bank covered last (a call into ROM or a chip-RAM interrupt
    /// handler keeps its caller's bank, stack and data), else the largest.
    /// The guest decides where code and data live -- Kickstart sizes its own
    /// local bank ahead of any Zorro board -- so a fixed choice can cover
    /// RAM nothing uses. Additional RAM and read-only ROM are captured
    /// alongside it (`jit_extra_regions`). Keep this choice in save states:
    /// machines with more banks than the region table holds still depend on
    /// it for cache allocation and bus timing.
    fn jit_fast_mem(&mut self) -> Option<FastMem> {
        if !self.jit_windows_allowed() {
            self.jit_cache_exclusions_current = false;
            return None;
        }
        let bank = self
            .fast_ram_bank_at(self.bus.cpu_pc)
            .or_else(|| {
                self.jit_window_bank
                    .and_then(|addr| self.fast_ram_bank_at(addr))
            })
            .or_else(|| self.largest_fast_ram_bank())?;
        let window = self.fast_mem_for(bank);
        if self.jit_window_bank != Some(window.base) {
            self.jit_cache_exclusions_current = false;
        }
        self.jit_window_bank = Some(window.base);
        self.jit_local.set_primary(JitLocalRegion {
            base: window.base,
            len: window.len,
            writable: true,
            backing: match bank {
                FastRamBank::Zorro { idx, .. } => JitLocalBacking::ZorroRam(idx),
                FastRamBank::Motherboard => JitLocalBacking::MbRam,
                FastRamBank::Accel => JitLocalBacking::AccelRam,
            },
        });
        Some(window)
    }

    /// Direct windows bypass the shared-bus data latch, so the 68000/68010
    /// never receive them: ROM and OS memory sizing depend on the latch's
    /// fetch/access order. Interceptors must also see every access -- memory
    /// write hooks, heat maps, self-modifying-code detection and injected bus
    /// faults all withhold both the primary window and additional regions.
    ///
    /// The primary bank and native pointers are captured again for every
    /// batch. Cache exclusions refresh after mapping invalidation and at each
    /// slice entry, covering autoconfig, RESET and restored/replaced backing
    /// memory before direct access resumes.
    fn jit_windows_allowed(&self) -> bool {
        self.jit_enabled
            && !self.bus.buster.pending()
            && !self.bus.buster.cpu_locked
            && !self.bus.mem.zorro.has_collisions(self.bus.buster.revision)
            && self.bus.cpu_short_bus_cycle()
            && self.dbg_memw_addr.is_none()
            && !self.bus.heat_map_armed()
            && self.bus.smc.is_none()
            && !self.bus.bus_faults_armed()
    }

    /// Capture only side-effect-free mappings. Shared chip/slow RAM, the
    /// switchable overlay, WCS and device/cartridge windows stay on the bus.
    fn jit_extra_regions(&mut self) -> [Option<FastMemRegion>; MAX_FAST_MEM_REGIONS] {
        let mut regions = [None; MAX_FAST_MEM_REGIONS];
        if !self.jit_windows_allowed() {
            self.cache_free_regions.fill(None);
            self.jit_cache_exclusions_current = false;
            return regions;
        }
        if self.jit_cache_exclusions_current {
            if let Some(regions) = self.jit_recapture_extra_regions() {
                return regions;
            }
        }
        let mut local = [None; MAX_FAST_MEM_REGIONS];
        let mut count = 0;
        let mut push = |ptr, base, len, writable, backing| {
            if len >= 4 && count < regions.len() {
                regions[count] = Some(FastMemRegion {
                    ptr,
                    base,
                    len,
                    writable,
                });
                local[count] = Some(JitLocalRegion {
                    base,
                    len,
                    writable,
                    backing,
                });
                count += 1;
            }
        };
        let mem = &mut self.bus.mem;
        let devices = &self.bus.devices;
        if !mem
            .zorro
            .ram_overlaps(ROM_BASE as u32, mem.rom.len() as u32)
        {
            push(
                mem.rom.as_mut_ptr(),
                ROM_BASE as u32,
                mem.rom.len() as u32,
                false,
                JitLocalBacking::Rom,
            );
        }
        if !mem
            .zorro
            .ram_overlaps(mem.extended_rom_base as u32, mem.extended_rom.len() as u32)
        {
            push(
                mem.extended_rom.as_mut_ptr(),
                mem.extended_rom_base as u32,
                mem.extended_rom.len() as u32,
                false,
                JitLocalBacking::ExtendedRom,
            );
        }
        let mb_base = mem.mb_ram_base() as u32;
        if self.jit_window_bank != Some(mb_base) {
            push(
                mem.mb_ram.as_mut_ptr(),
                mb_base,
                mem.mb_ram.len() as u32,
                true,
                JitLocalBacking::MbRam,
            );
        }
        if self.jit_window_bank != Some(ACCEL_RAM_BASE as u32) {
            push(
                mem.accel_ram.as_mut_ptr(),
                ACCEL_RAM_BASE as u32,
                mem.accel_ram.len() as u32,
                true,
                JitLocalBacking::AccelRam,
            );
        }
        if self.bus.buster.revision == crate::buster::Revision::Absent {
            // Copy descriptors, not allocations; no heap work in the batch path.
            let mut banks = [None; MAX_FAST_MEM_REGIONS];
            for (slot, bank) in banks.iter_mut().zip(mem.zorro.fast_ram_windows()) {
                *slot = Some(bank);
            }
            for (base, len, idx) in banks.into_iter().flatten() {
                if self.jit_window_bank != Some(base) {
                    push(
                        mem.zorro.board_ram_mut(idx).as_mut_ptr(),
                        base,
                        len,
                        true,
                        JitLocalBacking::ZorroRam(idx),
                    );
                }
            }
            // Boot ROMs a board declares plain (`ZorroDevice::plain_rom`): the
            // driver code Copperline's own boards execute in place. Last, so a
            // full table drops these before any RAM bank; their accesses then
            // take the bus path, which bills them the same nothing.
            for (base, len, slot) in mem.zorro.primary_device_windows() {
                let Some((off, rom)) = crate::zorro_device::ZorroDevice::plain_rom(&devices[slot])
                else {
                    continue;
                };
                if u64::from(off) + rom.len() as u64 <= u64::from(len) {
                    push(
                        rom.as_ptr().cast_mut(),
                        base + off,
                        rom.len() as u32,
                        false,
                        JitLocalBacking::BoardRom(slot),
                    );
                }
            }
        }
        let ranges = regions.map(|r| r.map(|r| (r.base, r.len)));
        if ranges != self.cache_free_regions {
            for (base, len) in ranges.into_iter().flatten() {
                for cache in [self.icache.as_deref_mut(), self.dcache.as_deref_mut()]
                    .into_iter()
                    .flatten()
                {
                    cache.clear_range(base, len);
                }
            }
            self.cache_free_regions = ranges;
        }
        self.window_offered |= count != 0;
        self.jit_cache_exclusions_current = true;
        self.jit_local.captured_extra = local;
        self.jit_local.set_extra(&local);
        regions
    }

    /// The additional regions of the previous capture, for a batch whose
    /// mappings cannot have changed since (`jit_cache_exclusions_current`).
    /// A batch ends at every shared-bus access, so OS code starts one every
    /// few dozen instructions, and walking the ROMs, RAM banks and boards
    /// again for each was a measurable share of that code's host time. Only
    /// the descriptors are reused: each host pointer is taken afresh from
    /// its backing store, and a store that no longer covers its descriptor
    /// sends the caller back to the full capture.
    fn jit_recapture_extra_regions(
        &mut self,
    ) -> Option<[Option<FastMemRegion>; MAX_FAST_MEM_REGIONS]> {
        let captured = self.jit_local.captured_extra;
        let mut regions = [None; MAX_FAST_MEM_REGIONS];
        for (slot, region) in regions.iter_mut().zip(captured.iter().flatten()) {
            let mem = &mut self.bus.mem;
            let bytes: &mut [u8] = match region.backing {
                JitLocalBacking::Rom => &mut mem.rom,
                JitLocalBacking::ExtendedRom => &mut mem.extended_rom,
                JitLocalBacking::MbRam => &mut mem.mb_ram,
                JitLocalBacking::AccelRam => &mut mem.accel_ram,
                JitLocalBacking::ZorroRam(idx) => mem.zorro.board_ram_mut(idx),
                JitLocalBacking::BoardRom(device) => {
                    let rom =
                        crate::zorro_device::ZorroDevice::plain_rom(self.bus.devices.get(device)?)?
                            .1;
                    if rom.len() != region.len as usize {
                        return None;
                    }
                    *slot = Some(FastMemRegion {
                        ptr: rom.as_ptr().cast_mut(),
                        base: region.base,
                        len: region.len,
                        writable: false,
                    });
                    continue;
                }
            };
            if bytes.len() != region.len as usize {
                return None;
            }
            *slot = Some(FastMemRegion {
                ptr: bytes.as_mut_ptr(),
                base: region.base,
                len: region.len,
                writable: region.writable,
            });
        }
        self.window_offered |= regions[0].is_some();
        self.jit_local.set_extra(&captured);
        Some(regions)
    }

    /// Take the board boot ROMs back out of the regions a lump batch is
    /// about to hand the core. What a direct region maps must not change
    /// while a batch can still execute from it. A deferred-billing batch
    /// ends at the device write or RESET that reconfigures a board, before
    /// its next fetch. A lump has no boundary calls and runs on to its
    /// budget, and nothing it has been handed can be taken back from the
    /// core: so it is handed nothing a device access can unmap.
    ///
    /// The ROM stays in `jit_local` and in the cache exclusions. A lump's
    /// accesses there go through the bus, which looks the board up where it
    /// is configured now (`jit_local_read`), and bill the same nothing.
    /// Kickstart calls each DiagPoint from a copy in RAM, so on a machine
    /// with no fast RAM the lump holding that call is how the board's own
    /// expansion-init code runs.
    fn withhold_board_roms(&self, regions: &mut [Option<FastMemRegion>; MAX_FAST_MEM_REGIONS]) {
        for (region, local) in regions.iter_mut().zip(self.jit_local.captured_extra) {
            if matches!(
                local,
                Some(JitLocalRegion {
                    backing: JitLocalBacking::BoardRom(_),
                    ..
                })
            ) {
                *region = None;
            }
        }
    }

    /// Serve a read or fetch the core sent through the bus from the local
    /// memory its batch was offered. The decoded loop and compiled traces
    /// reach these regions directly; the instructions the core hands to its
    /// full dispatcher, extension words and exception frames come here,
    /// and take the same shortcut. Everything the ordinary path would do
    /// for such an access is nothing under the batch contract: fast RAM and
    /// ROM bill no bus time, the cache models hold no line inside an
    /// offered region, the regions are withheld while any watch, heat map
    /// or fault injection must see the access, and the batch path takes
    /// the live interrupt level, not the per-access sample.
    #[inline]
    fn jit_local_read(&mut self, address: u32, size: usize, fetch: bool) -> Option<u32> {
        if self.jit_local.count == 0 || self.bus.buster.cpu_locked || self.bus.buster.pending() {
            return None;
        }
        let addr = address & self.address_mask;
        let (region, off) = self.jit_local.find(addr, size as u32)?;
        let bytes = match region.backing {
            // A board answers only where it is configured now. RESET or a
            // configuration write may have unmapped it since the batch
            // captured its regions, and a lump runs on past either.
            JitLocalBacking::BoardRom(_) => self.board_plain_rom(addr, size)?,
            _ => self.jit_local_bytes(region)?.get(off..off + size)?,
        };
        let value = match *bytes {
            [a, b, c, d] => u32::from_be_bytes([a, b, c, d]),
            [a, b] => u32::from(u16::from_be_bytes([a, b])),
            [a] => u32::from(a),
            _ => read_be(bytes, 0, size),
        };
        if fetch {
            self.last_fetch_cache_hit = false;
            self.instruction_fetches_cached = false;
        }
        Some(value)
    }

    /// The write counterpart of `jit_local_read`, for the offered RAM. A
    /// store aimed at ROM takes the ordinary path, which drops it.
    #[inline]
    fn jit_local_write(&mut self, address: u32, size: usize, value: u32) -> bool {
        if self.jit_local.count == 0 || self.bus.buster.cpu_locked || self.bus.buster.pending() {
            return false;
        }
        let Some((region, off)) = self
            .jit_local
            .find(address & self.address_mask, size as u32)
        else {
            return false;
        };
        if !region.writable {
            return false;
        }
        let mem = &mut self.bus.mem;
        let bytes: &mut [u8] = match region.backing {
            JitLocalBacking::MbRam => &mut mem.mb_ram,
            JitLocalBacking::AccelRam => &mut mem.accel_ram,
            JitLocalBacking::ZorroRam(idx) => mem.zorro.board_ram_mut(idx),
            JitLocalBacking::Rom | JitLocalBacking::ExtendedRom | JitLocalBacking::BoardRom(_) => {
                return false;
            }
        };
        let Some(bytes) = bytes.get_mut(off..off + size) else {
            return false;
        };
        match bytes {
            [a, b, c, d] => [*a, *b, *c, *d] = value.to_be_bytes(),
            [a, b] => [*a, *b] = (value as u16).to_be_bytes(),
            [a] => *a = value as u8,
            _ => write_be(bytes, 0, size, value),
        }
        true
    }

    #[inline(always)]
    fn jit_local_bytes(&self, region: JitLocalRegion) -> Option<&[u8]> {
        let mem = &self.bus.mem;
        Some(match region.backing {
            JitLocalBacking::Rom => &mem.rom,
            JitLocalBacking::ExtendedRom => &mem.extended_rom,
            JitLocalBacking::MbRam => &mem.mb_ram,
            JitLocalBacking::AccelRam => &mem.accel_ram,
            JitLocalBacking::ZorroRam(idx) => mem.zorro.board_ram(idx),
            JitLocalBacking::BoardRom(slot) => {
                crate::zorro_device::ZorroDevice::plain_rom(self.bus.devices.get(slot)?)?.1
            }
        })
    }

    /// The fast-RAM bank holding `addr`, if any.
    fn fast_ram_bank_at(&self, addr: u32) -> Option<FastRamBank> {
        let mem = &self.bus.mem;
        if addr.wrapping_sub(ACCEL_RAM_BASE as u32) < mem.accel_ram.len() as u32 {
            return Some(FastRamBank::Accel);
        }
        if addr.wrapping_sub(mem.mb_ram_base() as u32) < mem.mb_ram.len() as u32 {
            return Some(FastRamBank::Motherboard);
        }
        if self.bus.buster.revision != crate::buster::Revision::Absent {
            return None;
        }
        mem.zorro
            .ram_region_containing(addr)
            .map(|(base, len, idx)| FastRamBank::Zorro { base, len, idx })
    }

    /// The largest fitted fast-RAM bank: a Zorro board wins a tie, then
    /// motherboard RAM.
    fn largest_fast_ram_bank(&self) -> Option<FastRamBank> {
        let mem = &self.bus.mem;
        let zorro = (self.bus.buster.revision == crate::buster::Revision::Absent)
            .then(|| mem.zorro.largest_ram_region())
            .flatten();
        let mb_len = mem.mb_ram.len() as u32;
        let accel_len = mem.accel_ram.len() as u32;
        let zorro_len = zorro.map_or(0, |(_, len, _)| len);
        let best = zorro_len.max(mb_len).max(accel_len);
        if best == 0 {
            return None;
        }
        if best == zorro_len {
            let (base, len, idx) = zorro?;
            return Some(FastRamBank::Zorro { base, len, idx });
        }
        if best == mb_len {
            return Some(FastRamBank::Motherboard);
        }
        Some(FastRamBank::Accel)
    }

    fn fast_mem_for(&mut self, bank: FastRamBank) -> FastMem {
        let mem = &mut self.bus.mem;
        match bank {
            FastRamBank::Zorro { base, len, idx } => FastMem {
                ptr: mem.zorro.board_ram_mut(idx).as_mut_ptr(),
                base,
                len,
            },
            FastRamBank::Motherboard => FastMem {
                base: mem.mb_ram_base() as u32,
                len: mem.mb_ram.len() as u32,
                ptr: mem.mb_ram.as_mut_ptr(),
            },
            FastRamBank::Accel => FastMem {
                base: ACCEL_RAM_BASE as u32,
                len: mem.accel_ram.len() as u32,
                ptr: mem.accel_ram.as_mut_ptr(),
            },
        }
    }

    /// Keep the cache models coherent with a fastmem window the core is
    /// about to capture. The core reads and writes the window directly,
    /// so a write there never reaches `invalidate_write` and a line held
    /// for the window would serve stale data to any later access that
    /// does come through `CpuBus` (an instruction the batch hands to the
    /// full dispatcher, an extension word, an exception frame). The models
    /// therefore hold no lines inside the window while the core has it:
    /// lines already there are dropped when a window is first captured,
    /// and `cache_fill_after_miss` allocates none inside it. Lookups need
    /// no check -- an address with no line can only miss. The lines go
    /// only once per window: an unchanged window across batches costs one
    /// compare.
    fn keep_caches_out_of_window(&mut self, base: u32, len: u32) {
        self.window_offered = true;
        if self.cache_free_window == Some((base, len)) {
            return;
        }
        for cache in [self.icache.as_deref_mut(), self.dcache.as_deref_mut()]
            .into_iter()
            .flatten()
        {
            cache.clear_range(base, len);
        }
        self.cache_free_window = Some((base, len));
    }

    /// Whether a `size`-byte access at `addr` touches a longword inside
    /// the window the cache models currently keep out of
    /// (`keep_caches_out_of_window`).
    #[inline]
    fn in_cache_free_window(&self, addr: u32, size: usize) -> bool {
        let first = addr & !3;
        let last = addr.wrapping_add(size.max(1) as u32 - 1) | 3;
        self.cache_free_window
            .into_iter()
            .chain(self.cache_free_regions.iter().flatten().copied())
            .any(|(base, len)| range_contains(base, len, first) || range_contains(base, len, last))
    }

    /// Set the cache models' enable and freeze state from `cacr` and run
    /// the clear strobes in `ops` (a `CpuCore::cacr_pending_ops` value).
    fn apply_cache_control(&mut self, cacr: u32, caar: u32, ops: u32) {
        use m68k::{
            CACR_040_DE, CACR_040_IE, CACR_CD, CACR_CED, CACR_CEI, CACR_CI, CACR_ED, CACR_EI,
            CACR_FD, CACR_FI,
        };
        // The 68040/68060 CACR uses different enable bits (IE/DE - the 060's
        // EIC/EDC sit at the same positions) and has no freeze or CACR clear
        // strobes - invalidation arrives through CINV/CPUSH, which decode.rs
        // surfaces as the CACR_CI/CACR_CD pending ops below. The 060's
        // branch-cache strobes (CABC/CUBC) are consumed inside the core.
        if self.cacr_040_layout {
            if let Some(icache) = self.icache.as_deref_mut() {
                icache.enabled = cacr & CACR_040_IE != 0;
                icache.frozen = false;
                icache.burst = true;
                if ops & CACR_CI != 0 {
                    icache.clear_all();
                }
            }
            if let Some(dcache) = self.dcache.as_deref_mut() {
                dcache.enabled = cacr & CACR_040_DE != 0;
                dcache.frozen = false;
                dcache.burst = true;
                if ops & CACR_CD != 0 {
                    dcache.clear_all();
                }
            }
            return;
        }
        if let Some(icache) = self.icache.as_deref_mut() {
            icache.enabled = cacr & CACR_EI != 0;
            icache.frozen = cacr & CACR_FI != 0;
            icache.burst = cacr & (1 << 4) != 0;
            if ops & CACR_CI != 0 {
                icache.clear_all();
            }
            if ops & CACR_CEI != 0 {
                icache.clear_entry_by_index(caar);
            }
        }
        if let Some(dcache) = self.dcache.as_deref_mut() {
            dcache.enabled = cacr & CACR_ED != 0;
            dcache.frozen = cacr & CACR_FD != 0;
            dcache.burst = cacr & (1 << 12) != 0;
            if ops & CACR_CD != 0 {
                dcache.clear_all();
            }
            if ops & CACR_CED != 0 {
                dcache.clear_entry_by_index(caar);
            }
        }
    }
}

/// Whether `cpu_type` has the 68040/060 CACR layout (IE/DE enables,
/// invalidation by CINV/CPUSH) rather than the 68020/030 one.
fn cacr_040_layout(cpu_type: CpuType) -> bool {
    matches!(
        cpu_type,
        CpuType::M68EC040 | CpuType::M68LC040 | CpuType::M68040 | CpuType::M68060
    )
}

impl AddressBus for CpuBus {
    fn set_rmw_lock(&mut self, asserted: bool) {
        self.settle_jit_data_port();
        self.bus.set_cpu_rmw_lock(asserted);
    }

    #[inline(always)]
    fn batch_boundary(&mut self, retired: u32, pc: u32, sr: u16) -> bool {
        self.note_jit_batch_boundary(retired, pc, sr)
    }

    fn wants_batch_boundaries(&mut self) -> bool {
        self.jit_batch_wants_boundaries()
    }

    fn last_fetch_was_cached(&self) -> bool {
        self.last_fetch_cache_hit
    }

    fn fast_mem(&mut self) -> Option<FastMem> {
        let window = self.jit_fast_mem()?;
        self.keep_caches_out_of_window(window.base, window.len);
        // A single instruction cannot run a native trace. Avoid capturing and
        // validating direct pointers for each shared-bus fetch, but preserve
        // the cache exclusions used by adjacent batches that do run directly.
        (!self.jit_single_instruction_batch()).then_some(window)
    }

    fn fast_mem_regions(&mut self) -> [Option<FastMemRegion>; MAX_FAST_MEM_REGIONS] {
        if self.jit_single_instruction_batch() {
            // A single instruction cannot use native windows. Keep the cache
            // exclusions, but rebuild them only when this slice's mappings or
            // selected bank might have changed. No raw pointers are reused.
            if self.icache.is_some() || self.dcache.is_some() {
                if self.jit_cache_exclusions_current {
                    self.window_offered |= self.cache_free_regions.iter().any(Option::is_some);
                } else {
                    self.jit_extra_regions();
                }
            }
            return [None; MAX_FAST_MEM_REGIONS];
        }
        let mut regions = self.jit_extra_regions();
        if matches!(self.jit_batch, Some(JitBatchTiming::Lump)) {
            self.withhold_board_roms(&mut regions);
        }
        regions
    }

    /// A CACR write or CINV/CPUSH inside a JIT batch takes effect before
    /// the next fetch, as on the CPU: the batch would otherwise keep
    /// serving lines the guest has just invalidated (code it rewrote and
    /// is about to run) until the batch ends. The precise loop never gets
    /// here; it syncs after every instruction (`apply_cacr_updates`),
    /// which also catches up `last_cacr` after a batch.
    fn cache_control(&mut self, cacr: u32, caar: u32, strobes: u32) -> bool {
        self.flush_jit_batch_prefix();
        if self.icache.is_none() && self.dcache.is_none() {
            return false;
        }
        self.apply_cache_control(cacr, caar, strobes);
        true
    }

    fn begin_instruction_fetches(&mut self) {
        self.instruction_fetches_cached = true;
        if let Some(uaelib) = self.bus.uaelib.as_mut() {
            uaelib.begin_debug_port_instruction();
        }
    }

    fn instruction_fetches_were_cached(&self) -> bool {
        self.instruction_fetches_cached
    }

    fn try_read_byte(&mut self, address: u32) -> Result<u8, BusFault> {
        self.check_bus_fault(address, 1, false)?;
        Ok(self.read_byte(address))
    }

    fn try_read_word(&mut self, address: u32) -> Result<u16, BusFault> {
        self.check_bus_fault(address, 2, false)?;
        Ok(self.read_word(address))
    }

    fn try_read_long(&mut self, address: u32) -> Result<u32, BusFault> {
        self.check_bus_fault(address, 4, false)?;
        Ok(self.read_long(address))
    }

    fn try_write_byte(&mut self, address: u32, value: u8) -> Result<(), BusFault> {
        self.check_bus_fault(address, 1, true)?;
        self.write_byte(address, value);
        Ok(())
    }

    fn try_write_word(&mut self, address: u32, value: u16) -> Result<(), BusFault> {
        self.check_bus_fault(address, 2, true)?;
        self.write_word(address, value);
        Ok(())
    }

    fn try_write_long(&mut self, address: u32, value: u32) -> Result<(), BusFault> {
        self.check_bus_fault(address, 4, true)?;
        self.write_long(address, value);
        Ok(())
    }

    fn try_read_three_bytes(&mut self, address: u32) -> Result<u32, BusFault> {
        if !self.three_byte_operand_is_plain_memory(address) {
            let hi = self.try_read_word(address)? as u32;
            let lo = self.try_read_byte(address.wrapping_add(2))? as u32;
            return Ok((hi << 8) | lo);
        }
        self.check_bus_fault(address, 3, false)?;
        Ok(self.read_three_bytes_plain(address))
    }

    fn try_write_three_bytes(&mut self, address: u32, value: u32) -> Result<(), BusFault> {
        if !self.three_byte_operand_is_plain_memory(address) {
            self.try_write_word(address, (value >> 8) as u16)?;
            return self.try_write_byte(address.wrapping_add(2), value as u8);
        }
        self.check_bus_fault(address, 3, true)?;
        self.write_three_bytes_plain(address, value);
        Ok(())
    }

    fn read_three_bytes(&mut self, address: u32) -> u32 {
        if !self.three_byte_operand_is_plain_memory(address) {
            let hi = self.read_word(address) as u32;
            let lo = self.read_byte(address.wrapping_add(2)) as u32;
            return (hi << 8) | lo;
        }
        self.read_three_bytes_plain(address)
    }

    fn write_three_bytes(&mut self, address: u32, value: u32) {
        if !self.three_byte_operand_is_plain_memory(address) {
            self.write_word(address, (value >> 8) as u16);
            self.write_byte(address.wrapping_add(2), value as u8);
            return;
        }
        self.write_three_bytes_plain(address, value);
    }

    fn try_read_immediate_word(&mut self, address: u32) -> Result<u16, BusFault> {
        self.check_bus_fault(address, 2, false)?;
        Ok(self.read_immediate_word(address))
    }

    fn try_read_immediate_long(&mut self, address: u32) -> Result<u32, BusFault> {
        self.check_bus_fault(address, 4, false)?;
        Ok(self.read_immediate_long(address))
    }

    fn read_byte(&mut self, address: u32) -> u8 {
        if let Some(value) = self.jit_local_read(address, 1, false) {
            return value as u8;
        }
        self.sample_ipl();
        self.read_sized(address, 1, CpuBusAccessKind::Read) as u8
    }

    fn read_word(&mut self, address: u32) -> u16 {
        if let Some(value) = self.jit_local_read(address, 2, false) {
            return value as u16;
        }
        if let Some(value) = self.jit_data_port_read(address, 2) {
            return value as u16;
        }
        self.sample_ipl();
        self.read_sized(address, 2, CpuBusAccessKind::Read) as u16
    }

    fn read_long(&mut self, address: u32) -> u32 {
        if let Some(value) = self.jit_local_read(address, 4, false) {
            return value;
        }
        if let Some(value) = self.jit_data_port_read(address, 4) {
            return value;
        }
        self.sample_ipl();
        self.read_sized(address, 4, CpuBusAccessKind::Read)
    }

    fn write_byte(&mut self, address: u32, value: u8) {
        if self.jit_local_write(address, 1, u32::from(value)) {
            return;
        }
        self.sample_ipl();
        self.write_sized(address, 1, u32::from(value));
    }

    fn write_word(&mut self, address: u32, value: u16) {
        if self.jit_local_write(address, 2, u32::from(value))
            || self.jit_data_port_write(address, 2, u32::from(value))
        {
            return;
        }
        self.sample_ipl();
        self.write_sized(address, 2, u32::from(value));
    }

    fn write_long(&mut self, address: u32, value: u32) {
        if self.jit_local_write(address, 4, value) || self.jit_data_port_write(address, 4, value) {
            return;
        }
        self.sample_ipl();
        self.write_sized(address, 4, value);
    }

    fn read_immediate_word(&mut self, address: u32) -> u16 {
        if let Some(value) = self.jit_local_read(address, 2, true) {
            return value as u16;
        }
        self.sample_ipl();
        self.read_sized(address, 2, CpuBusAccessKind::Fetch) as u16
    }

    fn read_immediate_long(&mut self, address: u32) -> u32 {
        if let Some(value) = self.jit_local_read(address, 4, true) {
            return value;
        }
        self.sample_ipl();
        self.read_sized(address, 4, CpuBusAccessKind::Fetch)
    }

    fn sync(&mut self, cpu_clocks: u32) {
        // Cycle-exact core (Part E.2): internal (non-bus) CPU clocks elapse
        // with the chip bus free for DMA, timed devices ticking along.
        if diag_cpu_sync_on() && diag_cpu_sync_pc_matches(self.diag_current_pc) {
            eprintln!(
                "CPUSYNC preaccess pc={:08x} clocks={} v={:03x} h={:02x}",
                self.diag_current_pc, cpu_clocks, self.bus.agnus.vpos, self.bus.agnus.hpos,
            );
        }
        self.bus.sync_cpu_internal_clocks(cpu_clocks);
    }

    fn ipl_hold_sample(&mut self) {
        // Core-marked IPL poll point: keep the sample latched by the access
        // that just completed until the boundary decision consumes it.
        self.ipl_sample_held = true;
    }

    fn ipl_hold_operand_sample(&mut self) {
        // Operand reads use the separate 68000 poll candidate captured at
        // their start; the boundary sample above remains eligible only at
        // its own bus-poll qualification point.
        self.sampled_irq_level = self.sampled_operand_irq_level;
        self.ipl_sample_held = true;
    }

    fn ipl_poll_internal(&mut self) {
        // A divider microcode poll can precede its final prefetch. Sample
        // the pins now, rather than holding the preceding operand access.
        self.sample_ipl();
        self.ipl_sample_held = true;
    }

    fn ipl_release_sample(&mut self) {
        // Exception dispatch: the handler-entry refill is a fresh poll
        // point, so drop any hold from the faulted instruction.
        self.ipl_sample_held = false;
    }

    fn interrupt_acknowledge(&mut self, level: u8) -> u32 {
        self.note_wait_impure();
        self.flush_jit_batch_prefix();
        // A freezer cartridge's level-7 interrupt: consumed at its
        // acknowledge, so the monitor is entered exactly once per press
        // (the 68000 recognises level 7 on its transition). The vector the
        // freeze wrote may sit under a stale data-cache line when VBR
        // points into fast RAM, so the cache is dropped before the core
        // fetches it.
        if level == 7 && self.bus.cartridge_take_nmi() {
            if let Some(dcache) = self.dcache.as_deref_mut() {
                dcache.clear_all();
            }
            trace!("freezer cartridge NMI acknowledged");
            return AUTOVECTOR_SENTINEL;
        }
        let pending = self.bus.paula.intena & self.bus.cpu_visible_intreq();
        self.bus.delivered_irq_pending = pending;
        trace!(
            "autovector IRQ level {} pending={:#06X} intreq={:#06X} intena={:#06X}",
            level,
            pending,
            self.bus.paula.intreq,
            self.bus.paula.intena
        );
        // COPPERLINE_DBG_IRQ: log every serviced interrupt (level + the enabled
        // pending source bits) with emulated time, to measure handler rates
        // (VERTB=0x20, BLIT=0x40, SOFT=0x04, COPER=0x10, PORTS=0x08, EXTER=0x2000).
        // Bounded by COPPERLINE_DBG_AFTER/UNTIL.
        if let Some((after, until)) = self.dbg_irq_window {
            let secs = self.bus.emulated_seconds();
            if secs >= after && secs < until {
                log::info!(
                    "irq lvl={level} pending={pending:#06X} secs={secs:.5} f={}",
                    self.bus.emulated_frames(),
                );
            }
        }
        if let Some(vector) = self.bus.quick_vector(level) {
            return u32::from(vector);
        }
        if !self.bus.cpu_short_bus_cycle() {
            // On the 68000 motherboard bus the CPU-space IACK address
            // selects the ROM tail. The low byte supplies the vector;
            // words 24..31 in a normal Kickstart emulate autovectors.
            // Do not substitute a vector when a custom ROM omits them.
            u32::from(self.bus.peek_word_any(0x00ff_fff0 + u32::from(level) * 2) & 0xff)
        } else {
            AUTOVECTOR_SENTINEL
        }
    }

    fn reset_devices(&mut self) {
        self.note_wait_impure();
        self.jit_cache_exclusions_current = false;
        self.flush_jit_batch_prefix();
        self.jit_data_port = None;
        self.jit_bus_boundary |= self.jit_batch.is_some();
        self.bus.reset_custom_chips_from_cpu_reset();
    }
}

/// Adapts the live CPU core and bus to the [`BreakContext`] a breakpoint
/// condition reads. Borrows the `cpu` and `bus` fields disjointly from the
/// breakpoint set so the gate can update hit counters while evaluating.
struct MachineBreakContext<'a> {
    cpu: &'a CpuCore,
    bus: &'a crate::bus::Bus,
}

impl crate::debugger::BreakContext for MachineBreakContext<'_> {
    fn data(&self, n: usize) -> u32 {
        self.cpu.d(n)
    }
    fn addr_reg(&self, n: usize) -> u32 {
        self.cpu.a(n)
    }
    fn pc(&self) -> u32 {
        self.cpu.pc
    }
    fn sr(&self) -> u32 {
        u32::from(self.cpu.get_sr())
    }
    fn mem_word(&self, addr: u32) -> u16 {
        self.bus.peek_word_any(addr)
    }
}

fn cpu_type_for_model(model: CpuModel) -> CpuType {
    match model {
        CpuModel::M68000 => CpuType::M68000,
        CpuModel::M68010 => CpuType::M68010,
        CpuModel::M68EC020 => CpuType::M68EC020,
        CpuModel::M68020 => CpuType::M68020,
        CpuModel::M68EC030 => CpuType::M68EC030,
        CpuModel::M68030 => CpuType::M68030,
        // Full 68040: FPU on-die (default_fpu) and the MMU enabled (has_pmmu).
        // `fpu = false` keeps this type and pre-empts FP opcodes in
        // `force_fpu_line_f_if_needed`.
        CpuModel::M68040 => CpuType::M68040,
        // The EC040 replaces the paged MMU with an access control unit
        // whose registers answer at the MMU's MOVEC codes (TC and MMUSR are
        // the ACU's control/status pair, ITT/DTT its IACR/DACR; MC68040UM
        // appendix B.6), and PTEST/PFLUSH raise no exception. The core's
        // M68EC040 type traps those MOVEC codes as illegal instead -- AROS's
        // 040 boot path clears TC with MOVEC and dies there -- so run the
        // LC040 type, which differs from it only in that MOVEC table, with
        // the paged MMU removed by `M68kMachine::new`.
        // TODO: map to CpuType::M68EC040 once the core's EC040 MOVEC set
        // follows appendix B.6.
        CpuModel::M68EC040 => CpuType::M68LC040,
        // The EC060 is the 060 execution unit; `M68kMachine::new` removes
        // its paged MMU, and its missing FPU is `fpu_present = false`.
        CpuModel::M68060 | CpuModel::M68EC060 => CpuType::M68060,
    }
}

/// Longword entries in each on-chip cache for this CPU: the 060's caches
/// are 8 KB (2048 longwords), the 040's 4 KB, the 020/030's 256 bytes.
/// See `crate::cache`.
fn cache_lines_for_cpu_type(cpu_type: CpuType) -> usize {
    match cpu_type {
        CpuType::M68060 => crate::cache::LINES_060,
        CpuType::M68EC040 | CpuType::M68LC040 | CpuType::M68040 => crate::cache::LINES_040,
        _ => crate::cache::LINES_020,
    }
}

fn address_mask_for_model(model: CpuModel) -> u32 {
    if model.has_32bit_bus() {
        ADDRESS_MASK_32BIT
    } else {
        ADDRESS_MASK_24BIT
    }
}

fn positive_cpu_cycles(cycles: i32) -> u32 {
    cycles.max(0) as u32
}

fn debug_irq_window_setting() -> Option<(f64, f64)> {
    if !crate::envcfg::flag("COPPERLINE_DBG_IRQ") {
        return None;
    }
    let after = crate::envcfg::var("COPPERLINE_DBG_AFTER")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(0.0);
    let until = crate::envcfg::var("COPPERLINE_DBG_UNTIL")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(f64::INFINITY);
    Some((after, until))
}

fn is_fpu_instruction_family(opword: u16) -> bool {
    matches!(opword & 0xFE00, 0xF200)
}

fn range_contains(base: u32, size: u32, address: u32) -> bool {
    address.wrapping_sub(base) < size
}

fn region_offset(len: usize, base: u64, address: u32, size: usize) -> Option<usize> {
    if len == 0 || size == 0 {
        return None;
    }
    let addr = u64::from(address);
    let end = addr.checked_add(size as u64)?;
    let base_end = base.checked_add(len as u64)?;
    if addr >= base && end <= base_end {
        Some((addr - base) as usize)
    } else {
        None
    }
}

fn read_be(bytes: &[u8], off: usize, size: usize) -> u32 {
    let mut value = 0u32;
    for byte in &bytes[off..off + size] {
        value = (value << 8) | u32::from(*byte);
    }
    value
}

fn write_be(bytes: &mut [u8], off: usize, size: usize, value: u32) {
    for idx in 0..size {
        let shift = (size - 1 - idx) * 8;
        bytes[off + idx] = ((value >> shift) & 0xFF) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramsey_cpu_data_cycles_and_cache_wrap_follow_the_control_latch() -> Result<()> {
        use crate::ramsey::*;
        let mut m = machine_with_program_model(0x400, &[0x4e71], CpuModel::M68030)?;
        let b = &mut m.bus;
        b.bus.set_cpu_clocks_per_cck(7);
        b.bus.set_cpu_bus_arbitration_enabled(true);
        b.bus.mem.mb_ram.resize(4 << 20, 0);
        b.bus
            .attach_ramsey(Ramsey::new(RamseyRevision::Rev7, 4 << 20));
        let base = b.bus.mem.mb_ram_base() as u32;
        let cost = |b: &mut CpuBus, addr| {
            let before = b.bus.ramsey_clock();
            let _ = b.read_long(addr);
            b.bus.ramsey_clock() - before
        };
        assert_eq!(cost(b, base), 5);
        for (control, first, behind) in [
            (CONTROL_BURST, 7, 11),
            (CONTROL_BURST | CONTROL_WRAP, 11, 0),
        ] {
            b.write_byte(RAMSEY_CONTROL, control | CONTROL_RAMSIZE);
            // The register answers at once, as detection code expects.
            assert_eq!(b.read_byte(RAMSEY_CONTROL), control | CONTROL_RAMSIZE);
            // Long enough for the power-up refresh interval of 238 clocks.
            b.bus.advance_devices(34);
            // Ramsey catches up lazily: the next access after a refresh
            // finds the new mode in force.
            assert_eq!(b.read_byte(RAMSEY_CONTROL), control | CONTROL_RAMSIZE);
            assert_eq!(
                b.bus.ramsey.as_ref().map(Ramsey::control),
                Some(control | CONTROL_RAMSIZE)
            );
            b.dcache = Some(Box::default());
            b.apply_cache_control((1 << 12) | (1 << 8), 0, 0);
            assert_eq!(cost(b, base + 8), first);
            assert_eq!(cost(b, base), behind);
        }
        b.dcache = None;
        b.write_byte(RAMSEY_CONTROL, CONTROL_PAGE | CONTROL_RAMSIZE);
        // Start just after a refresh so all three transfers fit in one open-row interval.
        let until_refresh = b.bus.ramsey.as_ref().unwrap().next_refresh_at() - b.bus.ramsey_clock();
        b.bus.advance_devices(until_refresh.div_ceil(7) as u32);
        assert_eq!(cost(b, base), 5);
        assert_eq!(cost(b, base + 4), 3);
        assert_eq!(cost(b, base + 4096), 7);
        b.bus.advance_devices(24);
        assert_eq!(cost(b, base + 4096), 5);
        b.write_byte(RAMSEY_CONTROL, CONTROL_SKIP);
        b.bus.advance_devices(24);
        assert_eq!(cost(b, base), 4);
        Ok(())
    }

    #[test]
    fn fat_gary_rom_cycles_follow_the_board_jumpers() -> Result<()> {
        use crate::gary::{Gary, ROM_JUMPERS_A3000, ROM_JUMPERS_A4000};
        use CpuBusAccessKind::{Fetch, Read};
        let machine = |gary: Option<Gary>| -> Result<M68kMachine> {
            let mut m = machine_with_program_model(0x400, &[0x4e71], CpuModel::M68030)?;
            m.bus.bus.set_cpu_clocks_per_cck(7);
            m.bus.bus.set_cpu_bus_arbitration_enabled(true);
            m.bus.bus.mem.rom = vec![0; 512 * 1024];
            if let Some(gary) = gary {
                m.bus.bus.attach_gary(gary);
            }
            Ok(m)
        };
        let cost = |b: &mut CpuBus, addr: u32, size: usize, kind| {
            let before = b.bus.ramsey_clock();
            b.read_sized_uncached(addr, size, kind);
            b.bus.ramsey_clock() - before
        };
        let rom = ROM_BASE as u32 + 0x1000;
        // ROMJP1:ROMJP0 select 5 to 8 board clocks: 8 on the 25 MHz A3000
        // boards (both jumpers 1-2, 280 ns), 6 on the A4000 (200 ns).
        for (jumpers, clocks) in [
            (0, 5),
            (ROM_JUMPERS_A4000, 6),
            (2, 7),
            (ROM_JUMPERS_A3000, 8),
        ] {
            let mut m = machine(Some(Gary::new().with_rom_jumpers(jumpers)))?;
            let b = &mut m.bus;
            // A 32-bit port: one cycle delivers an aligned longword
            // whatever the operand size.
            assert_eq!(cost(b, rom, 4, Read), clocks);
            assert_eq!(cost(b, rom, 2, Read), clocks);
            assert_eq!(cost(b, rom + 3, 1, Read), clocks);
            // An operand across two longwords takes two cycles.
            assert_eq!(cost(b, rom + 2, 4, Read), 2 * clocks);
            // Opcodes are fetched a longword at a time: the second word of
            // the longword just fetched needs no cycle, and a data read in
            // between does not change that.
            assert_eq!(cost(b, rom + 8, 2, Fetch), clocks);
            assert_eq!(cost(b, rom + 0x100, 2, Read), clocks);
            assert_eq!(cost(b, rom + 10, 2, Fetch), 0);
            assert_eq!(cost(b, rom + 12, 2, Fetch), clocks);
            assert_eq!(cost(b, rom + 8, 2, Fetch), clocks);
            // The jumpers are part of the board: both resets keep them.
            b.bus.gary.as_mut().unwrap().reset();
            assert_eq!(cost(b, rom, 4, Read), clocks);
            b.bus.gary.as_mut().unwrap().power_on_reset();
            assert_eq!(cost(b, rom, 4, Read), clocks);
        }
        // A Fat Gary whose jumpers were never recorded (an older save
        // state) and a board without one keep the generic bus cost of four
        // CPU clocks a word.
        for gary in [Some(Gary::new()), None] {
            let mut m = machine(gary)?;
            let b = &mut m.bus;
            // Seven clocks to the colour clock here: seven word reads are
            // 28 clocks, seven long reads 56.
            let before = b.bus.emulated_cck();
            for _ in 0..7 {
                b.read_sized_uncached(rom, 2, Read);
            }
            assert_eq!(b.bus.emulated_cck() - before, 4);
            for _ in 0..7 {
                b.read_sized_uncached(rom, 4, Read);
            }
            assert_eq!(b.bus.emulated_cck() - before, 12);
        }
        Ok(())
    }

    #[test]
    fn buster_port_width_wait_and_burst_reach_the_cpu_bus() -> Result<()> {
        use crate::buster::Revision;
        for revision in [Revision::Rev7, Revision::Rev9, Revision::Rev11] {
            let mut m = machine_with_program_model(0x400, &[0x4e71], CpuModel::M68030)?;
            let b = &mut m.bus;
            b.bus.buster.revision = revision;
            b.bus.mem.zorro = ZorroChain::default();
            b.bus
                .mem
                .zorro
                .add_board_configured_at(BoardSpec::fast_ram(65536), 0x200000)?;
            let mut ram = BoardSpec::z3_ram(16 << 20);
            ram.timing.wait_cck = 2;
            b.bus.mem.zorro.add_board_configured_at(ram, 0x40000000)?;
            b.bus.wire_buster()?;
            b.bus.set_cpu_bus_arbitration_enabled(true);
            b.dcache = Some(Box::new(crate::cache::CpuCache::default()));
            let before = b.bus.emulated_cck();
            b.write_long(0x200000, 0x12345678);
            assert_eq!(b.bus.emulated_cck() - before, 4);
            let before = b.bus.emulated_cck();
            assert_eq!(b.read_long(0x200000), 0x12345678);
            assert_eq!(b.bus.emulated_cck() - before, 4);
            b.apply_cache_control((1 << 12) | (1 << 8), 0, 0); // DBE and ED
            let before = b.bus.emulated_cck();
            b.read_long(0x4000000c);
            let cost = b.bus.emulated_cck() - before;
            assert_eq!(cost, if revision == Revision::Rev7 { 4 } else { 12 });
            let before = b.bus.emulated_cck();
            b.read_long(0x40000000);
            assert_eq!(
                b.bus.emulated_cck() - before,
                if revision == Revision::Rev7 { 4 } else { 0 }
            );
            b.jit_enabled = true;
            assert!(b.jit_fast_mem().is_none());
        }
        Ok(())
    }

    #[test]
    fn cpu_operand_crossing_two_ram_cards_strobes_each_select() -> Result<()> {
        let mut m = machine_with_program_model(0x400, &[0x4e71], CpuModel::M68030)?;
        let b = &mut m.bus;
        b.bus.buster.revision = crate::buster::Revision::Rev11;
        b.bus.mem.zorro = ZorroChain::default();
        for base in [0x200000, 0x210000] {
            b.bus
                .mem
                .zorro
                .add_board_configured_at(BoardSpec::fast_ram(65536), base)?;
        }
        b.bus.wire_buster()?;
        for addr in [0x20fffd, 0x20fffe, 0x20ffff] {
            b.write_long(addr, 0x12345678);
            assert_eq!(b.read_long(addr), 0x12345678);
            let split = (0x210000 - addr) as usize;
            assert_eq!(
                &b.bus.mem.zorro.board_ram(0)[65536 - split..],
                &0x12345678u32.to_be_bytes()[..split]
            );
            assert_eq!(
                &b.bus.mem.zorro.board_ram(1)[..4 - split],
                &0x12345678u32.to_be_bytes()[split..]
            );
        }
        Ok(())
    }

    #[test]
    fn dip_ovr_redirects_cpu_and_dma_and_a_second_pic_faults() -> Result<()> {
        let mut m = machine_with_program(0x400, &[0x4e71])?;
        let b = &mut m.bus;
        b.bus.buster.revision = crate::buster::Revision::A2000;
        let mut ram = BoardSpec::fast_ram(65536);
        ram.timing.ovr = true;
        b.bus.mem.zorro.add_board_configured_at(ram, 0x10000)?;
        b.bus.wire_buster()?;
        b.try_write_word(0x10000, 0xbeef).unwrap();
        assert_eq!(b.try_read_word(0x10000).unwrap(), 0xbeef);
        assert_eq!(
            crate::zorro_device::dma_read_word(&b.bus.mem, 0x10000),
            Some(0xbeef)
        );
        assert_eq!(&b.bus.mem.chip_ram[0x10000..0x10002], &[0, 0]);
        b.bus
            .mem
            .zorro
            .add_board_configured_at(BoardSpec::fast_ram(65536), 0x10000)?;
        assert!(b.try_write_word(0x10000, 0).is_err());
        assert_eq!(&b.bus.mem.zorro.board_ram(1)[..2], &[0xbe, 0xef]);
        Ok(())
    }

    #[test]
    fn charge_cpu_clocks_scales_with_clock_ratio_and_carries_remainders() -> Result<()> {
        let machine_at = |clocks_per_cck: u32| -> Result<M68kMachine> {
            build(
                test_bus(reset_rom(0, 0)),
                CpuModel::M68000,
                false,
                clocks_per_cck,
                Default::default(),
                false,
            )
        };

        // Stock 68000: 2 clocks per CCK -> halve.
        let mut machine = machine_at(2)?;
        assert_eq!(machine.charge_cpu_clocks(8), 4);
        // 020 at 4x: a quarter of the colour clocks per CPU cycle.
        let mut machine = machine_at(4)?;
        assert_eq!(machine.charge_cpu_clocks(8), 2);
        // Sub-cck instructions accumulate via the carry instead of rounding
        // each one up to a whole cck: 7 clocks at 28/cck yields one cck on
        // every fourth call.
        let mut machine = machine_at(28)?;
        let total: u32 = (0..8).map(|_| machine.charge_cpu_clocks(7)).sum();
        assert_eq!(total, 2);
        // Negative cycle reports are clamped to zero.
        let mut machine = machine_at(2)?;
        assert_eq!(machine.charge_cpu_clocks(-4), 0);
        Ok(())
    }

    use crate::audio::NullSink;
    use crate::chipset::cia::{REG_CRA, REG_DDRA, REG_ICR, REG_PRA, REG_TAHI, REG_TALO};
    use crate::chipset::copper::DMACON_COPEN;
    use crate::chipset::paula::Paula;
    use crate::chipset::paula::{DMACON_DMAEN, INT_COPER, INT_MASTER, INT_PORTS, INT_VERTB};
    use crate::floppy::FloppyController;
    use crate::memory::{Memory, FAST_RAM_BASE, ROM_SIZE};
    use crate::serial::StdoutSink;
    use crate::zorro::{BoardSpec, ZorroChain};

    fn test_bus(rom: Vec<u8>) -> Bus {
        let mut chip_ram = vec![0; 512 * 1024];
        let seed = rom.len().min(chip_ram.len());
        chip_ram[..seed].copy_from_slice(&rom[..seed]);
        let mut zorro = ZorroChain::default();
        zorro
            .add_board_configured_at(BoardSpec::fast_ram(64 * 1024), FAST_RAM_BASE as u32)
            .unwrap();
        Bus::new(
            Memory {
                chip_ram,
                slow_ram: vec![0; 64 * 1024],
                mb_ram: Vec::new(),
                accel_ram: Vec::new(),
                rom,
                overlay: false,
                zorro,
                extended_rom: Vec::new(),
                extended_rom_base: 0,
                wcs: Vec::new(),
                wcs_write_protected: false,
            },
            Paula::new(Box::new(StdoutSink::new()), Box::new(NullSink)),
            FloppyController::default(),
        )
    }

    fn test_bus_with_pc(pc: u32) -> Bus {
        test_bus(reset_rom(0x0007_FFFE, pc))
    }

    #[cfg(feature = "wasm-boards")]
    mod wasm_buster {
        use super::*;
        use crate::buster::Revision;
        use crate::wasmboard::{WasmBoard, WasmCaps, WasmManifest};
        use crate::zorro::ZorroVersion;
        use crate::zorro_device::{BoardDevice, ZorroDevice};

        // Reading register zero rings a DMA doorbell; register four samples
        // chip RAM using a synchronous DMA read. The write strobe saves the
        // CPU operand. All three go through the normal CpuBus MMIO decode.
        const MODULE: &str = r#"(module
            (import "env" "dma_write" (func $out (param i32 i32 i32)))
            (import "env" "dma_read" (func $in (param i32 i32 i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "abcdefghijklmnop")
            (func (export "read") (param $off i32) (param i32) (result i32)
                (if (i32.eqz (local.get $off)) (then
                    (call $out (i32.const 8192) (i32.const 0) (i32.const 16))
                    (return (i32.const 18))))
                (if (i32.eq (local.get $off) (i32.const 4)) (then
                    (call $in (i32.const 8192) (i32.const 64) (i32.const 16))
                    (return (i32.load8_u (i32.const 79)))))
                (if (i32.eq (local.get $off) (i32.const 16)) (then (return (i32.load (i32.const 92)))))
                (i32.load (i32.const 80)))
            (func (export "write") (param $off i32) (param i32) (param $v i32)
                (if (i32.eq (local.get $off) (i32.const 12)) (then
                    (i32.store (i32.const 84) (i32.const 1))))
                (if (i32.eq (local.get $off) (i32.const 20)) (then
                    (i32.store (i32.const 88) (i32.const 1))))
                (i32.store (i32.const 80) (local.get $v)))
            (func (export "tick") (param $cck i32)
                (i32.store (i32.const 92) (i32.add (i32.load (i32.const 92)) (local.get $cck)))
                (if (i32.load (i32.const 88)) (then
                    (i32.store (i32.const 88) (i32.const 0))
                    (call $out (i32.const 8192) (i32.const 0) (i32.const 16))))
                (if (i32.load (i32.const 84)) (then
                    (i32.store (i32.const 84) (i32.const 0))
                    (call $in (i32.const 8192) (i32.const 64) (i32.const 16)))))
            (func (export "int2") (result i32) (i32.const 1)))"#;

        fn plugin_bus(
            version: ZorroVersion,
            revision: Revision,
        ) -> Result<(tempfile::TempDir, CpuBus, u32)> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("board.wasm");
            std::fs::write(&path, wat::parse_str(MODULE)?)?;
            let board = WasmBoard::from_file(
                &path,
                WasmManifest {
                    name: "DMA".into(),
                    caps: WasmCaps {
                        dma: true,
                        int2: true,
                        ..Default::default()
                    },
                    net: crate::net::NetConfig::None,
                    config: Default::default(),
                    file_keys: vec![],
                },
            )?;
            let mut b = cpu_bus(test_bus_with_pc(0x100));
            b.bus.mem.zorro = ZorroChain::default();
            let base = if version == ZorroVersion::III {
                0x4000_0000
            } else {
                0xe90000
            };
            let spec = if version == ZorroVersion::III {
                BoardSpec::a4091(0)
            } else {
                BoardSpec::a2091(0)
            };
            b.bus.mem.zorro.add_board_configured_at(spec, base)?;
            b.bus.devices.push(BoardDevice::Wasm(board));
            b.address_mask = u32::MAX;
            b.bus.buster.revision = revision;
            b.bus.wire_buster()?;
            b.bus.set_cpu_bus_arbitration_enabled(true);
            Ok((dir, b, base))
        }

        #[test]
        fn hostsocket_doorbell_completes_into_motherboard_ram() -> Result<()> {
            let (_dir, mut b, _) = plugin_bus(ZorroVersion::III, Revision::Rev11)?;
            let host = crate::hostsocket::board_config(
                crate::net::NetConfig::Loopback,
                None,
                Some("bigbox"),
                None,
                None,
                None,
                None,
            );
            let mut spec = host.spec;
            spec.backing = crate::zorro::BoardBacking::Device(1);
            let base = 0xe90000;
            b.bus.mem.zorro.add_board_configured_at(spec, base)?;
            b.bus.devices.push(BoardDevice::Wasm(WasmBoard::from_file(
                &host.wasm_path,
                host.manifest,
            )?));
            b.bus.mem.fit_mb_ram(4 << 20);
            b.bus.wire_buster()?;
            assert_eq!(b.bus.buster.devices, [Some(0), None, None, None, None]);
            let args = b.bus.mem.mb_ram_base() as u32;
            b.write_long(args + 4, args + 64);
            b.write_long(args + 8, 16);
            b.write_long(base + 0x7c00, args);
            b.write_long(base + 0x7c04, 31); // CALL_GETHOSTNAME
            assert_eq!(&b.bus.mem.mb_ram[64..71], b"bigbox\0");
            assert!(!b.bus.buster.pending());
            Ok(())
        }

        #[test]
        fn rev9_registration_during_a_z3_slave_strobe_wedges_until_reset() -> Result<()> {
            for rev in [Revision::Rev9, Revision::Rev11] {
                let (_dir, mut b, base) = plugin_bus(ZorroVersion::III, rev)?;
                // This doorbell arms a request for the next plugin tick.
                b.write_long(base + 20, 1);
                b.read_long(base + 8);
                assert_eq!(b.bus.buster.accepts_z3_request(), rev == Revision::Rev11);
                b.bus.advance_chipset(128);
                assert_eq!(
                    b.bus.mem.chip_ram[0x2000],
                    if rev == Revision::Rev11 { b'a' } else { 0 }
                );
                b.bus.buster.reset();
                assert!(b.bus.buster.accepts_z3_request());
            }
            Ok(())
        }

        #[test]
        fn idle_master_keeps_local_jit_windows_until_a_device_requests_dma() -> Result<()> {
            let (_dir, mut b, base) = plugin_bus(ZorroVersion::III, Revision::Rev11)?;
            b.bus.set_cpu_short_bus_cycle(true);
            b.bus.mem.fit_mb_ram(4 << 20);
            let addr = b.bus.mem.mb_ram_base() as u32;
            b.jit_enabled = true;
            assert_eq!(b.jit_fast_mem().unwrap().base, addr);
            assert!(b.jit_extra_regions().iter().any(Option::is_some));
            b.begin_test_jit_batch();
            b.read_byte(base); // The plugin requests DMA during this access.
            assert!(b.jit_bus_boundary);
            assert!(b.bus.buster.pending());
            assert!(b.jit_local_read(addr, 4, false).is_none());
            assert!(b.jit_fast_mem().is_none());
            assert!(b.jit_extra_regions().iter().all(Option::is_none));
            b.bus.advance_chipset(128);
            assert_eq!(b.jit_fast_mem().unwrap().base, addr);
            Ok(())
        }

        #[test]
        fn tas_keeps_dma_requested_by_the_slave_out_of_its_writeback() -> Result<()> {
            for (version, rev, model) in [
                (ZorroVersion::II, Revision::A2000, CpuType::M68000),
                (ZorroVersion::III, Revision::Rev11, CpuType::M68040),
            ] {
                let (_dir, mut bus, base) = plugin_bus(version, rev)?;
                let mut cpu = CpuCore::new();
                cpu.set_cpu_type(model);
                cpu.set_a(0, base);
                cpu.exec_tas(&mut bus, m68k::core::ea::AddressingMode::AddressIndirect(0));
                assert_eq!(bus.bus.mem.chip_ram[0x2000], 0, "DMA ran inside TAS");
                assert!(!bus.bus.buster.cpu_locked);
                assert!(!bus.bus.devices[0].int2_line());
                bus.bus.advance_chipset(128);
                assert_eq!(&bus.bus.mem.chip_ram[0x2000..0x2010], b"abcdefghijklmnop");
                assert_eq!(bus.read_byte(base + 8), 0x92);
                assert!(bus.bus.devices[0].int2_line());
            }
            Ok(())
        }

        #[test]
        fn dma_inside_tick_settles_the_chipset_and_replays_the_elapsed_plugin_time() -> Result<()> {
            use crate::wasmboard::BoardCall;
            let (_dir, mut b, _) = plugin_bus(ZorroVersion::III, Revision::Rev11)?;
            b.bus.set_cpu_bus_arbitration_enabled(false);
            b.bus.wasm_board_call(0, BoardCall::Write(12, 1, 1));
            let before = b.bus.emulated_cck();
            b.bus.advance_cpu_idle_devices(10);
            let elapsed = (b.bus.emulated_cck() - before) as u32;
            assert!(elapsed > 10);
            assert_eq!(b.bus.wasm_board_call(0, BoardCall::Read(16, 4)), Some(10));
            let snap = rmp_serde::to_vec_named(&b.bus)?;
            let mut restored: Bus = rmp_serde::from_slice(&snap)?;
            restored.wire_buster()?;
            for bus in [&mut b.bus, &mut restored] {
                bus.advance_cpu_idle_devices(10);
                assert_eq!(
                    bus.wasm_board_call(0, BoardCall::Read(16, 4)),
                    Some(elapsed + 10)
                );
            }
            assert_eq!(
                rmp_serde::to_vec_named(&b.bus)?,
                rmp_serde::to_vec_named(&restored)?
            );
            Ok(())
        }

        #[test]
        fn synchronous_plugin_read_samples_ram_after_the_competing_scsi_master() -> Result<()> {
            let (_dir, mut b, _) = plugin_bus(ZorroVersion::III, Revision::Rev11)?;
            b.bus
                .mem
                .zorro
                .add_board_configured_at(BoardSpec::a4091(1), 0x4200_0000)?;
            b.bus
                .devices
                .push(BoardDevice::A4091(crate::a4091::A4091::new(vec![
                    0;
                    65536
                ])?));
            b.bus.wire_buster()?;
            // Register the 53C710 first. Rev 11 retains that registration
            // while its SCRIPTS move copies the buffer the plugin will read.
            for (i, word) in [0xc000_0010u32, 0x2100, 0x2000, 0x9808_0000, 17]
                .into_iter()
                .enumerate()
            {
                b.bus.mem.chip_ram[0x1000 + i * 4..0x1004 + i * 4]
                    .copy_from_slice(&word.to_be_bytes());
            }
            b.bus.mem.chip_ram[0x2100..0x2110].fill(0xa9);
            b.bus.devices[1].write(
                0x80002c,
                4,
                0x1000,
                &mut crate::zorro_device::DeviceHost::for_slot(&mut b.bus.mem, 1),
            );
            b.bus.sample_buster_requests();
            assert_eq!(b.bus.mem.chip_ram[0x200f], 0);
            assert_eq!(
                b.bus
                    .wasm_board_call(0, crate::wasmboard::BoardCall::Read(4, 1)),
                Some(0xa9)
            );
            Ok(())
        }

        #[test]
        fn plugin_reads_wait_for_grants_and_writes_resume_mid_buffer() -> Result<()> {
            for (version, revision) in [
                (ZorroVersion::II, Revision::Rev7),
                (ZorroVersion::III, Revision::Rev11),
            ] {
                let (_dir, mut b, base) = plugin_bus(version, revision)?;
                b.read_byte(base);
                for _ in 0..32 {
                    if b.bus.mem.chip_ram[0x2000] == b'a' {
                        break;
                    }
                    b.bus.advance_chipset(1);
                }
                assert_eq!(b.bus.mem.chip_ram[0x2000], b'a');
                assert_eq!(b.bus.mem.chip_ram[0x200f], 0);
                let snap = rmp_serde::to_vec_named(&b.bus)?;
                let mut restored = cpu_bus(rmp_serde::from_slice(&snap)?);
                restored.address_mask = u32::MAX;
                restored.bus.wire_buster()?;
                for bus in [&mut b, &mut restored] {
                    let then = bus.bus.emulated_cck();
                    assert_eq!(bus.read_byte(base + 4), b'p');
                    assert!(
                        bus.bus.emulated_cck() - then
                            >= if version == ZorroVersion::II { 16 } else { 4 }
                    );
                }
                assert_eq!(b.bus.emulated_cck(), restored.bus.emulated_cck());
                assert_eq!(b.bus.mem.chip_ram, restored.bus.mem.chip_ram);
            }
            let (_dir, mut b, base) = plugin_bus(ZorroVersion::III, Revision::Rev7)?;
            b.read_byte(base);
            b.bus.advance_chipset(128);
            assert_eq!(b.read_byte(base + 4), 0xff);
            assert_eq!(b.bus.mem.chip_ram[0x2000], 0);
            Ok(())
        }
    }

    fn reset_rom(sp: u32, pc: u32) -> Vec<u8> {
        let mut rom = crate::memory::test_rom_with_interrupt_vectors();
        rom[0..4].copy_from_slice(&sp.to_be_bytes());
        rom[4..8].copy_from_slice(&pc.to_be_bytes());
        rom
    }

    fn write_words(bytes: &mut [u8], off: usize, words: &[u16]) {
        for (idx, word) in words.iter().enumerate() {
            let off = off + idx * 2;
            bytes[off..off + 2].copy_from_slice(&word.to_be_bytes());
        }
    }

    fn write_program(bus: &mut Bus, address: u32, words: &[u16]) {
        let addr = u64::from(address);
        if let Some(off) = region_offset(bus.mem.chip_ram.len(), CHIP_RAM_BASE, address, 1) {
            write_words(&mut bus.mem.chip_ram, off, words);
        } else if let Some((board, off)) = bus.mem.zorro.region_at(address, 1) {
            write_words(bus.mem.zorro.board_ram_mut(board), off, words);
        } else if let Some(off) = region_offset(bus.mem.slow_ram.len(), SLOW_RAM_BASE, address, 1) {
            write_words(&mut bus.mem.slow_ram, off, words);
        } else if let Some(off) = addr.checked_sub(ROM_BASE).and_then(|off| {
            (off as usize + words.len() * 2 <= bus.mem.rom.len()).then_some(off as usize)
        }) {
            write_words(&mut bus.mem.rom, off, words);
        } else {
            panic!("test program address {address:#08X} is not writable in the fixture");
        }
    }

    fn write_chip_long(bus: &mut Bus, address: u32, value: u32) {
        let off = region_offset(bus.mem.chip_ram.len(), CHIP_RAM_BASE, address, 4)
            .expect("test chip long address must fit chip RAM");
        bus.mem.chip_ram[off..off + 4].copy_from_slice(&value.to_be_bytes());
    }

    /// Ramsey motherboard RAM decodes at the top of its window (ending at
    /// $08000000) for a 32-bit CPU: stores land in the bank and read back
    /// through the same decode. The bank sits beyond a 24-bit address bus,
    /// so the same access on a 68000 wraps into the low 16 MB and must
    /// leave the fitted RAM untouched.
    #[test]
    fn motherboard_ram_decodes_at_the_top_of_its_window() -> Result<()> {
        let program = [
            0x23FCu16, 0xCAFE, 0xBABE, 0x07FF, 0xFFFC, // move.l #$CAFEBABE,$07FFFFFC
            0x2039, 0x07FF, 0xFFFC, // move.l $07FFFFFC,d0
            0x23C0, 0x0000, 0x1000, // move.l d0,$1000
            0x60FE, // bra.s *
        ];

        let mut bus = test_bus_with_pc(0x00F8_0100);
        bus.mem.fit_mb_ram(2 * 1024 * 1024);
        assert_eq!(bus.mem.mb_ram_base(), 0x07E0_0000);
        write_program(&mut bus, 0x00F8_0100, &program);
        let mut machine = build(bus, CpuModel::M68030, false, 2, Default::default(), false)?;
        machine.step_slice(3)?;
        let mem = &machine.bus.bus.mem;
        let top = mem.mb_ram.len();
        assert_eq!(&mem.mb_ram[top - 4..], &0xCAFE_BABEu32.to_be_bytes());
        // The readback flowed through d0 into chip RAM.
        assert_eq!(&mem.chip_ram[0x1000..0x1004], &0xCAFE_BABEu32.to_be_bytes());
        // The debugger's any-region peek sees the bank at its bus address.
        assert_eq!(machine.bus.bus.peek_word_any(0x07FF_FFFC), 0xCAFE);

        let mut bus = test_bus_with_pc(0x00F8_0100);
        bus.mem.fit_mb_ram(2 * 1024 * 1024);
        write_program(&mut bus, 0x00F8_0100, &program);
        let mut machine = build(bus, CpuModel::M68000, false, 2, Default::default(), false)?;
        machine.step_slice(3)?;
        let mem = &machine.bus.bus.mem;
        let top = mem.mb_ram.len();
        assert_eq!(&mem.mb_ram[top - 4..], &[0, 0, 0, 0]);
        Ok(())
    }

    /// CPU-slot (accelerator) RAM decodes from the bottom of the
    /// coprocessor-slot space at $08000000 for a 32-bit CPU: stores land in
    /// the bank and read back through the same decode. Like the motherboard
    /// bank, it sits beyond a 24-bit address bus, so the same access on a
    /// 68000 wraps into the low 16 MB and must leave the fitted RAM
    /// untouched.
    #[test]
    fn accelerator_ram_decodes_at_the_bottom_of_the_cpu_slot_space() -> Result<()> {
        let program = [
            0x23FCu16, 0xCAFE, 0xBABE, 0x0800, 0x0000, // move.l #$CAFEBABE,$08000000
            0x2039, 0x0800, 0x0000, // move.l $08000000,d0
            0x23C0, 0x0000, 0x1000, // move.l d0,$1000
            0x60FE, // bra.s *
        ];

        let mut bus = test_bus_with_pc(0x00F8_0100);
        bus.mem.fit_accel_ram(2 * 1024 * 1024);
        write_program(&mut bus, 0x00F8_0100, &program);
        let mut machine = build(bus, CpuModel::M68030, false, 2, Default::default(), false)?;
        machine.step_slice(3)?;
        let mem = &machine.bus.bus.mem;
        assert_eq!(&mem.accel_ram[..4], &0xCAFE_BABEu32.to_be_bytes());
        // The readback flowed through d0 into chip RAM.
        assert_eq!(&mem.chip_ram[0x1000..0x1004], &0xCAFE_BABEu32.to_be_bytes());
        // The debugger's any-region peek sees the bank at its bus address.
        assert_eq!(machine.bus.bus.peek_word_any(0x0800_0000), 0xCAFE);

        let mut bus = test_bus_with_pc(0x00F8_0100);
        bus.mem.fit_accel_ram(2 * 1024 * 1024);
        write_program(&mut bus, 0x00F8_0100, &program);
        let mut machine = build(bus, CpuModel::M68000, false, 2, Default::default(), false)?;
        machine.step_slice(3)?;
        let mem = &machine.bus.bus.mem;
        assert_eq!(&mem.accel_ram[..4], &[0, 0, 0, 0]);
        Ok(())
    }

    fn write_chip_word(bus: &mut Bus, address: u32, value: u16) {
        let off = region_offset(bus.mem.chip_ram.len(), CHIP_RAM_BASE, address, 2)
            .expect("test chip word address must fit chip RAM");
        bus.mem.chip_ram[off..off + 2].copy_from_slice(&value.to_be_bytes());
    }

    fn read_chip_word(bus: &Bus, address: u32) -> u16 {
        let off = region_offset(bus.mem.chip_ram.len(), CHIP_RAM_BASE, address, 2)
            .expect("test chip word address must fit chip RAM");
        u16::from_be_bytes([bus.mem.chip_ram[off], bus.mem.chip_ram[off + 1]])
    }

    fn read_chip_long(bus: &Bus, address: u32) -> u32 {
        let off = region_offset(bus.mem.chip_ram.len(), CHIP_RAM_BASE, address, 4)
            .expect("test chip long address must fit chip RAM");
        u32::from_be_bytes([
            bus.mem.chip_ram[off],
            bus.mem.chip_ram[off + 1],
            bus.mem.chip_ram[off + 2],
            bus.mem.chip_ram[off + 3],
        ])
    }

    fn set_autovector(bus: &mut Bus, level: u8, handler: u32) {
        let vector_addr = 0x60 + u32::from(level) * 4;
        write_chip_long(bus, vector_addr, handler);
    }

    fn machine_with_program(pc: u32, words: &[u16]) -> Result<M68kMachine> {
        machine_with_program_model(pc, words, CpuModel::M68000)
    }

    #[test]
    fn debugger_pc_redirect_discards_the_old_instruction_prefetch() -> Result<()> {
        let mut machine = machine_with_program(0x100, &[0x4e71, 0x7001, 0x4e71])?;
        write_program(machine.bus_mut(), 0x200, &[0x7002, 0x4e71]);
        machine.step_slice(1)?; // NOP prefetches MOVEQ #1 at the old PC.
        assert!(machine.debug_set_register(17, 0x200));
        machine.step_slice(1)?;
        assert_eq!(
            machine.d(0),
            2,
            "forced PC must fetch the new target opcode"
        );
        assert_eq!(machine.pc(), 0x202);
        Ok(())
    }

    // Replicate the timing-test ROM's row 10/11/18 inner loop through the real
    // CPU + bus so the bitplane-contention over-charge can be localised. The
    // loop is `move.w d1,(a0) ; dbra d6,loop` running from
    // chip RAM (code-fetch contends) and writing a chip-RAM framebuffer, exactly
    // like the ROM. Reports the contention delta (DMA on minus DMA off) per
    // iteration for 6-plane and 3-plane lores, and a per-line cck breakdown.
    #[test]
    fn audit_realistic_loop_contention() {
        const BPLEN: u16 = 0x0100;
        // move.w d1,(a0) = 0x3081 ; dbra d6,loop = 0x51CE,0xFFFC (-4)
        let prog = [0x3081u16, 0x51CE, 0xFFFC];
        let loop_pc = 0x0003_0000u32;
        let iters = 1200u32;

        // Run the loop, returning (total bus cck, per-line cck buckets keyed by vpos).
        let run = |planes: u16| -> u32 {
            let mut machine = machine_with_program(loop_pc, &prog).unwrap();
            machine.cpu.set_a(0, 0x0002_0000); // framebuffer, away from the code
            machine.cpu.set_d(1, 0x1234);
            machine.cpu.set_d(6, iters - 1);
            {
                let bus = machine.bus_mut();
                bus.denise.diwstrt = 0x2C81; // vstart 0x2C = 44
                bus.denise.diwstop = 0x2CC1; // vstop 0x12C = 300
                bus.denise.ddfstrt = 0x0038;
                bus.denise.ddfstop = 0x00D0;
                bus.denise.bplcon0 = planes << 12; // BPU field, lores
                bus.agnus.vpos = 0x40; // inside the vertical display window
                bus.agnus.hpos = 0;
                bus.agnus.dmacon = if planes == 0 {
                    DMACON_DMAEN
                } else {
                    DMACON_DMAEN | BPLEN
                };
            }
            let mut total = 0u32;
            // 2 instructions (move + dbra) per loop iteration.
            for _ in 0..(2 * iters) {
                total += machine.step_slice(1).unwrap().bus_advanced_cck;
            }
            total
        };

        let no_dma = run(0);
        let six = run(6);
        let three = run(3);
        let it = iters as f64;
        // Reference (timing-test ROM, cck = E-ticks * 5 / 1024 iters):
        //   row 10 (no DMA):  ~9.10 cck/iter (both Copperline and FS-UAE)
        //   row 11 (6-plane): FS-UAE 13.14, Copperline-ROM 13.20 cck/iter
        // This isolated harness reproduces ~9.08 (row 10) and ~13.15 (row 11),
        // i.e. the core bitplane-contention model already matches FS-UAE to
        // within measurement noise. The extra ~0.05 the full ROM run shows comes
        // from the surrounding frame structure, not the slot model.
        eprintln!("=== realistic move.w+dbra loop, {iters} iters ===");
        eprintln!("no_dma  = {no_dma} ({:.4} cck/iter)", no_dma as f64 / it);
        eprintln!(
            "6-plane = {six} (delta {}, {:.4} cck/iter; total {:.4} cck/iter)",
            six - no_dma,
            (six - no_dma) as f64 / it,
            six as f64 / it
        );
        eprintln!(
            "3-plane = {three} (delta {}, {:.4} cck/iter; total {:.4} cck/iter)",
            three - no_dma,
            (three - no_dma) as f64 / it,
            three as f64 / it
        );
    }

    fn machine_with_program_model(pc: u32, words: &[u16], model: CpuModel) -> Result<M68kMachine> {
        let mut bus = test_bus_with_pc(pc);
        write_program(&mut bus, pc, words);
        let mut machine = M68kMachine::new(bus, model, false)?;
        machine.bus_mut().agnus.hpos = 0x21;
        Ok(machine)
    }

    #[test]
    fn cia_timer_irqs_preserve_movem_sample_phase() -> Result<()> {
        const BASE: u32 = 0x0003_0000;
        const SAMPLE: usize = 0x0003_1000;
        const L2_COUNT: usize = 0x0003_2000;
        const L6_COUNT: usize = 0x0003_2002;
        const DONE: usize = 0x0003_2004;
        const MAGIC: [u8; 4] = *b"CIAR";

        fn read_word(mem: &[u8], at: usize) -> u16 {
            u16::from_be_bytes([mem[at], mem[at + 1]])
        }
        fn fnv1a(bytes: &[u8]) -> u64 {
            bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
            })
        }
        fn run_phase(phase: u16) -> Result<(u16, u16, u64, Vec<u8>)> {
            let fixture = include_bytes!("../timing-test/cia-movem-irq.bin");
            let mut image = fixture.to_vec();
            let phase_guards = [0xc1, 0xa1, 0xc0, 0xde, 0, 0, 0xde, 0xad, 0xfe, 0xed];
            let guard_start = image
                .windows(10)
                .position(|window| window == phase_guards)
                .expect("guarded phase word in fixture");
            assert_eq!(
                image
                    .windows(10)
                    .filter(|window| *window == phase_guards)
                    .count(),
                1,
                "fixture has a unique phase patch site"
            );
            image[guard_start + 4..guard_start + 6].copy_from_slice(&(phase & 15).to_be_bytes());

            let mut bus = test_bus_with_pc(BASE);
            bus.irq_latency_setting = 6;
            bus.set_cpu_bus_arbitration_enabled(true);
            let words = image
                .chunks_exact(2)
                .map(|word| u16::from_be_bytes([word[0], word[1]]))
                .collect::<Vec<_>>();
            write_program(&mut bus, BASE, &words);
            let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
            machine.bus_mut().agnus.hpos = 0x21;
            let mut completed = false;
            for _ in 0..250_000 {
                machine.step_slice(1)?;
                if machine.stopped() {
                    machine.bus_mut().advance_cpu_idle_devices(1);
                }
                let mem = &machine.bus.bus.mem.chip_ram;
                if mem[DONE..DONE + 4] == MAGIC {
                    completed = true;
                    break;
                }
            }
            let mem = &machine.bus.bus.mem.chip_ram;
            assert!(
                completed,
                "phase {phase}: fixture failed to complete; PC={:#010x}",
                machine.cpu.pc
            );
            let l2 = read_word(mem, L2_COUNT);
            let l6 = read_word(mem, L6_COUNT);
            let bytes = mem[SAMPLE..SAMPLE + 600].to_vec();
            assert!(
                l2 > 0 && l6 >= 2,
                "phase {phase}: STOP wake and loop should observe CIA IRQs, got L2={l2} L6={l6}"
            );
            assert_eq!(
                machine.a(7),
                0x0007_fffe,
                "phase {phase}: balanced MOVEM/RTE stack"
            );
            assert_eq!(
                machine.a(1),
                SAMPLE as u32,
                "phase {phase}: exactly 600 predecrement stores"
            );
            assert!(
                bytes.iter().all(|byte| *byte != 0xa5),
                "phase {phase}: sample loop did not overwrite all 600 bytes"
            );
            Ok((l2, l6, fnv1a(&bytes), bytes))
        }

        // Software snapshots with the phase-aware CIA output/Paula input
        // pipeline; these are not hardware goldens. The electrical/readback
        // acceptance lives in amiga-hardware-probes' cia-recognition and
        // cia-request references. Phases 0 and 11..15 change from the former
        // immediate INTREQ/no-lead model; retain exact samples and boundaries
        // as regression guards alongside the independent Voyage loader smoke.
        let expected: [(u16, u16, u64); 16] = [
            (1, 2, 12_979_002_978_527_788_998),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_119_320_034_064_197_141),
            (1, 2, 15_276_924_133_496_768_066),
            (1, 2, 15_276_924_133_496_768_066),
            (1, 2, 15_276_924_133_496_768_066),
        ];
        let mut observed = Vec::new();
        for phase in 0..16 {
            let result = run_phase(phase)?;
            observed.push((result.0, result.1, result.2));
            if [0, 7, 11, 12, 15].contains(&phase) {
                let repeated = run_phase(phase)?;
                assert_eq!(result, repeated, "phase {phase} must replay byte-for-byte");
            }
        }
        assert_eq!(
            observed.as_slice(),
            expected.as_slice(),
            "CIA IRQ/MOVEM sample differs from frozen software baseline"
        );
        Ok(())
    }

    fn run_one_instruction_at(pc: u32, words: &[u16]) -> Result<CpuStepSlice> {
        let mut machine = machine_with_program(pc, words)?;
        machine.step_slice(1)
    }

    fn run_rom_instruction(words: &[u16]) -> Result<CpuStepSlice> {
        run_one_instruction_at(ROM_BASE as u32 + 0x0100, words)
    }

    // Long-indexed lookup: `move.w (a1,d0.l),d1` must read the
    // word at a1+d0, not a1+d0/2 or a1+2*d0. d0=0xA -> word at $80A.
    #[test]
    fn move_w_long_indexed_reads_correct_table_entry() -> Result<()> {
        // moveq #$0A,d0 ; lea $800,a1 ; move.w (a1,d0.l),d1
        let mut machine =
            machine_with_program(0x0500, &[0x700A, 0x43F9, 0x0000, 0x0800, 0x3231, 0x0800])?;
        {
            let cr = &mut machine.bus_mut().mem.chip_ram;
            for off in (0x800..0x820).step_by(2) {
                cr[off..off + 2].copy_from_slice(&0xDEADu16.to_be_bytes());
            }
            cr[0x808..0x80A].copy_from_slice(&0x1111u16.to_be_bytes());
            cr[0x80A..0x80C].copy_from_slice(&0xBEEFu16.to_be_bytes());
            cr[0x80C..0x80E].copy_from_slice(&0x2222u16.to_be_bytes());
        }
        machine.step_slice(3)?;
        assert_eq!(
            machine.d(1) & 0xFFFF,
            0xBEEF,
            "move.w (a1,d0.l),d1 must read the word at a1+d0"
        );
        Ok(())
    }

    #[test]
    fn m68ec020_masks_external_addresses_to_24_bits() -> Result<()> {
        // MOVEA retains all 32 register bits, but the EC020 exposes only
        // A0-A23 externally. The MOVE.W must therefore read $000800 when A0
        // contains $01000800 rather than issuing an unmapped 32-bit access.
        let mut machine = machine_with_program_model(
            0x0500,
            &[
                0x207C, 0x0100, 0x0800, // movea.l #$01000800,a0
                0x3010, // move.w (a0),d0
            ],
            CpuModel::M68EC020,
        )?;
        write_chip_word(machine.bus_mut(), 0x0800, 0xBEEF);

        machine.step_slice(2)?;

        assert_eq!(machine.a(0), 0x0100_0800, "address register stays 32-bit");
        assert_eq!(
            machine.d(0) & 0xFFFF,
            0xBEEF,
            "external address wraps at 24 bits"
        );
        Ok(())
    }

    // The motherboard decode routes the whole $000000-$1FFFFF window to
    // Agnus, which decodes only as many address bits as its DRAM reach, so
    // the fitted chip RAM image repeats across the window (every 512 KiB on
    // OCS). Regression example: Action Replay freeze-disk loaders point the
    // supervisor stack at $100000 on a 512 KiB machine and rely on the
    // pushes landing at the top of chip RAM.
    #[test]
    fn cpu_chip_window_image_aliases_fitted_ram() -> Result<()> {
        // move.l #$DEADBEEF,$180010.l ; move.w $100012.l,d1
        let mut machine = machine_with_program(
            0x0500,
            &[
                0x23FC, 0xDEAD, 0xBEEF, 0x0018, 0x0010, // move.l #imm,$180010.l
                0x3239, 0x0010, 0x0012, // move.w $100012.l,d1
            ],
        )?;
        // Watch both aliases of the target cell: the mirror write must fire
        // the watch whichever alias it was set on.
        machine.bus_mut().set_ui_mem_watches(&[0x10, 0x180010]);
        machine.step_slice(2)?;
        // On the fixture's OCS Agnus both $180010 and $100012 are images of
        // chip $10/$12.
        assert_eq!(read_chip_long(machine.bus(), 0x10), 0xDEADBEEF);
        assert_eq!(machine.d(1) & 0xFFFF, 0xBEEF);
        assert!(machine.bus_mut().ui_take_mem_writer(0x10).is_some());
        assert!(machine.bus_mut().ui_take_mem_writer(0x180010).is_some());
        Ok(())
    }

    #[test]
    fn chip_window_images_follow_agnus_reach() -> Result<()> {
        use crate::chipset::agnus::AgnusRevision;
        let mut machine = machine_with_program(0x0500, &[0x4E71])?;
        machine.bus_mut().mem.chip_ram[0x60000] = 0xA5;

        // OCS (512 KiB reach, A19/A20 unused): the image repeats every
        // 512 KiB, and a write through an image lands in the RAM cell.
        assert_eq!(machine.debug_read_memory(0x0E0000, 1)[0], 0xA5);
        assert_eq!(machine.debug_read_memory(0x160000, 1)[0], 0xA5);
        assert_eq!(machine.debug_write_memory(0x1E0004, &[0x77]), 1);
        assert_eq!(machine.bus().mem.chip_ram[0x60004], 0x77);

        // 8372A with 512 KiB of chip RAM: the board straps the chip's A19
        // input to CPU A23 (which is what puts the second DRAM bank at
        // $C00000 as slow RAM), so chip-window accesses always reach Agnus
        // with A19 low and the first bank repeats every 512 KiB, as on OCS.
        machine
            .bus_mut()
            .set_agnus_revision(AgnusRevision::Ecs8372Rev4);
        assert_eq!(machine.debug_read_memory(0x0E0000, 1)[0], 0xA5);
        assert_eq!(machine.debug_read_memory(0x160000, 1)[0], 0xA5);
        assert_eq!(machine.debug_write_memory(0x0E0008, &[0x11]), 1);
        assert_eq!(machine.bus().mem.chip_ram[0x60008], 0x11);

        // 8375/Alice (2 MiB reach): the full window is decoded, so nothing
        // past the fitted RAM answers.
        machine.bus_mut().set_agnus_revision(AgnusRevision::Ecs8375);
        assert_eq!(machine.debug_read_memory(0x0E0000, 1)[0], 0xFF);
        assert_eq!(machine.debug_read_memory(0x160000, 1)[0], 0xFF);
        Ok(())
    }

    // A wait loop that keeps a request pending in INTREQ and unmasks it in
    // INTENA for two instructions at a time: unmask, branch, mask. On a
    // 68020 the window is about three colour clocks, shorter than the
    // recognition deadline, so the request only reaches the CPU because
    // Paula's IPL outputs trail a mask write as they trail an unmask write,
    // and because the 68020 holds a request it has seen until the next
    // instruction boundary. Regression example: the CD32 Classic Lotus
    // Trilogy froze at its race screen waiting for the level 1 handler
    // that counts frames this way.
    fn run_unmask_window_wait_loop(model: CpuModel, clocks_per_cck: u32) -> Result<(u16, u32)> {
        const HANDLER: u32 = 0x0600;
        const COUNTER: usize = 0x0700;
        const DONE: u32 = 0x0524;
        let mut machine = machine_with_program_model(
            0x0500,
            &[
                0x46FC, 0x2000, // move #$2000,sr
                0x4DF9, 0x00DF, 0xF000, // lea $dff000,a6
                0x3D7C, 0x0002, 0x009A, // loop: move.w #$0002,$9a(a6)  mask DSKBLK
                0x3039, 0x0000, 0x0700, // move.w $700.l,d0
                0xB07C, 0x0001, // cmp.w #1,d0
                0x6408, // bcc.b done
                0x3D7C, 0x8002, 0x009A, // move.w #$8002,$9a(a6)  unmask DSKBLK
                0x60E6, // bra.b loop
                0x60FE, // done: bra.b done
            ],
            model,
        )?;
        machine.cpu_clocks_per_cck = clocks_per_cck;
        machine.bus.bus.set_cpu_clocks_per_cck(clocks_per_cck);
        {
            let bus = machine.bus_mut();
            bus.irq_latency_setting = 6;
            // Level 1 autovector and a handler that acknowledges and counts.
            bus.mem.chip_ram[0x64..0x68].copy_from_slice(&HANDLER.to_be_bytes());
            write_program(
                bus,
                HANDLER,
                &[
                    0x33FC, 0x0002, 0x00DF, 0xF09C, // move.w #$0002,$dff09c
                    0x5279, 0x0000, 0x0700, // addq.w #1,$700.l
                    0x4E73, // rte
                ],
            );
            bus.paula.intena = INT_MASTER;
            bus.paula.intreq = crate::chipset::paula::INT_DSKBLK;
        }
        for _ in 0..2_000 {
            machine.step_slice(1)?;
            if machine.pc() == DONE {
                break;
            }
        }
        let counter = u16::from_be_bytes([
            machine.bus().mem.chip_ram[COUNTER],
            machine.bus().mem.chip_ram[COUNTER + 1],
        ]);
        Ok((counter, machine.pc()))
    }

    #[test]
    fn m68ec020_takes_a_request_unmasked_for_two_instructions() -> Result<()> {
        let (counter, pc) = run_unmask_window_wait_loop(CpuModel::M68EC020, 4)?;
        assert_eq!(
            (counter, pc),
            (1, 0x0524),
            "the level 1 handler must run from inside the window"
        );
        Ok(())
    }

    #[test]
    fn m68000_takes_a_request_unmasked_for_two_instructions() -> Result<()> {
        let (counter, pc) = run_unmask_window_wait_loop(CpuModel::M68000, 2)?;
        assert_eq!((counter, pc), (1, 0x0524));
        Ok(())
    }

    // An 8372A strapped for 1 MiB of chip RAM sees CPU A19 and decodes both
    // DRAM banks: the 1 MiB image repeats at $100000 (A20 unused), and with
    // the second bank only partly fitted the rest of it stays open bus.
    #[test]
    fn chip_window_8372a_one_meg_strap_decodes_both_banks() -> Result<()> {
        use crate::chipset::agnus::AgnusRevision;
        let mut machine = machine_with_program(0x0500, &[0x4E71])?;
        machine.bus_mut().mem.chip_ram.resize(768 * 1024, 0);
        machine
            .bus_mut()
            .set_agnus_revision(AgnusRevision::Ecs8372Rev4);
        machine.bus_mut().mem.chip_ram[0x60000] = 0xA5;
        machine.bus_mut().mem.chip_ram[0xA0000] = 0x5A;

        assert_eq!(machine.debug_read_memory(0x0A0000, 1)[0], 0x5A);
        assert_eq!(machine.debug_read_memory(0x160000, 1)[0], 0xA5);
        assert_eq!(machine.debug_read_memory(0x1A0000, 1)[0], 0x5A);
        // $0E0000 is in the unfitted part of the second bank.
        assert_eq!(machine.debug_read_memory(0x0E0000, 1)[0], 0xFF);
        assert_eq!(machine.debug_write_memory(0x0E0000, &[0x11]), 0);
        Ok(())
    }

    // A loader that sizes chip RAM by writing at $080000 and looking for the
    // write at $000000 must find the alias on an 8372A machine with 512 KiB
    // chip RAM, exactly as on OCS. Regression example: a cracked Cannon
    // Fodder unpacked its game to $080000 on the ECS-Agnus 512K+512K A500
    // and crashed into a Guru when the probe found no alias.
    #[test]
    fn cpu_write_at_512k_aliases_first_bank_on_8372a_512k() -> Result<()> {
        use crate::chipset::agnus::AgnusRevision;
        // move.b #$55,$0803FF.l ; move.b $0003FF.l,d1
        let mut machine = machine_with_program(
            0x0500,
            &[
                0x13FC, 0x0055, 0x0008, 0x03FF, // move.b #$55,$0803FF.l
                0x1239, 0x0000, 0x03FF, // move.b $0003FF.l,d1
            ],
        )?;
        machine
            .bus_mut()
            .set_agnus_revision(AgnusRevision::Ecs8372Rev4);
        machine.step_slice(2)?;
        assert_eq!(machine.bus().mem.chip_ram[0x3FF], 0x55);
        assert_eq!(machine.d(1) & 0xFF, 0x55);
        Ok(())
    }

    fn assert_single_instruction_timing(
        label: &str,
        slice: CpuStepSlice,
        expected_cpu_cck: u32,
        expected_bus_cck: u32,
    ) {
        assert_eq!(slice.instructions, 1, "{label}: retired instruction count");
        assert_eq!(
            slice.cpu_cycles.div_ceil(2).max(1),
            expected_cpu_cck,
            "{label}: m68k CPU cycles"
        );
        assert_eq!(slice.cpu_cck, expected_cpu_cck, "{label}: m68k CPU CCK");
        assert_eq!(
            slice.bus_advanced_cck, expected_bus_cck,
            "{label}: chip-bus wait CCK"
        );
    }

    #[test]
    fn reset_loads_sr_stack_and_pc() -> Result<()> {
        let bus = test_bus(reset_rom(0x0007_FFFE, 0x00F8_0100));
        let machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        assert_eq!(machine.sr(), 0x2700);
        assert_eq!(machine.a(7), 0x0007_FFFE);
        assert_eq!(machine.pc(), 0x00F8_0100);
        Ok(())
    }

    #[test]
    fn reset_overlay_reads_rom_without_preseeding_chip_ram() {
        let rom = reset_rom(0x1111_4EF9, 0x00FC_00D2);
        let mut bus = CpuBus {
            bus: Bus::new(
                Memory {
                    chip_ram: vec![0; 512 * 1024],
                    slow_ram: Vec::new(),
                    mb_ram: Vec::new(),
                    accel_ram: Vec::new(),
                    rom,
                    overlay: true,
                    zorro: ZorroChain::default(),
                    extended_rom: Vec::new(),
                    extended_rom_base: 0,
                    wcs: Vec::new(),
                    wcs_write_protected: false,
                },
                Paula::new(Box::new(StdoutSink::new()), Box::new(NullSink)),
                FloppyController::default(),
            ),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };

        assert_eq!(bus.read_long(0), 0x1111_4EF9);
        assert_eq!(&bus.bus.mem.chip_ram[0..8], &[0; 8]);

        bus.write_long(0, 0xDEAD_BEEF);
        assert_eq!(&bus.bus.mem.chip_ram[0..4], &[0; 4]);

        bus.bus.mem.overlay = false;
        bus.write_long(0, 0xDEAD_BEEF);
        assert_eq!(bus.read_long(0), 0xDEAD_BEEF);
    }

    #[test]
    fn chip_fetch_grants_bus_slots() {
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };
        bus.bus.set_cpu_bus_arbitration_enabled(true);
        // Start on a refresh slot (0x003) so the fetch both waits for and then
        // consumes a chip bus slot: one missed color clock plus one granted.
        bus.bus.agnus.hpos = 0x003;
        let _ = bus.read_immediate_word(0);
        let (cck, _) = bus.bus.take_slice_bus_advance();
        assert!(cck >= 2);
    }

    #[test]
    fn three_byte_operand_costs_one_alice_slot_not_a_word_plus_a_byte() {
        // The 020/030 size an operand as a byte, word, three-byte or long
        // (MC68020UM 5.3.1), so a memory bit field spanning three bytes is a
        // single transfer. Alice moves anything up to a longword in one bus
        // slot, so on AGA that costs exactly what a long costs -- and strictly
        // less than the word-plus-byte pair the core composes when the bus
        // offers no three-byte transfer.
        //
        // Regression: timing-test/bfprobe.asm row 10 (`bfextu (a0){4:16}`)
        // measured the composed form billing the extra slot, reading 0.5% high
        // against a real A1200 while every other bit-field span matched.
        use crate::chipset::agnus::AgnusRevision;
        use crate::chipset::denise::DeniseRevision;

        let cost = |access: &mut dyn FnMut(&mut CpuBus)| -> u32 {
            let mut bus = CpuBus {
                bus: test_bus(reset_rom(0, 0)),
                address_mask: ADDRESS_MASK_24BIT,
                dbg_memw_addr: None,
                dbg_memw_hit: None,
                icache: None,
                dcache: None,
                dbg_irq_window: None,
                unmapped_read_continues_word: false,
                last_fetch_cache_hit: false,
                instruction_fetches_cached: false,
                sampled_irq_level: 0,
                sampled_operand_irq_level: 0,
                m68000_ipl_poll: false,
                ipl_latches_requests: false,
                ipl_sample_held: false,
                ipl_latched_level: 0,
                sr_ipl_mask: 7,
                diag_current_pc: 0,
                jit_enabled: false,
                cache_free_window: None,
                cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
                window_offered: false,
                jit_window_bank: None,
                cacr_040_layout: false,
                jit_batch: None,
                jit_cache_exclusions_current: false,
                jit_bus_boundary: false,
                jit_local: JitLocalMap::default(),
                jit_data_port: None,
                wait_impure: 0,
                wait_reads: None,
            };
            bus.bus
                .set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
            bus.bus.set_cpu_bus_arbitration_enabled(true);
            // Same starting slot for every case, so the comparison is of slots
            // consumed rather than of where in the line the access began.
            bus.bus.agnus.hpos = 0x040;
            access(&mut bus);
            bus.bus.take_slice_bus_advance().0
        };

        // A longword-aligned three-byte field, entirely inside one longword.
        let three = cost(&mut |bus| {
            let _ = bus.read_three_bytes(CHIP_RAM_BASE as u32);
        });
        let long = cost(&mut |bus| {
            let _ = bus.read_long(CHIP_RAM_BASE as u32);
        });
        let composed = cost(&mut |bus| {
            let _ = bus.read_word(CHIP_RAM_BASE as u32);
            let _ = bus.read_byte(CHIP_RAM_BASE as u32 + 2);
        });

        assert_eq!(
            three, long,
            "a three-byte operand inside one longword must cost what a long costs on Alice"
        );
        assert!(
            three < composed,
            "three-byte transfer ({three} cck) must beat the composed word+byte ({composed} cck)"
        );
    }

    #[test]
    fn three_byte_operand_over_custom_registers_splits_into_word_and_byte() {
        // Dynamic bus sizing: the chipset answers a three-byte request at its
        // own 16-bit width, so the processor runs a word cycle and then a byte
        // cycle. That matters beyond timing here, because a device decodes a
        // register per access -- a single three-byte read of $DFFxxx would name
        // no register, so the second half has to be its own access or the third
        // byte never comes from INTREQR at all.
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };
        // INTENA/INTREQ, whose read ports INTENAR ($01C) and INTREQR ($01E) are
        // adjacent and beam-independent, so the pair reads back deterministically.
        bus.bus.custom_write(0x09A, 2, 0x8000 | 0x4020);
        bus.bus.custom_write(0x09C, 2, 0x8000 | 0x2000);

        let base = CUSTOM_BASE + 0x01C;
        let composed =
            ((bus.read_word(base) as u32) << 8) | u32::from(bus.read_byte(base.wrapping_add(2)));
        let three = bus.read_three_bytes(base);

        assert_eq!(
            three, composed,
            "a three-byte span over a 16-bit port must read what its word and byte cycles read"
        );
        // A single sized access would reach custom_read as one 3-byte read,
        // which names no register and answers with just the word at `base`.
        assert_ne!(
            three,
            u32::from(bus.read_word(base)),
            "INTENAR alone is a dropped third byte, not a three-byte operand"
        );
    }

    #[test]
    fn three_byte_operand_moves_exactly_three_bytes() {
        // The transfer must not touch the byte past the field: on a
        // memory-mapped register or at the end of a mapped region that byte is
        // observable, not merely mistimed.
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };
        let base = CHIP_RAM_BASE as u32;
        write_chip_long(&mut bus.bus, base, 0x1122_3344);
        assert_eq!(bus.read_three_bytes(base), 0x0011_2233);

        bus.write_three_bytes(base, 0x00AA_BBCC);
        assert_eq!(
            read_chip_long(&bus.bus, base),
            0xAABB_CC44,
            "the fourth byte must be untouched"
        );
    }

    #[test]
    fn slow_ram_contends_on_chip_bus_unlike_fast_ram() {
        // Trapdoor/"ranger" RAM at $C00000 is decoded by Gary and reached
        // through Agnus on the chip bus, so a CPU access that starts on an
        // occupied chip-bus slot (here a refresh slot) must wait for a free
        // slot -- exactly like chip RAM, and unlike uncontended fast RAM.
        //
        // Regression: when slow RAM was treated as external memory it ran at
        // full uncontended speed, so a slow-RAM-resident main loop executed too
        // fast and a per-frame interrupt could land in a one-instruction window
        // where the code had momentarily cleared DMACON.BLTEN, starting a blit
        // that could never run -> permanent hang.
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };
        bus.bus.set_cpu_bus_arbitration_enabled(true);

        // Slow RAM: starting on a refresh slot the access stalls until a free
        // chip-bus slot, so it costs more than the bare two-color-clock cycle.
        bus.bus.agnus.hpos = 0x003;
        let _ = bus.read_word(SLOW_RAM_BASE as u32);
        let (slow_cck, _) = bus.bus.take_slice_bus_advance();
        assert!(
            slow_cck > 2,
            "slow RAM should stall on a busy chip-bus slot, got {slow_cck} cck"
        );

        // Fast RAM: off the chip bus, so the same access does not stall -- just
        // the 68000's two-color-clock bus cycle.
        bus.bus.agnus.hpos = 0x003;
        let _ = bus.read_word(FAST_RAM_BASE as u32);
        let (fast_cck, _) = bus.bus.take_slice_bus_advance();
        assert_eq!(fast_cck, 2, "fast RAM access is uncontended");
    }

    // Program fragment shared by the icache tests: enable the icache via
    // MOVEC, execute the NOP at $106 (caching it), patch $106 to
    // ADDQ.L #1,D2, then jump back to $106.
    //   $100: 7001            moveq #1,d0          (CACR EI)
    //   $102: 4E7B 0002       movec d0,cacr
    //   $106: 4E71            nop                  (patch target)
    //   $108: 31FC 5282 0106  move.w #$5282,($106).w   (addq.l #1,d2)
    const ICACHE_SMC_PROLOGUE: [u16; 7] = [0x7001, 0x4E7B, 0x0002, 0x4E71, 0x31FC, 0x5282, 0x0106];

    #[test]
    fn timing_cache_case_requires_every_instruction_fetch_to_hit() {
        let mut icache = crate::cache::CpuCache::default();
        icache.enabled = true;
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: Some(Box::new(icache)),
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };

        // Warm the opcode longword and a separate extension longword.
        let _ = bus.read_immediate_word(0x100);
        let _ = bus.read_immediate_word(0x108);

        bus.begin_instruction_fetches();
        let _ = bus.read_immediate_word(0x100);
        let _ = bus.read_immediate_word(0x108);
        assert!(
            bus.instruction_fetches_were_cached(),
            "all-resident instruction stream must select Cache Case"
        );

        bus.begin_instruction_fetches();
        let _ = bus.read_immediate_word(0x100);
        let _ = bus.read_immediate_word(0x110);
        assert!(
            !bus.instruction_fetches_were_cached(),
            "an extension-word miss must select Worst Case even after an opcode hit"
        );
    }

    #[test]
    fn unimplemented_policy_sets_the_68040_and_68060_trap_gates() -> Result<()> {
        use crate::config::UnimplementedPolicy::{Native, Trap};
        for (model, fpu) in [
            (CpuModel::M68040, true),
            (CpuModel::M68040, false),
            (CpuModel::M68EC040, false),
            (CpuModel::M68060, true),
            (CpuModel::M68030, false),
        ] {
            let machine = build(test_bus_with_pc(0x100), model, fpu, 2, Trap, false)?;
            assert!(!machine.cpu.emulate_unimplemented_040, "{model:?} trap");
            assert!(!machine.cpu.emulate_unimplemented_060, "{model:?} trap");
            let machine = build(test_bus_with_pc(0x100), model, fpu, 2, Native, false)?;
            assert!(machine.cpu.emulate_unimplemented_040, "{model:?} native");
            assert!(machine.cpu.emulate_unimplemented_060, "{model:?} native");
        }
        Ok(())
    }

    #[test]
    fn a_68040_wait_skip_requires_a_settled_pipeline() -> Result<()> {
        let mut machine = M68kMachine::new(test_bus_with_pc(0x100), CpuModel::M68040, true)?;
        // FADD.S (A0),FP0 leaves the FPU busy. Give it time to finish,
        // then take a DBRA whose next iteration has a four-clock minimum.
        let mut program = vec![0xf210, 0x4422];
        program.extend([0x4e71; 16]);
        program.extend([0x51c8, 0xfffe]);
        write_program(machine.bus_mut(), 0x100, &program);
        machine.cpu.set_a(0, 0x300);
        machine.cpu.set_d(0, 1);
        machine.step_slice(1)?;
        assert_eq!(machine.pc(), 0x104);
        assert!(machine.wait_fingerprint()?.is_none());
        machine.step_slice(16)?;
        assert!(machine.wait_fingerprint()?.is_some());
        machine.step_slice(1)?;
        assert_eq!(machine.pc(), 0x124);
        assert!(machine.wait_fingerprint()?.is_none());
        Ok(())
    }

    #[test]
    fn a_68040_takes_the_fpsp_traps_only_under_the_trap_policy() -> Result<()> {
        use crate::config::UnimplementedPolicy::{Native, Trap};
        // $100: FSIN.X FP0,FP1 - an instruction the 68040 FPU leaves to
        // 68040.library. $200 (Line-F handler): FSAVE -(A7).
        let boot = |policy| -> Result<M68kMachine> {
            let mut machine = build(
                test_bus_with_pc(0x100),
                CpuModel::M68040,
                true,
                2,
                policy,
                false,
            )?;
            write_program(machine.bus_mut(), 0x100, &[0xF200, 0x008E, 0x4E71]);
            write_program(machine.bus_mut(), 0x2C, &[0x0000, 0x0200]);
            write_program(machine.bus_mut(), 0x200, &[0xF327, 0x4E71]);
            Ok(machine)
        };

        // Trap: the Line-F vector with the format $2 frame stacking the
        // next instruction, and the unimplemented-instruction state frame
        // ($4130, $34 bytes) from the handler's FSAVE.
        let mut machine = boot(Trap)?;
        let sp = machine.a(7);
        let _ = machine.step_slice(1)?;
        assert_eq!(machine.pc(), 0x200);
        assert_eq!(machine.a(7), sp - 12);
        let frame = machine.debug_read_memory(machine.a(7), 8);
        assert_eq!(&frame[2..8], [0x00, 0x00, 0x01, 0x04, 0x20, 0x2C]);
        let _ = machine.step_slice(1)?;
        assert_eq!(machine.a(7), sp - 12 - 0x34);
        let state = machine.debug_read_memory(machine.a(7), 0x34);
        assert_eq!(&state[..4], [0x41, 0x30, 0x00, 0x00]);
        assert_eq!(&state[0x10..0x12], [0x00, 0x8E], "CMDREG1B");

        // Native: the instruction executes.
        let mut machine = boot(Native)?;
        let _ = machine.step_slice(1)?;
        assert_eq!(machine.pc(), 0x104);
        assert_eq!(machine.a(7), sp);
        Ok(())
    }

    #[test]
    fn icache_serves_stale_opcode_until_cacr_clear() -> Result<()> {
        // Authentic 68020 behaviour: the icache does not snoop writes, so
        // self-modifying code executes the stale cached opcode until the
        // cache is cleared through CACR.
        let mut program = ICACHE_SMC_PROLOGUE.to_vec();
        program.extend_from_slice(&[0x4EF8, 0x0106]); // $10E: jmp ($106).w
        let mut machine = M68kMachine::new(
            test_bus(reset_rom(0x0007_FFFE, 0x0000_0100)),
            CpuModel::M68EC020,
            false,
        )?;
        machine.set_cache_emulation(true, false);
        write_program(machine.bus_mut(), 0x100, &program);

        // moveq, movec, nop, move.w (patch), jmp, then the instruction at
        // $106 again: a cache hit, so still the stale NOP.
        let slice = machine.step_slice(6)?;
        assert_eq!(slice.instructions, 6);
        assert_eq!(
            machine.d(2),
            0,
            "stale cached NOP must execute, not the patch"
        );

        // Without the cache model the same sequence executes the patched
        // ADDQ on the revisit.
        let mut machine = M68kMachine::new(
            test_bus(reset_rom(0x0007_FFFE, 0x0000_0100)),
            CpuModel::M68EC020,
            false,
        )?;
        write_program(machine.bus_mut(), 0x100, &program);
        let _ = machine.step_slice(6)?;
        assert_eq!(machine.d(2), 1, "without icache the patched opcode runs");
        Ok(())
    }

    #[test]
    fn cacr_clear_strobe_flushes_icache_for_patched_code() -> Result<()> {
        let mut program = ICACHE_SMC_PROLOGUE.to_vec();
        program.extend_from_slice(&[
            0x7009, // $10E: moveq #9,d0   (CACR EI|CI: clear cache, keep enabled)
            0x4E7B, 0x0002, // $110: movec d0,cacr
            0x4EF8, 0x0106, // $114: jmp ($106).w
        ]);
        let mut machine = M68kMachine::new(
            test_bus(reset_rom(0x0007_FFFE, 0x0000_0100)),
            CpuModel::M68EC020,
            false,
        )?;
        machine.set_cache_emulation(true, false);
        write_program(machine.bus_mut(), 0x100, &program);

        // moveq, movec, nop, patch, moveq, movec (CI), jmp, then the
        // patched ADDQ really executes because the cache was cleared.
        let slice = machine.step_slice(8)?;
        assert_eq!(slice.instructions, 8);
        assert_eq!(machine.d(2), 1, "CACR CI must flush the stale entry");
        Ok(())
    }

    #[test]
    fn icache_68040_enabled_by_ie_and_flushed_by_cinv() -> Result<()> {
        // The 68040 CACR enables the instruction cache through IE (bit 15),
        // and CINV/CPUSH - not a CACR strobe - invalidates it. Self-modifying
        // code therefore runs the stale cached opcode until a CINV.
        //
        //   $100: 203C 0000 8000  move.l #$8000,d0        (CACR.IE)
        //   $106: 4E7B 0002        movec d0,cacr           (icache on)
        //   $10A: 4E71             nop                     (cached on first run)
        //   $10C: 31FC 5282 010A   move.w #$5282,($10A).w  (patch -> addq.l #1,d2)
        //   $112: F498             cinva (instruction)     (clear icache)  [B only]
        //   ...:  4EF8 010A        jmp ($10A).w
        let prologue: [u16; 9] = [
            0x203C, 0x0000, 0x8000, 0x4E7B, 0x0002, 0x4E71, 0x31FC, 0x5282, 0x010A,
        ];

        // A: no CINV. The patched write does not snoop the icache, so the
        // revisit hits the stale NOP and d2 stays 0.
        let mut program_a = prologue.to_vec();
        program_a.extend_from_slice(&[0x4EF8, 0x010A]); // jmp ($10A).w
        let mut machine = M68kMachine::new(
            test_bus(reset_rom(0x0007_FFFE, 0x0000_0100)),
            CpuModel::M68040,
            false,
        )?;
        machine.set_cache_emulation(true, false);
        write_program(machine.bus_mut(), 0x100, &program_a);
        let slice = machine.step_slice(6)?;
        assert_eq!(slice.instructions, 6);
        assert_eq!(machine.d(2), 0, "stale cached NOP must run without a CINV");

        // B: CINVA before the jump flushes the icache, so the revisit misses
        // and refetches the patched ADDQ.
        let mut program_b = prologue.to_vec();
        program_b.extend_from_slice(&[0xF498, 0x4EF8, 0x010A]); // cinva (instr); jmp
        let mut machine = M68kMachine::new(
            test_bus(reset_rom(0x0007_FFFE, 0x0000_0100)),
            CpuModel::M68040,
            false,
        )?;
        machine.set_cache_emulation(true, false);
        write_program(machine.bus_mut(), 0x100, &program_b);
        let slice = machine.step_slice(7)?;
        assert_eq!(slice.instructions, 7);
        assert_eq!(machine.d(2), 1, "CINVA must flush the stale icache entry");
        Ok(())
    }

    #[test]
    fn failed_cas_rereads_ram_and_updates_the_matching_cache_line() -> Result<()> {
        for (model, enable) in [
            (CpuModel::M68030, m68k::CACR_ED),
            (CpuModel::M68040, m68k::CACR_040_DE),
        ] {
            // CAS.L D0,D1,(A0). D0 and the cached copy both start at zero.
            let mut machine = machine_with_program_model(0x100, &[0x0ed0, 0x0040], model)?;
            machine.bus_mut().mem.fit_mb_ram(1024 * 1024);
            let addr = machine.bus_mut().mem.mb_ram_base() as u32;
            machine.set_cache_emulation(false, true);
            machine.cpu.cacr = enable;
            machine.apply_cacr_updates();
            machine.cpu.set_a(0, addr);
            assert_eq!(machine.bus.read_long(addr), 0);
            assert_eq!(machine.bus.read_long(addr + 4), 0);
            machine.bus_mut().mem.mb_ram[..4].copy_from_slice(&42u32.to_be_bytes());
            machine.step_slice(1)?;
            assert_eq!(machine.d(0), 42);
            let cached = |off| {
                machine
                    .bus
                    .cache_read(addr + off, 4, CpuBusAccessKind::Read)
            };
            if model == CpuModel::M68030 {
                assert_eq!(cached(0), Some(42));
                assert_eq!(cached(4), Some(0));
            } else {
                assert_eq!(cached(0), None);
                assert_eq!(cached(4), None);
            }
        }
        Ok(())
    }

    #[test]
    fn cpu_040_caches_are_4kb() {
        // The 040 installs the larger 4 KB (1024-longword) caches; the 020/030
        // get the 256-byte (64) ones.
        assert_eq!(
            cache_lines_for_cpu_type(CpuType::M68LC040),
            crate::cache::LINES_040
        );
        assert_eq!(
            cache_lines_for_cpu_type(CpuType::M68020),
            crate::cache::LINES_020
        );
    }

    #[test]
    fn icache_removes_chip_bus_fetch_traffic_in_loops() -> Result<()> {
        // moveq #1,d0 / movec d0,cacr / moveq #10,d1 /
        // loop: nop / dbra d1,loop  -- all in chip RAM.
        let program: [u16; 8] = [
            0x7001, 0x4E7B, 0x0002, 0x720A, 0x4E71, 0x51C9, 0xFFFC, 0x4E71,
        ];
        let steps = 3 + 2 * 11;
        let run = |icache: bool| -> Result<u32> {
            // Run at the 68EC020's native ~14 MHz (4 CPU clocks per cck): with
            // the accurate 3-clock 020 chip-bus cycle a word fetch is one cck,
            // which still bus-bounds the tiny in-loop instructions, so dropping
            // those fetches to the cache cuts bus traffic. (At the stock 2-clock
            // ratio the 1.5-cck fetch already fits inside the instruction time,
            // so cached and uncached totals match and there is nothing to cut.)
            let mut machine = build(
                test_bus(reset_rom(0x0007_FFFE, 0x0000_0100)),
                CpuModel::M68EC020,
                false,
                4,
                Default::default(),
                false,
            )?;
            machine.set_cache_emulation(icache, false);
            write_program(machine.bus_mut(), 0x100, &program);
            let mut bus_cck = 0u32;
            let mut instructions = 0usize;
            while instructions < steps {
                let slice = machine.step_slice(steps - instructions)?;
                assert!(slice.instructions > 0);
                instructions += slice.instructions;
                bus_cck += slice.bus_advanced_cck;
            }
            Ok(bus_cck)
        };
        let without = run(false)?;
        let with = run(true)?;
        assert!(
            with < without,
            "icache hits must stop competing for the chip bus: {with} >= {without} cck"
        );
        Ok(())
    }

    #[test]
    fn dcache_caches_expansion_ram_but_not_chip_ram() {
        let mut dcache = crate::cache::CpuCache::default();
        dcache.enabled = true;
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: Some(Box::new(dcache)),
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };
        bus.bus.set_cpu_bus_arbitration_enabled(true);
        let fast = FAST_RAM_BASE as u32 + 0x40;
        bus.write_long(fast, 0xCAFE_F00D);
        let _ = bus.bus.take_slice_bus_advance();

        // First read misses and is billed; the refill peeks memory.
        assert_eq!(bus.read_long(fast), 0xCAFE_F00D);
        let (miss_cck, _) = bus.bus.take_slice_bus_advance();
        assert!(miss_cck > 0);

        // Second read is a hit: no bus time at all.
        assert_eq!(bus.read_long(fast), 0xCAFE_F00D);
        let (hit_cck, _) = bus.bus.take_slice_bus_advance();
        assert_eq!(hit_cck, 0, "dcache hit must cost no bus cycles");

        // A write invalidates (write-through), so the next read re-bills
        // and sees the new value.
        bus.write_long(fast, 0x0BAD_C0DE);
        let _ = bus.bus.take_slice_bus_advance();
        assert_eq!(bus.read_long(fast), 0x0BAD_C0DE);
        let (refill_cck, _) = bus.bus.take_slice_bus_advance();
        assert!(refill_cck > 0);

        // Chip RAM is cache-inhibited for data: two reads, two bills.
        bus.write_long(0x3000, 0x1234_5678);
        let _ = bus.bus.take_slice_bus_advance();
        assert_eq!(bus.read_long(0x3000), 0x1234_5678);
        let (first, _) = bus.bus.take_slice_bus_advance();
        assert_eq!(bus.read_long(0x3000), 0x1234_5678);
        let (second, _) = bus.bus.take_slice_bus_advance();
        assert!(first > 0 && second > 0, "chip RAM data reads stay uncached");
    }

    #[test]
    fn device_tick_dma_invalidates_dcache_at_coherent_flush() {
        // The copperhf board completes reads asynchronously: the payload is
        // DMA'd into the caller's buffer by the board's tick(), not by the
        // doorbell access itself, so the synchronous device-access path's
        // dcache drop never sees it. This pins the tick-path counterpart:
        // the drain sets Bus::devices_wrote_memory, and
        // flush_timed_devices_dcache_coherent drops the modelled data cache
        // so the DMA'd bytes read back fresh (the 68040+PFS3 corruption).
        let mut dcache = crate::cache::CpuCache::default();
        dcache.enabled = true;
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: Some(Box::new(dcache)),
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };
        bus.bus.set_cpu_bus_arbitration_enabled(true);

        // A tiny flat disk image (no DOS/RDSK signature, so every LBA is a
        // direct file offset), filled with the i % 251 pattern.
        let path =
            std::env::temp_dir().join(format!("copperline-cpu-dcache-dma-{}", std::process::id()));
        let bytes: Vec<u8> = (0..16 * 512).map(|i| (i % 251) as u8).collect();
        std::io::Write::write_all(&mut std::fs::File::create(&path).unwrap(), &bytes).unwrap();
        let image = crate::harddrive::HardDriveImage::open(
            &path,
            "CHF0",
            "copperhf",
            None,
            0,
            crate::diskimage::FileSystem::OFS,
        )
        .unwrap();
        let mut board = crate::copperhf::CopperhfBoard::new();
        board.attach_unit(0, image);
        bus.bus
            .devices
            .push(crate::zorro_device::BoardDevice::Copperhf(board));

        // CMD_READ of sector 0 into a fast-RAM buffer (dcache-cacheable).
        // The IOStdReq itself lives in chip RAM like the copperhf tests'.
        let req = 0x1000u32;
        let buf = FAST_RAM_BASE as u32 + 0x400;
        let hdr = &mut bus.bus.mem.chip_ram;
        hdr[req as usize + 24..][..4].copy_from_slice(&0u32.to_be_bytes()); // io_Unit
        hdr[req as usize + 28..][..2].copy_from_slice(&2u16.to_be_bytes()); // CMD_READ
        hdr[req as usize + 36..][..4].copy_from_slice(&512u32.to_be_bytes()); // io_Length
        hdr[req as usize + 40..][..4].copy_from_slice(&buf.to_be_bytes()); // io_Data
        hdr[req as usize + 44..][..4].copy_from_slice(&0u32.to_be_bytes()); // io_Offset
        {
            let mut host = crate::zorro_device::DeviceHost::for_slot(&mut bus.bus.mem, 0);
            crate::zorro_device::ZorroDevice::write(
                &mut bus.bus.devices[0],
                0x4020, // CHF_DOORBELL
                4,
                req,
                &mut host,
            );
        }

        // Prime the data cache over the buffer while the read is in flight:
        // the buffer still holds zeros, and the fill makes the line stale
        // the moment the drain lands.
        assert_eq!(bus.read_long(buf), 0);

        // Tick until the drain DMAs the sector in (peek bypasses the cache).
        let expected = u32::from_be_bytes([0, 1, 2, 3]);
        let mut drained = false;
        for _ in 0..2000 {
            bus.bus.advance_devices(16);
            if bus.peek_long(buf) == expected {
                drained = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drained, "copperhf never drained the completed read");

        // Instruction-boundary path: the coherent flush consumes the latch
        // and drops the cache, so the boundary's first read is fresh --
        // exactly what a 68040 guest waiting on the INT2 reply needs (the
        // corruption this fixes was PFS3 reading stale file data here).
        bus.flush_timed_devices_dcache_coherent();
        assert_eq!(
            bus.read_long(buf),
            expected,
            "coherent flush must drop the dcache so the DMA'd data is seen"
        );

        // Read-hit path: a second read (sector 1) drains while the buffer's
        // line sits freshly cached, and NO boundary flush runs -- the read
        // itself must consume the latch (the JIT batch path can flush timed
        // devices mid-batch, so a polling driver reads without ever passing
        // an instruction boundary).
        let hdr = &mut bus.bus.mem.chip_ram;
        hdr[req as usize + 44..][..4].copy_from_slice(&512u32.to_be_bytes()); // io_Offset
        {
            let mut host = crate::zorro_device::DeviceHost::for_slot(&mut bus.bus.mem, 0);
            crate::zorro_device::ZorroDevice::write(
                &mut bus.bus.devices[0],
                0x4020, // CHF_DOORBELL
                4,
                req,
                &mut host,
            );
        }
        let expected2 = u32::from_be_bytes([10, 11, 12, 13]); // 512..515 % 251
        let mut drained = false;
        for _ in 0..2000 {
            bus.bus.advance_devices(16);
            if bus.peek_long(buf) == expected2 {
                drained = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(drained, "copperhf never drained the second read");
        assert_eq!(
            bus.read_long(buf),
            expected2,
            "a data read must consume the DMA latch itself (JIT mid-batch case)"
        );

        // Precision: idle ticks (no DMA in flight) must not latch a write --
        // a board merely borrowing memory on its tick would otherwise clear
        // the data cache every tick and disable it in practice.
        bus.bus.advance_devices(64);
        assert!(
            !bus.bus.take_devices_wrote_memory(),
            "idle device ticks must not latch a DMA write"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn rom_writes_are_ignored() {
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };
        let before = bus.read_long(ROM_BASE as u32);
        bus.write_long(ROM_BASE as u32, 0xDEAD_BEEF);
        assert_eq!(bus.read_long(ROM_BASE as u32), before);
    }

    #[test]
    fn unmapped_cpu_reads_float_to_chip_data_bus() {
        // An unmapped CPU read does not return a fixed all-ones pattern; it
        // floats to the last value the Agnus-arbitrated chip data bus carried
        // (display/audio DMA), exactly as on real hardware. Returning a constant
        // can close pathological pointer-chase loops (a program walking a
        // corrupted list off into unmapped space) that terminate on real silicon
        // because the floating value keeps changing.
        let mut bus = CpuBus {
            bus: test_bus(reset_rom(0, 0)),
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        };
        // $F00000 with no extended ROM fitted is genuinely undecoded (the
        // chip-register space at $C00000-$DFFFFF is not: Gary mirrors the
        // custom registers there, see custom_reg_page_offset).
        let addr = 0x00F0_0000;
        // A write into unmapped space still drives the bus: the following
        // undriven read floats to the last word of the transfer.
        bus.write_long(addr, 0x1234_5678);
        assert_eq!(bus.read_long(addr), 0x5678_5678);
        // Any latched value is what undriven reads float to; a 68000 byte
        // read takes the high data-bus byte at even addresses and the low
        // byte at odd.
        bus.bus.data_bus = 0xA53C;
        assert_eq!(bus.read_byte(addr), 0xA5);
        assert_eq!(bus.read_byte(addr + 1), 0x3C);
        assert_eq!(bus.read_word(addr), 0xA53C);
        assert_eq!(bus.read_long(addr), 0xA53C_A53C);
    }

    #[test]
    fn ipl_poll_applies_a_due_cia_input_without_advancing_time() {
        let mut bus = test_bus(reset_rom(0, 0));
        bus.irq_latency_setting = 6;
        bus.paula.intena = INT_MASTER | INT_PORTS;
        bus.cia_a.write(REG_TALO, 0);
        bus.cia_a.write(REG_TAHI, 0);
        bus.cia_a.write(REG_ICR, 0x81);
        bus.cia_a.write(REG_CRA, 0x09);
        bus.advance_devices(20);
        bus.set_cpu_bus_arbitration_enabled(true);
        bus.sync_cpu_internal_clocks(2);
        assert_eq!(bus.emulated_cck(), 21);
        assert_eq!(bus.paula.intreq & INT_PORTS, 0);
        assert!(bus.cia_irq_forwarding_due());

        let mut cpu = cpu_bus(bus);
        cpu.m68000_ipl_poll = true;
        cpu.sample_ipl();
        assert_eq!(cpu.bus.emulated_cck(), 21);
        assert_ne!(cpu.bus.paula.intreq & INT_PORTS, 0);
        assert_eq!(cpu.sampled_operand_irq_level, 2);
        assert_eq!(cpu.sampled_irq_level, 0);
        assert!(!cpu.bus.cia_irq_forwarding_due());
    }

    /// VERTB rises at the frame wrap even while the 68000 sits in a bus
    /// access that blitter-nasty DMA holds off across it. Paula drives the
    /// IPL pins from the wrap on, so the stalled instruction's poll, taken
    /// after the wait, sees the request and the exception follows that
    /// instruction. The deferred device batch raised VERTB only when it was
    /// next applied and counted the recognition deadline from there, which
    /// let one more instruction run first. Both forms of stalled instruction
    /// are covered: one that writes a custom register after the wait (the
    /// write applies the batch before the poll) and one that touches no
    /// device at all. Regression example: Vega's "Automa" (issue #1076),
    /// whose next blit setup was clobbered by its VERTB handler's blits.
    #[test]
    fn vertb_during_a_blitter_nasty_stall_follows_the_stalled_instruction() -> Result<()> {
        const CODE: u32 = 0x0001_0000;
        const HANDLER: u32 = 0x0001_0200;
        const SSP: u32 = 0x0007_FFFE;
        let setup: &[u16] = &[
            0x33fc, 0x8640, 0x00df, 0xf096, // MOVE.W #SET|BLTPRI|DMAEN|BLTEN,DMACON
            0x23fc, 0x0002, 0x0000, 0x00df, 0xf050, // MOVE.L #$20000,BLTAPT
            0x23fc, 0x0003, 0x0000, 0x00df, 0xf054, // MOVE.L #$30000,BLTDPT
            0x23fc, 0x09f0, 0x0000, 0x00df, 0xf040, // MOVE.L #A->D copy,BLTCON0/1
            0x23fc, 0xffff, 0xffff, 0x00df, 0xf044, // MOVE.L #-1,BLTAFWM/BLTALWM
            0x23fc, 0x0000, 0x0000, 0x00df, 0xf064, // MOVE.L #0,BLTAMOD/BLTDMOD
            0x33fc, 0x0400, 0x00df, 0xf058, // MOVE.W #16 lines x 64 words,BLTSIZE
        ];
        let stalled_forms: [(&str, &[u16]); 2] = [
            ("custom write", &[0x23fc, 0x0004, 0x0000, 0x00df, 0xf054]), // MOVE.L #$40000,BLTDPT
            ("register load", &[0x223c, 0x1234, 0x5678]),                // MOVE.L #$12345678,D1
        ];
        for (form, stalled) in stalled_forms {
            let mut program = setup.to_vec();
            program.extend_from_slice(stalled);
            let next = CODE + 2 * program.len() as u32;
            program.extend_from_slice(&[
                0x7401, // MOVEQ #1,D2: must not run before the handler
                0x60fe, // BRA.S *
            ]);

            let mut bus = test_bus_with_pc(CODE);
            bus.irq_latency_setting = 6;
            bus.set_cpu_bus_arbitration_enabled(true);
            write_program(&mut bus, CODE, &program);
            write_program(&mut bus, HANDLER, &[0x4e72, 0x2700]); // STOP #$2700
            set_autovector(&mut bus, 3, HANDLER);
            bus.paula.intena = INT_MASTER | INT_VERTB;
            let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
            machine.cpu.set_sr(0x2000);
            // Start the ~2,000-CCK blit a few lines before the wrap so the
            // instruction after BLTSIZE waits out the wrap on its fetch.
            let agnus = &mut machine.bus_mut().agnus;
            agnus.vpos = agnus.current_frame_lines() - 3;
            agnus.hpos = 0x21;

            let mut entered = false;
            for _ in 0..64 {
                machine.step_slice(1)?;
                if (HANDLER..=HANDLER + 4).contains(&machine.pc()) {
                    entered = true;
                    break;
                }
            }
            assert!(entered, "{form}: VERTB handler never ran");
            let beam = (machine.bus().agnus.vpos, machine.bus().emulated_frames());
            assert!(
                beam.0 < 20 && beam.1 == 1,
                "{form}: the stall should end early in the next frame, beam {beam:?}"
            );
            let frame = SSP - 6;
            let stacked_pc = read_chip_long(machine.bus(), frame + 2);
            assert_eq!(
                stacked_pc, next,
                "{form}: VERTB must follow the stalled instruction"
            );
            assert_eq!(machine.d(2), 0, "{form}: MOVEQ ran before the handler");
        }
        Ok(())
    }

    fn cpu_bus(bus: Bus) -> CpuBus {
        CpuBus {
            bus,
            address_mask: ADDRESS_MASK_24BIT,
            dbg_memw_addr: None,
            dbg_memw_hit: None,
            icache: None,
            dcache: None,
            dbg_irq_window: None,
            unmapped_read_continues_word: false,
            last_fetch_cache_hit: false,
            instruction_fetches_cached: false,
            sampled_irq_level: 0,
            sampled_operand_irq_level: 0,
            m68000_ipl_poll: false,
            ipl_latches_requests: false,
            ipl_sample_held: false,
            ipl_latched_level: 0,
            sr_ipl_mask: 7,
            diag_current_pc: 0,
            jit_enabled: false,
            cache_free_window: None,
            cache_free_regions: [None; MAX_FAST_MEM_REGIONS],
            window_offered: false,
            jit_window_bank: None,
            cacr_040_layout: false,
            jit_batch: None,
            jit_cache_exclusions_current: false,
            jit_bus_boundary: false,
            jit_local: JitLocalMap::default(),
            jit_data_port: None,
            wait_impure: 0,
            wait_reads: None,
        }
    }

    #[test]
    fn motherboard_iack_uses_rom_tail_vector_byte() {
        let mut bus = cpu_bus(test_bus_with_pc(0x100));
        for level in 1..=7 {
            assert_eq!(bus.interrupt_acknowledge(level), u32::from(24 + level));
        }
        // High data bits do not participate in the 68000 vector number.
        let offset = ROM_SIZE - 16 + 2 * 2;
        bus.bus.mem.rom[offset..offset + 2].copy_from_slice(&[0xab, 0x40]);
        assert_eq!(bus.interrupt_acknowledge(2), 0x40);
        bus.bus.mem.rom[offset..offset + 2].fill(0);
        assert_eq!(bus.interrupt_acknowledge(2), 0);
    }

    #[test]
    fn missing_rom_iack_word_dispatches_vector_zero() -> Result<()> {
        let mut bus = test_bus_with_pc(0x100);
        write_program(&mut bus, 0x100, &[0x4e72, 0x2000, 0x60fe]);
        write_program(&mut bus, 0x200, &[0x7007, 0x60fe]);
        write_chip_long(&mut bus, 0, 0x200);
        bus.mem.rom[ROM_SIZE - 12..ROM_SIZE - 10].fill(0);
        bus.paula.intena = INT_MASTER | INT_PORTS;
        bus.irq_latency_setting = 0;
        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.step_slice(1)?;
        machine.bus_mut().paula.intreq = INT_PORTS;
        machine.step_slice(20)?;
        assert_eq!(machine.d(0), 7);
        Ok(())
    }

    /// `getreg`/`putreg` as every AmigaOS clock probe writes them: the
    /// four-bit part answers at `base + reg * 4 + 3` and the read is masked
    /// to the nibble.
    fn clock_reg(bus: &mut CpuBus, reg: u32) -> u8 {
        bus.read_byte(RTC_BASE + reg * 4 + 3) & 0x0F
    }

    fn set_clock_reg(bus: &mut CpuBus, reg: u32, value: u8) {
        bus.write_byte(RTC_BASE + reg * 4 + 3, value);
    }

    /// An empty clock socket must not be talked into existing. Every OS probe
    /// asks the same question -- write a control nibble, read it back -- so a
    /// lane that floated to the last value on the data bus would eventually
    /// echo the write and hand the guest a clock, and a date, that the machine
    /// does not have (issue #235: KS1.3 `SetClock` printing `<unset>` instead
    /// of "Battery Backed up Clock not found", AROS inventing a past date).
    #[test]
    fn an_empty_clock_socket_never_reads_back_a_written_control_nibble() {
        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));
        bus.bus.set_rtc_present(false);

        // Whatever the bus last carried -- including the value about to be
        // written, which is the case that invented a clock.
        for float in [0x0000u16, 0x0404, 0x4444, 0xFFFF, 0xA53C] {
            for reg in 0x0u32..=0xF {
                for nibble in 0x0u8..=0xF {
                    bus.bus.data_bus = float;
                    set_clock_reg(&mut bus, reg, nibble);
                    bus.bus.data_bus = float;
                    assert_eq!(
                        clock_reg(&mut bus, reg),
                        0,
                        "reg {reg:#X} echoed {nibble:#X} with the bus at {float:#06X}"
                    );
                }
            }
        }
    }

    /// AROS `battclock.resource` init (arch/m68k-amiga), the probe from the
    /// issue, played out in full: it looks for an RF5C01A (control D reading
    /// 8 with control F reading 0) and an MSM6242B (control F reading 4),
    /// resetting the part and retrying once before giving up. With no clock
    /// fitted it must reach the end having found neither.
    #[test]
    fn the_aros_clock_probe_finds_nothing_in_an_empty_socket() {
        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));
        bus.bus.set_rtc_present(false);
        bus.bus.data_bus = 0x0404; // the float that used to fake an MSM6242B

        // "10 minutes or hours bit 3 set = not a clock" -- the early out.
        assert_eq!(clock_reg(&mut bus, 0x01) & 8, 0);
        assert_eq!(clock_reg(&mut bus, 0x03) & 8, 0);

        let mut found = false;
        for _ in 0..2 {
            if clock_reg(&mut bus, 0x0D) == 0x8 && clock_reg(&mut bus, 0x0F) == 0x0 {
                found = true; // RF5C01A
                break;
            }
            if clock_reg(&mut bus, 0x0F) == 0x4 {
                found = true; // MSM6242B
                break;
            }
            set_clock_reg(&mut bus, 0xE, 0);
            set_clock_reg(&mut bus, 0xD, 0);
            set_clock_reg(&mut bus, 0xD, 4); // set the IRQ flag...
            if clock_reg(&mut bus, 0xD) == 0 {
                // ...which an MSM6242B cannot hold, so reset it as one.
                set_clock_reg(&mut bus, 0xF, 7);
                set_clock_reg(&mut bus, 0xF, 4);
            } else {
                set_clock_reg(&mut bus, 0xF, 3);
                set_clock_reg(&mut bus, 0xF, 0);
                set_clock_reg(&mut bus, 0xD, 8);
            }
        }
        assert!(!found, "AROS found a clock in an empty socket");
    }

    /// The same probe against a fitted MSM6242 has to succeed, or the fix
    /// above would have cost the machine its clock: control F reads the
    /// 24-hour bit, which is the tell AROS matches on.
    #[test]
    fn the_aros_clock_probe_identifies_a_fitted_msm6242() {
        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));
        bus.bus.set_rtc_present(true);
        bus.bus.data_bus = 0xFFFF;

        assert_eq!(clock_reg(&mut bus, 0x01) & 8, 0);
        assert_eq!(clock_reg(&mut bus, 0x03) & 8, 0);
        assert_ne!(clock_reg(&mut bus, 0x0D), 0x8); // not an RF5C01A
        assert_eq!(clock_reg(&mut bus, 0x0F), 0x4); // an MSM6242B
    }

    /// The Ricoh branch of the same probe: an RP5C01 (the A3000/A4000
    /// part) answers with its power-on MODE, $8 (timer running, block 0),
    /// while the write-only RESET select reads zero -- exactly the pair
    /// AROS matches as an "RF5C01A" before ever considering an MSM6242.
    #[test]
    fn the_aros_clock_probe_identifies_a_fitted_rp5c01() {
        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));
        bus.bus.set_rtc_chip(crate::rtc::RtcChip::Rp5c01);
        bus.bus.set_rtc_present(true);
        bus.bus.data_bus = 0xFFFF;

        assert_eq!(clock_reg(&mut bus, 0x01) & 8, 0);
        assert_eq!(clock_reg(&mut bus, 0x03) & 8, 0);
        assert_eq!(clock_reg(&mut bus, 0x0D), 0x8); // an RF5C01A...
        assert_eq!(clock_reg(&mut bus, 0x0F), 0x0); // ...whose RESET reads 0
    }

    /// The register select is A2-A5, so A1 never reaches the decode: each
    /// register answers at both of its odd bytes, `+1` as well as the `+3`
    /// AmigaOS uses by convention. Writes take the same lanes, so a value
    /// poked at `+1` is readable at `+3` and vice versa.
    #[test]
    fn a1_is_not_decoded_so_both_odd_bytes_reach_the_same_register() {
        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));
        bus.bus.set_rtc_present(true);

        // Control E (register $E) is plain readable/writable storage.
        let plus_one = RTC_BASE + 0xE * 4 + 1;
        let plus_three = RTC_BASE + 0xE * 4 + 3;
        bus.write_byte(plus_three, 0x5);
        assert_eq!(bus.read_byte(plus_one) & 0x0F, 0x5);
        bus.write_byte(plus_one, 0xA);
        assert_eq!(bus.read_byte(plus_three) & 0x0F, 0xA);
    }

    /// The clock sits on the low byte lane only: the even lane is not wired
    /// to it and floats whether or not a chip is in the socket. AROS reads a
    /// *word* at $DC0010 to test whether the custom registers are mirrored
    /// into clock space, so the even lane has to keep floating. A byte write
    /// aimed at that lane reaches nothing.
    #[test]
    fn only_the_odd_byte_lane_reaches_the_clock() {
        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));
        bus.bus.set_rtc_present(false);
        bus.bus.data_bus = 0xA53C;

        assert_eq!(bus.read_byte(RTC_BASE + 0x34), 0xA5);
        assert_eq!(
            bus.read_byte(RTC_BASE + 0x37),
            crate::rtc::EMPTY_SOCKET_LANE
        );
        assert_eq!(
            bus.read_word(RTC_BASE + 0x36),
            0xA500 | u16::from(crate::rtc::EMPTY_SOCKET_LANE)
        );

        // A byte write to the even lane goes nowhere, so control E keeps the
        // value the odd lane put there.
        bus.bus.set_rtc_present(true);
        bus.write_byte(RTC_BASE + 0xE * 4 + 3, 0x6);
        bus.write_byte(RTC_BASE + 0xE * 4, 0x9);
        assert_eq!(bus.read_byte(RTC_BASE + 0xE * 4 + 3) & 0x0F, 0x6);
    }

    #[test]
    fn fast_ram_window_ends_without_aliasing() {
        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));
        let first = FAST_RAM_BASE as u32;
        let last = first + 64 * 1024 - 2;
        let outside = first + 64 * 1024;

        bus.write_word(first, 0x1111);
        bus.write_word(last, 0x2222);
        assert_eq!(bus.read_word(first), 0x1111);
        assert_eq!(bus.read_word(last), 0x2222);

        // The first word beyond this configured Zorro RAM board is
        // undecoded. In particular, it must not wrap onto either edge.
        bus.write_word(outside, 0x3333);
        assert_eq!(bus.read_word(first), 0x1111);
        assert_eq!(bus.read_word(last), 0x2222);
    }

    #[test]
    fn a500_rev6_512k_chip_and_trapdoor_layout_is_cpu_visible() {
        use crate::chipset::agnus::AgnusRevision;

        let mut machine_bus = test_bus(reset_rom(0, 0));
        machine_bus.mem.zorro = ZorroChain::default();
        machine_bus.mem.slow_ram.resize(512 * 1024, 0);
        machine_bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
        let mut bus = cpu_bus(machine_bus);

        // A Rev.6 board with an ECS 8372A has only the fitted 512 KiB
        // motherboard bank as chip RAM. With the trapdoor bank at $C00000,
        // JP2 feeds CPU A23 to the Agnus A19 input, so the CPU never
        // selects the second DRAM bank inside the chip window: the fitted
        // bank repeats at $080000, and A20 repeats it again at $100000.
        bus.write_word(0x0000_0000, 0x1111);
        bus.write_word(0x0007_FFFE, 0x2222);
        bus.write_word(0x0008_0000, 0x3333);
        assert_eq!(bus.read_word(0x0000_0000), 0x3333, "A19 chip image");
        assert_eq!(bus.read_word(0x0007_FFFE), 0x2222);
        bus.write_word(0x0010_0000, 0x4444);
        assert_eq!(bus.read_word(0x0000_0000), 0x4444, "A20 chip image");

        // The 512 KiB trapdoor expansion is separate slow RAM at
        // $C00000-$C7FFFF. The following address is the small-box custom-chip
        // mirror, not another image of the trapdoor RAM.
        bus.write_word(0x00C0_0000, 0x5555);
        bus.write_word(0x00C7_FFFE, 0x6666);
        bus.write_word(0x00C8_0000, 0x7777);
        assert_eq!(bus.read_word(0x00C0_0000), 0x5555);
        assert_eq!(bus.read_word(0x00C7_FFFE), 0x6666);
    }

    #[test]
    fn gary_mirrors_custom_registers_in_empty_ranger_space() {
        // On the small-box machines Gary's coarse decode answers custom
        // register accesses throughout the chip-register space wherever no
        // RAM claims the address. Kickstart's slow-RAM sizing relies on
        // this: at each 256K step it writes INTENA at $xxF09A and reads
        // INTENAR at $xxF01C, and treats the block as RAM until the mirror
        // answers with the bits it just cleared (KS 1.2 has no further
        // check, so without the mirror it sizes RAM into unmapped space
        // and dies with a yellow screen).
        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));

        // Set an INTENA bit through the canonical page, then run the KS
        // probe shape through the first mirror above the fixture's 64K of
        // slow RAM: the write must land in INTENA and the read must see it.
        bus.write_word(0x00DF_F09A, 0x8004);
        assert_eq!(bus.read_word(0x00CB_F01C), 0x0004, "mirror INTENAR read");
        bus.write_word(0x00CB_F09A, 0x3FFF);
        assert_eq!(bus.read_word(0x00DF_F01C), 0x0000, "mirror INTENA write");

        // The reserved $D8 pages and the $DE/$DF space below the canonical
        // page mirror the same registers.
        bus.write_word(0x00DB_F09A, 0x8004);
        assert_eq!(bus.read_word(0x00DE_F01C), 0x0004);
        bus.write_word(0x00DF_E09A, 0x3FFF);
        assert_eq!(bus.read_word(0x00DF_F01C), 0x0000);

        // Addresses backed by slow RAM stay RAM: the same probe offsets
        // inside the fixture's 64K round-trip as memory and leave INTENA
        // alone.
        bus.write_word(0x00C0_F09A, 0x8004);
        assert_eq!(bus.read_word(0x00C0_F09A), 0x8004);
        assert_eq!(bus.read_word(0x00DF_F01C), 0x0000);
    }

    #[test]
    fn gayle_and_fat_gary_drive_different_custom_selects() {
        for fat in [false, true] {
            let mut machine = test_bus(reset_rom(0, 0));
            if fat {
                machine.attach_gary(crate::gary::Gary::new());
            } else {
                machine.attach_gayle(crate::gayle::Gayle::new(0xd0));
            }
            let mut b = cpu_bus(machine);
            for base in [0xc10000, 0xcbf000, 0xcffe00, 0xdfc000, 0xdfd000, 0xdfe000] {
                b.write_word(0xdff09a, 0x3fff);
                b.write_word(base + 0x9a, 0x8004);
                assert_eq!(b.read_word(0xdff01c), if fat { 4 } else { 0 }, "{base:x}");
                b.bus.data_bus = 0xa53c;
                assert_eq!(b.read_word(base + 0x1c), if fat { 4 } else { 0xa53c });
            }
            for base in [0xd00000, 0xdf7000, 0xdf8000, 0xdfb000] {
                b.bus.data_bus = 0xa53c;
                assert_eq!(b.read_word(base + 0x1c), 0xa53c);
            }
        }
    }

    #[test]
    fn fat_gary_iena_gates_cpu_pins_and_preserves_paula_requests() {
        let mut machine = test_bus(reset_rom(0, 0));
        machine.attach_gary(crate::gary::Gary::new());
        let mut b = cpu_bus(machine);
        b.bus.paula.intena = INT_MASTER | INT_VERTB;
        b.bus.paula.intreq = INT_VERTB;
        for base in [0xdf8000, 0xdf9000, 0xdfa000, 0xdfb000] {
            b.write_word(base + 0x9a, 0);
            b.write_byte(base + 0x9b, 0xff);
            b.sample_ipl();
            assert_eq!(b.sampled_irq_level, 0);
            assert_eq!(b.bus.chipset_ipl(), 0);
            assert_eq!(b.bus.paula.intreq & INT_VERTB, INT_VERTB);
            b.write_byte(base + 0x9a, 0x80);
            b.sample_ipl();
            assert_eq!(b.sampled_irq_level, 3);
        }
    }

    #[test]
    fn fat_gary_iena_latch_answers_every_offset_of_its_four_pages() {
        // Gary has no A2-A11 pins, so the latch cannot be confined to the
        // $09A offset the specification names: any write cycle in
        // $DF8000-$DFBFFF loads it from D31.
        let mut machine = test_bus(reset_rom(0, 0));
        machine.attach_gary(crate::gary::Gary::new());
        let mut b = cpu_bus(machine);
        for addr in [0xdf8000, 0xdf8180, 0xdf9ffe, 0xdfa09a, 0xdfbffe] {
            b.write_word(addr, 0x7fff);
            assert!(b.bus.gary_interrupts_disabled(), "{addr:x}");
            b.write_word(addr, 0x8000);
            assert!(!b.bus.gary_interrupts_disabled(), "{addr:x}");
        }
        // A byte on the upper data strobe carries D31; one on the lower
        // strobe does not reach the latch.
        b.write_byte(0xdf8100, 0x7f);
        assert!(b.bus.gary_interrupts_disabled());
        b.write_byte(0xdf8101, 0x80);
        assert!(b.bus.gary_interrupts_disabled());
        b.write_byte(0xdf8100, 0x80);
        assert!(!b.bus.gary_interrupts_disabled());
        // The port is 16 bits wide: a long write is two cycles and the
        // second word decides.
        b.write_long(0xdf8100, 0x8000_0000);
        assert!(b.bus.gary_interrupts_disabled());
        b.write_long(0xdf8100, 0x0000_8000);
        assert!(!b.bus.gary_interrupts_disabled());
        // Neither the chip-register pages beside it nor the space below
        // belong to the latch.
        for addr in [0xdf7ffe, 0xdfc09a, 0xdff09a, 0xc0009a] {
            b.write_word(addr, 0);
            assert!(!b.bus.gary_interrupts_disabled(), "{addr:x}");
        }
    }

    #[test]
    fn custom_register_bank_repeats_every_512_bytes_of_a_selected_page() {
        // The chips receive RGA8-RGA1 only, whichever part selects them.
        for board in 0..3 {
            let mut machine = test_bus(reset_rom(0, 0));
            match board {
                1 => machine.attach_gayle(crate::gayle::Gayle::new(0xd0)),
                2 => machine.attach_gary(crate::gary::Gary::new()),
                _ => {}
            }
            let mut b = cpu_bus(machine);
            for alias in [0x200, 0x400, 0xa00, 0xe00] {
                b.write_word(0xdff09a, 0x3fff);
                b.write_word(0xdff09a + alias, 0x8004);
                assert_eq!(b.read_word(0xdff01c), 4, "board {board} +{alias:x}");
                assert_eq!(b.read_word(0xdff01c + alias), 4, "board {board} +{alias:x}");
            }
        }
    }

    #[test]
    fn gayle_overlay_spans_bank_zero_and_drops_at_the_first_cia_a_write() {
        let mut machine = test_bus(reset_rom(0, 0));
        machine.attach_gayle(crate::gayle::Gayle::new(0xd0));
        machine.mem.overlay = true;
        machine.mem.chip_ram.resize(2 << 20, 0);
        machine.mem.rom = vec![0; 512 * 1024];
        machine.mem.rom[..2].copy_from_slice(&[0x11, 0x22]);
        let mut b = cpu_bus(machine);
        // Gayle selects the ROM for all of $000000-$1FFFFF under OVL.
        for addr in [0x000000, 0x080000, 0x100000, 0x180000] {
            b.write_word(addr, 0xaa55);
            assert_eq!(b.read_word(addr), 0x1122, "{addr:x}");
        }
        // The latch is internal: CIA-B cannot touch it, and CIA-A clears
        // it by being written at all, whatever the register and whatever
        // PA0 then drives.
        b.write_byte(0xbfd200, 0xff);
        assert!(b.bus.mem.overlay);
        b.write_byte(0xbfe301, 0x00);
        assert!(!b.bus.mem.overlay);
        assert_eq!(b.read_word(0x080000), 0);
        // Nothing but reset sets it again.
        b.write_byte(0xbfe201, 0x00);
        b.write_byte(0xbfe001, 0x01);
        assert!(!b.bus.mem.overlay);
    }

    #[test]
    fn gary_selects_the_cias_by_a12_and_a13_throughout_the_vpa_range() {
        const DDRB: u32 = 0x300;
        let mut b = cpu_bus(test_bus(reset_rom(0, 0)));
        // A12 low alone: CIA-A, at any address of $A00000-$BFFFFF.
        b.write_byte(0xa0e001 + DDRB, 0x5a);
        assert_eq!(b.read_byte(0xbfe001 + DDRB), 0x5a);
        assert_eq!(b.read_byte(0xb36001 + DDRB), 0x5a);
        // A13 low alone: CIA-B.
        b.write_byte(0xa0d000 + DDRB, 0xc3);
        assert_eq!(b.read_byte(0xbfd000 + DDRB), 0xc3);
        assert_eq!(b.read_byte(0xb25000 + DDRB), 0xc3);
        assert_eq!(b.read_byte(0xbfe001 + DDRB), 0x5a);
        // Both low: one cycle reaches both chips, each on its own byte.
        b.write_word(0xbfc000 + DDRB, 0x1234);
        assert_eq!(b.read_byte(0xbfd000 + DDRB), 0x12);
        assert_eq!(b.read_byte(0xbfe001 + DDRB), 0x34);
        assert_eq!(b.read_word(0xa0c000 + DDRB), 0x1234);
        assert_eq!(b.read_byte(0xbfc000 + DDRB), 0x12);
        assert_eq!(b.read_byte(0xbfc001 + DDRB), 0x34);
        // Both high: neither chip is selected and the bus floats.
        b.bus.data_bus = 0xa53c;
        assert_eq!(b.read_word(0xbff000 + DDRB), 0xa53c);
        b.write_word(0xbff000 + DDRB, 0xffff);
        assert_eq!(b.read_byte(0xbfd000 + DDRB), 0x12);
        assert_eq!(b.read_byte(0xbfe001 + DDRB), 0x34);
    }

    #[test]
    fn gary_cia_cycles_keep_each_chip_on_its_own_data_lane() {
        const DDRB: u32 = 0x300;
        const ICR: u32 = 0xd00;
        let mut b = cpu_bus(test_bus(reset_rom(0, 0)));
        b.write_byte(0xbfd000 + DDRB, 0x12);
        b.write_byte(0xbfe001 + DDRB, 0x34);
        // CIA-A drives D7-D0 only. Where it alone is selected the upper
        // lane floats, at $BFE000 as at any other address with A12 low.
        for page in [0xa0e000, 0xbfe000] {
            b.bus.data_bus = 0xa55a;
            assert_eq!(b.read_byte(page + DDRB), 0xa5, "{page:x}");
            assert_eq!(b.read_byte(page + DDRB + 1), 0x34, "{page:x}");
            b.bus.data_bus = 0xa55a;
            assert_eq!(b.read_word(page + DDRB), 0xa534, "{page:x}");
        }
        // CIA-B drives D15-D8 only.
        for page in [0xa0d000, 0xbfd000] {
            b.bus.data_bus = 0xa55a;
            assert_eq!(b.read_byte(page + DDRB + 1), 0x5a, "{page:x}");
            assert_eq!(b.read_byte(page + DDRB), 0x12, "{page:x}");
            b.bus.data_bus = 0xa55a;
            assert_eq!(b.read_word(page + DDRB), 0x125a, "{page:x}");
        }
        // A byte read of the lane a chip does not drive is not a read of
        // that chip: its interrupt flags survive.
        b.bus.cia_a.assert_flag();
        b.bus.cia_b.assert_flag();
        let pending = (b.bus.cia_a.debug_icr_data(), b.bus.cia_b.debug_icr_data());
        assert_ne!(pending, (0, 0));
        b.read_byte(0xa0e000 + ICR);
        b.read_byte(0xa0d001 + ICR);
        b.read_byte(0xa0f000 + ICR);
        b.read_byte(0xa0f001 + ICR);
        assert_eq!(
            (b.bus.cia_a.debug_icr_data(), b.bus.cia_b.debug_icr_data()),
            pending
        );
        // With both selected a byte read still reaches one chip only.
        b.read_byte(0xa0c001 + ICR);
        assert_eq!(b.bus.cia_a.debug_icr_data(), 0);
        assert_eq!(b.bus.cia_b.debug_icr_data(), pending.1);
        b.read_byte(0xa0c000 + ICR);
        assert_eq!(b.bus.cia_b.debug_icr_data(), 0);
        // A byte write is on both halves of the data bus, so every
        // selected chip latches it whichever strobe carried it.
        b.write_byte(0xa0e000 + DDRB, 0x56);
        assert_eq!(b.read_byte(0xbfe001 + DDRB), 0x56);
        b.write_byte(0xa0c001 + DDRB, 0x78);
        assert_eq!(b.read_word(0xa0c000 + DDRB), 0x7878);
    }

    #[test]
    fn gary_long_cia_access_is_two_word_cycles() {
        const DDRB: u32 = 0x300;
        let mut b = cpu_bus(test_bus(reset_rom(0, 0)));
        b.write_word(0xa0c000 + DDRB, 0x1234);
        assert_eq!(b.read_long(0xa0c000 + DDRB), 0x1234_1234);
        // The second word cycle is the one whose data stays in the
        // registers.
        b.write_long(0xa0c000 + DDRB, 0x1122_3344);
        assert_eq!(b.read_word(0xa0c000 + DDRB), 0x3344);
        // Each cycle selects a register from its own address: the first
        // word of this long is DDRB's, the second timer A's.
        b.write_long(0xa0c0fe + DDRB, 0x5566_7788);
        assert_eq!(b.read_word(0xa0c000 + DDRB), 0x5566);
    }

    #[test]
    fn gary_vpa_cycle_runs_whether_or_not_a_cia_is_selected() {
        // /VPA depends on A23-A21 alone, so an address with A12 and A13
        // both high costs the same E-clock cycle as one that selects a
        // chip. Start every access at the same E phase.
        let cost = |addr: u32, size: usize, write: bool| {
            let mut b = cpu_bus(test_bus(reset_rom(0, 0)));
            b.bus.set_cpu_bus_arbitration_enabled(true);
            b.bus.advance_chipset(0x40);
            let before = b.bus.emulated_cck();
            match (write, size) {
                (false, 1) => {
                    b.read_byte(addr);
                }
                (false, _) => {
                    b.read_word(addr);
                }
                (true, 1) => b.write_byte(addr, 0),
                (true, _) => b.write_word(addr, 0),
            }
            b.bus.emulated_cck() - before
        };
        for write in [false, true] {
            assert_eq!(cost(0xbff301, 1, write), cost(0xbfe301, 1, write));
            assert_eq!(cost(0xa03300, 2, write), cost(0xbfd300, 2, write));
        }
        // Space outside the range is an ordinary cycle, and shorter.
        assert!(cost(0x9ff301, 1, false) < cost(0xbff301, 1, false));
    }

    #[test]
    fn gayle_and_fat_gary_select_the_cias_in_their_two_pages_only() {
        const DDRB: u32 = 0x300;
        for fat in [false, true] {
            let mut machine = test_bus(reset_rom(0, 0));
            if fat {
                machine.attach_gary(crate::gary::Gary::new());
            } else {
                machine.attach_gayle(crate::gayle::Gayle::new(0xd0));
            }
            let mut b = cpu_bus(machine);
            b.write_byte(0xbfe001 + DDRB, 0x5a);
            for addr in [0xa0e001, 0xbf6001, 0xbfc001] {
                b.write_byte(addr + DDRB, 0xff);
                assert_eq!(b.read_byte(0xbfe001 + DDRB), 0x5a, "{addr:x}");
                b.bus.data_bus = 0xa53c;
                assert_eq!(b.read_byte(addr + DDRB), 0x3c, "{addr:x}");
            }
        }
    }

    #[test]
    fn gary_and_gayle_mirror_the_kickstart_rom() {
        let rom = || {
            let mut rom = vec![0u8; 512 * 1024];
            rom[..2].copy_from_slice(&[0x11, 0x14]);
            rom[0x7fffe..].copy_from_slice(&[0x33, 0x44]);
            rom
        };
        // Gary: /ROMEN also answers at $E00000-$E7FFFF.
        let mut b = cpu_bus(test_bus(rom()));
        assert_eq!(b.read_word(0xe00000), 0x1114);
        assert_eq!(b.read_word(0xe7fffe), 0x3344);
        b.write_word(0xe00000, 0xffff);
        assert_eq!(b.read_word(0xf80000), 0x1114);
        // No ROM answers in $A80000-$B7FFFF on a Gary board: that is /VPA
        // space, floating wherever A12 and A13 select neither CIA.
        b.bus.data_bus = 0xa53c;
        assert_eq!(b.read_word(0xa83000), 0xa53c);
        assert_eq!(b.read_word(0xb03000), 0xa53c);

        // Gayle adds two more images at $A80000-$B7FFFF.
        let mut machine = test_bus(rom());
        machine.attach_gayle(crate::gayle::Gayle::new(0xd0));
        let mut b = cpu_bus(machine);
        for base in [0xa80000, 0xb00000, 0xe00000, 0xf80000] {
            assert_eq!(b.read_word(base), 0x1114, "{base:x}");
            assert_eq!(b.read_word(base + 0x7fffe), 0x3344, "{base:x}");
        }
        b.bus.data_bus = 0xa53c;
        assert_eq!(b.read_word(0xb80000), 0xa53c);

        // Fat Gary selects the ROM at $F80000 alone.
        let mut machine = test_bus(rom());
        machine.attach_gary(crate::gary::Gary::new());
        let mut b = cpu_bus(machine);
        b.bus.data_bus = 0xa53c;
        assert_eq!(b.read_word(0xe00000), 0xa53c);
        assert_eq!(b.read_word(0xf80000), 0x1114);

        // A ROM fitted at $E00000 is the part selected there, not a mirror.
        let mut machine = test_bus(rom());
        machine.mem.extended_rom = vec![0x77; 512 * 1024];
        machine.mem.extended_rom_base = 0x00e0_0000;
        let mut b = cpu_bus(machine);
        assert_eq!(b.read_word(0xe00000), 0x7777);

        // On Gayle the two parts of such a 1 MiB set keep their A19 halves
        // in the $A80000 select: the $F80000 part at $A80000, the $E00000
        // part at $B00000.
        let mut machine = test_bus(rom());
        machine.attach_gayle(crate::gayle::Gayle::new(0xd0));
        machine.mem.extended_rom = vec![0x77; 512 * 1024];
        machine.mem.extended_rom_base = 0x00e0_0000;
        let mut b = cpu_bus(machine);
        assert_eq!(b.read_word(0xa80000), 0x1114);
        assert_eq!(b.read_word(0xb00000), 0x7777);
        assert_eq!(b.read_word(0xb7fffe), 0x7777);
        assert_eq!(b.read_word(0xe00000), 0x7777);
    }

    #[test]
    fn aga_custom_register_long_access_runs_two_word_cycles() {
        use crate::chipset::agnus::AgnusRevision;
        use crate::chipset::denise::DeniseRevision;

        // Chip RAM is a 32-bit port beside Alice; the registers end their
        // cycle with DSACK1 alone, so a long access is two word cycles.
        let mut b = cpu_bus(test_bus(reset_rom(0, 0)));
        b.bus
            .set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        b.bus.set_cpu_bus_arbitration_enabled(true);
        // Clear of the refresh, disk, audio and sprite slots.
        b.bus.advance_chipset(0x40);
        let cost = |b: &mut CpuBus, addr: u32, size: usize| {
            let before = b.bus.emulated_cck();
            b.read_sized_uncached(addr, size, CpuBusAccessKind::Read);
            b.bus.emulated_cck() - before
        };
        let ram_long = cost(&mut b, 0x0400, 4);
        let reg_word = cost(&mut b, 0xdff002, 2);
        let reg_long = cost(&mut b, 0xdff002, 4);
        assert_eq!(reg_word, ram_long);
        assert_eq!(reg_long, 2 * reg_word);
        let before = b.bus.emulated_cck();
        b.write_long(0xdff180, 0x0123_0456);
        assert_eq!(b.bus.emulated_cck() - before, reg_long);
    }

    #[test]
    fn a3000_chip_long_is_one_cycle_and_register_long_is_two() {
        use crate::chipset::agnus::AgnusRevision;
        use crate::chipset::denise::DeniseRevision;

        // The same rule beside an ECS Agnus: Fat Gary ends a chip RAM cycle
        // with both DSACKs and a register cycle with DSACK1 alone.
        let cost = |fat_gary: bool, addr: u32, size: usize| {
            let mut b = cpu_bus(test_bus(reset_rom(0, 0)));
            b.bus
                .set_chipset_revisions(AgnusRevision::Ecs8375, DeniseRevision::Ecs8373);
            if fat_gary {
                b.bus.attach_gary(crate::gary::Gary::new());
            }
            b.bus.set_cpu_bus_arbitration_enabled(true);
            // Clear of the refresh, disk, audio and sprite slots.
            b.bus.advance_chipset(0x40);
            let before = b.bus.emulated_cck();
            b.read_sized_uncached(addr, size, CpuBusAccessKind::Read);
            b.bus.emulated_cck() - before
        };
        let cycle = cost(true, 0x0400, 2);
        assert_eq!(cost(true, 0x0400, 4), cycle);
        assert_eq!(cost(true, 0xdff002, 2), cycle);
        assert_eq!(cost(true, 0xdff002, 4), 2 * cycle);
        // Without a Fat Gary the CPU shares the chips' 16-bit bus.
        assert_eq!(cost(false, 0x0400, 2), cycle);
        assert_eq!(cost(false, 0x0400, 4), 2 * cycle);
    }

    #[test]
    fn misaligned_chip_operands_move_their_own_bytes() {
        use CpuBusAccessKind::{Fetch, Read};
        const RAM: u32 = 0x0400;
        for short_cycle in [false, true] {
            for wide in [false, true] {
                let mut b = cpu_bus(test_bus(reset_rom(0, 0)));
                if wide {
                    b.bus.attach_gary(crate::gary::Gary::new());
                }
                b.bus.set_cpu_short_bus_cycle(short_cycle);
                b.bus.set_cpu_bus_arbitration_enabled(true);
                for i in 0..16 {
                    b.write_sized_unobserved(RAM + i, 1, (0x11 * (i + 1)) & 0xff);
                }
                let expected = |addr: u32, size: usize| {
                    (0..size as u32).fold(0, |value, i| {
                        (value << 8) | ((0x11 * (addr - RAM + i + 1)) & 0xff)
                    })
                };
                for offset in 0..4 {
                    for size in 1..=4 {
                        let what = format!("{size} at +{offset}, {short_cycle}, {wide}");
                        let from = RAM + offset;
                        let value = b.read_sized_uncached(from, size, Read);
                        assert_eq!(value, expected(from, size), "read {what}");
                        let to = RAM + 0x20 + offset;
                        b.write_sized_unobserved(to, size, value);
                        let copy = b.read_sized_uncached(to, size, Read);
                        assert_eq!(copy, value, "write {what}");
                    }
                }
                // The CPU already holds the first half of the second fetch.
                for (addr, size) in [(RAM, 2), (RAM + 2, 4), (RAM + 6, 2)] {
                    let value = b.read_sized_uncached(addr, size, Fetch);
                    assert_eq!(value, expected(addr, size), "{size} at {addr:#x}");
                }
            }
        }
    }

    #[test]
    fn aga_long_register_access_is_two_separately_decoded_word_cycles() {
        use crate::chipset::agnus::AgnusRevision;
        use crate::chipset::denise::DeniseRevision;

        let machine = || {
            let mut rom = vec![0u8; 512 * 1024];
            rom[..2].copy_from_slice(&[0x00, 0x07]);
            let mut machine = test_bus(rom);
            machine.attach_gayle(crate::gayle::Gayle::new(0xd0));
            machine.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
            machine.set_cpu_bus_arbitration_enabled(true);
            machine.advance_chipset(0x40);
            cpu_bus(machine)
        };
        // The second word of a long at the last register word comes from
        // what its own address selects: Gayle's ROM mirror at $E00000.
        let mut b = machine();
        assert_eq!(b.read_long(0xdffffe) & 0xffff, 0x0007);

        // A long read is two word reads in what it samples and in how
        // long it takes: VHPOSR is read a cycle after VPOSR.
        let mut long = machine();
        let mut words = machine();
        let value = long.read_long(0xdff004);
        let hi = words.read_word(0xdff004);
        let lo = words.read_word(0xdff006);
        assert_eq!(value, (u32::from(hi) << 16) | u32::from(lo));
        assert_eq!(long.bus.emulated_cck(), words.bus.emulated_cck());

        // A long write lands each word on its own cycle, where a word
        // write of that register would land it.
        let mut long = machine();
        let mut words = machine();
        long.write_long(0xdff180, 0x0123_0456);
        words.write_word(0xdff180, 0x0123);
        words.write_word(0xdff182, 0x0456);
        assert_eq!(long.bus.emulated_cck(), words.bus.emulated_cck());
        let landed = |b: &CpuBus| {
            b.bus
                .current_render_events()
                .iter()
                .map(|event| (event.vpos, event.hpos))
                .collect::<Vec<_>>()
        };
        let positions = landed(&long);
        assert_eq!(positions.len(), 2);
        assert_ne!(positions[0], positions[1]);
        assert_eq!(positions, landed(&words));
    }

    #[test]
    fn long_register_access_is_two_word_cycles_on_a_68000_board() {
        // The registers are a 16-bit port on the OCS and ECS boards too.
        // The 68000 core runs some long writes as word cycles itself
        // (MOVE.L from a register to d16(An), for one) and hands the rest
        // to the bus whole (MOVE.L to an absolute address, MOVE.L from
        // memory, MOVEM.L, every 68010 MOVE.L): those are the same two
        // cycles.
        let machine = || {
            let mut machine = test_bus(reset_rom(0, 0));
            machine.set_cpu_bus_arbitration_enabled(true);
            assert!(!machine.cpu_short_bus_cycle());
            // Clear of the refresh, disk, audio and sprite slots.
            machine.advance_chipset(0x40);
            cpu_bus(machine)
        };
        let landed = |b: &CpuBus| {
            b.bus
                .current_render_events()
                .iter()
                .map(|event| (event.vpos, event.hpos, event.offset, event.value))
                .collect::<Vec<_>>()
        };

        // A long write lands each word on its own cycle, where a word
        // write of that register lands it: the first word two colour
        // clocks before the second.
        let mut long = machine();
        let mut words = machine();
        long.write_long(0xdff180, 0x0123_0456);
        words.write_word(0xdff180, 0x0123);
        words.write_word(0xdff182, 0x0456);
        assert_eq!(long.bus.emulated_cck(), words.bus.emulated_cck());
        let positions = landed(&long);
        assert_eq!(positions.len(), 2);
        assert_eq!((positions[0].2, positions[0].3), (0x180, 0x0123));
        assert_eq!((positions[1].2, positions[1].3), (0x182, 0x0456));
        assert_eq!(positions[0].0, positions[1].0);
        assert_eq!(positions[0].1 + 2, positions[1].1);
        assert_eq!(positions, landed(&words));

        // The same for a pair in Agnus's two-cycle class.
        let mut long = machine();
        let mut words = machine();
        long.write_long(0xdff0e0, 0x0001_2340);
        words.write_word(0xdff0e0, 0x0001);
        words.write_word(0xdff0e2, 0x2340);
        let positions = landed(&long);
        assert_eq!(positions.len(), 2);
        assert_eq!(positions[0].1 + 2, positions[1].1);
        assert_eq!(positions, landed(&words));

        // A long read is two word reads in what it samples and in how
        // long it takes, through the registers with a sample point of
        // their own (CLXDAT, INTREQR) as well.
        for addr in [0xdff004, 0xdff00c, 0xdff00e, 0xdff01c, 0xdff01e] {
            let mut long = machine();
            let mut words = machine();
            let value = long.read_long(addr);
            let hi = words.read_word(addr);
            let lo = words.read_word(addr + 2);
            assert_eq!(value, (u32::from(hi) << 16) | u32::from(lo), "{addr:x}");
            assert_eq!(
                long.bus.emulated_cck(),
                words.bus.emulated_cck(),
                "{addr:x}"
            );
        }
    }

    #[test]
    fn odd_long_register_access_is_a_byte_a_word_and_a_byte() {
        // A 68020 or later may run a long at an odd address, and its bus
        // sizing moves it through the 16-bit register port as a byte, a
        // word and a byte (MC68020UM 5.2.2). The long reaches the three
        // registers those cycles address, as the three accesses made one
        // by one do.
        let machine = || {
            let mut machine = test_bus(reset_rom(0, 0));
            machine.set_cpu_bus_arbitration_enabled(true);
            machine.advance_chipset(0x40);
            cpu_bus(machine)
        };
        let landed = |b: &CpuBus| {
            b.bus
                .current_render_events()
                .iter()
                .map(|event| (event.vpos, event.hpos, event.offset, event.value))
                .collect::<Vec<_>>()
        };
        let mut long = machine();
        let mut parts = machine();
        long.write_long(0xdff181, 0x1234_5678);
        parts.write_byte(0xdff181, 0x12);
        parts.write_word(0xdff182, 0x3456);
        parts.write_byte(0xdff184, 0x78);
        assert_eq!(long.bus.emulated_cck(), parts.bus.emulated_cck());
        let positions = landed(&long);
        assert_eq!(
            positions.iter().map(|p| p.2).collect::<Vec<_>>(),
            [0x180, 0x182, 0x184]
        );
        assert_eq!(positions[1].3, 0x3456);
        assert_eq!(positions, landed(&parts));

        for addr in [0xdff003, 0xdff005, 0xdff01d] {
            let mut long = machine();
            let mut parts = machine();
            let value = long.read_long(addr);
            let first = u32::from(parts.read_byte(addr));
            let middle = u32::from(parts.read_word(addr + 1));
            let last = u32::from(parts.read_byte(addr + 3));
            assert_eq!(value, (first << 24) | (middle << 8) | last, "{addr:x}");
            assert_eq!(
                long.bus.emulated_cck(),
                parts.bus.emulated_cck(),
                "{addr:x}"
            );
        }
    }

    #[test]
    fn classic_gary_boot_rom_repeats_over_two_megabytes() {
        for fat in [false, true] {
            let mut machine = test_bus(reset_rom(0, 0));
            if fat {
                machine.attach_gary(crate::gary::Gary::new());
            }
            machine.mem.overlay = true;
            machine.mem.chip_ram.resize(2 << 20, 0);
            machine.mem.rom[..2].copy_from_slice(&[0x11, 0x22]);
            machine.mem.rom[0x7fffe..].copy_from_slice(&[0x33, 0x44]);
            let mut b = cpu_bus(machine);
            for addr in [0x80000, 0x100000, 0x180000] {
                b.write_word(addr, 0xaa55);
                assert_eq!(b.read_word(addr), if fat { 0xaa55 } else { 0x1122 });
                assert_eq!(b.peek_byte(addr), if fat { 0xaa } else { 0x11 });
            }
            assert_eq!(
                b.read_long(0x7fffe),
                if fat { 0x3344aa55 } else { 0x33441122 }
            );
            b.write_long(0x7fffe, 0x56789abc);
            b.bus.mem.overlay = false;
            assert_eq!(b.read_word(0x80000), if fat { 0x9abc } else { 0 });
        }
    }

    #[test]
    fn a2000_rev6_1mb_chip_empty_c00000_and_motherboard_clock_are_cpu_visible() {
        use crate::chipset::agnus::AgnusRevision;
        use crate::chipset::denise::DeniseRevision;

        // The B2000 Rev 6.x board: the 8372A addresses the board's whole
        // megabyte as chip RAM, nothing is fitted at $C00000, and the OKI
        // clock is on the motherboard. Gary is the A500's part.
        let mut machine_bus = test_bus(reset_rom(0, 0));
        machine_bus.mem.zorro = ZorroChain::default();
        machine_bus.mem.chip_ram.resize(1024 * 1024, 0);
        machine_bus.mem.slow_ram.clear();
        machine_bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ocs);
        machine_bus.set_rtc_chip(crate::rtc::RtcChip::Msm6242);
        machine_bus.set_rtc_present(true);
        let mut bus = cpu_bus(machine_bus);

        // Both DRAM banks of the 1 MiB Agnus image are fitted, and A20 is
        // not decoded, so the image repeats once at $100000.
        bus.write_word(0x0000_0000, 0x1111);
        bus.write_word(0x0008_0000, 0x2222);
        bus.write_word(0x000F_FFFE, 0x3333);
        assert_eq!(bus.read_word(0x0000_0000), 0x1111);
        assert_eq!(bus.read_word(0x0008_0000), 0x2222, "second 512 KiB bank");
        assert_eq!(bus.read_word(0x000F_FFFE), 0x3333);
        bus.write_word(0x0018_0000, 0x4444);
        assert_eq!(bus.read_word(0x0008_0000), 0x4444, "A20 chip image");

        // With no RAM at $C00000 Gary's coarse decode hands the very first
        // address to the custom chips, which is how Kickstart's sizing
        // finds no expansion RAM there: INTENA written through $C0F09A
        // reads back as INTENAR, not as memory.
        bus.write_word(0x00C0_F09A, 0x8004);
        assert_eq!(bus.read_word(0x00DF_F01C), 0x0004, "mirror INTENA write");
        assert_eq!(bus.read_word(0x00C0_F01C), 0x0004, "mirror INTENAR read");
        bus.write_word(0x00DF_F09A, 0x3FFF);

        // The clock answers at $DC0000 the way every OS probe asks: a
        // nibble written to the MSM6242's control register E reads back,
        // where an empty socket reads zero.
        set_clock_reg(&mut bus, 0xE, 0x9);
        assert_eq!(clock_reg(&mut bus, 0xE), 0x9, "MSM6242 control E");

        // The 8362 Denise beside the ECS Agnus has no DENISEID register.
        assert_eq!(bus.read_word(0x00DF_F07C) & 0x00FF, 0x00FF, "no DENISEID");
    }

    #[test]
    fn fpu_family_is_forced_to_line_f_when_fpu_disabled() -> Result<()> {
        let mut rom = reset_rom(0x0007_FFFE, 0x0000_0100);
        rom[0x2C..0x30].copy_from_slice(&0x0000_0200u32.to_be_bytes());
        rom[0x100..0x102].copy_from_slice(&0xF200u16.to_be_bytes());
        rom[0x200..0x202].copy_from_slice(&0x4E71u16.to_be_bytes());
        let mut machine = M68kMachine::new(test_bus(rom), CpuModel::M68EC020, false)?;
        let slice = machine.step_slice(1)?;
        assert_eq!(slice.instructions, 1);
        assert_eq!(machine.pc(), 0x0000_0200);
        assert_eq!(
            machine.bus.bus.take_cpu_bus_overlap_clocks(),
            0,
            "exception stack-write overlap is charged at the exception boundary"
        );
        Ok(())
    }

    #[test]
    fn cpu_bus_timing_charges_chip_ram_opcode_fetches() -> Result<()> {
        // With the MC68000 prefetch queue (m68k Part E.1), the first
        // instruction after a cold start costs its direct opcode fetch plus
        // the two-word queue top-up: 3 word accesses. Every access now advances
        // the bus by 2 cck (the 68000's 4-clock bus cycle), whether it lands on
        // the contended chip bus or an external region (fast/slow RAM, ROM), so
        // each region costs 3 accesses x 2 cck = 6 bus cck. (Steady state, a
        // one-word instruction costs 1 access = 2 cck: its final prefetch.)
        for (label, pc) in [
            ("chip RAM opcode fetch", 0x0000_0100),
            ("fast RAM opcode fetch", FAST_RAM_BASE as u32 + 0x0100),
            ("slow RAM opcode fetch", SLOW_RAM_BASE as u32 + 0x0100),
            ("ROM opcode fetch", ROM_BASE as u32 + 0x0100),
        ] {
            let slice = run_one_instruction_at(pc, &[0x4E71])?;
            assert_single_instruction_timing(label, slice, 2, 6);
        }
        Ok(())
    }

    #[test]
    fn cpu_bus_timing_charges_chip_ram_extension_words() -> Result<()> {
        // Cold-start prefetch accounting (see opcode-fetch test): direct
        // opcode fetch + direct/queued extension consumes + their prefetches
        // + the end-of-instruction top-up. Each word access advances the bus by
        // 2 cck. MOVE.W #imm,D0 makes 4 word accesses = 8 bus cck; MOVE.L
        // #imm,D0 makes 5 word accesses = 10 bus cck.
        assert_single_instruction_timing(
            "chip RAM word immediate extension",
            run_one_instruction_at(0x0000_0100, &[0x303C, 0x1234])?,
            4,
            8,
        );
        assert_single_instruction_timing(
            "chip RAM long immediate extension",
            run_one_instruction_at(0x0000_0100, &[0x203C, 0x1234, 0x5678])?,
            6,
            10,
        );
        Ok(())
    }

    #[test]
    fn cpu_bus_timing_charges_chip_ram_data_reads_and_writes() -> Result<()> {
        // run_rom_instruction runs the opcode from ROM; the data operand targets
        // chip RAM at $00000200. bus_advanced_cck is now the TOTAL device time of
        // the slice = every word access (ROM prefetches plus the chip data
        // access) at 2 cck each, plus any contention waits (none here at the
        // free hpos 0x21) and internal CPU clocks folded in via sync().
        assert_single_instruction_timing(
            "chip RAM word data read",
            run_rom_instruction(&[0x3039, 0x0000, 0x0200])?,
            8,
            12,
        );
        assert_single_instruction_timing(
            "chip RAM long data read",
            run_rom_instruction(&[0x2039, 0x0000, 0x0200])?,
            10,
            14,
        );
        assert_single_instruction_timing(
            "chip RAM word data write",
            run_rom_instruction(&[0x33FC, 0x1234, 0x0000, 0x0200])?,
            10,
            14,
        );
        assert_single_instruction_timing(
            "chip RAM long data write",
            run_rom_instruction(&[0x23FC, 0x1234, 0x5678, 0x0000, 0x0200])?,
            14,
            18,
        );
        Ok(())
    }

    #[test]
    fn cpu_data_reads_fire_read_but_not_write_watchpoints() -> Result<()> {
        let program = &[0x3039, 0x0000, 0x0400]; // MOVE.W $00000400,D0
        let pc = ROM_BASE as u32 + 0x0100;

        let mut read = machine_with_program(pc, program)?;
        read.ui_toggle_watch_access(0x0400, None, None, crate::debugger::WatchAccess::Read);
        read.step_slice(1)?;
        assert!(matches!(
            read.take_ui_debug_stop(),
            Some(crate::debugger::DebugStop::Watch {
                addr: 0x0400,
                access: crate::debugger::WatchAccess::Read,
                source: crate::debugger::WatchSource::Cpu,
                ..
            })
        ));

        let mut write = machine_with_program(pc, program)?;
        write.ui_toggle_watch(0x0400);
        write.step_slice(1)?;
        assert!(write.take_ui_debug_stop().is_none());
        Ok(())
    }

    /// MOVE.B #$12,$B8001D (Akiko TX comparator), then MOVE.L $B80000,D0
    /// (Akiko ID), from ROM.
    fn akiko_register_program() -> Result<(M68kMachine, u32)> {
        let pc = ROM_BASE as u32 + 0x0100;
        let program = &[0x13FC, 0x0012, 0x00B8, 0x001D, 0x2039, 0x00B8, 0x0000];
        let mut machine = machine_with_program(pc, program)?;
        machine.bus_mut().attach_akiko(crate::akiko::Akiko::new());
        Ok((machine, pc))
    }

    #[test]
    fn mmio_watch_stops_on_device_register_accesses_with_their_values() -> Result<()> {
        use crate::debugger::{DebugStop, MmioWatch, WatchAccess};
        let (mut machine, pc) = akiko_register_program()?;
        assert!(machine.ui_toggle_mmio_watch(MmioWatch::new(0xB8_0000, 0x40, WatchAccess::Access)));

        machine.step_slice(1)?;
        let Some(DebugStop::Mmio(write)) = machine.take_ui_debug_stop() else {
            panic!("the register write must stop the machine");
        };
        assert_eq!(
            (write.addr, write.size, write.value, write.write, write.pc),
            (0xB8_001D, 1, 0x12, true, pc)
        );
        assert_eq!(machine.ui_last_mmio_stop(), Some(write));

        machine.step_slice(1)?;
        let Some(DebugStop::Mmio(read)) = machine.take_ui_debug_stop() else {
            panic!("the register read must stop the machine");
        };
        // The value the device returned, which no peek could have seen.
        assert_eq!(
            (read.addr, read.size, read.value, read.write, read.pc),
            (0xB8_0000, 4, 0xC0CA_CAFE, false, pc + 8)
        );
        assert!(read.cck > write.cck, "stamped where each access happened");
        assert_eq!(read.frame, write.frame);
        Ok(())
    }

    #[test]
    fn mmio_watch_honours_its_access_class() -> Result<()> {
        use crate::debugger::{MmioWatch, WatchAccess};
        let (mut machine, _) = akiko_register_program()?;
        machine.ui_toggle_mmio_watch(MmioWatch::new(0xB8_0000, 4, WatchAccess::Write));
        machine.step_slice(2)?;
        assert!(
            machine.take_ui_debug_stop().is_none(),
            "neither the out-of-range write nor the read qualifies"
        );
        Ok(())
    }

    #[test]
    fn headless_mmio_watch_logs_every_access_as_a_hit() -> Result<()> {
        use crate::debugger::{Debugger, MmioWatch, WatchAccess, UI_ADDR_MASK};
        let (mut machine, _) = akiko_register_program()?;
        let mut dbg = Debugger::new(UI_ADDR_MASK);
        dbg.mmio = vec![MmioWatch::new(0xB8_0000, 0x40, WatchAccess::Access)];
        machine.arm_headless_debugger(Some(dbg));
        machine.step_slice(2)?;
        assert_eq!(machine.dbg.as_ref().map(|d| d.hits), Some(2));
        assert!(
            machine.take_ui_debug_stop().is_none(),
            "logging never stops"
        );
        Ok(())
    }

    #[test]
    fn streamed_mmio_ranges_queue_accesses_for_observers() -> Result<()> {
        use crate::debugger::{MmioWatch, WatchAccess};
        let (mut machine, pc) = akiko_register_program()?;
        let watch = MmioWatch::new(0xB8_0000, 4, WatchAccess::Read);
        machine.bus_mut().add_mmio_stream_watches(&[watch]);
        let cursor = machine.bus_mut().mmio_event_cursor();
        machine.step_slice(2)?;
        let (events, next, dropped) = machine.bus_mut().mmio_events_since(cursor);
        assert_eq!(dropped, 0);
        assert_eq!(next, cursor + 1);
        assert_eq!(events.len(), 1, "only the ID read is in range");
        assert_eq!(events[0].access.addr, 0xB8_0000);
        assert_eq!(events[0].access.pc, pc + 8);
        machine.bus_mut().remove_mmio_stream_watches(&[watch]);
        assert!(!machine.bus_mut().mmio_watch_armed());
        Ok(())
    }

    #[test]
    fn mmio_watch_on_the_vector_table_stops_at_interrupt_entry() -> Result<()> {
        use crate::debugger::{DebugStop, MmioWatch, WatchAccess};
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0x46FC, 0x2000, 0x4E71]); // MOVE #$2000,SR; NOP
        write_program(&mut bus, 0x0000_0200, &[0x4E71]); // IRQ handler NOP
        set_autovector(&mut bus, 3, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        bus.paula.intreq = INT_VERTB;
        bus.irq_latency_setting = 0;
        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        // The level 3 autovector.
        machine.ui_toggle_mmio_watch(MmioWatch::new(0x6C, 4, WatchAccess::Read));
        machine.step_slice(3)?;
        let Some(DebugStop::Mmio(access)) = machine.take_ui_debug_stop() else {
            panic!("the vector fetch must stop the machine");
        };
        assert_eq!((access.addr & !1, access.write), (0x6C, false));
        assert_eq!(machine.pc(), 0x0000_0200, "stopped before the handler ran");
        // Exception processing runs no instruction of its own: its
        // accesses carry the last instruction retired before it, here the
        // MOVE that lowered the mask.
        assert_eq!(access.pc, 0x0000_0100);
        Ok(())
    }

    #[test]
    fn a_catch_at_interrupt_entry_leaves_no_stale_mmio_stop() -> Result<()> {
        use crate::debugger::{DebugStop, MmioWatch, WatchAccess};
        // Park the CPU in STOP #$2000, then raise level 3: the interrupt
        // wakes it through the dispatch path, where the vector catch wins.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0x4E72, 0x2000, 0x4E71]);
        write_program(&mut bus, 0x0000_0200, &[0x4E71, 0x4E71]);
        set_autovector(&mut bus, 3, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        bus.irq_latency_setting = 0;
        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.step_slice(1)?;
        assert!(machine.stopped());
        machine.bus_mut().paula.intreq = INT_VERTB;
        machine.ui_toggle_catch(27);
        machine.ui_toggle_mmio_watch(MmioWatch::new(0x6C, 4, WatchAccess::Read));
        machine.step_slice(3)?;
        assert!(
            matches!(
                machine.take_ui_debug_stop(),
                Some(DebugStop::Exception { vector: 27, .. })
            ),
            "the catch wins at the handler entry"
        );
        assert_eq!(machine.pc(), 0x0000_0200);
        // Resuming runs the handler; the vector fetch the catch already
        // stopped for must not stop it a second time.
        machine.step_slice(1)?;
        assert!(machine.take_ui_debug_stop().is_none());
        Ok(())
    }

    #[test]
    fn an_unmapped_long_write_is_one_mmio_access() -> Result<()> {
        use crate::debugger::{MmioWatch, WatchAccess};
        // MOVE.L #$12345678,$A80000: nothing decodes there, so the bus
        // splits the write into byte cycles internally.
        let pc = ROM_BASE as u32 + 0x0100;
        let mut machine = machine_with_program(pc, &[0x23FC, 0x1234, 0x5678, 0x00A8, 0x0000])?;
        let watch = MmioWatch::new(0xA8_0000, 4, WatchAccess::Access);
        machine.bus_mut().add_mmio_stream_watches(&[watch]);
        machine.step_slice(1)?;
        let (events, _, _) = machine.bus_mut().mmio_events_since(0);
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(
            (events[0].access.size, events[0].access.value),
            (4, 0x1234_5678)
        );
        Ok(())
    }

    #[test]
    fn access_watch_rebaselines_a_read_modify_write_before_resume() -> Result<()> {
        let pc = ROM_BASE as u32 + 0x0100;
        let program = &[
            0x4AF9, 0x0000, 0x0400, // TAS.B $00000400
            0x4E71, // NOP
        ];
        let mut machine = machine_with_program(pc, program)?;
        machine.bus_mut().mem.chip_ram[0x0400] = 0x12;
        machine.ui_toggle_watch_access(0x0400, None, None, crate::debugger::WatchAccess::Access);

        machine.step_slice(1)?;
        assert!(matches!(
            machine.take_ui_debug_stop(),
            Some(crate::debugger::DebugStop::Watch {
                addr: 0x0400,
                access: crate::debugger::WatchAccess::Read,
                ..
            })
        ));
        assert!(machine.bus_mut().ui_take_mem_writer(0x0400).is_none());

        machine.step_slice(1)?;
        assert!(
            machine.take_ui_debug_stop().is_none(),
            "the TAS write must not surface as a stale second stop"
        );
        Ok(())
    }

    #[test]
    fn odd_byte_read_touches_only_the_word_that_contains_it() -> Result<()> {
        let pc = ROM_BASE as u32 + 0x0100;
        let program = &[0x1039, 0x0000, 0x0401]; // MOVE.B $00000401,D0

        let mut containing = machine_with_program(pc, program)?;
        containing.ui_toggle_watch_access(0x0400, None, None, crate::debugger::WatchAccess::Read);
        containing.step_slice(1)?;
        assert!(matches!(
            containing.take_ui_debug_stop(),
            Some(crate::debugger::DebugStop::Watch { addr: 0x0400, .. })
        ));

        let mut adjacent = machine_with_program(pc, program)?;
        adjacent.ui_toggle_watch_access(0x0402, None, None, crate::debugger::WatchAccess::Read);
        adjacent.step_slice(1)?;
        assert!(adjacent.take_ui_debug_stop().is_none());
        Ok(())
    }

    #[test]
    fn tas_chip_ram_byte_read_and_write_arbitrate_separately_under_blitter_dma() -> Result<()> {
        const BLITTER_DMA_ENABLE: u16 = 1 << 6;

        let mut machine = machine_with_program(
            ROM_BASE as u32 + 0x0100,
            &[0x4AF9, 0x0000, 0x0400], // TAS.B $00000400
        )?;

        {
            let bus = machine.bus_mut();
            bus.agnus.hpos = 0x20;
            bus.mem.chip_ram[0x0400] = 0x12;
            bus.agnus.dmacon = DMACON_DMAEN | BLITTER_DMA_ENABLE;
            bus.blitter.bltcon0 = 0x09F0;
            bus.blitter.bltafwm = 0xFFFF;
            bus.blitter.bltalwm = 0xFFFF;
            bus.blitter.bltapt = 0x0800;
            bus.blitter.bltdpt = 0x0840;
            for word in 0..16 {
                write_chip_word(bus, 0x0800 + word * 2, 0x1000 | word as u16);
            }
            bus.blitter
                .start_scheduled((1 << 6) | 16, &bus.mem.chip_ram);
            // Walk the blit past its two internal lead-in cycles (those are
            // CPU-available) so its pending slot is an A-channel bus access.
            bus.advance_chipset(2);
        }

        let initial_slots = machine.bus().blitter.scheduled_slots_remaining();
        let slice = machine.step_slice(1)?;

        // The instruction runs from ROM (TAS.B $00000400 = opcode + 2 address
        // words + a 2-word cold-start queue top-up = 5 external word accesses at
        // 2 cck each = 10 cck), then makes two contended chip-RAM byte accesses
        // (the read-modify-write). With BLITHOG clear the busy blitter holds the
        // chip bus and yields only after BLITTER_SLOWDOWN_CPU_MISS_LIMIT missed
        // cycles, so each chip access costs limit missed cycles + 1 granted slot
        // + 1 bus-free tail = limit + 2 cck.
        let rom_prefetch_cck = 5 * 2;
        let per_chip_access = u32::from(crate::bus::BLITTER_SLOWDOWN_CPU_MISS_LIMIT) + 2;
        // TAS spends 2 internal CPU clocks (1 cck) between the operand read
        // and the writeback half of its indivisible read-modify-write cycle
        // (yacht: np nrb n nw; Moira execTasEa SYNC(2)).
        let rmw_internal_cck = 1;
        assert_eq!(slice.instructions, 1);
        assert_eq!(machine.bus().mem.chip_ram[0x0400], 0x92);
        assert_eq!(
            slice.bus_advanced_cck,
            rom_prefetch_cck + 2 * per_chip_access + rmw_internal_cck,
            "TAS bus time = ROM prefetch (external, 2 cck/word) plus the two contended chip-RAM byte accesses (limit + 2 cck each under a busy BLITHOG-clear blitter) plus the 1 cck read-to-write internal gap"
        );
        assert!(machine.bus().blitter.busy);
        // The blitter held the bus through the CPU's starvation waits rather than
        // yielding its regular slots, so it advanced its scheduled work.
        assert!(machine.bus().blitter.scheduled_slots_remaining() < initial_slots);
        Ok(())
    }

    fn cpu_bus_before_final_d_only_blitter_write(initial_word: u16) -> CpuBus {
        cpu_bus_before_final_d_only_blitter_write_in(initial_word, false)
    }

    /// The final-D fixture, with the cleared word in chip RAM or, with
    /// `trapdoor`, in the trapdoor RAM an 8372A strapped for 512 KiB of chip
    /// RAM reaches as its second DRAM bank (DMA $080400, CPU $C00400).
    fn cpu_bus_before_final_d_only_blitter_write_in(initial_word: u16, trapdoor: bool) -> CpuBus {
        use crate::chipset::agnus::AgnusRevision;
        use crate::chipset::denise::DeniseRevision;
        const BLITTER_DMA_ENABLE: u16 = 1 << 6;

        let mut bus = test_bus_with_pc(0x100);
        let dma_base = if trapdoor {
            bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ocs);
            0x0008_0000
        } else {
            0
        };
        let read_target = |bus: &Bus| {
            if trapdoor {
                u16::from_be_bytes([bus.mem.slow_ram[0x0400], bus.mem.slow_ram[0x0401]])
            } else {
                read_chip_word(bus, 0x0400)
            }
        };
        bus.agnus.hpos = 0x20;
        bus.agnus.dmacon = DMACON_DMAEN | BLITTER_DMA_ENABLE;
        if trapdoor {
            bus.mem.slow_ram[0x0400..0x0402].copy_from_slice(&initial_word.to_be_bytes());
        } else {
            write_chip_word(&mut bus, 0x0400, initial_word);
        }
        // D-only clear.
        bus.blitter.bltcon0 = 0x0100;

        // The first D1 slot writes 0x03FE; the terminal F flush writes
        // 0x0400, after the CPU samples that address during E.
        bus.blitter.bltdpt = dma_base | 0x03FE;
        bus.blitter.start_scheduled((1 << 6) | 2, &bus.mem.chip_ram);

        // D-only, two-word clear: STRT, INIT, A0, D0, A1, D1. E is the
        // next internal phase; a CPU grant there advances E -> F, then the
        // bus-cycle tail gives the blitter its final D slot.
        for _ in 0..6 {
            bus.advance_chipset(1);
        }
        assert_eq!(bus.blitter.current_slot_label(), "E");
        assert!(!bus.blitter.current_slot_needs_bus());
        assert_eq!(read_target(&bus), initial_word);

        let mut bus = cpu_bus(bus);
        bus.bus.set_cpu_bus_arbitration_enabled(true);
        bus
    }

    #[test]
    fn trapdoor_ram_in_agnus_second_bank_samples_cpu_accesses_at_the_granted_slot() {
        // On an 8372A strapped for 512 KiB of chip RAM, trapdoor RAM is
        // Agnus's second DRAM bank, so the blitter's final D write can land
        // in it during a CPU bus cycle's trailing colour clock. The CPU must
        // sample it at its granted slot exactly as it does chip RAM.
        let slow_word = |bus: &CpuBus, off: usize| {
            u16::from_be_bytes([bus.bus.mem.slow_ram[off], bus.bus.mem.slow_ram[off + 1]])
        };
        for (size, value) in [(1, 0x55), (2, 0x5555), (4, 0x5555_3344)] {
            let mut bus = cpu_bus_before_final_d_only_blitter_write_in(0xABCD, true);
            bus.write_sized_unobserved(0x00C0_0400, size, value);
            assert_eq!(slow_word(&bus, 0x0400), 0, "size {size}");
            assert!(!bus.bus.blitter.busy);
            if size == 4 {
                assert_eq!(slow_word(&bus, 0x0402), 0x3344);
            }
        }
        for (size, expected) in [(1, 0xAB), (2, 0xABCD)] {
            let mut bus = cpu_bus_before_final_d_only_blitter_write_in(0xABCD, true);
            let value = bus.read_sized_uncached(0x00C0_0400, size, CpuBusAccessKind::Read);
            assert_eq!(value, expected, "size {size}");
            assert_eq!(slow_word(&bus, 0x0400), 0);
            assert!(!bus.bus.blitter.busy);
        }
    }

    #[test]
    fn chip_ram_writes_land_before_final_blitter_d_tail_write() {
        for (size, value) in [(1, 0x55), (2, 0x5555), (4, 0x5555_3344)] {
            let mut bus = cpu_bus_before_final_d_only_blitter_write(0xABCD);
            bus.write_sized_unobserved(0x0400, size, value);
            assert_eq!(read_chip_word(&bus.bus, 0x0400), 0);
            assert!(!bus.bus.blitter.busy);
            if size == 4 {
                assert_eq!(read_chip_word(&bus.bus, 0x0402), 0x3344);
            }
        }
    }

    #[test]
    fn write_only_read_sees_blitter_dma_in_previous_cpu_cycle_tail() {
        let mut bus = cpu_bus_before_final_d_only_blitter_write(0xABCD);
        // The CPU reads the old value, then the blitter drives zero in
        // the trailing slot. Retiring the read must not hide the DMA word.
        assert_eq!(bus.read_word(0x0400), 0xABCD);
        assert_eq!(bus.read_word(0x00DF_F02E), 0);
        assert_eq!(bus.read_word(0x00DF_F02E), 0xFFFF);
    }

    #[test]
    fn chip_ram_byte_read_samples_before_final_blitter_d_tail_write() {
        let mut bus = cpu_bus_before_final_d_only_blitter_write(0xABCD);

        let value = bus.read_sized_uncached(0x0400, 1, CpuBusAccessKind::Read);

        assert_eq!(value, 0xAB);
        assert_eq!(read_chip_word(&bus.bus, 0x0400), 0x0000);
        assert!(!bus.bus.blitter.busy);
    }

    #[test]
    fn chip_ram_word_read_samples_before_final_blitter_d_tail_write() {
        let mut bus = cpu_bus_before_final_d_only_blitter_write(0xABCD);

        let value = bus.read_sized_uncached(0x0400, 2, CpuBusAccessKind::Read);

        assert_eq!(value, 0xABCD);
        assert_eq!(read_chip_word(&bus.bus, 0x0400), 0x0000);
        assert!(!bus.bus.blitter.busy);
    }

    #[test]
    fn chip_ram_long_read_samples_each_word_on_its_own_grant() {
        let mut bus = cpu_bus_before_final_d_only_blitter_write(0xABCD);
        write_chip_word(&mut bus.bus, 0x0402, 0x1234);

        let value = bus.read_sized_uncached(0x0400, 4, CpuBusAccessKind::Read);

        assert_eq!(value, 0xABCD_1234);
        assert_eq!(read_chip_word(&bus.bus, 0x0400), 0x0000);
        assert_eq!(read_chip_word(&bus.bus, 0x0402), 0x1234);
        assert!(!bus.bus.blitter.busy);
    }

    #[test]
    fn aga_68000_chip_ram_long_read_samples_all_four_bytes_in_one_grant() {
        use crate::chipset::agnus::AgnusRevision;
        use crate::chipset::denise::DeniseRevision;

        let mut bus = cpu_bus(test_bus(reset_rom(0, 0)));
        bus.bus
            .set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        bus.bus.set_cpu_bus_arbitration_enabled(true);
        bus.bus.mem.chip_ram[0x0400..0x0404].copy_from_slice(&0xABCD_1234u32.to_be_bytes());

        let value = bus.read_sized_uncached(0x0400, 4, CpuBusAccessKind::Read);

        assert_eq!(value, 0xABCD_1234);
    }

    #[test]
    fn external_accesses_advance_bus_time_without_chip_slots() -> Result<()> {
        // External regions (fast RAM, slow RAM, ROM, CIA) no longer take a
        // contended chip-bus slot, but they DO advance bus time: each word
        // access costs the 68000's 4-clock bus cycle = 2 cck (via
        // Bus::cpu_external_access), with the chip bus left free for DMA. The
        // instruction is the same shape as the chip-RAM word data read
        // (run from ROM, 6 word accesses total: opcode + 2 address words + 1
        // data word + 2-word cold-start queue top-up), so it advances the bus
        // by 6 x 2 = 12 cck -- the same total as the chip case, just with no
        // chip-bus contention.
        for (label, address) in [
            ("fast RAM word data read", FAST_RAM_BASE as u32 + 0x0200),
            ("slow RAM word data read", SLOW_RAM_BASE as u32 + 0x0200),
            ("ROM word data read", ROM_BASE as u32 + 0x0200),
        ] {
            let hi = ((address >> 16) & 0xFFFF) as u16;
            let lo = (address & 0xFFFF) as u16;
            let slice = run_rom_instruction(&[0x3039, hi, lo])?;
            assert_single_instruction_timing(label, slice, 8, 12);
        }
        // A CIA access is a 6800-style VPA cycle: the data transfer waits
        // for the E clock (Bus::cpu_cia_access), adding a phase-dependent
        // 3..7 cck on top of the plain external cost. The phase here is
        // fixed by the test's deterministic start time.
        let hi = ((CIA_A_BASE >> 16) & 0xFFFF) as u16;
        let lo = (CIA_A_BASE & 0xFFFF) as u16;
        let slice = run_rom_instruction(&[0x3039, hi, lo])?;
        assert_single_instruction_timing("CIA word data read", slice, 8, 15);
        Ok(())
    }

    #[test]
    fn accelerated_cpu_scales_fast_ram_but_not_chip_ram_time() -> Result<()> {
        // [cpu] clock_mhz = 100 -> 28 CPU clocks per cck (vs the stock 2).
        // Fast RAM is off the chip bus, so a fast-RAM NOP stream (1 word fetch
        // = 4 CPU clocks each) must complete in clock-ratio-proportionally
        // fewer cck. Chip RAM stays chip-bus bound: one contended slot per
        // word no matter how fast the CPU is clocked.
        //
        // Regression: cpu_external_access billed a fixed 2 cck/word and the
        // per-instruction cck conversion rounded up to a whole cck, so a
        // 99 MHz config still ran fetch-bound code at roughly stock speed.
        let nops = 280usize;
        let program: Vec<u16> = vec![0x4E71; nops + 4];

        let run = |pc: u32, clocks_per_cck: u32| -> Result<u32> {
            let mut bus = test_bus_with_pc(pc);
            write_program(&mut bus, pc, &program);
            let mut machine = build(
                bus,
                CpuModel::M68000,
                false,
                clocks_per_cck,
                Default::default(),
                false,
            )?;
            machine.bus_mut().agnus.hpos = 0x21;
            let mut total = 0u32;
            for _ in 0..nops {
                total += machine.step_slice(1)?.bus_advanced_cck;
            }
            Ok(total)
        };

        let fast_pc = FAST_RAM_BASE as u32 + 0x0100;
        let fast_stock = run(fast_pc, 2)?;
        let fast_accel = run(fast_pc, 28)?;
        // 282 word fetches (cold-start prefetch included): stock 2 cck each;
        // at 28 clocks/cck the same 4-clock bus cycles total 282*4/28 = ~40.
        assert_eq!(fast_stock, 564, "stock fast RAM NOP stream");
        assert!(
            (fast_accel as i64 - 40).abs() <= 1,
            "accelerated fast RAM NOP stream should take ~40 cck, got {fast_accel}"
        );

        let chip_pc = 0x0000_0100u32;
        let chip_stock = run(chip_pc, 2)?;
        let chip_accel = run(chip_pc, 28)?;
        assert_eq!(
            chip_accel, chip_stock,
            "chip RAM code is chip-bus bound regardless of CPU clock"
        );
        Ok(())
    }

    #[test]
    fn m68000_bset_on_write_only_copcon_does_not_echo_prefetch() -> Result<()> {
        use crate::chipset::agnus::AgnusRevision;

        for revision in [AgnusRevision::Ocs, AgnusRevision::Ecs8372Rev4] {
            let mut machine = machine_with_program(
                0x100,
                &[
                    0x08F9, 0x0000, 0x00DF, 0xF02E, // BSET #0,COPCON
                    0x7000, 0x7000, // MOVEQ #0,D0
                ],
            )?;
            machine.bus_mut().set_agnus_revision(revision);
            machine.step_slice(1)?;
            // With DMA idle the byte reads as $FF. Mirroring the written
            // byte sets CDANG (bit 1), even though BSET targets bit 0.
            assert_eq!(machine.bus().agnus.copcon, 2);
        }
        Ok(())
    }

    #[test]
    fn cpu_bus_timing_charges_custom_register_word_bus_cycles() -> Result<()> {
        // Custom-register ($DFFxxx) accesses are now routed through the
        // contended chip bus (grant_cpu_bus_access with CpuBusAccessKind::Custom)
        // like chip-RAM accesses: 2 cck per word plus any contention waits. The
        // opcode and address prefetches come from ROM (external, 2 cck/word).
        //
        // Custom accesses pay the same chip-bus cost as chip-RAM accesses
        // (custom_read/custom_write grant the slot exactly once).
        assert_single_instruction_timing(
            "custom register word read",
            run_rom_instruction(&[0x3039, 0x00DF, 0xF002])?,
            8,
            12,
        );
        assert_single_instruction_timing(
            "custom register long read",
            run_rom_instruction(&[0x2039, 0x00DF, 0xF002])?,
            10,
            14,
        );
        assert_single_instruction_timing(
            "custom register word write",
            run_rom_instruction(&[0x33FC, 0x0123, 0x00DF, 0xF180])?,
            10,
            14,
        );
        assert_single_instruction_timing(
            "custom register long write",
            run_rom_instruction(&[0x23FC, 0x0000, 0x0123, 0x00DF, 0xF180])?,
            14,
            18,
        );
        Ok(())
    }

    #[test]
    fn cpu_prefetch_probe_documents_self_modified_next_opcode_behavior() -> Result<()> {
        let mut machine = machine_with_program(
            0x0000_0100,
            &[
                0x31FC, 0x7002, 0x0106, // MOVE.W #$7002,$0106
                0x7001, // MOVEQ #1,D0, overwritten before execution.
            ],
        )?;

        let slice = machine.step_slice(2)?;

        assert_eq!(slice.instructions, 2);
        assert_eq!(
            machine.d(0),
            1,
            "the MC68000 prefetch queue (m68k Part E.1) fetched the next opcode before the MOVE's write landed, so the stale MOVEQ #1 executes -- real 68000 Class 1 self-modifying-code behavior"
        );
        assert_eq!(&machine.bus().mem.chip_ram[0x0106..0x0108], &[0x70, 0x02]);
        Ok(())
    }

    #[test]
    fn cpu_prefetch_probe_branch_refetches_self_modified_chip_ram_target() -> Result<()> {
        let mut machine = machine_with_program(
            0x0000_0100,
            &[
                0x31FC, 0x7002, 0x010A, // MOVE.W #$7002,$010A
                0x6002, // BRA.S $010A, flushing a real 68000 prefetch queue.
                0x4E71, // skipped filler
                0x7001, // MOVEQ #1,D0, branch target overwritten before fetch.
            ],
        )?;

        let slice = machine.step_slice(3)?;

        assert_eq!(slice.instructions, 3);
        assert_eq!(
            machine.d(0),
            2,
            "branch-target self-modifying code is observed after the control-flow change, matching MC68000 prefetch-flush expectations"
        );
        assert_eq!(&machine.bus().mem.chip_ram[0x010A..0x010C], &[0x70, 0x02]);
        Ok(())
    }

    // 68020+ cache / CACR characterization. The m68k backend models perfectly
    // coherent, zero-latency memory: MOVEC accepts and stores CACR/CAAR but the
    // cache-control bits have no effect, CINV/CPUSH are NOPs, and there is no
    // instruction/data cache, prefetch queue, or write buffer. These tests pin
    // that backend behavior. (The opt-in icache/dcache models in src/cache.rs
    // sit above this coherent core; see docs/internals/cpu.md "Caches".)

    #[test]
    fn movec_to_cacr_round_trips_on_68020() -> Result<()> {
        // MOVEQ #$0F,D0 ; MOVEC D0,CACR ; MOVEC CACR,D1
        let mut machine = machine_with_program_model(
            0x0000_0100,
            &[0x700F, 0x4E7B, 0x0002, 0x4E7A, 0x1002],
            CpuModel::M68020,
        )?;

        machine.step_slice(3)?;

        // The enable/freeze bits store and read back; the clear bits
        // (CEI/CI, bits 2/3) are write-only strobes that read back as
        // zero, as on real silicon.
        assert_eq!(machine.cpu.cacr, 0x03);
        assert_eq!(machine.d(1), 0x03);
        Ok(())
    }

    #[test]
    fn movec_is_illegal_on_68000() -> Result<()> {
        // The 68000 has no control registers; MOVEC traps as an illegal
        // instruction (vector 4, offset 0x10).
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0x4E7B, 0x0002]); // MOVEC D0,CACR
        write_chip_long(&mut bus, 0x10, 0x0000_0200); // illegal-instruction vector
        write_program(&mut bus, 0x0000_0200, &[0x4E71]); // handler NOP
        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.bus_mut().agnus.hpos = 0x21;

        machine.step_slice(1)?;

        assert_eq!(machine.pc(), 0x0000_0200);
        Ok(())
    }

    #[test]
    fn movec_privilege_violation_in_user_mode_on_68020() -> Result<()> {
        // MOVE #$0000,SR drops to user mode; MOVEC is supervisor-only, so the
        // following MOVEC traps to the privilege-violation vector (8, 0x20).
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0x46FC, 0x0000, 0x4E7B, 0x0801]); // MOVE #0,SR ; MOVEC D0,VBR
        write_chip_long(&mut bus, 0x20, 0x0000_0200);
        write_program(&mut bus, 0x0000_0200, &[0x4E71]);
        let mut machine = M68kMachine::new(bus, CpuModel::M68020, false)?;
        machine.bus_mut().agnus.hpos = 0x21;

        machine.step_slice(2)?;

        assert_eq!(machine.pc(), 0x0000_0200);
        // The exception returned the CPU to supervisor mode.
        assert_ne!(machine.sr() & 0x2000, 0);
        Ok(())
    }

    #[test]
    fn enabling_instruction_cache_does_not_stale_self_modified_code() -> Result<()> {
        // Enable the 68020 instruction cache via CACR, then overwrite the next
        // opcode. A real 68020 with the I-cache enabled could execute the stale
        // cached MOVEQ #1 until a CINV; the coherent backend always runs the
        // freshly written MOVEQ #2. This is the one real fidelity difference,
        // and it is the safe direction (correct software flushes with CINV).
        let mut machine = machine_with_program_model(
            0x0000_0100,
            &[
                0x7001, // MOVEQ #1,D0
                0x4E7B, 0x0002, // MOVEC D0,CACR (enable instruction cache)
                0x31FC, 0x7202, 0x010C, // MOVE.W #$7202,$010C  (-> MOVEQ #2,D1)
                0x7201, // MOVEQ #1,D1 at $010C, overwritten before execution
            ],
            CpuModel::M68020,
        )?;

        machine.step_slice(4)?;

        assert_eq!(machine.cpu.cacr, 1, "instruction cache enable bit latched");
        assert_eq!(
            machine.d(1),
            2,
            "self-modified code is seen immediately; the backend has no stale instruction cache"
        );
        Ok(())
    }

    #[test]
    fn cinv_takes_line_f_on_68030() -> Result<()> {
        // CINV/CPUSH are 68040 instructions; the 68030 (whose cache control
        // is CACR-based) raises Line-F for them (cputest-verified).
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0xF4D8]); // CINVA BC
        write_chip_long(&mut bus, 0x0000_002C, 0x0000_0200); // Line-F vector
        write_program(&mut bus, 0x0000_0200, &[0x7007]); // MOVEQ #7,D0
        let mut machine = M68kMachine::new(bus, CpuModel::M68030, false)?;
        machine.bus_mut().agnus.hpos = 0x21;

        let slice = machine.step_slice(2)?;

        assert!(!slice.stopped);
        assert_eq!(machine.d(0), 7, "Line-F handler must run");
        assert_eq!(machine.pc(), 0x0000_0202);
        Ok(())
    }

    #[test]
    fn movec_sets_vbr_and_redirects_exception_vectors_on_68020() -> Result<()> {
        // MOVEC to VBR relocates the exception vector table; TRAP #1 must fetch
        // its handler from the new base (VBR + 0x84).
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[0x203C, 0x0000, 0x0400, 0x4E7B, 0x0801, 0x4E41], // MOVE.L #$400,D0 ; MOVEC D0,VBR ; TRAP #1
        );
        write_chip_long(&mut bus, 0x0000_0484, 0x0000_0200); // VBR(0x400) + TRAP#1 vector (0x84)
        write_program(&mut bus, 0x0000_0200, &[0x4E71]);
        let mut machine = M68kMachine::new(bus, CpuModel::M68020, false)?;
        machine.bus_mut().agnus.hpos = 0x21;

        machine.step_slice(3)?;

        assert_eq!(machine.cpu.vbr, 0x0000_0400);
        assert_eq!(machine.pc(), 0x0000_0200);
        Ok(())
    }

    #[test]
    fn subq_long_sets_zero_for_signed_bgt_loop_exit() -> Result<()> {
        let mut machine = machine_with_program(
            0x00FC_00D2,
            &[
                0x203C, 0x0002, 0x0000, // MOVE.L #$20000,D0
                0x5380, // SUBQ.L #1,D0
                0x6EFC, // BGT.S -4
                0x4E71, // NOP
            ],
        )?;

        let slice = machine.step_slice(262_145)?;

        assert!(!slice.stopped);
        assert_eq!(machine.d(0), 0);
        assert_eq!(machine.pc(), 0x00FC_00DC);
        assert_ne!(machine.sr() & 0x0004, 0);
        Ok(())
    }

    /// A stub freezer-cartridge image: `HRT!` at +4 and, at the level-7
    /// entry (+12), a handler that writes a marker word into chip RAM and
    /// returns: MOVE.W #$1234,($1000).W ; RTE.
    fn stub_cartridge() -> crate::cartridge::Cartridge {
        let mut image = vec![0u8; 0x60];
        image[4..8].copy_from_slice(b"HRT!");
        for (i, word) in [0x31FCu16, 0x1234, 0x1000, 0x4E73].iter().enumerate() {
            let at = crate::cartridge::HRTMON_ENTRY_OFFSET as usize + i * 2;
            image[at..at + 2].copy_from_slice(&word.to_be_bytes());
        }
        crate::cartridge::Cartridge::hrtmon(&image).unwrap()
    }

    #[test]
    fn demon2_nmi_runs_from_eprom_and_returns_with_the_guest_vector_intact() -> Result<()> {
        for cpu in [CpuModel::M68000, CpuModel::M68010, CpuModel::M68EC020] {
            let mut bus = test_bus_with_pc(0x100);
            write_program(&mut bus, 0x100, &[0x4e71, 0x60fc]); // NOP / BRA.S
            let mut eprom = vec![0xff; 0x40000];
            eprom[0x7c..0x80].copy_from_slice(&0x00a80100u32.to_be_bytes());
            // MOVE.W #$1234,$1000.W / RTE
            eprom[0x100..0x108].copy_from_slice(&[0x31, 0xfc, 0x12, 0x34, 0x10, 0, 0x4e, 0x73]);
            let cart = crate::cartridge::Cartridge::demon2(&eprom).unwrap();
            bus.attach_cartridge(cart);
            set_autovector(&mut bus, 7, 0x123456);
            bus.irq_latency_setting = 0;
            let mut machine = M68kMachine::new(bus, cpu, false)?;
            machine.step_slice(2)?;
            machine.cartridge_freeze()?;
            machine.step_slice(6)?;
            assert_eq!(read_chip_word(machine.bus(), 0x1000), 0x1234);
            assert_eq!(
                &machine.bus().mem.chip_ram[0x7c..0x80],
                &[0, 0x12, 0x34, 0x56]
            );
            assert!(!machine.bus().cartridge.as_ref().unwrap().entered());
        }
        Ok(())
    }

    #[test]
    fn cartridge_freeze_delivers_one_level7_interrupt_through_the_written_vector() -> Result<()> {
        use crate::cartridge::{HRTMON_BASE, HRTMON_CUSTOM_SHADOW, HRTMON_ENTRY_OFFSET};
        let mut bus = test_bus_with_pc(0x0000_0100);
        // Mask every level Paula can raise, set COLOR00 (a write the
        // cartridge shadows), then idle in a two-NOP loop the freeze
        // interrupts.
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x46FC, 0x2700, // MOVE #$2700,SR
                0x33FC, 0x0F00, 0x00DF, 0xF180, // MOVE.W #$0F00,$DFF180
                0x4E71, // $10C: NOP
                0x4E71, // $10E: NOP
                0x60FA, // $110: BRA.S $10C
            ],
        );
        bus.attach_cartridge(stub_cartridge());
        // The delivery mechanism, not the recognition latency (exercised by
        // the timing-test ROM): immediate IPL like the Paula test below.
        bus.irq_latency_setting = 0;
        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.step_slice(4)?; // SR, COLOR00, NOP, NOP
        assert_eq!(machine.pc(), 0x0000_0110);
        assert_eq!(machine.sr() & 0x0700, 0x0700);
        assert!(!machine.bus().cartridge_nmi_pending());

        // The button: the vector under VBR (0 on a 68000) now names the
        // cartridge entry, the shadows are in the bank, the interrupt waits.
        let entry = machine.cartridge_freeze().unwrap();
        assert_eq!(entry, HRTMON_BASE + HRTMON_ENTRY_OFFSET);
        assert_eq!(read_chip_long(machine.bus(), 0x7C), entry);
        assert!(machine.bus().cartridge_nmi_pending());
        let bank = machine.bus().cartridge.as_ref().unwrap().bank();
        assert_eq!(
            &bank[HRTMON_CUSTOM_SHADOW + 0x180..HRTMON_CUSTOM_SHADOW + 0x182],
            &[0x0F, 0x00],
            "the COLOR00 write reached the shadow the monitor reads"
        );

        // Taken at the next boundary despite the mask of 7: the handler in
        // the bank ran (the marker landed), RTE brought the loop back with
        // its SR, and the request was consumed at the acknowledge.
        let slice = machine.step_slice(3)?; // MOVE.W, RTE, BRA
        assert_eq!(slice.instructions, 3);
        assert_eq!(read_chip_word(machine.bus(), 0x1000), 0x1234);
        assert_eq!(machine.pc(), 0x0000_010C);
        assert_eq!(machine.sr() & 0x0700, 0x0700, "RTE restored the mask");
        assert!(!machine.bus().cartridge_nmi_pending());
        assert_eq!(machine.bus().cartridge.as_ref().unwrap().freezes(), 1);

        // Level 7 is recognised on its transition, not its level: nothing
        // re-enters the handler until the button is pressed again.
        machine.bus_mut().mem.chip_ram[0x1000..0x1002].copy_from_slice(&[0, 0]);
        machine.step_slice(30)?;
        assert_eq!(read_chip_word(machine.bus(), 0x1000), 0);
        machine.cartridge_freeze().unwrap();
        machine.step_slice(3)?;
        assert_eq!(read_chip_word(machine.bus(), 0x1000), 0x1234);
        assert_eq!(machine.bus().cartridge.as_ref().unwrap().freezes(), 2);
        Ok(())
    }

    #[test]
    fn paula_irq_autovector_acknowledge_stacks_68000_frame() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0x46FC, 0x2000]); // MOVE #$2000,SR
        write_program(&mut bus, 0x0000_0200, &[0x4E71]); // IRQ handler NOP
        set_autovector(&mut bus, 3, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        bus.paula.intreq = INT_VERTB;
        // Test the autovector MECHANISM with immediate delivery; the recognition
        // latency (default on) is exercised by the timing-test ROM, not here.
        bus.irq_latency_setting = 0;

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        let slice = machine.step_slice(2)?;

        assert_eq!(slice.instructions, 2);
        assert_eq!(machine.pc(), 0x0000_0202);
        assert_eq!(machine.a(7), 0x0007_FFF8);
        assert_eq!(read_chip_word(machine.bus(), machine.a(7)), 0x2000);
        assert_eq!(read_chip_long(machine.bus(), machine.a(7) + 2), 0x0000_0104);
        assert_eq!(machine.bus().delivered_irq_pending, INT_VERTB);
        Ok(())
    }

    /// The JIT slice must produce the same architectural result as the
    /// precise slice for plain computation: a summing loop in fast RAM
    /// ends with identical registers and PC. The 68020 exercises the
    /// batch path (through the fastmem window); the 68000 documents the
    /// precise fallback (its shared-bus float model rules the batch
    /// contract out, see `jit_fast_path_ok`).
    #[test]
    fn jit_slice_matches_precise_registers_and_pc() -> Result<()> {
        let program = [
            0x7000u16, // moveq #0,d0
            0x7231,    // moveq #49,d1
            0xD081,    // add.l d1,d0
            0x51C9, 0xFFFC, // dbra d1,<add>
            0x60FE, // bra.s *
        ];
        let pc = FAST_RAM_BASE as u32 + 0x100;
        for model in [CpuModel::M68000, CpuModel::M68020, CpuModel::M68030] {
            let run = |jit: bool| -> Result<(u32, u32, u32)> {
                let mut machine = machine_with_program_model(pc, &program, model)?;
                machine.set_jit_enabled(jit);
                let mut retired = 0usize;
                // 2 setup + 100 loop instructions; the final bra self-loop
                // absorbs whatever remains of the budget.
                while retired < 400 {
                    retired += machine.step_slice(400 - retired)?.instructions;
                }
                Ok((machine.d(0), machine.d(1), machine.pc()))
            };
            let precise = run(false)?;
            let jit = run(true)?;
            assert_eq!(precise, jit, "{model:?}");
            assert_eq!(jit.0, 1225, "{model:?}");
            assert_eq!(jit.2, pc + 10, "{model:?}");
        }
        Ok(())
    }

    /// Traps surfaced by the batch path (which never takes them itself)
    /// must be raised as real hardware exceptions, mirroring the precise
    /// path's no-op HLE policy.
    #[test]
    fn jit_mmio_after_native_prefix_observes_elapsed_chipset_time() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut program = vec![0x4e71; 512];
        program.extend([0x3039, 0x00df, 0xf006, 0x60fe]); // VHPOSR -> D0
        let run = |chunk: usize| -> Result<(u32, u64)> {
            let mut machine = machine_with_program_model(pc, &program, CpuModel::M68040)?;
            machine.set_jit_enabled(true);
            let mut retired = 0;
            while retired < 513 {
                retired += machine.step_slice(chunk.min(513 - retired))?.instructions;
            }
            Ok((machine.d(0), machine.bus().emulated_cck()))
        };
        let single = run(1)?;
        assert_ne!(single.0, 0, "beam must advance before the register read");
        assert_eq!(
            run(4096)?,
            single,
            "native prefix must precede the MMIO read"
        );
        Ok(())
    }

    #[test]
    fn jit_cia_deadline_and_mid_batch_timer_start_match_instruction_boundaries() -> Result<()> {
        use crate::chipset::paula::INT_PORTS;
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let handler = FAST_RAM_BASE as u32 + 0x1000;
        for start_in_guest in [false, true] {
            for factor in [1.0, 4.0, 80.0] {
                let run = |chunk: usize| -> Result<(u64, u32, u32)> {
                    let mut bus = test_bus_with_pc(pc);
                    let mut program = vec![0x4e71; 128];
                    if start_in_guest {
                        program.extend([0x13fc, 0x0011, 0x00bf, 0xee01]); // CIA-A CRA
                    }
                    program.push(0x60fe);
                    write_program(&mut bus, pc, &program);
                    write_program(&mut bus, handler, &[0x702a, 0x4e72, 0x2700]);
                    set_autovector(&mut bus, 2, handler);
                    bus.irq_latency_setting = 0;
                    bus.paula.intena = INT_MASTER | INT_PORTS;
                    bus.cia_a.write(4, 10);
                    bus.cia_a.write(5, 0);
                    bus.cia_a.write(13, 0x81);
                    if !start_in_guest {
                        bus.cia_a.write(14, 0x11);
                    }
                    let mut machine = M68kMachine::new(bus, CpuModel::M68040, true)?;
                    machine.set_jit_enabled(true);
                    machine.set_jit_speed_factor(factor);
                    machine.cpu.set_sr(0x2000);
                    for _ in 0..100_000 {
                        if machine.step_slice(chunk)?.stopped {
                            assert_eq!(machine.d(0), 42);
                            return Ok((machine.bus().emulated_cck(), machine.pc(), machine.a(7)));
                        }
                    }
                    panic!("CIA interrupt did not reach its handler");
                };
                assert_eq!(
                    run(4096)?,
                    run(1)?,
                    "guest_start={start_in_guest} factor={factor}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn jit_pending_irq_after_sr_unmask_matches_instruction_boundaries() -> Result<()> {
        use crate::chipset::paula::INT_SOFT;
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let handler = FAST_RAM_BASE as u32 + 0x1000;
        let run = |chunk: usize| -> Result<(u64, u32, u32)> {
            let mut bus = test_bus_with_pc(pc);
            let mut program = vec![0x4e71; 128];
            program.extend([0x46fc, 0x2000, 0x5280, 0x60fe]); // unmask, then ADDQ D0
            write_program(&mut bus, pc, &program);
            write_program(&mut bus, handler, &[0x742a, 0x4e72, 0x2700]);
            set_autovector(&mut bus, 1, handler);
            bus.irq_latency_setting = 0;
            bus.paula.intena = INT_MASTER | INT_SOFT;
            bus.paula.intreq = INT_SOFT;
            let mut machine = M68kMachine::new(bus, CpuModel::M68040, true)?;
            machine.set_jit_enabled(true);
            machine.cpu.set_sr(0x2700);
            for _ in 0..1024 {
                if machine.step_slice(chunk)?.stopped {
                    assert_eq!(
                        machine.d(0),
                        0,
                        "IRQ precedes the instruction after unmasking"
                    );
                    assert_eq!(machine.d(2), 42);
                    return Ok((machine.bus().emulated_cck(), machine.pc(), machine.a(7)));
                }
            }
            panic!("pending interrupt did not reach its handler");
        };
        assert_eq!(run(4096)?, run(1)?);
        Ok(())
    }

    /// A source that software unmasks and masks again reaches the CPU as a
    /// short pulse after both writes (`Bus::note_cpu_masked_irq_sources`). A
    /// batch must neither run past its start nor, when the SR mask drops
    /// while it lasts, run on past the instruction that dropped it. The
    /// Copper is idle, or is running display writes that the horizon looks
    /// past.
    #[test]
    fn jit_batches_take_a_request_masked_again_before_it_was_recognized() -> Result<()> {
        use crate::chipset::agnus::DMACON_DMAEN;
        use crate::chipset::copper::DMACON_COPEN;
        use crate::chipset::paula::INT_DSKBLK;
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let handler = FAST_RAM_BASE as u32 + 0x2000;
        let unmask = [0x33FC, 0x8002, 0x00DF, 0xF09A];
        let mask = [0x33FC, 0x0002, 0x00DF, 0xF09A];
        let run = |sr: u16, copper: bool, model: CpuModel, chunk: usize| -> Result<(u64, u32)> {
            let mut bus = test_bus_with_pc(pc);
            let mut program = Vec::new();
            program.extend(unmask);
            program.extend(mask);
            if sr != 0x2000 {
                program.extend([0x4E71; 8]);
                program.extend([0x46FC, 0x2000]); // MOVE #$2000,SR
            }
            program.extend([0x4E71; 512]);
            program.extend([0x4E72, 0x2700]);
            write_program(&mut bus, pc, &program);
            write_program(&mut bus, handler, &[0x702A, 0x4E72, 0x2700]);
            set_autovector(&mut bus, 1, handler);
            bus.irq_latency_setting = 6;
            bus.paula.intena = INT_MASTER;
            bus.paula.intreq = INT_DSKBLK;
            if copper {
                for at in (0x1000..0x1000 + 48 * 4).step_by(4) {
                    write_program(&mut bus, at, &[0x0180, 0x0123]);
                }
                write_program(&mut bus, 0x1000 + 48 * 4, &[0xFFFF, 0xFFFE]);
                bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
                bus.agnus.vpos = 0x40;
                bus.agnus.hpos = 0x20;
                bus.copper.jump(0x1000);
            }
            let mut machine = M68kMachine::new(bus, model, true)?;
            machine.set_jit_enabled(true);
            machine.cpu.set_sr(sr);
            for _ in 0..4096 {
                if machine.step_slice(chunk)?.stopped {
                    return Ok((machine.bus().emulated_cck(), machine.d(0)));
                }
            }
            panic!("the program never reached a STOP");
        };
        for model in [CpuModel::M68020, CpuModel::M68030, CpuModel::M68040] {
            for sr in [0x2000, 0x2700] {
                for copper in [false, true] {
                    let single = run(sr, copper, model, 1)?;
                    let case = format!("{model:?} sr={sr:#06x} copper={copper}");
                    assert_eq!(single.1, 42, "{case}: the handler runs");
                    assert_eq!(run(sr, copper, model, 4096)?, single, "{case}");
                }
            }
        }
        Ok(())
    }

    /// Random programs that mask, unmask and request interrupts under a
    /// random Copper list: every handler entry must fall on the instruction
    /// and at the beam position it does when each instruction is a slice of
    /// its own, whatever the event horizon let a batch run past.
    #[test]
    fn jit_batches_take_every_interrupt_where_single_steps_do() -> Result<()> {
        use crate::chipset::agnus::DMACON_DMAEN;
        use crate::chipset::copper::DMACON_COPEN;
        // TBE, DSKBLK, SOFT, COPER, VERTB, BLIT, RBF, DSKSYN: PORTS and EXTER
        // follow their CIA's level.
        const BITS: [u16; 8] = [1, 2, 4, 0x10, 0x20, 0x40, 0x0800, 0x1000];
        const LOG_BYTES: usize = 64 * 6;
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let handler = FAST_RAM_BASE as u32 + 0x4000;
        let log = FAST_RAM_BASE as u32 + 0x5000;
        let mut random = 0x9E37_79B9u32;
        let mut next = |below: usize| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random as usize % below
        };
        let mut entries = 0;
        for case in 0..400 {
            let mut program = vec![0x41F9, (log >> 16) as u16, log as u16]; // LEA log,A0
            while program.len() < 900 {
                let bit = BITS[next(8)];
                match next(12) {
                    0 | 1 => program.extend([0x33FC, 0x8000 | bit, 0x00DF, 0xF09A]),
                    2 | 3 => program.extend([0x33FC, bit, 0x00DF, 0xF09A]),
                    4 => program.extend([0x33FC, 0x8000 | bit, 0x00DF, 0xF09C]),
                    5 => program.extend([0x33FC, [0x4000, 0xC000][next(2)], 0x00DF, 0xF09A]),
                    6 | 7 => program.extend([0x46FC, [0x2000, 0x2000, 0x2700][next(3)]]),
                    8 => program.extend(vec![0x4E71; next(150)]),
                    _ => program.extend(vec![0x4E71; next(12)]),
                }
            }
            program.extend([0x46FC, 0x2700, 0x4E72, 0x2700]);
            let mut list = Vec::new();
            for _ in 0..next(300) {
                let bit = BITS[next(8)];
                list.extend(match next(24) {
                    0 => [((0x40 + next(6)) << 8 | next(0xE0) | 1) as u16, 0xFFFE],
                    1 => [0x009C, 0x8000 | bit],
                    2 => [0x009C, bit],
                    3 => [0x009A, [0, 0x8000][next(2)] | bit],
                    _ => [(0x0180 + next(32) * 2) as u16, 0x0123],
                });
            }
            list.extend([0xFFFF, 0xFFFE]);
            let copper = next(4) != 0;
            let hpos = next(220) as u32;
            let requested = BITS[next(8)] | BITS[next(8)];
            let model = [CpuModel::M68020, CpuModel::M68030, CpuModel::M68040][case % 3];
            let run = |chunk: usize| -> Result<(u64, u32, Vec<u8>)> {
                let mut bus = test_bus_with_pc(pc);
                write_program(&mut bus, pc, &program);
                write_program(
                    &mut bus,
                    handler,
                    &[
                        0x20EF, 0x0002, // MOVE.L 2(A7),(A0)+: the interrupted PC
                        0x30F9, 0x00DF, 0xF006, // MOVE.W VHPOSR,(A0)+
                        0x5287, // ADDQ.L #1,D7
                        0x33FC, 0x7FFF, 0x00DF, 0xF09C, // MOVE.W #$7FFF,INTREQ
                        0x4E73, // RTE
                    ],
                );
                for level in 1..=6 {
                    set_autovector(&mut bus, level, handler);
                }
                bus.irq_latency_setting = 6;
                bus.paula.intena = INT_MASTER;
                bus.paula.intreq = requested;
                write_program(&mut bus, 0x1000, &list);
                if copper {
                    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
                }
                bus.agnus.vpos = 0x40;
                bus.agnus.hpos = hpos;
                bus.copper.jump(0x1000);
                let mut machine = M68kMachine::new(bus, model, true)?;
                machine.set_jit_enabled(true);
                machine.cpu.set_sr(0x2700);
                for _ in 0..60_000 {
                    if machine.step_slice(chunk)?.stopped {
                        let log = machine.debug_read_memory(log, LOG_BYTES);
                        return Ok((machine.bus().emulated_cck(), machine.d(7), log));
                    }
                }
                panic!("case {case} never reached its STOP");
            };
            let single = run(1)?;
            entries += single.1;
            assert!(
                run(4096)? == single,
                "case {case}: {model:?} copper={copper} entries={}",
                single.1
            );
        }
        assert!(entries > 800, "{entries} interrupts");
        Ok(())
    }

    /// Code fetched from chip RAM runs in lump-billed batches with no boundary
    /// checks, so a level unmasked inside one is recognized when it ends.
    #[test]
    fn jit_chip_resident_lump_recognizes_interrupts_between_batches() -> Result<()> {
        use crate::chipset::paula::INT_SOFT;
        let pc = 0x1000u32;
        let handler = 0x2000u32;
        let run = |chunk: usize| -> Result<u32> {
            let mut bus = test_bus_with_pc(pc);
            let mut program = vec![0x4e71; 8];
            program.extend([0x46fc, 0x2000]); // unmask
            program.extend([0x5280; 8]); // ADDQ.L #1,D0
            program.push(0x60fe);
            write_program(&mut bus, pc, &program);
            write_program(&mut bus, handler, &[0x742a, 0x4e72, 0x2700]);
            set_autovector(&mut bus, 1, handler);
            bus.irq_latency_setting = 0;
            bus.paula.intena = INT_MASTER | INT_SOFT;
            bus.paula.intreq = INT_SOFT;
            let mut machine = M68kMachine::new(bus, CpuModel::M68020, true)?;
            machine.set_jit_enabled(true);
            machine.cpu.set_sr(0x2700);
            for _ in 0..1024 {
                if machine.step_slice(chunk)?.stopped {
                    assert_eq!(machine.d(2), 42);
                    return Ok(machine.d(0));
                }
            }
            panic!("pending interrupt did not reach its handler");
        };
        assert_eq!(run(1)?, 0, "one-instruction slices take it at once");
        assert_eq!(run(4096)?, 8, "the lump finishes before the handler");
        Ok(())
    }

    #[test]
    fn jit_slice_takes_trap_exceptions() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut bus = test_bus_with_pc(pc);
        write_program(&mut bus, pc, &[0x4E40]); // trap #0
        write_program(&mut bus, 0x0000_0200, &[0x702A, 0x60FE]); // moveq #42,d0; bra.s *
        write_chip_long(&mut bus, 0x80, 0x0000_0200); // TRAP #0 vector
        let mut machine = M68kMachine::new(bus, CpuModel::M68020, true)?;
        machine.set_jit_enabled(true);
        machine.step_slice(8)?;
        assert_eq!(machine.d(0), 42);
        assert_eq!(machine.pc(), 0x0000_0202);
        Ok(())
    }

    /// A JIT machine takes interrupts from the live level, so its bus
    /// accesses keep no IPL sample. Switching JIT off takes one, for the
    /// precise core's first boundary.
    #[test]
    fn jit_bus_accesses_keep_no_ipl_sample_until_jit_is_switched_off() -> Result<()> {
        let mut bus = test_bus_with_pc(0x1000);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        bus.irq_latency_setting = 0;
        let mut machine = M68kMachine::new(bus, CpuModel::M68040, true)?;
        machine.cpu.set_sr(0x2000);

        // The precise core samples on a chip-RAM access.
        machine.bus.bus.paula.intreq |= INT_VERTB;
        let _ = AddressBus::read_word(&mut machine.bus, 0x2000);
        assert_eq!(machine.bus.sampled_irq_level, 3);

        machine.bus.bus.paula.intreq &= !INT_VERTB;
        let _ = AddressBus::read_word(&mut machine.bus, 0x2000);
        assert_eq!(machine.bus.sampled_irq_level, 0);

        machine.set_jit_enabled(true);
        machine.bus.bus.paula.intreq |= INT_VERTB;
        let _ = AddressBus::read_word(&mut machine.bus, 0x2000);
        assert_eq!(machine.bus.sampled_irq_level, 0);

        machine.set_jit_enabled(false);
        assert_eq!(machine.bus.sampled_irq_level, 3);
        Ok(())
    }

    /// A JIT machine keeps no IPL sample, so the state it writes carries
    /// the level a sample taken at the save would latch. Resumed by the
    /// precise core just after the guest unmasked a pending interrupt, the
    /// interrupt is taken before the next instruction, as it is when JIT is
    /// switched off on the live machine.
    #[test]
    fn jit_state_resumed_by_the_precise_core_takes_an_unmasked_interrupt_first() -> Result<()> {
        let code = FAST_RAM_BASE as u32 + 0x100;
        let handler = code + 0x200;
        let make = |jit: bool| -> Result<M68kMachine> {
            let mut bus = test_bus_with_pc(code);
            write_program(
                &mut bus,
                code,
                &[
                    0x46fc, 0x2000, // MOVE.W #$2000,SR
                    0x722a, // MOVEQ #42,D1
                    0x4e71, // NOP
                    0x4e71, // NOP
                ],
            );
            write_program(&mut bus, handler, &[0x4e72, 0x2700]); // STOP #$2700
            set_autovector(&mut bus, 3, handler);
            bus.paula.intena = INT_MASTER | INT_VERTB;
            let mut machine = M68kMachine::new(bus, CpuModel::M68040, true)?;
            machine.cpu.set_sr(0x2700);
            machine.set_jit_enabled(jit);
            Ok(machine)
        };
        let mut live = make(true)?;
        // The request arrives once JIT is on: the last sample the machine
        // took, while it was being built, saw no interrupt.
        assert_eq!(live.bus.sampled_irq_level, 0);
        live.bus.bus.paula.intreq |= INT_VERTB;
        assert_eq!(live.step_slice(1)?.instructions, 1);
        assert_eq!(live.bus.sampled_irq_level, 0);
        assert_eq!(
            live.pc(),
            code + 4,
            "MOVE to SR ran, the interrupt is pending"
        );
        let mut saved = Vec::new();
        live.write_state(&mut saved)?;

        let mut precise = make(false)?;
        precise.apply_state(&mut &saved[..])?;
        precise.step_slice(1)?;
        assert_eq!(precise.cpu.d(1), 0, "the handler runs before MOVEQ");
        assert!((handler..=handler + 4).contains(&precise.pc()));

        // The live machine agrees when its JIT is switched off instead.
        live.set_jit_enabled(false);
        live.step_slice(1)?;
        assert_eq!(live.cpu.d(1), 0);
        assert!((handler..=handler + 4).contains(&live.pc()));
        Ok(())
    }

    #[cfg(all(feature = "cpu-jit", not(target_family = "wasm")))]
    #[test]
    fn native_fast_ram_poll_resumes_after_vertical_blank_interrupt() -> Result<()> {
        let poll = FAST_RAM_BASE as u32 + 0x100;
        let flag = poll + 0x100;
        let handler = poll + 0x200;
        let run = |chunk: usize| -> Result<(usize, u64)> {
            let mut bus = test_bus_with_pc(poll);
            write_program(
                &mut bus,
                poll,
                &[
                    0x4a10, // TST.B (A0)
                    0x67fc, // BEQ.S back to TST
                    0x4e72, 0x2700, // STOP #$2700
                ],
            );
            write_program(
                &mut bus,
                handler,
                &[
                    0x10bc, 1, // MOVE.B #1,(A0)
                    0x33fc, INT_VERTB, 0x00df, 0xf09c, // clear VERTB in INTREQ
                    0x4e73, // RTE to the interrupted poll
                ],
            );
            set_autovector(&mut bus, 3, handler);
            bus.paula.intena = INT_MASTER | INT_VERTB;
            bus.irq_latency_setting = 0;
            let mut machine = M68kMachine::new(bus, CpuModel::M68040, true)?;
            machine.set_jit_enabled(true);
            machine.cpu.set_a(0, flag);
            machine.cpu.set_sr(0x2000);
            // Leave enough time before the actual beam wrap to compile the poll.
            let agnus = &mut machine.bus_mut().agnus;
            agnus.vpos = agnus.current_frame_lines() - 3;
            let mut retired = 0;
            while retired < 8192 {
                let slice = machine.step_slice(chunk.min(8192 - retired))?;
                assert!(
                    slice.instructions > 0 || slice.stopped,
                    "CPU made no progress"
                );
                retired += slice.instructions;
                if slice.stopped {
                    assert_eq!(machine.pc(), poll + 8);
                    assert_eq!(machine.bus.peek_byte(flag), 1);
                    return Ok((retired, machine.bus().emulated_cck()));
                }
            }
            panic!("fast-RAM poll did not observe the interrupt handler's write");
        };
        // A single-instruction budget gives the reference interrupt boundary.
        // A native batch must exit the poll at the same instruction and CCK.
        assert_eq!(run(JIT_BATCH_INSTRUCTIONS)?, run(1)?);
        Ok(())
    }

    /// The two motherboard IDE ports: (data register, status register).
    const GAYLE_IDE: (u32, u32) = (0x00DA_2000, 0x00DA_201C);
    const A4000_IDE: (u32, u32) = (0x00DD_2020, 0x00DD_203E);

    fn ide_test_image(sectors: usize) -> (std::path::PathBuf, Vec<u8>) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "copperline-cpu-ide-{}-{}.hdf",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let data: Vec<u8> = (0..sectors * crate::ata::SECTOR_SIZE)
            .map(|i| (i * 7 + i / 251) as u8)
            .collect();
        std::fs::write(&path, &data).unwrap();
        (path, data)
    }

    fn attach_test_ide(bus: &mut Bus, port: (u32, u32), path: &std::path::Path) {
        let drive = crate::ata::IdeDrive::open(path, 0, None, 0, crate::diskimage::FileSystem::FFS)
            .unwrap();
        if port == GAYLE_IDE {
            let mut gayle = crate::gayle::Gayle::new(0xD1);
            gayle.attach_drive(0, drive);
            bus.attach_gayle(gayle);
        } else {
            let mut ide = crate::ide_a4000::IdeA4000::new();
            ide.attach_drive(0, drive);
            bus.attach_ide_a4000(ide);
        }
    }

    /// Issue a one-command transfer of `count` sectors from LBA 0.
    fn issue_ide_command(bus: &mut Bus, port: (u32, u32), command: u8, count: u8) {
        // The task file sits at the same stride from the data register as
        // the status register does, on both ports.
        let stride = (port.1 & !1).wrapping_sub(port.0 & !1) / 7;
        let regs = [(2, u32::from(count)), (3, 0), (4, 0), (5, 0), (6, 0x40)];
        for (reg, value) in regs.into_iter().chain([(7, u32::from(command))]) {
            let addr = (port.1 & !1) - stride * (7 - reg) + (port.1 & 1);
            if let Some(gayle) = bus.gayle.as_mut() {
                gayle.write(addr, 1, value);
            } else {
                bus.ide_a4000.as_mut().unwrap().write(addr, 1, value);
            }
        }
    }

    /// Inside a DRQ block a data-register cycle only steps the drive's
    /// buffer, so the batch path carries on past it and owes the chipset the
    /// time. The word that ends the block, another access to a device and
    /// the deadline all bring the chipset up to date and end the batch.
    #[test]
    fn jit_batch_continues_across_data_words_inside_a_drq_block() -> Result<()> {
        const READ_SECTORS: u8 = 0x20;
        const SR: u16 = 0x2000;
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let (path, image) = ide_test_image(1);
        let word = |i: usize| u16::from_be_bytes([image[i * 2], image[i * 2 + 1]]);
        for port in [GAYLE_IDE, A4000_IDE] {
            let mut machine = machine_with_program_model(pc, &[0x4e71], CpuModel::M68030)?;
            machine.set_jit_enabled(true);
            let bus = &mut machine.bus;
            attach_test_ide(&mut bus.bus, port, &path);
            issue_ide_command(&mut bus.bus, port, READ_SECTORS, 1);
            bus.bus.set_cpu_bus_arbitration_enabled(true);
            bus.bus.begin_cpu_slice();
            bus.begin_test_jit_batch();
            assert!(!bus.note_jit_batch_boundary(1, pc, SR));

            // The first word is an ordinary access: it finds the register.
            assert_eq!(bus.read_word(port.0), word(0));
            assert_eq!(bus.jit_data_port, Some(port.0));
            assert!(bus.note_jit_batch_boundary(2, pc, SR));

            // The rest of the block runs on, on borrowed time.
            bus.jit_bus_boundary = false;
            assert_eq!(bus.read_word(port.0), word(1));
            let start = bus.bus.emulated_cck();
            assert!(!bus.note_jit_batch_boundary(3, pc, SR));
            assert_eq!(
                bus.read_long(port.0),
                u32::from(word(2)) << 16 | u32::from(word(3))
            );
            assert!(!bus.note_jit_batch_boundary(4, pc, SR));
            assert_eq!(bus.bus.emulated_cck(), start, "the chipset waits");
            bus.settle_jit_data_port();
            assert_eq!(bus.bus.emulated_cck(), start + 6, "two clocks a word");

            // An access to anything else settles first and drops the latch.
            assert_eq!(bus.read_word(port.0), word(4));
            let start = bus.bus.emulated_cck();
            bus.read_byte(port.1);
            assert!(bus.bus.emulated_cck() >= start + 4);
            assert_eq!(bus.jit_data_port, None);
            assert!(bus.note_jit_batch_boundary(5, pc, SR));

            // The word that ends the block is an ordinary access again: it
            // completes the command, and the register is no longer open.
            for i in 5..256 {
                bus.jit_bus_boundary = false;
                assert_eq!(bus.read_word(port.0), word(i), "word {i}");
                assert_eq!(bus.jit_bus_boundary, i == 5 || i == 255, "word {i}");
            }
            assert_eq!(bus.jit_data_port, None);
            assert_eq!(bus.read_byte(port.1) & crate::ata::ST_DRQ, 0);

            // The first boundary past the deadline ends the batch.
            issue_ide_command(&mut bus.bus, port, READ_SECTORS, 1);
            bus.begin_test_jit_batch();
            bus.jit_bus_boundary = false;
            bus.read_word(port.0);
            bus.jit_bus_boundary = false;
            let now = bus.bus.emulated_cck();
            if let Some(JitBatchTiming::Multiple(timing)) = bus.jit_batch.as_mut() {
                timing.set_test_deadline(now + 7, 4);
            }
            let mut retired = 0;
            for _ in 0..3 {
                bus.read_word(port.0);
                retired += 1;
                assert!(!bus.note_jit_batch_boundary(retired, pc, SR));
            }
            bus.read_word(port.0);
            assert!(bus.note_jit_batch_boundary(retired + 1, pc, SR));
            assert_eq!(bus.bus.emulated_cck(), now);

            // The cycles an instruction made are set against its own clocks
            // when it retires, whether the chipset has had them or not.
            issue_ide_command(&mut bus.bus, port, READ_SECTORS, 1);
            bus.begin_test_jit_batch();
            if let Some(JitBatchTiming::Multiple(timing)) = bus.jit_batch.as_mut() {
                timing.set_test_clock();
            }
            bus.jit_data_port = None;
            let start = bus.bus.emulated_cck();
            bus.read_word(port.0); // ordinary
            bus.read_word(port.0); // owed
            assert_eq!(bus.bus.emulated_cck(), start + 2);
            bus.sync_jit_batch(3, pc);
            assert_eq!(bus.bus.emulated_cck(), start + 4);
            bus.sync_jit_batch(8, pc);
            assert_eq!(bus.bus.emulated_cck(), start + 9);
            bus.read_word(port.0);
            bus.sync_jit_batch(13, pc);
            assert_eq!(bus.bus.emulated_cck(), start + 14, "five less two, and two");

            // A longword at the register's upper mirror ends in the next
            // register, so only its first half is data.
            issue_ide_command(&mut bus.bus, port, READ_SECTORS, 1);
            bus.begin_test_jit_batch();
            assert_eq!(bus.read_word(port.0 + 2), word(0));
            assert_eq!(bus.jit_data_port, Some(port.0 + 2));
            assert_eq!(bus.read_word(port.0 + 2), word(1));
            assert_eq!(bus.read_long(port.0 + 2) >> 16, u32::from(word(2)));
            assert_eq!(bus.read_word(port.0), word(3));

            // RESET puts the drives back to their power-up state.
            bus.reset_devices();
            assert_eq!(bus.jit_data_port, None);
            assert!(bus.bus.emulated_cck() >= now + 8);
            bus.jit_batch = None;
        }
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    /// Whole transfers through the data register leave the machine in the
    /// state they leave it in when every word is an ordinary access: the
    /// same data, beam position, device state and drive light, and drive,
    /// timer and vertical-blank interrupts taken at the same word of the
    /// transfer.
    #[test]
    fn jit_data_runs_leave_the_state_of_ordinary_accesses() -> Result<()> {
        const READ_SECTORS: u8 = 0x20;
        const WRITE_SECTORS: u8 = 0x30;
        const SECTORS: usize = 12;
        const TO_CHIP: u16 = 0x3890;
        const BUFFER: u32 = FAST_RAM_BASE as u32 + 0x4000;
        const LOG_END: u32 = FAST_RAM_BASE as u32 + 0xF000;
        const HANDLER: u32 = FAST_RAM_BASE as u32 + 0x800;
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let (path, image) = ide_test_image(SECTORS);

        // One sector's worth of copying, and how often it repeats.
        struct Case {
            name: &'static str,
            command: u8,
            body: Vec<u16>,
            repeats: u16,
            chip_buffer: bool,
            // Read the status register before each sector.
            poll: bool,
        }
        let case = |name, command, body: Vec<u16>, repeats, chip_buffer| Case {
            name,
            command,
            body,
            repeats,
            chip_buffer,
            poll: true,
        };
        // From the last word of a sector straight to the first of the next:
        // the interrupt the drive raises between them finds no other access.
        let unpolled = |name, command, body: Vec<u16>, repeats| Case {
            poll: false,
            ..case(name, command, body, repeats, false)
        };
        let cases = [
            // MOVE.W (A0),(A1)+ sixteen times.
            case("read words", READ_SECTORS, vec![0x32D0; 16], 16, false),
            // MOVE.L (A0),(A1)+
            case("read longs", READ_SECTORS, vec![0x22D0; 8], 16, false),
            // MOVE.W (A0),D0; ADD.W D0,D3; MOVE.W D0,(A1)+
            case(
                "read and add",
                READ_SECTORS,
                [0x3010, 0xD640, 0x32C0].repeat(16),
                16,
                false,
            ),
            // One word to a pass, so that a trace covers the loop.
            case("read one word", READ_SECTORS, vec![0x32D0], 256, false),
            // Every store is a chip-bus access between two data cycles.
            case("read to chip RAM", READ_SECTORS, vec![0x32D0; 16], 16, true),
            // Three words to fast RAM, then MOVE.W (A0),(A4) to chip RAM: a
            // chip-bus access inside an instruction that made a data cycle.
            case(
                "read to both",
                READ_SECTORS,
                [0x32D0, 0x32D0, 0x32D0, TO_CHIP].repeat(4),
                16,
                false,
            ),
            // MOVE.W (A1)+,(A0) and MOVE.L (A1)+,(A0)
            case("write words", WRITE_SECTORS, vec![0x3099; 16], 16, false),
            case("write longs", WRITE_SECTORS, vec![0x2099; 8], 16, false),
            case("write one word", WRITE_SECTORS, vec![0x3099], 256, false),
            unpolled("read on, words", READ_SECTORS, vec![0x32D0; 16], 16),
            unpolled("read on, longs", READ_SECTORS, vec![0x22D0; 8], 16),
            unpolled("read on, one word", READ_SECTORS, vec![0x32D0], 256),
            unpolled("write on, words", WRITE_SECTORS, vec![0x3099; 16], 16),
            unpolled("write on, longs", WRITE_SECTORS, vec![0x2099; 8], 16),
        ];

        let run = |case: &Case,
                   port: (u32, u32),
                   speed: f64,
                   chunk: usize,
                   settling: bool,
                   fast: bool| {
            std::fs::write(&path, &image)?;
            let buffer = if case.chip_buffer { 0x1_0000 } else { BUFFER };
            let mut program = vec![0x46FC, 0x2000]; // MOVE #$2000,SR
            for (reg, value) in [(0x11, 0x81), (0x04, 0x60), (0x05, 0x00), (0x0E, 0x11)] {
                // MOVE.B #value,CIA-A: timer A, continuous, interrupting.
                let addr = 0x00BF_E001 | reg << 8;
                let reg_icr = 0x00BF_ED01;
                let addr: u32 = if reg == 0x11 { reg_icr } else { addr };
                program.extend([0x13FC, value, (addr >> 16) as u16, addr as u16]);
            }
            for (opcode, addr) in [(0x41F9, port.0), (0x43F9, buffer), (0x45F9, port.1)] {
                program.extend([opcode, (addr >> 16) as u16, addr as u16]); // LEA addr,A0-A2
            }
            program.extend([0x47F9, (LOG_END >> 16) as u16, LOG_END as u16]); // LEA log,A3
            program.push(0x7400 | (SECTORS as u16 - 1)); // MOVEQ #SECTORS-1,D2
            program.extend(if case.poll {
                [0x0812, 3, 0x67FA] // sector: BTST #3,(A2); BEQ.S sector
            } else {
                [0x4E71; 3] // sector: NOP
            });
            program.extend([0x323C, case.repeats - 1]); // MOVE.W #repeats-1,D1
            program.extend(&case.body);
            let body = 2 * case.body.len() as i16;
            program.extend([0x51C9, (-body - 2) as u16]); // DBF D1,body
            program.extend([0x51CA, (-body - 16) as u16]); // DBF D2,sector
            program.extend([0x4E72, 0x2700]); // STOP #$2700

            let mut bus = test_bus_with_pc(pc);
            write_program(&mut bus, pc, &program);
            if case.command == WRITE_SECTORS {
                let words: Vec<u16> = image
                    .chunks(2)
                    .map(|pair| !u16::from_be_bytes([pair[0], pair[1]]))
                    .collect();
                write_program(&mut bus, buffer, &words);
            }
            write_program(
                &mut bus,
                HANDLER,
                &[
                    0x2709, // MOVE.L A1,-(A3)
                    0x3739,
                    0x00DF,
                    0xF006, // MOVE.W VHPOSR,-(A3)
                    0x4A39,
                    0x00BF,
                    0xED01, // TST.B CIA-A ICR
                    0x4A12, // TST.B (A2): the drive drops INTRQ
                    0x13FC,
                    0,
                    0x00DA,
                    0x9000, // MOVE.B #0 to Gayle's interrupt latch
                    0x33FC,
                    INT_VERTB | INT_PORTS,
                    0x00DF,
                    0xF09C, // clear them
                    0x4E73, // RTE
                ],
            );
            set_autovector(&mut bus, 2, HANDLER);
            set_autovector(&mut bus, 3, HANDLER);
            bus.paula.intena = INT_MASTER | INT_VERTB | INT_PORTS;
            attach_test_ide(&mut bus, port, &path);
            if let Some(gayle) = bus.gayle.as_mut() {
                gayle.write(0x00DA_A000, 1, 0x80); // admit the IDE interrupt
            }
            issue_ide_command(&mut bus, port, case.command, SECTORS as u8);
            let mut machine = M68kMachine::new(bus, CpuModel::M68030, false)?;
            machine.set_jit_enabled(true);
            machine.set_jit_speed_factor(speed);
            machine.cpu.set_a(4, 0x2_0000);
            let agnus = &mut machine.bus_mut().agnus;
            agnus.vpos = agnus.current_frame_lines() - 3;
            if settling {
                // DF0 stepped and let go: its controller goes idle, and
                // stops counting time, during the transfer.
                let bus = machine.bus_mut();
                for prb in [0xF5, 0xF4, 0xF5, 0xFF] {
                    bus.floppy.write_prb(prb); // CIA-B port B
                }
                let idle = bus.floppy.cck_until_idle().expect("the head is settling");
                bus.set_cpu_bus_arbitration_enabled(true);
                bus.advance_cpu_internal_cycles(idle - 2000);
                bus.flush_timed_devices();
                bus.flush_timed_devices();
                assert!(bus.floppy.cck_until_idle().is_some());
            }
            if !fast {
                // Any armed memory watch sees each access for itself.
                machine.bus_mut().set_ui_mem_watches(&[0x0000_0400]);
            }
            let (mut latched, mut slices) = (0, 0);
            let mut states = Vec::new();
            while !machine.step_slice(chunk)?.stopped {
                latched += u32::from(machine.bus.jit_data_port.is_some());
                slices += 1;
                if slices <= 4 {
                    // Early enough to be in the middle of a sector. The CPU
                    // core is compared by its registers here: what it keeps
                    // for fault recovery (`dar_save`, `sr_save` and the last
                    // written operand) depends on whether the last
                    // instructions ran from a compiled trace.
                    let cpu = &machine.cpu;
                    let regs = (cpu.dar, cpu.pc, cpu.get_sr(), machine.runtime_state());
                    serialize_component(&mut states, &regs, "registers")?;
                    serialize_component(&mut states, &machine.bus.bus, "bus")?;
                }
                assert!(slices < 100_000, "{}: never finished", case.name);
            }
            let regs: Vec<u32> = (0..8)
                .map(|n| machine.d(n))
                .chain((0..8).map(|n| machine.a(n)))
                .collect();
            let logged = LOG_END - machine.a(3);
            let moved: Vec<u8> = (0..image.len() as u32)
                .map(|i| machine.bus.peek_byte(buffer + i))
                .collect();
            machine.write_state(&mut states)?;
            drop(machine);
            let disk = std::fs::read(&path)?;
            anyhow::Ok((regs, logged, latched, moved, disk, states))
        };

        for case in &cases {
            // Clocks from a stock accelerator to far beyond one: many data
            // words fit a batch at the top, only a few at the bottom.
            for (port, speed, chunk, settling) in [
                (GAYLE_IDE, 1.0, 97, false),
                (GAYLE_IDE, 1.0, 4096, false),
                (GAYLE_IDE, 7.3, 997, false),
                (GAYLE_IDE, 176.0, 997, false),
                (GAYLE_IDE, 176.0, 100_000, false),
                (GAYLE_IDE, 1.0, 97, true),
                (GAYLE_IDE, 176.0, 997, true),
                (A4000_IDE, 176.0, 997, false),
            ] {
                let what = format!(
                    "{} at {speed}x by {chunk}, {port:X?}, settling {settling}",
                    case.name
                );
                let ordinary = run(case, port, speed, chunk, settling, false)?;
                let fast = run(case, port, speed, chunk, settling, true)?;
                assert_eq!(ordinary.0, fast.0, "{what}: registers");
                assert_eq!(ordinary.3, fast.3, "{what}: memory");
                assert_eq!(ordinary.4, fast.4, "{what}: disk");
                assert!(ordinary.5 == fast.5, "{what}: machine state");
                assert!(fast.1 > 12, "{what}: interrupts during the transfer");
                assert_eq!(ordinary.2, 0, "{what}: the reference has no latch");
                // The latch is looked at between slices, so only short ones
                // are sure to catch it.
                if chunk < 100 && !case.chip_buffer && !case.body.contains(&TO_CHIP) {
                    assert!(fast.2 > 0, "{what}: the data run was used");
                }
                let inverted: Vec<u8> = image.iter().map(|byte| !byte).collect();
                if case.command == WRITE_SECTORS {
                    assert_eq!(fast.4, inverted, "{what}: written data");
                } else if !case.body.contains(&TO_CHIP) {
                    assert_eq!(fast.3, image, "{what}: read data");
                }
            }
        }
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    /// A device interrupt raised while the JIT spins inside the fastmem
    /// window (no bus accesses at all) is still recognized at the next
    /// slice boundary and its autovector exception taken.
    #[test]
    fn jit_slice_delivers_device_interrupts() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut bus = test_bus_with_pc(pc);
        write_program(&mut bus, pc, &[0x46FC, 0x2000, 0x60FE]); // move #$2000,SR; bra.s *
        write_program(&mut bus, 0x0000_0200, &[0x702A, 0x60FE]); // moveq #42,d0; bra.s *
        set_autovector(&mut bus, 3, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        let mut machine = M68kMachine::new(bus, CpuModel::M68020, true)?;
        machine.set_jit_enabled(true);
        machine.step_slice(64)?;
        assert_eq!(machine.pc(), pc + 4, "spinning with no interrupt pending");
        machine.bus_mut().paula.intreq = INT_VERTB;
        machine.step_slice(64)?;
        assert_eq!(machine.d(0), 42, "handler must have run");
        Ok(())
    }

    /// Every CPU-level diagnostic observer is serviced only by the precise
    /// loop, the single-word CPU write watch included: arming one on a JIT
    /// machine must take it off the batch path, and it must count as an
    /// armed hook for the fallback warning.
    #[test]
    fn jit_memw_hook_forces_the_precise_loop() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut bus = test_bus_with_pc(pc);
        write_program(&mut bus, pc, &[0x60FE]); // bra.s *
        let mut machine = M68kMachine::new(bus, CpuModel::M68020, true)?;
        machine.set_jit_enabled(true);
        assert!(!machine.debug_hooks_armed());
        assert!(machine.jit_fast_path_ok());
        machine.arm_diagnostic_hooks(DiagnosticHooks {
            memw_addr: Some(0x0000_0400),
            ..DiagnosticHooks::default()
        });
        assert!(machine.debug_hooks_armed());
        assert!(!machine.jit_fast_path_ok());
        machine.arm_diagnostic_hooks(DiagnosticHooks::default());
        assert!(
            machine.jit_fast_path_ok(),
            "disarming restores the batch path"
        );
        Ok(())
    }

    /// An FPU-less 68040 always runs the precise loop (the host shim covers
    /// its missing FPU), which is a model property and not an armed hook:
    /// the JIT fallback warning must not claim a debugger changed the
    /// timeline of an undebugged run.
    #[test]
    fn fpu_less_68040_shim_is_not_a_debug_hook() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut bus = test_bus_with_pc(pc);
        write_program(&mut bus, pc, &[0x60FE]); // bra.s *
        let mut machine = M68kMachine::new(bus, CpuModel::M68040, false)?;
        machine.set_jit_enabled(true);
        assert!(
            !machine.jit_fast_path_ok(),
            "the FPU shim keeps the precise loop"
        );
        assert!(!machine.debug_hooks_armed());
        Ok(())
    }

    /// A chip-RAM-resident loop under JIT must run at CPU speed once the
    /// instruction-cache model holds it, not pay chip-bus arbitration on
    /// every fetch: bypassing the cache models made a fast-RAM-less
    /// Workbench measure 3x SLOWER under JIT than under the precise core
    /// (SysInfo Dhrystones 1667 vs 5503 on a 50 MHz 68040).
    #[test]
    fn jit_chip_resident_loop_runs_at_cpu_speed_with_icache() -> Result<()> {
        let program = [
            0x7001u16, // moveq #1,d0 (CACR.EI, as the OS sets at boot)
            0x4E7B, 0x0002, // movec d0,cacr
            0x7263, // moveq #99,d1
            0x4E71, // nop
            0x51C9, 0xFFFC, // dbra d1,<nop>
            0x60FE, // bra.s *
        ];
        let run = |icache: bool| -> Result<u32> {
            let mut machine = machine_with_program_model(0x1000, &program, CpuModel::M68020)?;
            machine.set_cache_emulation(icache, false);
            machine.set_jit_enabled(true);
            let mut retired = 0usize;
            let mut device_cck = 0u32;
            while retired < 220 {
                let slice = machine.step_slice(220 - retired)?;
                retired += slice.instructions;
                device_cck += slice.bus_advanced_cck;
            }
            Ok(device_cck)
        };
        let cached = run(true)?;
        let cacheless = run(false)?;
        assert!(
            cached < 300,
            "cached chip-resident loop took {cached} cck for 220 instructions"
        );
        assert!(
            cacheless > cached * 2,
            "cache model should dominate chip-loop speed: cacheless {cacheless} vs cached {cached}"
        );
        Ok(())
    }

    /// `[cpu] speed = "fastest"` speeds the JIT up by dividing the CPU
    /// clocks it bills: the same instructions take a quarter of the clocks
    /// (and so of the chipset time) at factor 4, a fractional factor
    /// carries its remainder exactly across batches, and factor 1 is the
    /// fixed clock's unscaled billing.
    #[test]
    fn jit_speed_factor_divides_the_billed_cpu_clocks() -> Result<()> {
        let program = [0x4E71u16, 0x60FC]; // nop; bra.s <nop>
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let run = |factor: f64, chunk: usize| -> Result<(u32, u32, f64)> {
            let mut machine = machine_with_program_model(pc, &program, CpuModel::M68030)?;
            machine.set_jit_enabled(true);
            machine.set_jit_speed_factor(factor);
            let (mut clocks, mut cck) = (0u32, 0u32);
            let mut remaining = 40_960;
            while remaining != 0 {
                let budget = chunk.min(remaining);
                let slice = machine.step_slice(budget)?;
                assert_eq!(slice.instructions, budget);
                remaining -= slice.instructions;
                clocks += slice.cpu_cycles;
                cck += slice.cpu_cck;
            }
            Ok((clocks, cck, machine.jit_speed_factor()))
        };
        let (fixed_clocks, fixed_cck, fixed_factor) = run(1.0, 4096)?;
        assert_eq!(fixed_clocks, 40_960, "one clock per instruction");
        assert_eq!(fixed_factor, 1.0);
        let (fast_clocks, fast_cck, fast_factor) = run(4.0, 4096)?;
        assert_eq!(fast_factor, 4.0);
        assert_eq!(fast_clocks * 4, fixed_clocks);
        assert_eq!(fast_cck * 4, fixed_cck);
        let (third_clocks, _, _) = run(3.0, 4096)?;
        assert!(
            third_clocks.abs_diff(fixed_clocks / 3) <= 1,
            "{third_clocks} clocks at factor 3"
        );
        assert_eq!(
            run(0.5, 4096)?.0,
            fixed_clocks * 2,
            "overload backoff bills twice the clocks"
        );
        // Invalid factors fall back to the fixed clock.
        for factor in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(run(factor, 4096)?.0, fixed_clocks, "factor {factor}");
        }
        for factor in [0.5, 1.0, 1.5, 3.0, 80.0] {
            assert_eq!(run(factor, 1)?, run(factor, 4096)?, "factor={factor}");
            assert_eq!(run(factor, 63)?, run(factor, 4096)?, "factor={factor}");
        }
        Ok(())
    }

    /// The interrupt entry's CPU clocks scale with the JIT speed factor
    /// like the rest of its billing, but the entry's chip-RAM accesses (a
    /// stack in chip RAM, the vector table at VBR 0) keep their chip-bus
    /// cost: the same chip slots are granted at any factor, and a chip-RAM
    /// stack still costs the chipset time those slots take, where a
    /// fast-RAM stack gets the whole speed-up.
    #[test]
    fn jit_speed_factor_scales_interrupt_entry_clocks_but_not_chip_accesses() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let handler = FAST_RAM_BASE as u32 + 0x200;
        let fast_stack = FAST_RAM_BASE as u32 + 0x8000;
        let chip_stack = 0x0004_0000;
        // (CPU clocks billed, chipset colour clocks advanced, chip slots
        // granted to the CPU) for the slice that takes the interrupt and
        // retires the handler's first instruction.
        let run = |factor: f64, stack: u32| -> Result<(u32, u32, u64)> {
            let mut bus = test_bus_with_pc(pc);
            write_program(&mut bus, pc, &[0x46FC, 0x2000, 0x60FE]); // move #$2000,SR; bra.s *
            write_program(&mut bus, handler, &[0x4E71, 0x60FE]); // nop; bra.s *
            set_autovector(&mut bus, 3, handler);
            bus.paula.intena = INT_MASTER | INT_VERTB;
            bus.irq_latency_setting = 0;
            let mut machine = M68kMachine::new(bus, CpuModel::M68030, false)?;
            machine.set_jit_enabled(true);
            machine.debug_set_register(15, stack);
            machine.step_slice(2)?;
            machine.set_jit_speed_factor(factor);
            machine.bus_mut().paula.intreq = INT_VERTB;
            let slots_before = machine.bus().cpu_granted_chip_slots();
            let slice = machine.step_slice(1)?;
            assert_eq!(
                machine.pc(),
                handler + 2,
                "entry taken, handler NOP retired"
            );
            assert_eq!(machine.a(7), stack - 8, "format $0 frame pushed");
            Ok((
                slice.cpu_cycles,
                slice.bus_advanced_cck,
                machine.bus().cpu_granted_chip_slots() - slots_before,
            ))
        };
        let fast_1 = run(1.0, fast_stack)?;
        let fast_4 = run(4.0, fast_stack)?;
        let chip_1 = run(1.0, chip_stack)?;
        let chip_4 = run(4.0, chip_stack)?;
        // The CPU's own clocks divide by the factor wherever the stack is.
        assert!(fast_1.0 > 8, "entry billed {} clocks", fast_1.0);
        assert_eq!(fast_4.0, fast_1.0 / 4);
        assert_eq!(chip_4.0, chip_1.0 / 4);
        // The chip-bus accesses do not: the same slots at both factors,
        // and more of them with the stack in chip RAM.
        assert_eq!(fast_4.2, fast_1.2);
        assert_eq!(chip_4.2, chip_1.2);
        assert!(chip_4.2 >= fast_4.2 + 4, "{chip_4:?} vs {fast_4:?}");
        // A fast-RAM stack takes the speed-up in chipset time; a chip-RAM
        // stack still pays every granted slot.
        assert!(fast_4.1 < fast_1.1, "{fast_4:?} vs {fast_1:?}");
        assert!(chip_4.1 >= chip_4.2 as u32, "{chip_4:?}");
        assert!(chip_4.1 > fast_4.1, "{chip_4:?} vs {fast_4:?}");
        Ok(())
    }

    #[test]
    fn jit_spare_slice_yields_on_device_access_and_restores_fractional_clocks() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut m = machine_with_program_model(
            pc,
            &[0x5280, 0x33fc, 0x00f0, 0x00df, 0xf180, 0x60f4],
            CpuModel::M68030,
        )?;
        m.set_jit_enabled(true);
        assert!(m.jit_batch_path_active());
        m.set_jit_speed_factor(0.5);
        m.jit_clock_carry_q16 = 123;
        m.cpu_clock_carry = 1;
        let before = m.bus().emulated_cck();
        let burst = m.step_jit_spare_slice(4096)?;
        assert_eq!(
            burst.instructions, 2,
            "return after the first MMIO instruction"
        );
        assert!(burst.bus_advanced_cck > 0);
        assert!(m.bus().emulated_cck() > before);
        assert_eq!(m.bus().denise.palette[0], 0x00f0);
        assert_eq!(m.jit_speed_factor(), 0.5);
        assert_eq!(m.jit_clock_carry_q16, 123);
        assert_eq!(m.cpu_clock_carry, 1);
        let before = m.bus().emulated_cck();
        assert!(m.step_slice(128)?.instructions > 0);
        assert!(m.bus().emulated_cck() > before, "ordinary billing resumes");
        Ok(())
    }

    #[test]
    fn jit_spare_slice_stop_does_not_fast_forward_timers() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut m = machine_with_program_model(pc, &[0x4e72, 0x2700], CpuModel::M68030)?;
        m.set_jit_enabled(true);
        assert!(m.jit_batch_path_active());
        m.cpu.set_sr(0x2700);
        let cck = m.bus().emulated_cck();
        let cia = bincode::serialize(&m.bus().cia_a)?;
        let run = m.step_jit_spare_slice(4096)?;
        assert!(run.stopped);
        assert_eq!(run.instructions, 1);
        assert_eq!(m.bus().emulated_cck(), cck);
        assert_eq!(bincode::serialize(&m.bus().cia_a)?, cia);
        Ok(())
    }

    /// The fastmem window is only offered while nothing intercepts plain
    /// fast-RAM accesses. It covers the bank the code runs from, keeps that
    /// bank while code runs outside fast RAM, and covers the largest bank
    /// until code has run from one.
    #[test]
    fn jit_fast_mem_window_gates_and_bank_choice() -> Result<()> {
        let mut machine = machine_with_program_model(0x0100, &[0x4E71], CpuModel::M68020)?;
        // Not offered until JIT mode is on.
        assert!(machine.bus.jit_fast_mem().is_none());
        machine.set_jit_enabled(true);
        machine.bus.bus.cpu_pc = 0x0100;
        let window = machine.bus.jit_fast_mem().expect("zorro fast RAM window");
        assert_eq!(window.base, FAST_RAM_BASE as u32);
        assert_eq!(window.len, 64 * 1024);
        // A memory-write debug hook must force every access back onto the
        // bus so it keeps seeing them.
        machine.bus.dbg_memw_addr = Some(0x1234);
        assert!(machine.bus.jit_fast_mem().is_none());
        machine.bus.dbg_memw_addr = None;
        // A bigger motherboard bank does not take the window while code
        // still runs from chip RAM: the window keeps the bank it covered.
        machine.bus.bus.mem.fit_mb_ram(2 * 1024 * 1024);
        let window = machine.bus.jit_fast_mem().expect("zorro window kept");
        assert_eq!(window.base, FAST_RAM_BASE as u32);
        // Code running from motherboard RAM moves the window there, and a
        // call into ROM keeps it.
        for pc in [0x07E0_1000, ROM_BASE as u32 + 0x100] {
            machine.bus.bus.cpu_pc = pc;
            let window = machine.bus.jit_fast_mem().expect("motherboard window");
            assert_eq!(window.base, 0x07E0_0000, "pc {pc:#X}");
            assert_eq!(window.len, 2 * 1024 * 1024, "pc {pc:#X}");
        }
        // Code in the Zorro board takes it back although that bank is
        // smaller.
        machine.bus.bus.cpu_pc = FAST_RAM_BASE as u32 + 0x40;
        let window = machine.bus.jit_fast_mem().expect("zorro window");
        assert_eq!(window.base, FAST_RAM_BASE as u32);
        // Before any code has run from fast RAM, the largest bank.
        machine.bus.jit_window_bank = None;
        machine.bus.bus.cpu_pc = 0x0100;
        let window = machine.bus.jit_fast_mem().expect("largest bank");
        assert_eq!(window.base, 0x07E0_0000);
        Ok(())
    }

    /// The boundary hook runs before every decoded instruction and compares
    /// a cached interrupt level. Local instructions cannot change it; a
    /// prefix flush (which ticks devices) or a shared-bus access must refresh
    /// it before the next comparison.
    #[test]
    fn jit_boundary_hook_refreshes_interrupt_state_after_flushes_and_bus_access() -> Result<()> {
        use crate::chipset::paula::INT_SOFT;
        let mut machine =
            machine_with_program_model(FAST_RAM_BASE as u32 + 0x100, &[0x4e71], CpuModel::M68040)?;
        let bus = &mut machine.bus;
        bus.bus.irq_latency_setting = 0;
        bus.bus.paula.intena = INT_MASTER | INT_SOFT;
        let pc = FAST_RAM_BASE as u32 + 0x100;

        bus.begin_test_jit_batch();
        assert!(!bus.note_jit_batch_boundary(1, pc, 0x2000));
        bus.bus.paula.intreq = INT_SOFT;
        assert!(
            !bus.note_jit_batch_boundary(2, pc, 0x2000),
            "cached: a local instruction cannot raise INTREQ"
        );
        bus.flush_jit_batch_prefix();
        assert!(
            bus.note_jit_batch_boundary(2, pc, 0x2000),
            "a flush refreshes it"
        );
        assert!(
            !bus.note_jit_batch_boundary(2, pc, 0x2700),
            "SR masks it per call"
        );

        bus.bus.paula.intreq = 0;
        bus.begin_test_jit_batch();
        assert!(!bus.note_jit_batch_boundary(1, pc, 0x2000));
        bus.flush_jit_batch_prefix();
        assert!(!bus.note_jit_batch_boundary(1, pc, 0x2000));
        bus.bus.paula.intreq = INT_SOFT;
        // An opcode fetched from chip RAM with no new prefix to bill: only the
        // access itself can mark the cached state stale.
        bus.note_jit_bus_access(0x0000_0100, 2, jit::JitAccess::Fetch);
        assert!(
            bus.note_jit_batch_boundary(1, pc, 0x2000),
            "a shared-bus access refreshes it"
        );
        bus.jit_batch = None;
        Ok(())
    }

    /// A native batch that branches into shared-bus RAM finishes the first
    /// instruction fetched there before returning to the host. Yielding
    /// between that fetch and its dispatch would make the core fetch the
    /// opcode again, arbitrating a second chip-bus cycle for it. Slow RAM
    /// sits above fast RAM, so the forward jump starts no trace recording
    /// (whose code reads would also use the bus).
    #[test]
    fn jit_batch_entering_shared_ram_fetches_each_opcode_once() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let slow = SLOW_RAM_BASE as u32 + 0x100;
        let mut program = vec![0x4e71; 64];
        program.push(0x4ef9); // JMP slow
        program.extend([(slow >> 16) as u16, slow as u16]);
        let run = |chunk: usize| -> Result<(u32, u32, u64)> {
            let mut machine = machine_with_program_model(pc, &program, CpuModel::M68030)?;
            // MOVEQ #5,D0; ADDQ.L #1,D0; STOP #$2700
            write_program(
                &mut machine.bus.bus,
                slow,
                &[0x7005, 0x5280, 0x4e72, 0x2700],
            );
            machine.set_jit_enabled(true);
            for _ in 0..1024 {
                if machine.step_slice(chunk)?.stopped {
                    return Ok((machine.d(0), machine.pc(), machine.bus().emulated_cck()));
                }
            }
            panic!("program did not reach STOP");
        };
        let single = run(1)?;
        assert_eq!(single.0, 6);
        assert_eq!(run(4096)?, single);
        Ok(())
    }

    #[test]
    fn jit_single_instruction_batches_preserve_local_memory_cache_exclusions() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let run = |chunk, caches| -> Result<(u32, u32, u32, u64)> {
            let mut machine = machine_with_program_model(
                pc,
                &[
                    0x2039, 0x00f8, 0x0000, // MOVE.L ROM,D0
                    0x23c0, 0x07e0, 0x0000, // MOVE.L D0,motherboard RAM
                    0x2239, 0x07e0, 0x0000, // MOVE.L motherboard RAM,D1
                    0x4e72, 0x2700,
                ],
                CpuModel::M68030,
            )?;
            machine.bus.bus.mem.fit_mb_ram(2 * 1024 * 1024);
            let mb = machine.bus.bus.mem.mb_ram_base() as u32;
            assert_eq!(mb, 0x07e0_0000);
            machine.bus.bus.mem.rom[..4].copy_from_slice(&0x1234_5678u32.to_be_bytes());
            if caches {
                machine.set_cache_emulation(true, true);
                machine.cpu.cacr = CACR_ED | CACR_EI;
                machine.apply_cacr_updates();
                machine.bus.read_long(mb);
                assert!(machine
                    .bus
                    .cache_read(mb, 4, CpuBusAccessKind::Read)
                    .is_some());
            }
            machine.set_jit_enabled(true);
            for _ in 0..8 {
                if machine.step_slice(chunk)?.stopped {
                    assert_eq!(machine.d(0), 0x1234_5678);
                    assert_eq!(machine.d(1), machine.d(0));
                    if caches {
                        assert!(machine.bus.in_cache_free_window(mb, 4));
                    }
                    assert!(machine
                        .bus
                        .cache_read(mb, 4, CpuBusAccessKind::Read)
                        .is_none());
                    return Ok((
                        machine.d(0),
                        machine.d(1),
                        machine.pc(),
                        machine.bus().emulated_cck(),
                    ));
                }
            }
            panic!("program did not reach STOP");
        };
        for caches in [false, true] {
            assert_eq!(run(1, caches)?, run(4096, caches)?);
        }
        Ok(())
    }

    #[test]
    fn jit_chip_code_refreshes_cache_exclusions_after_guest_autoconfig() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let mut machine = machine_with_program_model(
            0x100,
            &[
                0x4e71, // NOP captures the original exclusions
                0x13fc, 0x0040, 0x00e8, 0x0048, // configure the new Z2 board at $400000
                0x2039, 0x0040, 0x0000, // MOVE.L newly mapped RAM,D0
                0x60fe, // BRA.S *
            ],
            CpuModel::M68030,
        )?;
        machine.bus.bus.mem.zorro.add_board_with_rom(
            BoardSpec::fast_ram(64 * 1024),
            &0x1234_5678u32.to_be_bytes(),
        )?;
        machine.set_cache_emulation(true, true);
        machine.cpu.cacr = CACR_ED | CACR_EI;
        machine.apply_cacr_updates();
        machine.bus.jit_window_bank = Some(FAST_RAM_BASE as u32);
        machine.set_jit_enabled(true);
        machine.step_slice(64)?;
        assert_eq!(machine.d(0), 0x1234_5678);
        // A lump captures its direct regions when it starts, so the new board
        // reaches the exclusions when the next batch captures them.
        machine.step_slice(64)?;
        assert!(machine.bus.in_cache_free_window(0x0040_0000, 4));
        assert!(machine
            .bus
            .cache_read(0x0040_0000, 4, CpuBusAccessKind::Read)
            .is_none());
        Ok(())
    }

    #[test]
    fn jit_chip_code_refreshes_cache_exclusions_after_backing_memory_replacement() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let mut machine = machine_with_program_model(
            0x100,
            &[0x2010, 0x60fc], // MOVE.L (A0),D0; BRA back
            CpuModel::M68030,
        )?;
        machine.bus.bus.mem.fit_mb_ram(2 * 1024 * 1024);
        machine.set_cache_emulation(true, true);
        machine.cpu.cacr = CACR_ED | CACR_EI;
        machine.apply_cacr_updates();
        machine.bus.jit_window_bank = Some(FAST_RAM_BASE as u32);
        machine.set_jit_enabled(true);
        machine.cpu.dar[8] = machine.bus.bus.mem.mb_ram_base() as u32;
        machine.step_slice(64)?;
        machine.bus.bus.mem.fit_mb_ram(4 * 1024 * 1024);
        let mb = machine.bus.bus.mem.mb_ram_base() as u32;
        machine.bus.bus.mem.mb_ram[..4].copy_from_slice(&0x8765_4321u32.to_be_bytes());
        machine.cpu.dar[8] = mb;
        machine.step_slice(64)?;
        assert_eq!(machine.d(0), 0x8765_4321);
        assert!(machine.bus.in_cache_free_window(mb, 4));
        assert!(machine
            .bus
            .cache_read(mb, 4, CpuBusAccessKind::Read)
            .is_none());
        Ok(())
    }

    #[test]
    fn jit_extra_windows_keep_rom_readonly_and_other_banks_cache_coherent() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let mut machine = machine_with_program_model(0x0100, &[0x4E71], CpuModel::M68030)?;
        machine.bus.bus.mem.fit_mb_ram(2 * 1024 * 1024);
        machine.set_cache_emulation(true, true);
        machine.cpu.cacr = CACR_ED | CACR_EI;
        machine.apply_cacr_updates();
        machine.set_jit_enabled(true);
        machine.bus.bus.cpu_pc = FAST_RAM_BASE as u32;
        machine.bus.fast_mem().unwrap();
        let mb = machine.bus.bus.mem.mb_ram_base() as u32;
        machine.bus.read_long(mb);
        assert!(machine
            .bus
            .cache_read(mb, 4, CpuBusAccessKind::Read)
            .is_some());
        let regions = machine.bus.fast_mem_regions();
        assert!(regions
            .iter()
            .flatten()
            .any(|r| r.base == ROM_BASE as u32 && !r.writable));
        assert!(regions.iter().flatten().any(|r| r.base == mb && r.writable));
        assert!(!regions.iter().flatten().any(|r| r.base == 0));
        assert!(machine
            .bus
            .cache_read(mb, 4, CpuBusAccessKind::Read)
            .is_none());
        machine.bus.read_long(mb);
        assert!(machine
            .bus
            .cache_read(mb, 4, CpuBusAccessKind::Read)
            .is_none());
        machine.bus.dbg_memw_addr = Some(mb);
        assert!(machine.bus.fast_mem_regions().iter().all(Option::is_none));
        Ok(())
    }

    /// A board that declares its boot ROM plain (`ZorroDevice::plain_rom`)
    /// has it run as local memory by the batch path: a loop executing in
    /// place from the board window computes what the precise core computes
    /// without paying a device access per opcode word. Everything else in
    /// the window, and every write, stays on the device path.
    #[test]
    fn jit_runs_a_boards_plain_boot_rom_as_local_memory() -> Result<()> {
        const BOARD: u32 = 0x00E9_0000;
        const CODE: u32 = BOARD + crate::filesys::ROM_OFFSET as u32;
        const RESULT: u32 = FAST_RAM_BASE as u32 + 0x100;
        const PROGRAM: [u16; 10] = [
            0x7000, // moveq #0,d0
            0x323C, 999,    // move.w #999,d1
            0x5280, // addq.l #1,d0
            0x51C9, 0xFFFC, // dbra d1,*-2
            0x2080, // move.l d0,(a0)
            0x60FE, // bra.s *
            0x4E71, 0x4E71,
        ];
        fn machine(jit: bool) -> Result<M68kMachine> {
            let mut bus = test_bus_with_pc(CODE);
            bus.mem
                .zorro
                .add_board_configured_at(BoardSpec::copperline_services(0), BOARD)?;
            bus.devices.push(crate::zorro_device::BoardDevice::Filesys(
                crate::filesys::FilesysBoard::new(Vec::new()),
            ));
            // The window latches guest writes, so the program goes in the
            // way a guest would put it there.
            for (idx, word) in PROGRAM.iter().enumerate() {
                let mut host = crate::zorro_device::DeviceHost::for_slot(&mut bus.mem, 0);
                crate::zorro_device::ZorroDevice::write(
                    &mut bus.devices[0],
                    crate::filesys::ROM_OFFSET as u32 + idx as u32 * 2,
                    2,
                    u32::from(*word),
                    &mut host,
                );
            }
            let mut machine = M68kMachine::new(bus, CpuModel::M68030, false)?;
            machine.bus_mut().agnus.hpos = 0x21;
            machine.set_jit_enabled(jit);
            machine.cpu.dar[8] = RESULT;
            Ok(machine)
        }
        fn run(machine: &mut M68kMachine) -> Result<u64> {
            let start = machine.bus.bus.emulated_cck();
            let mut instructions = 0;
            while instructions < 2100 {
                instructions += machine.step_slice(64)?.instructions;
            }
            Ok(machine.bus.bus.emulated_cck() - start)
        }

        let mut precise = machine(false)?;
        let precise_cck = run(&mut precise)?;
        let mut jit = machine(true)?;
        let jit_cck = run(&mut jit)?;
        for machine in [&precise, &jit] {
            assert_eq!(machine.d(0), 1000);
            assert_eq!(machine.bus.peek_long(RESULT), 1000);
        }
        // The precise core fetches every word over the expansion bus.
        assert!(precise_cck >= 2 * 2000, "precise: {precise_cck} cck");
        assert!(
            jit_cck < precise_cck / 2,
            "jit: {jit_cck} cck against precise {precise_cck}"
        );

        let rom_len = crate::filesys::FILESYS_HANDLER.len() as u32;
        let regions = jit.bus.fast_mem_regions();
        assert!(regions
            .iter()
            .flatten()
            .any(|r| r.base == CODE && r.len == rom_len && !r.writable));
        assert!(precise
            .bus
            .fast_mem_regions()
            .iter()
            .flatten()
            .all(|r| r.base != CODE));

        // A read inside the ROM bills nothing; the mount table above it and
        // a write into the ROM are device accesses, and the write lands.
        jit.bus.bus.set_cpu_bus_arbitration_enabled(true);
        let before = jit.bus.bus.emulated_cck();
        assert_eq!(jit.bus.read_word(CODE), 0x7000);
        assert_eq!(jit.bus.bus.emulated_cck(), before);
        jit.bus
            .read_word(BOARD + crate::filesys::MOUNTS_OFFSET as u32);
        let after_table = jit.bus.bus.emulated_cck();
        assert!(after_table > before);
        jit.bus.write_word(CODE + 0x40, 0x1234);
        assert!(jit.bus.bus.emulated_cck() > after_table);
        assert_eq!(jit.bus.read_word(CODE + 0x40), 0x1234);
        // An access running off the end of the ROM is not plain.
        assert!(jit.bus.board_plain_rom(CODE + rom_len - 2, 4).is_none());
        assert!(jit.bus.board_plain_rom(CODE + rom_len - 2, 2).is_some());
        Ok(())
    }

    /// The services board rebuilds its window image when its DiagPoint
    /// rings the doorbell, and the handler ROM the JIT maps is part of that
    /// image. Kickstart calls a DiagPoint from the copy of the DiagArea it
    /// made in RAM, which is chip RAM on a machine with no fast RAM, and a
    /// batch that starts there is a lump: no bus access ends it, so it runs
    /// the rest of the DiagPoint after the doorbell too. The board used to
    /// free the old image there, with the core still holding its address,
    /// and whether the rest of the DiagPoint ran or took an illegal
    /// instruction was up to the host's allocator. The image now keeps its
    /// storage, a lump reaches a board's ROM through the bus, and the JIT
    /// machine computes what the precise core computes.
    #[test]
    fn jit_lump_runs_a_diag_point_that_makes_the_board_rebuild_its_rom() -> Result<()> {
        const BOARD: u32 = 0x00EA_0000;
        const CODE: u32 = BOARD + crate::filesys::ROM_OFFSET as u32;
        // Kickstart's RAM copy of the DiagArea, and the DiagPoint in it:
        // a call to the ROM's expansion-init entry with A0 = board base and
        // A2 = the copy (guest/services/entry.s).
        const COPY: u32 = 0x0002_0000;
        const CALL: u32 = 0x0002_1000;
        const PROGRAM: [u16; 3] = [
            0x4EA8, 0x0010, // jsr 0x10(a0)
            0x60FE, // bra.s *
        ];
        // The longwords the entry relocates in the copy: four by the copy's
        // base, the last by the board's.
        const RELOCATED: [(u32, u32); 5] = [
            (0x3E, COPY),
            (0x42, COPY),
            (0x4A, COPY),
            (0x4E, COPY),
            (0x52, BOARD),
        ];
        fn machine(jit: bool) -> Result<M68kMachine> {
            let mut bus = test_bus_with_pc(CALL);
            bus.mem
                .zorro
                .add_board_configured_at(BoardSpec::copperline_services(0), BOARD)?;
            bus.devices.push(crate::zorro_device::BoardDevice::Filesys(
                crate::filesys::FilesysBoard::new(Vec::new()),
            ));
            write_program(&mut bus, CALL, &PROGRAM);
            for (idx, (off, _)) in RELOCATED.iter().enumerate() {
                let seed = 0x100 * (idx as u32 + 1);
                write_program(&mut bus, COPY + off, &[(seed >> 16) as u16, seed as u16]);
            }
            let mut machine = M68kMachine::new(bus, CpuModel::M68020, false)?;
            machine.bus_mut().agnus.hpos = 0x21;
            machine.set_jit_enabled(jit);
            machine.cpu.dar[8] = BOARD;
            machine.cpu.dar[10] = COPY;
            Ok(machine)
        }

        let rom_at = |machine: &M68kMachine| {
            crate::zorro_device::ZorroDevice::plain_rom(&machine.bus.bus.devices[0])
                .map(|(_, rom)| rom.as_ptr())
        };
        let mut precise = machine(false)?;
        let mut jit = machine(true)?;
        let storage = rom_at(&jit);
        // One lump takes the JIT machine through the call, the whole entry
        // and back; the precise core gets as many instructions.
        assert_eq!(
            jit.step_slice(JIT_SHARED_BATCH_INSTRUCTIONS)?.instructions,
            64
        );
        let mut instructions = 0;
        while instructions < 64 {
            instructions += precise.step_slice(1)?.instructions;
        }
        for (name, machine) in [("precise", &precise), ("jit", &jit)] {
            assert_eq!(machine.pc(), CALL + 4, "{name}: back from the entry");
            assert_eq!(machine.d(0), 1, "{name}: the entry's result");
            for (idx, (off, base)) in RELOCATED.iter().enumerate() {
                assert_eq!(
                    machine.bus.peek_long(COPY + off),
                    0x100 * (idx as u32 + 1) + base,
                    "{name}: longword at {off:#X}"
                );
            }
        }

        // The doorbell rebuilt the image where it was: an address a batch
        // was handed is good until that batch returns.
        assert!(storage.is_some());
        assert_eq!(rom_at(&jit), storage);

        // A lump is handed every region but the board's ROM, which its
        // accesses still read from the board for nothing; a batch that
        // ends at a device write is handed the ROM too.
        let rom = |regions: [Option<FastMemRegion>; MAX_FAST_MEM_REGIONS]| {
            regions.iter().flatten().any(|r| r.base == CODE)
        };
        jit.bus.jit_batch = Some(JitBatchTiming::Lump);
        let lump = jit.bus.fast_mem_regions();
        assert!(lump.iter().flatten().any(|r| r.base == ROM_BASE as u32));
        assert!(!rom(lump));
        let entry = u16::from_be_bytes([
            crate::filesys::FILESYS_HANDLER[0],
            crate::filesys::FILESYS_HANDLER[1],
        ]);
        jit.bus.bus.set_cpu_bus_arbitration_enabled(true);
        let before = jit.bus.bus.emulated_cck();
        assert_eq!(jit.bus.read_word(CODE), entry);
        assert_eq!(jit.bus.bus.emulated_cck(), before);
        jit.bus.begin_test_jit_batch();
        assert!(rom(jit.bus.fast_mem_regions()));
        Ok(())
    }

    /// RESET unconfigures every expansion board, and a lump that executes
    /// one runs on with the regions it captured before. A board's ROM is
    /// not among the regions the core holds, and the bus-side table that
    /// serves it looks the board up where it is configured now: the read
    /// after the RESET finds no board there, as on the precise core.
    #[test]
    fn jit_lump_stops_seeing_a_board_rom_once_reset_unconfigures_the_board() -> Result<()> {
        const BOARD: u32 = 0x00EA_0000;
        const CODE: u32 = BOARD + crate::filesys::ROM_OFFSET as u32;
        // Slow RAM: RESET puts the overlay back over low chip RAM.
        const START: u32 = SLOW_RAM_BASE as u32 + 0x100;
        const PROGRAM: [u16; 5] = [
            0x3210, // move.w (a0),d1
            0x4E70, // reset
            0x3010, // move.w (a0),d0
            0x60FE, // bra.s *
            0x4E71,
        ];
        fn machine(jit: bool) -> Result<M68kMachine> {
            let mut bus = test_bus_with_pc(START);
            bus.mem
                .zorro
                .add_board_configured_at(BoardSpec::copperline_services(0), BOARD)?;
            bus.devices.push(crate::zorro_device::BoardDevice::Filesys(
                crate::filesys::FilesysBoard::new(Vec::new()),
            ));
            write_program(&mut bus, START, &PROGRAM);
            let mut machine = M68kMachine::new(bus, CpuModel::M68020, false)?;
            machine.bus_mut().agnus.hpos = 0x21;
            machine.set_jit_enabled(jit);
            machine.cpu.dar[8] = CODE;
            Ok(machine)
        }
        let entry = u32::from(u16::from_be_bytes([
            crate::filesys::FILESYS_HANDLER[0],
            crate::filesys::FILESYS_HANDLER[1],
        ]));

        let mut precise = machine(false)?;
        let mut instructions = 0;
        while instructions < 8 {
            instructions += precise.step_slice(1)?.instructions;
        }
        let mut jit = machine(true)?;
        assert_eq!(
            jit.step_slice(JIT_SHARED_BATCH_INSTRUCTIONS)?.instructions,
            64,
            "one lump"
        );
        for (name, machine) in [("precise", &precise), ("jit", &jit)] {
            assert_eq!(machine.d(1) & 0xFFFF, entry, "{name}: board configured");
            assert_ne!(machine.d(0) & 0xFFFF, entry, "{name}: board gone");
        }
        assert!(jit.bus.board_plain_rom(CODE, 2).is_none());
        assert_eq!(
            jit.d(0),
            precise.d(0),
            "what an unconfigured board reads as"
        );
        Ok(())
    }

    /// The list of additional regions is worked out once and reused, with
    /// fresh pointers, until a mapping could have changed: a custom-chip
    /// write keeps it, a CIA write (OVL lives there) drops it, and a
    /// backing store that changed size is never trusted.
    #[test]
    fn jit_region_capture_is_reused_until_a_mapping_can_change() -> Result<()> {
        let mut machine = machine_with_program_model(0x0100, &[0x4E71], CpuModel::M68030)?;
        machine.bus.bus.mem.fit_mb_ram(2 * 1024 * 1024);
        machine.set_jit_enabled(true);
        let key = |regions: &[Option<FastMemRegion>; MAX_FAST_MEM_REGIONS]| {
            regions.map(|r| r.map(|r| (r.ptr as usize, r.base, r.len, r.writable)))
        };
        let bus = &mut machine.bus;
        bus.bus.cpu_pc = FAST_RAM_BASE as u32;
        bus.fast_mem().unwrap();
        assert!(bus
            .jit_recapture_extra_regions()
            .is_some_and(|r| r[0].is_none()));
        let full = bus.fast_mem_regions();
        assert!(full[1].is_some(), "ROM and motherboard RAM");
        assert!(bus.jit_cache_exclusions_current);
        let reused = bus
            .jit_recapture_extra_regions()
            .expect("unchanged mappings");
        assert_eq!(key(&reused), key(&full));

        bus.write_word(0x00DF_F09A, 0x4000); // INTENA
        assert!(bus.jit_cache_exclusions_current);
        bus.write_byte(0x00BF_E201, 0x03); // CIA-A DDRA
        assert!(!bus.jit_cache_exclusions_current);

        assert_eq!(key(&bus.fast_mem_regions()), key(&full));
        assert!(bus.jit_cache_exclusions_current);
        bus.bus.mem.fit_mb_ram(4 * 1024 * 1024);
        assert!(bus.jit_recapture_extra_regions().is_none());
        let mb = bus.bus.mem.mb_ram_base() as u32;
        assert!(bus
            .fast_mem_regions()
            .iter()
            .flatten()
            .any(|r| r.base == mb && r.len == 4 * 1024 * 1024));
        Ok(())
    }

    /// The accesses a batch still sends through the bus take the regions
    /// the batch was offered directly: same bytes as the ordinary path,
    /// RAM writable, ROM not, nothing outside a region, and nothing at all
    /// once the batch is over.
    #[test]
    fn jit_local_map_serves_bus_accesses_to_offered_regions_within_a_batch() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut machine = machine_with_program_model(pc, &[0x4E71, 0x60FC], CpuModel::M68030)?;
        machine.bus.bus.mem.fit_mb_ram(2 * 1024 * 1024);
        machine.set_cache_emulation(true, true);
        machine.cpu.cacr = CACR_ED | CACR_EI;
        machine.apply_cacr_updates();
        machine.set_jit_enabled(true);
        let ram = FAST_RAM_BASE as u32 + 0x800;
        let mb = machine.bus.bus.mem.mb_ram_base() as u32;
        let rom = ROM_BASE as u32 + 0x10;
        let bus = &mut machine.bus;
        bus.bus.cpu_pc = pc;
        assert!(bus.jit_local_read(ram, 4, false).is_none(), "no batch yet");

        // Capture as the core does when a batch starts.
        bus.fast_mem().unwrap();
        bus.fast_mem_regions();
        bus.write_long(ram, 0x1122_3344);
        bus.write_word(mb + 2, 0xBEEF);
        bus.write_byte(mb + 7, 0x5A);
        assert_eq!(bus.peek_long(ram), 0x1122_3344);
        assert_eq!(bus.jit_local_read(ram, 4, false), Some(0x1122_3344));
        assert_eq!(bus.read_word(ram + 2), 0x3344);
        assert_eq!(bus.read_long(mb), 0x0000_BEEF);
        assert_eq!(bus.read_byte(mb + 7), 0x5A);

        // ROM reads are served; a store is left to the ordinary path,
        // which drops it.
        let word = bus.peek_long(rom);
        assert_eq!(bus.jit_local_read(rom, 4, true), Some(word));
        assert!(!bus.jit_local_write(rom, 4, !word));
        bus.write_long(rom, !word);
        assert_eq!(bus.read_long(rom), word);

        // Chip RAM is never local, nor is an access running off a region.
        assert!(bus.jit_local_read(0x1000, 4, false).is_none());
        assert!(bus
            .jit_local_read(FAST_RAM_BASE as u32 + 64 * 1024 - 2, 4, false)
            .is_none());
        assert!(!bus.jit_local_write(FAST_RAM_BASE as u32 + 64 * 1024 - 2, 4, 0));

        // A fetch reports what a cache miss reports.
        bus.last_fetch_cache_hit = true;
        bus.instruction_fetches_cached = true;
        assert_eq!(bus.read_immediate_word(pc), 0x4E71);
        assert!(!bus.last_fetch_cache_hit && !bus.instruction_fetches_cached);

        // The map dies with its batch: exception entry, interrupt service
        // and the precise loop see every access on the ordinary path.
        machine.step_slice(4)?;
        assert!(machine.bus.jit_local_read(ram, 4, false).is_none());
        machine.set_jit_enabled(false);
        machine.step_slice(4)?;
        assert!(machine.bus.jit_local_read(ram, 4, false).is_none());
        Ok(())
    }

    /// Code that alternates between two fast-RAM banks moves the window
    /// with it, and the cache models stay coherent across each move. The
    /// program reads a longword in the Zorro board while running from
    /// motherboard RAM (the data cache takes a line for it), jumps into
    /// the Zorro board, which rewrites that longword through the window,
    /// and jumps back to read it again. A line kept from the first read
    /// would serve the old value. One-instruction batches make the window
    /// follow every jump.
    #[test]
    fn jit_window_follows_code_across_banks_and_matches_precise_core() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let mb_code = 0x07E0_0100u32;
        let mb_data = 0x07E0_0800u32;
        let z_code = FAST_RAM_BASE as u32 + 0x100;
        let z_data = FAST_RAM_BASE as u32 + 0x800;
        let hi = |v: u32| (v >> 16) as u16;
        let lo = |v: u32| v as u16;
        let back = mb_code + 30;
        let mb_program = [
            0x207C,
            hi(z_data),
            lo(z_data), // movea.l #z_data,a0
            0x267C,
            hi(mb_data),
            lo(mb_data), // movea.l #mb_data,a3
            0x227C,
            0x0000,
            0x2000, // movea.l #$2000,a1 (chip RAM)
            0x2290, // move.l (a0),(a1)
            0x2A13, // move.l (a3),d5
            0x4EF9,
            hi(z_code),
            lo(z_code), // jmp z_code
            0x4E71,     // nop (padding)
            0x2350,
            0x0004, // back: move.l (a0),4(a1)
            0x2353,
            0x0008, // move.l (a3),8(a1)
            0x60FE, // bra.s *
        ];
        let z_program = [
            0x20BC,
            0x2222,
            0x2222, // move.l #$22222222,(a0)
            0x26BC,
            0x3333,
            0x3333, // move.l #$33333333,(a3)
            0x4EF9,
            hi(back),
            lo(back), // jmp back
        ];
        let run = |jit: bool| -> Result<(u32, u32, u32)> {
            let mut bus = test_bus_with_pc(mb_code);
            bus.mem.fit_mb_ram(2 * 1024 * 1024);
            let mb_base = bus.mem.mb_ram_base() as u32;
            write_words(
                &mut bus.mem.mb_ram,
                (mb_code - mb_base) as usize,
                &mb_program,
            );
            write_words(
                &mut bus.mem.mb_ram,
                (mb_data - mb_base) as usize,
                &[0x5555, 0x5555],
            );
            write_program(&mut bus, z_code, &z_program);
            write_program(&mut bus, z_data, &[0x1111, 0x1111]);
            let mut machine = M68kMachine::new(bus, CpuModel::M68030, false)?;
            machine.bus_mut().agnus.hpos = 0x21;
            machine.set_cache_emulation(true, true);
            machine.cpu.cacr = CACR_EI | CACR_ED;
            machine.apply_cacr_updates();
            machine.set_jit_enabled(jit);
            for _ in 0..16 {
                machine.step_slice(1)?;
            }
            Ok((
                read_chip_long(machine.bus(), 0x2000),
                read_chip_long(machine.bus(), 0x2004),
                read_chip_long(machine.bus(), 0x2008),
            ))
        };
        let expected = (0x1111_1111, 0x2222_2222, 0x3333_3333);
        assert_eq!(run(false)?, expected, "precise");
        assert_eq!(run(true)?, expected, "jit");
        Ok(())
    }

    /// The window bank kept while code runs outside fast RAM is emulated
    /// state: fast-RAM fetches outside the window take instruction-cache
    /// lines and can evict chip-RAM code, while fetches through it take
    /// none, so the bank decides which chip fetches hit. A JMP loop runs
    /// through chip RAM, the Zorro board and ROM with the instruction
    /// cache on; a snapshot taken at the ROM PC, with the window still on
    /// the Zorro bank, must resume on the same bank and the same chip-bus
    /// timing, whether it lands in a fresh machine or one that has since
    /// moved its window elsewhere.
    #[test]
    fn jit_window_bank_survives_save_restore_outside_fast_ram() -> Result<()> {
        use m68k::CACR_EI;
        let chip_code = 0x0100u32;
        let z_code = FAST_RAM_BASE as u32 + 0x100;
        let rom_code = ROM_BASE as u32 + 0x180;
        let jump = |addr: u32| [0x4EF9, (addr >> 16) as u16, addr as u16];
        let make = || -> Result<M68kMachine> {
            let mut bus = test_bus_with_pc(chip_code);
            bus.mem.fit_mb_ram(2 * 1024 * 1024);
            write_program(&mut bus, chip_code, &jump(z_code));
            write_program(&mut bus, z_code, &jump(rom_code));
            write_program(&mut bus, rom_code, &jump(chip_code));
            let mut machine = M68kMachine::new(bus, CpuModel::M68030, false)?;
            machine.bus_mut().agnus.hpos = 0x21;
            machine.set_cache_emulation(true, true);
            machine.cpu.cacr = CACR_EI;
            machine.apply_cacr_updates();
            machine.set_jit_enabled(true);
            Ok(machine)
        };
        let mut live = make()?;
        live.step_slice(1)?; // chip -> Zorro; the chip code takes a cache line
        live.step_slice(1)?; // Zorro -> ROM; the window now covers the Zorro bank
        assert_eq!(live.pc(), rom_code);
        assert_eq!(live.bus.jit_window_bank, Some(FAST_RAM_BASE as u32));
        let mut saved = Vec::new();
        live.write_state(&mut saved)?;

        let mut fresh = make()?;
        fresh.apply_state(&mut &saved[..])?;
        let mut moved = make()?;
        moved.bus.jit_window_bank = Some(0x07E0_0000);
        moved.apply_state(&mut &saved[..])?;
        for resumed in [&fresh, &moved] {
            assert_eq!(resumed.bus.jit_window_bank, Some(FAST_RAM_BASE as u32));
        }

        let live_result = live.step_slice(6)?;
        for (name, resumed) in [("fresh", &mut fresh), ("moved", &mut moved)] {
            let resumed_result = resumed.step_slice(6)?;
            assert_eq!(resumed.pc(), live.pc(), "{name}");
            assert_eq!(
                resumed_result.bus_advanced_cck, live_result.bus_advanced_cck,
                "{name}: restoring a JIT snapshot in ROM changed chip-bus fetch timing"
            );
        }
        Ok(())
    }

    /// A compiled ROM loop touches three independently allocated fast banks.
    /// Restoring into a fresh CPU must rebuild every pointer/cache exclusion,
    /// while preserving the remembered primary bank and device clock carries.
    #[test]
    fn jit_multiple_regions_survive_fresh_save_restore() -> Result<()> {
        use crate::memory::ACCEL_RAM_BASE;
        use m68k::{CACR_ED, CACR_EI};
        let rom = ROM_BASE as u32 + 0x100;
        let make = || -> Result<M68kMachine> {
            let mut bus = test_bus_with_pc(rom);
            bus.mem.fit_mb_ram(2 * 1024 * 1024);
            bus.mem.fit_accel_ram(2 * 1024 * 1024);
            // MOVE.L (A0),D0; ADDQ.L #1,D0; MOVE.L D0,(A0)/(A1)/(A2); BRA.
            write_program(
                &mut bus,
                rom,
                &[0x2010, 0x5280, 0x2080, 0x2280, 0x2480, 0x60f4],
            );
            let mb = bus.mem.mb_ram_base() as u32;
            let mut machine = M68kMachine::new(bus, CpuModel::M68030, false)?;
            machine.cpu.set_a(0, FAST_RAM_BASE as u32 + 0x800);
            machine.cpu.set_a(1, mb + 0x800);
            machine.cpu.set_a(2, ACCEL_RAM_BASE as u32 + 0x800);
            machine.set_cache_emulation(true, true);
            machine.cpu.cacr = CACR_EI | CACR_ED;
            machine.apply_cacr_updates();
            machine.set_jit_enabled(true);
            Ok(machine)
        };
        let mut live = make()?;
        live.step_slice(6 * 2048)?;
        assert_eq!(live.pc(), rom);
        assert_eq!(live.d(0), 2048);
        let mut state = Vec::new();
        live.write_state(&mut state)?;
        let mut fresh = make()?;
        fresh.apply_state(&mut &state[..])?;
        assert!(fresh.bus.cache_free_regions.iter().all(Option::is_none));
        for budget in [512, 513, 1024] {
            let expected = live.step_slice(budget)?;
            let actual = fresh.step_slice(budget)?;
            assert_eq!(actual.bus_advanced_cck, expected.bus_advanced_cck);
            assert_eq!(fresh.bus().emulated_cck(), live.bus().emulated_cck());
            assert_eq!(fresh.pc(), live.pc());
            assert_eq!(fresh.cpu.dar, live.cpu.dar);
            assert_eq!(fresh.cpu.get_sr(), live.cpu.get_sr());
            assert_eq!(fresh.bus().mem.mb_ram, live.bus().mem.mb_ram);
            assert_eq!(fresh.bus().mem.accel_ram, live.bus().mem.accel_ram);
            assert_eq!(
                fresh.bus().mem.zorro.board_ram(0),
                live.bus().mem.zorro.board_ram(0)
            );
            assert_eq!(fresh.bus.jit_window_bank, live.bus.jit_window_bank);
        }
        Ok(())
    }

    /// A save from before the window bank was carried has no
    /// `jit_window_bank` field and reads as None: the largest bank until
    /// code runs from a fast bank.
    /// The interrupt level the last instruction sampled, and the value last
    /// driven on the chip data bus, are live at the instruction boundary a
    /// state is taken on. A file state restores them; it does not leave the
    /// loading machine's own values in place.
    #[test]
    fn a_file_state_carries_the_interrupt_sample_and_the_data_bus() -> Result<()> {
        let mut machine = machine_with_program(0x1000, &[0x4E71, 0x4E71])?;
        machine.bus.sampled_irq_level = 3;
        machine.bus.ipl_sample_held = true;
        machine.bus.bus.data_bus = 0xBEEF;
        let mut blob = Vec::new();
        crate::savestate::save_to_writer(
            &machine,
            &crate::config::MachineDescriptor::default(),
            None,
            &mut blob,
        )?;

        let mut other = machine_with_program(0x1000, &[0x4E71, 0x4E71])?;
        other.bus.sampled_irq_level = 6;
        other.bus.ipl_sample_held = false;
        other.bus.bus.data_bus = 0x1234;
        crate::savestate::load_from_reader(&mut other, blob.as_slice())?;
        assert_eq!(other.bus.sampled_irq_level, 3);
        assert!(other.bus.ipl_sample_held);
        assert_eq!(other.bus.bus.data_bus, 0xBEEF);
        Ok(())
    }

    #[test]
    fn a_state_without_the_agnus_board_strap_takes_it_from_the_descriptor() -> Result<()> {
        use crate::chipset::agnus::{AgnusRevision, VideoStandard, BEAMCON0_PAL};
        use crate::chipset::denise::DeniseRevision;

        // An NTSC board whose guest has selected PAL through BEAMCON0,
        // saved by a build that did not record the strap.
        let mut machine = machine_with_program(0x1000, &[0x4E71, 0x4E71])?;
        let bus = machine.bus_mut();
        bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ecs8373);
        bus.agnus.set_video_standard(VideoStandard::Ntsc);
        bus.agnus.write_beamcon0(BEAMCON0_PAL);
        assert_eq!(bus.agnus.video_standard(), VideoStandard::Pal);
        bus.agnus.forget_board_standard();
        let descriptor = crate::config::MachineDescriptor {
            video_standard: VideoStandard::Ntsc,
            ..Default::default()
        };
        let mut blob = Vec::new();
        crate::savestate::save_to_writer(&machine, &descriptor, None, &mut blob)?;

        let mut other = machine_with_program(0x1000, &[0x4E71, 0x4E71])?;
        crate::savestate::load_from_reader(&mut other, blob.as_slice())?;
        // The beam carries on as saved; the next reset returns to NTSC.
        assert_eq!(other.bus().agnus.video_standard(), VideoStandard::Pal);
        assert_eq!(
            other.bus().agnus.board_video_standard(),
            VideoStandard::Ntsc
        );
        Ok(())
    }

    #[test]
    fn machine_runtime_state_without_window_bank_reads_none() -> Result<()> {
        #[derive(serde::Serialize)]
        struct OlderMachineRuntimeState {
            last_cacr: u32,
            sync_cck_on: bool,
            cpu_clocks_per_cck: u32,
            cpu_clock_carry: u32,
        }
        let older = OlderMachineRuntimeState {
            last_cacr: 0x0101,
            sync_cck_on: true,
            cpu_clocks_per_cck: 4,
            cpu_clock_carry: 1,
        };
        let mut bytes = Vec::new();
        chunk::encode(&older, &mut bytes)?;
        let state: MachineRuntimeState = chunk::decode(&bytes)?;
        assert_eq!(state.last_cacr, 0x0101);
        assert_eq!(state.cpu_clock_carry, 1);
        assert_eq!(state.jit_window_bank, None);
        assert_eq!(state.sampled_irq_level, None);
        assert_eq!(state.ipl_sample_held, None);
        Ok(())
    }

    /// The cache models do not withhold the fastmem window. A window
    /// capture drops the lines the models hold inside it and keeps them
    /// from allocating there while the core writes it directly, so a later
    /// access that does come through the bus reads memory, not a stale
    /// line. Chip RAM, which the window never covers, stays cached.
    #[test]
    fn jit_window_capture_keeps_cache_models_out_of_the_window() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let mut machine = machine_with_program_model(0x0100, &[0x4E71], CpuModel::M68030)?;
        machine.set_cache_emulation(true, true);
        machine.cpu.cacr = CACR_EI | CACR_ED;
        machine.apply_cacr_updates();
        machine.set_jit_enabled(true);
        let data = FAST_RAM_BASE as u32 + 0x800;
        write_program(machine.bus_mut(), data, &[0x1111, 0x1111, 0x4E71, 0x4E71]);
        let cached = |machine: &M68kMachine, addr: u32, kind: CpuBusAccessKind| {
            machine.bus.cache_read(addr, 4, kind).is_some()
        };

        // Until a batch captures the window, fast RAM caches as on silicon.
        assert_eq!(machine.bus.read_long(data), 0x1111_1111);
        assert_eq!(machine.bus.read_immediate_long(data + 4), 0x4E71_4E71);
        assert!(cached(&machine, data, CpuBusAccessKind::Read));
        assert!(cached(&machine, data + 4, CpuBusAccessKind::Fetch));

        let window = machine
            .bus
            .fast_mem()
            .expect("the window is offered with cache models present");
        assert_eq!(window.base, FAST_RAM_BASE as u32);
        assert!(!cached(&machine, data, CpuBusAccessKind::Read));
        assert!(!cached(&machine, data + 4, CpuBusAccessKind::Fetch));

        // A store the core makes straight into the window...
        write_program(machine.bus_mut(), data, &[0x2222, 0x2222]);
        // ...is what the next bus read sees, and no line is allocated.
        assert_eq!(machine.bus.read_long(data), 0x2222_2222);
        assert_eq!(machine.bus.read_immediate_long(data + 4), 0x4E71_4E71);
        assert!(!cached(&machine, data, CpuBusAccessKind::Read));
        assert!(!cached(&machine, data + 4, CpuBusAccessKind::Fetch));

        // Chip RAM is outside the window and keeps its instruction cache.
        assert_eq!(machine.bus.read_immediate_long(0x0100), 0x4E71_0000);
        assert!(cached(&machine, 0x0100, CpuBusAccessKind::Fetch));
        Ok(())
    }

    /// A JIT batch that runs without the window (here the heat map
    /// withholds it) sends every access through the bus, so the window
    /// bank may cache again;
    /// the next batch that gets the window drops those lines before the
    /// core writes it.
    #[test]
    fn jit_batch_without_window_lets_the_bank_cache_until_the_next_capture() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let mut machine = machine_with_program_model(pc, &[0x60FE], CpuModel::M68030)?; // bra.s *
        machine.set_cache_emulation(true, true);
        machine.cpu.cacr = CACR_EI | CACR_ED;
        machine.apply_cacr_updates();
        machine.set_jit_enabled(true);
        let data = FAST_RAM_BASE as u32 + 0x800;
        let window = Some((FAST_RAM_BASE as u32, 64 * 1024));

        machine.step_slice(8)?;
        assert_eq!(machine.bus.cache_free_window, window);

        machine.bus.bus.set_heat_map(Some((0, 0x0100_0000)));
        machine.step_slice(8)?;
        assert_eq!(machine.bus.cache_free_window, None);
        machine.bus.read_long(data);
        assert!(machine
            .bus
            .cache_read(data, 4, CpuBusAccessKind::Read)
            .is_some());

        machine.bus.bus.set_heat_map(None);
        machine.step_slice(8)?;
        assert_eq!(machine.bus.cache_free_window, window);
        assert!(machine
            .bus
            .cache_read(data, 4, CpuBusAccessKind::Read)
            .is_none());
        Ok(())
    }

    /// End to end: with the 68030 caches enabled, a JIT run that keeps
    /// fast-RAM data and code in the fastmem window must match the precise
    /// core. The program caches a fast-RAM longword through an instruction
    /// the batch runs on the bus (its destination is chip RAM), overwrites
    /// it with a store the batch makes through the window, then copies it
    /// again; and it rewrites the immediate of an instruction it has
    /// already run, clears the instruction cache through CACR as
    /// self-modifying code must, and runs it again. A cache line left
    /// inside the window would serve the old longword and the old
    /// immediate to the second pass (the batch only syncs CACR strobes to
    /// the models at its end, so the clear lands too late to help).
    #[test]
    fn jit_window_with_cache_models_matches_precise_core() -> Result<()> {
        use m68k::{CACR_ED, CACR_EI};
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let data = FAST_RAM_BASE as u32 + 0x800;
        let imm = pc + 34; // the mulu.l immediate
        let hi = |v: u32| (v >> 16) as u16;
        let lo = |v: u32| v as u16;
        let program = [
            0x207C,
            hi(data),
            lo(data), // movea.l #data,a0
            0x227C,
            0x0000,
            0x2000, // movea.l #$2000,a1 (chip RAM)
            0x2290, // move.l (a0),(a1)
            0x243C,
            0x2222,
            0x2222, // move.l #$22222222,d2
            0x2082, // move.l d2,(a0)
            0x2350,
            0x0004, // move.l (a0),4(a1)
            0x7801, // moveq #1,d4
            0x7601, // loop: moveq #1,d3
            0x4C3C,
            0x3000,
            0x3333,
            0x3333, // mulu.l #$33333333,d3
            0x247C,
            hi(imm),
            lo(imm), // movea.l #imm,a2
            0x24BC,
            0x4444,
            0x4444, // move.l #$44444444,(a2)
            0x203C,
            0x0000,
            0x0109, // move.l #(ED|CI|EI),d0
            0x4E7B,
            0x0002, // movec d0,cacr
            0x51CC,
            0xFFDE, // dbra d4,loop
            0x60FE, // bra.s *
        ];
        let run = |jit: bool| -> Result<(u32, u32, u32)> {
            let mut machine = machine_with_program_model(pc, &program, CpuModel::M68030)?;
            write_program(machine.bus_mut(), data, &[0x1111, 0x1111]);
            machine.set_cache_emulation(true, true);
            machine.cpu.cacr = CACR_EI | CACR_ED;
            machine.apply_cacr_updates();
            machine.set_jit_enabled(jit);
            let mut retired = 0usize;
            while retired < 64 {
                retired += machine.step_slice(64 - retired)?.instructions;
            }
            Ok((
                read_chip_long(machine.bus(), 0x2000),
                read_chip_long(machine.bus(), 0x2004),
                machine.d(3),
            ))
        };
        let expected = (0x1111_1111, 0x2222_2222, 0x4444_4444);
        assert_eq!(run(false)?, expected, "precise");
        assert_eq!(run(true)?, expected, "jit");
        Ok(())
    }

    /// A 68000/68010 must never get a fastmem window: on the small-box
    /// machines every CPU cycle drives the one bus shared with Agnus, and
    /// the floating-bus latch (`note_cpu_data_bus`) has to see each
    /// transfer -- Kickstart/AROS memory sizing reads those floats, and
    /// bypassing the latch wedges the boot.
    #[test]
    fn jit_fast_mem_window_never_offered_on_shared_bus_cpus() -> Result<()> {
        for model in [CpuModel::M68000, CpuModel::M68010] {
            let mut machine = machine_with_program_model(0x0100, &[0x4E71], model)?;
            machine.set_jit_enabled(true);
            assert!(machine.bus.jit_fast_mem().is_none(), "{model:?}");
        }
        Ok(())
    }

    /// With the fastmem window offered (cache models off), the core
    /// compiles traces that record through a subroutine call. When a JIT
    /// batch boundary closes such a recording right after the callee's
    /// RTS, and the return address already heads a compiled loop, the
    /// trace links into that loop and must resume AT the return address.
    /// Resuming one word past the RTS runs callee code on the caller's
    /// frame: Kickstart 3.2's LoadSeg relocation loop on an A3000 with
    /// caches off returned through its caller's frame into low memory and
    /// died with an illegal-instruction alert. Here the code after the
    /// RTS marks D5, and every slice ends right after the RTS.
    #[test]
    fn jit_fastmem_call_trace_resumes_at_its_return_address() -> Result<()> {
        let pc = FAST_RAM_BASE as u32 + 0x100;
        let stack = FAST_RAM_BASE as u32 + 0x8000;
        let program = [
            0x4FF9u16, // lea stack,a7
            (stack >> 16) as u16,
            stack as u16,
            0x7A00, // moveq #0,d5
            0x7400, // moveq #0,d2
            0x6106, // head: bsr.s leaf
            0x5347, // ret: subq.w #1,d7
            0x66FC, // bne.s ret
            0x60F8, // bra.s head
            0x7E28, // leaf: moveq #40,d7
            0x5282, // addq.l #1,d2
            0x4E75, // rts
            0x7AFF, // moveq #-1,d5 (reached only past the rts)
            0x60FE, // bra.s *
        ];
        const ITERATIONS: u32 = 40;
        let mut machine = machine_with_program_model(pc, &program, CpuModel::M68030)?;
        machine.set_jit_enabled(true);
        assert!(
            machine.bus.jit_fast_mem().is_some(),
            "the window is offered"
        );
        let mut step = |count: usize| -> Result<()> {
            let slice = machine.step_slice(count)?;
            assert_eq!(slice.instructions, count);
            Ok(())
        };
        // Setup plus the first call, ending right after the RTS.
        step(3 + 4)?;
        for _ in 1..ITERATIONS {
            // Countdown (40 x SUBQ/BNE) and the branch back to the call.
            step(81)?;
            // BSR, MOVEQ, ADDQ, RTS.
            step(4)?;
        }
        assert_eq!(machine.d(5), 0, "no callee code ran past its RTS");
        assert_eq!(machine.d(2), ITERATIONS, "one leaf call per iteration");
        assert_eq!(
            machine.pc(),
            pc + 12,
            "every slice ended at the return address"
        );
        Ok(())
    }

    /// A 68030 with its MMU on answers repeat accesses to a page from its
    /// address translation cache, so a loop under an identity map costs the
    /// chip clocks it costs untranslated, give or take its first table
    /// searches. Without the cache every instruction fetch re-read a page
    /// descriptor from chip RAM, and an MMU-on 030 (bundled AROS turns the
    /// MMU on at boot) ran a CPU-bound loop about twelve times slower.
    #[test]
    fn mmu_030_loop_pays_for_table_searches_only_on_atc_misses() -> Result<()> {
        let program = [
            0x7263u16, // moveq #99,d1
            0x4E71,    // nop
            0x51C9, 0xFFFC, // dbra d1,<nop>
            0x60FE, // bra.s *
        ];
        let run = |mmu: bool| -> Result<u32> {
            let mut machine = machine_with_program_model(0x1000, &program, CpuModel::M68030)?;
            if mmu {
                // One level of 4096 short page descriptors mapping every
                // 4 KB page to itself: TC = E, PS 4 KB, IS 8, TIA 12.
                let table = 0x4_0000usize;
                let chip = &mut machine.bus_mut().mem.chip_ram;
                for page in 0..4096u32 {
                    let at = table + page as usize * 4;
                    chip[at..at + 4].copy_from_slice(&((page << 12) | 1).to_be_bytes());
                }
                // Lower limit of zero: every root index is in range (a
                // limit word of $00000002 is an upper limit of zero).
                machine.cpu.mmu_crp_limit = 0x8000_0002;
                machine.cpu.mmu_crp_aptr = table as u32;
                machine.cpu.mmu_tc = 0x80C8_C000;
                machine.cpu.pmmu_enabled = true;
            }
            // Elapsed chipset time. On the 020+ the slice's bus advance
            // already includes the execution time `cpu_cck` reports (it is
            // charged through `advance_cpu_internal_cycles`), so it alone
            // is the total.
            let mut retired = 0usize;
            let mut cck = 0u32;
            while retired < 220 {
                let slice = machine.step_slice(220 - retired)?;
                retired += slice.instructions;
                cck += slice.bus_advanced_cck;
            }
            Ok(cck)
        };
        let plain = run(false)?;
        let translated = run(true)?;
        assert!(
            translated <= plain + 16,
            "an identity-mapped loop took {translated} cck under the MMU, {plain} without it"
        );
        Ok(())
    }

    /// Run a self-modifying chip-RAM program at $1000 with the cache
    /// models installed and `cacr` written, precise or under JIT, and
    /// return d3. The program runs `mulu.l #$33333333,d3` (immediate at
    /// $1008), stores $44444444 over that immediate, invalidates the
    /// instruction cache with `strobe` (the words placed at $1018), and
    /// loops to run the patched instruction again. The first 64
    /// instructions cover both passes, so under JIT the store, the
    /// invalidation and the rerun all fall inside one batch.
    fn run_chip_smc_after_cache_invalidate(
        model: CpuModel,
        cacr: u32,
        strobe: &[u16],
        jit: bool,
    ) -> Result<u32> {
        let mut program = vec![
            0x7801u16, // $1000: moveq #1,d4
            0x7601,    // $1002: loop: moveq #1,d3
            0x4C3C, 0x3000, 0x3333, 0x3333, // $1004: mulu.l #$33333333,d3
            0x247C, 0x0000, 0x1008, // $100C: movea.l #$1008,a2
            0x24BC, 0x4444, 0x4444, // $1012: move.l #$44444444,(a2)
        ];
        program.extend_from_slice(strobe);
        // dbra d4,loop: back to $1002 from the displacement word.
        let disp_at = 0x1018 + 2 * strobe.len() as u32 + 2;
        program.extend_from_slice(&[0x51CC, 0x1002u32.wrapping_sub(disp_at) as u16]);
        program.push(0x60FE); // bra.s *
        let mut bus = test_bus_with_pc(0x1000);
        write_program(&mut bus, 0x1000, &program);
        let mut machine = M68kMachine::new(bus, model, true)?;
        machine.bus_mut().agnus.hpos = 0x21;
        machine.set_cache_emulation(true, true);
        machine.cpu.cacr = cacr;
        machine.apply_cacr_updates();
        machine.set_jit_enabled(jit);
        assert!(
            !jit || machine.jit_fast_path_ok(),
            "{model:?} takes the batch path"
        );
        let mut retired = 0usize;
        while retired < 64 {
            retired += machine.step_slice(64 - retired)?.instructions;
        }
        Ok(machine.d(3))
    }

    /// A 68020/030 MOVEC that sets the CACR clear-instruction-cache strobe
    /// empties the cache before the next fetch, so a rewritten instruction
    /// run straight after it executes the new bytes. Under JIT the strobe
    /// must reach the cache models before the batch fetches again, not at
    /// its end, or the rerun is served the stale line. The code is in chip
    /// RAM, which the fastmem window never covers.
    #[test]
    fn jit_movec_cacr_clear_invalidates_icache_before_the_next_fetch() -> Result<()> {
        use m68k::{CACR_CI, CACR_ED, CACR_EI};
        let strobe = [
            0x203C,
            0x0000,
            (CACR_ED | CACR_CI | CACR_EI) as u16, // move.l #(ED|CI|EI),d0
            0x4E7B,
            0x0002, // movec d0,cacr
        ];
        for model in [CpuModel::M68020, CpuModel::M68030] {
            for jit in [false, true] {
                assert_eq!(
                    run_chip_smc_after_cache_invalidate(model, CACR_EI | CACR_ED, &strobe, jit)?,
                    0x4444_4444,
                    "{model:?} jit={jit}"
                );
            }
        }
        Ok(())
    }

    /// The 68040/060 invalidate through CINV/CPUSH instead of a CACR
    /// strobe. Under JIT the invalidation must likewise reach the cache
    /// models before the batch fetches again.
    #[test]
    fn jit_cinv_and_cpush_invalidate_icache_before_the_next_fetch() -> Result<()> {
        use m68k::{CACR_040_DE, CACR_040_IE};
        for model in [CpuModel::M68040, CpuModel::M68060] {
            // cinva ic, and cpusha bc (what CacheClearU issues on these parts)
            for strobe in [0xF498u16, 0xF4F8] {
                for jit in [false, true] {
                    let cacr = CACR_040_IE | CACR_040_DE;
                    assert_eq!(
                        run_chip_smc_after_cache_invalidate(model, cacr, &[strobe], jit)?,
                        0x4444_4444,
                        "{model:?} {strobe:#06X} jit={jit}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn stopped_cpu_wakes_when_cia_timer_raises_device_interrupt() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0x4E72, 0x2000]); // STOP #$2000
        write_program(&mut bus, 0x0000_0200, &[0x4E71]); // IRQ handler NOP
        set_autovector(&mut bus, 2, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_PORTS;
        // Keep this a mechanism test: once the CIA line is asserted, expose it
        // immediately. IRQ recognition latency has separate timing coverage.
        bus.irq_latency_setting = 0;

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        let stopped = machine.step_slice(1)?;
        assert_eq!(stopped.instructions, 1);
        assert!(machine.stopped());
        assert_eq!(machine.pc(), 0x0000_0104);

        // Arm CIA-A timer A only after STOP has retired, then advance device
        // time just as the emulator's stopped-CPU idle path does.
        let _ = machine.bus_mut().cia_a.write(REG_TALO, 1);
        let _ = machine.bus_mut().cia_a.write(REG_TAHI, 0);
        let _ = machine.bus_mut().cia_a.write(REG_ICR, 0x80 | 0x01);
        let _ = machine.bus_mut().cia_a.write(REG_CRA, 0x11);
        for _ in 0..64 {
            machine.bus_mut().advance_devices(1);
            if machine.bus().paula.intreq & INT_PORTS != 0 {
                break;
            }
        }
        assert_ne!(
            machine.bus().paula.intreq & INT_PORTS,
            0,
            "CIA timer must raise Paula PORTS during the idle advance"
        );

        machine.refresh_irq_line();
        let wake = machine.step_slice(1)?;

        assert!(!wake.stopped);
        assert!(!machine.stopped());
        assert_eq!(machine.pc(), 0x0000_0202);
        assert_eq!(machine.a(7), 0x0007_FFF8);
        assert_eq!(read_chip_word(machine.bus(), machine.a(7)), 0x2000);
        assert_eq!(read_chip_long(machine.bus(), machine.a(7) + 2), 0x0000_0104);
        assert_eq!(machine.bus().delivered_irq_pending & INT_PORTS, INT_PORTS);
        Ok(())
    }

    #[test]
    fn irq_bus_event_is_stamped_before_exception_bus_cycles() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0200, &[0x4E71]);
        set_autovector(&mut bus, 2, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_PORTS;
        bus.paula.intreq = INT_PORTS;
        bus.irq_latency_setting = 0;

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.cpu.set_sr(0x2000);
        machine.bus_mut().agnus.hpos = 0x20;
        machine.bus_mut().set_frame_analyzer_full(true);
        machine.bus_mut().set_cpu_bus_arbitration_enabled(true);
        let start = (machine.bus().agnus.vpos, machine.bus().agnus.hpos);

        assert!(machine.service_pending_irq_cycles().is_some());

        let record = machine
            .bus()
            .frame_bus_trace()
            .unwrap()
            .record_at(start.0 as usize, start.1 as usize)
            .unwrap();
        assert_ne!(record.events & crate::bus::BUS_EVENT_CPU_IRQ, 0);
        assert_eq!(record.ipl, 2);
        assert_ne!(
            (machine.bus().agnus.vpos, machine.bus().agnus.hpos),
            start,
            "exception dispatch must consume bus cycles after recognition"
        );
        Ok(())
    }

    #[cfg(feature = "control")]
    #[test]
    fn irq_profile_snapshot_precedes_exception_frame_and_handler_state() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0x4E71]);
        write_program(&mut bus, 0x0000_0200, &[0x4E71]);
        set_autovector(&mut bus, 2, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_PORTS;
        bus.paula.intreq = INT_PORTS;
        bus.irq_latency_setting = 0;

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.cpu.set_sr(0x2000);
        machine.cpu.set_d(0, 0x1234_5678);
        let pre_irq_sp = machine.a(7);
        machine.start_profile_samples(None, Vec::new(), true);
        machine.step_slice(1)?;

        let samples = machine.take_profile_samples();
        let irq = samples.iter().find(|sample| sample.irq.is_some()).unwrap();
        let registers = irq.registers.expect("IRQ registers");
        assert_eq!(registers[0], 0x1234_5678);
        assert_eq!(
            registers[15], pre_irq_sp,
            "A7 must precede the exception frame"
        );
        assert_eq!(registers[16], 0x2000, "SR must precede the raised IPL mask");
        Ok(())
    }

    #[cfg(feature = "control")]
    #[test]
    fn short_bus_profile_accounts_for_granted_transfer_time() -> Result<()> {
        // MOVE.W D0,(A0) fetches and writes through the 020's chip-bus port.
        let mut machine = machine_with_program_model(0x100, &[0x3080], CpuModel::M68020)?;
        machine.cpu.set_a(0, 0x200);
        machine.start_profile_samples(None, Vec::new(), false);
        let slice = machine.step_slice(1)?;
        let samples = machine.take_profile_samples();
        assert_eq!(samples.len(), 1);
        let sample = &samples[0];
        assert_eq!(sample.total_cck, slice.bus_advanced_cck);
        assert_eq!(
            sample.instruction_cck + sample.bus_wait_cck,
            sample.total_cck
        );
        assert!(
            sample.instruction_cck > 0,
            "granted clocks must be retained"
        );
        Ok(())
    }

    #[test]
    fn paula_irq_ipl_mask_blocks_equal_level_autovector() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x46FC, 0x2300, // MOVE #$2300,SR keeps IPL3 masked.
                0x7011, // MOVEQ #$11,D0
            ],
        );
        write_program(&mut bus, 0x0000_0200, &[0x7022]); // Would run on IRQ.
        set_autovector(&mut bus, 3, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        bus.paula.intreq = INT_VERTB;

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        let slice = machine.step_slice(2)?;

        assert_eq!(slice.instructions, 2);
        assert_eq!(machine.d(0), 0x11);
        assert_eq!(machine.pc(), 0x0000_0106);
        assert_eq!(machine.bus().delivered_irq_pending, 0);
        Ok(())
    }

    #[test]
    fn rollback_preserves_the_previous_instruction_interrupt_sample() -> Result<()> {
        for held in [false, true] {
            let mut bus = test_bus_with_pc(0x100);
            write_program(
                &mut bus,
                0x100,
                &[0x46fc, 0x2000, 0x4e71, 0x4e71, 0x4e71, 0x60fe],
            );
            write_program(&mut bus, 0x200, &[0x7007, 0x60fe]);
            set_autovector(&mut bus, 3, 0x200);
            bus.paula.intena = INT_MASTER | INT_VERTB;
            bus.irq_latency_setting = 5;
            let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
            machine.step_slice(1)?;
            machine.bus_mut().paula.intreq = INT_VERTB;
            machine.bus_mut().advance_devices(10);
            assert_eq!(machine.bus.sampled_irq_level, 0);
            machine.bus.ipl_sample_held = held;
            let mut checkpoint = Vec::new();
            machine.write_rollback_state(&mut checkpoint)?;
            machine.step_slice(1)?;
            assert_eq!(
                machine.pc(),
                0x106,
                "the old sample delays interrupt recognition"
            );
            let mut expected = Vec::new();
            machine.write_rollback_state(&mut expected)?;
            machine.step_slice(5)?;
            assert_eq!(machine.d(0), 7);
            machine.apply_rollback_state(&mut std::io::Cursor::new(&checkpoint))?;
            assert_eq!(machine.bus.sampled_irq_level, 0);
            assert_eq!(machine.bus.ipl_sample_held, held);
            machine.step_slice(1)?;
            let mut actual = Vec::new();
            machine.write_rollback_state(&mut actual)?;
            assert_eq!(
                actual, expected,
                "replay must take the interrupt on the same instruction"
            );
        }
        Ok(())
    }

    #[test]
    fn internal_ipl_poll_samples_fresh_and_holds_until_release() {
        let mut bus = test_bus_with_pc(0x100);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        bus.irq_latency_setting = 0;
        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false).unwrap();

        let rom = ROM_BASE as u32 + 0x100;
        machine.bus.read_word(rom);
        assert_eq!(machine.bus.sampled_irq_level, 0);

        machine.bus.bus.paula.intreq = INT_VERTB;
        AddressBus::ipl_poll_internal(&mut machine.bus);
        assert_eq!(machine.bus.sampled_irq_level, 3);
        assert!(machine.bus.ipl_sample_held);

        machine.bus.bus.paula.intreq = 0;
        machine.bus.read_word(rom);
        assert_eq!(machine.bus.sampled_irq_level, 3);

        AddressBus::ipl_release_sample(&mut machine.bus);
        machine.bus.read_word(rom);
        assert_eq!(machine.bus.sampled_irq_level, 0);
        assert!(!machine.bus.ipl_sample_held);
    }

    #[test]
    fn m68000_operand_and_qualified_poll_samples_use_distinct_deadlines() -> Result<()> {
        let mut bus = test_bus_with_pc(0x100);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        bus.paula.intreq = INT_VERTB;
        bus.irq_latency_setting = 6;
        // Let Paula's asserted source arm its recognition deadline, then place
        // the next ROM read exactly four CCKs before that deadline. The ROM
        // access itself consumes two CCKs on the stock 68000 bus.
        bus.advance_devices(1);
        let remaining = bus.next_irq_visible_cck().expect("IRQ latency armed");
        assert!(remaining >= 4);
        bus.advance_devices(remaining - 4);
        assert_eq!(bus.cpu_visible_intreq() & INT_VERTB, 0);

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.bus.bus.set_cpu_bus_arbitration_enabled(true);
        let rom = ROM_BASE as u32 + 0x100;
        machine.bus.read_word(rom);
        assert_eq!(machine.bus.sampled_irq_level, 0);
        assert_eq!(machine.bus.sampled_operand_irq_level, 3);
        assert_eq!(machine.bus.bus.cpu_visible_intreq() & INT_VERTB, 0);

        // The operand poll hook uses the value captured at read start even
        // though the read has advanced time. It can qualify four CCKs ahead
        // while the instruction-boundary sample remains two CCKs ahead.
        AddressBus::ipl_hold_operand_sample(&mut machine.bus);
        assert_eq!(machine.bus.sampled_irq_level, 3);
        assert!(machine.bus.ipl_sample_held);
        assert_eq!(machine.bus.bus.cpu_visible_intreq() & INT_VERTB, 0);

        AddressBus::ipl_release_sample(&mut machine.bus);
        let remaining = machine
            .bus
            .bus
            .next_irq_visible_cck()
            .expect("IRQ remains in its recognition delay");
        assert!(remaining >= 2);
        machine.bus.bus.advance_devices(remaining - 2);
        assert_eq!(machine.bus.bus.cpu_visible_intreq() & INT_VERTB, 0);
        machine.bus.read_word(rom);
        assert_eq!(machine.bus.sampled_irq_level, 3);
        assert_eq!(machine.bus.bus.cpu_visible_intreq() & INT_VERTB, INT_VERTB);
        Ok(())
    }

    #[test]
    fn early_ipl_poll_is_limited_to_the_68000_bus_and_zero_latency_is_raw() -> Result<()> {
        let delayed_bus = || {
            let mut bus = test_bus_with_pc(0x100);
            bus.paula.intena = INT_MASTER | INT_VERTB;
            bus.paula.intreq = INT_VERTB;
            bus.irq_latency_setting = 6;
            bus.advance_devices(1);
            let remaining = bus.next_irq_visible_cck().expect("IRQ latency armed");
            assert!(remaining >= 2);
            bus.advance_devices(remaining - 2);
            bus
        };

        // The 68010 shares the 68000's bus interface: its prefetch poll
        // qualifies a request two colour clocks ahead of the deadline too.
        let bus = delayed_bus();
        assert_eq!(bus.cpu_visible_intreq() & INT_VERTB, 0);
        let mut m68010 = M68kMachine::new(bus, CpuModel::M68010, false)?;
        m68010.bus.bus.set_cpu_bus_arbitration_enabled(true);
        assert!(m68010.bus.m68000_ipl_poll);
        m68010.bus.read_word(ROM_BASE as u32 + 0x100);
        assert_eq!(m68010.bus.sampled_irq_level, 3);

        // A 68020 does not: the request is not yet visible to it.
        let bus = delayed_bus();
        let mut m68ec020 = M68kMachine::new(bus, CpuModel::M68EC020, false)?;
        m68ec020.bus.bus.set_cpu_bus_arbitration_enabled(true);
        assert!(!m68ec020.bus.m68000_ipl_poll);
        m68ec020.bus.read_word(ROM_BASE as u32 + 0x100);
        assert_eq!(m68ec020.bus.sampled_irq_level, 0);

        let mut raw_bus = test_bus_with_pc(0x100);
        raw_bus.paula.intena = INT_MASTER | INT_VERTB;
        raw_bus.paula.intreq = INT_VERTB;
        raw_bus.irq_latency_setting = 0;
        raw_bus.advance_devices(1);
        let mut raw = M68kMachine::new(raw_bus, CpuModel::M68000, false)?;
        raw.bus.bus.set_cpu_bus_arbitration_enabled(true);
        raw.bus.read_word(ROM_BASE as u32 + 0x100);
        assert_eq!(raw.bus.sampled_irq_level, 3);
        assert_eq!(raw.bus.sampled_operand_irq_level, 3);
        Ok(())
    }

    #[test]
    fn irq_recognition_uses_previous_instruction_ipl_sample() -> Result<()> {
        // The instruction-boundary decision uses the previous instruction's
        // qualified sample: a source that becomes pending AFTER the final
        // bus access is ineligible at the next boundary and is recognized
        // after a later access takes a fresh sample.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x46FC, 0x2000, // MOVE #$2000,SR opens the IPL mask
                0x4E71, 0x4E71, 0x4E71, 0x4E71, 0x4E71, 0x4E71, // NOP run
            ],
        );
        write_program(&mut bus, 0x0000_0200, &[0x7007]); // handler: MOVEQ #7,D0
        set_autovector(&mut bus, 3, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        // Non-zero setting = the IPL pipe (armed when the device tick sees
        // the poked level below) plus the boundary-sampling delay.
        bus.irq_latency_setting = 5;

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.bus_mut().agnus.hpos = 0x21;

        machine.step_slice(1)?; // MOVE to SR; samples see no pending level
        machine.bus_mut().paula.intreq = INT_VERTB; // level 3 rises post-sample

        machine.step_slice(1)?; // boundary sample is stale: must not be taken
        assert_eq!(
            machine.d(0),
            0,
            "IRQ must not be taken before the pipe expires and a bus access \
             samples the new level"
        );
        assert_eq!(machine.pc(), 0x0000_0106);

        // The 5-cck pipe expires within the next couple of 2-cck NOPs; the
        // first bus access after that samples the level and the following
        // boundary takes the interrupt.
        machine.step_slice(5)?;
        assert_eq!(
            machine.d(0),
            7,
            "handler must run once pipe + sample elapse"
        );
        Ok(())
    }

    #[test]
    fn paula_irq_rte_restores_status_and_return_pc() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x46FC, 0x2000, // MOVE #$2000,SR
                0x7001, // MOVEQ #1,D0 after RTE
            ],
        );
        write_program(
            &mut bus,
            0x0000_0200,
            &[
                0x33FC, INT_VERTB, 0x00DF, 0xF09C, // MOVE.W #INT_VERTB,INTREQ
                0x4E73, // RTE
            ],
        );
        set_autovector(&mut bus, 3, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_VERTB;
        bus.paula.intreq = INT_VERTB;

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        let slice = machine.step_slice(4)?;

        assert_eq!(slice.instructions, 4);
        assert_eq!(machine.d(0), 1);
        assert_eq!(machine.pc(), 0x0000_0106);
        assert_eq!(machine.a(7), 0x0007_FFFE);
        assert_eq!(machine.sr() & 0x2700, 0x2000);
        assert_eq!(machine.bus().paula.intreq & INT_VERTB, 0);
        Ok(())
    }

    #[test]
    fn cia_irq_pending_during_cpu_slice_autovectors_before_next_instruction() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x46FC, 0x2000, // MOVE #$2000,SR to unmask level-2 interrupts.
                // MOVE.L $0000.W,$0008.W: a chip-access-heavy instruction whose
                // bus traffic advances CIA E-clock time past the timer underflow.
                0x21F8, 0x0000, 0x0008,
                0x7011, // MOVEQ #$11,D0, skipped until after the level-2 handler.
            ],
        );
        write_program(&mut bus, 0x0000_0200, &[0x7055]); // MOVEQ #$55,D0
        set_autovector(&mut bus, 2, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_PORTS;
        // Let the explicit CIA-output/Paula-input stages complete inside
        // MOVE.L. This fixture tests the slice barrier, not propagation.
        let _ = bus.cia_a.write(REG_TALO, 0);
        let _ = bus.cia_a.write(REG_TAHI, 0);
        let _ = bus.cia_a.write(REG_ICR, 0x80 | 0x01);
        let _ = bus.cia_a.write(REG_CRA, 0x11);
        // Mechanism test: immediate delivery (recognition latency tested by ROM).
        bus.irq_latency_setting = 0;

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.bus_mut().agnus.hpos = 0;
        machine.refresh_irq_line();
        // Slice: MOVE-to-SR, then the chip-access-heavy MOVE.L during which the
        // CIA timer underflows, then the level-2 handler's MOVEQ #$55 -- the
        // pending IRQ autovectors before MOVEQ #$11 can run.
        let slice = machine.step_slice(3)?;

        assert_eq!(slice.instructions, 3);
        assert_eq!(machine.d(0), 0x55);
        // Only the handler's MOVEQ has retired after the two mainline
        // instructions. Prefetch does not advance the architectural PC.
        assert_eq!(machine.pc(), 0x0000_0202);
        assert_ne!(machine.bus().paula.intreq & INT_PORTS, 0);
        assert_eq!(machine.bus().delivered_irq_pending & INT_PORTS, INT_PORTS);
        Ok(())
    }

    #[test]
    fn cpu_reset_instruction_resets_external_devices_without_resetting_cpu() -> Result<()> {
        let pc = 0x0000_0100;
        let mut bus = test_bus_with_pc(pc);
        write_program(
            &mut bus,
            pc,
            &[
                0x4E70, // RESET
                0x4E71, // NOP prefetched before RESET restores the overlay.
            ],
        );

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        {
            let bus = machine.bus_mut();
            bus.mem.chip_ram[4..8].copy_from_slice(&0x00C0_0276u32.to_be_bytes());
            bus.mem.chip_ram[0x1234] = 0xAA;
            bus.mem.overlay = false;
            bus.overlay_disable_pending = true;
            let _ = bus.cia_a.write(REG_DDRA, 0x03);
            let _ = bus.cia_a.write(REG_PRA, 0x00);
            bus.agnus.write_copcon(0x0002);
        }
        assert_ne!(machine.bus().agnus.copcon, 0);
        let start_cck = machine.bus().emulated_cck();
        let slice = machine.step_slice(1)?;

        assert_eq!(slice.instructions, 1);
        assert_eq!(machine.bus().agnus.copcon, 0);
        assert!(machine.bus().mem.overlay);
        assert!(!machine.bus().overlay_disable_pending);
        assert_eq!(machine.bus().cia_a.peek_register(REG_DDRA), 0);
        assert_eq!(machine.bus().cia_a.peek_register(REG_PRA), 0xC1);
        assert_eq!(machine.bus().mem.chip_ram[0x1234], 0xAA);
        assert!(machine.bus().emulated_cck() > start_cck);
        assert_eq!(machine.pc(), pc + 2);
        Ok(())
    }

    #[test]
    fn cpu_reset_instruction_leaves_fat_gary_coldboot_clear() -> Result<()> {
        // Kickstart clears Gary's COLDBOOT latch on every boot, and
        // ColdReboot()'s RESET instruction must not set it again: the A3000
        // reset code tests the bit and, finding it set, clears $4 and cold
        // starts, losing the KickTag/KickMem state a warm reboot carries
        // (the Kickstart 3.2 boot menu's boot-device choice rides on it).
        // The program runs from slow RAM: RESET brings the overlay back over
        // chip RAM and un-configures the Zorro fast RAM, but leaves $C00000.
        let pc = SLOW_RAM_BASE as u32 + 0x100;
        let mut bus = test_bus_with_pc(pc);
        bus.attach_gary(crate::gary::Gary::new());
        write_program(
            &mut bus,
            pc,
            &[
                0x08B9, 0x0007, 0x00DE, 0x0002, // BCLR #7,$DE0002
                0x4E70, // RESET
                0x0839, 0x0007, 0x00DE, 0x0002, // BTST #7,$DE0002
                0x57C0, // SEQ D0: $FF when COLDBOOT reads clear
            ],
        );

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.bus_mut().mem.overlay = false;
        let slice = machine.step_slice(4)?;

        assert_eq!(slice.instructions, 4);
        assert_eq!(
            machine.d(0) & 0xFF,
            0xFF,
            "the reboot after RESET reads as warm"
        );
        Ok(())
    }

    #[test]
    fn stopped_irq_refresh_does_not_advance_time_or_consume_poll_wait() -> Result<()> {
        let mut bus = test_bus_with_pc(0x100);
        write_program(&mut bus, 0x100, &[0x4e72, 0x2000]);
        write_program(&mut bus, 0x200, &[0x4e71]);
        set_autovector(&mut bus, 1, 0x200);
        bus.paula.intena = INT_MASTER | 4;
        bus.irq_latency_setting = 6;
        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.step_slice(1)?;
        machine.bus_mut().paula.intreq = 4;
        for _ in 0..7 {
            machine.bus_mut().advance_cpu_idle_devices(1);
        }
        let before = machine.bus().emulated_cck();
        assert_eq!(machine.refresh_irq_line(), 0);
        assert_eq!(machine.bus().emulated_cck(), before);
        assert_eq!(machine.bus().slice_bus_advanced_cck(), 0);
        let mut checkpoint = Vec::new();
        machine.write_state(&mut checkpoint)?;
        let run = machine.step_slice(1)?;
        assert!(!machine.stopped());
        assert_eq!(
            machine.bus().emulated_cck() - before,
            u64::from(run.bus_advanced_cck)
        );
        assert_ne!(run.bus_advanced_cck, 0);
        let automatic_time = machine.bus().emulated_cck();
        let automatic_pc = machine.pc();
        machine.apply_state(&mut std::io::Cursor::new(checkpoint))?;
        machine.bus_mut().advance_cpu_idle_devices(1);
        let aligned = machine.step_slice(1)?;
        assert_eq!(machine.bus().emulated_cck(), automatic_time);
        assert_eq!(machine.pc(), automatic_pc);
        assert_eq!(run.bus_advanced_cck, aligned.bus_advanced_cck + 1);
        assert_eq!(run.cpu_cck, aligned.cpu_cck + 1);
        assert_eq!(run.cpu_cycles, aligned.cpu_cycles + 2);
        Ok(())
    }

    #[test]
    fn stopped_cpu_poll_phase_survives_restore_between_polls() -> Result<()> {
        let mut bus = test_bus_with_pc(0x100);
        write_program(&mut bus, 0x100, &[0x4e72, 0x2000]);
        write_program(&mut bus, 0x200, &[0x3b6e, 0x0006, 0x0000]);
        set_autovector(&mut bus, 1, 0x200);
        bus.paula.intena = INT_MASTER | 4;
        bus.irq_latency_setting = 6;
        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.cpu.dar[13] = 0x400;
        machine.cpu.dar[14] = CUSTOM_BASE;
        machine.step_slice(1)?;
        let phase = machine.stop_poll_phase;
        machine.bus_mut().advance_cpu_idle_devices(1);
        machine.bus_mut().paula.intreq = 4;
        machine.bus_mut().advance_cpu_idle_devices(6);
        let mut checkpoint = Vec::new();
        machine.write_state(&mut checkpoint)?;
        machine.step_slice(1)?;
        let expected_beam = machine.bus().peek_word_any(0x400);
        let expected_time = machine.bus().emulated_cck();
        machine.apply_state(&mut std::io::Cursor::new(&checkpoint))?;
        assert_eq!(machine.stop_poll_phase, phase);
        machine.step_slice(1)?;
        assert_eq!(machine.bus().peek_word_any(0x400), expected_beam);
        assert_eq!(machine.bus().emulated_cck(), expected_time);
        Ok(())
    }

    #[test]
    fn copper_softint_wakes_stop_at_a500_hardware_beam_positions() -> Result<()> {
        // amiga-hardware-probes: WAIT line 64 at sixteen horizontal phases, then
        // MOVE SET|SOFTINT to INTREQ. The first handler instruction copies
        // VHPOSR, exactly as on the physical 512K-chip/512K-slow A500.
        for phase in 0..16 {
            let target_h = 0x40 + phase * 2;
            let mut bus = test_bus_with_pc(0x100);
            bus.set_agnus_revision(crate::chipset::agnus::AgnusRevision::Ecs8372Rev4);
            write_program(&mut bus, 0x100, &[0x4e72, 0x2000]); // STOP #$2000
            write_program(&mut bus, 0x200, &[0x3b6e, 0x0006, 0x0000]);
            write_program(
                &mut bus,
                0x300,
                &[
                    0x4001 | target_h,
                    0xfffe,
                    0x009c,
                    0x8004, // SET|SOFTINT
                    0xffff,
                    0xfffe,
                ],
            );
            set_autovector(&mut bus, 1, 0x200);
            bus.paula.intena = INT_MASTER | 0x0004;
            bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
            bus.copper.jump(0x300);
            bus.irq_latency_setting = 6;
            let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
            machine.cpu.dar[13] = 0x400;
            machine.cpu.dar[14] = 0x00df_f000;
            machine.step_slice(1)?;
            assert!(machine.stopped());
            for _ in 0..20_000 {
                machine.step_slice(1)?;
                if !machine.stopped() {
                    break;
                }
                machine.bus_mut().advance_cpu_idle_devices(1);
            }
            assert!(!machine.stopped(), "SOFTINT must wake STOP");
            assert_eq!(
                machine.bus().peek_word_any(0x400),
                0x4000 | (target_h + 37),
                "hardware VHPOSR capture at phase {phase}"
            );
        }
        Ok(())
    }

    #[test]
    fn copper_irq_asserted_during_cpu_bus_wait_is_acknowledged() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x46FC, 0x2000, // MOVE #$2000,SR while fetch waits behind Copper DMA.
                0x7011, // MOVEQ #$11,D0, skipped until after the level-3 handler.
            ],
        );
        write_program(&mut bus, 0x0000_0200, &[0x7066]); // MOVEQ #$66,D0
        write_program(
            &mut bus,
            0x0000_0300,
            &[
                0x009C,
                0x8000 | INT_COPER, // Copper MOVE INTREQ,SET|COPER
                0xFFFF,
                0xFFFE,
            ],
        );
        set_autovector(&mut bus, 3, 0x0000_0200);
        bus.paula.intena = INT_MASTER | INT_COPER;
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
        bus.copper.jump(0x0000_0300);
        // Mechanism test: immediate delivery (recognition latency tested by ROM).
        bus.irq_latency_setting = 0;
        // The last-writer table records where the Copper's INTREQ write lands.
        bus.set_chipset_validation(true);

        let mut machine = M68kMachine::new(bus, CpuModel::M68000, false)?;
        machine.bus_mut().agnus.hpos = 0x20;
        machine.refresh_irq_line();
        let slice = machine.step_slice(2)?;

        assert_eq!(slice.instructions, 2);
        assert_eq!(machine.d(0), 0x66);
        assert_eq!(machine.bus().delivered_irq_pending & INT_COPER, INT_COPER);
        // The Copper yields every other contended color clock to the waiting
        // CPU (its MOVE writes one register every 4 color clocks, leaving the
        // alternate cycle free). Starting at hpos 0x20 the Copper fetches its
        // MOVE's first word at 0x20, the CPU takes 0x21, and the Copper writes
        // INTREQ on its second-word fetch at 0x22.
        let intreq = machine
            .bus()
            .custom_reg_last_write(0x09C)
            .expect("Copper INTREQ write recorded");
        assert_eq!((intreq.vpos, intreq.hpos), (0, 0x22));
        Ok(())
    }

    #[test]
    fn save_state_round_trip_replays_identically() -> Result<()> {
        // A chip-RAM loop that increments a counter word and copies it to
        // COLOR00 each iteration, so CPU progress, chip-RAM contents, and
        // the beam-event capture all advance between snapshots.
        let mut bus = test_bus_with_pc(0x1000);
        write_program(
            &mut bus,
            0x1000,
            &[
                0x5279, 0x0000, 0x2000, // addq.w  #1,$2000.l
                0x33F9, 0x0000, 0x2000, 0x00DF, 0xF180, // move.w $2000.l,$DFF180.l
                0x60EE, // bra.s back to 0x1000
            ],
        );
        let mut machine = build(bus, CpuModel::M68000, false, 2, Default::default(), false)?;

        // Get past the first frame wraps so the per-frame capture buffers
        // hold both current- and last-frame contents when the state is taken.
        while machine.bus().emulated_frames() < 2 {
            machine.step_slice(1000)?;
        }

        let temp = std::env::temp_dir();
        let state_path = |name: &str| {
            temp.join(format!(
                "copperline-savestate-test-{}-{name}.clstate",
                std::process::id()
            ))
        };
        let state_t1 = state_path("t1");
        let state_t2 = state_path("t2");
        let state_t2_replay = state_path("t2-replay");
        let descriptor = crate::config::MachineDescriptor::default();

        crate::savestate::save(&machine, &descriptor, None, &state_t1)?;
        let run_trace = |machine: &mut M68kMachine| -> Result<Vec<(u32, u16, u64, u16)>> {
            let mut trace = Vec::new();
            for _ in 0..10 {
                machine.step_slice(2000)?;
                trace.push((
                    machine.pc(),
                    machine.sr(),
                    machine.bus().emulated_frames(),
                    read_chip_word(machine.bus(), 0x2000),
                ));
            }
            Ok(trace)
        };
        let original = run_trace(&mut machine)?;
        crate::savestate::save(&machine, &descriptor, None, &state_t2)?;
        // The loop actually ran: the counter advanced and frames elapsed.
        assert!(original.last().unwrap().3 > original.first().unwrap().3);

        // Rewind the same machine back to T1 and replay the same steps.
        crate::savestate::load(&mut machine, &state_t1)?;
        let replay = run_trace(&mut machine)?;
        crate::savestate::save(&machine, &descriptor, None, &state_t2_replay)?;

        assert_eq!(original, replay);
        // Byte-identical re-serialization is the strong check: every
        // serialized field of CPU, Bus, and chipset state round-tripped
        // and the replay diverged nowhere.
        assert_eq!(
            std::fs::read(&state_t2)?,
            std::fs::read(&state_t2_replay)?,
            "replayed state diverged from the original timeline"
        );

        for path in [&state_t1, &state_t2, &state_t2_replay] {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    /// The reverse-debug snapshot ring reconstructs an earlier instruction
    /// boundary exactly (reverse step) and pins the last writer of a watched
    /// word, using the same chip-RAM counter loop as the save-state test.
    #[test]
    fn reverse_step_reconstructs_earlier_state_and_finds_last_writer() -> Result<()> {
        use crate::config::PacingBudget;
        use crate::emulator::Emulator;
        use crate::timetravel::ReverseOutcome;

        let mut bus = test_bus_with_pc(0x1000);
        // addq.w #1,$2000 ; move.w $2000,$DFF180 ; bra back. Only the addq
        // (at PC $1000) writes $2000, so the last writer is unambiguous.
        write_program(
            &mut bus,
            0x1000,
            &[
                0x5279, 0x0000, 0x2000, // addq.w  #1,$2000.l
                0x33F9, 0x0000, 0x2000, 0x00DF, 0xF180, // move.w $2000.l,$DFF180.l
                0x60EE, // bra.s   $1000
            ],
        );
        let mut emu = Emulator::new(
            bus,
            CpuModel::M68000,
            false,
            Default::default(),
            PacingBudget::Instructions,
            2,
            false,
        )?;
        emu.enable_time_travel(256, 1);

        // Run a handful of frames so the ring holds several snapshots.
        while emu.bus().emulated_frames() < 6 {
            emu.step_frame()?;
        }

        let pos_now = emu.retired_instructions();
        let sample = |emu: &Emulator| {
            (
                emu.machine.pc(),
                emu.machine.sr(),
                emu.bus().emulated_frames(),
                emu.bus().emulated_cck(),
                emu.bus().peek_word_any(0x2000),
            )
        };
        let here = sample(&emu);
        assert!(here.4 > 0, "the counter loop actually ran");

        // Step back 100 instructions, then replay forward to the original
        // position: the reconstructed state must match exactly.
        match emu.tt_reverse_step(100)? {
            ReverseOutcome::Found(pos) => assert_eq!(pos, pos_now - 100),
            other => panic!("reverse step did not land in history: {other:?}"),
        }
        assert_eq!(emu.retired_instructions(), pos_now - 100);
        match emu.tt_restore_to(pos_now)? {
            ReverseOutcome::Found(()) => {}
            other => panic!("restore_to forward replay failed: {other:?}"),
        }
        assert_eq!(
            sample(&emu),
            here,
            "replay to the original position diverged"
        );

        // The last instruction to write $2000 before now is the addq at $1000.
        match emu.tt_last_writer(0x2000, pos_now)? {
            ReverseOutcome::Found(rec) => {
                assert_eq!(rec.addr, 0x2000);
                assert_eq!(rec.pc, 0x1000, "addq is the only writer of $2000");
                assert_eq!(rec.new, rec.old.wrapping_add(1), "addq increments by one");
                assert_eq!(
                    emu.retired_instructions(),
                    rec.pos,
                    "machine parked on the writing instruction"
                );
            }
            other => panic!("last writer not found in history: {other:?}"),
        }
        Ok(())
    }

    /// Reverse replay re-applies logged input at its original position: a
    /// mouse motion noted mid-run is reproduced when replaying through that
    /// point from an earlier snapshot, so the reconstructed state matches.
    #[test]
    fn reverse_replay_reproduces_logged_input() -> Result<()> {
        use crate::config::PacingBudget;
        use crate::emulator::Emulator;
        use crate::inputsched::ReplayAction;
        use crate::timetravel::ReverseOutcome;

        let mut bus = test_bus_with_pc(0x1000);
        write_program(
            &mut bus,
            0x1000,
            &[
                0x5279, 0x0000, 0x2000, // addq.w  #1,$2000.l
                0x60FA, // bra.s   $1000
            ],
        );
        let mut emu = Emulator::new(
            bus,
            CpuModel::M68000,
            false,
            Default::default(),
            PacingBudget::Instructions,
            2,
            false,
        )?;
        // A huge interval keeps a single early anchor, so every reverse op
        // replays from before the input below -- exercising re-application.
        emu.enable_time_travel(256, 100_000);

        while emu.bus().emulated_frames() < 3 {
            emu.step_frame()?;
        }
        // Apply a port-1 mouse motion live and note it for replay, exactly as
        // the window's add_mouse_delta_i32 does.
        emu.bus_mut().input.add_mouse_delta(0, 40, 0);
        emu.tt_note_input(ReplayAction::MouseMove {
            port: 0,
            dx: 40,
            dy: 0,
        });

        while emu.bus().emulated_frames() < 6 {
            emu.step_frame()?;
        }
        let pos_now = emu.retired_instructions();
        let counter_with_input = emu.bus().input.ports[0].counter_x;
        assert_eq!(counter_with_input, 40, "the motion landed");

        // Reverse to before the motion: replaying from the early anchor stops
        // short of the note, so the counter is back to zero.
        match emu.tt_reverse_step(pos_now / 2)? {
            ReverseOutcome::Found(_) => {}
            other => panic!("reverse step failed: {other:?}"),
        }
        assert!(
            emu.retired_instructions() < pos_now,
            "actually stepped back"
        );

        // Replay forward through the note again: the motion is re-applied, so
        // the reconstructed counter matches the original timeline.
        match emu.tt_restore_to(pos_now)? {
            ReverseOutcome::Found(()) => {}
            other => panic!("restore_to failed: {other:?}"),
        }
        assert_eq!(
            emu.bus().input.ports[0].counter_x,
            counter_with_input,
            "replay did not reproduce the logged mouse motion"
        );
        Ok(())
    }

    /// A fired reverse watchpoint must not perturb the forward timeline: the
    /// state-mutating backward query is bracketed by snapshot/restore, so a
    /// run with the watch armed matches one without it instruction-for-byte.
    #[test]
    fn reverse_watchpoint_does_not_disturb_the_forward_run() -> Result<()> {
        use crate::config::PacingBudget;
        use crate::emulator::Emulator;

        let program = [
            0x5279, 0x0000, 0x2000, // addq.w  #1,$2000.l
            0x60FA, // bra.s   $1000
        ];
        let build = || -> Result<Emulator> {
            let mut bus = test_bus_with_pc(0x1000);
            write_program(&mut bus, 0x1000, &program);
            let mut emu = Emulator::new(
                bus,
                CpuModel::M68000,
                false,
                Default::default(),
                PacingBudget::Instructions,
                2,
                false,
            )?;
            emu.enable_time_travel(256, 2);
            Ok(emu)
        };

        let mut armed = build()?;
        // Fire the query partway through the run.
        armed.arm_reverse_watch(0x2000, Some(0.02));
        let mut plain = build()?;

        for _ in 0..8 {
            armed.step_frame()?;
            plain.step_frame()?;
        }

        assert_eq!(armed.machine.pc(), plain.machine.pc());
        assert_eq!(armed.machine.sr(), plain.machine.sr());
        assert_eq!(armed.bus().emulated_frames(), plain.bus().emulated_frames());
        assert_eq!(armed.bus().emulated_cck(), plain.bus().emulated_cck());
        assert_eq!(
            armed.bus().peek_word_any(0x2000),
            plain.bus().peek_word_any(0x2000),
            "the reverse watchpoint corrupted the forward timeline"
        );
        assert_eq!(armed.retired_instructions(), plain.retired_instructions());
        Ok(())
    }

    // ----- FPU (68881/68882 via the coprocessor interface) ---------------

    fn fpu_machine(bus: Bus) -> Result<M68kMachine> {
        M68kMachine::new(bus, CpuModel::M68020, true)
    }

    fn read_chip_f64(bus: &Bus, addr: u32) -> f64 {
        let hi = read_chip_long(bus, addr) as u64;
        let lo = read_chip_long(bus, addr + 4) as u64;
        f64::from_bits((hi << 32) | lo)
    }

    #[test]
    fn fpu_fmovecr_pi_round_trips_through_memory() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x207C, 0x0000, 0x3000, // MOVEA.L #$3000,A0
                0xF200, 0x5C00, // FMOVECR #0,FP0 (pi)
                0xF210, 0x7400, // FMOVE.D FP0,(A0)
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(3)?;
        assert_eq!(read_chip_f64(machine.bus(), 0x3000), std::f64::consts::PI);
        Ok(())
    }

    #[test]
    fn fpu_arithmetic_chain_produces_exact_double() -> Result<()> {
        // (3.0 + 14) / 4 = 4.25, exactly representable.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x207C, 0x0000, 0x3000, // MOVEA.L #$3000,A0
                0xF23C, 0x5400, 0x4008, 0x0000, 0x0000, 0x0000, // FMOVE.D #3.0,FP0
                0xF23C, 0x4022, 0x0000, 0x000E, // FADD.L #14,FP0
                0xF23C, 0x4020, 0x0000, 0x0004, // FDIV.L #4,FP0
                0xF210, 0x7400, // FMOVE.D FP0,(A0)
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(5)?;
        assert_eq!(read_chip_f64(machine.bus(), 0x3000), 4.25);
        Ok(())
    }

    #[test]
    fn fpu_fcmp_drives_fbcc_branches() -> Result<()> {
        // FP0 = 2, FP1 = 3; FCMP FP1,FP0 computes FP0 - FP1 = -1 (N set).
        // FBLT takes its branch; the fallthrough path would write a
        // different marker.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0xF23C, 0x4000, 0x0000, 0x0002, // FMOVE.L #2,FP0
                0xF23C, 0x4080, 0x0000, 0x0003, // FMOVE.L #3,FP1
                0xF200, 0x0438, // FCMP.X FP1,FP0
                0xF294, 0x0008, // FBLT.W +8 (to 0x011A)
                0x31FC, 0x00BB, 0x3000, // MOVE.W #$BB,$3000.W (skipped)
                0x31FC, 0x00AA, 0x3000, // 0x011A: MOVE.W #$AA,$3000.W
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(5)?;
        assert_eq!(read_chip_word(machine.bus(), 0x3000), 0x00AA);
        Ok(())
    }

    #[test]
    fn fpu_fmove_extended_spill_and_reload_round_trips() -> Result<()> {
        // The compiler register-spill idiom: FMOVE.X FPn,-(A7) and back.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x207C, 0x0000, 0x3000, // MOVEA.L #$3000,A0
                0xF23C, 0x5400, 0x3FF8, 0xD3C2, 0x1234, 0x5678, // FMOVE.D #x,FP0
                0xF227, 0x6800, // FMOVE.X FP0,-(A7)
                0xF21F, 0x4980, // FMOVE.X (A7)+,FP3
                0xF210, 0x7580, // FMOVE.D FP3,(A0)
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(5)?;
        let expected = f64::from_bits(0x3FF8_D3C2_1234_5678);
        assert_eq!(read_chip_f64(machine.bus(), 0x3000), expected);
        Ok(())
    }

    #[test]
    fn fpu_fmovem_saves_and_restores_registers() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x207C, 0x0000, 0x3000, // MOVEA.L #$3000,A0
                0xF23C, 0x4000, 0x0000, 0x0007, // FMOVE.L #7,FP0
                0xF23C, 0x4080, 0x0000, 0x002A, // FMOVE.L #42,FP1
                0xF227, 0xE003, // FMOVEM.X FP0-FP1,-(A7) (predec mask: FPn in bit n)
                0xF23C, 0x4000, 0x0000, 0x0000, // FMOVE.L #0,FP0 (clobber)
                0xF23C, 0x4080, 0x0000, 0x0000, // FMOVE.L #0,FP1 (clobber)
                0xF21F, 0xD0C0, // FMOVEM.X (A7)+,FP0-FP1
                0xF210, 0x7400, // FMOVE.D FP0,(A0)
                0xF210, 0x7480, // FMOVE.D FP1,(A0) -- second run overwrites
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(8)?;
        assert_eq!(read_chip_f64(machine.bus(), 0x3000), 7.0);
        machine.step_slice(1)?;
        assert_eq!(read_chip_f64(machine.bus(), 0x3000), 42.0);
        Ok(())
    }

    #[test]
    fn fpu_indexed_addressing_reads_operands() -> Result<()> {
        // FMOVE.S (8,A0,D1.L),FP0 exercises the brief-extension-word
        // indexed mode through the FPU operand resolver.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_chip_long(&mut bus, 0x3000 + 8 + 4, (1.5f32).to_bits());
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x207C, 0x0000, 0x3000, // MOVEA.L #$3000,A0
                0x223C, 0x0000, 0x0004, // MOVE.L #4,D1
                0xF230, 0x4400, 0x1808, // FMOVE.S (8,A0,D1.L),FP0
                0xF210, 0x7400, // FMOVE.D FP0,(A0)
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(4)?;
        assert_eq!(read_chip_f64(machine.bus(), 0x3000), 1.5);
        Ok(())
    }

    #[test]
    fn fpu_fmove_long_saturates_and_rounds() -> Result<()> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x207C, 0x0000, 0x3000, // MOVEA.L #$3000,A0
                0xF23C, 0x5400, 0x4002, 0x6666, 0x6666, 0x6666, // FMOVE.D #2.3,FP0
                0xF210, 0x6000, // FMOVE.L FP0,(A0)
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(3)?;
        assert_eq!(read_chip_long(machine.bus(), 0x3000), 2);
        Ok(())
    }

    #[test]
    fn fpu_fdbcc_loops_until_count_expires() -> Result<()> {
        // FP condition F (never true) turns FDBF into a plain counted
        // loop: D1 counts 3,2,1,0,-1 and the loop body runs 4 times.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x223C, 0x0000, 0x0003, // MOVE.L #3,D1
                0x4242, // CLR.W D2
                0x5242, // 0x010A: ADDQ.W #1,D2
                0xF249, 0x0000, 0xFFFA, // FDBF D1,-6 (back to 0x010A)
                0x31C2, 0x3000, // MOVE.W D2,$3000.W
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(2 + 4 * 2 + 1)?;
        assert_eq!(read_chip_word(machine.bus(), 0x3000), 4);
        Ok(())
    }

    #[test]
    fn fpu_fsave_frestore_round_trip_preserves_null_state() -> Result<()> {
        // The exec-style detection/context-switch sequence: FSAVE writes
        // a frame, FRESTORE consumes it. After an FRESTORE of a NULL
        // frame the next FSAVE writes a NULL frame (one long).
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x2E7C, 0x0000, 0x4000, // MOVEA.L #$4000,A7
                0xF327, // FSAVE -(A7)
                0xF35F, // FRESTORE (A7)+
                0x31FC, 0x0001, 0x3000, // MOVE.W #1,$3000.W (alive marker)
            ],
        );
        let mut machine = fpu_machine(bus)?;
        machine.step_slice(4)?;
        assert_eq!(read_chip_word(machine.bus(), 0x3000), 1);
        // The stack pointer is balanced after the save/restore pair.
        assert_eq!(machine.cpu.a(7), 0x4000);
        Ok(())
    }

    #[test]
    fn fpu_disabled_machine_still_traps_f_line() -> Result<()> {
        // Without an FPU fitted the same instruction takes the Line-F
        // exception, which is how boot code detects the FPU's absence.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &[0xF200, 0x5C00]); // FMOVECR #0,FP0
        write_chip_long(&mut bus, 0x2C, 0x0000_0200); // Line-F vector
        write_program(&mut bus, 0x0000_0200, &[0x4E71]); // handler NOP
        let mut machine = M68kMachine::new(bus, CpuModel::M68020, false)?;
        machine.step_slice(1)?;
        assert_eq!(machine.pc(), 0x0000_0200);
        Ok(())
    }

    #[test]
    fn m68060_reset_disables_the_fpu_until_pcr_dfp_is_cleared() -> Result<()> {
        // A 060 board's boot ROM sets PCR.DFP on every reset, because the
        // 060's three-long NULL state frame does not fit exec's hand-built
        // task contexts; 68060.library clears it again. An LC/EC060 shows
        // the same disabled FPU, and its DFP must survive resets too.
        for fpu in [true, false] {
            let mut bus = test_bus_with_pc(0x0000_0100);
            write_program(
                &mut bus,
                0x0000_0100,
                &[
                    0xF200, 0xB000, // FMOVE.L FPCR,D0
                    0x31FC, 0x0001, 0x3000, // MOVE.W #1,$3000.W (alive marker)
                ],
            );
            // Line-F vector. The FPU-disabled exception is pre-instruction:
            // the handler enables the FPU and RTE restarts the faulting
            // instruction.
            write_chip_long(&mut bus, 0x2C, 0x0000_0200);
            write_program(
                &mut bus,
                0x0000_0200,
                &[
                    0x7000, // MOVEQ #0,D0
                    0x4E7B, 0x0808, // MOVEC D0,PCR (clears DFP)
                    0x4E73, // RTE
                ],
            );
            let mut machine = M68kMachine::new(bus, CpuModel::M68060, fpu)?;
            assert_ne!(machine.cpu.pcr & m68k::PCR_DFP, 0, "power-on, fpu={fpu}");

            machine.step_slice(1)?;
            assert_eq!(machine.pc(), 0x0000_0200, "disabled FPU traps, fpu={fpu}");
            let frame = machine.cpu.a(7);
            assert_eq!(
                read_chip_word(machine.bus(), frame + 6),
                0x402C,
                "format $4 FPU-disabled frame on the Line-F vector, fpu={fpu}"
            );
            assert_eq!(read_chip_long(machine.bus(), frame + 2), 0x0000_0100);
            assert_eq!(read_chip_long(machine.bus(), frame + 0x0C), 0x0000_0100);
            if fpu {
                // Handler (3), restarted FMOVE, alive marker.
                machine.step_slice(5)?;
                assert_eq!(read_chip_word(machine.bus(), 0x3000), 1);
                assert_eq!(machine.cpu.pcr & m68k::PCR_DFP, 0);
            }

            // A hardware reset re-runs the board firmware: DFP is set.
            machine.reset_after_bus_reset();
            assert_ne!(machine.cpu.pcr & m68k::PCR_DFP, 0, "after reset, fpu={fpu}");
        }
        Ok(())
    }

    #[test]
    fn m68lc060_pcr_reports_its_identification_and_holds_dfp() -> Result<()> {
        // The FPU-less MC68LC060/MC68EC060 identifies as $0431 in
        // PCR[31:16] (the full MC68060 is $0430) and has no FPU for a
        // cleared DFP to enable: the bit stays set across MOVEC writes and
        // resets, where the full part's DFP is software's to clear.
        for (fpu, id) in [(true, 0x0430u32), (false, 0x0431)] {
            let mut bus = test_bus_with_pc(0x0000_0100);
            write_program(
                &mut bus,
                0x0000_0100,
                &[
                    0x7000, // MOVEQ #0,D0
                    0x4E7B, 0x0808, // MOVEC D0,PCR (clear EDEBUG/DFP/ESS)
                    0x4E7A, 0x1808, // MOVEC PCR,D1
                ],
            );
            let mut machine = M68kMachine::new(bus, CpuModel::M68060, fpu)?;
            // Identification in the high half, revision 1, DFP from reset.
            let reset_pcr = (id << 16) | 0x0100 | m68k::PCR_DFP;
            assert_eq!(machine.cpu.pcr, reset_pcr, "power-on, fpu={fpu}");

            machine.step_slice(3)?;
            let held = if fpu { 0 } else { m68k::PCR_DFP };
            assert_eq!(
                machine.cpu.d(1),
                (id << 16) | 0x0100 | held,
                "PCR after MOVEC clears it, fpu={fpu}"
            );

            machine.reset_after_bus_reset();
            assert_eq!(machine.cpu.pcr, reset_pcr, "after reset, fpu={fpu}");
        }
        Ok(())
    }

    /// Exception handlers for the MMU-less CPU tests: each records its
    /// vector in D7 and parks, so a test can tell "no exception" (D7 = 0)
    /// from the bus error, illegal instruction, privilege violation, trace
    /// or Line-F an MMU-less part must not (or must) raise.
    fn install_parking_handlers(bus: &mut Bus) {
        for (vector, handler) in [
            (2u16, 0x0200u32),
            (4, 0x0210),
            (8, 0x0220),
            (9, 0x0240),
            (11, 0x0230),
        ] {
            write_chip_long(bus, u32::from(vector) * 4, handler);
            write_program(bus, handler, &[0x7E00 | vector, 0x60FE]); // MOVEQ #v,D7 ; BRA.S *
        }
    }

    /// The EC030's access control unit program: AC0 round trip, a PTEST
    /// hit and miss, PFLUSHA, and the TC encodings the part lacks.
    const EC030_ACU_PROGRAM: [u16; 31] = [
        0xF038, 0x0800, 0x3000, // PMOVE $3000.W,AC0
        0xF038, 0x0A00, 0x3004, // PMOVE AC0,$3004.W
        0x207C, 0x0012, 0x3456, // MOVEA.L #$00123456,A0
        0xF010, 0x8211, // PTESTR #1,(A0)
        0xF038, 0x6200, 0x3008, // PMOVE ACUSR,$3008.W
        0x207C, 0x0100, 0x0000, // MOVEA.L #$01000000,A0
        0xF010, 0x8211, // PTESTR #1,(A0)
        0xF038, 0x6200, 0x300A, // PMOVE ACUSR,$300A.W
        0xF000, 0x2400, // PFLUSHA
        0xF038, 0x4200, 0x300C, // PMOVE TC,$300C.W
        0xF038, 0x4000, 0x3010, // PMOVE $3010.W,TC
        0x7007, // MOVEQ #7,D0
    ];

    fn ec030_acu_machine(jit: bool) -> Result<M68kMachine> {
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(&mut bus, 0x0000_0100, &EC030_ACU_PROGRAM);
        install_parking_handlers(&mut bus);
        // AC0: enabled, $00xxxxxx, any function code, reads and writes.
        write_chip_long(&mut bus, 0x3000, 0x0000_8107);
        write_chip_long(&mut bus, 0x3008, 0xFFFF_FFFF);
        write_chip_long(&mut bus, 0x300C, 0xFFFF_FFFF);
        // A TC value that would enable a 68030's translation.
        write_chip_long(&mut bus, 0x3010, 0x80C0_7760);
        let mut machine = M68kMachine::new(bus, CpuModel::M68EC030, false)?;
        machine.bus_mut().agnus.hpos = 0x21;
        machine.set_jit_enabled(jit);
        Ok(machine)
    }

    #[test]
    fn ec030_access_control_unit_answers_pmmu_instructions() -> Result<()> {
        // The 68EC030 has an access control unit where the 68030's PMMU
        // sits: PMOVE reaches AC0/AC1/ACUSR, PTEST sets ACUSR bit 6 on an
        // AC match, PFLUSH has no effect, and none of them trap (M68000PRM
        // PMOVE/PTEST (MC68EC030)). The batch path surfaces the core's
        // Line-F the same way as the precise step, so both must agree.
        for jit in [false, true] {
            let mut machine = ec030_acu_machine(jit)?;
            assert!(!machine.cpu.has_pmmu, "the EC030 has no paged MMU");
            assert_eq!(
                machine.jit_enabled() && machine.jit_fast_path_ok(),
                jit,
                "batch path in use"
            );
            machine.step_slice(13)?;

            assert_eq!(machine.d(7), 0, "no exception, jit={jit}");
            assert_eq!(machine.d(0), 7, "ran to the end, jit={jit}");
            assert_eq!(machine.cpu.mmu_tt0, 0x0000_8107, "AC0 loaded, jit={jit}");
            assert_eq!(read_chip_long(machine.bus(), 0x3004), 0x0000_8107);
            assert_eq!(
                read_chip_word(machine.bus(), 0x3008),
                0x0040,
                "PTEST inside AC0 sets ACUSR.AC, jit={jit}"
            );
            assert_eq!(
                read_chip_word(machine.bus(), 0x300A),
                0x0000,
                "PTEST outside AC0/AC1 clears it, jit={jit}"
            );
            assert_eq!(
                machine.cpu.a(0),
                0x0100_0000,
                "PTEST leaves An alone, jit={jit}"
            );
            assert_eq!(
                read_chip_long(machine.bus(), 0x300C),
                0,
                "there is no TC to read back, jit={jit}"
            );
            assert_eq!(machine.cpu.mmu_tc, 0, "a TC write is dropped, jit={jit}");
            assert!(
                !machine.cpu.pmmu_enabled,
                "translation stays off, jit={jit}"
            );
        }
        Ok(())
    }

    #[test]
    fn ec030_acu_dispatches_the_opword_in_the_instruction_cache() -> Result<()> {
        // The instruction cache does not snoop writes: after the CPU
        // overwrites a cached PFLUSHA with a NOP, the next pass still
        // fetches PFLUSHA, which the ACU must execute rather than leave
        // to the core's Line-F. The precise loop picks the core step from
        // a look at the next opword, so that look must go through the
        // cache too; the batch path services the opcode the core fetched.
        let program = [
            0x7001u16, // MOVEQ #1,D0
            0x4E7B, 0x0002, // MOVEC D0,CACR (instruction cache on)
            0xF000, 0x2400, // $1006: PFLUSHA
            0x33FC, 0x4E71, 0x0000, 0x1006, // MOVE.W #$4E71,$1006 (NOP)
            0x5201, // ADDQ.B #1,D1
            0x0C01, 0x0002, // CMPI.B #2,D1
            0x66EC, // BNE.S $1006
            0x7407, // MOVEQ #7,D2
        ];
        let mut bus = test_bus_with_pc(0x0000_1000);
        write_program(&mut bus, 0x0000_1000, &program);
        install_parking_handlers(&mut bus);
        let mut machine = M68kMachine::new(bus, CpuModel::M68EC030, false)?;
        machine.bus_mut().agnus.hpos = 0x21;
        machine.set_cache_emulation(true, false);
        machine.step_slice(13)?;
        assert_eq!(machine.d(7), 0, "no Line-F");
        assert_eq!(machine.d(1) & 0xFF, 2, "both passes ran");
        assert_eq!(machine.d(2), 7, "ran to the end");
        Ok(())
    }

    #[test]
    fn ec030_acu_bus_error_commits_nothing_and_takes_no_trace() -> Result<()> {
        // A bus error on any of an ACU instruction's accesses ends it the
        // way the core ends its own: the fault's handler runs next from
        // its entry, AC0 keeps its value, and the trace the instruction
        // would have raised (T1 is set) does not follow the fault.
        let cases: [(&str, &[u16], u32); 3] = [
            (
                "operand read",
                &[0xF038, 0x0800, 0x3000], // PMOVE $3000.W,AC0
                0x3000,
            ),
            (
                "extension word fetch",
                &[0xF038, 0x0800, 0x3000], // PMOVE $3000.W,AC0
                0x0106,
            ),
            (
                // The outer displacement is still fetched after the base
                // displacement faults, from the handler entry onwards.
                "base displacement fetch",
                &[0xF030, 0x0800, 0x0172, 0x0000, 0x3000, 0x0004], // PMOVE ([$3000.L,A0],4),AC0
                0x010A,
            ),
        ];
        for (name, pmove, fault_at) in cases {
            for jit in [false, true] {
                let mut bus = test_bus_with_pc(0x0000_0100);
                write_program(&mut bus, 0x0000_0100, &[0x46FC, 0xA700]); // MOVE #$A700,SR (T1)
                write_program(&mut bus, 0x0000_0104, pmove);
                write_program(&mut bus, 0x0000_0104 + 2 * pmove.len() as u32, &[0x7407]); // MOVEQ #7,D2
                install_parking_handlers(&mut bus);
                bus.inject_bus_fault(crate::bus::FaultInjection {
                    start: fault_at,
                    end: fault_at + 3,
                    on_read: true,
                    on_write: false,
                    remaining: Some(1),
                    hits: 0,
                });
                let mut machine = M68kMachine::new(bus, CpuModel::M68EC030, false)?;
                machine.bus_mut().agnus.hpos = 0x21;
                machine.cpu.mmu_tt0 = 0x1234_8107;
                machine.set_jit_enabled(jit);
                // MOVE to SR, the faulting PMOVE, then the bus error
                // handler's MOVEQ and its parking branch.
                machine.step_slice(4)?;
                assert_eq!(machine.d(7), 2, "{name}: bus error handler, jit={jit}");
                assert_eq!(machine.pc(), 0x0000_0202, "{name}: parked in it, jit={jit}");
                assert_eq!(
                    machine.cpu.mmu_tt0, 0x1234_8107,
                    "{name}: AC0 kept, jit={jit}"
                );
                assert_ne!(
                    machine.d(2),
                    7,
                    "{name}: the PMOVE did not complete, jit={jit}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn ec030_pmmu_instructions_are_privileged_and_validate_their_encoding() -> Result<()> {
        // User mode: privilege violation, as on the full 68030.
        let mut bus = test_bus_with_pc(0x0000_0100);
        write_program(
            &mut bus,
            0x0000_0100,
            &[
                0x41F8, 0x4000, // LEA $4000.W,A0
                0x4E60, // MOVE A0,USP
                0x46FC, 0x0000, // MOVE #$0000,SR (user mode)
                0xF000, 0x2400, // PFLUSHA
            ],
        );
        install_parking_handlers(&mut bus);
        let mut machine = M68kMachine::new(bus, CpuModel::M68EC030, false)?;
        machine.bus_mut().agnus.hpos = 0x21;
        machine.step_slice(5)?;
        assert_eq!(
            machine.d(7),
            8,
            "user-mode PFLUSHA is a privilege violation"
        );

        // Encodings the ACU does not have stay Line-F: PMOVE to a
        // postincrement operand (not control alterable; A0 must not step)
        // and the 68851's PVALID.
        for program in [[0xF018u16, 0x0A00], [0xF010, 0x2800]] {
            let mut bus = test_bus_with_pc(0x0000_0100);
            write_program(&mut bus, 0x0000_0100, &[0x41F8, 0x4000]); // LEA $4000.W,A0
            write_program(&mut bus, 0x0000_0104, &program);
            install_parking_handlers(&mut bus);
            let mut machine = M68kMachine::new(bus, CpuModel::M68EC030, false)?;
            machine.bus_mut().agnus.hpos = 0x21;
            machine.step_slice(3)?;
            assert_eq!(machine.d(7), 11, "{program:04X?} raises Line-F");
            assert_eq!(machine.cpu.a(0), 0x4000, "{program:04X?} leaves A0 alone");
        }
        Ok(())
    }

    #[test]
    fn ec040_and_ec060_take_mmu_movec_but_never_translate() -> Result<()> {
        // The EC040's access control unit answers at the MMU's MOVEC codes
        // (MC68040UM appendix B.6), and the EC060 takes MOVEC to TC/URP/SRP
        // without an exception (MC68060UM appendix B.2): AROS's 040 boot
        // clears TC this way. With no paged MMU, setting TC.E then changes
        // nothing -- the store below lands untranslated.
        for model in [CpuModel::M68EC040, CpuModel::M68EC060] {
            let mut bus = test_bus_with_pc(0x0000_0100);
            write_program(
                &mut bus,
                0x0000_0100,
                &[
                    0x7000, // MOVEQ #0,D0
                    0x4E7B, 0x0003, // MOVEC D0,TC
                    0x4E7B, 0x0806, // MOVEC D0,URP
                    0x4E7B, 0x0807, // MOVEC D0,SRP
                    0x203C, 0x0000, 0x8000, // MOVE.L #$8000,D0
                    0x4E7B, 0x0003, // MOVEC D0,TC (TC.E)
                    0x31FC, 0x0001, 0x3000, // MOVE.W #1,$3000.W
                    0x7407, // MOVEQ #7,D2
                ],
            );
            install_parking_handlers(&mut bus);
            let mut machine = M68kMachine::new(bus, model, false)?;
            machine.bus_mut().agnus.hpos = 0x21;
            assert!(!machine.cpu.has_pmmu, "{model:?} has no paged MMU");
            machine.step_slice(8)?;
            assert_eq!(machine.d(7), 0, "{model:?}: no exception");
            assert_eq!(machine.d(2), 7, "{model:?}: ran to the end");
            assert_eq!(read_chip_word(machine.bus(), 0x3000), 1, "{model:?}");
        }

        // The EC060 identifies as an LC/EC060 in PCR.
        let machine = machine_with_program_model(0x0100, &[0x4E71], CpuModel::M68EC060)?;
        assert_eq!(machine.cpu.pcr >> 16, 0x0431);
        // The full parts keep their MMU.
        for model in [CpuModel::M68030, CpuModel::M68040, CpuModel::M68060] {
            let machine = machine_with_program_model(0x0100, &[0x4E71], model)?;
            assert!(machine.cpu.has_pmmu, "{model:?} has its paged MMU");
        }
        Ok(())
    }

    #[test]
    fn watch_words_odd_start_even_length() {
        let watch = crate::debugger::Watch {
            addr: 0x1001,
            len: 2,
        };
        let base = watch.addr & !1;
        let count = ((watch.addr & 1) + watch.len).div_ceil(2);
        let words: Vec<u32> = (0..count).map(|k| base + k * 2).collect();
        assert_eq!(words, vec![0x1000, 0x1002]);
    }

    /// The uaelib trap stub (crate::uaelib) at $F0FF60: served from its
    /// fixed 32-byte region on every CPU, floating outside it, hidden by a
    /// CDTV extended ROM, and kept out of both caches.
    #[test]
    fn uaelib_stub_is_served_from_the_fixed_region_and_floats_outside_it() -> Result<()> {
        let mut bus = test_bus_with_pc(0x00F8_0100);
        bus.attach_uaelib(crate::uaelib::UaeLib::new());
        let mut machine = build(bus, CpuModel::M68000, false, 2, Default::default(), false)?;
        assert_eq!(machine.bus.read_word(0x00F0_FF60), 0x4EB9);
        assert_eq!(machine.bus.read_long(0x00F0_FF60), 0x4EB9_00F0);
        assert_eq!(machine.bus.read_word(0x00F0_FF74), 0x4E75);
        // Outside the region the bus floats to the last driven value.
        let floating = machine.bus.read_word(0x00F0_FF80);
        assert_eq!(floating, machine.bus.bus.data_bus);
        let floating = machine.bus.read_word(0x00F0_0000);
        assert_eq!(floating, machine.bus.bus.data_bus);
        // The debugger's side-effect-free peeks see the stub too.
        assert_eq!(machine.bus.bus.peek_word_any(0x00F0_FF60), 0x4EB9);
        assert_eq!(machine.bus.peek_byte(0x00F0_FF61), 0xB9);
        assert_eq!(machine.bus.peek_byte(0x00F0_FF80), 0xFF);
        assert!(!machine.bus.icache_cacheable(0x00F0_FF60));
        assert!(!machine.bus.dcache_cacheable(0x00F0_FF60));

        // A CDTV extended ROM at $F00000 decodes first and hides the trap.
        machine
            .bus
            .bus
            .mem
            .attach_extended_rom(vec![0x11; 0x4_0000])?;
        assert_eq!(machine.bus.read_word(0x00F0_FF60), 0x1111);
        // A CD32's lives at $E00000 and does not.
        machine
            .bus
            .bus
            .mem
            .attach_extended_rom(vec![0x11; 0x8_0000])?;
        assert_eq!(machine.bus.read_word(0x00F0_FF60), 0x4EB9);

        // Without the trap fitted the region floats like any other.
        let bus = test_bus_with_pc(0x00F8_0100);
        let mut machine = build(bus, CpuModel::M68000, false, 2, Default::default(), false)?;
        let floating = machine.bus.read_word(0x00F0_FF60);
        assert_eq!(floating, machine.bus.bus.data_bus);
        Ok(())
    }

    /// Bartman's `KPrintF` shape: `UaeDbgLog(86, string)` as a C call.
    fn uaelib_log_program() -> Vec<u16> {
        vec![
            0x4879, 0x0000, 0x2000, // pea ($2000).l      ; string
            0x4878, 0x0056, // pea (86).w         ; function
            0x4EB9, 0x00F0, 0xFF60, // jsr ($F0FF60).l
            0x508F, // addq.l #8,a7
            0x23C0, 0x0000, 0x1000, // move.l d0,($1000).l
            0x60FE, // bra.s *
        ]
    }

    /// Bartman's `warpmode()` shape: `UaeConf(82, -1, "warp true", 0, &out, 1)`.
    fn uaelib_warp_program(out: u32) -> Vec<u16> {
        vec![
            0x4878,
            0x0001, // pea (1).w          ; outsize
            0x4879,
            (out >> 16) as u16,
            out as u16, // pea (out).l
            0x4878,
            0x0000, // pea (0).w          ; size: measure
            0x4879,
            0x0000,
            0x2000, // pea ($2000).l      ; "warp true"
            0x4878,
            0xFFFF, // pea (-1).w         ; index -1
            0x4878,
            0x0052, // pea (82).w
            0x4EB9,
            0x00F0,
            0xFF60, // jsr ($F0FF60).l
            0x4FEF,
            0x0018, // lea 24(a7),a7
            0x23C0,
            0x0000,
            0x1000, // move.l d0,($1000).l
            0x60FE, // bra.s *
        ]
    }

    fn write_chip_bytes(bus: &mut Bus, address: u32, bytes: &[u8]) {
        let off = region_offset(bus.mem.chip_ram.len(), CHIP_RAM_BASE, address, bytes.len())
            .expect("test chip address must fit chip RAM");
        bus.mem.chip_ram[off..off + bytes.len()].copy_from_slice(bytes);
    }

    /// Guest MOVE.Ls use paired words on a 68000/010 and native longs on
    /// later CPUs. Exercise the real instruction path, including JIT slow I/O.
    #[test]
    fn winuae_debug_port_guest_writes_reach_the_shared_log() -> Result<()> {
        let program = [
            0x23FC, 0xFFFF, 0xFFD6, 0x00BF, 0xFF00, // move.l #-42,($BFFF00).l
            0x23FC, 0xFFFF, 0xFFD6, 0x00BF, 0xFF00, // same value, second argument
            0x23FC, 0x0000, 0x2000, 0x00BF, 0xFF04, // format pointer
            0x60FE, // bra.s *
        ];
        for model in [
            CpuModel::M68000,
            CpuModel::M68010,
            CpuModel::M68020,
            CpuModel::M68030,
            CpuModel::M68040,
            CpuModel::M68060,
        ] {
            for jit in [false, true] {
                let mut bus = test_bus_with_pc(0x00F8_0100);
                let mut lib = crate::uaelib::UaeLib::new();
                lib.mute_stdout();
                bus.attach_uaelib(lib);
                write_chip_bytes(&mut bus, 0x2000, b"value=%ld hex=%08lx\n\0");
                write_program(&mut bus, 0x00F8_0100, &program);
                let mut machine = build(bus, model, false, 2, Default::default(), jit)?;
                machine.step_slice(4)?;
                let lib = machine.bus.bus.uaelib.as_mut().unwrap();
                assert_eq!(
                    lib.take_debug_events(),
                    (
                        vec![crate::uaelib::DebugEvent::Log(
                            "value=-42 hex=ffffffd6\n".into()
                        )],
                        0
                    ),
                    "{model:?}, jit={jit}"
                );
                assert_eq!(lib.take_console_lines(), vec!["value=-42 hex=ffffffd6"]);
                let mut control_bus = test_bus_with_pc(0x00F8_0100);
                write_chip_bytes(&mut control_bus, 0x2000, b"value=%ld hex=%08lx\n\0");
                write_program(&mut control_bus, 0x00F8_0100, &program);
                let mut control = build(control_bus, model, false, 2, Default::default(), jit)?;
                control.step_slice(4)?;
                assert_eq!(
                    machine.bus.bus.emulated_cck(),
                    control.bus.bus.emulated_cck(),
                    "logging preserves timing: {model:?}, jit={jit}"
                );
                assert_eq!(
                    machine.bus.read_long(crate::uaelib::debug_port::FORMAT),
                    control.bus.read_long(crate::uaelib::debug_port::FORMAT),
                    "reads keep their hardware decode: {model:?}, jit={jit}"
                );
            }
        }
        Ok(())
    }

    /// MOVEM.L with predecrement writes its low word first on a 68000/010.
    /// A preceding word argument must remain separate from those two transfers.
    #[test]
    fn winuae_debug_port_guest_movem_writes_preserve_word_arguments() -> Result<()> {
        let argument_program = [
            0x70D6, // moveq #-42,d0
            0x207C, 0x00BF, 0xFF04, // movea.l #$BFFF04,a0
            0x33FC, 0x1234, 0x00BF, 0xFF00, // move.w #$1234,($BFFF00).l
            0x48E0, 0x8000, // movem.l d0,-(a0): argument, low word first
            0x23FC, 0x0000, 0x2000, 0x00BF, 0xFF04, // native format pointer
            0x60FE,
        ];
        let format_program = [
            0x33FC, 0x1234, 0x00BF, 0xFF00, // standalone word argument
            0x23FC, 0xFFFF, 0xFFD6, 0x00BF, 0xFF00, // native long argument
            0x203C, 0x0000, 0x2000, // move.l #$2000,d0
            0x207C, 0x00BF, 0xFF08, // movea.l #$BFFF08,a0
            0x48E0, 0x8000, // movem.l d0,-(a0): format pointer, low word first
            0x60FE,
        ];
        let both_program = [
            0x70D6, 0x207C, 0x00BF, 0xFF04, 0x33FC, 0x1234, 0x00BF, 0xFF00, 0x48E0, 0x8000, 0x203C,
            0x0000, 0x2000, 0x207C, 0x00BF, 0xFF08, 0x48E0, 0x8000, 0x60FE,
        ];
        for (name, program, instructions) in [
            ("argument", argument_program.as_slice(), 6),
            ("format", format_program.as_slice(), 6),
            ("both", both_program.as_slice(), 8),
        ] {
            for model in [
                CpuModel::M68000,
                CpuModel::M68010,
                CpuModel::M68020,
                CpuModel::M68030,
                CpuModel::M68040,
                CpuModel::M68060,
            ] {
                for jit in [false, true] {
                    let mut bus = test_bus_with_pc(0x00F8_0100);
                    let mut lib = crate::uaelib::UaeLib::new();
                    lib.mute_stdout();
                    bus.attach_uaelib(lib);
                    write_chip_bytes(&mut bus, 0x2000, b"word=%u value=%ld\n\0");
                    write_program(&mut bus, 0x00F8_0100, program);
                    let mut machine = build(bus, model, false, 2, Default::default(), jit)?;
                    machine.step_slice(instructions)?;
                    let lib = machine.bus.bus.uaelib.as_mut().unwrap();
                    assert_eq!(
                        lib.take_debug_events(),
                        (
                            vec![crate::uaelib::DebugEvent::Log(
                                "word=4660 value=-42\n".into()
                            )],
                            0
                        ),
                        "{name}: {model:?}, jit={jit}"
                    );
                    assert_eq!(lib.take_console_lines(), vec!["word=4660 value=-42"]);
                    let mut control_bus = test_bus_with_pc(0x00F8_0100);
                    write_chip_bytes(&mut control_bus, 0x2000, b"word=%u value=%ld\n\0");
                    write_program(&mut control_bus, 0x00F8_0100, program);
                    let mut control = build(control_bus, model, false, 2, Default::default(), jit)?;
                    control.step_slice(instructions)?;
                    assert_eq!(
                        machine.bus.bus.emulated_cck(),
                        control.bus.bus.emulated_cck(),
                        "logging preserves timing: {name}, {model:?}, jit={jit}"
                    );
                }
            }
        }
        Ok(())
    }

    /// A 68000 rings the doorbell as two word writes, a 68030 as one long
    /// write; both reach the arguments on the guest stack through the
    /// stub and get D0 back.
    #[test]
    fn uaelib_call_through_the_stub_reads_its_arguments_from_the_guest_stack() -> Result<()> {
        for model in [CpuModel::M68000, CpuModel::M68030] {
            let mut bus = test_bus_with_pc(0x00F8_0100);
            bus.attach_uaelib(crate::uaelib::UaeLib::new());
            write_chip_bytes(&mut bus, 0x2000, b"hello\0");
            write_program(&mut bus, 0x00F8_0100, &uaelib_log_program());
            let mut machine = build(bus, model, false, 2, Default::default(), false)?;
            machine.step_slice(11)?;
            let mem = &machine.bus.bus.mem;
            assert_eq!(
                &mem.chip_ram[0x1000..0x1004],
                &1u32.to_be_bytes(),
                "{model:?}: function 86 returns 1 in D0"
            );
            let uaelib = machine.bus.bus.uaelib.as_mut().unwrap();
            assert_eq!(
                uaelib.take_debug_events(),
                (vec![crate::uaelib::DebugEvent::Log("hello".into())], 0),
                "{model:?}"
            );

            let mut bus = test_bus_with_pc(0x00F8_0100);
            bus.attach_uaelib(crate::uaelib::UaeLib::new());
            write_chip_bytes(&mut bus, 0x2000, b"warp true\0");
            write_chip_bytes(&mut bus, 0x3000, &[0xAA]);
            write_chip_bytes(&mut bus, 0x1000, &[0xEE; 4]);
            write_program(&mut bus, 0x00F8_0100, &uaelib_warp_program(0x3000));
            let mut machine = build(bus, model, false, 2, Default::default(), false)?;
            machine.step_slice(15)?;
            let mem = &machine.bus.bus.mem;
            assert_eq!(
                &mem.chip_ram[0x1000..0x1004],
                &[0; 4],
                "{model:?}: returns 0"
            );
            assert_eq!(mem.chip_ram[0x3000], 0, "{model:?}: out string cleared");
            let uaelib = machine.bus.bus.uaelib.as_mut().unwrap();
            assert_eq!(uaelib.take_warp_request(), Some(true), "{model:?}");
        }
        Ok(())
    }

    /// A lone high-word doorbell write (the first half of a 68000 move.l)
    /// is visible through the peeks and has not fired.
    #[test]
    fn uaelib_half_written_doorbell_is_latched_but_silent() -> Result<()> {
        let mut bus = test_bus_with_pc(0x00F8_0100);
        bus.attach_uaelib(crate::uaelib::UaeLib::new());
        let mut machine = build(bus, CpuModel::M68000, false, 2, Default::default(), false)?;
        machine.bus.write_word(0x00F0_FF7C, 0x0001);
        assert_eq!(machine.bus.bus.peek_word_any(0x00F0_FF7C), 0x0001);
        assert_eq!(machine.bus.read_long(0x00F0_FF78), 0, "no result latched");
        let uaelib = machine.bus.bus.uaelib.as_mut().unwrap();
        assert!(uaelib.take_debug_events().0.is_empty());
        Ok(())
    }

    /// Function 82 clears the caller's out string behind a 68030's data
    /// cache: the completed doorbell drops the cache so the guest reads the
    /// NUL back, not the stale line.
    #[test]
    fn uaelib_doorbell_completion_drops_a_stale_data_cache_line() -> Result<()> {
        let out = FAST_RAM_BASE as u32 + 0x40;
        let program = [
            vec![
                0x203C,
                0x0000,
                0x0101, // move.l #$101,d0    ; CACR: EI + ED
                0x4E7B,
                0x0002, // movec d0,cacr
                0x2239,
                (out >> 16) as u16,
                out as u16, // move.l (out).l,d1 ; fill the line
            ],
            uaelib_warp_program(out),
        ]
        .concat();
        // The warp program ends in bra.s *; patch a read-back before it.
        let mut program = program;
        let bra = program.len() - 1;
        program.splice(
            bra..bra,
            [
                0x2439,
                (out >> 16) as u16,
                out as u16, // move.l (out).l,d2
                0x23C2,
                0x0000,
                0x1004, // move.l d2,($1004).l
            ],
        );
        let mut bus = test_bus_with_pc(0x00F8_0100);
        bus.attach_uaelib(crate::uaelib::UaeLib::new());
        write_chip_bytes(&mut bus, 0x2000, b"warp true\0");
        write_program(&mut bus, 0x00F8_0100, &program);
        let off = bus.mem.zorro.region_at(out, 4).unwrap();
        bus.mem.zorro.board_ram_mut(off.0)[off.1..off.1 + 4].copy_from_slice(&[0xAA; 4]);
        let mut machine = build(bus, CpuModel::M68030, false, 2, Default::default(), false)?;
        machine.set_cache_emulation(true, true);
        machine.step_slice(20)?;
        let mem = &machine.bus.bus.mem;
        assert_eq!(
            &mem.chip_ram[0x1004..0x1008],
            &0x00AA_AAAAu32.to_be_bytes(),
            "the NUL the host wrote is what the guest reads back"
        );
        Ok(())
    }
}
