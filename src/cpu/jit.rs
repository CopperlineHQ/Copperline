// SPDX-License-Identifier: GPL-3.0-or-later

//! Instruction-budgeted CPU execution, synchronized at hardware deadlines.

use super::*;

/// State exists only while the core owns a batch. Persistent fractional clocks
/// move back to M68kMachine before any caller can save or roll back the machine.
#[derive(Clone, Copy)]
pub(super) enum JitBatchTiming {
    /// No deferred prefix: bill the instruction directly after run_batch.
    Single,
    /// Code fetched from chip or slow RAM: no deferred prefix and no boundary
    /// checks. Bus accesses still arbitrate and advance the beam as they land;
    /// the batch's CPU clocks are billed in one lump after run_batch.
    Lump,
    Multiple(JitTiming),
}

#[derive(Clone, Copy)]
pub(super) struct JitTiming {
    retired: u32,
    observed_retired: u32,
    clocks: u32,
    cck: u32,
    clocks_per_cck: u32,
    clock_carry: u32,
    divisor_q16: u32,
    carry_q16: u32,
    bus_checkpoint: u32,
    deadline: u64,
    sync: bool,
    /// Completed-instruction count when the batch fetched opcode or extension
    /// words from the shared bus. That instruction finishes in this batch;
    /// the next boundary returns to the host.
    fetch_retired: Option<u32>,
    /// Interrupt level the CPU would see, and whether an NMI, a slice
    /// preemption or the hardware deadline ends the batch. Local instructions
    /// cannot change any of them, so the boundary hook compares these instead
    /// of re-reading the chipset; a shared-bus access or prefix flush marks
    /// them stale.
    irq_level: u8,
    host_stop: bool,
    stop_state_stale: bool,
    /// Nothing cached above can end the batch: the state is fresh, no
    /// interrupt is pending at any level, the host has no stop and no
    /// shared-bus fetch is waiting to finish. The boundary hook then has
    /// only `jit_bus_boundary` to look at. Cleared with every
    /// `stop_state_stale`.
    quiet: bool,
    /// Instruction budget the batch was started with.
    budget: u32,
    /// Colour clocks a run of IDE data-register cycles has used, and the
    /// CPU clocks billed between them, that the chipset has not been given
    /// yet (`CpuBus::jit_data_port_cycle`). Whatever could observe the
    /// difference settles them first (`CpuBus::settle_jit_data_port`).
    owed_cck: u32,
    /// The part of `owed_cck` after the run's last data cycle.
    owed_since_data: u32,
    /// The data cycles' colour clocks not yet set against the clocks of the
    /// instruction that made them, as `bus_checkpoint` does for cycles the
    /// bus has advanced.
    data_cck: u32,
    /// A data cycle landed since the last instruction boundary, which has
    /// to check that the batch may go on.
    data_cycle: bool,
    /// The batch made a data cycle, or left the register latched for one.
    data_port_used: bool,
}

impl JitTiming {
    /// Bill the instructions completed since the last call, up to
    /// `retired`, against `on_bus` colour clocks their accesses have already
    /// used. Returns the colour clocks left to advance.
    fn bill(&mut self, retired: u32, on_bus: u32, bus: &mut Bus) -> u32 {
        let instructions = retired.saturating_sub(self.retired);
        let total =
            u64::from(instructions) * u64::from(self.divisor_q16) + u64::from(self.carry_q16);
        let clocks = (total >> 16) as u32;
        self.carry_q16 = (total & 0xffff) as u32;
        self.clocks += clocks;
        let overlap = bus.take_cpu_bus_overlap_clocks();
        let clocks = clocks.saturating_sub(overlap) + self.clock_carry;
        let cck = clocks / self.clocks_per_cck;
        self.clock_carry = clocks % self.clocks_per_cck;
        self.cck += cck;
        self.retired = retired;
        if self.sync {
            cck.saturating_sub(on_bus)
        } else {
            0
        }
    }

