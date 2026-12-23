// SPDX-License-Identifier: GPL-3.0-or-later

//! Top-level emulator: owns the M68K CPU instance and drives execution
//! in fixed-size instruction slices, advancing the raster after each
//! slice and raising chipset/CIA/Paula interrupts.

use crate::audio::{audio_profile_enabled, AudioRuntimeStatus, AudioSink};
use crate::bus::Bus;
use crate::chipset::paula::Paula;
use crate::config::{Config, CpuModel, PacingBudget};
use crate::cpu;
use crate::floppy::FloppyController;
use crate::memory::Memory;
use crate::serial::StdoutSink;
use crate::timebase::{Duration, Instant};
use anyhow::{anyhow, bail, Context, Result};
use log::{info, warn};

mod fastest;
mod wait_skip;

const INSTRUCTIONS_PER_SLICE: usize = 32_000;
const INSTRUCTIONS_PER_REALTIME_SLICE: usize = 8_192;
/// The longest a run-ahead frame step runs without reaching a field
/// boundary: two of the longest standard fields (a PAL long field of long
/// lines), about 40 ms. Ordinary fields end well inside it; one that has
/// not is held back by the guest or programmed slower than any display.
const RUNAHEAD_FRAME_LIMIT_CCK: u64 = 2 * 313 * 228;
/// About 72 microseconds of chipset time per spare phase. Occasional OS
/// register accesses may resume local work, but a polling loop cannot spend
/// the whole host deadline advancing devices. Checked between instructions,
/// so the final bus transaction (including DMA contention) may cross the cap.
const SPARE_CHIPSET_BUDGET_CCK: u64 = 256;
/// Safety bound on a single reverse-debug replay so a pathological target
/// (e.g. a permanently halted CPU) cannot spin forever. Far larger than the
/// instruction distance between two snapshots at any sane capture interval.
const TT_REPLAY_STEP_CAP: u64 = 100_000_000;
/// How far a debugger step hunts for the interrupt that wakes a CPU parked
/// in STOP. A VBlank -- what nearly every STOP waits for -- comes once a
/// frame, and a CPU whose interrupts are masked never wakes at all, so the
/// step gives up here and leaves the machine stopped. Shared with the
/// control session, which runs the same hunt around its scheduled input.
pub const DEBUG_STOP_WAKEUP_FRAMES: u64 = 2;
/// Approximate CPU cycles per emulated M68000 instruction for converting
/// frame-sized instruction budgets and real-mode device cadence. The
/// instruction-paced backend is not cycle-exact, so use the 68000's
/// minimum instruction timing as the default instead of over-advancing
/// Agnus/Denise/Paula between retired instructions.
const DEFAULT_CPU_CYCLES_PER_INSTRUCTION: f64 = 4.0;
const CPU_CYCLES_PER_COLOR_CLOCK: f64 = 2.0;
/// Stock PAL Amiga 68000 clock. Copperline is instruction-paced rather
/// than cycle-exact, so real mode divides this by the current
/// cycles-per-instruction approximation.
const PAL_68000_CLOCK_HZ: f64 = 7_093_790.0;
const REAL_PACING_PROFILE_ENV: &str = "COPPERLINE_REAL_PACING_PROFILE";
const REAL_PACING_BUDGET_ENV: &str = "COPPERLINE_REAL_PACING_BUDGET";
// Largest wall-clock deficit the real-time pacer will try to chase before it
// re-anchors instead. Beyond this (roughly a couple of frames at 50/60 Hz) the
// lag is treated as an unrecoverable stall (paused dialog, debugger break,
// GC/host hitch) and the pacing anchor is advanced rather than fast-forwarding
// the emulator to catch up.
const MAX_REALTIME_CATCHUP: Duration = Duration::from_millis(100);

/// Cached COPPERLINE_DIAG_CCK gate (read once). Checked at every CPU-slice boundary,
/// which is far too frequent for a live env lookup.
fn diag_cck_on() -> bool {
    use std::sync::OnceLock;
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| crate::envcfg::flag("COPPERLINE_DIAG_CCK"))
}

pub struct Emulator {
    pub machine: cpu::M68kMachine,
    pub stats: EmuStats,
    /// When true, pace presentation to wall-clock time (interactive
    /// window). When false, run the deterministic core unthrottled
    /// (headless screenshot/frame-dump runs). The emulated result is
    /// identical either way.
    paced: bool,
    /// Wall-clock pacing held on underneath warp while the operator has a
    /// hand on the machine (see `set_warp_input_yield`). `paced` keeps
    /// saying whether warp is engaged; this only decides whether the pacer
    /// sleeps.
    warp_input_yield: bool,
    /// Run-ahead burst phase (see `set_runahead_phase`): while set, the
    /// per-frame pacing sleep inside `step_real` is suppressed.
    runahead_phase: bool,
    /// Whether the frame currently being stepped is speculative. Host audio
    /// and serial output are withheld, and committed-frame statistics do not
    /// count work that the next burst will re-emulate.
    runahead_speculative: bool,
    cpu_cycles_per_instruction: f64,
    real_pacing_budget_mode: RealPacingBudgetMode,
    /// Fast batch/trace-JIT CPU execution (`[cpu] jit`). The run loop then
    /// hands the machine multi-instruction slices instead of cycle-stepping
    /// one instruction at a time; see `M68kMachine::step_slice_jit`.
    cpu_jit: bool,
    /// `[cpu] speed = "fastest"`: the host-adaptive JIT clock governor
    /// (see `fastest.rs`). `None` for the fixed clock, which then runs the
    /// unchanged deterministic billing.
    fastest: Option<fastest::SpeedGovernor>,
    /// Host instant the previous real-time quantum ended (after its pacing
    /// sleep), so the governor can charge the frontend's main-thread time
    /// between quanta. Only kept while `fastest` is set.
    fastest_last_quantum_end: Option<Instant>,
    /// Host time the frontend spent blocked since the last quantum (a frame
    /// it presented itself waiting on vsync; see `note_frontend_wait`),
    /// taken out of the gap the governor charges as frontend load.
    fastest_frontend_wait: Duration,
    audio_profile: AudioRuntimeProfile,
    real_pacing_profile: RealPacingProfile,
    /// Unfinished host execution quantum left by instruction-granular control
    /// stepping. Keeping this cursor in the emulator makes a debugger pause a
    /// transparent split of the same quantum instead of starting a fresh one
    /// when frame-granular execution resumes.
    realtime_quantum_remaining: usize,
    realtime_quantum_cpu_idle: bool,
    /// Monotonic count of retired CPU instructions since power-on -- the
    /// position coordinate for reverse debugging. Kept outside the
    /// serialized machine state so capturing it is free and the save-state
    /// format is unaffected.
    retired_instructions: u64,
    /// Reverse-debug snapshot ring, present only when reverse mode is armed.
    tt_ring: Option<crate::timetravel::SnapshotRing>,
    /// The size of the last machine snapshot, so the next one's buffer is
    /// allocated once instead of grown (and copied) as it fills.
    snapshot_size_hint: std::sync::atomic::AtomicUsize,
    /// Position-keyed log of applied input actions, recorded during the
    /// forward run and re-applied during reverse replay. Present whenever the
    /// ring is.
    tt_input: Option<crate::inputsched::ReplayInputLog>,
    /// One-shot "last writer" reverse watchpoint (`COPPERLINE_DBG_RWATCH`).
    tt_rwatch: Option<ReverseWatch>,
    /// The precise core's wait-loop skip (`wait_skip.rs`). Host-side only:
    /// it starts over at every real-time call.
    wait_skip: wait_skip::WaitSkip,
    /// Shape of the running machine, stamped into save states and compared
    /// against a loaded state's stamp so a mismatch can reconfigure the host
    /// to match the state. Set from the boot `Config`; updated on a load that
    /// swaps in a different machine.
    descriptor: crate::config::MachineDescriptor,
    /// A running control-protocol profile capture (`profile.start`);
    /// host-side only, never serialized.
    #[cfg(feature = "control")]
    profile: Option<crate::profile::ProfileCapture>,
    /// A `--run PROG --coverage FILE` run: waits for the program's load,
    /// counts its instructions, writes the lcov file at its exit or the
    /// run's end. Host-side only, never serialized.
    #[cfg(feature = "dap")]
    coverage_run: Option<crate::profile::lcov::CoverageRun>,
}

/// What a save-state load did, for the caller to surface. A `.clstate` always
/// rebuilds its own machine, so `reconfigured` reports whether that machine
/// differed from the one that was running (host pacing was re-derived either
/// way).
pub struct StateLoadOutcome {
    /// True when the loaded state's machine shape differed from the running
    /// machine, so the host was reconfigured to match the state.
    pub reconfigured: bool,
    /// One-line human summary of the loaded machine.
    pub summary: String,
}

/// A one-shot headless reverse watchpoint: at `target_secs` (or run end),
/// report the last instruction that wrote `addr`, then disarm.
struct ReverseWatch {
    addr: u32,
    target_secs: Option<f64>,
    fired: bool,
}

struct ExecutedSlice {
    actual_instructions: usize,
    actual_cpu_cycles: u32,
    actual_cpu_cck: u32,
    bus_advanced_cck: u32,
    cpu_stopped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RealSliceAccounting {
    budget_debit: usize,
    device_cck: u32,
    chip_bus_wait_cck: u32,
    slice_cck: u32,
}

struct AudioRuntimeProfile {
    enabled: bool,
    sleep_count: u64,
    sleep_nanos: u128,
    last_log: Instant,
}

struct RealPacingProfile {
    enabled: bool,
    retired_instructions: u64,
    m68k_cycles: u64,
    chip_bus_wait_cck: u64,
    device_cck: u64,
    sleep_count: u64,
    sleep_nanos: u128,
    wall_overrun_count: u64,
    wall_overrun_nanos: u128,
    last_cpu_chip_slots: u64,
    last_log: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RealPacingBudgetMode {
    RetiredInstructions,
    M68kCycles,
}

impl AudioRuntimeProfile {
    fn new() -> Self {
        Self {
            enabled: audio_profile_enabled(),
            sleep_count: 0,
            sleep_nanos: 0,
            last_log: Instant::now(),
        }
    }

    fn record_sleep(&mut self, elapsed: Duration) {
        if !self.enabled {
            return;
        }
        self.sleep_count = self.sleep_count.saturating_add(1);
        self.sleep_nanos = self.sleep_nanos.saturating_add(elapsed.as_nanos());
        self.log_if_due();
    }

    fn log_if_due(&mut self) {
        if !self.enabled || self.last_log.elapsed().as_secs() < 1 {
            return;
        }
        log::info!(
            "audio profile: emulator_sleep_count={} emulator_sleep_time_ms={:.3}",
            self.sleep_count,
            self.sleep_nanos as f64 / 1_000_000.0,
        );
        self.sleep_count = 0;
        self.sleep_nanos = 0;
        self.last_log = Instant::now();
    }
}

impl RealPacingProfile {
    fn new() -> Self {
        Self {
            enabled: real_pacing_profile_enabled(),
            retired_instructions: 0,
            m68k_cycles: 0,
            chip_bus_wait_cck: 0,
            device_cck: 0,
            sleep_count: 0,
            sleep_nanos: 0,
            wall_overrun_count: 0,
            wall_overrun_nanos: 0,
            last_cpu_chip_slots: 0,
            last_log: Instant::now(),
        }
    }

    #[cfg(test)]
    fn enabled_for_test() -> Self {
        Self {
            enabled: true,
            ..Self::new()
        }
    }

    fn record_slice(&mut self, run: &ExecutedSlice, accounting: RealSliceAccounting) {
        if !self.enabled {
            return;
        }
        self.retired_instructions = self
            .retired_instructions
            .saturating_add(run.actual_instructions as u64);
        self.m68k_cycles = self
            .m68k_cycles
            .saturating_add(u64::from(run.actual_cpu_cycles));
        self.chip_bus_wait_cck = self
            .chip_bus_wait_cck
            .saturating_add(u64::from(accounting.chip_bus_wait_cck));
        self.device_cck = self
            .device_cck
            .saturating_add(u64::from(accounting.device_cck));
    }

    fn record_sleep(&mut self, elapsed: Duration) {
        if !self.enabled {
            return;
        }
        self.sleep_count = self.sleep_count.saturating_add(1);
        self.sleep_nanos = self.sleep_nanos.saturating_add(elapsed.as_nanos());
    }

    fn record_wall_overrun(&mut self, elapsed: Duration) {
        if !self.enabled {
            return;
        }
        self.wall_overrun_count = self.wall_overrun_count.saturating_add(1);
        self.wall_overrun_nanos = self.wall_overrun_nanos.saturating_add(elapsed.as_nanos());
    }