    /// [`Self::bill`] inside a data run: the clocks join those owed.
    fn bill_owed(&mut self, retired: u32, bus: &mut Bus) {
        if retired <= self.retired {
            return;
        }
        let bus_cck = bus.slice_bus_advanced_cck();
        let on_bus =
            bus_cck.saturating_sub(self.bus_checkpoint) + std::mem::take(&mut self.data_cck);
        self.bus_checkpoint = bus_cck;
        let cck = self.bill(retired, on_bus, bus);
        self.owed_cck += cck;
        self.owed_since_data += cck;
    }

    /// Whether the rest of the batch's instruction budget still starts its
    /// last instruction before the deadline, as the budget did when
    /// `M68kMachine::jit_batch_budget` derived it. The core may retire all
    /// of it without another boundary call, so a batch whose data cycles
    /// have used up that margin has to end here.
    fn budget_meets_deadline(&self, now: u64) -> bool {
        let now = now + u64::from(self.owed_cck);
        if now >= self.deadline {
            return false;
        }
        let clocks = (self.deadline - now).saturating_mul(u64::from(self.clocks_per_cck))
            - u64::from(self.clock_carry);
        let before_last = u64::from(self.budget.saturating_sub(self.retired).saturating_sub(1))
            * u64::from(self.divisor_q16)
            + u64::from(self.carry_q16);
        before_last >> 16 < clocks
    }
}

#[cfg(test)]
impl JitTiming {
    pub(super) fn set_test_deadline(&mut self, deadline: u64, budget: u32) {
        self.deadline = deadline;
        self.budget = budget;
    }

    /// Bill every instruction one colour clock.
    pub(super) fn set_test_clock(&mut self) {
        self.clocks_per_cck = 1;
        self.sync = true;
    }
}

/// What a bus access under the batch path is doing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum JitAccess {
    Read,
    Fetch,
    Write,
}

/// The pending interrupt level and host stop condition for a batch boundary.
/// The level includes a source inside a masked-source pulse, which INTENA no
/// longer shows. The batch may outlast the pulse: the level is then too high
/// and at worst ends the batch early, where the host looks again.
fn jit_stop_state(bus: &Bus, deadline: u64) -> (u8, bool) {
    let irq_level = bus.chipset_ipl().max(bus.masked_pulse_ipl());
    let host_stop =
        bus.cartridge_nmi_pending() || bus.slice_preempted || bus.emulated_cck() >= deadline;
    (irq_level, host_stop)
}

impl CpuBus {
    pub(super) fn jit_single_instruction_batch(&self) -> bool {
        matches!(self.jit_batch, Some(JitBatchTiming::Single))
    }

    /// Only a deferred-billing batch reads progress or yields mid-batch; the
    /// core skips every boundary call in the others.
    pub(super) fn jit_batch_wants_boundaries(&self) -> bool {
        matches!(self.jit_batch, Some(JitBatchTiming::Multiple(_)))
    }

    /// Whether a read or fetch stays off the shared bus and every device.
    fn jit_plain_access(&self, address: u32, size: usize) -> bool {
        let addr = self.mask(address);
        self.jit_plain_memory(addr, size)
            .unwrap_or_else(|| self.board_plain_rom(addr, size).is_some())
    }

    /// Local RAM and ROM, `None` when `addr` is not memory at all. A write
    /// stops here: one aimed at a board's boot ROM is a device access.
    fn jit_plain_memory(&self, addr: u32, size: usize) -> Option<bool> {
        if self.bus.buster.pending() || self.bus.buster.cpu_locked {
            return Some(false);
        }
        self.classify_plain_memory(addr, size).map(|region| {
            if matches!(region, PlainMemRegion::ZorroRam(..)) {
                return self.bus.buster.revision == crate::buster::Revision::Absent;
            }
            matches!(
                region,
                PlainMemRegion::Rom(_)
                    | PlainMemRegion::OverlayRom(_)
                    | PlainMemRegion::ExtendedRom(_)
                    | PlainMemRegion::MbRam(_)
                    | PlainMemRegion::AccelRam(_)
                    | PlainMemRegion::ZorroRam(..)
            )
        })
    }

    /// The bytes at `addr` inside a configured board's plain boot ROM
    /// (`ZorroDevice::plain_rom`), when the whole access fits in it. The
    /// batch path reads and executes such a ROM as zero-wait local memory,
    /// like Kickstart; the precise loop keeps the board's bus timing and
    /// never asks.
    pub(super) fn board_plain_rom(&self, addr: u32, size: usize) -> Option<&[u8]> {
        if !self.jit_enabled || self.bus.buster.revision != crate::buster::Revision::Absent {
            return None;
        }
        let (crate::zorro::BoardBacking::Device(slot), off) =
            self.bus.mem.zorro.device_region_at(addr, size)?
        else {
            return None;
        };
        let (rom_off, rom) = crate::zorro_device::ZorroDevice::plain_rom(&self.bus.devices[slot])?;
        let start = off.checked_sub(rom_off)? as usize;
        rom.get(start..start.checked_add(size)?)
    }

    /// `fetch` marks an instruction-stream access. The completed prefix is
    /// billed before it like any shared-bus access, but the fetched
    /// instruction may still finish in this batch: the core repeats a fetch
    /// when the host yields between fetch and dispatch, which would bill the
    /// same shared-bus fetch twice. Interrupts and deadlines still yield there.
    #[inline(always)]
    pub(super) fn note_jit_bus_access(&mut self, address: u32, size: usize, access: JitAccess) {
        // A one-instruction batch has no completed prefix before this access,
        // and returns to the host before the next instruction anyway. A lump
        // defers nothing and bills at its end. Every interpreted CPU access
        // passes here, so that common case stays inline.
        if matches!(self.jit_batch, Some(JitBatchTiming::Multiple(_))) {
            self.note_jit_batch_bus_access(address, size, access);
        }
    }

    #[inline(never)]
    fn note_jit_batch_bus_access(&mut self, address: u32, size: usize, access: JitAccess) {
        let fetch = access == JitAccess::Fetch;
        if !match access {
            JitAccess::Write => self.jit_plain_memory(self.mask(address), size) == Some(true),
            JitAccess::Read | JitAccess::Fetch => self.jit_plain_access(address, size),
        } {
            self.flush_jit_batch_prefix();
            self.jit_data_port = None;
            if let Some(JitBatchTiming::Multiple(timing)) = self.jit_batch.as_mut() {
                // The access itself can raise interrupts or move the beam.
                timing.stop_state_stale = true;
                timing.quiet = false;
                if fetch {
                    timing.fetch_retired.get_or_insert(timing.observed_retired);
                    return;
                }
            }
            self.jit_bus_boundary = true;
        }
    }

    /// Record progress cheaply between decoded instructions. The initial
    /// budget already stops at the next hardware deadline; local memory cannot
    /// observe device time before then. Shared-bus accesses flush this prefix
    /// before touching hardware, and the host flushes the final batch count.
    /// This runs before every decoded instruction, so it compares cached state
    /// and touches the chipset only after something marked that state stale.
    #[inline(always)]
    pub(super) fn note_jit_batch_boundary(&mut self, retired: u32, pc: u32, sr: u16) -> bool {
        let Some(batch) = self.jit_batch.as_mut() else {
            return false;
        };
        self.diag_current_pc = pc;
        self.bus.cpu_pc = pc;
        let JitBatchTiming::Multiple(timing) = batch else {
            return false;
        };
        timing.observed_retired = retired;
        // The common case, a run of local instructions with nothing pending.
        if timing.quiet && !self.jit_bus_boundary {
            return false;
        }
        Self::pending_jit_boundary(
            timing,
            &mut self.bus,
            self.jit_bus_boundary,
            retired,
            ((sr >> 8) & 7) as u8,
        )
    }