    fn log_if_due(
        &mut self,
        audio_status: AudioRuntimeStatus,
        cpu_chip_slots_cumulative: u64,
        jit_mhz: Option<f64>,
    ) {
        if !self.enabled || self.last_log.elapsed().as_secs() < 1 {
            return;
        }
        let cpu_chip_slots_delta = cpu_chip_slots_cumulative.wrapping_sub(self.last_cpu_chip_slots);
        self.last_cpu_chip_slots = cpu_chip_slots_cumulative;
        log::info!(
            "real pacing: retired={} m68k_cycles={} chip_wait_cck={} device_cck={} cpu_chip_slots={} sleep_count={} sleep_ms={:.3} wall_late_count={} wall_late_ms={:.3} audio_queue_frames={} audio_lead_ms={:.1} audio_underruns={} audio_overruns={} audio_stale_frames={}{}",
            self.retired_instructions,
            self.m68k_cycles,
            self.chip_bus_wait_cck,
            self.device_cck,
            cpu_chip_slots_delta,
            self.sleep_count,
            self.sleep_nanos as f64 / 1_000_000.0,
            self.wall_overrun_count,
            self.wall_overrun_nanos as f64 / 1_000_000.0,
            audio_status.queue_depth_frames,
            audio_status.output_lead_seconds * 1_000.0,
            audio_status.callback_underrun_frames,
            audio_status.dropped_overrun_frames,
            audio_status.skipped_stale_frames,
            jit_mhz.map_or_else(String::new, |mhz| format!(" jit_mhz={mhz:.1}")),
        );
        self.retired_instructions = 0;
        self.m68k_cycles = 0;
        self.chip_bus_wait_cck = 0;
        self.device_cck = 0;
        self.sleep_count = 0;
        self.sleep_nanos = 0;
        self.wall_overrun_count = 0;
        self.wall_overrun_nanos = 0;
        self.last_log = Instant::now();
    }
}

/// Per-frame instruction quantum and the target instructions/second for the
/// deterministic real-time core. CPU and chipset/audio advance together in
/// emulated time; presentation is wall-clock paced for the window and
/// unthrottled for headless runs, but the emulated result is identical.
fn realtime_budget(cpu_cycles_per_instruction: f64) -> (usize, f64) {
    let target = real_target_instructions_per_second(cpu_cycles_per_instruction);
    ((target / 60.0).round().max(1.0) as usize, target)
}

fn real_cpu_cycles_per_instruction() -> f64 {
    crate::envcfg::var("COPPERLINE_REAL_CPU_CPI")
        .and_then(|raw| raw.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(DEFAULT_CPU_CYCLES_PER_INSTRUCTION)
}

/// Host pacing cost per retired instruction for a CPU clocked at
/// `cpu_clocks_per_cck` clocks per colour clock. The pacing math is expressed
/// against the stock 2-clocks-per-CCK 68000 ratio; an accelerated CPU retires
/// instructions faster relative to the chipset, which is equivalent to folding
/// `CPU_CYCLES_PER_COLOR_CLOCK / cpu_clocks_per_cck` into the per-instruction
/// cost (an identity at the stock ratio of 2). Computed in `Emulator::new` and
/// recomputed after a save-state load that swaps in a differently-clocked CPU.
fn cpu_cycles_per_instruction_for_clock(cpu_clocks_per_cck: u32) -> f64 {
    let speed_factor = CPU_CYCLES_PER_COLOR_CLOCK / cpu_clocks_per_cck.max(1) as f64;
    real_cpu_cycles_per_instruction() * speed_factor
}

fn real_pacing_profile_enabled() -> bool {
    crate::envcfg::flag(REAL_PACING_PROFILE_ENV)
}

/// Resolve the pacing budget mode: the `COPPERLINE_REAL_PACING_BUDGET` env var
/// overrides the per-config default when it names a recognized mode; an
/// unrecognized value is warned about and ignored (the config default
/// stands).
fn real_pacing_budget_mode(config_default: RealPacingBudgetMode) -> RealPacingBudgetMode {
    let raw = crate::envcfg::var(REAL_PACING_BUDGET_ENV);
    match parse_real_pacing_budget_mode(raw.as_deref()) {
        Some(mode) => mode,
        None => {
            if raw.is_some() {
                log::warn!(
                    "{} ignored; expected `instructions` or `cycles`",
                    REAL_PACING_BUDGET_ENV
                );
            }
            config_default
        }
    }
}

/// Parse an explicit pacing-budget selector. Returns `None` when the value
/// is absent or unrecognized so the caller can fall back to its default.
fn parse_real_pacing_budget_mode(raw: Option<&str>) -> Option<RealPacingBudgetMode> {
    match raw {
        Some("cycles") | Some("m68k-cycles") => Some(RealPacingBudgetMode::M68kCycles),
        Some("instructions") | Some("retired-instructions") => {
            Some(RealPacingBudgetMode::RetiredInstructions)
        }
        None | Some(_) => None,
    }
}

impl From<PacingBudget> for RealPacingBudgetMode {
    fn from(budget: PacingBudget) -> Self {
        match budget {
            PacingBudget::Cycles => RealPacingBudgetMode::M68kCycles,
            PacingBudget::Instructions => RealPacingBudgetMode::RetiredInstructions,
        }
    }
}

fn real_target_instructions_per_second(cpu_cycles_per_instruction: f64) -> f64 {
    PAL_68000_CLOCK_HZ / cpu_cycles_per_instruction
}

/// True when the opword is a call that, once its callee returns, resumes at the
/// following instruction: BSR (`0x61xx`), JSR (`0x4E80..=0x4EBF`), or TRAP #n
/// (`0x4E40..=0x4E4F`). Step-over runs to the instruction after one of these.
fn instruction_returns_inline(op: u16) -> bool {
    (op & 0xFF00) == 0x6100 || (op & 0xFFC0) == 0x4E80 || (op & 0xFFF0) == 0x4E40
}

/// True when the opword returns from a subroutine or exception: RTE (`0x4E73`),
/// RTD (`0x4E74`), RTS (`0x4E75`), or RTR (`0x4E77`). Step-out watches for one
/// of these lifting the stack pointer past the entry frame.
fn instruction_is_return(op: u16) -> bool {
    matches!(op, 0x4E73 | 0x4E74 | 0x4E75 | 0x4E77)
}

#[derive(Default)]
pub struct EmuStats {
    pub frames: u64,
    pub slices: u64,
    pub instructions: u64,
    pub started_at: Option<crate::timebase::Instant>,
    /// Host time spent emulating in `step_real`, real-time pacing sleeps
    /// excluded. Cleared with the rest of the stats on a guest reset.
    pub busy: Duration,
    /// Times the real-time pacer fell beyond the catch-up limit and dropped
    /// emulated time by re-anchoring instead of chasing the deficit (the
    /// self-heal in `sleep_until_realtime_device_time`).
    pub pacer_slips: u32,
}

/// Snapshot of the always-on performance counters behind the window's
/// performance overlay and the control protocol's `status` report:
/// cumulative host emulation time (pacing sleeps excluded) and pacer slip
/// events, both since the last guest reset.
#[derive(Clone, Copy, Debug, Default)]
pub struct PerfCounters {
    pub busy: Duration,
    pub pacer_slips: u32,
    /// Measured JIT throughput in equivalent MHz under `speed = "fastest"`,
    /// including spare bursts (a level, not a counter); None at a fixed clock.
    pub jit_mhz: Option<f64>,
}

impl Emulator {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        bus: Bus,
        cpu_model: CpuModel,
        fpu_enabled: bool,
        cpu_unimplemented: crate::config::UnimplementedPolicy,
        pacing_budget: PacingBudget,
        cpu_clocks_per_cck: u32,
        paced: bool,
    ) -> Result<Self> {
        let cpu_clocks_per_cck = cpu_clocks_per_cck.max(1);
        // Fold the CPU speed multiple into the effective cycles-per-instruction
        // so the pacing helpers stay expressed against the stock 68000 ratio
        // (see `cpu_cycles_per_instruction_for_clock`).
        let cpu_cycles_per_instruction = cpu_cycles_per_instruction_for_clock(cpu_clocks_per_cck);
        if cpu_clocks_per_cck != 2 {
            log::info!(
                "cpu speed: {:.2} MHz ({}x colour clock), fast RAM at CPU speed",
                cpu_clocks_per_cck as f64 * 3.546895,
                cpu_clocks_per_cck
            );
        }
        let real_pacing_budget_mode = real_pacing_budget_mode(pacing_budget.into());
        if real_pacing_budget_mode == RealPacingBudgetMode::M68kCycles {
            log::info!("real pacing budget: returned m68k cycles plus explicit chip-bus waits");
        }
        let machine = cpu::build(
            bus,
            cpu_model,
            fpu_enabled,
            cpu_clocks_per_cck,
            cpu_unimplemented,
            false,
        )?;
        Ok(Self {
            machine,
            stats: EmuStats::default(),
            paced,
            warp_input_yield: false,
            runahead_phase: false,
            runahead_speculative: false,
            cpu_cycles_per_instruction,
            real_pacing_budget_mode,
            cpu_jit: false,
            fastest: None,
            fastest_last_quantum_end: None,
            fastest_frontend_wait: Duration::ZERO,
            audio_profile: AudioRuntimeProfile::new(),
            real_pacing_profile: RealPacingProfile::new(),
            realtime_quantum_remaining: 0,
            realtime_quantum_cpu_idle: false,
            retired_instructions: 0,
            tt_ring: None,
            snapshot_size_hint: std::sync::atomic::AtomicUsize::new(0),
            tt_input: None,
            tt_rwatch: None,
            wait_skip: wait_skip::WaitSkip::new(),
            descriptor: crate::config::MachineDescriptor::default(),
            #[cfg(feature = "control")]
            profile: None,
            #[cfg(feature = "dap")]
            coverage_run: None,
        })
    }

    /// Install the opt-in 68020/030 CACR-controlled cache models.
    pub fn set_cache_emulation(&mut self, icache: bool, dcache: bool) {
        self.machine.set_cache_emulation(icache, dcache);
    }

    /// Enable the fast batch/trace-JIT CPU mode (`[cpu] jit`). Not
    /// cycle-exact: the CPU runs like an accelerator card. Forces the
    /// cycles pacing budget, whose per-slice debit is derived from the
    /// device time that actually elapsed -- the instruction-count budget
    /// assumes the calibrated interpreter cost per instruction, which the
    /// JIT's flat billing deliberately undercuts.
    pub fn set_cpu_jit(&mut self, on: bool) {
        self.cpu_jit = on;
        self.machine.set_jit_enabled(on);
        if on {
            self.real_pacing_budget_mode = RealPacingBudgetMode::M68kCycles;
            log::info!(
                "cpu jit: batch/trace execution enabled (not cycle-exact, \
                 accelerator-style timing)"
            );
        }
    }

    /// Select the JIT CPU speed (`[cpu] speed`). `Fastest` arms the
    /// host-adaptive clock governor; it needs the JIT to be on (config
    /// validation guarantees that) and is ignored with a warning otherwise.
    /// The governor starts at the configured clock and only adapts in
    /// quanta paced to the wall clock.
    pub fn set_cpu_speed(&mut self, speed: crate::config::CpuSpeed) {
        self.fastest = None;
        self.fastest_last_quantum_end = None;
        self.machine.set_jit_speed_factor(1.0);
        if speed != crate::config::CpuSpeed::Fastest {
            return;
        }
        if !self.machine.jit_enabled() {
            log::warn!(
                "cpu speed: \"fastest\" needs the JIT on a 68020 or later; \
                 running at the fixed clock"
            );
            return;
        }
        let floor_mhz = self.configured_cpu_mhz();
        self.fastest = Some(fastest::SpeedGovernor::new(floor_mhz));
        log::warn!(
            "cpu speed: fastest -- spare host time runs CPU bursts after a \
             {floor_mhz:.2} MHz minimum clock (adapted to host load) while paced to real time; NOT cycle-exact and \
             NOT reproducible (runs differ from run to run and host to host; \
             unpaced headless runs stay at {floor_mhz:.2} MHz)"
        );
    }

    /// The configured CPU clock in MHz, as modelled (a whole multiple of
    /// the colour clock).
    fn configured_cpu_mhz(&self) -> f64 {
        f64::from(self.machine.cpu_clocks_per_cck()) * crate::config::COLOR_CLOCK_HZ / 1.0e6
    }

    /// Report host time the frontend spent presenting a frame on the main
    /// thread between quanta. Presentation can block there (vsync with
    /// FIFO, the synchronous RTG and inspector paths), and that wait would
    /// otherwise read as frontend load and hold the fastest-mode clock down
    /// with the host idle; frames the present worker takes never reach the
    /// main thread at all, so excluding this keeps both paths alike. A
    /// no-op unless `[cpu] speed = "fastest"` is active.
    pub fn note_frontend_wait(&mut self, waited: Duration) {
        if self.fastest.is_some() {
            self.fastest_frontend_wait = self.fastest_frontend_wait.saturating_add(waited);
        }
    }

    /// Measured JIT throughput expressed as equivalent MHz (one instruction
    /// per clock), including spare bursts; None for the fixed clock.
    pub fn jit_effective_mhz(&self) -> Option<f64> {
        self.fastest
            .as_ref()
            .map(fastest::SpeedGovernor::effective_mhz)
    }

    /// Feed the fastest-mode governor the quantum `step_real_until` just
    /// ran and apply any clock change. Only quanta paced to the wall clock
    /// count; anything else (warp, run-ahead bursts, headless runs) breaks
    /// the link between host and emulated time and discards the window.
    fn govern_fastest(
        &mut self,
        started: Instant,
        busy: Duration,
        emulated_before: f64,
        retired_before: u64,
        regular_instructions: u64,
        precise_stepping: bool,
    ) {
        if self.fastest.is_none() {
            return;
        }
        let now = Instant::now();
        let gap = self
            .fastest_last_quantum_end
            .replace(now)
            .map(|end| started.saturating_duration_since(end))
            .unwrap_or_default()
            .saturating_sub(std::mem::take(&mut self.fastest_frontend_wait));
        let paced = self.paces_realtime() && !self.runahead_phase;
        let sample = fastest::QuantumSample {
            busy,
            gap,
            emulated_seconds: self.bus().emulated_seconds() - emulated_before,
            instructions: self.retired_instructions.saturating_sub(retired_before),
            regular_instructions,
            jit_active: !precise_stepping && self.machine.jit_batch_path_active(),
        };
        let Some(governor) = self.fastest.as_mut() else {
            return;
        };
        if !paced {
            governor.discard_window();
            return;
        }
        if let Some(decision) = governor.observe(sample) {
            log::debug!(
                "cpu speed: fastest load {:.2}, {:.1} MIPS, {:.1} -> {:.1} MHz",
                decision.load,
                decision.achieved_mips,
                decision.from_mhz,
                decision.to_mhz
            );
            let factor = governor.factor();
            self.machine.set_jit_speed_factor(factor);
        }
    }

    /// Record the shape of the running machine (from the boot `Config`) and
    /// fingerprint its in-memory ROM. The descriptor is stamped into save
    /// states and compared against a loaded state's stamp.
    pub fn set_machine_descriptor(&mut self, descriptor: crate::config::MachineDescriptor) {
        self.descriptor = descriptor;
        self.refresh_rom_fingerprint();
    }

    /// The shape descriptor of the running machine: stamped from the boot
    /// `Config` by `build_machine` and adopted from the state on a
    /// successful `load_state`, so it always describes the machine as it
    /// stands.
    pub fn machine_descriptor(&self) -> &crate::config::MachineDescriptor {
        &self.descriptor
    }

    /// Re-fingerprint the descriptor's ROM from the live in-memory images.
    /// Call whenever the shape descriptor is (re)set or the ROM is swapped.
    fn refresh_rom_fingerprint(&mut self) {
        let mem = &self.machine.bus().mem;
        self.descriptor
            .set_rom_fingerprint(&mem.rom, &mem.extended_rom);
    }

    pub fn bus(&self) -> &Bus {
        self.machine.bus()
    }

    pub fn bus_mut(&mut self) -> &mut Bus {
        self.machine.bus_mut()
    }

    /// Whether a control-protocol profile capture is running.
    #[cfg(feature = "control")]
    pub fn profile_active(&self) -> bool {
        self.profile.is_some()
    }

    /// The frame analyzer pane closed while a capture runs: the capture
    /// adopts the arming and disarms it at stop.
    #[cfg(feature = "control")]
    pub fn profile_adopt_frame_analyzer(&mut self) {
        let demote_full = self
            .profile
            .as_mut()
            .is_some_and(crate::profile::ProfileCapture::adopt_frame_analyzer);
        if demote_full {
            self.bus_mut().set_frame_analyzer_full(false);
        }
    }

    #[cfg(feature = "control")]
    pub fn profile_status_value(&self) -> serde_json::Value {
        self.profile.as_ref().map_or_else(
            || serde_json::json!({ "active": false }),
            |profile| {
                let mut status = profile.status_value(true);
                status["samples_dropped"] = serde_json::Value::from(
                    profile
                        .samples_dropped()
                        .max(self.machine.profile_samples_dropped()),
                );
                status
            },
        )
    }

    /// Start a profile capture. Refused while one is running: closing
    /// the active capture here would have to invent its summary metadata
    /// (machine descriptor, resources) and could swallow its final write
    /// errors -- the caller stops it first, with a real summary. The
    /// frame analyzer's per-slot trace feeds the records, so it is armed
    /// for the whole session -- which blocks run-ahead, the analyzer's
    /// existing rule -- and disarmed at stop only if the capture armed
    /// (or adopted) it.
    #[cfg(feature = "control")]
    pub fn profile_start(&mut self, opts: crate::profile::ProfileOptions) -> std::io::Result<()> {
        if self.profile.is_some() {
            return Err(std::io::Error::other(
                "a profile capture is already running; stop it first",
            ));
        }
        if opts.memory && opts.trigger.is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "memory snapshots cannot be combined with a deferred trigger",
            ));
        }
        if opts.coverage && self.machine.coverage_active() {
            return Err(std::io::Error::other(
                "coverage is already being collected by --coverage; \
                 it cannot be shared with a profile capture",
            ));
        }
        let requested_full = opts.slots;
        let already = self.bus().frame_analyzer_enabled();
        let already_full = self.bus().frame_analyzer_full();
        let frame = self.bus().emulated_frames();
        let seconds = self.bus().emulated_seconds();
        let retired = self.retired_instructions();
        let clocks_per_cck = self.machine.cpu_clocks_per_cck();
        let capture = crate::profile::ProfileCapture::create(
            opts,
            frame,
            seconds,
            retired,
            !already,
            requested_full && !already_full,
            clocks_per_cck,
        )?;
        if capture.options().memory {
            std::fs::write(capture.dir().join("chip-ram.bin"), &self.bus().mem.chip_ram)?;
            std::fs::write(capture.dir().join("slow-ram.bin"), &self.bus().mem.slow_ram)?;
        }
        // Arm and restart only after every fallible output setup step. A
        // refused capture must leave an already-open analyzer's current and
        // completed traces intact.
        self.bus_mut().set_frame_analyzer_enabled(true);
        if requested_full {
            self.bus_mut().set_frame_analyzer_full(true);
        }
        self.bus_mut().restart_frame_analyzer_trace();
        if capture.options().samples {
            self.machine.start_profile_samples(
                capture.options().unwind.clone(),
                capture.options().code_ranges.clone(),
                capture.options().registers,
            );
        }
        if capture.options().coverage {
            self.machine.start_coverage(&capture.options().code_ranges);
        }
        log::info!(
            "profile: capturing up to {} frame(s) into {} (slots {}, screenshots {}, pc {}, samples {}, coverage {})",
            capture.options().frames,
            capture.dir().display(),
            capture.options().slots,
            capture.options().screenshots.name(),
            capture.options().pc_samples,
            capture.options().samples,
            capture.options().coverage,
        );
        self.profile = Some(capture);
        Ok(())
    }

    /// Stop a running capture: optional final screenshot, the
    /// `profile.json` summary, analyzer disarm if this capture armed (or
    /// adopted) it. Returns the final status, or `{"active": false}`.
    #[cfg(feature = "control")]
    pub fn profile_stop(
        &mut self,
        machine: serde_json::Value,
        resources: serde_json::Value,
    ) -> std::io::Result<serde_json::Value> {
        let Some(mut capture) = self.profile.take() else {
            return Ok(serde_json::json!({ "active": false }));
        };
        capture.set_stack_bounds(crate::amigaos::stack_bounds_on_bus(self.bus()));
        capture.note_samples_dropped(self.machine.profile_samples_dropped());
        self.machine.stop_profile_samples();
        if capture.options().coverage {
            if let Some(collector) = self.machine.stop_coverage() {
                capture.set_coverage(collector.into_data());
            }
        }
        if matches!(
            capture.options().screenshots,
            crate::profile::ScreenshotMode::Last
        ) {
            let (fb, lines, width) = crate::control::exec::render_frame(self);
            let path = capture.dir().join("frame-last.png");
            if let Err(e) =
                crate::screenshot::save(&path, &fb[..width * lines], width as u32, lines as u32)
            {
                log::warn!("profile: final screenshot failed: {e:#}");
            }
        }
        if capture.armed_analyzer() {
            self.bus_mut().set_frame_analyzer_enabled(false);
        } else if capture.armed_full() {
            self.bus_mut().set_frame_analyzer_full(false);
        }
        let frame = self.bus().emulated_frames();
        let seconds = self.bus().emulated_seconds();
        let rom_symbols = crate::amigaos::symbols::snapshot_on_bus(self.bus());
        let status = capture.finish(machine, resources, rom_symbols, frame, seconds)?;
        log::info!(
            "profile: {} frame(s) written to {}",
            status["frames_written"],
            capture.dir().display()
        );
        Ok(status)
    }

    /// One committed frame for a running capture: gather, then append.
    #[cfg(feature = "control")]
    fn profile_poll(&mut self) -> Result<()> {
        use serde_json::{json, Value};
        if let Some(profile) = self.profile.as_mut() {
            profile.note_samples_dropped(self.machine.profile_samples_dropped());
        }
        let Some(opts) = self
            .profile
            .as_ref()
            .filter(|profile| !profile.done())
            .map(|profile| profile.options().clone())
        else {
            return Ok(());
        };
        let frame = self.bus().emulated_frames();
        match self.profile.as_ref().and_then(|p| p.last_frame_seen()) {
            Some(last) if frame == last => return Ok(()),
            Some(last) if frame < last => {
                let retired = self.retired_instructions();
                self.machine.discard_profile_samples();
                if let Some(profile) = self.profile.as_mut() {
                    profile
                        .note_reposition(frame, retired)
                        .map_err(|e| anyhow!("profile reposition marker: {e}"))?;
                }
                return Ok(());
            }
            _ => {}
        }

        let retired_now = self.retired_instructions();
        let busy_cck = {
            let bus = self.bus();
            if let Some((idle, total)) = bus
                .uaelib
                .as_ref()
                .and_then(|uaelib| uaelib.idle().last_frame())
            {
                total.saturating_sub(idle)
            } else {
                bus.frame_bus_trace()
                    .map(|trace| trace.rows as u64 * u64::from(trace.line_cck))
                    .unwrap_or(0)
            }
        };
        if self
            .profile
            .as_mut()
            .is_some_and(|profile| !profile.should_record(frame, busy_cck, retired_now))
        {
            self.machine.discard_profile_samples();
            return Ok(());
        }

        let instruction_samples = if opts.samples {
            self.machine.take_profile_samples()
        } else {
            Vec::new()
        };

        // Renders first: they borrow the whole emulator immutably.
        let (mut screenshot, mut digest) = (None, None);
        if matches!(opts.screenshots, crate::profile::ScreenshotMode::Every) {
            let (fb, lines, width) = crate::control::exec::render_frame(self);
            let name = format!("frame-{frame:06}.png");
            match crate::screenshot::save(
                &opts.path.join(&name),
                &fb[..width * lines],
                width as u32,
                lines as u32,
            ) {
                Ok(()) => {
                    digest = Some(format!(
                        "{:016x}",
                        crate::control::exec::fnv1a64(&fb[..width * lines])
                    ));
                    screenshot = Some(name);
                }
                Err(e) => log::warn!("profile: screenshot for frame {frame} failed: {e:#}"),
            }
        }

        let bus = self.bus();
        let mut full_slot_records = None;
        let seconds = bus.emulated_seconds();
        let idle_cck = bus
            .uaelib
            .as_ref()
            .and_then(|uaelib| uaelib.idle().last_frame())
            .map(|(idle, _)| idle);
        let pc = opts.pc_samples.then(|| self.machine.pc());
        let mut record = json!({
            "frame": frame,
            "seconds": seconds,
            "idle_cck": idle_cck,
            "traced": false,
        });
        if let Some(trace) = bus.frame_bus_trace() {
            let owners: Value = crate::bus::CHIP_BUS_OWNER_NAMES
                .iter()
                .zip(trace.owner_cck.iter())
                .map(|(name, cck)| (name.to_string(), Value::from(*cck)))
                .collect::<serde_json::Map<String, Value>>()
                .into();
            let starve: Value = crate::bus::CHIP_BUS_OWNER_NAMES
                .iter()
                .zip(trace.blitter_starve_cck.iter())
                .filter(|(_, cck)| **cck != 0)
                .map(|(name, cck)| (name.to_string(), Value::from(*cck)))
                .collect::<serde_json::Map<String, Value>>()
                .into();
            let blits: Vec<Value> = trace
                .blits
                .iter()
                .map(|blit| {
                    json!({
                        "id": blit.id,
                        "bltcon0": format!("{:#06X}", blit.bltcon0),
                        "bltcon1": format!("{:#06X}", blit.bltcon1),
                        "width_words": blit.width_words,
                        "height": blit.height,
                        "descending": blit.descending,
                        "line_mode": blit.line_mode,
                        "fill_mode": blit.fill_mode,
                        "channels": blit.channels,
                        "apt": format!("{:#010X}", blit.apt),
                        "bpt": format!("{:#010X}", blit.bpt),
                        "cpt": format!("{:#010X}", blit.cpt),
                        "dpt": format!("{:#010X}", blit.dpt),
                        "modulos": blit.modulos,
                        "shifts": blit.shifts,
                        "masks": blit.masks.map(|value| format!("0x{value:04X}")),
                        "minterm": format!("0x{:02X}", blit.minterm),
                        "formula": crate::blitviz::minterm_formula(blit.minterm),
                        "data": blit.data.map(|value| format!("0x{value:04X}")),
                        "start_frame": blit.start_frame,
                        "end_frame": blit.end_frame,
                        "start": [blit.start.0, blit.start.1],
                        "end": blit.end.map(|(v, h)| json!([v, h])),
                        "cycles_used": blit.cycles_used,
                        "cycles_stalled": blit.cycles_stalled,
                        "captured_words": blit.channel_words.each_ref().map(Vec::len),
                        "render_truncated": blit.render_truncated,
                    })
                })
                .collect();
            record["traced"] = Value::Bool(true);
            record["rows"] = Value::from(trace.rows);
            record["line_cck"] = Value::from(trace.line_cck);
            record["cck_length"] = Value::from(trace.rows as u64 * u64::from(trace.line_cck));
            record["owner_cck"] = owners;
            record["blitter"] = json!({
                "busy_cck": trace.blitter_busy_cck,
                "starve_cck": starve,
            });
            record["blits"] = Value::from(blits);
            record["partial"] = Value::Bool(trace.partial);
            record["registers"] = json!({
                "custom": trace.registers.custom,
                "chipset_flags": trace.registers.chipset_flags,
                "palette": {
                    "hi": trace.registers.palette_hi,
                    "lo": trace.registers.palette_lo,
                },
            });
            let wait_by: Value = crate::bus::CPU_WAIT_CLASS_NAMES
                .iter()
                .zip(trace.cpu_wait_by_class.iter())
                .filter(|(_, cck)| **cck != 0)
                .map(|(name, cck)| (name.to_string(), Value::from(*cck)))
                .collect::<serde_json::Map<String, Value>>()
                .into();
            let wait_by_kind: Value = crate::bus::CPU_BUS_ACCESS_KIND_NAMES
                .iter()
                .zip(trace.cpu_wait_by_kind.iter())
                .filter(|(_, cck)| **cck != 0)
                .map(|(name, cck)| (name.to_string(), Value::from(*cck)))
                .collect::<serde_json::Map<String, Value>>()
                .into();
            let stall_pcs: Vec<Value> = trace
                .top_stalled_pcs(crate::profile::PROFILE_STALL_PCS)
                .into_iter()
                .map(|(pc, cck)| json!({"pc": format!("{pc:#010X}"), "cck": cck}))
                .collect();
            record["cpu"] = json!({
                "wait_cck": trace.cpu_wait_cck,
                "wait_by": wait_by,
                "wait_by_kind": wait_by_kind,
                "stall_pcs": stall_pcs,
                "stall_pcs_distinct": trace.stalled_pc_count(),
                "stall_pcs_other": trace.cpu_wait_pc_other,
            });
            if opts.slots {
                let rows: Vec<Value> = (0..trace.rows)
                    .filter_map(|vpos| trace.owner_row(vpos))
                    .map(|row| Value::from(crate::profile::rle_owner_row(row)))
                    .collect();
                record["slots"] = Value::from(rows);
                let waits: Vec<Value> = (0..trace.rows)
                    .filter_map(|vpos| trace.cpu_wait_row(vpos))
                    .map(|row| Value::from(crate::profile::rle_owner_row(row)))
                    .collect();
                record["cpu_wait"] = Value::from(waits);
                full_slot_records = trace.records_arc();
                let instantaneous: Vec<Value> = trace
                    .instantaneous_records()
                    .iter()
                    .map(|entry| {
                        let slot = &entry.record;
                        json!({
                            "vpos": entry.vpos,
                            "hpos": entry.hpos,
                            "reg": slot.reg,
                            "addr": slot.addr,
                            "data": format!("0x{:016X}", slot.data),
                            "size": slot.size,
                            "kind": slot.kind,
                            "subtype": slot.subtype,
                            "ipl": slot.ipl,
                            "flags": slot.flags,
                            "events": slot.events,
                            "event_names": crate::bus::bus_event_names(slot.events),
                        })
                    })
                    .collect();
                if !instantaneous.is_empty() {
                    record["instantaneous_slots"] = Value::from(instantaneous);
                }
            }
        }
        if let Some(pc) = pc {
            record["pc"] = Value::from(format!("{pc:#010X}"));
        }
        if let Some(name) = screenshot {
            record["screenshot"] = Value::from(name);
            record["digest"] = Value::from(digest.unwrap_or_default());
        }

        if let Some(profile) = self.profile.as_mut() {
            record["retired"] = Value::from(profile.take_retired_delta(retired_now));
            if let Some(records) = full_slot_records.as_deref() {
                let name = profile
                    .write_slots(frame, records)
                    .map_err(|e| anyhow!("profile slots: {e}"))?;
                record["slots_file"] = Value::from(name);
                record["slots_record_bytes"] = Value::from(crate::bus::BusSlotRecord::BYTE_SIZE);
            }
            if opts.samples {
                let stats = profile
                    .write_samples(frame, &instruction_samples)
                    .map_err(|e| anyhow!("profile samples: {e}"))?;
                record["samples"] = Value::from(stats.samples_name);
                record["samples_meta"] = Value::from(stats.metadata_name);
                record["sample_count"] = Value::from(stats.count);
                record["samples_total"] = Value::from(stats.samples_total);
                record["samples_dropped"] = Value::from(profile.samples_dropped());
                record["irq_cck"] = Value::from(stats.irq_cck);
            }
            profile
                .record(frame, &record)
                .map_err(|e| anyhow!("profile record: {e}"))?;
        }
        if self.profile.as_ref().is_some_and(|profile| profile.done()) {
            self.machine.stop_profile_samples();
            if opts.coverage {
                if let Some(collector) = self.machine.stop_coverage() {
                    if let Some(profile) = self.profile.as_mut() {
                        profile.set_coverage(collector.into_data());
                    }
                }
            }
        }
        Ok(())
    }

    /// Arm a `--run PROG --coverage FILE` run: polled on every committed
    /// frame from here on.
    #[cfg(feature = "dap")]
    pub fn arm_coverage_run(&mut self, run: crate::profile::lcov::CoverageRun) {
        log::info!(
            "coverage: waiting for the program to load; lcov file {}",
            run.out().display()
        );
        self.coverage_run = Some(run);
    }

    #[cfg(feature = "dap")]
    pub fn coverage_run_armed(&self) -> bool {
        self.coverage_run.is_some()
    }

    /// Whether the run wrote its final file (the program exited, or it
    /// never loaded in time).
    #[cfg(feature = "dap")]
    pub fn coverage_run_written(&self) -> bool {
        self.coverage_run
            .as_ref()
            .is_some_and(crate::profile::lcov::CoverageRun::written)
    }

    /// Why run-ahead is unavailable while a coverage run is pending: its
    /// speculative frames would be counted twice.
    #[cfg(feature = "dap")]
    pub fn coverage_run_block_reason(&self) -> Option<&'static str> {
        self.coverage_run
            .as_ref()
            .and_then(crate::profile::lcov::CoverageRun::runahead_block_reason)
    }

    #[cfg(feature = "dap")]
    fn coverage_poll(&mut self) -> Result<()> {
        let Some(run) = self.coverage_run.as_mut() else {
            return Ok(());
        };
        let frame = self.machine.bus().emulated_frames();
        match run
            .poll(&mut self.machine, frame)
            .map_err(|e| anyhow!("coverage: {e}"))?
        {
            crate::profile::lcov::CoveragePoll::Idle => {}
            crate::profile::lcov::CoveragePoll::Loaded => {
                log::info!("coverage: program loaded; counting retired instructions");
            }
            crate::profile::lcov::CoveragePoll::Written => {
                log::info!("coverage: program exited; wrote {}", run.out().display());
            }
            crate::profile::lcov::CoveragePoll::TimedOut => {
                log::warn!(
                    "coverage: the program was not loaded within {:.0} emulated seconds; wrote an empty {}",
                    crate::runprog::WARP_LAUNCH_TIMEOUT_SECS,
                    run.out().display()
                );
            }
        }
        Ok(())
    }

    /// The run is ending: write the coverage file if the program is still
    /// running (or never loaded). Safe to call on every exit path.
    #[cfg(feature = "dap")]
    pub fn finish_coverage_run(&mut self) {
        let Some(run) = self.coverage_run.as_mut() else {
            return;
        };
        match run.finish(&mut self.machine) {
            Ok(true) => log::info!("coverage: run ended; wrote {}", run.out().display()),
            Ok(false) => {}
            Err(e) => log::warn!("coverage: writing {} failed: {e}", run.out().display()),
        }
    }

    /// Whether the WinUAE-compatible uaelib trap is fitted
    /// (`[emulation] uaelib`, `crate::uaelib`).
    pub fn uaelib_fitted(&self) -> bool {
        self.bus().uaelib.is_some()
    }

    /// The fitted freezer cartridge (`[cartridge] model`,
    /// `crate::cartridge`), if any.
    pub fn cartridge(&self) -> Option<&crate::cartridge::Cartridge> {
        self.bus().cartridge.as_ref()
    }

    pub fn cartridge_fitted(&self) -> bool {
        self.bus().cartridge.is_some()
    }

    /// Press the freezer cartridge's button. The freeze is journaled for
    /// reverse-debug replay with the VBR it was delivered under. Returns
    /// the monitor's entry address the level-7 vector now holds.
    pub fn cartridge_freeze(&mut self) -> Result<u32> {
        let Some(cartridge) = self.cartridge() else {
            return Err(crate::cartridge::FreezeError::NotFitted.into());
        };
        let model = cartridge.model();
        let vbr = self.machine.vbr();
        let entry = self.machine.cartridge_freeze()?;
        log::info!(
            "cartridge: {} freeze, level-7 vector at {:#010X} -> {entry:#010X}",
            model.label(),
            vbr.wrapping_add(0x7C)
        );
        self.tt_note_input(crate::inputsched::ReplayAction::Freeze { vbr });
        Ok(entry)
    }

    /// The guest's latest `warpmode()` request through the uaelib trap,
    /// if any since the last take.
    pub fn take_uaelib_warp_request(&mut self) -> Option<bool> {
        self.bus_mut()
            .uaelib
            .as_mut()
            .and_then(|u| u.take_warp_request())
    }

    /// Whether the guest asked the emulator to stop through the uaelib
    /// trap (WinUAE `ExitEmu`, function 13) since the last take.
    pub fn take_uaelib_exit_request(&mut self) -> bool {
        self.bus_mut()
            .uaelib
            .as_mut()
            .is_some_and(|u| u.take_exit_request())
    }

    /// Queued guest debug events (uaelib functions 86/88 and printf ports) and the
    /// number dropped since the last take.
    pub fn take_uaelib_debug_events(&mut self) -> (Vec<crate::uaelib::DebugEvent>, u64) {
        self.bus_mut()
            .uaelib
            .as_mut()
            .map(|u| u.take_debug_events())
            .unwrap_or_default()
    }

    /// Queued guest debug lines for the debugger console pane (uaelib
    /// function 86), mirroring the stdout echo.
    pub fn take_uaelib_console_lines(&mut self) -> Vec<String> {
        self.bus_mut()
            .uaelib
            .as_mut()
            .map_or_else(Vec::new, |uaelib| uaelib.take_console_lines())
    }

    pub fn clear_uaelib_debug_events(&mut self) {
        if let Some(uaelib) = self.bus_mut().uaelib.as_mut() {
            uaelib.clear_debug_events();
        }
    }

    /// The overlay display list the guest drew through the uaelib trap.
    pub fn uaelib_overlay(&self) -> &[crate::uaelib::OverlayCmd] {
        self.bus().uaelib.as_ref().map_or(&[], |u| u.overlay())
    }

    /// The resources the guest registered through the uaelib trap.
    pub fn uaelib_resources(&self) -> &[crate::uaelib::DebugResource] {
        self.bus().uaelib.as_ref().map_or(&[], |u| u.resources())
    }

    /// Export a registered bitmap or palette to PNG using the same decoder
    /// as the frame analyzer's Resources tab.
    pub fn export_uaelib_resource(
        &self,
        address: u32,
        path: &std::path::Path,
    ) -> Result<ResourceExport> {
        use crate::uaelib::{
            ResourceKind, RESOURCE_FLAG_HAM, RESOURCE_FLAG_INTERLEAVED, RESOURCE_FLAG_MASKED,
        };
        use crate::video::resource_preview;

        let resource = self
            .uaelib_resources()
            .iter()
            .find(|resource| resource.address == address)
            .ok_or_else(|| anyhow!("no registered debug resource at ${address:06X}"))?;
        let (pixels, width, height, note) = match resource.kind {
            ResourceKind::Bitmap {
                width,
                height,
                planes,
            } => {
                let data = self
                    .machine
                    .debug_read_memory(address, (resource.size.max(1) as usize).min(512 * 1024));
                let palette = self.uaelib_resource_palette();
                let preview = resource_preview::decode_bitmap(
                    &data,
                    width,
                    height,
                    planes,
                    resource.flags & RESOURCE_FLAG_INTERLEAVED != 0,
                    resource.flags & RESOURCE_FLAG_MASKED != 0,
                    resource.flags & RESOURCE_FLAG_HAM != 0,
                    &palette,
                );
                if preview.width == 0 || preview.height == 0 {
                    bail!("resource {} has degenerate bitmap geometry", resource.name);
                }
                (preview.pixels, preview.width, preview.height, preview.note)
            }
            ResourceKind::Palette { entries } => {
                let data = self
                    .machine
                    .debug_read_memory(address, usize::from(entries) * 2);
                let colours = resource_preview::decode_palette_words(&data, entries);
                if colours.is_empty() {
                    bail!("resource {} has no palette entries", resource.name);
                }
                let columns = colours.len().min(16);
                let rows = colours.len().div_ceil(columns);
                let cell = 16usize;
                let width = columns * cell;
                let height = rows * cell;
                let mut pixels = vec![0xFF20_2020; width * height];
                for (index, colour) in colours.into_iter().enumerate() {
                    let x0 = (index % columns) * cell;
                    let y0 = (index / columns) * cell;
                    for y in y0..y0 + cell {
                        pixels[y * width + x0..y * width + x0 + cell].fill(colour);
                    }
                }
                (pixels, width, height, None)
            }
            ResourceKind::Copperlist => bail!("Copperlist resources cannot be exported as PNG"),
            ResourceKind::Unknown(kind) => {
                bail!("resource {} has unknown type {kind}", resource.name)
            }
        };
        crate::screenshot::save(path, &pixels, width as u32, height as u32)?;
        Ok(ResourceExport {
            name: resource.name.clone(),
            kind: resource.kind_name(),
            width,
            height,
            note,
        })
    }

    fn uaelib_resource_palette(&self) -> Vec<u32> {
        if let Some((address, entries)) =
            self.uaelib_resources()
                .iter()
                .find_map(|resource| match resource.kind {
                    crate::uaelib::ResourceKind::Palette { entries } => {
                        Some((resource.address, entries))
                    }
                    _ => None,
                })
        {
            let data = self
                .machine
                .debug_read_memory(address, usize::from(entries) * 2);
            return crate::video::resource_preview::decode_palette_words(&data, entries);
        }
        let palette = &self.bus().denise.palette;
        (0..32)
            .map(|entry| crate::chipset::denise::rgb24_to_rgba8(palette.rgb24(entry)))
            .collect()
    }

    /// The guest's idle-marker accounting, when the trap is fitted.
    pub fn uaelib_idle(&self) -> Option<&crate::uaelib::IdleAccounting> {
        self.bus().uaelib.as_ref().map(|u| u.idle())
    }

    /// Suspend only host live audio output. Emulated Paula time still
    /// advances whenever the machine is stepped.
    pub fn set_live_audio_suspended(&mut self, suspended: bool) {
        self.bus_mut().set_live_audio_suspended(suspended);
    }

    /// Discard host audio queued for an emulated timeline that has just been
    /// abandoned. Paula's serialized DMA and mixer state is left untouched;
    /// the serial sink is handled once, while host resources are adopted by
    /// the restored bus.
    pub fn reset_live_audio_after_timeline_jump(&mut self) {
        self.bus_mut().reset_live_audio_after_timeline_jump();
    }

    pub fn keyboard_reset(&mut self) -> Result<()> {
        log::info!("keyboard reset pulse");
        self.bus_mut().reset_for_keyboard_reset();
        self.machine.reset_after_bus_reset();
        self.stats = EmuStats::default();
        self.reset_realtime_quantum();
        Ok(())
    }

    /// Cold power-on reset: reinitialises RAM with the configured policy and
    /// returns the machine to its fresh power-cycled state, distinct from the
    /// warm keyboard reset.
    pub fn power_on_reset(&mut self) -> Result<()> {
        log::info!("cold power-on reset");
        self.bus_mut().power_on_reset();
        self.machine.reset_after_bus_reset();
        self.stats = EmuStats::default();
        self.reset_realtime_quantum();
        Ok(())
    }

    /// Fit a new boot ROM (and optionally an extended ROM) and cold-reset,
    /// as if the Kickstart had been physically swapped and power cycled.
    /// Both images are validated before anything is mutated, so on error the
    /// running machine keeps its current ROMs. `extended` of `None` removes
    /// any fitted extended ROM.
    pub fn reload_rom(&mut self, rom: Vec<u8>, extended: Option<Vec<u8>>) -> Result<()> {
        // Accept a 256 KiB Kickstart 1.x part by mirroring it up to the full
        // 512 KiB ROM window, matching how it decodes on real hardware.
        let rom = crate::memory::normalize_boot_rom(rom)?;
        // Validate the extended-ROM size up front so a bad image cannot
        // leave the main ROM swapped but the extended ROM half-applied.
        if let Some(image) = &extended {
            if !matches!(image.len(), 0x8_0000 | 0x4_0000) {
                anyhow::bail!(
                    "extended ROM is {} bytes; expected 512 KiB ($E00000) \
                     or 256 KiB ($F00000)",
                    image.len()
                );
            }
        }
        let mem = &mut self.bus_mut().mem;
        mem.rom = rom;
        match extended {
            Some(image) => mem.attach_extended_rom(image)?,
            None => mem.detach_extended_rom(),
        }
        // Keep the machine descriptor's ROM fingerprint in step with the
        // freshly fitted ROM, so a state saved after a swap stamps the new ROM.
        self.refresh_rom_fingerprint();
        log::info!("boot ROM replaced; cold-resetting");
        self.power_on_reset()
    }

    /// Write a save state of the whole emulated machine to `path`. Call
    /// between CPU slices, at an instruction boundary; that need not be a
    /// frame boundary (see the `savestate` module doc), so any caller
    /// outside `step_frame` qualifies.
    ///
    /// Quiesces the copperhf.device board first (a no-op unless one is
    /// configured and something is in flight): the worker-thread I/O
    /// pipeline must be fully drained before its board is serialized (see
    /// `src/copperhf.rs`'s module doc).
    pub fn save_state(&mut self, path: &std::path::Path) -> Result<()> {
        self.bus_mut().copperhf_quiesce();
        let meta = self.state_meta();
        crate::savestate::save(&self.machine, &self.descriptor, Some(&meta), path)
    }

    /// `save_state` into memory instead of a file, for hosts with no
    /// filesystem to write to (the browser build hands the blob to a
    /// download or IndexedDB). Same bytes, same format version.
    pub fn save_state_bytes(&mut self) -> Result<Vec<u8>> {
        self.bus_mut().copperhf_quiesce();
        let meta = self.state_meta();
        let mut blob = Vec::new();
        crate::savestate::save_to_writer(&self.machine, &self.descriptor, Some(&meta), &mut blob)?;
        Ok(blob)
    }

    /// The machine alone, as `save_state_bytes` writes it but without the
    /// `META` chunk: the bytes two snapshots of the same machine at the
    /// same instant agree on, whatever the wall clock says. For
    /// byte-identity checks (a debugger view that must not disturb the
    /// machine, an import that must run deterministically), not for files.
    pub fn machine_state_bytes(&mut self) -> Result<Vec<u8>> {
        self.bus_mut().copperhf_quiesce();
        let mut blob = Vec::new();
        crate::savestate::save_to_writer(&self.machine, &self.descriptor, None, &mut blob)?;
        Ok(blob)
    }

    /// What a state written now carries in its `META` chunk: a thumbnail
    /// of the current frame from the side-effect-free display renderer
    /// (the same picture `capture.screenshot` saves, so headless and
    /// windowed saves agree byte for byte), the emulated and wall-clock
    /// times, the machine summary, and the media names. A frame that
    /// cannot be rendered leaves the thumbnail empty rather than failing
    /// the save.
    pub fn state_meta(&self) -> crate::savestate::StateMeta {
        let (fb, lines, width) = crate::video::render_capture_frame(self.bus());
        let chipset_glass = !self.bus().rtg_active();
        let (thumbnail_png, thumbnail_width, thumbnail_height) =
            match crate::savestate::meta::encode_thumbnail(&fb, width, lines, chipset_glass) {
                Ok(thumbnail) => thumbnail,
                Err(e) => {
                    log::warn!("save state: no thumbnail: {e:#}");
                    (Vec::new(), 0, 0)
                }
            };
        // wasm32-unknown-unknown has no std clock (`SystemTime::now`
        // panics there), and the browser frontend has no folder to browse
        // anyway: its states carry 0, "unknown", for the wall clock.
        #[cfg(not(target_arch = "wasm32"))]
        let saved_at_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        #[cfg(target_arch = "wasm32")]
        let saved_at_unix = 0;
        crate::savestate::StateMeta {
            thumbnail_png,
            thumbnail_width,
            thumbnail_height,
            emulated_seconds: self.bus().emulated_seconds(),
            emulated_frames: self.bus().emulated_frames(),
            saved_at_unix,
            machine: self.descriptor.short_summary(),
            media: self.bus().media_names(),
        }
    }

    /// Portable checkpoint for synchronous frontends. Unlike a desktop state,
    /// this includes the CPU interrupt sampling and frame-boundary latches.
    /// The frontend must configure deterministic, private storage and wrap the
    /// result with its own content identity and size/integrity checks.
    pub fn save_frontend_state_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        crate::savestate::save_frontend(&self.machine, &self.descriptor, &mut bytes)?;
        Ok(bytes)
    }

    /// Load a frontend checkpoint only into the matching configured machine.
    /// Components use the bounded save-state reader and are parsed before the
    /// live machine changes. Immutable media must already be available locally.
    pub fn load_frontend_state_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        crate::savestate::load_frontend(&mut self.machine, &self.descriptor, bytes)?;
        self.reset_realtime_quantum();
        self.reset_live_audio_after_timeline_jump();
        Ok(())
    }

    /// Restore a save state from `path`. The state carries its own machine
    /// (RAM, ROM, chip revisions, CPU), so a load fully rebuilds it; when that
    /// machine differs from the one running, the host is reconfigured to match
    /// the state (the descriptor is adopted and pacing re-derived) and the
    /// difference is logged. On success emulated time jumps to the state's
    /// timeline, so the real-time pacing anchor is re-baselined to "now"; on
    /// failure the running machine is untouched.
    pub fn load_state(&mut self, path: &std::path::Path) -> Result<StateLoadOutcome> {
        self.adopt_loaded_state(|machine| crate::savestate::load(machine, path))
    }

    /// `load_state` from bytes instead of a file: the browser counterpart,
    /// restoring a state that came from a picked file or IndexedDB. The
    /// blob is a whole state file, so a desktop `.clstate` loads here and
    /// vice versa; a failed parse leaves the running machine untouched.
    pub fn load_state_bytes(&mut self, blob: &[u8]) -> Result<StateLoadOutcome> {
        self.adopt_loaded_state(|machine| crate::savestate::load_from_reader(machine, blob))
    }

    /// Shared tail of both load paths: restore through `load`, then put the
    /// host back in step with the machine that came out of it.
    fn adopt_loaded_state(
        &mut self,
        load: impl FnOnce(&mut cpu::M68kMachine) -> Result<crate::config::MachineDescriptor>,
    ) -> Result<StateLoadOutcome> {
        // The uaelib host file root is a host preference, not part of the
        // saved machine, so carry the current choice across the load.
        // Paula's output preferences (volume, channel mode, stereo width,
        // filter override) ride `Bus::adopt_host_resources` instead, which
        // every restore path shares.
        let uaelib_file_authority = self
            .bus()
            .uaelib
            .as_ref()
            .and_then(crate::uaelib::UaeLib::file_authority);
        let loaded = load(&mut self.machine)?;
        if let Some(uaelib) = self.bus_mut().uaelib.as_mut() {
            uaelib.set_file_authority(uaelib_file_authority);
        }
        let reconfigured = loaded != self.descriptor;
        if reconfigured {
            let diffs = self.descriptor.differences(&loaded).join(", ");
            log::warn!(
                "save state describes a different machine than the running config \
                 ({diffs}); reconfiguring host to match the state ({})",
                loaded.summary()
            );
            self.descriptor = loaded.clone();
        }
        // The CPU clock travels with the state; re-derive the host pacing math
        // from it so an accelerated/slower restored CPU is paced correctly.
        self.reconfigure_pacing_for_cpu_clock();
        self.reset_realtime_quantum();
        self.reset_live_audio_after_timeline_jump();
        self.reanchor_realtime_clock();
        Ok(StateLoadOutcome {
            reconfigured,
            summary: loaded.summary(),
        })
    }

    /// Re-derive the host pacing cost-per-instruction from the machine's
    /// current CPU-clocks-per-colour-clock. `Emulator::new` computes this once
    /// from the boot config; a save-state load can swap in a CPU with a
    /// different clock, so recompute it then. See `new` for the derivation.
    fn reconfigure_pacing_for_cpu_clock(&mut self) {
        self.cpu_cycles_per_instruction =
            cpu_cycles_per_instruction_for_clock(self.machine.cpu_clocks_per_cck());
        // The fastest-mode floor is the configured clock, which travelled
        // with the state too.
        let floor_mhz = self.configured_cpu_mhz();
        if let Some(governor) = self.fastest.as_mut() {
            governor.rebase(floor_mhz);
            let factor = governor.factor_for_pacing(self.paced);
            self.machine.set_jit_speed_factor(factor);
        }
    }

    /// Re-baseline the real-time pacing anchor so the next frame paces from
    /// "now" instead of trying to catch up an accumulated wall-clock deficit.
    ///
    /// Call this when resuming after a deliberate pause where wall time
    /// advanced but emulated time did not (e.g. a modal file dialog blocking
    /// the main thread), and after loading a state whose timeline is already
    /// at a non-zero emulated time. Without re-anchoring, the pacer would see
    /// emulated time far behind or ahead of the wall-clock target and either
    /// sprint or sleep to catch up, corrupting audio/video pacing. The anchor
    /// is placed so that the current emulated device target maps exactly to
    /// now. For paced emulation this also initializes the anchor before the
    /// first step_frame; unpaced headless runs still leave statistics anchored
    /// at their first executed frame.
    pub fn reanchor_realtime_clock(&mut self) {
        // Host and emulated time part company here (a pause, a dialog, a
        // loaded state): the fastest-mode window in progress no longer
        // measures the host.
        if let Some(governor) = self.fastest.as_mut() {
            governor.discard_window();
        }
        self.fastest_last_quantum_end = None;
        self.fastest_frontend_wait = Duration::ZERO;
        if self.stats.started_at.is_none() && !self.paces_realtime() {
            return;
        }
        let target_seconds = (self.bus().emulated_seconds()
            - self.bus().live_audio_output_lead_seconds().max(0.0))
        .max(0.0);
        let now = Instant::now();
        self.stats.started_at = now.checked_sub(Duration::from_secs_f64(target_seconds));
        if self.stats.started_at.is_none() {
            // Saturated below the epoch (extreme target); fall back to now.
            self.stats.started_at = Some(now);
        }
        // Republish the serial time base: `started_at` is the host instant of
        // emulated time 0 on the same (audio-lead-adjusted) timeline audio and
        // video are paced against, so a MIDI sink schedules in sync with them.
        if let Some(host_epoch) = self.stats.started_at {
            self.bus_mut()
                .set_serial_time_anchor(crate::serial::SerialTimeAnchor {
                    host_epoch,
                    cck_per_second: f64::from(crate::chipset::paula::PAULA_CLOCK_HZ),
                });
        }
    }

    // ---- Reverse debugging (time travel) ------------------------------

    /// Monotonic count of retired CPU instructions since power-on -- the
    /// position coordinate reverse-debug ops navigate by.
    pub fn retired_instructions(&self) -> u64 {
        self.retired_instructions
    }

    /// Arm the reverse-debug snapshot ring (replacing any existing ring).
    /// Captures begin at the next frame boundary; `budget_mb` caps total
    /// snapshot memory and `interval_frames` is the gap between captures.
    pub fn enable_time_travel(&mut self, budget_mb: usize, interval_frames: u64) {
        self.tt_ring = Some(crate::timetravel::SnapshotRing::new(
            budget_mb,
            interval_frames,
        ));
        self.tt_input = Some(crate::inputsched::ReplayInputLog::new());
    }

    /// Stop recording reverse history and release the retained snapshots.
    /// Reverse ops report "not armed" afterwards until something re-arms.
    pub fn disable_time_travel(&mut self) {
        self.tt_ring = None;
        self.tt_input = None;
    }

    pub fn time_travel_enabled(&self) -> bool {
        self.tt_ring.is_some()
    }

    /// Restart an armed snapshot ring empty, with its own budget and
    /// interval, anchored at the current position; returns whether one was
    /// armed. A state load needs this: the retired-instruction position is
    /// not part of a save state, so the snapshots from before the load lie
    /// behind the loaded machine's position, and a reverse step would
    /// restore one and replay the timeline the load replaced.
    pub fn restart_time_travel(&mut self) -> Result<bool> {
        let Some(ring) = self.tt_ring.as_ref() else {
            return Ok(false);
        };
        let (budget_mb, interval_frames) = (ring.budget_mb(), ring.interval_frames());
        self.enable_time_travel(budget_mb, interval_frames);
        self.debug_ensure_time_travel_anchor()?;
        Ok(true)
    }

    pub fn time_travel_ring(&self) -> Option<&crate::timetravel::SnapshotRing> {
        self.tt_ring.as_ref()
    }

    /// Capture an initial reverse-debug anchor if reverse mode is armed but no
    /// snapshot has been retained yet. Remote debuggers call this when a GDB
    /// session starts so early reverse-step operations can replay from reset.
    pub fn debug_ensure_time_travel_anchor(&mut self) -> Result<()> {
        if self.tt_ring.as_ref().is_some_and(|ring| !ring.is_empty()) {
            return Ok(());
        }
        self.tt_capture_if_due()
    }

    /// Record an input action at the current position for deterministic
    /// reverse replay. No-op unless reverse mode is armed; the live forward
    /// application is unchanged and still done by the caller.
    pub fn tt_note_input(&mut self, action: crate::inputsched::ReplayAction) {
        let pos = self.retired_instructions;
        if let Some(log) = self.tt_input.as_mut() {
            log.record(pos, action);
        }
    }

    /// Position the replay-input cursor for a replay starting at `from_pos`.
    fn tt_begin_replay_input(&mut self, from_pos: u64) {
        if let Some(log) = self.tt_input.as_mut() {
            log.begin_replay(from_pos);
        }
    }

    /// Apply any input actions that come due at or before `pos` during replay.
    fn tt_apply_due_input(&mut self, pos: u64) {
        let mut due = Vec::new();
        if let Some(log) = self.tt_input.as_mut() {
            log.take_due(pos, &mut due);
        }
        for action in due {
            action.apply(self.bus_mut());
        }
    }

    /// Serialize the whole machine into an in-memory blob (bincode only, no
    /// zlib/magic framing -- snapshots are same-process and need no format
    /// versioning, see `timetravel`).
    fn snapshot_blob(&self) -> Result<Vec<u8>> {
        self.sized_snapshot(|machine, buf| machine.write_state(buf))
    }

    /// Write a same-process snapshot into a buffer sized from the last one.
    fn sized_snapshot(
        &self,
        write: impl FnOnce(&cpu::M68kMachine, &mut Vec<u8>) -> Result<()>,
    ) -> Result<Vec<u8>> {
        use std::sync::atomic::Ordering;
        let hint = self.snapshot_size_hint.load(Ordering::Relaxed);
        // A little over the last one: the machine's size barely changes.
        let mut buf = Vec::with_capacity(hint + hint / 16);
        write(&self.machine, &mut buf)?;
        self.snapshot_size_hint.store(buf.len(), Ordering::Relaxed);
        Ok(buf)
    }

    /// Restore a blob produced by `snapshot_blob` and rebase the position
    /// coordinate to `pos`. The pacing anchor is re-baselined like a normal
    /// save-state load.
    fn restore_blob(&mut self, blob: &[u8], pos: u64) -> Result<()> {
        // Preserve the host-side uaelib file root across the restore (see
        // adopt_loaded_state).
        let uaelib_file_authority = self
            .bus()
            .uaelib
            .as_ref()
            .and_then(crate::uaelib::UaeLib::file_authority);
        let mut cursor = std::io::Cursor::new(blob);
        self.machine.apply_state(&mut cursor)?;
        if let Some(uaelib) = self.bus_mut().uaelib.as_mut() {
            uaelib.set_file_authority(uaelib_file_authority);
        }
        self.retired_instructions = pos;
        self.reset_realtime_quantum();
        self.reset_live_audio_after_timeline_jump();
        self.reanchor_realtime_clock();
        Ok(())
    }

    /// Enter or leave the run-ahead burst phase. While in the phase, the
    /// per-frame pacing sleep inside `step_real` is suppressed; the caller
    /// paces once per burst against the anchor frame's end time instead
    /// (`pace_runahead_burst`).
    pub fn set_runahead_phase(&mut self, on: bool) {
        self.runahead_phase = on;
    }

    pub fn runahead_phase(&self) -> bool {
        self.runahead_phase
    }

    /// Mark subsequent emulation as speculative. The machine still executes
    /// normally, but output that cannot be rewound is withheld until the same
    /// guest time is executed as the next committed anchor.
    pub fn set_runahead_speculative(&mut self, on: bool) {
        self.runahead_speculative = on;
        let bus = self.bus_mut();
        bus.set_live_audio_discard(on);
        bus.paula.set_speculative_host_quiet(on);
        if let Some(uaelib) = bus.uaelib.as_mut() {
            uaelib.set_speculative_host_quiet(on);
        }
    }

    /// Serialize the machine at a run-ahead anchor. Same-process bincode
    /// like the reverse-debug ring (no framing). The anchor falls inside a
    /// field: a field step ends in the slice that crossed the boundary, and
    /// one the guest holds open ends anywhere. This is the rollback form
    /// netplay uses, which keeps the renderer's capture of that field so it
    /// is still presentable after [`Self::runahead_restore`].
    pub fn runahead_snapshot(&self) -> Result<Vec<u8>> {
        self.sized_snapshot(|machine, buf| machine.write_rollback_state(buf))
    }

    /// Advance one run-ahead frame, the committed anchor or a speculative
    /// one: to the next hardware field boundary. [`Self::step_frame`]
    /// retires a desktop CPU-budget quantum, shorter than a PAL or NTSC
    /// field, so a burst built from quanta would neither commit one field
    /// per refresh nor look the configured number of fields ahead, and
    /// could end without completing a field to present. Stepping and
    /// bookkeeping are the quantum's; pacing stays with the burst
    /// (`pace_runahead_burst`).
    ///
    /// Returns whether the field ended. The guest can hold the beam back
    /// with VHPOSW/VPOSW writes, so a field is not guaranteed to end; the
    /// step gives up after [`RUNAHEAD_FRAME_LIMIT_CCK`] colour clocks rather
    /// than spin on the window thread.
    pub fn step_runahead_frame(&mut self) -> Result<bool> {
        let busy_started = Instant::now();
        self.stats.started_at.get_or_insert(busy_started);
        let frame = self.bus().emulated_frames();
        let start_cck = self.bus().emulated_cck();
        let mut cpu_idle = false;
        // A whole field leaves no partial quantum for the next `step_frame`.
        self.reset_realtime_quantum();
        self.begin_wait_quantum();
        let skipping = self.wait_skip_active();
        while self.bus().emulated_frames() == frame
            && !self.machine.ui_debug_stop_pending()
            && self.bus().emulated_cck() - start_cck < RUNAHEAD_FRAME_LIMIT_CCK
        {
            if skipping {
                self.run_one_step_skipping(&mut cpu_idle, INSTRUCTIONS_PER_REALTIME_SLICE)?;
            } else {
                self.run_one_step(&mut cpu_idle, INSTRUCTIONS_PER_REALTIME_SLICE)?;
            }
        }
        self.end_wait_loop();
        self.stats.busy += busy_started.elapsed();
        self.finish_window_step()?;
        Ok(self.bus().emulated_frames() != frame)
    }

    /// Capture a same-process rollback checkpoint, including CPU pipeline state.
    /// Valid only for this build; never accept checkpoints from a remote peer.
    pub fn netplay_snapshot(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.machine.write_rollback_state(&mut bytes)?;
        Ok(bytes)
    }

    /// Restore a local checkpoint from [`Self::netplay_snapshot`], preserving
    /// live host resources and output preferences (volume, channel mode,
    /// stereo width, filter override) and resetting the real-time stepping
    /// quantum.
    pub fn netplay_restore(&mut self, blob: &[u8]) -> Result<()> {
        self.machine
            .apply_rollback_state(&mut std::io::Cursor::new(blob))?;
        self.reset_realtime_quantum();
        Ok(())
    }

    /// Restore an anchor snapshot produced by [`Self::runahead_snapshot`].
    /// Like a netplay rollback, the field in progress at the anchor keeps
    /// its render capture and stays presentable; a save-state load would
    /// clear that capture and block the field. Unlike
    /// [`Self::restore_blob`] this deliberately does NOT
    /// reset the live audio stream or re-anchor real-time pacing: the
    /// audible timeline continues uninterrupted across the rewind, and the
    /// pacing coordinate keeps marching forward while emulated time
    /// oscillates within the burst. Host-side Paula settings survive as
    /// usual.
    pub fn runahead_restore(&mut self, blob: &[u8]) -> Result<()> {
        let uaelib_file_authority = self
            .bus()
            .uaelib
            .as_ref()
            .and_then(crate::uaelib::UaeLib::file_authority);
        let mut cursor = std::io::Cursor::new(blob);
        self.machine.apply_rollback_state(&mut cursor)?;
        if let Some(uaelib) = self.bus_mut().uaelib.as_mut() {
            uaelib.set_file_authority(uaelib_file_authority);
        }
        self.reset_realtime_quantum();
        Ok(())
    }

    /// Pace a completed run-ahead burst. `anchor_end_seconds` is the
    /// emulated time at the end of the iteration's anchor (first) frame:
    /// presented frames advance one per iteration, so wall-clock budget per
    /// iteration is one frame period even though the burst retired more.
    /// No-op when unpaced (warp/headless).
    pub fn pace_runahead_burst(&mut self, anchor_end_seconds: f64) {
        if !self.paces_realtime() {
            return;
        }
        self.pace_to_emulated_target(anchor_end_seconds);
    }

    /// Capture a snapshot into the ring if one is due at the current frame.
    fn tt_capture_if_due(&mut self) -> Result<()> {
        let frame = self.bus().emulated_frames();
        let due = match self.tt_ring.as_ref() {
            Some(ring) => ring.capture_due(frame),
            None => return Ok(()),
        };
        if !due {
            return Ok(());
        }
        self.tt_capture_now()
    }

    /// Snapshot the machine into the reverse-debug ring at the current
    /// position, regardless of the capture interval. A debugger takes one
    /// at a stop the user will step back from, so the replay starts
    /// there rather than at an older frame boundary: host-side state a
    /// snapshot cannot roll back (a directory mount's file handles, a
    /// hard-disk image) may have changed since, and a replay from before
    /// that traffic diverges. No-op unless reverse mode is armed.
    pub fn debug_time_travel_anchor_now(&mut self) -> Result<()> {
        if self.tt_ring.is_none() {
            return Ok(());
        }
        self.tt_capture_now()
    }

    fn tt_capture_now(&mut self) -> Result<()> {
        let frame = self.bus().emulated_frames();
        let pos = self.retired_instructions;
        let cck = self.bus().emulated_cck();
        let blob = self.snapshot_blob()?;
        if let Some(ring) = self.tt_ring.as_mut() {
            ring.push(crate::timetravel::Snapshot {
                pos,
                frame,
                cck,
                blob,
            });
        }
        // Drop input-log entries older than the oldest retained snapshot: they
        // can never be replayed again.
        if let Some(oldest) = self.tt_ring.as_ref().and_then(|r| r.oldest_pos()) {
            if let Some(log) = self.tt_input.as_mut() {
                log.prune_before(oldest);
            }
        }
        Ok(())
    }

    /// Replay forward from the current state up to instruction position
    /// `target_pos`, single-stepping faithfully (the same `run_one_step` the
    /// forward run uses). Stops early if the CPU deadlocks (halted with no
    /// pending wake-up) or the safety step cap is hit.
    fn tt_replay_to(&mut self, target_pos: u64) -> Result<()> {
        // Re-apply any input recorded at the anchor position before stepping.
        self.tt_apply_due_input(self.retired_instructions);
        let mut cpu_idle = false;
        let mut guard: u64 = 0;
        while self.retired_instructions < target_pos {
            let prev = self.retired_instructions;
            self.run_one_step(&mut cpu_idle, INSTRUCTIONS_PER_SLICE)?;
            self.tt_apply_due_input(self.retired_instructions);
            // No forward progress and not merely idling toward a wake-up means
            // a permanent halt; bail rather than spin forever.
            if self.retired_instructions == prev && !cpu_idle {
                break;
            }
            guard += 1;
            if guard > TT_REPLAY_STEP_CAP {
                log::warn!(
                    "reverse-debug replay hit the {TT_REPLAY_STEP_CAP}-step cap before reaching pos {target_pos}"
                );
                break;
            }
        }
        Ok(())
    }

    /// Reconstruct the machine exactly at instruction position `target_pos`
    /// by restoring the nearest earlier snapshot and replaying forward. The
    /// ring is left intact (reverse ops never capture).
    pub fn tt_restore_to(
        &mut self,
        target_pos: u64,
    ) -> Result<crate::timetravel::ReverseOutcome<()>> {
        use crate::timetravel::ReverseOutcome;
        let anchor = match self
            .tt_ring
            .as_ref()
            .and_then(|r| r.nearest_at_or_before(target_pos))
        {
            Some(s) => (s.pos, s.blob.clone()),
            None => return Ok(ReverseOutcome::BeyondHistory),
        };
        self.restore_blob(&anchor.1, anchor.0)?;
        self.tt_begin_replay_input(anchor.0);
        self.tt_replay_to(target_pos)?;
        self.tt_discard_after(target_pos);
        Ok(ReverseOutcome::Found(()))
    }

    /// Forget the reverse history recorded after `pos`. Repositioning the
    /// machine there abandons the timeline that followed: those snapshots
    /// describe a future that will not happen again once new input arrives,
    /// and leaving them in the ring would let one be picked as an anchor as
    /// soon as the position counter climbs past it a second time.
    fn tt_discard_after(&mut self, pos: u64) {
        if let Some(ring) = self.tt_ring.as_mut() {
            ring.truncate_after(pos);
        }
        if let Some(log) = self.tt_input.as_mut() {
            log.prune_after(pos);
        }
    }

    /// Rewind to the newest capture point strictly earlier than the current
    /// position -- the user-facing "rewind one step", as distinct from the
    /// debugger's instruction- and frame-exact reverse steps. It lands on a
    /// snapshot rather than an arbitrary boundary, so it costs one restore and
    /// no replay, and one step covers `rewind_interval_frames` of emulated
    /// time. `BeyondHistory` means nothing earlier is retained.
    pub fn tt_rewind_step(&mut self) -> Result<crate::timetravel::ReverseOutcome<u64>> {
        use crate::timetravel::ReverseOutcome;
        let target = match self
            .tt_ring
            .as_ref()
            .and_then(|r| r.nearest_before(self.retired_instructions))
        {
            Some(s) => s.pos,
            None => return Ok(ReverseOutcome::BeyondHistory),
        };
        Ok(match self.tt_restore_to(target)? {
            ReverseOutcome::Found(()) => ReverseOutcome::Found(self.retired_instructions),
            ReverseOutcome::NotFound => ReverseOutcome::NotFound,
            ReverseOutcome::BeyondHistory => ReverseOutcome::BeyondHistory,
        })
    }

    /// Emulated seconds of rewind history behind the current position. `None`
    /// unless the ring is armed and holds at least one snapshot.
    pub fn rewind_history_seconds(&self) -> Option<f64> {
        let oldest = self.tt_ring.as_ref()?.oldest_cck()?;
        let span = self.bus().emulated_cck().saturating_sub(oldest);
        Some(span as f64 / f64::from(crate::chipset::paula::PAULA_CLOCK_HZ))
    }

    /// Step backward `n` instructions. On success the machine is left exactly
    /// at the new (earlier) position, returned in `Found`.
    pub fn tt_reverse_step(&mut self, n: u64) -> Result<crate::timetravel::ReverseOutcome<u64>> {
        use crate::timetravel::ReverseOutcome;
        // Nothing retired yet, so nothing to step back over: restoring the
        // snapshot at this very position would report a step that did not
        // move the machine.
        if n != 0 && self.retired_instructions == 0 {
            return Ok(ReverseOutcome::BeyondHistory);
        }
        let target = self.retired_instructions.saturating_sub(n);
        Ok(match self.tt_restore_to(target)? {
            ReverseOutcome::Found(()) => ReverseOutcome::Found(self.retired_instructions),
            ReverseOutcome::NotFound => ReverseOutcome::NotFound,
            ReverseOutcome::BeyondHistory => ReverseOutcome::BeyondHistory,
        })
    }

    /// Step backward to the first instruction boundary in the previous
    /// emulated video frame. The target is the Agnus frame counter crossing,
    /// not a host scheduler quantum.
    pub fn tt_reverse_frame(&mut self) -> Result<crate::timetravel::ReverseOutcome<u64>> {
        use crate::timetravel::ReverseOutcome;
        let current_frame = self.bus().emulated_frames();
        let Some(target_frame) = current_frame.checked_sub(1) else {
            return Ok(ReverseOutcome::NotFound);
        };
        let saved_pos = self.retired_instructions;
        let saved_blob = self.snapshot_blob()?;
        let mut interval_end = self.retired_instructions;
        let outcome = loop {
            let anchor = match self
                .tt_ring
                .as_ref()
                .and_then(|r| r.nearest_before(interval_end))
            {
                Some(s) => (s.pos, s.frame, s.blob.clone()),
                None => break ReverseOutcome::BeyondHistory,
            };
            let anchor_is_oldest =
                self.tt_ring.as_ref().and_then(|r| r.oldest_pos()) == Some(anchor.0);
            self.restore_blob(&anchor.2, anchor.0)?;
            self.tt_begin_replay_input(anchor.0);
            if target_frame == 0 && anchor.0 == 0 && anchor.1 == 0 {
                break ReverseOutcome::Found(0);
            }
            if anchor.1 < target_frame {
                if let Some(pos) = self.tt_scan_frame_start(target_frame, interval_end)? {
                    self.tt_restore_to(pos)?;
                    break ReverseOutcome::Found(pos);
                }
            }
            if anchor_is_oldest {
                break ReverseOutcome::BeyondHistory;
            }
            interval_end = anchor.0;
        };
        if !matches!(outcome, ReverseOutcome::Found(_)) {
            self.restore_blob(&saved_blob, saved_pos)?;
        }
        Ok(outcome)
    }

    /// Run backward to the previous interactive breakpoint hit: the latest
    /// instruction boundary strictly before the current position whose PC is
    /// an armed breakpoint. On `Found` the machine is left parked there.
    /// `NotFound` means no breakpoints are set or none fired in retained
    /// history that starts at power-on; `BeyondHistory` means an earlier hit
    /// may exist before the oldest snapshot. (Watch-based reverse-continue is
    /// not yet modelled; breakpoints only.)
    pub fn tt_reverse_continue(
        &mut self,
    ) -> Result<crate::timetravel::ReverseOutcome<(u64, String)>> {
        // The full scan honours every armed stop kind: PC breakpoints
        // (addresses; conditions are not replayed), watchpoints, register
        // watches, beam traps, Copper breakpoints, exception catches, and
        // the task catch.
        let breakpoints: Vec<u32> = self
            .machine
            .ui_breaks()
            .breakpoints
            .iter()
            .map(|bp| bp.addr)
            .collect();
        let anything_armed = self.machine.ui_breaks().armed()
            || !self.bus().ui_beam_traps().is_empty()
            || !self.bus().ui_copper_breaks().is_empty();
        if !anything_armed && breakpoints.is_empty() {
            return Ok(crate::timetravel::ReverseOutcome::NotFound);
        }
        self.tt_reverse_continue_impl(&breakpoints, true)
    }

    /// Run backward to the previous PC breakpoint in `breakpoints`. This is
    /// the same operation as `tt_reverse_continue`, but takes an explicit
    /// breakpoint list (and scans nothing else) so remote debugger frontends
    /// can keep their protocol breakpoints independent from the in-window
    /// debugger state.
    pub fn tt_reverse_continue_to(
        &mut self,
        breakpoints: &[u32],
    ) -> Result<crate::timetravel::ReverseOutcome<u64>> {
        use crate::timetravel::ReverseOutcome;
        if breakpoints.is_empty() {
            return Ok(ReverseOutcome::NotFound);
        }
        Ok(match self.tt_reverse_continue_impl(breakpoints, false)? {
            ReverseOutcome::Found((pos, _)) => ReverseOutcome::Found(pos),
            ReverseOutcome::NotFound => ReverseOutcome::NotFound,
            ReverseOutcome::BeyondHistory => ReverseOutcome::BeyondHistory,
        })
    }

    fn tt_reverse_continue_impl(
        &mut self,
        breakpoints: &[u32],
        full: bool,
    ) -> Result<crate::timetravel::ReverseOutcome<(u64, String)>> {
        use crate::timetravel::ReverseOutcome;
        let mut interval_end = self.retired_instructions;
        loop {
            let anchor = match self
                .tt_ring
                .as_ref()
                .and_then(|r| r.nearest_before(interval_end))
            {
                Some(s) => (s.pos, s.blob.clone()),
                None => return Ok(ReverseOutcome::BeyondHistory),
            };
            let anchor_is_oldest =
                self.tt_ring.as_ref().and_then(|r| r.oldest_pos()) == Some(anchor.0);
            self.restore_blob(&anchor.1, anchor.0)?;
            self.tt_begin_replay_input(anchor.0);
            if let Some(found) = self.tt_scan_stop(breakpoints, interval_end, full)? {
                let (pos, reason) = found;
                self.tt_restore_to(pos)?;
                // The final forward replay to `pos` re-fires checks along
                // the way; the landing position's story is `reason`, so
                // drop the stray pending stop.
                let _ = self.machine.take_ui_debug_stop();
                return Ok(ReverseOutcome::Found((pos, reason)));
            }
            if anchor_is_oldest {
                return Ok(if anchor.0 == 0 {
                    ReverseOutcome::NotFound
                } else {
                    ReverseOutcome::BeyondHistory
                });
            }
            interval_end = anchor.0;
        }
    }

    /// Replay the just-restored interval up to `end_pos`, returning the latest
    /// boundary (strictly before `end_pos`) where a stop condition held: a PC
    /// breakpoint ("about to execute", like the forward run), or -- when
    /// `full` -- any interactive stop the forward machinery reports
    /// (watchpoints, register watches, beam traps, Copper breakpoints,
    /// catches). The restore that began this interval re-baselined the
    /// watch compare values, so hits mean "changed during replay".
    fn tt_scan_stop(
        &mut self,
        breakpoints: &[u32],
        end_pos: u64,
        full: bool,
    ) -> Result<Option<(u64, String)>> {
        // A0-A23 on the 24-bit models, the full 32 bits on 020+, so a
        // breakpoint in RAM above the 24-bit space is not aliased onto a
        // different PC during replay.
        let pc_mask = self.machine.ui_addr_mask();
        let is_bp = |pc: u32| breakpoints.contains(&(pc & pc_mask));
        // Drain any stop left over from an earlier replay segment.
        let _ = self.machine.take_ui_debug_stop();
        self.tt_apply_due_input(self.retired_instructions);
        let mut best: Option<(u64, String)> = None;
        if self.retired_instructions < end_pos && is_bp(self.machine.pc()) {
            best = Some((
                self.retired_instructions,
                format!("Breakpoint at ${:06X}", self.machine.pc() & pc_mask),
            ));
        }
        let mut cpu_idle = false;
        let mut guard: u64 = 0;
        while self.retired_instructions < end_pos {
            let before = self.retired_instructions;
            self.run_one_step(&mut cpu_idle, INSTRUCTIONS_PER_SLICE)?;
            self.tt_apply_due_input(self.retired_instructions);
            if full {
                if let Some(stop) = self.machine.take_ui_debug_stop() {
                    if self.retired_instructions < end_pos {
                        best = Some((self.retired_instructions, stop.describe()));
                    }
                }
            }
            if self.retired_instructions < end_pos && is_bp(self.machine.pc()) {
                best = Some((
                    self.retired_instructions,
                    format!("Breakpoint at ${:06X}", self.machine.pc() & pc_mask),
                ));
            }
            if self.retired_instructions == before && !cpu_idle {
                break;
            }
            guard += 1;
            if guard > TT_REPLAY_STEP_CAP {
                break;
            }
        }
        let _ = self.machine.take_ui_debug_stop();
        Ok(best)
    }

    /// Replay the just-restored interval up to `end_pos`, returning the first
    /// instruction boundary whose Agnus frame counter has reached
    /// `target_frame`.
    fn tt_scan_frame_start(&mut self, target_frame: u64, end_pos: u64) -> Result<Option<u64>> {
        self.tt_apply_due_input(self.retired_instructions);
        if self.machine.bus().emulated_frames() >= target_frame {
            return Ok(Some(self.retired_instructions));
        }
        let mut cpu_idle = false;
        let mut guard: u64 = 0;
        while self.retired_instructions < end_pos {
            let before = self.retired_instructions;
            self.run_one_step(&mut cpu_idle, INSTRUCTIONS_PER_SLICE)?;
            self.tt_apply_due_input(self.retired_instructions);
            if self.machine.bus().emulated_frames() >= target_frame {
                return Ok(Some(self.retired_instructions));
            }
            if self.retired_instructions == before && !cpu_idle {
                break;
            }
            guard += 1;
            if guard > TT_REPLAY_STEP_CAP {
                break;
            }
        }
        Ok(None)
    }

    /// Find the last instruction before position `before_pos` that changed the
    /// word at `addr`. Walks snapshot intervals backward, replaying each with
    /// a watch on `addr`, until a change is found or retained history runs
    /// out. On `Found` the machine is repositioned exactly at the writing
    /// instruction so the caller can inspect it.
    pub fn tt_last_writer(
        &mut self,
        addr: u32,
        before_pos: u64,
    ) -> Result<crate::timetravel::ReverseOutcome<crate::timetravel::WriteRecord>> {
        use crate::timetravel::ReverseOutcome;
        let addr = addr & self.machine.ui_addr_mask();
        let mut interval_end = before_pos;
        loop {
            let anchor = match self
                .tt_ring
                .as_ref()
                .and_then(|r| r.nearest_before(interval_end))
            {
                Some(s) => (s.pos, s.blob.clone()),
                None => return Ok(ReverseOutcome::BeyondHistory),
            };
            let anchor_is_oldest =
                self.tt_ring.as_ref().and_then(|r| r.oldest_pos()) == Some(anchor.0);
            self.restore_blob(&anchor.1, anchor.0)?;
            self.tt_begin_replay_input(anchor.0);
            if let Some(rec) = self.tt_scan_writes(addr, interval_end)? {
                // Leave the machine parked on the writing instruction.
                self.tt_restore_to(rec.pos)?;
                return Ok(ReverseOutcome::Found(rec));
            }
            // Nothing in this interval; step one interval further back.
            if anchor_is_oldest {
                // We scanned the oldest retained interval. If it starts at
                // power-on the answer is a definitive "never written";
                // otherwise an earlier write may exist beyond history.
                return Ok(if anchor.0 == 0 {
                    ReverseOutcome::NotFound
                } else {
                    ReverseOutcome::BeyondHistory
                });
            }
            interval_end = anchor.0;
        }
    }

    /// Replay from the current (just-restored) state to `end_pos`, returning
    /// the last change to the word at `addr` seen along the way. The writer
    /// PC is the previous-instruction PC, matching the forward
    /// `COPPERLINE_DBG_WATCH` attribution.
    fn tt_scan_writes(
        &mut self,
        addr: u32,
        end_pos: u64,
    ) -> Result<Option<crate::timetravel::WriteRecord>> {
        // Apply any input recorded at the anchor before observing writes.
        self.tt_apply_due_input(self.retired_instructions);
        let mut last: Option<crate::timetravel::WriteRecord> = None;
        let mut prev = self.machine.bus().peek_word_any(addr);
        let mut cpu_idle = false;
        let mut guard: u64 = 0;
        while self.retired_instructions < end_pos {
            let before = self.retired_instructions;
            self.run_one_step(&mut cpu_idle, INSTRUCTIONS_PER_SLICE)?;
            self.tt_apply_due_input(self.retired_instructions);
            let cur = self.machine.bus().peek_word_any(addr);
            if cur != prev {
                last = Some(crate::timetravel::WriteRecord {
                    addr,
                    old: prev,
                    new: cur,
                    pc: self.machine.ppc(),
                    pos: self.retired_instructions,
                    cck: self.machine.bus().emulated_cck(),
                    frame: self.machine.bus().emulated_frames(),
                });
                prev = cur;
            }
            if self.retired_instructions == before && !cpu_idle {
                break;
            }
            guard += 1;
            if guard > TT_REPLAY_STEP_CAP {
                break;
            }
        }
        Ok(last)
    }

    /// Arm a one-shot "last writer" reverse watchpoint on `addr`, evaluated at
    /// `target_secs` of emulated time (or at run end via
    /// `tt_finalize_reverse_watch` when `None`). Requires the ring to be armed.
    pub fn arm_reverse_watch(&mut self, addr: u32, target_secs: Option<f64>) {
        self.tt_rwatch = Some(ReverseWatch {
            addr,
            target_secs,
            fired: false,
        });
    }

    fn tt_poll_reverse_watch(&mut self) -> Result<()> {
        let due = match self.tt_rwatch.as_ref() {
            Some(rw) if !rw.fired => match rw.target_secs {
                Some(t) => self.bus().emulated_seconds() >= t,
                None => false, // run-end target: see tt_finalize_reverse_watch
            },
            _ => false,
        };
        if due {
            self.tt_fire_reverse_watch()?;
        }
        Ok(())
    }

    /// Evaluate a pending reverse watchpoint now (used at run end for an
    /// untargeted `COPPERLINE_DBG_RWATCH`, and as a safety net if the target
    /// time was never reached). Idempotent.
    pub fn tt_finalize_reverse_watch(&mut self) -> Result<()> {
        self.tt_fire_reverse_watch()
    }

    /// Run the reverse "last writer" query for the armed watchpoint and report
    /// it, preserving the live forward state across the (state-mutating)
    /// query so the run continues unaffected. The retained history is not
    /// preserved: parking on the writing instruction discards the snapshots
    /// after it, so the ring restarts from the next capture. This is a
    /// one-shot diagnostic, so that costs the run nothing.
    fn tt_fire_reverse_watch(&mut self) -> Result<()> {
        use crate::timetravel::ReverseOutcome;
        let addr = match self.tt_rwatch.as_ref() {
            Some(rw) if !rw.fired => rw.addr,
            _ => return Ok(()),
        };
        if let Some(rw) = self.tt_rwatch.as_mut() {
            rw.fired = true;
        }
        let pos_now = self.retired_instructions;
        // Snapshot the live state, run the backward query, then restore so the
        // forward run resumes exactly where it left off.
        let saved = self.snapshot_blob()?;
        let outcome = self.tt_last_writer(addr, pos_now)?;
        match outcome {
            ReverseOutcome::Found(rec) => log::info!(
                "DBG RWATCH last writer of ${:06X}: {:04X}->{:04X} by pc={:#010X} pos={} f={} cck={}",
                rec.addr,
                rec.old,
                rec.new,
                rec.pc,
                rec.pos,
                rec.frame,
                rec.cck,
            ),
            ReverseOutcome::NotFound => {
                log::info!("DBG RWATCH ${addr:06X}: no write to it found in recorded history")
            }
            ReverseOutcome::BeyondHistory => log::warn!(
                "DBG RWATCH ${addr:06X}: the last write predates retained snapshots; \
                 raise COPPERLINE_DBG_RR_BUDGET_MB or lower COPPERLINE_DBG_RR_INTERVAL"
            ),
        }
        self.restore_blob(&saved, pos_now)?;
        Ok(())
    }

    /// Whether presentation is paced to wall-clock time (false = warp).
    pub fn paced(&self) -> bool {
        self.paced
    }

    /// Enable/disable wall-clock pacing (the UI's warp-speed toggle).
    /// Re-enabling re-anchors the pacing clock so the emulator does not
    /// sprint to catch up the time spent in warp.
    pub fn set_paced(&mut self, paced: bool) {
        // A physical drive's platter turns in wall-clock time and cannot be
        // hurried, so a bridged machine stays paced whatever asks otherwise --
        // warp, the benchmark runner, the GDB stub, the control server. Left
        // unthrottled the guest outruns the drive: the motor is spun up and
        // down faster than it can reach speed, and tracks are stepped past
        // before the drive has captured them. Enforced here rather than at
        // each caller so no future runner can quietly opt out of it.
        #[cfg(feature = "fluxbridge")]
        if !paced && self.bus().floppy.has_bridged_drive() {
            return;
        }
        if self.paced == paced {
            return;
        }
        self.paced = paced;
        if let Some(governor) = self.fastest.as_ref() {
            let factor = governor.factor_for_pacing(paced);
            self.machine.set_jit_speed_factor(factor);
        }
        if paced {
            self.reanchor_realtime_clock();
        }
    }

    /// Hold wall-clock pacing on underneath warp, or let it go again.
    ///
    /// Warp runs emulated time far ahead of the wall clock, so a key or
    /// mouse button the operator holds for a tenth of a second is held for
    /// seconds of emulated time: input.device starts repeating the key, and
    /// two clicks land too far apart to be a double-click. While the window
    /// sees a hand on the machine it engages this, and the pacer keeps
    /// emulated time level with the wall clock until it is released. Warp
    /// itself stays engaged (`paced` is untouched), and the emulated result
    /// is identical either way. Engaging re-anchors the pacing clock, as
    /// leaving warp does, so the pacer does not wait out the time warp ran
    /// ahead.
    pub fn set_warp_input_yield(&mut self, on: bool) {
        if self.warp_input_yield == on {
            return;
        }
        self.warp_input_yield = on;
        if on && !self.paced {
            self.reanchor_realtime_clock();
        }
    }

    /// Whether warp is currently yielding to wall-clock pacing for the
    /// operator's input (see [`Self::set_warp_input_yield`]).
    pub fn warp_input_yield(&self) -> bool {
        self.warp_input_yield
    }

    /// Whether the pacer holds emulated time to the wall clock: outside
    /// warp, or while warp yields to the operator's input.
    fn paces_realtime(&self) -> bool {
        self.paced || self.warp_input_yield
    }

    pub fn reset_stats(&mut self) {
        self.stats = EmuStats::default();
        self.bus_mut().reset_profile_stats();
    }

    /// The always-on performance counters (see [`PerfCounters`]). Cleared,
    /// like the rest of the stats, by a guest reset.
    pub fn perf_counters(&self) -> PerfCounters {
        PerfCounters {
            busy: self.stats.busy,
            pacer_slips: self.stats.pacer_slips,
            jit_mhz: self.jit_effective_mhz(),
        }
    }

    /// Execute exactly `count` CPU instructions (interactive debugger
    /// single-step). The cycle-exact core advances the chipset in lockstep,
    /// so device state stays consistent; no wall-clock pacing is applied.
    ///
    /// A CPU halted in STOP retires nothing under a single-instruction
    /// slice: the 68000 is waiting for an interrupt, and only device time
    /// can bring one. Such a step falls back to the real-time loop's idle
    /// fast-forward, exactly as the run-to / step-over / step-out helpers
    /// do, until one instruction has run -- the first of the interrupt
    /// handler, which is where control actually goes next.
    pub fn debug_step_instructions(&mut self, count: usize) -> Result<()> {
        for _ in 0..count {
            let retired = self.retired_instructions();
            self.execute_cpu_slice(1)?;
            self.machine.refresh_irq_line();
            if self.retired_instructions() == retired && self.machine.stopped() {
                self.debug_step_stopped_to_wakeup(retired)?;
            }
        }
        Ok(())
    }

    /// Advance a CPU sitting in STOP until one instruction retires: the
    /// interrupt arrives, the exception is taken, and the step ends on the
    /// handler's first instruction having run.
    ///
    /// The retired instruction, not the exit from STOP, is what ends this:
    /// an idle fast-forward slice can carry the wake-up and the first
    /// handler instruction together, while a single-instruction slice
    /// takes the exception on its own, and a step means the same thing
    /// either way.
    ///
    /// Bounded in emulated time by [`DEBUG_STOP_WAKEUP_FRAMES`]: a CPU
    /// stopped with its interrupts masked (or with nothing enabled in
    /// INTENA) never wakes, and a step must still return, so the machine
    /// is left stopped where it is -- which is what the hardware is doing.
    fn debug_step_stopped_to_wakeup(&mut self, retired_before: u64) -> Result<()> {
        let deadline = self
            .bus()
            .emulated_frames()
            .saturating_add(DEBUG_STOP_WAKEUP_FRAMES);
        while self.retired_instructions() == retired_before {
            if self.bus().emulated_frames() >= deadline {
                break;
            }
            self.debug_step_one_with_idle()?;
            // A breakpoint or watchpoint that the wake-up handler trips
            // ends the step where it hit, as it does on any other run.
            if self.machine.ui_debug_stop_pending() {
                break;
            }
        }
        Ok(())
    }

    /// A debugger's "step one instruction" over the control protocol:
    /// [`Self::debug_step_realtime`], and, when the CPU is parked in STOP
    /// and the slice therefore retired nothing, the bounded run on to the
    /// interrupt that wakes it that [`Self::debug_step_instructions`]
    /// makes. The window's Step and this one then land in the same place.
    pub fn debug_step_realtime_past_stop(&mut self) -> Result<()> {
        let retired = self.retired_instructions();
        self.debug_step_realtime()?;
        if self.retired_instructions() == retired && self.machine.stopped() {
            self.debug_step_stopped_to_wakeup(retired)?;
        }
        Ok(())
    }

    /// The same for GDB's `stepi`. Only a step asks for this: `continue`
    /// runs the machine through STOP by itself, and a caller advancing a
    /// whole frame one slice at a time (the profiler, a state warm-up)
    /// would overshoot it, so both keep [`Self::debug_step_for_gdb`].
    pub fn debug_step_for_gdb_past_stop(&mut self, cpu_idle: &mut bool) -> Result<()> {
        let retired = self.retired_instructions();
        self.debug_step_for_gdb(cpu_idle)?;
        if self.retired_instructions() == retired && self.machine.stopped() {
            self.debug_step_stopped_to_wakeup(retired)?;
            // The hunt ran slices of its own, so the caller's idle flag
            // now describes the CPU it is handed back: idle only if it is
            // still stopped.
            *cpu_idle = self.machine.stopped();
        }
        Ok(())
    }

    /// Execute one debugger-controlled step using the same STOP/idle handling
    /// as the real-time loop. The caller owns `cpu_idle` across repeated calls
    /// so a CPU halted in STOP can advance devices to the next wake-up event
    /// without spinning on zero-instruction slices.
    pub fn debug_step_for_gdb(&mut self, cpu_idle: &mut bool) -> Result<()> {
        if self.stats.started_at.is_none() {
            self.stats.started_at = Some(crate::timebase::Instant::now());
        }
        let frame_before = self.bus().emulated_frames();
        self.run_one_step(cpu_idle, INSTRUCTIONS_PER_REALTIME_SLICE)?;
        let frame_after = self.bus().emulated_frames();
        if frame_after != frame_before {
            self.stats.frames = self
                .stats
                .frames
                .saturating_add(frame_after.saturating_sub(frame_before));
            self.tt_capture_if_due()?;
            self.tt_poll_reverse_watch()?;
        }
        Ok(())
    }

    /// Execute one control/debug slice as part of the same real-time quantum
    /// used by [`Self::step_frame`]. An exact mid-quantum stop leaves the
    /// unused budget here, so a later resume cannot move hardware events by
    /// changing an otherwise invisible host scheduling boundary.
    pub fn debug_step_realtime(&mut self) -> Result<()> {
        if self.stats.started_at.is_none() {
            self.stats.started_at = Some(crate::timebase::Instant::now());
        }
        let frame_before = self.bus().emulated_frames();
        let mut remaining = self.realtime_quantum_remaining;
        let mut cpu_idle = self.realtime_quantum_cpu_idle;
        if remaining == 0 {
            remaining = self.instruction_budget();
            cpu_idle = false;
        }
        let accounting = self.run_one_precise_step(&mut cpu_idle, remaining)?;
        remaining = remaining.saturating_sub(accounting.budget_debit);
        self.realtime_quantum_remaining = remaining;
        self.realtime_quantum_cpu_idle = remaining != 0 && cpu_idle;
        if remaining == 0 {
            // `stats.frames` counts completed host execution quanta. A
            // fine-grained stop may cross an emulated video frame without
            // completing this quantum; counting that crossing here and the
            // resumed remainder in `step_frame` would make observation alter
            // the reported frame rate.
            self.stats.frames = self.stats.frames.saturating_add(1);
        }

        let frame_after = self.bus().emulated_frames();
        if frame_after != frame_before {
            self.tt_capture_if_due()?;
            self.tt_poll_reverse_watch()?;
        }
        Ok(())
    }

    /// Execute one instruction with the same STOP/idle fast-forward handling as
    /// the real-time loop: a CPU halted in STOP makes no progress under a
    /// single-instruction slice, so advance devices to the next event and let
    /// the wake-up interrupt fire. Shared by the run-to / step-over / step-out
    /// helpers so they all step a STOPped CPU forward instead of spinning.
    fn debug_step_one_with_idle(&mut self) -> Result<()> {
        self.debug_step_realtime()
    }

    /// Run until the CPU reaches `target_pc` (masked to the bus width), up
    /// to `max_instructions`. Returns true when the target was hit.
    pub fn debug_run_to_pc(&mut self, target_pc: u32, max_instructions: usize) -> Result<bool> {
        let pc_mask = self.machine.ui_addr_mask();
        let target = target_pc & pc_mask;
        for _ in 0..max_instructions {
            self.debug_step_one_with_idle()?;
            if self.machine.pc() & pc_mask == target {
                return Ok(true);
            }
            // A breakpoint/watch hit on the way to the target ends the
            // run; the window reports the hit instead of "not reached".
            if self.machine.ui_debug_stop_pending() {
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// Run until the program counter leaves an inclusive address window.
    /// This is the debugger's return-from-ROM primitive.
    pub fn debug_run_until_pc_outside(
        &mut self,
        lo: u32,
        hi: u32,
        max_instructions: usize,
    ) -> Result<bool> {
        let mask = self.machine.ui_addr_mask();
        for _ in 0..max_instructions {
            let pc = self.machine.pc() & mask;
            if !(lo..=hi).contains(&pc) {
                return Ok(true);
            }
            self.debug_step_one_with_idle()?;
            if self.machine.ui_debug_stop_pending() {
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// Run until the Agnus beam reaches (`vpos`, `hpos`) -- `hpos: None`
    /// means the first colour clock of that line -- up to
    /// `max_instructions`. Arms a one-shot beam trap, so the stop lands at
    /// exact beam granularity (including while the CPU sits in STOP); an
    /// unrelated breakpoint/watch hit on the way ends the run with that
    /// stop pending instead. Returns true when a debug stop is pending
    /// (the beam trap or an earlier hit), false when the budget ran out.
    pub fn debug_run_to_beam(
        &mut self,
        vpos: u16,
        hpos: Option<u16>,
        max_instructions: usize,
    ) -> Result<bool> {
        self.bus_mut().ui_arm_beam_trap_once(vpos, hpos);
        for _ in 0..max_instructions {
            self.debug_step_one_with_idle()?;
            if self.machine.ui_debug_stop_pending() {
                return Ok(true);
            }
        }
        // Budget exhausted without reaching the position: disarm the
        // one-shot so it cannot fire out of nowhere later.
        self.bus_mut().ui_disarm_beam_trap_once();
        Ok(false)
    }

    /// Run until the Copper retires one instruction (a MOVE applied or
    /// skipped, a WAIT/SKIP/COPJMP started), up to `max_instructions` CPU
    /// instructions. The machine pauses at the next CPU instruction
    /// boundary after the Copper advances, so the Copper may already be a
    /// fetch further along -- its live PC shows exactly where it got to.
    /// Returns true when the Copper advanced (or an earlier debug stop is
    /// pending), false when the budget ran out (Copper stopped/DMA off).
    pub fn debug_step_copper(&mut self, max_instructions: usize) -> Result<bool> {
        let target = self.bus().copper_instructions_retired().wrapping_add(1);
        for _ in 0..max_instructions {
            self.debug_step_one_with_idle()?;
            if self.bus().copper_instructions_retired() >= target {
                return Ok(true);
            }
            if self.machine.ui_debug_stop_pending() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Step over the instruction at PC. When it is a call that returns to the
    /// following instruction (BSR/JSR/TRAP), run until that return address (or
    /// an earlier breakpoint/watch hit, or the `max_instructions` budget if the
    /// call never returns); otherwise this is a plain single step.
    pub fn debug_step_over(&mut self, max_instructions: usize) -> Result<()> {
        let pc = self.machine.pc();
        let op = self.machine.bus().peek_word_any(pc);
        if !instruction_returns_inline(op) {
            return self.debug_step_instructions(1);
        }
        let cpu_type = self.machine.cpu_type();
        let len = {
            let bus = self.machine.bus();
            crate::disasm::disassemble(|a| bus.peek_word_any(a), pc, cpu_type).1
        };
        self.debug_run_to_pc(pc.wrapping_add(len), max_instructions)?;
        Ok(())
    }

    /// Run until the current subroutine returns to its caller, up to
    /// `max_instructions`. The return is detected by the stack pointer rising
    /// above its value at entry right after a return instruction (RTS/RTR/RTE/
    /// RTD): nested calls and interrupt handlers push below the entry frame and
    /// pop back to it, so only this frame's own return lifts the SP past entry.
    /// An earlier breakpoint/watch hit also ends the run.
    pub fn debug_step_out(&mut self, max_instructions: usize) -> Result<()> {
        let start_sp = self.machine.a(7);
        for _ in 0..max_instructions {
            let op = self.machine.bus().peek_word_any(self.machine.pc());
            let is_return = instruction_is_return(op);
            self.debug_step_one_with_idle()?;
            if is_return && self.machine.a(7) > start_sp {
                return Ok(());
            }
            if self.machine.ui_debug_stop_pending() {
                return Ok(());
            }
        }
        Ok(())
    }

    pub fn step_frame(&mut self) -> Result<()> {
        self.step_frame_with_pc_outside(None).map(|_| ())
    }

    /// Advance to the next hardware video-frame boundary. Frontends whose
    /// caller owns pacing (such as libretro) use this with an unpaced machine;
    /// `step_frame` instead advances a desktop CPU-budget quantum.
    pub fn step_video_frame(&mut self) -> Result<()> {
        self.step_netplay_frame(false)
    }

    /// Advance to the next hardware video frame for netplay. The normal
    /// frontend quantum is a CPU budget and can end within a raster frame;
    /// network inputs need a boundary defined entirely by the guest hardware.
    pub(crate) fn step_netplay_frame(&mut self, replay: bool) -> Result<()> {
        self.real_pacing_budget_mode = RealPacingBudgetMode::M68kCycles;
        self.reset_realtime_quantum();
        self.set_runahead_speculative(replay);
        let started = Instant::now();
        self.stats.started_at.get_or_insert(started);
        let frame = self.bus().emulated_frames();
        let mut idle = false;
        let result = (|| {
            while self.bus().emulated_frames() == frame {
                self.run_one_precise_step(&mut idle, INSTRUCTIONS_PER_REALTIME_SLICE)?;
                if self.machine.ui_debug_stop_pending() {
                    bail!("debugger stopped the netplay machine");
                }
            }
            Ok(())
        })();
        self.set_runahead_speculative(false);
        result?;
        let slept = if self.paces_realtime() && !replay {
            self.sleep_until_realtime_device_time()
        } else {
            Duration::ZERO
        };
        self.stats.busy += started.elapsed().saturating_sub(slept);
        if !replay {
            self.stats.frames += 1;
        }
        Ok(())
    }

    /// Execute one normal window quantum, but stop on the first instruction
    /// boundary outside `lo..=hi`. This retains the same pacing, time-travel,
    /// profiling, and partial-quantum bookkeeping as [`Self::step_frame`].
    pub fn step_frame_until_pc_outside(&mut self, lo: u32, hi: u32) -> Result<bool> {
        self.step_frame_with_pc_outside(Some((lo, hi)))
    }

    fn step_frame_with_pc_outside(&mut self, pc_outside: Option<(u32, u32)>) -> Result<bool> {
        let outside = |machine: &cpu::M68kMachine| {
            pc_outside.is_some_and(|(lo, hi)| {
                let pc = machine.pc() & machine.ui_addr_mask();
                !(lo..=hi).contains(&pc)
            })
        };
        // A run request may already be satisfied when it reaches the window
        // thread. Do not manufacture an execution/statistics quantum for it.
        if outside(&self.machine) {
            return Ok(true);
        }
        if self.stats.started_at.is_none() {
            self.stats.started_at = Some(crate::timebase::Instant::now());
        }
        let reached = self.step_real_until(pc_outside)?;
        self.finish_window_step()?;
        Ok(reached)
    }

    /// Bookkeeping after every window step, a CPU-budget quantum or a
    /// run-ahead field: statistics, reverse-debug capture, and the
    /// committed-frame profile and coverage feeds.
    fn finish_window_step(&mut self) -> Result<()> {
        if !self.runahead_speculative {
            self.stats.frames += 1;
        }
        // Capture a reverse-debug snapshot at this frame boundary when one is
        // due (no-op unless reverse mode is armed). Frame boundaries are the
        // only safe capture points -- mid-frame the renderer capture buffers
        // are inconsistent (see M68kMachine::write_state).
        self.tt_capture_if_due()?;
        // Evaluate a time-targeted reverse watchpoint when its target is
        // reached (no-op unless armed).
        self.tt_poll_reverse_watch()?;
        // Feed a running profile capture from committed frames only.
        #[cfg(feature = "control")]
        if !self.runahead_speculative {
            self.profile_poll()?;
        }
        #[cfg(feature = "dap")]
        if !self.runahead_speculative {
            self.coverage_poll()?;
        }
        if !self.runahead_speculative
            && crate::envcfg::flag("COPPERLINE_DIAG_PCSAMPLE")
            && self.stats.frames.is_multiple_of(50)
        {
            log::info!(
                "pcsample frame={} pc={:#010X} sr={:#06X}",
                self.stats.frames,
                self.machine.pc(),
                self.machine.sr()
            );
        }
        Ok(())
    }

    fn step_real_until(&mut self, pc_outside: Option<(u32, u32)>) -> Result<bool> {
        // Host cost of this frame for the performance overlay: everything
        // in this call except the real-time pacing sleep.
        let busy_started = Instant::now();
        let fastest_baseline = self
            .fastest
            .is_some()
            .then(|| (self.bus().emulated_seconds(), self.retired_instructions));
        let mut remaining = self.realtime_quantum_remaining;
        let mut cpu_idle = self.realtime_quantum_cpu_idle;
        if remaining == 0 {
            remaining = self.instruction_budget();
            cpu_idle = false;
        }
        // Cycle-step while the CPU is actively executing so every chip
        // register write lands at the correct beam position (one
        // instruction per slice, with the chipset advanced for that
        // instruction immediately after it retires). While the CPU is
        // halted in STOP it writes nothing, so fast-forward to the next
        // device event instead of stepping one instruction at a time --
        // then drop straight back to single-instruction stepping so the
        // wake-up interrupt handler, which often performs mid-frame
        // display writes, is cycle-accurate too.
        let mut reached = false;
        // Whatever ran the machine since the last call may have changed it:
        // a wait loop is proven afresh (see `wait_skip.rs`).
        self.begin_wait_quantum();
        // Settled for the whole call: with the skip off (or not supported)
        // `run_one_step_skipping` is `run_one_step`, so skip its tests.
        let skipping = self.wait_skip_active();
        while remaining > 0 {
            let accounting = if pc_outside.is_some() {
                self.run_one_precise_step(&mut cpu_idle, remaining)?
            } else if skipping {
                self.run_one_step_skipping(&mut cpu_idle, remaining)?
            } else {
                self.run_one_step(&mut cpu_idle, remaining)?
            };
            remaining = remaining.saturating_sub(accounting.budget_debit);
            if let Some((lo, hi)) = pc_outside {
                let pc = self.machine.pc() & self.machine.ui_addr_mask();
                if !(lo..=hi).contains(&pc) {
                    reached = true;
                    break;
                }
            }
            // An interactive breakpoint/watch hit ends the frame early;
            // the window surfaces it and pauses. (Checked after the device
            // advance so a hit during an idle fast-forward is seen too.)
            if self.machine.ui_debug_stop_pending() {
                break;
            }
        }
        self.end_wait_loop();
        self.realtime_quantum_remaining = remaining;
        self.realtime_quantum_cpu_idle = remaining != 0 && cpu_idle;
        let baseline_busy = busy_started.elapsed();
        let baseline_retired = self.retired_instructions;
        if pc_outside.is_none()
            && self.fastest.is_some()
            && self.paces_realtime()
            && !self.runahead_phase
            && self.tt_ring.is_none()
            && !self.machine.ui_debug_stop_pending()
        {
            if let Some(started) = self.stats.started_at {
                let emulated_now = self.bus().emulated_seconds();
                let seconds = fastest_baseline.map_or(0.0, |(before, _)| emulated_now - before);
                let target = realtime_device_time_target(
                    started,
                    emulated_now,
                    self.bus().live_audio_output_lead_seconds(),
                );
                if let Some(deadline) = target.and_then(|t| fastest::spare_deadline(t, seconds)) {
                    self.run_spare_cpu_while(|| Instant::now() < deadline)?;
                }
            }
        }
        // Pace presentation to wall-clock only for the interactive window;
        // headless runs advance the deterministic core unthrottled. During a
        // run-ahead burst the sleep is deferred to the burst's anchor target
        // (`pace_runahead_burst`), so speculative frames retire unpaced.
        let slept = if self.paces_realtime() && !self.runahead_phase {
            self.sleep_until_realtime_device_time()
        } else {
            Duration::ZERO
        };
        let busy = busy_started.elapsed().saturating_sub(slept);
        self.stats.busy += busy;
        if let Some((emulated_before, retired_before)) = fastest_baseline {
            self.govern_fastest(
                busy_started,
                baseline_busy,
                emulated_before,
                retired_before,
                baseline_retired.saturating_sub(retired_before),
                pc_outside.is_some(),
            );
        }
        Ok(reached)
    }

    /// The closure is the host deadline in production and a bounded budget
    /// in tests. Each shared-bus access yields to interrupt recognition, then
    /// another burst may run within the same fixed host deadline. Bound their
    /// cumulative chipset advance so polling cannot extend the spare phase.
    fn run_spare_cpu_while(&mut self, mut has_time: impl FnMut() -> bool) -> Result<()> {
        let mut chipset_cck = 0u64;
        while self.machine.jit_batch_path_active()
            && !self.machine.stopped()
            && !self.machine.ui_debug_stop_pending()
            && has_time()
        {
            let run = self.execute_cpu_slice_mode(INSTRUCTIONS_PER_REALTIME_SLICE, true)?;
            self.machine.refresh_irq_line();
            chipset_cck += u64::from(run.bus_advanced_cck);
            if run.actual_instructions == 0
                || run.cpu_stopped
                || self.bus().slice_preempted
                || chipset_cck >= SPARE_CHIPSET_BUDGET_CCK
            {
                break;
            }
        }
        Ok(())
    }

    fn reset_realtime_quantum(&mut self) {
        self.realtime_quantum_remaining = 0;
        self.realtime_quantum_cpu_idle = false;
    }

    /// One iteration of the cycle-stepping loop: pick a slice size (a single
    /// instruction while running, or an idle fast-forward bounded by
    /// `idle_cap` while the CPU is halted in STOP), execute it, advance idle
    /// device time, and recognize interrupts. `cpu_idle` carries the
    /// STOP-state flag across calls. Returns the pacing accounting for the
    /// slice. Shared by `step_real` (budget-driven) and the reverse-debug
    /// replay loop (position-driven), so replay reproduces the forward run
    /// instruction-for-instruction.
    fn run_one_step(
        &mut self,
        cpu_idle: &mut bool,
        idle_cap: usize,
    ) -> Result<RealSliceAccounting> {
        self.run_one_step_mode(cpu_idle, idle_cap, false)
    }

    /// Debugger-controlled stepping must not let the JIT retire a batch past
    /// an exact PC target. STOP-state fast-forwarding remains bounded exactly
    /// as in the ordinary real-time loop.
    fn run_one_precise_step(
        &mut self,
        cpu_idle: &mut bool,
        idle_cap: usize,
    ) -> Result<RealSliceAccounting> {
        self.run_one_step_mode(cpu_idle, idle_cap, true)
    }

    fn run_one_step_mode(
        &mut self,
        cpu_idle: &mut bool,
        idle_cap: usize,
        force_precise: bool,
    ) -> Result<RealSliceAccounting> {
        Ok(self
            .run_one_step_with_slice(cpu_idle, idle_cap, force_precise)?
            .0)
    }

    /// `run_one_step_mode`, also handing back what the CPU slice did.
    fn run_one_step_with_slice(
        &mut self,
        cpu_idle: &mut bool,
        idle_cap: usize,
        force_precise: bool,
    ) -> Result<(RealSliceAccounting, ExecutedSlice)> {
        // A JIT slice runs many instructions, so the one that reaches STOP
        // retired work as well and does not count as idle below, and a new
        // real-time quantum starts with `cpu_idle` clear whatever the CPU is
        // doing. Ask the CPU itself: a fixed slice given to a parked CPU is
        // a nap of that whole slice, past every interrupt due inside it.
        let jit_slice = self.cpu_jit && !force_precise;
        let (chunk, idle_event_cck) = if *cpu_idle || (jit_slice && self.machine.stopped()) {
            self.idle_fast_forward_chunk(idle_cap)
        } else if jit_slice {
            // JIT mode hands the machine a fixed multi-instruction slice;
            // batching (and interrupt recognition) inside it is handled by
            // `step_slice_jit`. A fixed size -- never derived from the
            // caller's budget remainder -- keeps the batch boundaries, and
            // therefore interrupt delivery, identical for every caller that
            // replays the same machine state.
            (INSTRUCTIONS_PER_REALTIME_SLICE, None)
        } else {
            (1, None)
        };
        let run = self.execute_cpu_slice(chunk)?;
        let mut accounting = real_slice_accounting(
            &run,
            chunk,
            self.cpu_cycles_per_instruction,
            self.real_pacing_budget_mode,
        );
        if run.cpu_stopped {
            // A stopped CPU performed no bus activity; advance the chipset
            // and timed devices through the idle period. (A running slice
            // needs nothing here: the cycle-exact core already advanced
            // its full device time through sync/grant as it executed.)
            // The instruction-budget conversion can round a three-CCK
            // event horizon up to four. Preserve the actual device deadline;
            // CPU STOP polling still decides when the interrupt is accepted.
            let idle_cck = bounded_idle_cck(
                accounting.slice_cck.saturating_sub(run.bus_advanced_cck),
                idle_event_cck,
                run.bus_advanced_cck,
            );
            accounting.device_cck = accounting
                .device_cck
                .min(idle_cck.saturating_add(run.bus_advanced_cck));
            accounting.slice_cck = accounting
                .slice_cck
                .min(idle_cck.saturating_add(run.bus_advanced_cck));
            let before = self.bus().emulated_cck();
            self.bus_mut().advance_cpu_idle_devices(idle_cck);
            let elapsed = self.bus().emulated_cck() - before;
            let dma_wait = elapsed
                .saturating_sub(u64::from(idle_cck))
                .min(u64::from(u32::MAX)) as u32;
            accounting.slice_cck = accounting.slice_cck.saturating_add(dma_wait);
            accounting.device_cck = accounting.device_cck.saturating_add(dma_wait);
        }
        // `refresh_irq_line` applies any deferred timed-device color clocks
        // before sampling the interrupt line (see its body), so a device
        // interrupt that came due during the slice is recognized here.
        self.machine.refresh_irq_line();
        self.real_pacing_profile.record_slice(&run, accounting);
        // Only a single-instruction slice that came back stopped tells us the
        // CPU is genuinely idle; never batch on the slice right after a
        // fast-forward, so a wake-up is always stepped. The JIT path runs
        // multi-instruction slices, so there a stopped slice that retired
        // nothing at all is the equivalent evidence -- without it the idle
        // fast-forward (whose nap is bounded to the next device event) never
        // engages and a STOPped guest free-runs past fine-grained device
        // timing in whole-slice blind naps.
        *cpu_idle =
            run.cpu_stopped && (chunk == 1 || (self.cpu_jit && run.actual_instructions == 0));
        Ok((accounting, run))
    }

    /// Largest instruction budget to skip while the CPU is halted in STOP.
    /// Bounded to the next device event that could raise an interrupt (and
    /// to the frame boundary) so the chipset advances only up to that
    /// event -- the CPU then wakes at the correct beam position and the
    /// handler is cycle-stepped from there.
    fn idle_fast_forward_chunk(&self, remaining: usize) -> (usize, Option<u32>) {
        let mut chunk = remaining
            .min(INSTRUCTIONS_PER_SLICE)
            .min(INSTRUCTIONS_PER_REALTIME_SLICE);
        let bus = self.bus();
        // The devices' horizon (`Bus::cpu_event_horizon`, shared with the
        // JIT), then the frame structure: the frame wrap, and the line where
        // the frame's display-start snapshot is taken.
        let event_cck = [
            bus.cpu_event_horizon().cck,
            Some(bus.next_frame_event_cck()),
            bus.next_display_start_event_cck(),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(cck) = event_cck {
            chunk = chunk.min(self.instructions_for_cck(cck).max(1));
        }
        (chunk.max(1), event_cck)
    }

    pub fn report_stats(&self) {
        let elapsed = self
            .stats
            .started_at
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        if elapsed > 0.0 {
            let inst = self.stats.instructions as f64;
            let emulated = self.bus().emulated_seconds();
            log::info!(
                "emu stats: {:.1}s elapsed, {:.1}s emulated ({:.1}%), {} frames ({:.1}/s), {} slices ({:.1}/s), ~{:.2} MIPS",
                elapsed,
                emulated,
                emulated / elapsed * 100.0,
                self.stats.frames,
                self.stats.frames as f64 / elapsed,
                self.stats.slices,
                self.stats.slices as f64 / elapsed,
                inst / elapsed / 1e6,
            );
        }
        if self.wait_skip_instructions() != 0 {
            log::info!(
                "wait-loop skip: {} instructions retired without executing them",
                self.wait_skip_instructions()
            );
        }
        self.bus().dump_video_pipeline_stats("emu stats");
    }

    fn instruction_budget(&mut self) -> usize {
        let (quantum, _target) = realtime_budget(self.cpu_cycles_per_instruction);
        quantum
    }

    fn instructions_for_cck(&self, cck: u32) -> usize {
        instructions_for_cck_value(cck, self.cpu_cycles_per_instruction)
    }

    /// Returns the host time actually slept, so the caller can subtract it
    /// from the frame's busy-time accounting.
    fn sleep_until_realtime_device_time(&mut self) -> Duration {
        let emulated_now = self.bus().emulated_seconds();
        self.pace_to_emulated_target(emulated_now)
    }

    /// Sleep until wall-clock reaches `emulated_now` minus the live-audio
    /// lead. Shared by the per-frame pacer and the run-ahead burst pacer
    /// (which passes an anchor-frame target instead of the current time).
    fn pace_to_emulated_target(&mut self, emulated_now: f64) -> Duration {
        let Some(started_at) = self.stats.started_at else {
            return Duration::ZERO;
        };
        let mut slept = Duration::ZERO;
        let now = Instant::now();
        let live_audio_lead_seconds = self.bus().live_audio_output_lead_seconds();
        let target = realtime_device_time_target(started_at, emulated_now, live_audio_lead_seconds);
        if let Some(wait) = target.and_then(|target| target.checked_duration_since(now)) {
            let sleep_started = Instant::now();
            std::thread::sleep(wait);
            let elapsed = sleep_started.elapsed();
            self.audio_profile.record_sleep(elapsed);
            self.real_pacing_profile.record_sleep(elapsed);
            slept = elapsed;
        } else {
            if let Some(lag) = target.and_then(|target| now.checked_duration_since(target)) {
                if lag > Duration::ZERO {
                    self.real_pacing_profile.record_wall_overrun(lag);
                    // Self-heal against large stalls. When emulated device
                    // time falls behind the wall-clock target by more than a
                    // couple of frames (a paused file dialog, debugger break,
                    // GC or host hitch, or a deferred-insert wall divergence),
                    // chasing the deficit would fast-forward the emulator and
                    // wreck audio/video pacing. Drop the unrecoverable excess
                    // by advancing the pacing anchor forward by the lag, so we
                    // resume pacing from "now" instead of sprinting to catch
                    // up. The overrun telemetry above is still recorded.
                    if lag > realtime_catchup_limit(live_audio_lead_seconds) {
                        self.stats.pacer_slips = self.stats.pacer_slips.saturating_add(1);
                        if let Some(anchor) = self.stats.started_at {
                            self.stats.started_at = Some(anchor + lag);
                        }
                    }
                }
            }
            self.audio_profile.log_if_due();
        }
        let audio_status = self.bus().live_audio_status();
        let cpu_chip_slots = self.bus().cpu_granted_chip_slots();
        let jit_mhz = self.jit_effective_mhz();
        self.real_pacing_profile
            .log_if_due(audio_status, cpu_chip_slots, jit_mhz);
        slept
    }

    fn execute_cpu_slice(&mut self, chunk: usize) -> Result<ExecutedSlice> {
        self.execute_cpu_slice_mode(chunk, false)
    }

    fn execute_cpu_slice_mode(&mut self, chunk: usize, spare: bool) -> Result<ExecutedSlice> {
        let run = if spare {
            self.machine.step_jit_spare_slice(chunk)?
        } else {
            self.machine.step_slice(chunk)?
        };
        self.stats.slices += 1;
        let actual_instructions = run.instructions;
        let actual_cpu_cycles = run.cpu_cycles;
        let actual_cpu_cck = run.cpu_cck;
        // COPPERLINE_DIAG_CCK: compare canonical core cycle count (cpu_cck) vs the
        // actual beam advance (bus_advanced_cck) per slice, to detect cycle-model
        // over/under-timing. Logs instructions too so cck-per-instr is visible.
        if diag_cck_on() && actual_instructions > 0 {
            log::info!(
                "cck f={} instr={} cpu_cck={} bus_cck={} delta={}",
                self.bus().emulated_frames(),
                actual_instructions,
                actual_cpu_cck,
                run.bus_advanced_cck,
                run.bus_advanced_cck as i64 - actual_cpu_cck as i64,
            );
        }
        self.stats.instructions = self
            .stats
            .instructions
            .saturating_add(actual_instructions as u64);
        // Reverse-debug position coordinate. Unlike `stats`, this is never
        // reset by `reset_stats`; it is only rebased by a snapshot restore.
        self.retired_instructions = self
            .retired_instructions
            .saturating_add(actual_instructions as u64);
        if self.bus().overlay_disable_pending {
            self.machine.disable_overlay();
        }
        if self.bus().keyboard_system_reset_pending {
            // The keyboard MCU completed its 500 ms KCLK reset hold
            // (Ctrl+Amiga+Amiga): hard-reset the machine. The reset
            // path restarts the MCU's own power-up flow.
            self.bus_mut().keyboard_system_reset_pending = false;
            log::info!("keyboard KCLK reset (Ctrl+Amiga+Amiga)");
            self.bus_mut().reset_for_keyboard_reset();
            self.machine.reset_after_bus_reset();
            self.stats = EmuStats::default();
        }

        Ok(ExecutedSlice {
            actual_instructions,
            actual_cpu_cycles,
            actual_cpu_cck,
            bus_advanced_cck: run.bus_advanced_cck,
            cpu_stopped: run.stopped,
        })
    }
}

/// Metadata for a successful registered-resource PNG export.
pub struct ResourceExport {
    pub name: String,
    pub kind: &'static str,
    pub width: usize,
    pub height: usize,
    pub note: Option<String>,
}

fn real_slice_accounting(
    run: &ExecutedSlice,
    requested_instructions: usize,
    cpu_cycles_per_instruction: f64,
    budget_mode: RealPacingBudgetMode,
) -> RealSliceAccounting {
    if run.cpu_stopped {
        // A stopped CPU performs no bus activity; the idle period is paced by
        // the requested fast-forward span and advanced post-hoc by step_real.
        // A pure idle single step (no instruction retired) advances one
        // colour clock: a STOPped 68000 samples its IPL pins every bus-cycle
        // period, so the wake-up quantum near a device event is 2 CPU clocks,
        // not a whole instruction's worth of time.
        let device_cck = if run.actual_instructions == 0 && requested_instructions == 1 {
            run.actual_cpu_cck.max(1)
        } else if run.actual_instructions > 0 {
            // A multi-instruction (JIT) slice that ran and then hit STOP:
            // its billed time is the device time. Flooring at the requested
            // span would nap blindly past every device event by the rest of
            // the slice (thousands of instructions), inflating each Wait()'s
            // wake-up latency; the idle period belongs to the NEXT slice,
            // whose fast-forward is bounded to the next device event. The
            // precise path never reaches here (its stopping slice is a
            // single-instruction slice, accounted as running).
            run.actual_cpu_cck
        } else {
            run.actual_cpu_cck.max(cck_for_instructions(
                requested_instructions,
                cpu_cycles_per_instruction,
            ))
        };
        let budget_debit = if run.actual_instructions > 0 {
            run.actual_instructions
        } else {
            requested_instructions.max(1)
        };
        return RealSliceAccounting {
            budget_debit,
            device_cck,
            chip_bus_wait_cck: 0,
            slice_cck: device_cck.max(run.bus_advanced_cck),
        };
    }

    // Cycle-exact core (m68k Part E): the bus time that elapsed during the
    // slice IS the device time -- internal CPU clocks (sync), bus-cycle
    // tails, chip-bus grants and contention waits were all advanced (and
    // timed devices ticked) as they happened. No floor or reconciliation.
    let device_cck = run.bus_advanced_cck;
    let budget_debit = match budget_mode {
        RealPacingBudgetMode::RetiredInstructions => run.actual_instructions.max(1),
        RealPacingBudgetMode::M68kCycles => {
            instructions_for_cck_value(device_cck, cpu_cycles_per_instruction).max(1)
        }
    };
    RealSliceAccounting {
        budget_debit,
        device_cck,
        chip_bus_wait_cck: 0,
        slice_cck: device_cck,
    }
}

fn cck_for_instructions(instructions: usize, cpu_cycles_per_instruction: f64) -> u32 {
    ((instructions as f64 * cpu_cycles_per_instruction / CPU_CYCLES_PER_COLOR_CLOCK).ceil())
        .clamp(0.0, u32::MAX as f64) as u32
}

fn instructions_for_cck_value(cck: u32, cpu_cycles_per_instruction: f64) -> usize {
    ((cck as f64 * CPU_CYCLES_PER_COLOR_CLOCK / cpu_cycles_per_instruction).ceil())
        .clamp(0.0, usize::MAX as f64) as usize
}

fn bounded_idle_cck(bulk_cck: u32, event_cck: Option<u32>, already_advanced_cck: u32) -> u32 {
    event_cck
        // A due event still needs a clock to retire (for example a matched
        // Copper WAIT). A zero horizon must not freeze a stopped CPU forever.
        .map(|deadline| bulk_cck.min(deadline.max(1).saturating_sub(already_advanced_cck)))
        .unwrap_or(bulk_cck)
}

#[cfg(test)]
fn realtime_device_time_wait(
    started_at: Instant,
    now: Instant,
    emulated_seconds: f64,
    live_output_lead_seconds: f64,
) -> Option<Duration> {
    realtime_device_time_target(started_at, emulated_seconds, live_output_lead_seconds)?
        .checked_duration_since(now)
}

fn realtime_device_time_target(
    started_at: Instant,
    emulated_seconds: f64,
    live_output_lead_seconds: f64,
) -> Option<Instant> {
    let target_seconds = (emulated_seconds - live_output_lead_seconds.max(0.0)).max(0.0);
    started_at.checked_add(Duration::from_secs_f64(target_seconds))
}

fn realtime_catchup_limit(live_output_lead_seconds: f64) -> Duration {
    let lead = live_output_lead_seconds.max(0.0);
    if lead.is_finite() {
        MAX_REALTIME_CATCHUP + Duration::from_secs_f64(lead)
    } else {
        MAX_REALTIME_CATCHUP
    }
}

/// Build a fully-configured [`Emulator`] from a validated [`Config`]: the
/// Zorro autoconfig chain, RAM/ROM (and the A1000 bootstrap special case),
/// optional SCSI/IDE/CD controllers, floppy drives, Paula (with the supplied
/// audio sink), and the CPU with its caches and machine descriptor. Shared by
/// the command-line boot path in `main` and the configuration screen's Run
/// button, so a machine built either way is identical. `rom_optional` allows
/// a missing ROM file when a save state will supply the image.
/// Build the serial sink Paula writes SERDAT bytes through, per `[serial]`.
/// `Off` discards, `Stdout` is the historical terminal output, and `Midi`
/// bridges to host MIDI endpoints. `Midi` needs a `--features midi` build, so
/// without it a `midi` config is a clear error rather than a silent no-op.
/// Give every drive the configured WinUAE-format sample set. The set is the
/// user's own files, not part of the machine, so one that is missing or
/// unreadable leaves the synthesized sounds in place and says why rather
/// than failing the build.
fn fit_drive_sample_set(sounds: &mut crate::drive_sounds::DriveSounds, value: &str) {
    match crate::drive_sounds::SampleSet::open(value) {
        Ok(set) => {
            info!("floppy sounds: sample set {:?}", set.name());
            let set = std::sync::Arc::new(set);
            for drive in 0..crate::drive_sounds::NUM_DRIVES {
                sounds
                    .set_drive_voice(drive, crate::drive_sounds::DriveVoice::Sampled(set.clone()));
            }
        }
        Err(e) => warn!("floppy sounds: {e:#}; using the synthesized drive sounds"),
    }
}

fn build_serial_sink(cfg: &Config) -> Result<Box<dyn crate::serial::SerialSink>> {
    use crate::config::SerialMode;
    match cfg.serial.mode {
        SerialMode::Off => Ok(Box::new(crate::serial::NullSerialSink)),
        SerialMode::Stdout => Ok(Box::new(StdoutSink::new())),
        #[cfg(feature = "midi")]
        SerialMode::Midi => {
            // "mt32" names the built-in synth, not a host endpoint, so the
            // host output starts unset and the device is attached below.
            let wants_mt32 = crate::config::midi_out_is_mt32(cfg.serial.midi_out.as_deref());
            let wants_csynth = crate::config::midi_out_is_csynth(cfg.serial.midi_out.as_deref());
            let host_out = (!wants_mt32 && !wants_csynth)
                .then_some(cfg.serial.midi_out.as_deref())
                .flatten();
            // Likewise on the way in: "mt32" is the module's own MIDI OUT,
            // and it only has one while it is also the output. Either way
            // the name is a sentinel, never a host endpoint's, so it does
            // not reach the backend even when the module is not driving it.
            let names_mt32_in = crate::config::midi_out_is_mt32(cfg.serial.midi_in.as_deref());
            let wants_mt32_in = wants_mt32 && names_mt32_in;
            let host_in = (!names_mt32_in)
                .then_some(cfg.serial.midi_in.as_deref())
                .flatten();
            #[allow(unused_mut)]
            let mut sink = crate::midi::MidiSerialSink::open(host_out, host_in)?;
            #[cfg(feature = "mt32")]
            {
                let (control_override, pcm_override) = crate::mt32::rom_overrides();
                sink.set_mt32_roms(crate::mt32::Mt32Roms {
                    control: control_override.or_else(|| cfg.serial.mt32_control_rom.clone()),
                    pcm: pcm_override.or_else(|| cfg.serial.mt32_pcm_rom.clone()),
                });
                if wants_mt32 {
                    sink.set_output_endpoint(Some(crate::config::MIDI_OUT_MT32));
                }
                if wants_mt32_in {
                    sink.set_input_endpoint(Some(crate::config::MIDI_OUT_MT32));
                }
            }
            #[cfg(feature = "coppersynth")]
            {
                sink.set_csynth_options(crate::csynth::CsynthOptions {
                    soundfont: cfg.serial.coppersynth_soundfont.clone(),
                    mt32_mode: cfg.serial.coppersynth_mt32_mode.clone(),
                });
                if wants_csynth {
                    sink.set_output_endpoint(Some(crate::config::MIDI_OUT_CSYNTH));
                }
            }
            #[cfg(not(feature = "coppersynth"))]
            if wants_csynth {
                log::warn!(
                    "[serial] midi_out = \"coppersynth\" needs a build with --features coppersynth; \
                     the MIDI output is unset"
                );
            }
            // Coppersynth has no MIDI OUT jack of its own, so there is
            // nothing to wire back as an input.
            if wants_csynth && crate::config::midi_out_is_csynth(cfg.serial.midi_in.as_deref()) {
                log::warn!(
                    "[serial] midi_in = \"coppersynth\": Coppersynth has no MIDI \
                     output to read back; the MIDI input is unset"
                );
            }
            #[cfg(not(feature = "mt32"))]
            let _ = wants_mt32_in;
            #[cfg(not(feature = "mt32"))]
            if wants_mt32 {
                log::warn!(
                    "[serial] midi_out = \"mt32\" needs a build with --features mt32; \
                     the MIDI output is unset"
                );
            }
            if names_mt32_in && !wants_mt32_in {
                log::warn!(
                    "[serial] midi_in = \"mt32\" needs midi_out = \"mt32\" as well: \
                     the module answers what it is sent, so with nothing going \
                     to it there is nothing to hear back; the MIDI input is unset"
                );
            }
            sink.report_wiring();
            Ok(Box::new(sink))
        }
        #[cfg(not(feature = "midi"))]
        SerialMode::Midi => Err(anyhow!(
            "[serial] mode = \"midi\" needs a build with --features midi"
        )),
        SerialMode::Tcp => Ok(Box::new(crate::serial::TcpSerialSink::listen(
            cfg.serial
                .listen
                .as_deref()
                .unwrap_or(crate::config::SERIAL_TCP_DEFAULT_LISTEN),
        )?)),
        SerialMode::TcpConnect => {
            let addr = cfg.serial.connect.as_deref().ok_or_else(|| {
                anyhow!(
                    "[serial] mode = \"tcp-connect\" needs a remote address: set \
                     [serial] connect = \"host:port\", pass --serial-connect, \
                     or fill in the launcher's I/O Ports > Serial > Connect box"
                )
            })?;
            Ok(Box::new(crate::serial::TcpSerialSink::connect(addr)?))
        }
        #[cfg(unix)]
        SerialMode::Pty => Ok(Box::new(crate::serial::PtySerialSink::open()?)),
        #[cfg(not(unix))]
        SerialMode::Pty => Err(anyhow!(
            "[serial] mode = \"pty\" is only available on Unix hosts"
        )),
        #[cfg(feature = "host-serial")]
        SerialMode::Device => {
            let path = cfg.serial.device.as_deref().ok_or_else(|| {
                anyhow!(
                    "[serial] mode = \"device\" needs a host serial port: set [serial] \
                     device = \"/dev/tty...\" (or \"COMn\"), pass --serial-device, or pick \
                     one in the launcher's I/O Ports > Serial > Port row \
                     (--list-serial-ports names them)"
                )
            })?;
            Ok(Box::new(crate::serial::device::DeviceSerialSink::open(
                path,
            )?))
        }
        #[cfg(not(feature = "host-serial"))]
        SerialMode::Device => Err(anyhow!(
            "[serial] mode = \"device\" needs a build with --features host-serial"
        )),
        SerialMode::Modem => {
            let options = crate::modem::ModemOptions {
                listen: cfg.serial.listen.clone(),
                telnet: cfg.serial.telnet,
                phonebook: cfg.serial.phonebook.clone(),
            };
            match cfg.serial.session.as_deref() {
                Some(path) => Ok(Box::new(crate::modem::ModemSerialSink::new_scripted(
                    path, options,
                )?)),
                None => Ok(Box::new(crate::modem::ModemSerialSink::new_tcp(options)?)),
            }
        }
    }
}

/// Attach every real host disk the config puts on an IDE position, whichever
/// interface the machine has -- Gayle's or the A4000's.
///
/// A configuration outlives the card reader it was written at, so a disk that
/// is not here is a thing to report and carry on from: the machine boots with
/// that slot empty, as it would if the drive had been unplugged. Only a disk
/// that is present is opened, so a missing one never raises the host's
/// permission prompt.
/// The card `[pcmcia]` (or a `[[host_disk]]` on the slot) puts in the
/// socket at power-on. A missing real disk is reported and skipped, as
/// the IDE ports do; a missing image is an error, as `[ide]`'s is.
#[cfg(not(target_arch = "wasm32"))]
fn open_pcmcia_card(cfg: &Config) -> Result<Option<crate::pcmcia::PcmciaCard>> {
    use crate::config::PcmciaCardConfig;
    use crate::pcmcia::{CfCard, PcmciaCard, SramCard};
    match &cfg.pcmcia.card {
        PcmciaCardConfig::Cf { path } => {
            let card = CfCard::open(path)
                .with_context(|| format!("[pcmcia] CF card image {}", path.display()))?;
            return Ok(Some(PcmciaCard::cf(card)));
        }
        PcmciaCardConfig::Sram {
            size,
            path,
            read_only,
        } => {
            let card = SramCard::new(*size, path.as_deref(), *read_only)?;
            return Ok(Some(PcmciaCard::Sram(card)));
        }
        PcmciaCardConfig::None => {}
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(disk) = cfg.host_disks.iter().find(|d| d.attach.is_pcmcia()) {
        match crate::ata::IdeDrive::open_host_disk(
            &disk.device,
            disk.fingerprint.as_deref(),
            disk.identity_confirmed,
            disk.writable,
        ) {
            Ok(drive) => {
                info!(
                    "pcmcia: CF card is host disk {}{}",
                    disk.device,
                    if disk.writable {
                        " (WRITABLE)"
                    } else {
                        " (read-only)"
                    }
                );
                return Ok(Some(PcmciaCard::cf(CfCard::new(drive))));
            }
            Err(error) => warn!(
                "pcmcia: asked for host disk {}, which is not available: {error}",
                disk.device
            ),
        }
    }
    Ok(None)
}

#[cfg(not(target_arch = "wasm32"))]
fn attach_ide_host_disks(cfg: &Config, mut attach: impl FnMut(usize, crate::ata::IdeDrive)) {
    for disk in &cfg.host_disks {
        // SCSI units, lide positions, and the PCMCIA slot are attached
        // elsewhere.
        let slot = match disk.attach {
            crate::config::HostDiskAttach::IdeMaster => 0,
            crate::config::HostDiskAttach::IdeSlave => 1,
            crate::config::HostDiskAttach::LideMaster(_)
            | crate::config::HostDiskAttach::LideSlave(_)
            | crate::config::HostDiskAttach::Scsi(_)
            | crate::config::HostDiskAttach::Pcmcia => continue,
        };
        match crate::ata::IdeDrive::open_host_disk(
            &disk.device,
            disk.fingerprint.as_deref(),
            disk.identity_confirmed,
            disk.writable,
        ) {
            Ok(drive) => {
                attach(slot, drive);
                info!(
                    "ide: {} is host disk {}{}",
                    disk.attach.label(),
                    disk.device,
                    if disk.writable {
                        " (WRITABLE)"
                    } else {
                        " (read-only)"
                    }
                );
            }
            Err(error) => warn!(
                "ide: {} asked for host disk {}, which is not available: {error}",
                disk.attach.label(),
                disk.device
            ),
        }
    }
}

/// Attach every real host disk the config puts on a `[lide]` channel.
///
/// A configuration outlives the disk it names, so one that is not here is
/// reported and skipped: the machine comes up with that position empty, as
/// it would if the drive had been unplugged. Only a disk that is present is
/// opened, so a missing one never raises the host's permission prompt.
#[cfg(not(target_arch = "wasm32"))]
fn attach_lide_host_disks(
    cfg: &Config,
    mut attach: impl FnMut(usize, usize, crate::ata::IdeDrive),
) {
    for disk in &cfg.host_disks {
        let (channel, slot) = match disk.attach {
            crate::config::HostDiskAttach::LideMaster(ch) => (usize::from(ch), 0),
            crate::config::HostDiskAttach::LideSlave(ch) => (usize::from(ch), 1),
            _ => continue,
        };
        match crate::ata::IdeDrive::open_host_disk(
            &disk.device,
            disk.fingerprint.as_deref(),
            disk.identity_confirmed,
            disk.writable,
        ) {
            Ok(drive) => {
                attach(channel, slot, drive);
                info!(
                    "lide: {} is host disk {}{}",
                    disk.attach.label(),
                    disk.device,
                    if disk.writable {
                        " (WRITABLE)"
                    } else {
                        " (read-only)"
                    }
                );
            }
            Err(error) => warn!(
                "lide: {} asked for host disk {}, which is not available: {error}",
                disk.attach.label(),
                disk.device
            ),
        }
    }
}

/// Put every `[[tape]]` drive on its SCSI ID. A cartridge that cannot be
/// opened (a directory that cannot be read) is an error: the configuration
/// asked for a drive with that tape in it.
fn attach_scsi_tapes(
    cfg: &Config,
    mut attach: impl FnMut(usize, crate::scsi::ScsiTarget),
) -> Result<usize> {
    let mut attached = 0;
    for (unit, tape) in cfg.scsi.tapes.iter().enumerate() {
        let Some(tape) = tape else { continue };
        let drive =
            crate::scsi::ScsiTape::open(&tape.path, tape.kind, tape.write_protect, tape.capacity)
                .with_context(|| format!("opening tape {}", tape.path.display()))?;
        info!(
            "scsi: unit {unit} tape drive, {} ({})",
            tape.path.display(),
            drive.describe()
        );
        attach(unit, drive.into());
        attached += 1;
    }
    Ok(attached)
}

/// Attach every real host disk the config puts on a SCSI unit.
///
/// A configuration outlives the disk it names, so one that is not here is
/// reported and skipped: the machine comes up with that unit empty, as it
/// would if the drive had been unplugged. Only a disk that is present is
/// opened, so a missing one never raises the host's permission prompt.
#[cfg(not(target_arch = "wasm32"))]
fn attach_scsi_host_disks(
    cfg: &Config,
    mut attach: impl FnMut(usize, crate::scsi::ScsiTarget),
) -> usize {
    let mut attached = 0;
    for disk in &cfg.host_disks {
        let crate::config::HostDiskAttach::Scsi(unit) = disk.attach else {
            continue;
        };
        let unit = usize::from(unit);
        match crate::scsi::ScsiDisk::open_host_disk(
            &disk.device,
            disk.fingerprint.as_deref(),
            disk.identity_confirmed,
            disk.writable,
        ) {
            Ok(drive) => {
                attach(unit, drive.into());
                attached += 1;
                info!(
                    "scsi: unit {unit} is host disk {}{}",
                    disk.device,
                    if disk.writable {
                        " (WRITABLE)"
                    } else {
                        " (read-only)"
                    }
                );
            }
            Err(error) => warn!(
                "scsi: unit {unit} asked for host disk {}, which is not available: {error}",
                disk.device
            ),
        }
    }
    attached
}

fn open_scsi_target(
    drive: &crate::config::DriveImage,
    unit: usize,
) -> Result<crate::scsi::ScsiTarget> {
    if crate::config::is_cd_image_path(&drive.path) {
        let cd = crate::scsi::ScsiCdRom::open(&drive.path)?;
        info!(
            "scsi: unit {unit} CD-ROM {} ({})",
            drive.path.display(),
            cd.describe()
        );
        Ok(cd.into())
    } else {
        let disk = crate::scsi::ScsiDisk::open(
            &drive.path,
            unit,
            drive.volume_name.as_deref(),
            drive.boot_pri,
            drive.filesystem,
        )?;
        info!("scsi: unit {unit} {}", drive.path.display());
        Ok(disk.into())
    }
}

/// Open an `[ide]`/`[lide]` drive slot: a CD image attaches as ATAPI, exactly
/// as `open_scsi_target` attaches one as a SCSI CD-ROM.
fn open_ide_target(
    path: &std::path::Path,
    unit: usize,
    volume_name: Option<&str>,
    boot_pri: i8,
    filesystem: crate::diskimage::FileSystem,
) -> Result<crate::ata::AtaDevice> {
    if crate::config::is_cd_image_path(path) {
        let cd = crate::ata::AtapiDrive::open(path)?;
        Ok(cd.into())
    } else {
        let disk = crate::ata::IdeDrive::open(path, unit, volume_name, boot_pri, filesystem)?;
        Ok(disk.into())
    }
}

/// Give the drive in an `[ide]`/`[lide]` slot the period mechanics its
/// `timing` asks for (`None`, an instant drive, by default).
fn timed_ata(
    device: impl Into<crate::ata::AtaDevice>,
    cfg: &Config,
    slot: crate::config::DriveSlot,
) -> crate::ata::AtaDevice {
    let device = device
        .into()
        .with_mechanics(|total| cfg.drive_mechanics(slot, total));
    if let crate::ata::AtaDevice::Disk(drive) = &device {
        if let Some(mechanics) = drive.mechanics() {
            info!("{slot:?}: timed as {}", mechanics.label());
        }
    }
    device
}

/// Give the disk on a SCSI unit the period mechanics its `timing` asks for.
fn timed_scsi(
    target: impl Into<crate::scsi::ScsiTarget>,
    cfg: &Config,
    unit: usize,
) -> crate::scsi::ScsiTarget {
    let slot = crate::config::DriveSlot::Scsi(unit);
    let target = target
        .into()
        .with_mechanics(|total| cfg.drive_mechanics(slot, total));
    if let Some(mechanics) = target.mechanics() {
        info!("{slot:?}: timed as {}", mechanics.label());
    }
    target
}

/// Open every drive the config bridges to real hardware.
///
/// Failing to open one is fatal rather than a warning: a bay configured as a
/// real drive has no image to fall back on, so carrying on would silently boot
/// a machine with an empty drive where the user asked for their disk.
#[cfg(feature = "fluxbridge")]
pub(crate) fn attach_floppy_bridges(floppy: &mut FloppyController, cfg: &Config) -> Result<()> {
    use crate::config::{BridgeCable, BridgeDensity, BridgeReadMode};
    use crate::fluxbridge::{
        self, Bridge, BridgeConfig, BridgeDensityMode, BridgeMode, DriveSelection,
    };

    for (idx, bridge_cfg) in cfg.floppy.bridges.iter().enumerate() {
        let Some(bridge_cfg) = bridge_cfg else {
            continue;
        };
        // The bridge is compiled into this binary, so it cannot be missing --
        // the link would have failed. This is a failsafe against a build with
        // every FluxBridge driver feature turned off, which would leave the
        // library linked in but offering nothing.
        if fluxbridge::drivers().is_empty() {
            anyhow::bail!(
                "floppy.df{idx} asks for a physical drive, but this build of Copperline \
                 compiled no FluxBridge drivers in"
            );
        }
        // Resolve the driver by the library's own token, so the config does
        // not depend on enumeration order or on name spellings kept in step
        // by hand.
        let driver =
            fluxbridge::driver_named(bridge_cfg.driver.match_token()).ok_or_else(|| {
                anyhow!(
                    "floppy.df{idx}: this build of Copperline has no {} driver",
                    bridge_cfg.driver.label()
                )
            })?;
        let open = BridgeConfig {
            driver: driver.index,
            mode: match bridge_cfg.mode {
                BridgeReadMode::Compatible => BridgeMode::Compatible,
                BridgeReadMode::Normal => BridgeMode::Normal,
                BridgeReadMode::Stalling => BridgeMode::Stalling,
            },
            density: match bridge_cfg.density {
                BridgeDensity::Auto => BridgeDensityMode::Auto,
                BridgeDensity::Dd => BridgeDensityMode::DdOnly,
                BridgeDensity::Hd => BridgeDensityMode::HdOnly,
            },
            drive: match bridge_cfg.cable {
                BridgeCable::DriveA => DriveSelection::DriveA,
                BridgeCable::DriveB => DriveSelection::DriveB,
                BridgeCable::Shugart0 => DriveSelection::Drive0,
                BridgeCable::Shugart1 => DriveSelection::Drive1,
                BridgeCable::Shugart2 => DriveSelection::Drive2,
                BridgeCable::Shugart3 => DriveSelection::Drive3,
            },
            port: bridge_cfg.port.clone(),
        };
        let bridge = Bridge::open(&open)
            .map_err(|e| anyhow!("floppy.df{idx}: could not open the physical drive: {e}"))?;
        // Name the port as well as the interface: with auto-detect on, the
        // library does not report back which one it took, so say so from the
        // ports it can see -- unambiguous when there is only one, and honest
        // rather than guessing when there is not.
        let port = match bridge_cfg.port.as_deref() {
            Some(port) => port.to_string(),
            None => {
                let seen = fluxbridge::com_ports();
                match seen.len() {
                    1 => format!("{} (auto-detected)", seen[0]),
                    _ => "auto-detected".to_string(),
                }
            }
        };
        let drive_type = match bridge.drive_type() {
            fluxbridge::DriveType::Dd35 => "3.5\" DD",
            fluxbridge::DriveType::Dd35Hd => "3.5\" HD",
            fluxbridge::DriveType::Sd525 => "5.25\" SD",
        };
        log::info!(
            "floppy.df{idx} physical drive attached: {} on {port}, {drive_type} drive, FluxBridge v{}",
            bridge_cfg.driver.label(),
            fluxbridge::version(),
        );
        // Whether there is anything in it is the next thing anyone wants to
        // know, and unlike an image nobody told us either way.
        if bridge.disk_in_drive() {
            log::info!("floppy.df{idx} disk in the physical drive");
        } else {
            log::info!("floppy.df{idx} no disk in the physical drive");
        }
        if bridge_cfg.write_protected {
            log::info!(
                "floppy.df{idx} write-protected by the configuration; \
                 set write_protected = false to write to the disk"
            );
        }
        floppy.attach_bridge(idx, bridge, bridge_cfg.write_protected, bridge_cfg.speed)?;
    }
    Ok(())
}

pub fn build_machine(
    cfg: &Config,
    audio: Box<dyn AudioSink>,
    paced: bool,
    rom_optional: bool,
) -> Result<Emulator> {
    build_machine_inner(cfg, audio, paced, rom_optional, cfg.netplay_storage)
}

/// Build a cold machine whose hard-drive writes belong only to this session.
/// Callers validate the config and supply local, staged media paths.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn build_netplay_machine(
    cfg: &Config,
    audio: Box<dyn AudioSink>,
    paced: bool,
) -> Result<Emulator> {
    build_machine_inner(cfg, audio, paced, false, true)
}

fn build_machine_inner(
    cfg: &Config,
    audio: Box<dyn AudioSink>,
    paced: bool,
    rom_optional: bool,
    netplay: bool,
) -> Result<Emulator> {
    cfg.validate_buster_boards()?;
    let open_disk = |path: &std::path::Path,
                     name: &str,
                     bus: &'static str,
                     volume: Option<&str>,
                     priority: i8,
                     filesystem: crate::diskimage::FileSystem| {
        if netplay {
            let mut disk = crate::harddrive::HardDriveImage::open_session(
                path, name, bus, volume, priority, filesystem,
            )?;
            disk.set_session_read_only(cfg.netplay_read_only.iter().any(|p| p == path));
            Ok(disk)
        } else {
            crate::harddrive::HardDriveImage::open(path, name, bus, volume, priority, filesystem)
        }
    };
    let open_ide_target = |path: &std::path::Path,
                           unit: usize,
                           volume: Option<&str>,
                           priority: i8,
                           filesystem: crate::diskimage::FileSystem| {
        if netplay {
            anyhow::ensure!(
                !crate::config::is_cd_image_path(path),
                "netplay cannot use ATAPI CD images"
            );
            let disk = open_disk(
                path,
                &format!("DH{unit}"),
                "ide",
                volume,
                priority,
                filesystem,
            )?;
            Ok(crate::ata::AtaDevice::from(
                crate::ata::IdeDrive::from_disk(disk),
            ))
        } else {
            open_ide_target(path, unit, volume, priority, filesystem)
        }
    };
    let open_scsi_target = |drive: &crate::config::DriveImage, unit| {
        if netplay {
            anyhow::ensure!(
                !crate::config::is_cd_image_path(&drive.path),
                "netplay cannot use SCSI CD images"
            );
            let disk = open_disk(
                &drive.path,
                &format!("DH{unit}"),
                "scsi",
                drive.volume_name.as_deref(),
                drive.boot_pri,
                drive.filesystem,
            )?;
            Ok(crate::scsi::ScsiTarget::from(
                crate::scsi::ScsiDisk::from_disk(disk),
            ))
        } else {
            open_scsi_target(drive, unit)
        }
    };
    let mut zorro = cfg.build_zorro_chain()?;
    // Functional Zorro-chain boards. Each board's autoconfig identity goes on
    // the chain (mapping its window to a device slot) while the device object
    // is attached to the bus after it is built; the slot index ties them.
    let mut devices: Vec<crate::zorro_device::BoardDevice> = Vec::new();
    // The CD32 FMV cartridge must be first in the chain: its production ROM
    // and driver expect expansion.library's first 1 MiB Zorro II placement,
    // $200000.  Prepending keeps that physical address even when the config
    // also names fast RAM or other expansion boards.
    #[cfg(feature = "cd32-fmv")]
    if let Some(rom_path) = &cfg.fmv_rom_path {
        let slot = devices.len();
        let rom = if rom_optional && !rom_path.is_file() {
            info!(
                "--load-state: CD32 FMV ROM {} is unavailable; building with a \
                 placeholder the save state will replace",
                rom_path.display()
            );
            vec![0u8; crate::cd32_fmv::ROM_BYTES]
        } else {
            std::fs::read(rom_path)
                .with_context(|| format!("reading CD32 FMV ROM {}", rom_path.display()))?
        };
        let board = crate::cd32_fmv::Cd32Fmv::new(rom)?;
        zorro.prepend_board(crate::zorro::BoardSpec::cd32_fmv(slot))?;
        info!(
            "cd32-fmv: Full Motion Video cartridge first on the Zorro chain \
             (slot {slot}), ROM {}",
            rom_path.display()
        );
        devices.push(crate::zorro_device::BoardDevice::Cd32Fmv(Box::new(board)));
    }
    #[cfg(not(feature = "cd32-fmv"))]
    if cfg.fmv_rom_path.is_some() {
        anyhow::bail!("fmv = true / fmv_rom need a build with the cd32-fmv feature");
    }
    // The A3000's motherboard SCSI is not a Zorro board: its drives are fitted
    // to the Super DMAC further down, once the bus exists.
    if cfg.scsi.enabled() && cfg.scsi.controller.is_zorro_board() {
        use crate::config::ScsiController;
        let rom_path = cfg.scsi.rom.as_ref().expect("config validated [scsi] rom");
        let slot = devices.len();
        // The controller picks the board; the drive plumbing is identical.
        let device = match cfg.scsi.controller {
            ScsiController::A3000 => unreachable!("not a Zorro board"),
            ScsiController::A2091 => {
                let rom = crate::a2091::A2091::load_rom(rom_path, cfg.scsi.rom_odd.as_deref())?;
                let mut board = crate::a2091::A2091::new(rom)?;
                for (unit, drive) in cfg.scsi.units.iter().enumerate() {
                    let Some(drive) = drive else { continue };
                    board.attach_drive(unit, timed_scsi(open_scsi_target(drive, unit)?, cfg, unit));
                }
                #[cfg(not(target_arch = "wasm32"))]
                attach_scsi_host_disks(cfg, |unit, target| {
                    board.attach_drive(unit, timed_scsi(target, cfg, unit))
                });
                attach_scsi_tapes(cfg, |unit, target| board.attach_drive(unit, target))?;
                zorro.add_board(crate::zorro::BoardSpec::a2091(slot))?;
                info!(
                    "scsi: A2091 controller on the Zorro chain (slot {slot}), ROM {}",
                    rom_path.display()
                );
                crate::zorro_device::BoardDevice::A2091(board)
            }
            ScsiController::A4091 => {
                // A save state carries the board's ROM image (a4091::A4091.rom
                // is serialized), so an unavailable ROM here -- a missing file,
                // or the still-unresolved <bundled-a4091> sentinel when the
                // bundled ROM was not found -- is fine in --load-state mode:
                // build with a placeholder the state replaces, as the main ROM
                // does above.
                let rom = if rom_optional && !rom_path.is_file() {
                    info!(
                        "--load-state: A4091 ROM {} is unavailable; building with \
                         a placeholder the save state will replace",
                        rom_path.display()
                    );
                    vec![0u8; 0x1_0000]
                } else {
                    crate::a4091::A4091::load_rom(rom_path)?
                };
                let mut board = crate::a4091::A4091::new(rom)?;
                for (unit, drive) in cfg.scsi.units.iter().enumerate() {
                    let Some(drive) = drive else { continue };
                    board.attach_drive(unit, timed_scsi(open_scsi_target(drive, unit)?, cfg, unit));
                }
                #[cfg(not(target_arch = "wasm32"))]
                attach_scsi_host_disks(cfg, |unit, target| {
                    board.attach_drive(unit, timed_scsi(target, cfg, unit))
                });
                attach_scsi_tapes(cfg, |unit, target| board.attach_drive(unit, target))?;
                zorro.add_board(crate::zorro::BoardSpec::a4091(slot))?;
                info!(
                    "scsi: A4091 controller on the Zorro chain (slot {slot}), ROM {}",
                    rom_path.display()
                );
                crate::zorro_device::BoardDevice::A4091(board)
            }
        };
        devices.push(device);
    }
    // A lide.device-compatible Zorro II IDE board (`[lide]`): RIPPLE, RIDE,
    // or AT-Bus 2008. Drives may be hard disks or ATAPI CD-ROMs; a fitted
    // board with no rom named defaults to the bundled ROM for its
    // personality (resolve_bundled_rom), and rom = "" is a legal
    // hardware-only mode.
    if cfg.lide.enabled() {
        let slot = devices.len();
        let has_rom = cfg.lide.rom.is_some();
        let mut flash = Vec::new();
        if let Some(rom_path) = &cfg.lide.rom {
            // Same --load-state placeholder handling as the A4091: the flash
            // is serialized into save states, so a ROM that is temporarily
            // unavailable while resuming is fine -- the state replaces it.
            if rom_optional && !rom_path.is_file() {
                info!(
                    "--load-state: lide ROM {} is unavailable; building with \
                     a placeholder the save state will replace",
                    rom_path.display()
                );
            } else {
                flash = crate::ide_zorro::IdeZorro::load_rom(rom_path)?;
                if let Some(bank2_path) = &cfg.lide.rom_bank2 {
                    flash.extend(crate::ide_zorro::IdeZorro::load_rom(bank2_path)?);
                }
            }
        }
        let mut board = crate::ide_zorro::IdeZorro::new(cfg.lide.board, flash)?;
        let channels = cfg.lide.board.channels();
        for (idx, drive) in cfg.lide.drives.iter().enumerate() {
            let Some(drive) = drive else { continue };
            let (ch, unit) = (idx / 2, idx % 2);
            if ch >= channels {
                continue; // config validation already rejects this; defensive only
            }
            // `unit` (master/slave, 0/1) is channel-relative and must stay
            // that way for the attach slot below, but a bare-partition
            // hardfile's synthesized RDB names its DOS device from this same
            // argument (`open_ide_target` -> `IdeDrive::open`) -- reusing
            // `unit` there would give every channel's master DH0 and every
            // channel's slave DH1, colliding across channels on RIPPLE's two
            // channels. `idx` (the flat 0..4 slot index) is unique per drive
            // regardless of channel, so it -- not `unit` -- is what goes into
            // the name.
            let target = open_ide_target(
                &drive.path,
                idx,
                drive.volume_name.as_deref(),
                drive.boot_pri,
                drive.filesystem,
            )?;
            board.attach_drive(
                ch,
                unit,
                timed_ata(target, cfg, crate::config::DriveSlot::Lide(idx)),
            );
        }
        #[cfg(not(target_arch = "wasm32"))]
        attach_lide_host_disks(cfg, |ch, unit, drive| {
            if ch >= channels {
                return; // config validation already rejects this; defensive only
            }
            let slot = crate::config::DriveSlot::Lide(ch * 2 + unit);
            board.attach_drive(ch, unit, timed_ata(drive, cfg, slot));
        });
        zorro.add_board(crate::zorro::BoardSpec::lide(cfg.lide.board, slot, has_rom))?;
        info!(
            "lide: {} controller on the Zorro chain (slot {slot}){}",
            cfg.lide.board.name(),
            cfg.lide
                .rom
                .as_ref()
                .map(|p| format!(", ROM {}", p.display()))
                .unwrap_or_default()
        );
        devices.push(crate::zorro_device::BoardDevice::IdeZorro(board));
    }
    // copperhf.device virtual hardfile controller (`[copperhf]`): up to
    // seven units, each opened exactly like an `[ide]`/`[scsi]` unit (same
    // `DriveImage` shape, same `DH{unit}` naming convention) so a bare
    // hardfile boots identically regardless of which controller it is
    // attached to. Failing to open a configured unit's image is fatal, not
    // a warning, matching the IDE/SCSI attach blocks above: a unit named in
    // the config has no image to fall back on.
    if cfg.copperhf.enabled() {
        let slot = devices.len();
        let mut board = crate::copperhf::CopperhfBoard::new();
        for (unit, drive) in cfg.copperhf.units.iter().enumerate() {
            let Some(drive) = drive else { continue };
            let disk = open_disk(
                &drive.path,
                &format!("DH{unit}"),
                "copperhf",
                drive.volume_name.as_deref(),
                drive.boot_pri,
                drive.filesystem,
            )?;
            board.attach_unit(unit, disk);
        }
        zorro.add_board(crate::zorro::BoardSpec::copperhf(slot))?;
        info!("copperhf: virtual hardfile controller on the Zorro chain (slot {slot})");
        devices.push(crate::zorro_device::BoardDevice::Copperhf(board));
    }
    // SF2000 accelerator Zorro II SD card controller (`[sf2000sd]`): a
    // single SPI-mode SD card, hard disks only like `[copperhf]` (no
    // ATAPI/SCSI-CDROM command set behind it).
    if cfg.sf2000sd.enabled() {
        let slot = devices.len();
        let has_rom = cfg.sf2000sd.rom.is_some();
        let mut rom = Vec::new();
        if let Some(rom_path) = &cfg.sf2000sd.rom {
            // Same --load-state placeholder handling as lide/A4091: the
            // flash is serialized into save states, so a ROM temporarily
            // unavailable while resuming is fine -- the state replaces it.
            if rom_optional && !rom_path.is_file() {
                info!(
                    "--load-state: sf2000sd ROM {} is unavailable; building with \
                     a placeholder the save state will replace",
                    rom_path.display()
                );
            } else {
                rom = crate::sf2000sd::Sf2000Sd::load_rom(rom_path)?;
            }
        }
        let card = match &cfg.sf2000sd.card {
            Some(drive) => {
                let disk = open_disk(
                    &drive.path,
                    "DH0",
                    "sf2000sd",
                    drive.volume_name.as_deref(),
                    drive.boot_pri,
                    drive.filesystem,
                )?;
                Some(crate::sdcard::SdCard::new(disk))
            }
            None => None,
        };
        let board = crate::sf2000sd::Sf2000Sd::new(rom, card)?;
        zorro.add_board(crate::zorro::BoardSpec::sf2000sd(slot, has_rom))?;
        info!(
            "sf2000sd: SD card controller on the Zorro chain (slot {slot}){}",
            cfg.sf2000sd
                .rom
                .as_ref()
                .map(|p| format!(", ROM {}", p.display()))
                .unwrap_or_default()
        );
        devices.push(crate::zorro_device::BoardDevice::Sf2000Sd(board));
    }
    // WASM plugin boards: assign each a device slot, put its autoconfig
    // identity on the chain, and instantiate the module.
    #[cfg(feature = "wasm-boards")]
    for wb in &cfg.wasm_boards {
        let slot = devices.len();
        let mut spec = wb.spec.clone();
        spec.backing = crate::zorro::BoardBacking::Device(slot);
        zorro.add_board(spec)?;
        let board = crate::wasmboard::WasmBoard::from_file(&wb.wasm_path, wb.manifest.clone())?;
        info!(
            "zorro: WASM plugin {:?} on the Zorro chain (slot {slot}), module {}",
            wb.manifest.name,
            wb.wasm_path.display()
        );
        devices.push(crate::zorro_device::BoardDevice::Wasm(board));
    }
    #[cfg(not(feature = "wasm-boards"))]
    if !cfg.wasm_boards.is_empty() {
        anyhow::bail!(
            "[[zorro]] wasm boards and [hostsocket] require a build with the wasm-boards feature"
        );
    }
    // Copperline services board (`[[filesys]]`): the guest-side handler ROM,
    // mount table, and per-unit host register banks in one 64K window; see
    // crate::filesys. The scsi.device cull rides the same DiagPoint, so the
    // board is also fitted (with no mounts) when only that is wanted.
    // The clipboard unit (`[clipboard] share`) rides the same board; the
    // host clipboard only ever reaches the guest through a windowed
    // session's poll or a control-protocol client, so a headless run with
    // the unit fitted stays deterministic (see docs/internals/architecture.md).
    // Every one of these is an explicit request: the board is an autoconfig
    // board a real Amiga does not have, and binding it at boot moves every
    // Exec allocation behind it, so nothing fits it on the guest's behalf
    // (`Config::resolve_clipboard_share`).
    let clipboard = cfg.clipboard_share == Some(true);
    if !cfg.filesys.is_empty() || cfg.rom_scsi_device_disable || clipboard {
        let slot = devices.len();
        zorro.add_board(crate::zorro::BoardSpec::copperline_services(slot))?;
        let mut board =
            crate::filesys::FilesysBoard::new_with_clipboard(cfg.filesys.clone(), clipboard);
        if cfg.rom_scsi_device_disable {
            info!("romtags: the ROM's scsi.device will not be initialised");
            board.set_cull_rom_scsi_device(true);
        }
        info!(
            "filesys: services board on the Zorro chain (slot {slot}), {} mount(s), clipboard {}",
            cfg.filesys.len(),
            if clipboard { "shared" } else { "off" }
        );
        devices.push(crate::zorro_device::BoardDevice::Filesys(board));
    }
    // A2065 Ethernet board (in-tree LANCE NIC): networking is non-deterministic.
    if let Some(net_config) = &cfg.a2065_net {
        let slot = devices.len();
        zorro.add_board(crate::zorro::BoardSpec::a2065(slot))?;
        if matches!(
            net_config,
            crate::net::NetConfig::Nat | crate::net::NetConfig::Bridge { .. }
        ) {
            info!(
                "a2065: Ethernet board on the Zorro chain (slot {slot}), net backend \
                 {net_config:?} -- host networking is non-deterministic, replay/save-state \
                 reproducibility not guaranteed"
            );
        } else {
            info!(
                "a2065: Ethernet board on the Zorro chain (slot {slot}), net backend \
                 {net_config:?}"
            );
        }
        devices.push(crate::zorro_device::BoardDevice::A2065(
            crate::a2065::A2065::new(net_config.clone())?,
        ));
    }
    // Toccata sound board (`[toccata] enabled`): AD1848-based, its output
    // joins the mixer as the "toccata" audio source (see crate::toccata).
    if cfg.toccata {
        let slot = devices.len();
        zorro.add_board(crate::zorro::BoardSpec::toccata(slot))?;
        info!("toccata: AD1848 sound board on the Zorro chain (slot {slot})");
        devices.push(crate::zorro_device::BoardDevice::Toccata(Box::default()));
    }
    // MHI virtual MPEG audio decoder board (`[mhi] enabled`): decodes MP3
    // bitstream descriptors handed over via doorbell, its output joins the
    // mixer as the "mhi" audio source (see crate::mhi and
    // docs/internals/mhi.md).
    #[cfg(feature = "mhi")]
    if cfg.mhi {
        let slot = devices.len();
        zorro.add_board(crate::zorro::BoardSpec::mhi(slot))?;
        info!("mhi: MPEG audio decoder board on the Zorro chain (slot {slot})");
        devices.push(crate::zorro_device::BoardDevice::Mhi(Box::default()));
    }
    #[cfg(not(feature = "mhi"))]
    if cfg.mhi {
        log::warn!("[mhi] enabled = true needs a build with --features mhi; no board is fitted");
    }
    // NewTek Video Flyer (`[video_slot] flyer`): a Zorro II card whose
    // window is its shared SRAM; flyer.library finds it by manufacturer
    // 2191, product 0, and its commands are served in Rust (crate::flyer).
    // Its drives live in the Toaster's host folder, and it shares a
    // ribbon (crate::flyer::link) with the Toaster built below: its
    // channels on inputs 3 and 4, its sound.
    let flyer_link = cfg
        .video_slot_flyer
        .then(crate::flyer::link::FlyerLink::new);
    if cfg.video_slot_flyer {
        let slot = devices.len();
        zorro.add_board(crate::flyer::board_spec(slot))?;
        let media = cfg
            .video_slot_media
            .clone()
            .unwrap_or_else(crate::paths::toaster_files_dir);
        info!("flyer: Video Flyer on the Zorro chain (slot {slot})");
        devices.push(crate::zorro_device::BoardDevice::Flyer(Box::new(
            crate::flyer::Flyer::new(Some(media)).with_link(flyer_link.clone()),
        )));
    }
    // RTG board (`[rtg] card`): the Z3660.card P96 driver drives RTG screens
    // through its register file and framebuffer; see crate::z3660.
    if cfg.rtg == crate::config::RtgCard::Z3660 {
        let slot = devices.len();
        zorro.add_board(crate::zorro::BoardSpec::z3660(slot))?;
        info!("z3660: RTG board on the Zorro chain (slot {slot})");
        devices.push(crate::zorro_device::BoardDevice::Z3660(
            crate::z3660::Z3660::new(),
        ));
    }
    // Village Tronic Picasso II/II+: one physical CL-GD542x device appears as
    // two consecutive Zorro II identities, linear VRAM first and the 64K VGA
    // register window second. Both resolve to the same device slot.
    if matches!(
        cfg.rtg,
        crate::config::RtgCard::Picasso2 | crate::config::RtgCard::Picasso2Plus
    ) {
        let plus = cfg.rtg == crate::config::RtgCard::Picasso2Plus;
        let slot = devices.len();
        let vram_spec = if plus {
            crate::zorro::BoardSpec::picasso2plus_vram(slot, cfg.rtg_vram_bytes)
        } else {
            crate::zorro::BoardSpec::picasso2_vram(slot, cfg.rtg_vram_bytes)
        };
        let regs_spec = if plus {
            crate::zorro::BoardSpec::picasso2plus_regs(slot)
        } else {
            crate::zorro::BoardSpec::picasso2_regs(slot)
        };
        zorro.add_board(vram_spec)?;
        zorro.add_board(regs_spec)?;
        info!(
            "{}: {} RTG board with {} MB VRAM on the Zorro chain (slot {slot})",
            if plus { "picasso2plus" } else { "picasso2" },
            if plus { "CL-GD5428" } else { "CL-GD5426" },
            cfg.rtg_vram_bytes / (1024 * 1024)
        );
        devices.push(crate::zorro_device::BoardDevice::Picasso2(Box::new(
            if plus {
                crate::picasso2::Picasso2::new_plus(cfg.rtg_vram_bytes)
            } else {
                crate::picasso2::Picasso2::new(cfg.rtg_vram_bytes)
            },
        )));
    }
    // Atéo Concepts Graffity [Zorro II]: the same CL-GD5428 core as Picasso
    // II+, wired as a chained VRAM + 128K register aperture pair.
    if cfg.rtg == crate::config::RtgCard::GraffityZ2 {
        let slot = devices.len();
        zorro.add_board(crate::zorro::BoardSpec::graffity_z2_vram(
            slot,
            cfg.rtg_vram_bytes,
        ))?;
        zorro.add_board(crate::zorro::BoardSpec::graffity_z2_regs(slot))?;
        info!(
            "graffityz2: CL-GD5428 RTG board with {} MB VRAM on the Zorro chain (slot {slot})",
            cfg.rtg_vram_bytes / (1024 * 1024)
        );
        devices.push(crate::zorro_device::BoardDevice::GraffityZ2(Box::new(
            crate::graffity::GraffityZ2::new(cfg.rtg_vram_bytes),
        )));
    }
    // Atéo Concepts Graffity [Zorro III]: one 16 MB autoconfig window over
    // the same CL-GD5428 core.
    if cfg.rtg == crate::config::RtgCard::GraffityZ3 {
        let slot = devices.len();
        zorro.add_board(crate::zorro::BoardSpec::graffity_z3(slot))?;
        info!(
            "graffityz3: CL-GD5428 RTG board with {} MB VRAM on the Zorro chain (slot {slot})",
            cfg.rtg_vram_bytes / (1024 * 1024)
        );
        devices.push(crate::zorro_device::BoardDevice::GraffityZ3(Box::new(
            crate::graffity::GraffityZ3::new(cfg.rtg_vram_bytes),
        )));
    }
    // The A1000 has no Kickstart ROM: cfg.rom_path is its 64 KiB bootstrap
    // ROM, and a 256 KiB WCS is allocated for it to load Kickstart into from
    // the Kickstart disk in DF0.
    let mut mem = if cfg.machine == Some(crate::config::MachineModel::A1000) {
        Memory::load_a1000(&cfg.rom_path, cfg.chip_ram_bytes, cfg.slow_ram_bytes, zorro)?
    } else if rom_optional && !cfg.rom_path.is_file() {
        // A save state restores the full ROM image, so a missing or sentinel
        // ROM path (the bundled-AROS placeholder, or a Kickstart the user no
        // longer keeps) is fine: build with a placeholder the state replaces.
        info!(
            "--load-state: ROM {} is unavailable; building with a placeholder \
             ROM that the save state will replace",
            cfg.rom_path.display()
        );
        Memory::placeholder(cfg.chip_ram_bytes, cfg.slow_ram_bytes, zorro)
    } else {
        Memory::load(&cfg.rom_path, cfg.chip_ram_bytes, cfg.slow_ram_bytes, zorro)?
    };
    if cfg.mb_ram_bytes > 0 {
        mem.fit_mb_ram(cfg.mb_ram_bytes);
        info!(
            "ramsey: {}K motherboard fast RAM at {:#010X}-{:#010X}",
            cfg.mb_ram_bytes / 1024,
            mem.mb_ram_base(),
            crate::memory::MB_RAM_TOP - 1
        );
    }
    if cfg.accel_ram_bytes > 0 {
        mem.fit_accel_ram(cfg.accel_ram_bytes);
        info!(
            "cpu slot: {}K accelerator fast RAM at {:#010X}-{:#010X}",
            cfg.accel_ram_bytes / 1024,
            crate::memory::ACCEL_RAM_BASE,
            crate::memory::ACCEL_RAM_BASE + cfg.accel_ram_bytes as u64 - 1
        );
    }
    if let Some(path) = &cfg.extended_rom_path {
        if rom_optional && !path.is_file() {
            // As with the main ROM above, the save state carries the extended
            // ROM image, so a missing file here is not fatal.
            info!(
                "--load-state: extended ROM {} is unavailable; the save state \
                 will supply it",
                path.display()
            );
        } else {
            let image = std::fs::read(path)
                .map_err(|e| anyhow!("reading extended ROM {}: {e}", path.display()))?;
            mem.attach_extended_rom(image)?;
            info!(
                "extended ROM: {} at {:#08X}",
                path.display(),
                mem.extended_rom_base
            );
        }
    }
    // System RAM is physically undefined after power is applied. Zero stays
    // the compatibility default; fixed and deterministic pseudo-random modes
    // help guest developers expose reads made before their own writes. Do this
    // before Bus::new so its first renderer snapshot sees the same bytes as
    // the CPU and DMA engines.
    mem.power_on_reset_with(cfg.ram_init);
    match cfg.ram_init {
        crate::memory::RamInit::Zero => {}
        crate::memory::RamInit::Pattern { word } => {
            info!("memory: fixed cold-start fill, word {word:#06X}");
        }
        crate::memory::RamInit::Random { seed } => {
            info!("memory: deterministic pseudo-random cold-start fill, seed {seed:#018X}");
        }
    }
    let mut cd_image = match &cfg.cd_image_path {
        Some(path) => {
            let image = crate::cdrom::CdImage::load(path)?;
            info!("cd image: {} ({})", path.display(), image.describe());
            Some(image)
        }
        None => None,
    };
    let mut floppy = FloppyController::from_config(&cfg.floppy)?;
    floppy.set_connected_drives(cfg.floppy_connected);
    #[cfg(feature = "fluxbridge")]
    attach_floppy_bridges(&mut floppy, cfg)?;
    let serial = build_serial_sink(cfg)?;
    let mut paula = Paula::new(serial, audio);
    paula
        .drive_sounds_mut()
        .set_enabled(cfg.audio.floppy_sounds);
    paula
        .drive_sounds_mut()
        .set_volume_percent(cfg.audio.floppy_sounds_volume);
    if cfg.audio.floppy_sounds {
        if let Some(value) = &cfg.audio.floppy_sounds_set {
            fit_drive_sample_set(paula.drive_sounds_mut(), value);
        }
    }
    paula.set_mono_output(cfg.audio.channel_mode.is_mono());
    paula.set_stereo_separation(f32::from(cfg.audio.stereo_separation) / 100.0);
    paula.set_led_filter_mode(cfg.audio.filter);
    crate::audio::set_live_lead_ms(cfg.audio.live_lead_ms);
    if cfg.audio.channel_mode.is_mono() && cfg.audio.stereo_separation != 100 {
        log::warn!("[audio] stereo_separation is ignored while channel_mode is mono");
    }
    let mut bus = Bus::new(mem, paula, floppy);
    bus.buster.revision = cfg.buster;
    bus.set_ram_init(cfg.ram_init);
    // The printer attaches here (its byte sink is `Send`). A sampler owns a
    // cpal capture stream that is `!Send` on some hosts, so the frontend builds
    // and attaches it on the main thread from a `SamplerRequest` instead.
    if cfg.parallel.device == crate::config::ParallelDevice::Printer {
        if let Some(path) = &cfg.parallel.printer_output {
            bus.attach_parallel_port(Box::new(crate::parallel::FileParallelPort::create(path)?));
            info!("parallel: capturing Centronics bytes to {}", path.display());
        }
    }
    bus.set_video_standard(cfg.video_standard);
    bus.set_genlock(cfg.genlock);
    if cfg.video_slot == crate::config::VideoSlotCard::Toaster {
        let media = cfg
            .video_slot_media
            .clone()
            .unwrap_or_else(crate::paths::toaster_files_dir);
        let mut card = crate::toaster::Toaster::with_media(Some(media));
        card.set_preview_overlay(cfg.video_slot_preview_overlay);
        if let Some(link) = flyer_link {
            card.set_flyer_link(link);
        }
        bus.attach_video_slot(Box::new(card));
        info!("video slot: Video Toaster 4000 fitted");
    }
    bus.set_chipset_revisions(cfg.agnus_revision, cfg.denise_revision);
    bus.set_rtc_present(cfg.rtc_present);
    bus.set_rtc_chip(cfg.rtc_chip);
    bus.rtc.set_seed(cfg.rtc_seed_unix, cfg.rtc_frozen);
    if let Some(path) = &cfg.battmem_path {
        info!("rtc: battery RAM (battmem) persisted to {}", path.display());
        bus.rtc.set_battmem_path(path.clone());
    }
    if let Some(id) = cfg.gate_array.gayle_id() {
        let mut gayle = crate::gayle::Gayle::new(id);
        if let Some(drive) = &cfg.ide.master {
            info!("ide: master {}", drive.path.display());
            gayle.attach_drive(
                0,
                timed_ata(
                    open_ide_target(
                        &drive.path,
                        0,
                        drive.volume_name.as_deref(),
                        drive.boot_pri,
                        drive.filesystem,
                    )?,
                    cfg,
                    crate::config::DriveSlot::Ide(0),
                ),
            );
        }
        if let Some(drive) = &cfg.ide.slave {
            info!("ide: slave {}", drive.path.display());
            gayle.attach_drive(
                1,
                timed_ata(
                    open_ide_target(
                        &drive.path,
                        1,
                        drive.volume_name.as_deref(),
                        drive.boot_pri,
                        drive.filesystem,
                    )?,
                    cfg,
                    crate::config::DriveSlot::Ide(1),
                ),
            );
        }
        // Real host disks last, so an image in the same slot has already been
        // refused by configuration validation rather than silently replaced.
        #[cfg(not(target_arch = "wasm32"))]
        attach_ide_host_disks(cfg, |slot, drive| {
            gayle.attach_drive(
                slot,
                timed_ata(drive, cfg, crate::config::DriveSlot::Ide(slot)),
            )
        });
        // The PCMCIA common-memory window ($600000-$9FFFFF) is Zorro II
        // space: with more than 4 MiB of fast RAM configured there Gayle's
        // slot decode gives way to the RAM board, as on a real A1200 where
        // an 8 MiB Zorro II expansion kills the slot.
        let shadowed = cfg.pcmcia_slot_shadowed();
        gayle.set_slot_shadowed(shadowed);
        bus.attach_gayle(gayle);
        #[cfg(not(target_arch = "wasm32"))]
        let card = open_pcmcia_card(cfg)?;
        #[cfg(target_arch = "wasm32")]
        let card: Option<crate::pcmcia::PcmciaCard> = None;
        if shadowed {
            if card.is_some() || cfg.host_disks.iter().any(|d| d.attach.is_pcmcia()) {
                warn!(
                    "pcmcia: {} of Zorro II fast RAM covers the slot's common memory window \
                     ($600000-$9FFFFF); the PCMCIA slot is disabled and the card ({}) will not \
                     be seen. Use fast = \"4M\" or less to keep the slot",
                    crate::config::format_size(cfg.fast_ram_bytes),
                    cfg.pcmcia.describe()
                );
            } else {
                info!(
                    "pcmcia: slot disabled ({} of Zorro II fast RAM covers its window)",
                    crate::config::format_size(cfg.fast_ram_bytes)
                );
            }
        }
        if let Some(card) = card {
            info!("pcmcia: {}", card.describe());
            bus.pcmcia_insert(card);
        }
    }
    if cfg.ide_a4000 {
        let mut ide = crate::ide_a4000::IdeA4000::new();
        for (slot, drive) in [(0, &cfg.ide.master), (1, &cfg.ide.slave)] {
            let Some(drive) = drive else { continue };
            let which = if slot == 0 { "master" } else { "slave" };
            info!("ide: {which} {}", drive.path.display());
            ide.attach_drive(
                slot,
                timed_ata(
                    open_ide_target(
                        &drive.path,
                        slot,
                        drive.volume_name.as_deref(),
                        drive.boot_pri,
                        drive.filesystem,
                    )?,
                    cfg,
                    crate::config::DriveSlot::Ide(slot),
                ),
            );
        }
        // The A4000's interface takes a real disk exactly as Gayle's does;
        // configuration accepts one for either, so both must wire it up.
        #[cfg(not(target_arch = "wasm32"))]
        attach_ide_host_disks(cfg, |slot, drive| {
            ide.attach_drive(
                slot,
                timed_ata(drive, cfg, crate::config::DriveSlot::Ide(slot)),
            )
        });
        bus.attach_ide_a4000(ide);
        info!("ide: A4000 motherboard interface at $DD2020");
    }
    if let Some(range) = cfg.log_unmapped.clone() {
        info!(
            "debug: logging unmapped CPU accesses in {:#08X}-{:#08X}",
            range.start(),
            range.end()
        );
        bus.log_unmapped = Some(range);
    }
    if cfg.validate_chipset {
        info!("debug: chipset access validator armed");
        bus.set_chipset_validation(true);
    }
    if cfg.detect_smc {
        info!("debug: self-modifying-code detector armed");
        bus.set_smc_detection(true);
    }
    if cfg.sdmac {
        let mut sdmac = crate::sdmac::Sdmac::new();
        let mut drives = 0;
        if cfg.scsi.controller == crate::config::ScsiController::A3000 {
            for (unit, drive) in cfg.scsi.units.iter().enumerate() {
                let Some(drive) = drive else { continue };
                sdmac.attach_drive(unit, timed_scsi(open_scsi_target(drive, unit)?, cfg, unit));
                drives += 1;
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                drives += attach_scsi_host_disks(cfg, |unit, target| {
                    sdmac.attach_drive(unit, timed_scsi(target, cfg, unit))
                });
            }
            drives += attach_scsi_tapes(cfg, |unit, target| sdmac.attach_drive(unit, target))?;
        }
        bus.attach_sdmac(sdmac);
        match drives {
            0 => info!("sdmac: Super DMAC + WD33C93 at $DD0000 (no drives)"),
            n => info!("sdmac: Super DMAC + WD33C93 at $DD0000, {n} drive(s)"),
        }
    }
    if let Some(revision) = cfg.mem_controller.ramsey_revision() {
        // Seed the control register with the DRAM geometry backing the fitted
        // motherboard RAM (stock geometry when none is fitted), so Kickstart's
        // sizing probe and the diagnostic tools read a description matching
        // the RAM that answers.
        let bank_bytes = revision.bank_bytes_for(cfg.mb_ram_bytes);
        bus.attach_ramsey(crate::ramsey::Ramsey::new(revision, bank_bytes));
    }
    // Gary and Ramsey share one address decode -- Gary owns byte lanes 0-2 of
    // the $DE0000 page and Ramsey lane 3 -- and tools probe Gary to find the
    // Ramsey: xSysInfo gives up on the memory controller if it cannot first
    // identify a Fat Gary. Fitting one without the other identifies as neither.
    if cfg.gate_array.is_fat_gary() {
        // The ROM timing jumpers go with the board, which the Ramsey part
        // tells apart: -04 on the A3000, -07 on the A4000.
        let gary = match cfg.mem_controller.ramsey_revision() {
            Some(crate::ramsey::RamseyRevision::Rev4) => {
                crate::gary::Gary::new().with_rom_jumpers(crate::gary::ROM_JUMPERS_A3000)
            }
            Some(crate::ramsey::RamseyRevision::Rev7) => {
                crate::gary::Gary::new().with_rom_jumpers(crate::gary::ROM_JUMPERS_A4000)
            }
            None => crate::gary::Gary::new(),
        };
        bus.attach_gary(gary);
    }
    // The WinUAE-compatible uaelib trap at $F0FF60 (crate::uaelib). Fitted
    // even when a $F00000 extended ROM hides it: the decode order handles
    // both, and a later ROM reload may take the extended ROM away.
    if cfg.emulation.uaelib {
        let shadowed = !bus.mem.extended_rom.is_empty() && bus.mem.extended_rom_base == 0x00F0_0000;
        let mut uaelib = crate::uaelib::UaeLib::new();
        if cfg.emulation.uaelib_files {
            let root = cfg.run_program_dir.as_ref().and_then(|program_dir| {
                match std::fs::canonicalize(program_dir) {
                    Ok(path) => Some(path),
                    Err(e) => {
                        log::warn!(
                            "uaelib: cannot enable file commands below {}: {e}",
                            program_dir.display()
                        );
                        None
                    }
                }
            });
            match root {
                Some(root) => {
                    let display = root.display().to_string();
                    match uaelib.set_file_root(Some(root)) {
                        Ok(()) => info!("uaelib: debug_load/debug_save enabled below {display}"),
                        Err(e) => {
                            log::warn!("uaelib: cannot enable file commands below {display}: {e}")
                        }
                    }
                }
                None => log::warn!(
                    "[emulation] uaelib_files = true has no --run program directory; \
                     debug_load/debug_save remain disabled"
                ),
            }
        }
        bus.attach_uaelib(uaelib);
        if shadowed {
            info!("uaelib: trap at $F0FF60 fitted but hidden behind the $F00000 extended ROM");
        } else {
            info!(
                "uaelib: WinUAE-compatible trap at $F0FF60 (guest warp toggle, debug log, resources)"
            );
        }
    }
    bus.attach_devices(devices);
    bus.wire_buster()?;
    bus.input.set_port_device(0, cfg.port_devices[0]);
    bus.input.set_port_device(1, cfg.port_devices[1]);
    info!(
        "input: port 1 = {}, port 2 = {}",
        cfg.port_devices[0].label(),
        cfg.port_devices[1].label()
    );
    // The four-player adapter is wiring on the Centronics connector, not a
    // host peripheral: it lives in the deterministic input state.
    let adapter = cfg.parallel.device == crate::config::ParallelDevice::JoystickAdapter;
    bus.input
        .set_parallel_adapter(adapter, cfg.parallel_joysticks);
    if adapter {
        info!(
            "parallel: four-player joystick adapter, port 3 = {}, port 4 = {}",
            bus.input.device(2).label(),
            bus.input.device(3).label()
        );
    }
    if let Some(port) = bus.input.light_pen_port() {
        let wired = bus.light_pen_wired_port();
        if port == wired {
            info!("input: light pen in port {} drives Agnus LP", port + 1);
        } else {
            warn!(
                "input: light pen in port {} but this board wires Agnus LP to port {}'s pin 6 \
                 (port 1 on the A1000, port 2 on later Amigas); the pen's switch works, its \
                 pulses reach nothing",
                port + 1,
                wired + 1
            );
        }
    }
    if cfg.akiko {
        let mut akiko = crate::akiko::Akiko::new();
        if let Some(path) = &cfg.cd32_nvram_path {
            info!("akiko: NVRAM persisted to {}", path.display());
            akiko.set_nvram_path(path.clone());
        }
        if let Some(image) = cd_image.take() {
            akiko.insert_disc(image);
            info!("akiko: CD controller at $B80000, disc mounted");
        } else {
            info!("akiko: CD controller at $B80000, no disc");
        }
        bus.attach_akiko(akiko);
    }
    if cfg.cdtv_cd {
        let mut cdtv = crate::cdtv::CdtvController::new();
        if let Some(path) = &cfg.cdtv_bookmark_path {
            info!("cdtv: bookmark RAM persisted to {}", path.display());
            cdtv.set_bookmark_path(path.clone());
        }
        if let Some(image) = cd_image.take() {
            if cfg.cd_insert_delay_secs > 0.0 {
                cdtv.insert_disc_after(image, cfg.cd_insert_delay_secs);
                info!(
                    "cdtv: DMAC/CD controller attached, disc inserts after {:.1}s",
                    cfg.cd_insert_delay_secs
                );
            } else {
                cdtv.insert_disc(image);
                info!("cdtv: DMAC/CD controller attached, disc mounted");
            }
        } else {
            info!("cdtv: DMAC/CD controller attached, no disc");
        }
        bus.attach_cdtv(cdtv);
    }
    if cd_image.is_some() {
        warn!("cd image configured but this machine has no CD controller; the disc is not mounted");
    }
    // The freezer cartridge (crate::cartridge): its bank at $A10000 and the
    // configuration block describing this machine, written from the boards
    // fitted so far, so it goes on after the IDE interfaces and the CD
    // controllers the block reports.
    if let Some(model) = cfg.cartridge.model {
        let path = cfg.cartridge.rom.as_ref().ok_or_else(|| {
            anyhow::anyhow!("[cartridge] model = \"{}\" needs an image", model.label())
        })?;
        let image = std::fs::read(path)
            .with_context(|| format!("reading cartridge image {}", path.display()))?;
        let cartridge = match model {
            crate::cartridge::CartridgeModel::Hrtmon => crate::cartridge::Cartridge::hrtmon(&image),
            crate::cartridge::CartridgeModel::Demon2 => crate::cartridge::Cartridge::demon2(&image),
        }
        .with_context(|| format!("cartridge image {}", path.display()))?;
        let version = cartridge
            .version()
            .map_or_else(String::new, |(v, r)| format!(" {v}.{r:02}"));
        info!(
            "cartridge: {}{version} at {:#08X}-{:#08X} ({})",
            model.label(),
            cartridge.base(),
            cartridge.base() + cartridge.size() as u32 - 1,
            path.display()
        );
        bus.attach_cartridge(cartridge);
    }
    if let Some(machine) = cfg.machine {
        info!(
            "machine profile: {:?} (gate array {:?}, rtc {})",
            machine,
            cfg.gate_array,
            if cfg.rtc_present {
                cfg.rtc_chip.label()
            } else {
                "none"
            }
        );
    }
    let cpu_clocks_per_cck = crate::config::clocks_per_cck_for_mhz(cfg.cpu_clock_mhz);
    let mut emu = Emulator::new(
        bus,
        cfg.cpu,
        cfg.fpu,
        cfg.cpu_unimplemented,
        cfg.emulation.pacing_budget,
        cpu_clocks_per_cck,
        paced,
    )?;
    // The cache models stay active under JIT: on a real accelerator it is
    // exactly the caches that let chip-RAM-resident code run at CPU speed
    // instead of paying chip-bus arbitration per fetch (SysInfo's
    // Dhrystone on a fast-RAM-less Workbench regressed 3x without them).
    // There is no coherence hazard with the fastmem window: the window is
    // only offered while both cache models are absent (CpuBus::jit_fast_mem),
    // so cached configs simply run every access through the modelled bus.
    emu.set_cache_emulation(cfg.cpu_icache, cfg.cpu_dcache);
    emu.set_cpu_jit(cfg.cpu_jit);
    emu.set_cpu_speed(cfg.cpu_speed);
    emu.set_machine_descriptor(cfg.descriptor());
    Ok(emu)
}

#[cfg(test)]
mod tests {
    use super::{
        cck_for_instructions, cpu_cycles_per_instruction_for_clock, instructions_for_cck_value,
        real_cpu_cycles_per_instruction, real_slice_accounting, realtime_budget,
        realtime_catchup_limit, ExecutedSlice, RealPacingBudgetMode, RealPacingProfile,
        DEFAULT_CPU_CYCLES_PER_INSTRUCTION,
    };
    use crate::audio::AudioRuntimeStatus;

    use crate::config::PacingBudget;
    use std::time::{Duration, Instant};

    /// The A2000 profile as built hardware: the B2000 Rev 6.x board is the
    /// 8372A Agnus with the OCS Denise, 1 MiB of chip RAM and nothing at
    /// $C00000, the OKI clock in the $DC0000 socket, and the A500's Gary --
    /// so no Gayle, Fat Gary or Ramsey claims the chip-register space.
    #[test]
    fn a2000_rev6_board_builds_with_1mb_chip_an_oki_clock_and_a500_gary() {
        use crate::chipset::agnus::AgnusRevision;
        use crate::config::{machine_profile_defaults, MachineModel};

        let cfg = machine_profile_defaults(MachineModel::A2000);
        let mut emu = super::build_machine(&cfg, Box::new(crate::audio::NullSink), false, true)
            .expect("the A2000 builds on the bundled boot ROM");
        assert_eq!(emu.machine_descriptor().machine, Some(MachineModel::A2000));
        // The 8362 Denise has no DENISEID register to answer with $FC.
        assert_ne!(emu.bus_mut().custom_read(0x07C, 2) & 0xFF, 0xFC);
        let bus = emu.bus();
        assert_eq!(bus.mem.chip_ram.len(), 1024 * 1024);
        assert!(bus.mem.slow_ram.is_empty());
        assert!(bus.mem.mb_ram.is_empty());
        assert_eq!(bus.agnus.revision(), AgnusRevision::Ecs8372Rev4);
        assert!(bus.rtc_present());
        assert_eq!(bus.rtc.chip(), crate::rtc::RtcChip::Msm6242);
        assert!(bus.gayle.is_none());
        assert!(bus.gary.is_none());
        assert!(bus.ramsey.is_none());
        // The internal drive, and only it, is on the floppy bus.
        assert!(bus.floppy.drive_connected(0));
        assert!(!bus.floppy.drive_connected(1));
    }

    #[test]
    fn pacing_cost_scales_with_cpu_clock() {
        // Stock 68000 (2 clocks/cck) is the identity. A 7-clocks/cck CPU (an
        // accelerated 030) retires instructions 3.5x faster relative to the
        // chipset, so its per-instruction pacing cost is 3.5x smaller. This is
        // the value a save-state load re-derives when it swaps in a CPU clocked
        // differently from the running config.
        let stock = cpu_cycles_per_instruction_for_clock(2);
        assert_eq!(stock, real_cpu_cycles_per_instruction());
        let accelerated = cpu_cycles_per_instruction_for_clock(7);
        assert!((stock / accelerated - 3.5).abs() < 1e-9);
        // A zero clock is clamped to 1 rather than dividing by zero.
        assert!(cpu_cycles_per_instruction_for_clock(0).is_finite());
    }

    #[test]
    fn default_real_cpu_timing_maps_cycles_to_color_clocks() {
        // Default model: 4 CPU cycles per instruction, 2 CPU cycles per
        // color clock -> two instructions span ceil(2*4/2) = 4 color
        // clocks, and four color clocks map back to two instructions.
        assert_eq!(
            cck_for_instructions(2, DEFAULT_CPU_CYCLES_PER_INSTRUCTION),
            4
        );
        assert_eq!(
            instructions_for_cck_value(4, DEFAULT_CPU_CYCLES_PER_INSTRUCTION),
            2
        );
    }

    #[test]
    fn stopped_real_slice_debits_budget_and_advances_devices() {
        let run = ExecutedSlice {
            actual_instructions: 0,
            actual_cpu_cycles: 0,
            actual_cpu_cck: 0,
            bus_advanced_cck: 0,
            cpu_stopped: true,
        };

        let accounting = real_slice_accounting(
            &run,
            4096,
            DEFAULT_CPU_CYCLES_PER_INSTRUCTION,
            RealPacingBudgetMode::RetiredInstructions,
        );
        assert_eq!(accounting.budget_debit, 4096);
        assert_eq!(accounting.chip_bus_wait_cck, 0);
        assert_eq!(
            accounting.slice_cck,
            cck_for_instructions(4096, DEFAULT_CPU_CYCLES_PER_INSTRUCTION)
        );
    }

    #[test]
    fn running_real_slice_is_instruction_paced_not_cycle_throttled() {
        // RetiredInstructions mode debits the budget by the retired instruction
        // count regardless of how much device (bus) time the slice consumed: the
        // 20 cck of bus_advanced_cck do not throttle the 10-instruction debit.
        let run = ExecutedSlice {
            actual_instructions: 10,
            actual_cpu_cycles: 2000,
            actual_cpu_cck: 1000,
            bus_advanced_cck: 20,
            cpu_stopped: false,
        };

        let accounting = real_slice_accounting(
            &run,
            4096,
            DEFAULT_CPU_CYCLES_PER_INSTRUCTION,
            RealPacingBudgetMode::RetiredInstructions,
        );
        assert_eq!(accounting.budget_debit, 10);
        assert_eq!(accounting.chip_bus_wait_cck, 0);
        // For a running slice the device time IS the bus time that elapsed; it
        // is not derived from the instruction count any more.
        assert_eq!(accounting.device_cck, run.bus_advanced_cck);
        assert_eq!(accounting.slice_cck, run.bus_advanced_cck);
    }

    #[test]
    fn running_real_slice_device_time_is_the_elapsed_bus_time() {
        // Cycle-exact core: there is no post-hoc reconciliation between reported
        // CPU cycles and chip-bus accesses, so a running slice carries no extra
        // "chip-bus wait" and its device/slice time both equal the bus time that
        // already elapsed during execution (sync clocks + bus-cycle tails +
        // grants + contention waits). chip_bus_wait_cck is always 0.
        let run = ExecutedSlice {
            actual_instructions: 10,
            actual_cpu_cycles: 70,
            actual_cpu_cck: 35,
            bus_advanced_cck: 64,
            cpu_stopped: false,
        };

        let accounting = real_slice_accounting(
            &run,
            4096,
            DEFAULT_CPU_CYCLES_PER_INSTRUCTION,
            RealPacingBudgetMode::RetiredInstructions,
        );
        assert_eq!(accounting.device_cck, 64);
        assert_eq!(accounting.slice_cck, 64);
        assert_eq!(accounting.chip_bus_wait_cck, 0);
    }

    #[test]
    fn cycle_budget_mode_debits_instructions_for_elapsed_bus_time() {
        // M68kCycles mode now debits the budget by the instruction-equivalent of
        // the device time, and for a running slice the device time IS the bus
        // time that elapsed (bus_advanced_cck). There is no separate chip-bus
        // wait term to add: budget = instructions_for_cck_value(bus_advanced_cck).
        let run = ExecutedSlice {
            actual_instructions: 10,
            actual_cpu_cycles: 70,
            actual_cpu_cck: 35,
            bus_advanced_cck: 14,
            cpu_stopped: false,
        };

        let accounting = real_slice_accounting(
            &run,
            4096,
            DEFAULT_CPU_CYCLES_PER_INSTRUCTION,
            RealPacingBudgetMode::M68kCycles,
        );

        assert_eq!(accounting.device_cck, 14);
        assert_eq!(
            accounting.budget_debit,
            instructions_for_cck_value(14, DEFAULT_CPU_CYCLES_PER_INSTRUCTION)
        );
    }

    #[test]
    fn cycle_budget_debits_more_than_instruction_budget_for_expensive_instructions() {
        // Regression for blitter-bound vector scenes: the main loop runs from
        // chip RAM and the vectors are drawn with the blitter. That instruction
        // mix really costs more
        // device (bus) time than the flat 4.0 cycles/instruction the
        // instruction budget assumes: here 10 instructions consumed 70 cck of
        // bus time (7 cck = 14 CPU clocks each) of chip accesses, tails and
        // contention waits. With instruction pacing the CPU is clocked at the
        // flat rate and retires too many instructions per frame, issuing
        // chip-bus cycles faster than hardware and starving the very blitter it
        // waits on. Cycle pacing debits the budget by the real elapsed device
        // time, so it must charge at least as much as -- and for above-flat-cost
        // code strictly more than -- instruction pacing.
        let run = ExecutedSlice {
            actual_instructions: 10,
            actual_cpu_cycles: 70,
            actual_cpu_cck: 35,
            bus_advanced_cck: 70,
            cpu_stopped: false,
        };

        let instr = real_slice_accounting(
            &run,
            4096,
            DEFAULT_CPU_CYCLES_PER_INSTRUCTION,
            RealPacingBudgetMode::RetiredInstructions,
        );
        let cycles = real_slice_accounting(
            &run,
            4096,
            DEFAULT_CPU_CYCLES_PER_INSTRUCTION,
            RealPacingBudgetMode::M68kCycles,
        );

        assert_eq!(instr.budget_debit, 10);
        assert_eq!(
            cycles.budget_debit,
            instructions_for_cck_value(70, DEFAULT_CPU_CYCLES_PER_INSTRUCTION)
        );
        assert!(
            cycles.budget_debit > instr.budget_debit,
            "cycle pacing ({}) must debit more than instruction pacing ({}) for \
             above-flat-cost instructions",
            cycles.budget_debit,
            instr.budget_debit
        );
    }

    #[test]
    fn parse_pacing_budget_env_recognizes_known_modes_and_ignores_others() {
        // Absent or unrecognized: None, so the caller's config default stands.
        assert_eq!(super::parse_real_pacing_budget_mode(None), None);
        assert_eq!(super::parse_real_pacing_budget_mode(Some("bogus")), None);
        assert_eq!(
            super::parse_real_pacing_budget_mode(Some("instructions")),
            Some(RealPacingBudgetMode::RetiredInstructions)
        );
        assert_eq!(
            super::parse_real_pacing_budget_mode(Some("cycles")),
            Some(RealPacingBudgetMode::M68kCycles)
        );
    }

    #[test]
    fn pacing_budget_config_maps_to_pacing_mode() {
        assert_eq!(
            RealPacingBudgetMode::from(PacingBudget::Cycles),
            RealPacingBudgetMode::M68kCycles
        );
        assert_eq!(
            RealPacingBudgetMode::from(PacingBudget::Instructions),
            RealPacingBudgetMode::RetiredInstructions
        );
    }

    #[test]
    fn real_pacing_profile_accumulates_slice_sleep_and_audio_state() {
        let run = ExecutedSlice {
            actual_instructions: 12,
            actual_cpu_cycles: 84,
            actual_cpu_cck: 42,
            bus_advanced_cck: 50,
            cpu_stopped: false,
        };
        let accounting = real_slice_accounting(
            &run,
            4096,
            DEFAULT_CPU_CYCLES_PER_INSTRUCTION,
            RealPacingBudgetMode::RetiredInstructions,
        );
        let mut profile = RealPacingProfile::enabled_for_test();

        profile.record_slice(&run, accounting);
        profile.record_sleep(Duration::from_millis(2));
        profile.record_wall_overrun(Duration::from_millis(3));

        assert_eq!(profile.retired_instructions, 12);
        assert_eq!(profile.m68k_cycles, 84);
        assert_eq!(
            profile.chip_bus_wait_cck,
            u64::from(accounting.chip_bus_wait_cck)
        );
        assert_eq!(profile.device_cck, u64::from(accounting.device_cck));
        assert_eq!(profile.sleep_count, 1);
        assert_eq!(profile.sleep_nanos, Duration::from_millis(2).as_nanos());
        assert_eq!(profile.wall_overrun_count, 1);
        assert_eq!(
            profile.wall_overrun_nanos,
            Duration::from_millis(3).as_nanos()
        );

        profile.last_log = Instant::now() - Duration::from_secs(2);
        profile.log_if_due(
            AudioRuntimeStatus {
                queue_depth_frames: 64,
                output_lead_seconds: 0.01,
                callback_underrun_frames: 2,
                dropped_overrun_frames: 3,
                skipped_stale_frames: 4,
                prebuffering: false,
            },
            0,
            Some(100.0),
        );
        assert_eq!(profile.retired_instructions, 0);
        assert_eq!(profile.m68k_cycles, 0);
        assert_eq!(profile.chip_bus_wait_cck, 0);
        assert_eq!(profile.device_cck, 0);
        assert_eq!(profile.sleep_count, 0);
        assert_eq!(profile.sleep_nanos, 0);
        assert_eq!(profile.wall_overrun_count, 0);
        assert_eq!(profile.wall_overrun_nanos, 0);
    }

    #[test]
    fn real_mode_uses_stock_realtime_budget() {
        let cpu_cycles_per_instruction = DEFAULT_CPU_CYCLES_PER_INSTRUCTION;
        let target = super::real_target_instructions_per_second(cpu_cycles_per_instruction);
        assert_eq!(
            realtime_budget(cpu_cycles_per_instruction),
            ((target / 60.0).round() as usize, target)
        );
    }

    #[test]
    fn real_mode_waits_when_device_time_runs_ahead_of_wall_time() {
        let started_at = Instant::now();
        let now = started_at + Duration::from_millis(900);

        assert_eq!(
            super::realtime_device_time_wait(started_at, now, 1.0, 0.0),
            Some(Duration::from_millis(100))
        );
        assert_eq!(
            super::realtime_device_time_wait(started_at, now, 0.5, 0.0),
            None
        );
    }

    #[test]
    fn real_mode_preserves_live_audio_output_lead() {
        let started_at = Instant::now();
        let now = started_at + Duration::from_millis(900);

        assert_eq!(
            super::realtime_device_time_wait(started_at, now, 1.0, 0.2),
            None
        );
        assert_eq!(
            super::realtime_device_time_wait(started_at, now, 1.2, 0.2),
            Some(Duration::from_millis(100))
        );
    }

    #[test]
    fn reanchor_initializes_pre_run_restored_timeline() {
        let mut emu = emulator_with_audio(Box::new(crate::audio::NullSink));
        emu.paced = true;
        emu.bus_mut()
            .advance_devices(crate::chipset::paula::PAULA_CLOCK_HZ / 10);
        assert!(
            emu.stats.started_at.is_none(),
            "fixture should model a loaded state before the first paced frame"
        );

        let before = Instant::now();
        emu.reanchor_realtime_clock();
        let anchor = emu
            .stats
            .started_at
            .expect("reanchor should initialize the pacing clock");
        let target = super::realtime_device_time_target(anchor, emu.bus().emulated_seconds(), 0.0)
            .expect("finite target");

        assert!(
            target >= before,
            "target {target:?} should not remain before reanchor start {before:?}"
        );
        assert!(
            target <= Instant::now(),
            "target {target:?} should map the restored timeline to now"
        );
    }

    #[test]
    fn large_stall_guard_allows_live_audio_prebuffer_lead() {
        assert_eq!(realtime_catchup_limit(0.0), Duration::from_millis(100));
        assert_eq!(realtime_catchup_limit(0.150), Duration::from_millis(250));
        assert_eq!(realtime_catchup_limit(0.300), Duration::from_millis(400));
    }

    struct ResetTrackingAudio {
        resets: std::rc::Rc<std::cell::RefCell<u32>>,
    }

    impl crate::audio::AudioSink for ResetTrackingAudio {
        fn push(&mut self, _left: f32, _right: f32) {}

        fn flush(&mut self) {}

        fn reset_live_output_after_timeline_jump(&mut self) {
            *self.resets.borrow_mut() += 1;
        }
    }

    fn emulator_with_audio(audio: Box<dyn crate::audio::AudioSink>) -> super::Emulator {
        let mut rom = vec![0u8; crate::memory::ROM_SIZE];
        rom[0..4].copy_from_slice(&0x0000_4000u32.to_be_bytes());
        rom[4..8].copy_from_slice(&0x00F8_0010u32.to_be_bytes());
        rom[0x10..0x12].copy_from_slice(&0x60FEu16.to_be_bytes());

        let bus = crate::bus::Bus::new(
            crate::memory::Memory {
                chip_ram: vec![0u8; 512 * 1024],
                slow_ram: Vec::new(),
                mb_ram: Vec::new(),
                accel_ram: Vec::new(),
                rom,
                overlay: false,
                zorro: crate::zorro::ZorroChain::default(),
                extended_rom: Vec::new(),
                extended_rom_base: 0,
                wcs: Vec::new(),
                wcs_write_protected: false,
            },
            crate::chipset::paula::Paula::new(Box::new(crate::serial::NullSerialSink), audio),
            crate::floppy::FloppyController::default(),
        );
        super::Emulator::new(
            bus,
            crate::config::CpuModel::M68000,
            false,
            Default::default(),
            crate::config::PacingBudget::Cycles,
            2,
            false,
        )
        .unwrap()
    }

    /// A 25 MHz (7 clocks per colour clock) 68030 running a busy counting
    /// loop out of ROM -- clock-bound CPU work for the JIT, which bills ROM
    /// accesses nothing:
    ///
    /// ```text
    /// F80010  ADDQ.L #1,D0
    /// F80012  BRA.S  $F80010
    /// ```
    fn jit_counting_emulator(speed: crate::config::CpuSpeed) -> super::Emulator {
        let mut rom = vec![0u8; crate::memory::ROM_SIZE];
        rom[0x10..0x14].copy_from_slice(&[0x52, 0x80, 0x60, 0xFC]);
        let bus = crate::bus::Bus::new(
            crate::memory::Memory {
                chip_ram: vec![0u8; 512 * 1024],
                slow_ram: Vec::new(),
                mb_ram: Vec::new(),
                accel_ram: Vec::new(),
                rom,
                overlay: false,
                zorro: crate::zorro::ZorroChain::default(),
                extended_rom: Vec::new(),
                extended_rom_base: 0,
                wcs: Vec::new(),
                wcs_write_protected: false,
            },
            crate::chipset::paula::Paula::new(
                Box::new(crate::serial::NullSerialSink),
                Box::new(crate::audio::NullSink),
            ),
            crate::floppy::FloppyController::default(),
        );
        let mut emu = super::Emulator::new(
            bus,
            crate::config::CpuModel::M68030,
            false,
            Default::default(),
            crate::config::PacingBudget::Cycles,
            7,
            false,
        )
        .unwrap();
        // Overlay is off, so reset fetched its vectors from (empty) chip
        // RAM: point the CPU at the loop directly.
        emu.machine.debug_set_register(17, 0x00F8_0010);
        emu.set_cpu_jit(true);
        emu.set_cpu_speed(speed);
        emu
    }

    /// With no wall clock to keep up with, `[cpu] speed = "fastest"` stays
    /// at the configured clock: an unpaced (headless) run is the
    /// fixed-clock JIT run exactly, so captures stay reproducible.
    #[test]
    fn fastest_cpu_speed_is_the_fixed_clock_on_unpaced_runs() {
        use crate::config::CpuSpeed;
        let run = |speed| {
            let mut emu = jit_counting_emulator(speed);
            for _ in 0..3 {
                emu.step_frame().unwrap();
            }
            (
                emu.machine.d(0),
                emu.machine.pc(),
                emu.retired_instructions,
                emu.bus().emulated_cck(),
                emu.machine.jit_speed_factor(),
            )
        };
        let fixed = run(CpuSpeed::Fixed);
        let fastest = run(CpuSpeed::Fastest);
        assert!(fixed.0 > 100_000, "the loop ran: {fixed:?}");
        assert_eq!(fixed, fastest);
        assert_eq!(fastest.4, 1.0);
    }

    /// The governor only moves the clock on quanta paced to the wall clock
    /// (never on warp/headless ones, nor on precise-stepped ones) and
    /// applies what it decides to the machine's JIT billing.
    #[test]
    fn fastest_governor_moves_the_jit_clock_only_from_paced_jit_quanta() {
        use crate::timebase::{Duration, Instant};
        let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fastest);
        let floor = emu.jit_effective_mhz().expect("governor armed");
        assert!((floor - 24.83).abs() < 0.01, "{floor}");
        // A whole light window: 10 ms host time for 100 ms emulated
        // at 100 MIPS, allowing a rise in the regular CPU clock.
        emu.retired_instructions = 10_000_000;
        let emulated_before = emu.bus().emulated_seconds() - 0.1;
        let quantum = |emu: &mut super::Emulator, precise: bool| {
            emu.govern_fastest(
                Instant::now(),
                Duration::from_millis(10),
                emulated_before,
                0,
                emu.retired_instructions,
                precise,
            );
        };
        quantum(&mut emu, false);
        assert_eq!(emu.machine.jit_speed_factor(), 1.0, "unpaced: no change");
        emu.set_paced(true);
        quantum(&mut emu, true);
        assert_eq!(emu.machine.jit_speed_factor(), 1.0, "precise: no change");
        quantum(&mut emu, false);
        assert!(
            (emu.machine.jit_speed_factor() - 1.25).abs() < 1e-3,
            "paced CPU-bound work raises the baseline: {}",
            emu.machine.jit_speed_factor()
        );
        let mhz = emu.jit_effective_mhz().unwrap();
        assert!((mhz - 100.0).abs() < 1e-9, "reports measured throughput");
        assert_eq!(emu.perf_counters().jit_mhz, Some(mhz));
    }

    /// A frame the frontend presents itself can block the main thread on
    /// vsync between quanta. That wait is not frontend work: a synchronous
    /// presenter that paces the loop must not hold the clock down while
    /// the host has headroom.
    #[test]
    fn fastest_governor_does_not_count_presentation_waits_as_load() {
        use crate::timebase::{Duration, Instant};
        // 3 ms of emulation and 14 ms between quanta per 1/60 s quantum:
        // with the gap counted the load is ~1.0, so the baseline stays at its floor.
        let run = |reported_wait: Duration| {
            let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fastest);
            emu.set_paced(true);
            let quantum = 1.0 / 60.0;
            for n in 0..12u64 {
                let started = Instant::now();
                emu.fastest_last_quantum_end = Some(started - Duration::from_millis(14));
                emu.note_frontend_wait(reported_wait);
                emu.retired_instructions = (n + 1) * 1_000_000;
                emu.govern_fastest(
                    started,
                    Duration::from_millis(3),
                    emu.bus().emulated_seconds() - quantum,
                    n * 1_000_000,
                    1_000_000,
                    false,
                );
            }
            emu.machine.jit_speed_factor()
        };
        assert_eq!(run(Duration::ZERO), 1.0, "a busy frontend holds the floor");
        assert!(
            run(Duration::from_millis(13)) > 1.0,
            "a presenter blocked on vsync is headroom, not load"
        );
    }

    /// Loading a state with a different CPU clock into a fastest-mode
    /// machine that never adapted (an unpaced run) must leave it at the
    /// state's clock, exactly as `speed = "fixed"` would.
    #[test]
    fn fastest_cpu_speed_follows_a_loaded_states_clock_until_it_adapts() {
        let state_at = |clocks_per_cck: u32| {
            let mut rom = vec![0u8; crate::memory::ROM_SIZE];
            rom[0x10..0x14].copy_from_slice(&[0x52, 0x80, 0x60, 0xFC]);
            let bus = crate::bus::Bus::new(
                crate::memory::Memory {
                    chip_ram: vec![0u8; 512 * 1024],
                    slow_ram: Vec::new(),
                    mb_ram: Vec::new(),
                    accel_ram: Vec::new(),
                    rom,
                    overlay: false,
                    zorro: crate::zorro::ZorroChain::default(),
                    extended_rom: Vec::new(),
                    extended_rom_base: 0,
                    wcs: Vec::new(),
                    wcs_write_protected: false,
                },
                crate::chipset::paula::Paula::new(
                    Box::new(crate::serial::NullSerialSink),
                    Box::new(crate::audio::NullSink),
                ),
                crate::floppy::FloppyController::default(),
            );
            let mut emu = super::Emulator::new(
                bus,
                crate::config::CpuModel::M68030,
                false,
                Default::default(),
                crate::config::PacingBudget::Cycles,
                clocks_per_cck,
                false,
            )
            .unwrap();
            emu.machine.debug_set_register(17, 0x00F8_0010);
            emu.set_cpu_jit(true);
            emu.step_frame().unwrap();
            emu.save_state_bytes().unwrap()
        };
        let slower = state_at(4);

        // Never adapted: the loaded clock rules, factor 1.
        let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fastest);
        emu.step_frame().unwrap();
        emu.load_state_bytes(&slower).unwrap();
        assert_eq!(emu.machine.cpu_clocks_per_cck(), 4);
        assert_eq!(emu.machine.jit_speed_factor(), 1.0);
        let floor = emu.jit_effective_mhz().unwrap();
        assert!((floor - 14.19).abs() < 0.01, "{floor}");

        // A light paced window raises the baseline. Loading a slower configured
        // clock keeps the adapted rate, even above that clock; telemetry restarts.
        let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fastest);
        emu.set_paced(true);
        emu.retired_instructions = 10_000_000;
        emu.govern_fastest(
            crate::timebase::Instant::now(),
            crate::timebase::Duration::from_millis(10),
            emu.bus().emulated_seconds() - 0.1,
            0,
            emu.retired_instructions,
            false,
        );
        let baseline = emu.machine.jit_speed_factor() * emu.configured_cpu_mhz();
        assert!(baseline > 25.0);
        emu.load_state_bytes(&slower).unwrap();
        assert!((emu.jit_effective_mhz().unwrap() - baseline).abs() < 0.001);
        assert!(emu.machine.jit_speed_factor() > 1.0);
    }

    #[test]
    fn fastest_warp_uses_at_least_the_configured_clock_and_restores_the_baseline() {
        let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fastest);
        emu.set_paced(true);
        emu.govern_fastest(
            crate::timebase::Instant::now(),
            crate::timebase::Duration::from_millis(200),
            emu.bus().emulated_seconds() - 0.1,
            0,
            emu.retired_instructions,
            false,
        );
        let baseline = emu.machine.jit_speed_factor();
        assert_eq!(baseline, 1.0);
        emu.set_paced(false);
        assert_eq!(
            emu.machine.jit_speed_factor(),
            1.0,
            "idle telemetry cannot slow warp"
        );
        emu.set_paced(true);
        assert_eq!(emu.machine.jit_speed_factor(), baseline);
    }

    #[test]
    fn fastest_state_load_during_warp_preserves_the_configured_floor() {
        let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fastest);
        emu.step_frame().unwrap();
        let state = emu.save_state_bytes().unwrap();
        emu.set_paced(true);
        emu.govern_fastest(
            crate::timebase::Instant::now(),
            crate::timebase::Duration::from_millis(200),
            emu.bus().emulated_seconds() - 0.1,
            emu.retired_instructions,
            0,
            false,
        );
        emu.set_paced(false);
        assert!(emu.machine.jit_speed_factor() >= 1.0);
        emu.load_state_bytes(&state).unwrap();
        assert!(!emu.paced());
        assert!(emu.machine.jit_speed_factor() >= 1.0);
    }

    #[test]
    fn spare_cpu_budget_runs_native_work_without_advancing_device_time() {
        let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fastest);
        emu.step_frame().unwrap();
        let cck = emu.bus().emulated_cck();
        let retired = emu.retired_instructions;
        let factor = emu.machine.jit_speed_factor();
        let mut bursts = 0;
        emu.run_spare_cpu_while(|| {
            bursts += 1;
            bursts <= 3
        })
        .unwrap();
        assert_eq!(emu.retired_instructions - retired, 3 * 4096);
        assert_eq!(emu.bus().emulated_cck(), cck);
        assert_eq!(emu.machine.jit_speed_factor(), factor);
        let before = emu.retired_instructions;
        emu.run_spare_cpu_while(|| false).unwrap();
        assert_eq!(
            emu.retired_instructions, before,
            "expired deadline does no work"
        );
        emu.machine.set_jit_enabled(false);
        emu.run_spare_cpu_while(|| true).unwrap();
        assert_eq!(
            emu.retired_instructions, before,
            "precise mode cannot burst"
        );
    }

    fn spare_cpu_program(words: &[u16]) -> super::Emulator {
        let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fastest);
        for (index, word) in words.iter().enumerate() {
            let offset = 0x10 + index * 2;
            emu.bus_mut().mem.rom[offset..offset + 2].copy_from_slice(&word.to_be_bytes());
        }
        emu
    }

    #[test]
    fn spare_cpu_resumes_after_device_access_and_stops_at_stop() {
        let mut emu = spare_cpu_program(&[
            0x33fc, 0x00f0, 0x00df, 0xf180, // MOVE.W #$f0,COLOR00
            0x5280, // ADDQ.L #1,D0
            0x4e72, 0x2700, // STOP
        ]);
        emu.run_spare_cpu_while(|| true).unwrap();
        assert_eq!(emu.bus().denise.palette[0], 0x00f0);
        assert_eq!(emu.machine.d(0), 1, "resume local work after MMIO");
        assert!(emu.machine.stopped());
    }

    #[test]
    fn spare_cpu_bounds_chipset_advance_in_a_device_polling_loop() {
        let mut emu = spare_cpu_program(&[
            0x3039, 0x00df, 0xf006, // MOVE.W VHPOSR,D0
            0x5281, // ADDQ.L #1,D1
            0x60f6, // BRA.S back to VHPOSR read
        ]);
        let before = emu.bus().emulated_cck();
        let mut bursts = 0;
        emu.run_spare_cpu_while(|| {
            bursts += 1;
            bursts < 10_000
        })
        .unwrap();
        let advanced = emu.bus().emulated_cck() - before;
        assert!(
            advanced >= super::SPARE_CHIPSET_BUDGET_CCK,
            "polling must resume: {advanced}"
        );
        assert!(
            advanced < super::SPARE_CHIPSET_BUDGET_CCK + 16,
            "stop after the last bus instruction: {advanced}"
        );
        assert!(
            bursts < 10_000,
            "chipset budget, not host deadline, stops polling"
        );
        assert!(emu.machine.d(1) > 1);
    }

    #[test]
    fn spare_cpu_delivers_enabled_interrupt_before_resuming_local_work() {
        let mut emu = spare_cpu_program(&[
            0x33fc, 0xc004, 0x00df, 0xf09a, // MOVE.W #master+SOFT,INTENA
            0x7001, // MOVEQ #1,D0: must not run before the handler
            0x4e72, 0x2700,
        ]);
        emu.bus_mut().mem.rom[0x40..0x46].copy_from_slice(&[0x72, 0x07, 0x4e, 0x72, 0x27, 0x00]); // MOVEQ #7,D1; STOP
        emu.bus_mut().mem.chip_ram[25 * 4..25 * 4 + 4]
            .copy_from_slice(&0x00f8_0040u32.to_be_bytes());
        emu.machine.debug_set_register(15, 0x4000);
        emu.machine.debug_set_register(16, 0x2000);
        // Isolate recognition between bursts from Paula's propagation delay;
        // the request is immediately eligible when INTENA enables it.
        emu.bus_mut().irq_latency_setting = 0;
        emu.bus_mut().custom_write(0x09c, 2, 0x8004); // pending SOFT
        emu.run_spare_cpu_while(|| true).unwrap();
        assert_eq!(emu.machine.d(1), 7, "the next burst services the interrupt");
        assert_eq!(
            emu.machine.d(0),
            0,
            "IRQ precedes the next ordinary instruction"
        );
        assert!(emu.machine.stopped());
    }

    /// The mode needs the JIT: without it the governor is never armed.
    #[test]
    fn fastest_cpu_speed_without_the_jit_stays_fixed() {
        let mut emu = jit_counting_emulator(crate::config::CpuSpeed::Fixed);
        assert_eq!(emu.jit_effective_mhz(), None);
        emu.set_cpu_jit(false);
        emu.set_cpu_speed(crate::config::CpuSpeed::Fastest);
        assert_eq!(emu.jit_effective_mhz(), None);
        assert_eq!(emu.perf_counters().jit_mhz, None);
    }

    /// Build an emulator whose reset vector runs a tiny program in ROM:
    ///
    /// ```text
    /// F80010  BSR.S  $F80020   ; call the subroutine
    /// F80012  MOVEQ  #1,D0     ; return lands here (step-over stops before it)
    /// F80014  BRA.S  *         ; halt
    /// F80020  MOVEQ  #2,D1     ; subroutine body
    /// F80022  RTS
    /// ```
    ///
    /// SSP resets to $4000 (chip RAM), so BSR/RTS push and pop the return
    /// address through real memory. The reset vectors live in chip RAM (overlay
    /// is off, so the CPU reads them from address 0 at reset).
    /// An emulator running a self-modifying program out of chip RAM:
    ///
    /// ```text
    /// 030000  NOP                        ; the word that gets patched
    /// 030002  MOVE.W #$4E71,($30000).L
    /// 03000A  BRA.S  *
    /// ```
    ///
    /// The NOP retires before the store lands, so $30000 is known to be
    /// code by the time it is written over.
    fn emulator_with_self_modifying_program() -> super::Emulator {
        let mut emu = emulator_with_call_program();
        emu.bus_mut().mem.overlay = false;
        let program: [u16; 6] = [
            0x4E71, // NOP
            0x33FC, // MOVE.W #imm,(abs).L
            0x4E71, // immediate: NOP
            0x0003, // destination high
            0x0000, // destination low
            0x60FE, // BRA.S *
        ];
        let bytes: Vec<u8> = program.iter().flat_map(|w| w.to_be_bytes()).collect();
        emu.machine.debug_write_memory(0x30000, &bytes);
        emu.machine.debug_set_register(17, 0x30000);
        emu
    }

    #[test]
    fn the_smc_detector_reports_a_write_over_code_and_its_prefetch_distance() {
        let mut emu = emulator_with_self_modifying_program();
        emu.bus_mut().set_smc_detection(true);
        for _ in 0..4 {
            emu.debug_step_instructions(1).unwrap();
        }
        let (reports, dropped) = emu.bus().smc_reports();
        assert_eq!(dropped, 0);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(reports[0].addr, 0x30000);
        assert_eq!(reports[0].writer_pc, 0x30002);
        let line = crate::smc::SmcTracker::describe(&reports[0]);
        assert!(line.contains("2 bytes behind"), "{line}");
    }

    #[test]
    fn an_unarmed_machine_records_no_self_modifying_writes() {
        let mut emu = emulator_with_self_modifying_program();
        for _ in 0..4 {
            emu.debug_step_instructions(1).unwrap();
        }
        assert!(emu.bus().smc_reports().0.is_empty());
        // Arming after the fact starts from a blank execution map, so it
        // reports only what it actually watched.
        emu.bus_mut().set_smc_detection(true);
        assert!(emu.bus().smc_reports().0.is_empty());
    }

    #[test]
    fn armed_diagnostics_survive_a_state_restore() {
        use crate::bus::FaultInjection;
        let mut emu = emulator_with_call_program();
        emu.bus_mut().set_chipset_validation(true);
        emu.bus_mut().set_smc_detection(true);
        emu.bus_mut()
            .set_heat_map(Some((0, crate::heatmap::DEFAULT_SPAN)));
        emu.bus_mut().inject_bus_fault(FaultInjection {
            start: 0x40000,
            end: 0x40001,
            on_read: true,
            on_write: true,
            remaining: None,
            hits: 0,
        });
        // Collect a finding, then round-trip the machine through a state
        // save and load, which is the path a reverse step takes.
        emu.bus_mut().custom_write(0xDFF104, 2, 0x8020);
        assert_eq!(emu.bus().chipset_findings().0.len(), 1);
        let path = std::env::temp_dir().join(format!(
            "copperline-diag-restore-{}.clstate",
            std::process::id()
        ));
        emu.save_state(&path).unwrap();
        emu.load_state(&path).unwrap();
        std::fs::remove_file(&path).ok();

        // The session asked for these; a restore must not silently
        // disarm them underneath it, and the report is still the
        // operator's in-progress experiment.
        assert!(emu.bus().chipset_validation_armed());
        assert!(emu.bus().smc_detection_armed());
        assert!(emu.bus().heat_map().is_some());
        assert_eq!(emu.bus().injected_bus_faults().len(), 1);
        assert_eq!(emu.bus().chipset_findings().0.len(), 1);
    }

    #[test]
    fn an_injected_bus_fault_takes_the_guest_into_its_own_handler() {
        use crate::bus::FaultInjection;
        let mut emu = emulator_with_self_modifying_program();
        // Point the bus-error vector (2) somewhere recognisable.
        emu.machine
            .debug_write_memory(0x08, &0x0003_1000u32.to_be_bytes());
        emu.machine
            .debug_write_memory(0x31000, &0x4E71u16.to_be_bytes());
        // One shot on the program's own store target.
        emu.bus_mut().inject_bus_fault(FaultInjection {
            start: 0x30000,
            end: 0x30001,
            on_read: false,
            on_write: true,
            remaining: Some(1),
            hits: 0,
        });
        for _ in 0..6 {
            emu.debug_step_instructions(1).unwrap();
        }
        assert_eq!(
            emu.bus().injected_bus_faults()[0].hits,
            1,
            "the write should have taken the fault"
        );
        // The store never reached memory, so the NOP it aimed at is
        // untouched, and the CPU is running the handler.
        assert_eq!(emu.bus().peek_word_any(0x30000), 0x4E71);
        assert!(
            (0x31000..0x31010).contains(&emu.machine.pc()),
            "expected the bus-error handler, pc = {:06X}",
            emu.machine.pc()
        );
    }

    #[test]
    fn a_counted_bus_fault_stops_firing_once_it_is_spent() {
        use crate::bus::FaultInjection;
        let mut emu = emulator_with_call_program();
        emu.bus_mut().mem.overlay = false;
        emu.bus_mut().inject_bus_fault(FaultInjection {
            start: 0x40000,
            end: 0x40001,
            on_read: true,
            on_write: true,
            remaining: Some(2),
            hits: 0,
        });
        let fired: Vec<bool> = (0..4)
            .map(|_| emu.bus_mut().take_injected_fault(0x40000, 2, false))
            .collect();
        assert_eq!(fired, [true, true, false, false]);
        let fault = emu.bus().injected_bus_faults()[0];
        assert_eq!(fault.hits, 2);
        assert_eq!(fault.remaining, Some(0));
        // An address outside the window is never faulted.
        assert!(!emu.bus_mut().take_injected_fault(0x50000, 2, false));
    }

    fn emulator_with_call_program() -> super::Emulator {
        let mut rom = crate::memory::test_rom_with_interrupt_vectors();
        let put = |mem: &mut [u8], off: usize, word: u16| {
            mem[off..off + 2].copy_from_slice(&word.to_be_bytes());
        };
        put(&mut rom, 0x10, 0x610E); // BSR.S $F80020
        put(&mut rom, 0x12, 0x7001); // MOVEQ #1,D0
        put(&mut rom, 0x14, 0x60FE); // BRA.S *
        put(&mut rom, 0x20, 0x7202); // MOVEQ #2,D1
        put(&mut rom, 0x22, 0x4E75); // RTS

        let mut chip_ram = vec![0u8; 512 * 1024];
        chip_ram[0..4].copy_from_slice(&0x0000_4000u32.to_be_bytes()); // reset SSP
        chip_ram[4..8].copy_from_slice(&0x00F8_0010u32.to_be_bytes()); // reset PC

        let bus = crate::bus::Bus::new(
            crate::memory::Memory {
                chip_ram,
                slow_ram: Vec::new(),
                mb_ram: Vec::new(),
                accel_ram: Vec::new(),
                rom,
                overlay: false,
                zorro: crate::zorro::ZorroChain::default(),
                extended_rom: Vec::new(),
                extended_rom_base: 0,
                wcs: Vec::new(),
                wcs_write_protected: false,
            },
            crate::chipset::paula::Paula::new(
                Box::new(crate::serial::NullSerialSink),
                Box::new(crate::audio::NullSink),
            ),
            crate::floppy::FloppyController::default(),
        );
        super::Emulator::new(
            bus,
            crate::config::CpuModel::M68000,
            false,
            Default::default(),
            crate::config::PacingBudget::Cycles,
            2,
            false,
        )
        .unwrap()
    }

    /// Like [`emulator_with_call_program`], but the program executes a
    /// TRAP #0 whose handler (vector 32, set up in chip RAM) parks at
    /// $F80030:
    ///
    /// ```text
    /// F80010  NOP
    /// F80012  TRAP   #0
    /// F80014  BRA.S  *
    /// F80030  BRA.S  *          ; trap handler
    /// ```
    fn emulator_with_trap_program() -> super::Emulator {
        emulator_with_rom_program(
            crate::config::CpuModel::M68000,
            &[
                (0x10, 0x4E71), // NOP
                (0x12, 0x4E40), // TRAP #0
                (0x14, 0x60FE), // BRA.S *
            ],
            32, // TRAP #0
        )
    }

    /// A machine that resets into `words` placed in ROM from $F80010
    /// (`(offset, word)` pairs), with reset SSP $4000 and `vector`
    /// pointing at a `BRA.S *` handler at $F80030.
    fn emulator_with_rom_program(
        model: crate::config::CpuModel,
        words: &[(usize, u16)],
        vector: usize,
    ) -> super::Emulator {
        let mut rom = vec![0u8; crate::memory::ROM_SIZE];
        let put = |mem: &mut [u8], off: usize, word: u16| {
            mem[off..off + 2].copy_from_slice(&word.to_be_bytes());
        };
        for &(off, word) in words {
            put(&mut rom, off, word);
        }
        put(&mut rom, 0x30, 0x60FE); // handler: BRA.S *

        let mut chip_ram = vec![0u8; 512 * 1024];
        chip_ram[0..4].copy_from_slice(&0x0000_4000u32.to_be_bytes()); // reset SSP
        chip_ram[4..8].copy_from_slice(&0x00F8_0010u32.to_be_bytes()); // reset PC
        chip_ram[vector * 4..vector * 4 + 4].copy_from_slice(&0x00F8_0030u32.to_be_bytes());

        let bus = crate::bus::Bus::new(
            crate::memory::Memory {
                chip_ram,
                slow_ram: Vec::new(),
                mb_ram: Vec::new(),
                accel_ram: Vec::new(),
                rom,
                overlay: false,
                zorro: crate::zorro::ZorroChain::default(),
                extended_rom: Vec::new(),
                extended_rom_base: 0,
                wcs: Vec::new(),
                wcs_write_protected: false,
            },
            crate::chipset::paula::Paula::new(
                Box::new(crate::serial::NullSerialSink),
                Box::new(crate::audio::NullSink),
            ),
            crate::floppy::FloppyController::default(),
        );
        super::Emulator::new(
            bus,
            model,
            false,
            Default::default(),
            crate::config::PacingBudget::Cycles,
            2,
            false,
        )
        .unwrap()
    }

    /// A program that enables the vertical-blank interrupt and then parks
    /// the CPU in STOP, the way an idle Amiga waits for work:
    ///
    /// ```text
    /// F80010  MOVE.W #$C020,($DFF09A).L  ; INTENA: master + VERTB
    /// F80018  STOP   #imm                ; wait for an interrupt
    /// F8001C  MOVEQ  #1,D0
    /// F8001E  BRA.S  *
    /// F80040  MOVE.W #$0020,($DFF09C).L  ; handler: clear INTREQ VERTB
    /// F80048  RTE
    /// ```
    ///
    /// `stop_sr` is the word STOP loads into SR: `$2000` leaves the
    /// interrupt mask at 0 so VERTB (level 3) wakes the CPU, `$2700`
    /// masks every interrupt so nothing ever does.
    fn emulator_stopped_waiting_for_vblank(stop_sr: u16) -> super::Emulator {
        let mut rom = crate::memory::test_rom_with_interrupt_vectors();
        let put = |mem: &mut [u8], off: usize, word: u16| {
            mem[off..off + 2].copy_from_slice(&word.to_be_bytes());
        };
        put(&mut rom, 0x10, 0x33FC); // MOVE.W #imm,(abs).L
        put(&mut rom, 0x12, 0xC020); // SET | INTEN | VERTB
        put(&mut rom, 0x14, 0x00DF);
        put(&mut rom, 0x16, 0xF09A); // INTENA
        put(&mut rom, 0x18, 0x4E72); // STOP #imm
        put(&mut rom, 0x1A, stop_sr);
        put(&mut rom, 0x1C, 0x7001); // MOVEQ #1,D0
        put(&mut rom, 0x1E, 0x60FE); // BRA.S *
        put(&mut rom, 0x40, 0x33FC); // handler: MOVE.W #imm,(abs).L
        put(&mut rom, 0x42, 0x0020); // VERTB
        put(&mut rom, 0x44, 0x00DF);
        put(&mut rom, 0x46, 0xF09C); // INTREQ
        put(&mut rom, 0x48, 0x4E73); // RTE

        let mut chip_ram = vec![0u8; 512 * 1024];
        chip_ram[0..4].copy_from_slice(&0x0000_4000u32.to_be_bytes()); // reset SSP
        chip_ram[4..8].copy_from_slice(&0x00F8_0010u32.to_be_bytes()); // reset PC
        let vertb_vector = 27 * 4; // autovector 27: level 3, where VERTB arrives
        chip_ram[vertb_vector..vertb_vector + 4].copy_from_slice(&0x00F8_0040u32.to_be_bytes());

        let bus = crate::bus::Bus::new(
            crate::memory::Memory {
                chip_ram,
                slow_ram: Vec::new(),
                mb_ram: Vec::new(),
                accel_ram: Vec::new(),
                rom,
                overlay: false,
                zorro: crate::zorro::ZorroChain::default(),
                extended_rom: Vec::new(),
                extended_rom_base: 0,
                wcs: Vec::new(),
                wcs_write_protected: false,
            },
            crate::chipset::paula::Paula::new(
                Box::new(crate::serial::NullSerialSink),
                Box::new(crate::audio::NullSink),
            ),
            crate::floppy::FloppyController::default(),
        );
        let mut emu = super::Emulator::new(
            bus,
            crate::config::CpuModel::M68000,
            false,
            Default::default(),
            crate::config::PacingBudget::Cycles,
            2,
            false,
        )
        .unwrap();
        // Run the INTENA write and the STOP, leaving the CPU parked.
        emu.debug_step_instructions(2).unwrap();
        assert!(emu.machine.stopped(), "the program should be in STOP");
        emu
    }

    #[test]
    fn stopped_cpu_due_deadlines_allow_progress_without_overshooting() {
        assert_eq!(super::bounded_idle_cck(4, Some(0), 0), 1);
        assert_eq!(super::bounded_idle_cck(4, Some(0), 1), 0);
        assert_eq!(super::bounded_idle_cck(4, Some(3), 0), 3);
        assert_eq!(super::bounded_idle_cck(4, Some(3), 1), 2);
    }

    #[test]
    fn stopped_cpu_progresses_past_a_matched_copper_wait() {
        let mut emu = emulator_stopped_waiting_for_vblank(0x2700);
        {
            let bus = emu.machine.bus_mut();
            for (offset, word) in [0x4061u16, 0xfffe, 0xffff, 0xfffe].into_iter().enumerate() {
                let address = 0x1000 + offset * 2;
                bus.mem.chip_ram[address..address + 2].copy_from_slice(&word.to_be_bytes());
            }
            for (offset, value) in [
                (0x100, 0xc200),
                (0x08e, 0x2c81),
                (0x090, 0x2cc1),
                (0x092, 0x003c),
                (0x094, 0x00d4),
                (0x080, 0),
                (0x082, 0x1000),
                (0x096, 0x8380),
                (0x088, 0),
            ] {
                bus.custom_write(0x00df_f000 + offset, 2, value);
            }
            for _ in 0..400_000 {
                if bus.next_copper_wakeup_cck() == Some(0) {
                    break;
                }
                bus.advance_cpu_idle_devices(1);
            }
            assert_eq!(bus.next_copper_wakeup_cck(), Some(0));
        }
        let before = emu.bus().emulated_cck();
        let mut idle = true;
        for _ in 0..64 {
            emu.run_one_step_mode(&mut idle, super::INSTRUCTIONS_PER_REALTIME_SLICE, true)
                .unwrap();
        }
        assert!(emu.bus().emulated_cck() >= before + 64);
        assert!(emu.machine.stopped());
    }

    #[test]
    fn stopped_cpu_does_not_round_past_a_cia_event() {
        use crate::chipset::cia::{REG_CRA, REG_ICR, REG_TAHI, REG_TALO};

        let mut emu = emulator_stopped_waiting_for_vblank(0x2700);
        {
            let bus = emu.machine.bus_mut();
            bus.cia_b.write(REG_TALO, 3);
            bus.cia_b.write(REG_TAHI, 0);
            bus.cia_b.write(REG_ICR, 0x81);
            bus.cia_b.write(REG_CRA, 0x09);
            for _ in 0..64 {
                if bus.next_cia_event_cck() == Some(3) {
                    break;
                }
                bus.advance_cpu_idle_devices(1);
            }
            assert_eq!(bus.next_cia_event_cck(), Some(3));
        }

        let cap = super::INSTRUCTIONS_PER_REALTIME_SLICE;
        let (chunk, deadline) = emu.idle_fast_forward_chunk(cap);
        assert!(chunk > 1, "exercise the rounded bulk-idle path");
        assert_eq!(deadline, Some(3));
        let before = emu.bus().emulated_cck();
        let retired = emu.retired_instructions();
        let mut idle = true;
        let accounting = emu.run_one_step_mode(&mut idle, cap, true).unwrap();

        assert_eq!(emu.bus().emulated_cck() - before, 3);
        assert_eq!(accounting.slice_cck, 3);
        assert_eq!(accounting.device_cck, 3);
        assert_eq!(emu.retired_instructions(), retired);
        assert!(emu.machine.stopped());
    }

    #[cfg(feature = "cd32-fmv")]
    #[test]
    fn stopped_cpu_naps_no_further_than_the_fail_safe_cap_past_an_unknown_board() {
        let mut emu = emulator_stopped_waiting_for_vblank(0x2700);
        let cap = super::INSTRUCTIONS_PER_REALTIME_SLICE;
        let (_, quiet) = emu.idle_fast_forward_chunk(cap);
        assert!(
            quiet.is_some_and(|cck| cck > 64),
            "without the board the nap runs to a far event: {quiet:?}"
        );
        // A board that declares no deadline is not taken as idle.
        let fmv = crate::cd32_fmv::Cd32Fmv::new(vec![0; 256 * 1024]).unwrap();
        emu.machine
            .bus_mut()
            .attach_devices(vec![crate::zorro_device::BoardDevice::Cd32Fmv(Box::new(
                fmv,
            ))]);
        let (chunk, deadline) = emu.idle_fast_forward_chunk(cap);
        assert_eq!(deadline, Some(64));
        assert_eq!(chunk, emu.instructions_for_cck(64).max(1));
    }

    #[test]
    fn stopped_cpu_fast_forward_is_bounded_by_pending_blitter_irq() {
        let mut emu = emulator_stopped_waiting_for_vblank(0x2700);
        {
            let bus = emu.machine.bus_mut();
            bus.agnus.hpos = 0x20;
            bus.agnus.dmacon = crate::chipset::agnus::DMACON_DMAEN | (1 << 6);
            bus.blitter.bltcon0 = 0x0100; // D-only clear.
            bus.blitter.bltdpt = 0x0400;
            bus.blitter.start_scheduled((1 << 6) | 2, &bus.mem.chip_ram);

            // E arms the delayed interrupt; the next F slot finishes the
            // engine while one clock of the IRQ delay is still pending.
            for _ in 0..8 {
                bus.advance_chipset(1);
            }
            assert!(!bus.blitter.busy);
            assert_eq!(bus.next_blitter_completion_cck(), None);
            assert_eq!(bus.next_blitter_irq_cck(), Some(1));
            assert_eq!(bus.paula.intreq & crate::chipset::paula::INT_BLIT, 0);
        }

        let irq_instructions = emu.instructions_for_cck(1).max(1);
        let (chunk, deadline) = emu.idle_fast_forward_chunk(super::INSTRUCTIONS_PER_REALTIME_SLICE);
        assert_eq!(
            chunk, irq_instructions,
            "a stopped CPU must nap only as far as the pending INTREQ.BLIT assertion"
        );
        assert_eq!(deadline, Some(1));
    }

    #[test]
    fn stopped_cpu_fast_forward_ends_at_an_audio_dma_block_end_interrupt() {
        use crate::chipset::paula::INT_AUD0;

        // Channel 0 plays a 16-word block from DMA: its interrupt comes
        // once per block, 2 * 16 * 124 colour clocks apart, and nothing
        // else is due in between. The CPU is stopped a few words into a
        // block, with the start-up interrupt already acknowledged.
        let prepare = || {
            let mut emu = emulator_stopped_waiting_for_vblank(0x2700);
            {
                let bus = emu.machine.bus_mut();
                bus.custom_write(0x0A0, 2, 0x0000); // AUD0LCH
                bus.custom_write(0x0A2, 2, 0x2000); // AUD0LCL
                bus.custom_write(0x0A4, 2, 16); // AUD0LEN
                bus.custom_write(0x0A6, 2, 124); // AUD0PER
                bus.custom_write(0x0A8, 2, 0); // AUD0VOL
                bus.custom_write(0x096, 2, 0x8201); // DMACON: SET DMAEN AUD0EN
                bus.advance_cpu_idle_devices(4 * 227 + 3 * 248);
                assert_ne!(bus.paula.intreq & INT_AUD0, 0, "start-up interrupt");
                bus.custom_write(0x09C, 2, u64::from(INT_AUD0));
                assert_eq!(bus.paula.intreq & INT_AUD0, 0);
            }
            emu
        };

        // Where Paula raises the block-end interrupt, one colour clock at
        // a time.
        let mut reference = prepare();
        let raised_at = {
            let bus = reference.machine.bus_mut();
            let mut left = 2 * 16 * 124 + 2 * 227;
            while bus.paula.intreq & INT_AUD0 == 0 {
                assert!(left > 0, "no block-end interrupt");
                bus.advance_cpu_idle_devices(1);
                left -= 1;
            }
            bus.emulated_cck()
        };

        // The fast-forward must stop there too, wherever in the block each
        // nap starts: an interrupt raised inside a nap is only seen when
        // the nap is over.
        let mut emu = prepare();
        let cap = super::INSTRUCTIONS_PER_REALTIME_SLICE;
        let mut idle = true;
        let mut naps = 0;
        while emu.bus().paula.intreq & INT_AUD0 == 0 {
            emu.run_one_step_mode(&mut idle, cap, true).unwrap();
            assert!(emu.machine.stopped());
            naps += 1;
            assert!(
                naps < 100_000,
                "the stopped CPU never reached the interrupt"
            );
        }
        assert_eq!(
            emu.bus().emulated_cck(),
            raised_at,
            "the nap that crossed the block end should have ended at the interrupt"
        );
    }

    #[test]
    fn stopped_cpu_fast_forward_ends_at_each_interrupt_of_a_starting_audio_channel() {
        use crate::chipset::paula::INT_AUD0;

        // DMA is switched on with the CPU already in STOP. A one-word block
        // interrupts on the first start-up word and then at every word
        // start, the first of them two DMA slots and a word away.
        let prepare = || {
            let mut emu = emulator_stopped_waiting_for_vblank(0x2700);
            let bus = emu.machine.bus_mut();
            bus.custom_write(0x0A4, 2, 1); // AUD0LEN
            bus.custom_write(0x0A6, 2, 124); // AUD0PER
            bus.custom_write(0x096, 2, 0x8201); // DMACON: SET DMAEN AUD0EN
            emu
        };
        let acknowledge = |emu: &mut super::Emulator| {
            emu.machine
                .bus_mut()
                .custom_write(0x09C, 2, u64::from(INT_AUD0));
        };

        let mut reference = prepare();
        let mut emu = prepare();
        let cap = super::INSTRUCTIONS_PER_REALTIME_SLICE;
        let mut idle = true;
        for interrupt in 0..4 {
            let bus = reference.machine.bus_mut();
            let mut left = 4 * 227 + 2 * 248;
            while bus.paula.intreq & INT_AUD0 == 0 {
                assert!(left > 0, "interrupt {interrupt} never came");
                bus.advance_cpu_idle_devices(1);
                left -= 1;
            }
            let raised_at = bus.emulated_cck();
            while emu.bus().paula.intreq & INT_AUD0 == 0 {
                emu.run_one_step_mode(&mut idle, cap, true).unwrap();
                assert!(emu.machine.stopped());
            }
            assert_eq!(
                emu.bus().emulated_cck(),
                raised_at,
                "the nap should have ended at interrupt {interrupt}"
            );
            acknowledge(&mut reference);
            acknowledge(&mut emu);
        }
    }

    #[test]
    fn a_jit_cpu_parked_in_stop_naps_no_further_than_the_next_device_event() {
        use crate::chipset::cia::{REG_CRA, REG_ICR, REG_TAHI, REG_TALO};

        let mut emu = emulator_stopped_waiting_for_vblank(0x2700);
        emu.set_cpu_jit(true);
        {
            let bus = emu.machine.bus_mut();
            bus.cia_b.write(REG_TALO, 100);
            bus.cia_b.write(REG_TAHI, 0);
            bus.cia_b.write(REG_ICR, 0x81);
            bus.cia_b.write(REG_CRA, 0x09);
        }
        let deadline = emu.bus().next_cia_event_cck().expect("timer A is due");
        let before = emu.bus().emulated_cck();
        // The flag is clear after the slice that executed STOP and at the
        // start of every real-time quantum.
        let mut idle = false;
        emu.run_one_step(&mut idle, super::INSTRUCTIONS_PER_REALTIME_SLICE)
            .unwrap();
        let napped = emu.bus().emulated_cck() - before;
        assert!(
            (1..=u64::from(deadline)).contains(&napped),
            "napped {napped} colour clocks past an event due in {deadline}"
        );
        assert!(emu.machine.stopped());
    }

    #[test]
    fn a_jit_cpu_wakes_from_stop_at_the_vertical_blank() {
        let mut emu = emulator_stopped_waiting_for_vblank(0x2000);
        emu.set_cpu_jit(true);
        emu.machine.bus_mut().agnus.vpos = 300;
        let mut idle = false;
        // The slice that wakes the CPU goes on to run a whole batch of the
        // program, so only a CPU still in STOP says anything about the nap.
        while emu.machine.stopped() {
            let line = emu.bus().agnus.vpos;
            assert!(
                line >= 300 || line == 0,
                "still asleep on line {line} after the frame wrap"
            );
            emu.run_one_step(&mut idle, super::INSTRUCTIONS_PER_REALTIME_SLICE)
                .unwrap();
        }
    }

    #[test]
    fn a_single_step_carries_a_stopped_cpu_to_its_wake_up_interrupt() {
        let mut emu = emulator_stopped_waiting_for_vblank(0x2000);
        let retired = emu.retired_instructions();

        emu.debug_step_instructions(1).unwrap();

        // The step ran the VERTB interrupt's arrival, its exception, and
        // the handler's first instruction -- exactly one instruction, in
        // the place control went -- rather than standing still on a CPU
        // that executes nothing.
        assert!(!emu.machine.stopped(), "the interrupt should have woken it");
        assert_eq!(emu.retired_instructions(), retired + 1);
        assert_eq!(emu.machine.pc(), 0x00F8_0048); // the handler's RTE
    }

    #[test]
    fn the_control_and_gdb_steps_carry_a_stopped_cpu_the_same_way() {
        // Every debugger surface agrees on where a step from STOP lands,
        // so a session driven over the control protocol or by GDB reads
        // the same as the window's Step button.
        let mut emu = emulator_stopped_waiting_for_vblank(0x2000);
        let retired = emu.retired_instructions();
        emu.debug_step_realtime_past_stop().unwrap();
        assert!(!emu.machine.stopped());
        assert_eq!(emu.retired_instructions(), retired + 1);
        assert_eq!(emu.machine.pc(), 0x00F8_0048);

        let mut emu = emulator_stopped_waiting_for_vblank(0x2000);
        let retired = emu.retired_instructions();
        let mut cpu_idle = false;
        emu.debug_step_for_gdb_past_stop(&mut cpu_idle).unwrap();
        assert!(!emu.machine.stopped());
        assert_eq!(emu.retired_instructions(), retired + 1);
        assert_eq!(emu.machine.pc(), 0x00F8_0048);
        // The caller's idle flag describes the running CPU it got back,
        // so its next step does not fast-forward as if still parked.
        assert!(!cpu_idle);
    }

    #[test]
    fn stepping_a_stopped_cpu_that_never_wakes_still_returns() {
        // Interrupts masked in SR: no interrupt can reach the CPU, so the
        // step gives up at its bound and leaves the machine stopped where
        // the hardware itself is stuck.
        let mut emu = emulator_stopped_waiting_for_vblank(0x2700);
        let retired = emu.retired_instructions();
        let frames = emu.bus().emulated_frames();

        emu.debug_step_instructions(1).unwrap();

        assert!(emu.machine.stopped(), "nothing can wake a masked CPU");
        assert_eq!(emu.retired_instructions(), retired);
        // Bounded: the step advanced device time looking for a wake-up,
        // but only as far as the two-frame budget allows.
        assert!(
            emu.bus().emulated_frames() <= frames + 2,
            "step ran past its bound: {} -> {}",
            frames,
            emu.bus().emulated_frames()
        );
    }

    #[test]
    fn step_over_runs_the_callee_and_stops_after_the_call() {
        let mut emu = emulator_with_call_program();
        assert_eq!(emu.machine.pc(), 0x00F8_0010);
        emu.debug_step_over(10_000).unwrap();
        // The subroutine ran to completion (D1=2) and we stopped at the
        // instruction after the BSR, before it executed (D0 still 0).
        assert_eq!(emu.machine.pc(), 0x00F8_0012);
        assert_eq!(emu.machine.d(1), 2);
        assert_eq!(emu.machine.d(0), 0);
    }

    #[test]
    fn step_over_a_non_call_is_a_plain_single_step() {
        let mut emu = emulator_with_call_program();
        emu.debug_step_over(10_000).unwrap(); // over the BSR -> at $F80012
        emu.debug_step_over(10_000).unwrap(); // MOVEQ is not a call: single step
        assert_eq!(emu.machine.pc(), 0x00F8_0014);
        assert_eq!(emu.machine.d(0), 1);
    }

    #[test]
    fn conditional_breakpoint_fires_during_execution() {
        use crate::debugger::{BreakCond, CondOp, CondOperand};
        let mut emu = emulator_with_call_program();
        // Break at the subroutine entry only when D1 == 0 (true on first
        // entry; the callee sets D1=2 afterwards).
        emu.machine.ui_set_breakpoint(
            0x00F8_0020,
            Some(BreakCond {
                lhs: CondOperand::Data(1),
                op: CondOp::Eq,
                rhs: CondOperand::Imm(0),
            }),
            0,
        );
        let mut stopped = false;
        for _ in 0..32 {
            emu.debug_step_instructions(1).unwrap();
            if emu.machine.ui_debug_stop_pending() {
                stopped = true;
                break;
            }
        }
        assert!(stopped, "conditional breakpoint did not fire");
        assert_eq!(emu.machine.pc(), 0x00F8_0020);
        assert!(emu.machine.take_ui_debug_stop().is_some());
    }

    #[test]
    fn watchpoint_catches_a_bitplane_dma_fetch_of_the_watched_word() {
        use crate::debugger::{DebugStop, WatchSource};
        let mut emu = emulator_with_call_program();
        emu.bus_mut().mem.overlay = false;
        // Watch a chip-RAM word and point bitplane 1 at it, then let a
        // frame's display DMA run. A fetch changes nothing, so only the
        // per-channel read attribution can see this at all.
        assert!(emu.machine.ui_toggle_watch_access(
            0x60000,
            None,
            None,
            crate::debugger::WatchAccess::Read,
        ));
        {
            let bus = emu.bus_mut();
            bus.custom_write(0x0E0, 4, 0x0006_0000); // BPL1PT = $60000
            bus.custom_write(0x100, 2, 0x1200); // BPLCON0: 1 plane, lores
            bus.custom_write(0x092, 2, 0x0038); // DDFSTRT
            bus.custom_write(0x094, 2, 0x00D0); // DDFSTOP
            bus.custom_write(0x08E, 2, 0x2C81); // DIWSTRT
            bus.custom_write(0x090, 2, 0xF4C1); // DIWSTOP
            bus.custom_write(0x096, 2, 0x8300); // DMACON SET DMAEN|BPLEN
        }
        let mut stop = None;
        // Display DMA only runs inside the vertical window, so give it
        // whole frames rather than an instruction budget.
        for _ in 0..3 {
            emu.step_frame().unwrap();
            if let Some(s) = emu.machine.take_ui_debug_stop() {
                stop = Some(s);
                break;
            }
        }
        match stop {
            Some(DebugStop::Watch {
                source, old, new, ..
            }) => {
                assert_eq!(source, WatchSource::Bitplane(0));
                assert_eq!(old, new, "a fetch must not be reported as a change");
            }
            other => panic!("expected a bitplane-attributed watch stop, got {other:?}"),
        }
    }

    #[test]
    fn a_pc_qualified_watch_ignores_writes_from_other_instructions() {
        use crate::debugger::WatchSource;
        let mut emu = emulator_with_call_program();
        emu.bus_mut().mem.overlay = false;
        // Qualify on a PC that never executes: the blitter write below
        // still lands, but no stop belongs to that instruction.
        assert!(emu.machine.ui_toggle_watch_qualified(
            0x60000,
            Some(WatchSource::Cpu),
            Some(0x00F8_0F00)
        ));
        {
            let bus = emu.bus_mut();
            bus.custom_write(0x096, 2, 0x8240);
            bus.custom_write(0x040, 2, 0x01F0);
            bus.custom_write(0x042, 2, 0x0000);
            bus.custom_write(0x044, 2, 0xFFFF);
            bus.custom_write(0x046, 2, 0xFFFF);
            bus.custom_write(0x074, 2, 0xBEEF);
            bus.custom_write(0x054, 4, 0x0006_0000);
            bus.custom_write(0x058, 2, 0x0041);
        }
        for _ in 0..64 {
            emu.debug_step_instructions(1).unwrap();
            assert!(
                emu.machine.take_ui_debug_stop().is_none(),
                "a PC-qualified watch must not fire for another writer"
            );
        }
        assert_eq!(
            emu.bus().peek_word_any(0x60000),
            0xBEEF,
            "the blit still ran"
        );
    }

    #[test]
    fn watchpoint_attributes_blitter_writes_and_honours_filters() {
        use crate::debugger::{DebugStop, WatchSource};
        let mut emu = emulator_with_call_program();
        emu.bus_mut().mem.overlay = false;
        assert!(emu.machine.ui_toggle_watch(0x60000));

        // A 1x1 D-only blit (LF = A, ADAT latched) into the watched word,
        // with blitter DMA enabled.
        {
            let bus = emu.bus_mut();
            bus.custom_write(0x096, 2, 0x8240); // DMACON SET DMAEN|BLTEN
            bus.custom_write(0x040, 2, 0x01F0); // BLTCON0: USED, LF=$F0 (D=A)
            bus.custom_write(0x042, 2, 0x0000); // BLTCON1
            bus.custom_write(0x044, 2, 0xFFFF); // BLTAFWM
            bus.custom_write(0x046, 2, 0xFFFF); // BLTALWM
            bus.custom_write(0x074, 2, 0xBEEF); // BLTADAT
            bus.custom_write(0x054, 4, 0x0006_0000); // BLTDPT
            bus.custom_write(0x058, 2, 0x0041); // BLTSIZE: 1 row x 1 word
        }
        let mut stop = None;
        for _ in 0..64 {
            emu.debug_step_instructions(1).unwrap();
            if let Some(s) = emu.machine.take_ui_debug_stop() {
                stop = Some(s);
                break;
            }
        }
        match stop {
            Some(DebugStop::Watch { source, new, .. }) => {
                assert_eq!(source, WatchSource::Blitter);
                assert_eq!(new, 0xBEEF);
            }
            other => panic!("expected a blitter-attributed watch stop, got {other:?}"),
        }

        // A CPU-filtered watch swallows the same blitter write.
        let mut emu = emulator_with_call_program();
        emu.bus_mut().mem.overlay = false;
        assert!(emu
            .machine
            .ui_toggle_watch_filtered(0x60000, Some(WatchSource::Cpu)));
        {
            let bus = emu.bus_mut();
            bus.custom_write(0x096, 2, 0x8240);
            bus.custom_write(0x040, 2, 0x01F0);
            bus.custom_write(0x042, 2, 0x0000);
            bus.custom_write(0x044, 2, 0xFFFF);
            bus.custom_write(0x046, 2, 0xFFFF);
            bus.custom_write(0x074, 2, 0xBEEF);
            bus.custom_write(0x054, 4, 0x0006_0000);
            bus.custom_write(0x058, 2, 0x0041);
        }
        for _ in 0..64 {
            emu.debug_step_instructions(1).unwrap();
            assert!(
                emu.machine.take_ui_debug_stop().is_none(),
                "cpu-filtered watch must swallow a blitter write"
            );
        }
        assert_eq!(emu.bus().peek_word_any(0x60000), 0xBEEF);
    }

    #[test]
    fn reverse_continue_lands_on_a_watchpoint_hit() {
        use crate::timetravel::ReverseOutcome;
        // NOP, NOP, MOVE.W #$1234,$60000.L, NOPs, BRA.S *.
        let mut rom = vec![0u8; crate::memory::ROM_SIZE];
        let put = |mem: &mut [u8], off: usize, word: u16| {
            mem[off..off + 2].copy_from_slice(&word.to_be_bytes());
        };
        put(&mut rom, 0x10, 0x4E71);
        put(&mut rom, 0x12, 0x4E71);
        put(&mut rom, 0x14, 0x33FC);
        put(&mut rom, 0x16, 0x1234);
        put(&mut rom, 0x18, 0x0006);
        put(&mut rom, 0x1A, 0x0000);
        put(&mut rom, 0x1C, 0x4E71);
        put(&mut rom, 0x1E, 0x4E71);
        put(&mut rom, 0x20, 0x60FE);
        let mut chip_ram = vec![0u8; 512 * 1024];
        chip_ram[0..4].copy_from_slice(&0x0000_4000u32.to_be_bytes());
        chip_ram[4..8].copy_from_slice(&0x00F8_0010u32.to_be_bytes());
        let bus = crate::bus::Bus::new(
            crate::memory::Memory {
                chip_ram,
                slow_ram: Vec::new(),
                mb_ram: Vec::new(),
                accel_ram: Vec::new(),
                rom,
                overlay: false,
                zorro: crate::zorro::ZorroChain::default(),
                extended_rom: Vec::new(),
                extended_rom_base: 0,
                wcs: Vec::new(),
                wcs_write_protected: false,
            },
            crate::chipset::paula::Paula::new(
                Box::new(crate::serial::NullSerialSink),
                Box::new(crate::audio::NullSink),
            ),
            crate::floppy::FloppyController::default(),
        );
        let mut emu = super::Emulator::new(
            bus,
            crate::config::CpuModel::M68000,
            false,
            Default::default(),
            crate::config::PacingBudget::Cycles,
            2,
            false,
        )
        .unwrap();
        emu.enable_time_travel(64, 1);
        emu.debug_ensure_time_travel_anchor().unwrap();
        assert!(emu.machine.ui_toggle_watch(0x60000));

        // Run forward well past the write, draining the forward stop.
        for _ in 0..12 {
            emu.debug_step_instructions(1).unwrap();
        }
        assert_eq!(emu.bus().peek_word_any(0x60000), 0x1234);
        let _ = emu.machine.take_ui_debug_stop();
        let here = emu.retired_instructions();

        // Reverse-continue lands just after the watched write, with the
        // watch hit as the reason.
        match emu.tt_reverse_continue().unwrap() {
            ReverseOutcome::Found((pos, reason)) => {
                assert!(pos < here, "landed at {pos}, started at {here}");
                assert!(
                    reason.contains("Watch $060000") && reason.contains("0000->1234"),
                    "{reason}"
                );
                // At the landing boundary the write has just retired.
                assert_eq!(emu.bus().peek_word_any(0x60000), 0x1234);
                assert_eq!(emu.machine.pc() & 0x00FF_FFFF, 0x00F8_001C);
            }
            other => panic!("expected a watch landing, got {other:?}"),
        }
        // Beam traps survive the timeline jump (adopt_ui_debug_state).
        emu.bus_mut().ui_arm_beam_trap_once(100, None);
        let _ = emu.tt_reverse_step(1).unwrap();
        assert_eq!(emu.bus().ui_beam_traps().len(), 1);
    }

    #[test]
    fn run_to_beam_stops_at_the_position_with_a_beam_stop() {
        use crate::debugger::DebugStop;
        let mut emu = emulator_with_call_program();
        let start_vpos = emu.bus().agnus.vpos;
        let target = (start_vpos + 3).min(u32::from(u16::MAX)) as u16;
        let reached = emu.debug_run_to_beam(target, Some(40), 100_000).unwrap();
        assert!(reached, "beam target three lines ahead must be reachable");
        match emu.machine.take_ui_debug_stop() {
            Some(DebugStop::Beam { vpos, hpos }) => {
                assert_eq!(vpos, target);
                assert_eq!(hpos, 40);
            }
            other => panic!("expected a beam stop, got {other:?}"),
        }
        // The machine stopped at (or just past) the trap position, and the
        // one-shot trap is gone.
        let bus = emu.bus();
        assert!(
            (bus.agnus.vpos, bus.agnus.hpos) >= (u32::from(target), 40),
            "beam should be at or past the target, is ({}, {})",
            bus.agnus.vpos,
            bus.agnus.hpos
        );
        assert!(bus.ui_beam_traps().is_empty());
    }

    #[test]
    fn exception_catchpoint_stops_on_trap_entry() {
        use crate::debugger::DebugStop;
        let mut emu = emulator_with_trap_program();
        assert!(emu.machine.ui_toggle_catch(32)); // TRAP #0
        let mut stopped = false;
        for _ in 0..64 {
            emu.debug_step_instructions(1).unwrap();
            if emu.machine.ui_debug_stop_pending() {
                stopped = true;
                break;
            }
        }
        assert!(stopped, "TRAP #0 catchpoint did not fire");
        match emu.machine.take_ui_debug_stop() {
            Some(
                stop @ DebugStop::Exception {
                    vector,
                    pc,
                    fault_pc,
                },
            ) => {
                assert_eq!((vector, pc), (32, 0x00F8_0030));
                // The stop names the TRAP itself, though the CPU stacked
                // the PC of the instruction after it.
                assert_eq!(fault_pc, Some(0x00F8_0012));
                assert_eq!(
                    stop.describe(),
                    "Caught TRAP #0 (vector 32) at $F80012, handler $F80030"
                );
            }
            other => panic!("expected an exception stop, got {other:?}"),
        }
        // The machine sits in the trap handler.
        assert_eq!(emu.machine.pc() & 0x00FF_FFFF, 0x00F8_0030);
        assert_eq!(
            emu.machine.ui_last_exception_stop(),
            Some(crate::debugger::CaughtException {
                vector: 32,
                handler: 0x00F8_0030,
                fault_pc: Some(0x00F8_0012),
            })
        );
    }

    /// Step `emu` until a debug stop is pending; panics past `budget`.
    fn step_to_debug_stop(emu: &mut super::Emulator, budget: usize) -> crate::debugger::DebugStop {
        for _ in 0..budget {
            emu.debug_step_instructions(1).unwrap();
            if emu.machine.ui_debug_stop_pending() {
                return emu.machine.take_ui_debug_stop().unwrap();
            }
        }
        panic!("no debug stop within {budget} instructions");
    }

    /// Decode the exception frame at A7 of `emu`, stopped at a handler's
    /// entry, the way the DAP adapter does.
    #[cfg(feature = "dap")]
    fn decode_frame_at_a7(
        emu: &super::Emulator,
        vector: u16,
    ) -> crate::debuginfo::unwind::ExceptionFrame {
        use crate::debuginfo::unwind::{decode_exception_frame, FrameStyle};
        let style = FrameStyle::for_cpu(&format!("{:?}", emu.machine.cpu_type()));
        let read = |addr: u32, len: usize| emu.machine.debug_read_memory(addr, len);
        decode_exception_frame(
            style,
            vector,
            emu.machine.a(7),
            &mut |a| Some(u16::from_be_bytes(read(a, 2).try_into().ok()?)),
            &mut |a| Some(u32::from_be_bytes(read(a, 4).try_into().ok()?)),
        )
        .unwrap_or_else(|| panic!("{style:?} frame for vector {vector} did not decode"))
    }

    #[test]
    fn exception_catch_reports_the_faulting_instruction_not_the_stacked_prefetch_pc() {
        use crate::debugger::DebugStop;
        // F80010 MOVEA.L #$1001,A0 / F80016 MOVE.W (A0),D0: a word read at
        // an odd address, which only the 68000 and 68010 fault.
        let mut emu = emulator_with_rom_program(
            crate::config::CpuModel::M68000,
            &[
                (0x10, 0x207C),
                (0x12, 0x0000),
                (0x14, 0x1001),
                (0x16, 0x3010),
                (0x18, 0x60FE),
            ],
            3,
        );
        assert!(emu.machine.ui_toggle_catch(3));
        let stop = step_to_debug_stop(&mut emu, 64);
        assert!(
            matches!(
                stop,
                DebugStop::Exception {
                    vector: 3,
                    pc: 0x00F8_0030,
                    fault_pc: Some(0x00F8_0016),
                }
            ),
            "{stop:?}"
        );
        #[cfg(feature = "dap")]
        {
            let frame = decode_frame_at_a7(&emu, 3);
            assert_eq!(frame.access, Some(0x1001));
            assert_eq!(frame.sr, 0x2700);
            // The group 0 frame stacks the prefetch address, past the opcode.
            assert!(
                (0x00F8_0018..=0x00F8_0020).contains(&frame.stacked_pc),
                "stacked PC ${:06X}",
                frame.stacked_pc
            );
            assert_eq!(emu.machine.a(7).wrapping_add(frame.size), 0x4000);
        }
    }

    #[test]
    fn exception_catch_and_its_frame_on_every_cpu_model() {
        use crate::config::CpuModel;
        use crate::debugger::DebugStop;
        for model in [
            CpuModel::M68000,
            CpuModel::M68010,
            CpuModel::M68020,
            CpuModel::M68030,
            CpuModel::M68040,
            CpuModel::M68060,
        ] {
            // F80010 ILLEGAL: the short frame (format $0 from the 68010).
            let mut emu = emulator_with_rom_program(model, &[(0x10, 0x4AFC), (0x12, 0x60FE)], 4);
            assert!(emu.machine.ui_toggle_catch(4));
            let stop = step_to_debug_stop(&mut emu, 64);
            assert!(
                matches!(
                    stop,
                    DebugStop::Exception {
                        vector: 4,
                        pc: 0x00F8_0030,
                        fault_pc: Some(0x00F8_0010),
                    }
                ),
                "{model:?}: {stop:?}"
            );
            #[cfg(feature = "dap")]
            {
                let frame = decode_frame_at_a7(&emu, 4);
                assert_eq!(frame.sr, 0x2700, "{model:?}");
                assert_eq!(frame.stacked_pc, 0x00F8_0010, "{model:?}");
                assert_eq!(frame.access, None, "{model:?}");
                assert_eq!(
                    emu.machine.a(7).wrapping_add(frame.size),
                    0x4000,
                    "{model:?}"
                );
            }

            // F80010 MOVEA.L #$1001,A0 / F80016 JMP (A0): a jump to an odd
            // address, which faults on every model with its long
            // bus/address error frame.
            let mut emu = emulator_with_rom_program(
                model,
                &[
                    (0x10, 0x207C),
                    (0x12, 0x0000),
                    (0x14, 0x1001),
                    (0x16, 0x4ED0),
                    (0x18, 0x60FE),
                ],
                3,
            );
            assert!(emu.machine.ui_toggle_catch(3));
            let stop = step_to_debug_stop(&mut emu, 64);
            // The 68000 and 68010 take the fault inside the JMP, before the
            // fetch at the target starts, so the stop names the JMP
            // (measured on an A500: vAmigaTS addrerr28). From the 68020 on
            // the faulting access is the first opcode fetch at the target,
            // and the stop names the target.
            let expected_fault_pc = match model {
                CpuModel::M68000 | CpuModel::M68010 => 0x00F8_0016,
                _ => 0x1001,
            };
            assert!(
                matches!(
                    stop,
                    DebugStop::Exception {
                        vector: 3,
                        pc: 0x00F8_0030,
                        fault_pc: Some(fault_pc),
                    } if fault_pc == expected_fault_pc
                ),
                "{model:?}: {stop:?}"
            );
            #[cfg(feature = "dap")]
            {
                let frame = decode_frame_at_a7(&emu, 3);
                assert_eq!(frame.sr, 0x2700, "{model:?}");
                // The 68040 and 68060 record the fetch address word-aligned.
                assert_eq!(frame.access.map(|a| a & !1), Some(0x1000), "{model:?}");
                assert_eq!(
                    emu.machine.a(7).wrapping_add(frame.size),
                    0x4000,
                    "{model:?}"
                );
            }
        }
    }

    #[test]
    fn an_interrupt_in_master_mode_leaves_its_frame_on_the_master_stack() {
        use crate::debugger::DebugStop;
        // F80010 BRA.S *, with the vertical blank enabled.
        let mut emu =
            emulator_with_rom_program(crate::config::CpuModel::M68020, &[(0x10, 0x60FE)], 27);
        assert!(!emu.bus_mut().custom_write(0x09A, 2, 0xC020));
        // Interrupt stack at $70000, then master mode on a stack at $74000.
        assert!(emu.machine.debug_set_register(16, 0x2000));
        assert!(emu.machine.debug_set_register(15, 0x0007_0000));
        assert!(emu.machine.debug_set_register(16, 0x3000));
        assert!(emu.machine.debug_set_register(15, 0x0007_4000));
        assert_eq!(emu.machine.msp(), Some(0x0007_4000));
        assert!(emu.machine.ui_toggle_catch(27));
        let stop = step_to_debug_stop(&mut emu, 200_000);
        assert!(
            matches!(
                stop,
                DebugStop::Exception {
                    vector: 27,
                    pc: 0x00F8_0030,
                    fault_pc: None,
                }
            ),
            "{stop:?}"
        );
        // The handler runs on the interrupt stack, above a format $1
        // throwaway frame; the real frame is on the master stack.
        assert_eq!(emu.machine.a(7), 0x0006_FFF8);
        assert_eq!(emu.machine.msp(), Some(0x0007_3FF8));
        #[cfg(feature = "dap")]
        {
            use crate::debuginfo::unwind::{locate_exception_frame, FrameStyle};
            let read = |addr: u32, len: usize| emu.machine.debug_read_memory(addr, len);
            let frame = locate_exception_frame(
                FrameStyle::Formatted,
                27,
                emu.machine.a(7),
                emu.machine.msp(),
                &mut |a| Some(u16::from_be_bytes(read(a, 2).try_into().ok()?)),
                &mut |a| Some(u32::from_be_bytes(read(a, 4).try_into().ok()?)),
            )
            .unwrap();
            assert_eq!((frame.at, frame.format), (0x0007_3FF8, Some(0)));
            assert_eq!(frame.at.wrapping_add(frame.size), 0x0007_4000);
            assert_eq!(frame.sr & 0x3000, 0x3000, "stacked SR {:04X}", frame.sr);
            assert_eq!(frame.stacked_pc, 0x00F8_0010);
        }
        // A 68000 has no master stack.
        let emu = emulator_with_trap_program();
        assert_eq!(emu.machine.msp(), None);
    }

    #[test]
    fn exception_catchpoint_stops_on_vblank_interrupt() {
        use crate::debugger::DebugStop;
        let mut emu = emulator_with_call_program();
        {
            let bus = emu.bus_mut();
            // Vector 27 (autovector level 3) -> a handler parked in ROM.
            bus.mem.chip_ram[27 * 4..27 * 4 + 4].copy_from_slice(&0x00F8_0014u32.to_be_bytes());
            // Enable master + VERTB interrupts.
            assert!(!bus.custom_write(0x09A, 2, 0xC020));
        }
        // The reset SR masks all interrupt levels (IPL 7); open the mask so
        // the level-3 vertical blank can be recognized.
        assert!(emu.machine.debug_set_register(16, 0x2000));
        assert!(emu.machine.ui_toggle_catch(27));
        let mut stopped = false;
        for _ in 0..200_000 {
            emu.debug_step_instructions(1).unwrap();
            if emu.machine.ui_debug_stop_pending() {
                stopped = true;
                break;
            }
        }
        assert!(
            stopped,
            "VERTB catchpoint did not fire within budget: frames={} pc={:08X} sr={:04X}",
            emu.bus().emulated_frames(),
            emu.machine.pc(),
            emu.machine.sr(),
        );
        match emu.machine.take_ui_debug_stop() {
            Some(DebugStop::Exception {
                vector,
                pc,
                fault_pc,
            }) => {
                assert_eq!(vector, 27);
                // Stopped at the handler's entry, before it executes.
                assert_eq!(pc, 0x00F8_0014);
                // An interrupt arrives between instructions: none raised it.
                assert_eq!(fault_pc, None);
            }
            other => panic!("expected an exception stop, got {other:?}"),
        }
    }

    #[test]
    fn copper_step_advances_one_instruction_at_a_time() {
        let mut emu = emulator_with_call_program();
        // WAIT v2 / MOVE / WAIT v4 / MOVE / end: each step has bounded
        // work, and the WAITs park the Copper between steps.
        {
            let bus = emu.bus_mut();
            let cop1 = 0x0300usize;
            let words: [u16; 10] = [
                0x0201, 0xFFFE, // WAIT v>=2
                0x0180, 0x0111, // MOVE COLOR00
                0x0401, 0xFFFE, // WAIT v>=4
                0x0182, 0x0222, // MOVE COLOR01
                0xFFFF, 0xFFFE, // end of list
            ];
            for (idx, word) in words.iter().enumerate() {
                bus.mem.chip_ram[cop1 + idx * 2..cop1 + idx * 2 + 2]
                    .copy_from_slice(&word.to_be_bytes());
            }
            bus.agnus.dmacon |= 0x0280; // DMAEN | COPEN
            bus.copper.jump(cop1 as u32);
        }
        let before = emu.bus().copper_instructions_retired();
        assert!(emu.debug_step_copper(50_000).unwrap());
        let after_one = emu.bus().copper_instructions_retired();
        assert!(
            after_one > before,
            "copper step must retire at least one instruction"
        );
        // Stepping again advances further (the machine pauses at CPU
        // instruction boundaries, so each step retires one or more).
        assert!(emu.debug_step_copper(50_000).unwrap());
        assert!(emu.bus().copper_instructions_retired() > after_one);
    }

    #[test]
    fn run_to_beam_budget_exhaustion_disarms_the_one_shot() {
        let mut emu = emulator_with_call_program();
        // A tiny budget cannot reach a position a full frame away.
        let reached = emu.debug_run_to_beam(200, None, 4).unwrap();
        assert!(!reached);
        assert!(
            emu.bus().ui_beam_traps().is_empty(),
            "an unreached run-to trap must not stay armed"
        );
    }

    #[test]
    fn step_out_returns_to_the_caller() {
        let mut emu = emulator_with_call_program();
        emu.debug_step_instructions(1).unwrap(); // execute the BSR -> inside callee
        assert_eq!(emu.machine.pc(), 0x00F8_0020);
        emu.debug_step_out(10_000).unwrap();
        // Returned to the instruction after the call; the callee body ran.
        assert_eq!(emu.machine.pc(), 0x00F8_0012);
        assert_eq!(emu.machine.d(1), 2);
    }

    #[test]
    fn save_state_load_resets_live_audio_queue_for_new_timeline() {
        let resets = std::rc::Rc::new(std::cell::RefCell::new(0));
        let mut emu = emulator_with_audio(Box::new(ResetTrackingAudio {
            resets: std::rc::Rc::clone(&resets),
        }));
        let path = std::env::temp_dir().join(format!(
            "copperline-emulator-audio-reset-{}.clstate",
            std::process::id()
        ));

        emu.save_state(&path).unwrap();
        emu.load_state(&path).unwrap();

        assert_eq!(*resets.borrow(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[derive(Default)]
    struct RunaheadProbe {
        pushed: std::cell::Cell<u64>,
    }

    struct RunaheadProbeSink(std::rc::Rc<RunaheadProbe>);

    impl crate::audio::AudioSink for RunaheadProbeSink {
        fn push(&mut self, _left: f32, _right: f32) {
            self.0.pushed.set(self.0.pushed.get() + 1);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn runahead_restore_rewinds_machine_state_and_keeps_positions_monotonic() {
        let mut emu = emulator_with_audio(Box::new(RunaheadProbeSink(std::rc::Rc::new(
            RunaheadProbe::default(),
        ))));
        emu.step_frame().unwrap();
        let retired_at_anchor = emu.retired_instructions;
        let blob = emu.runahead_snapshot().unwrap();

        // Advance past the anchor and leave a marker in chip RAM.
        emu.step_frame().unwrap();
        assert!(emu.retired_instructions > retired_at_anchor);
        emu.bus_mut().mem.chip_ram[0x2000] = 0xAB;

        emu.runahead_restore(&blob).unwrap();
        assert_eq!(
            emu.bus().mem.chip_ram[0x2000],
            0,
            "writes after the anchor are rolled back by the restore"
        );
        assert!(
            emu.retired_instructions >= retired_at_anchor,
            "the position coordinate stays monotonic across an anchor restore"
        );
    }

    #[test]
    fn local_snapshots_keep_only_the_original_unverified_cd_mount() {
        use crate::cdrom::host::tests::unreadable_descriptor_image;
        use crate::timetravel::ReverseOutcome;
        let mut emu = emulator_with_audio(Box::new(crate::audio::NullSink));
        let mut drive = crate::akiko::Akiko::new();
        drive.insert_disc(unreadable_descriptor_image());
        emu.bus_mut().akiko = Some(drive);
        let anchor = emu.runahead_snapshot().unwrap();
        emu.runahead_restore(&anchor).unwrap();
        emu.enable_time_travel(64, 1);
        emu.debug_ensure_time_travel_anchor().unwrap();
        emu.debug_step_instructions(3).unwrap();
        assert!(matches!(
            emu.tt_reverse_step(1).unwrap(),
            ReverseOutcome::Found(_)
        ));
        assert!(matches!(
            emu.tt_rewind_step().unwrap(),
            ReverseOutcome::Found(_)
        ));
        let mut bytes = [0; crate::cdrom::DATA_SECTOR_BYTES];
        emu.bus_mut()
            .cd_image_mut()
            .unwrap()
            .read_data_sector(3, &mut bytes)
            .unwrap();
        assert_eq!(&bytes[..2], &[3, 0x10]);
        // Portable states cannot borrow the live mount.
        let file = emu.save_state_bytes().unwrap();
        assert!(emu.load_state_bytes(&file).is_err());
        emu.runahead_restore(&anchor).unwrap();
        emu.bus_mut().cd_image_mut().unwrap().release_host_drive();
        assert!(emu.runahead_restore(&anchor).is_err());
        emu.bus_mut()
            .akiko
            .as_mut()
            .unwrap()
            .insert_disc(unreadable_descriptor_image());
        assert!(emu.runahead_restore(&anchor).is_err());
    }

    /// The run-ahead anchor sits inside a field (here a mid-field quantum
    /// stands in for a step the guest held open, or the slice past a
    /// boundary). A restore that rebuilt the capture the way a save-state
    /// load does blocked that field, so a burst could end with no completed
    /// field to present (#1065). The rollback form keeps it.
    #[test]
    fn runahead_restore_keeps_the_anchor_field_presentable() {
        let mut emu = emulator_with_audio(Box::new(crate::audio::NullSink));
        assert!(emu.step_runahead_frame().unwrap());
        emu.step_frame().unwrap();
        assert!(emu.bus().frame_render_available());
        assert_ne!(
            emu.bus().agnus.vpos,
            0,
            "the anchor must fall inside a field"
        );
        let anchor_field = emu.bus().emulated_frames();
        let blob = emu.runahead_snapshot().unwrap();

        assert!(emu.step_runahead_frame().unwrap());
        emu.runahead_restore(&blob).unwrap();
        assert!(
            emu.bus().frame_render_available(),
            "the last completed field survives the restore"
        );

        assert!(emu.step_runahead_frame().unwrap());
        assert_eq!(emu.bus().emulated_frames(), anchor_field + 1);
        assert!(
            emu.bus().frame_render_available(),
            "the field in progress at the anchor completes presentable"
        );
    }

    /// A speculative run-ahead frame is a whole field, not a CPU-budget
    /// quantum: it ends in the slice that crossed the next field boundary.
    #[test]
    fn runahead_frame_step_ends_just_past_the_next_field_boundary() {
        let mut emu = emulator_with_audio(Box::new(crate::audio::NullSink));
        emu.step_frame().unwrap();
        for _ in 0..3 {
            let field = emu.bus().emulated_frames();
            assert!(emu.step_runahead_frame().unwrap());
            assert_eq!(emu.bus().emulated_frames(), field + 1);
            assert_eq!(
                emu.bus().agnus.vpos,
                0,
                "the step stops on the first line of the new field"
            );
        }
    }

    /// Paula's host output preferences: volume percent, mono, stereo
    /// separation, filter override.
    type HostAudioPrefs = (u8, bool, f32, crate::config::AudioFilterMode);

    fn host_audio_prefs(emu: &super::Emulator) -> HostAudioPrefs {
        let paula = &emu.bus().paula;
        (
            paula.output_volume_percent(),
            paula.mono_output(),
            paula.stereo_separation(),
            paula.led_filter_mode(),
        )
    }

    fn set_host_audio_prefs(emu: &mut super::Emulator, prefs: HostAudioPrefs) {
        let (volume, mono, separation, filter) = prefs;
        let bus = emu.bus_mut();
        bus.set_output_volume_percent(volume);
        bus.paula.set_mono_output(mono);
        bus.paula.set_stereo_separation(separation);
        bus.paula.set_led_filter_mode(filter);
    }

    #[test]
    fn host_audio_preferences_survive_every_restore_path() {
        use crate::config::AudioFilterMode;
        // Neither the defaults nor each other, so a restore that reset a
        // preference or took it from the snapshot shows up as a mismatch.
        let at_snapshot = (60, false, 0.5, AudioFilterMode::Off);
        let live = (37, true, 0.25, AudioFilterMode::On);
        let mut emu = emulator_with_audio(Box::new(crate::audio::NullSink));
        emu.step_frame().unwrap();
        set_host_audio_prefs(&mut emu, at_snapshot);
        let file = emu.save_state_bytes().unwrap();
        let rewind = emu.snapshot_blob().unwrap();
        let runahead = emu.runahead_snapshot().unwrap();
        let rollback = emu.netplay_snapshot().unwrap();
        set_host_audio_prefs(&mut emu, live);

        emu.load_state_bytes(&file).unwrap();
        assert_eq!(host_audio_prefs(&emu), live, "state load");
        let pos = emu.retired_instructions;
        emu.restore_blob(&rewind, pos).unwrap();
        assert_eq!(host_audio_prefs(&emu), live, "rewind");
        emu.runahead_restore(&runahead).unwrap();
        assert_eq!(host_audio_prefs(&emu), live, "run-ahead restore");
        emu.netplay_restore(&rollback).unwrap();
        assert_eq!(host_audio_prefs(&emu), live, "netplay rollback");
        // The carried override also drives the effective filter, not just
        // the setting the menu reads back.
        assert!(emu.bus().paula.led_filter_enabled());
    }

    #[test]
    fn netplay_snapshot_ignores_host_output_preferences() {
        let mut emu = emulator_with_audio(Box::new(crate::audio::NullSink));
        emu.step_frame().unwrap();
        let before = emu.netplay_snapshot().unwrap();
        // Peers checksum these bytes: a local volume, channel mode, or width
        // change must not read as a desync.
        emu.bus_mut().set_output_volume_percent(20);
        emu.bus_mut().paula.set_mono_output(true);
        emu.bus_mut().paula.set_stereo_separation(0.4);
        assert_eq!(emu.netplay_snapshot().unwrap(), before);
    }

    #[test]
    fn speculative_audio_is_withheld_from_the_sink() {
        let probe = std::rc::Rc::new(RunaheadProbe::default());
        let mut emu = emulator_with_audio(Box::new(RunaheadProbeSink(probe.clone())));
        emu.set_runahead_speculative(true);
        emu.step_frame().unwrap();
        assert_eq!(probe.pushed.get(), 0);

        emu.set_runahead_speculative(false);
        emu.step_frame().unwrap();
        assert!(probe.pushed.get() > 0, "committed output flows again");
    }

    #[test]
    fn speculative_frames_do_not_inflate_committed_frame_statistics() {
        let mut emu = emulator_with_audio(Box::new(crate::audio::NullSink));
        emu.step_frame().unwrap();
        let committed = emu.stats.frames;

        emu.set_runahead_speculative(true);
        emu.step_frame().unwrap();
        assert_eq!(emu.stats.frames, committed);

        emu.set_runahead_speculative(false);
        emu.step_frame().unwrap();
        assert_eq!(emu.stats.frames, committed + 1);
    }

    #[test]
    fn audio_debug_taps_survive_a_runahead_restore() {
        let mut emu = emulator_with_audio(Box::new(crate::audio::NullSink));
        emu.step_frame().unwrap();
        let blob = emu.runahead_snapshot().unwrap();
        emu.bus_mut().paula.toggle_channel_muted(2);
        emu.runahead_restore(&blob).unwrap();
        assert!(emu.bus().paula.channel_muted(2));
    }
}