    // Keep the quiet boundary inline in the core loop. Only this path needs
    // the interrupt mask or the chipset state.
    #[inline(never)]
    fn pending_jit_boundary(
        timing: &mut JitTiming,
        bus: &mut Bus,
        bus_boundary: bool,
        retired: u32,
        interrupt_mask: u8,
    ) -> bool {
        // Always allow progress on entry, including a bring-up interrupt whose
        // vector has not been installed yet. The host applies that guard.
        if retired == 0 {
            return false;
        }
        if bus_boundary || timing.fetch_retired.is_some_and(|at| retired > at) {
            return true;
        }
        if std::mem::take(&mut timing.data_cycle) {
            timing.bill_owed(retired, bus);
            if !timing.budget_meets_deadline(bus.emulated_cck()) {
                return true;
            }
        }
        if timing.stop_state_stale {
            (timing.irq_level, timing.host_stop) = jit_stop_state(bus, timing.deadline);
            timing.stop_state_stale = false;
        }
        timing.quiet = !timing.host_stop && timing.irq_level == 0 && timing.fetch_retired.is_none();
        timing.host_stop || timing.irq_level > interrupt_mask
    }

    /// Remember that the ordinary decode of `addr` just moved a word through
    /// an IDE port's data register and that its DRQ block goes on, so the
    /// batch path may move the block's next words itself
    /// ([`Self::jit_data_port_cycle`]). Anything that has to see each access
    /// or could answer the address in the drive's place declines, and so does
    /// an interrupt still on its way to Paula: the word may have ended one
    /// block and opened the next, and a data run would hold back the device
    /// tick that delivers the INTRQ raised between them.
    pub(super) fn latch_jit_data_port(&mut self, addr: u32) {
        if !matches!(self.jit_batch, Some(JitBatchTiming::Multiple(_)))
            || !self.jit_windows_allowed()
            || self.bus.buster.wired
            || !self.bus.cpu_progress_unobserved()
            || self.bus.mmio_watch_armed()
            || self.bus.mem_watches_armed()
            || self.bus.ide_interrupt_in_flight()
            || crate::envcfg::flag("COPPERLINE_DIAG_GAYLE")
            || !self
                .bus
                .ide_data_port(addr)
                .is_some_and(|port| port.inside_data_block())
        {
            return;
        }
        self.jit_data_port = Some(addr);
        if let Some(JitBatchTiming::Multiple(timing)) = self.jit_batch.as_mut() {
            timing.data_port_used = true;
        }
    }

    #[inline(always)]
    pub(super) fn jit_data_port_read(&mut self, address: u32, size: usize) -> Option<u32> {
        if self.jit_data_port != Some(self.mask(address)) {
            return None;
        }
        self.jit_data_port_cycle(size, None)
    }

    #[inline(always)]
    pub(super) fn jit_data_port_write(&mut self, address: u32, size: usize, value: u32) -> bool {
        self.jit_data_port == Some(self.mask(address))
            && self.jit_data_port_cycle(size, Some(value)).is_some()
    }

    /// One CPU cycle on the latched IDE data register that neither ends the
    /// batch nor advances the chipset yet.
    ///
    /// The access is off the chip bus, and inside a DRQ block it does no
    /// more than step the drive's buffer pointer: INTRQ, the status register
    /// and the drive's next action change only with the word that ends the
    /// block (`AtaBus::within_block`), which takes the ordinary path. No
    /// device event is due before the batch's deadline either. So nothing
    /// can tell whether the beam and the timed devices moved at this cycle
    /// or later, as long as they have moved by the next access that reads
    /// or disturbs them and by the deadline. The cycle's colour clocks are
    /// therefore owed, with the CPU clocks billed between the run's cycles,
    /// at exactly the counts the ordinary path would have advanced; the
    /// boundary after the instruction ends the batch where the ordinary path
    /// would have noticed the deadline.
    fn jit_data_port_cycle(&mut self, size: usize, write: Option<u32>) -> Option<u32> {
        let addr = self.jit_data_port?;
        if size == 4 && addr & 2 != 0 {
            // The registers are four bytes apart: the second word of this
            // access is for the next one.
            return None;
        }
        let Some(JitBatchTiming::Multiple(timing)) = self.jit_batch.as_ref() else {
            return None;
        };
        if timing.owed_cck == 0 {
            // Start of a run: bring the devices up to date the way the
            // ordinary access does.
            self.sample_ipl();
            self.flush_jit_batch_prefix();
            if self.bus.take_devices_wrote_memory() {
                if let Some(dcache) = self.dcache.as_deref_mut() {
                    dcache.clear_all();
                }
            }
        }
        let port = self.bus.ide_data_port(addr)?;
        let value = match write {
            Some(value) => port.write_within_block(size, value).then_some(0),
            None => port.read_within_block(size),
        }?;
        self.note_wait_impure();
        let Some(JitBatchTiming::Multiple(timing)) = self.jit_batch.as_mut() else {
            unreachable!("the batch is still running");
        };
        timing.bill_owed(timing.observed_retired, &mut self.bus);
        let cck = Self::access_words(size) * 2;
        timing.owed_cck += cck;
        timing.owed_since_data = 0;
        timing.data_cck += cck;
        timing.data_cycle = true;
        timing.data_port_used = true;
        timing.quiet = false;
        Some(value)
    }

    /// Give the chipset the colour clocks a data run still owes it. The CPU
    /// clocks not billed yet stay with the batch.
    pub(super) fn settle_jit_data_port(&mut self) {
        let Some(JitBatchTiming::Multiple(timing)) = self.jit_batch.as_mut() else {
            return;
        };
        let owed = std::mem::take(&mut timing.owed_cck);
        if owed == 0 {
            return;
        }
        let since_data = std::mem::take(&mut timing.owed_since_data);
        // Cycles the unbilled instructions have used stay set against them.
        let on_bus = std::mem::take(&mut timing.data_cck)
            + self
                .bus
                .slice_bus_advanced_cck()
                .saturating_sub(timing.bus_checkpoint);
        timing.stop_state_stale = true;
        timing.quiet = false;
        self.bus.advance_cpu_internal_cycles(owed);
        timing.bus_checkpoint = self.bus.slice_bus_advanced_cck().saturating_sub(on_bus);
        let data_end = self.bus.emulated_cck() - u64::from(since_data);
        self.bus.note_hdd_activity_at(data_end);
        self.flush_timed_devices_dcache_coherent();
    }

    pub(super) fn flush_jit_batch_prefix(&mut self) {
        if let Some(JitBatchTiming::Multiple(timing)) = self.jit_batch.as_ref() {
            if timing.observed_retired > timing.retired || timing.owed_cck != 0 {
                self.sync_jit_batch(timing.observed_retired, self.diag_current_pc);
            }
        }
    }

    pub(super) fn sync_jit_batch(&mut self, retired: u32, pc: u32) {
        self.settle_jit_data_port();
        let Some(JitBatchTiming::Multiple(mut timing)) = self.jit_batch.take() else {
            return;
        };
        if retired > timing.retired {
            let on_bus = self
                .bus
                .slice_bus_advanced_cck()
                .saturating_sub(timing.bus_checkpoint);
            let cck = timing.bill(retired, on_bus, &mut self.bus);
            self.bus.advance_cpu_internal_cycles(cck);
            timing.bus_checkpoint = self.bus.slice_bus_advanced_cck();
            self.flush_timed_devices_dcache_coherent();
            timing.stop_state_stale = true;
            timing.quiet = false;
        }
        self.diag_current_pc = pc;
        self.bus.cpu_pc = pc;
        self.jit_batch = Some(JitBatchTiming::Multiple(timing));
    }
}

#[cfg(test)]
impl CpuBus {
    /// Open a multi-instruction batch with no deadline, for hook tests.
    pub(super) fn begin_test_jit_batch(&mut self) {
        self.jit_bus_boundary = false;
        self.jit_batch = Some(JitBatchTiming::Multiple(JitTiming {
            retired: 0,
            observed_retired: 0,
            clocks: 0,
            cck: 0,
            clocks_per_cck: 7,
            clock_carry: 0,
            divisor_q16: JIT_CLOCK_DIVISOR_UNITY,
            carry_q16: 0,
            bus_checkpoint: self.bus.slice_bus_advanced_cck(),
            deadline: u64::MAX,
            sync: false,
            fetch_retired: None,
            irq_level: 0,
            host_stop: false,
            stop_state_stale: true,
            quiet: false,
            budget: u32::MAX,
            owed_cck: 0,
            owed_since_data: 0,
            data_cck: 0,
            data_cycle: false,
            data_port_used: false,
        }));
    }
}

impl M68kMachine {
    /// Convert the next observable hardware deadline to an instruction budget,
    /// retaining both fractional-clock carries. One instruction is the minimum
    /// when a slow configured CPU cannot stop exactly on a colour-clock edge.
    fn jit_batch_budget(&self, remaining: usize, horizon: u32) -> usize {
        if self.jit_clock_divisor_q16 == 0 {
            return remaining.min(JIT_BATCH_INSTRUCTIONS);
        }
        let clocks = u64::from(horizon) * u64::from(self.cpu_clocks_per_cck)
            - u64::from(self.cpu_clock_carry);
        let q16 = (clocks << 16).saturating_sub(u64::from(self.jit_clock_carry_q16));
        let instructions = q16.div_ceil(u64::from(self.jit_clock_divisor_q16)).max(1);
        remaining
            .min(JIT_BATCH_INSTRUCTIONS)
            .min(instructions as usize)
    }

    /// One bounded spare-host-time burst. Local CPU work consumes no chipset
    /// clocks; shared-bus accesses retain arbitration and end the burst.
    /// Restore fractional timing before returning so snapshots never contain
    /// the transient zero divisor. The caller owns the host deadline.
    pub(crate) fn step_jit_spare_slice(&mut self, count: usize) -> Result<CpuStepSlice> {
        if !self.jit_batch_path_active() {
            return Ok(CpuStepSlice {
                instructions: 0,
                cpu_cycles: 0,
                cpu_cck: 0,
                bus_advanced_cck: 0,
                stopped: self.stopped(),
            });
        }
        let saved = (
            self.jit_clock_divisor_q16,
            self.jit_clock_carry_q16,
            self.cpu_clock_carry,
        );
        self.jit_clock_divisor_q16 = 0;
        self.jit_clock_carry_q16 = 0;
        self.cpu_clock_carry = 0;
        let result = self.step_slice_jit(count);
        (
            self.jit_clock_divisor_q16,
            self.jit_clock_carry_q16,
            self.cpu_clock_carry,
        ) = saved;
        result
    }

    /// Fast execution remains a one-clock-per-instruction accelerator model.
    /// In fast RAM and ROM, hardware accesses and interrupts synchronize at
    /// instruction boundaries and direct-memory traces can run until the next
    /// device deadline. Code fetched from chip or slow RAM runs in lump-billed
    /// batches whose interrupt latency is bounded by their size, not modelled.
    pub(super) fn step_slice_jit(&mut self, count: usize) -> Result<CpuStepSlice> {
        // Host-side memory replacement and state adoption happen between
        // slices; cache exclusions must be derived from their new mappings.
        self.bus.jit_cache_exclusions_current = false;
        self.bus.jit_data_port = None;
        self.bus.bus.begin_cpu_slice();
        self.bus.bus.slice_preempted = false;
        self.bus.bus.set_cpu_bus_arbitration_enabled(true);
        self.bus.bus.set_cpu_access_phase_sync(false);
        let (mut instructions, mut cpu_cycles, mut cpu_cck) = (0usize, 0u32, 0u32);
        let mut stopped = false;

        while instructions < count {
            let bus_before = self.bus.bus.slice_bus_advanced_cck();
            if let Some(irq) = self.service_pending_irq_cycles() {
                let clocks = self.jit_scaled_clocks(positive_cpu_cycles(irq.cycles));
                cpu_cycles = cpu_cycles.saturating_add(clocks);
                let cck = self.charge_cpu_clocks_less_bus_overlap(clocks as i32);
                cpu_cck = cpu_cck.saturating_add(cck);
                if self.sync_cck_on {
                    let on_bus = self
                        .bus
                        .bus
                        .slice_bus_advanced_cck()
                        .saturating_sub(bus_before);
                    self.bus
                        .bus
                        .advance_cpu_internal_cycles(cck.saturating_sub(on_bus));
                }
                self.bus.flush_timed_devices_dcache_coherent();
            }
            // Recompute INTREQ on every host boundary, including after RTE.
            // Never leave a stale request latched in the core's batch runner.
            self.cpu.set_irq(0);
            // Code fetched from chip or slow RAM is billed in lumps, without
            // deadline prediction or boundary checks: exact billing there costs
            // host time on every instruction. A spare-time burst still runs one
            // instruction there, because shared-bus accesses end the burst.
            let remaining = count - instructions;
            let local_code = remaining > 1 && self.bus.jit_plain_access(self.cpu.pc, 2);
            let (budget, horizon) = if local_code {
                let horizon = self.bus.bus.jit_event_horizon_cck();
                if self.bus.jit_data_port.is_some()
                    && self.bus.bus.device_batch_limit_cck().is_some()
                {
                    // The state of some device depends on how its time is
                    // divided into ticks.
                    self.bus.jit_data_port = None;
                }
                let budget = if self.bus.jit_data_port.is_some() {
                    // Leave most of the time to the data cycles this batch
                    // is expected to make: each one that lands has to leave
                    // the rest of the budget fitting before the deadline.
                    self.jit_batch_budget(
                        remaining.min(JIT_DATA_RUN_INSTRUCTIONS),
                        (horizon / 4).max(1),
                    )
                } else {
                    self.jit_batch_budget(remaining, horizon)
                };
                (budget as u32, horizon)
            } else if self.jit_clock_divisor_q16 == 0 || self.bus.bus.buster.wired {
                // With a master fitted, an MMIO strobe can raise a request.
                // Shared-code lumps have no per-instruction boundary hook.
                (1, 1)
            } else {
                (remaining.min(JIT_SHARED_BATCH_INSTRUCTIONS) as u32, 1)
            };
            let deferred = local_code && budget > 1;
            self.bus.diag_current_pc = self.cpu.pc;
            self.bus.bus.cpu_pc = self.cpu.pc;
            self.bus.window_offered = false;
            self.bus.jit_bus_boundary = false;
            self.bus.jit_local.clear();
            let bus_checkpoint = self.bus.bus.slice_bus_advanced_cck();
            self.bus.jit_batch = Some(if budget == 1 {
                JitBatchTiming::Single
            } else if !deferred {
                JitBatchTiming::Lump
            } else {
                JitBatchTiming::Multiple(JitTiming {
                    retired: 0,
                    observed_retired: 0,
                    clocks: 0,
                    cck: 0,
                    clocks_per_cck: self.cpu_clocks_per_cck,
                    clock_carry: self.cpu_clock_carry,
                    divisor_q16: self.jit_clock_divisor_q16,
                    carry_q16: self.jit_clock_carry_q16,
                    bus_checkpoint,
                    deadline: self.bus.bus.emulated_cck() + u64::from(horizon),
                    sync: self.sync_cck_on,
                    fetch_retired: None,
                    irq_level: 0,
                    host_stop: false,
                    stop_state_stale: true,
                    quiet: false,
                    budget,
                    owed_cck: 0,
                    owed_since_data: 0,
                    data_cck: 0,
                    data_cycle: false,
                    data_port_used: false,
                })
            });
            let cpu_was_stopped = self.cpu.is_stopped();
            let result = self.cpu.run_batch(&mut self.bus, budget, &[]);
            // The map describes this batch's mappings only: exception
            // entry, interrupt service and the precise loop never use it.
            self.bus.jit_local.clear();
            if !deferred {
                self.bus.jit_data_port = None;
                // There is no completed prefix within a single instruction,
                // and a lump defers none. Avoid constructing/copying deferred
                // timing state and running its boundary checks; bill the
                // batch at its end.
                self.bus.jit_batch = None;
                if result.instructions != 0 {
                    let clocks = self.jit_scaled_clocks(
                        result
                            .instructions
                            .saturating_mul(JIT_CPU_CLOCKS_PER_INSTRUCTION),
                    );
                    let cck = self.charge_cpu_clocks_less_bus_overlap(clocks as i32);
                    cpu_cycles = cpu_cycles.saturating_add(clocks);
                    cpu_cck = cpu_cck.saturating_add(cck);
                    if self.sync_cck_on {
                        let on_bus = self
                            .bus
                            .bus
                            .slice_bus_advanced_cck()
                            .saturating_sub(bus_checkpoint);
                        self.bus
                            .bus
                            .advance_cpu_internal_cycles(cck.saturating_sub(on_bus));
                    }
                    self.bus.flush_timed_devices_dcache_coherent();
                }
                self.bus.diag_current_pc = self.cpu.pc;
                self.bus.bus.cpu_pc = self.cpu.pc;
            } else {
                self.bus.sync_jit_batch(result.instructions, self.cpu.pc);
                let Some(JitBatchTiming::Multiple(timing)) = self.bus.jit_batch.take() else {
                    unreachable!("active multi-instruction JIT batch");
                };
                if !timing.data_port_used {
                    // The transfer has stopped or moved on: the next batch
                    // gets its whole budget again.
                    self.bus.jit_data_port = None;
                }
                self.cpu_clock_carry = timing.clock_carry;
                self.jit_clock_carry_q16 = timing.carry_q16;
                cpu_cycles = cpu_cycles.saturating_add(timing.clocks);
                cpu_cck = cpu_cck.saturating_add(timing.cck);
            }
            instructions = instructions.saturating_add(result.instructions as usize);
            if !self.bus.window_offered {
                self.bus.cache_free_window = None;
                self.bus.cache_free_regions.fill(None);
            }
            if self.bus.icache.is_some() || self.bus.dcache.is_some() {
                self.apply_cacr_updates();
            }

            let bus_before = self.bus.bus.slice_bus_advanced_cck();
            let exception_cycles = match result.exit {
                BatchExit::BudgetExhausted
                | BatchExit::BoundaryRequested
                | BatchExit::WatchedPc { .. } => None,
                BatchExit::Stopped => {
                    if !cpu_was_stopped {
                        self.bus.bus.note_cpu_stop(false);
                    }
                    stopped = true;
                    None
                }
                BatchExit::AlineTrap { .. } => Some(self.cpu.take_aline_exception(&mut self.bus)),
                BatchExit::FlineTrap { opcode } => Some(self.service_fline_trap(opcode)),
                BatchExit::TrapInstruction { trap_num } => {
                    Some(self.cpu.take_trap_exception(&mut self.bus, trap_num))
                }
                BatchExit::Breakpoint { .. } => Some(self.cpu.take_bkpt_exception(&mut self.bus)),
                BatchExit::IllegalInstruction { .. } => {
                    Some(self.cpu.take_illegal_exception(&mut self.bus))
                }
            };
            if let Some(cycles) = exception_cycles {
                instructions += 1;
                let clocks = self.jit_scaled_clocks(
                    positive_cpu_cycles(cycles).saturating_add(JIT_CPU_CLOCKS_PER_INSTRUCTION),
                );
                cpu_cycles = cpu_cycles.saturating_add(clocks);
                let cck = self.charge_cpu_clocks_less_bus_overlap(clocks as i32);
                cpu_cck = cpu_cck.saturating_add(cck);
                if self.sync_cck_on {
                    let on_bus = self
                        .bus
                        .bus
                        .slice_bus_advanced_cck()
                        .saturating_sub(bus_before);
                    self.bus
                        .bus
                        .advance_cpu_internal_cycles(cck.saturating_sub(on_bus));
                }
            }
            if stopped || self.bus.bus.slice_preempted || self.jit_clock_divisor_q16 == 0 {
                break;
            }
        }
        self.bus.flush_timed_devices_dcache_coherent();
        self.bus.bus.set_cpu_bus_arbitration_enabled(false);
        let (bus_advanced_cck, _) = self.bus.bus.take_slice_bus_advance();
        Ok(CpuStepSlice {
            instructions,
            cpu_cycles,
            cpu_cck,
            bus_advanced_cck,
            stopped,
        })
    }
}
