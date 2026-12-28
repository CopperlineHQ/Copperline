// SPDX-License-Identifier: GPL-3.0-or-later

//! The CPU's event horizon: the earliest moment something other than the
//! CPU changes state the CPU can observe without touching a device -- an
//! interrupt request on its way to the IPL pins, guest memory written by a
//! bus master, a request for the bus. A halted CPU's `STOP` fast-forward
//! naps to it and a `[cpu] jit` batch runs up to it; both read this one
//! function, so a source added here bounds both. Split out of `bus.rs` for
//! size; this is the same `Bus`, with full access to its private state.

use super::*;
use crate::zorro_device::DeviceDeadline;

/// Fail-safe horizon for a device that cannot predict its next event (see
/// [`DeviceDeadline::Unknown`]): about 18 microseconds, so a host-driven
/// arrival is seen within a few instructions of time, as the `[cpu] jit`
/// batch ceiling always bounded it.
pub(crate) const UNPREDICTABLE_DEVICE_CAP_CCK: u32 = 64;

/// Horizon while a serial sink with a live host input side (TCP, pty, the
/// browser channel) is attached: it can start a reception at any wall-clock
/// moment. 256 cck is about 72 microseconds, well under one character time
/// even at 115200 baud (about 10 x 31 cck), so a byte arriving from the host
/// mid-nap raises RBF and wakes the CPU before a second byte can complete and
/// overrun Paula's one-word receive buffer.
pub(crate) const SERIAL_LIVE_CAP_CCK: u32 = 256;

/// See [`Bus::cpu_event_horizon`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EventHorizon {
    /// Colour clocks from now to the earliest such event, at least 1, or
    /// `None` when no source has anything scheduled. Unpredictable sources
    /// contribute their fail-safe cap.
    pub cck: Option<u32>,
    /// True when every source predicted its next event, so nothing can
    /// happen before `cck`. False when some source is host-driven or has no
    /// deadline model: `cck` then holds a fail-safe cap rather than a bound.
    pub exact: bool,
}

impl EventHorizon {
    fn bound(&mut self, cck: Option<u32>) {
        if let Some(cck) = cck {
            let cck = cck.max(1);
            self.cck = Some(self.cck.map_or(cck, |earliest| earliest.min(cck)));
        }
    }

    fn deadline(&mut self, deadline: DeviceDeadline) {
        match deadline {
            DeviceDeadline::Idle => {}
            DeviceDeadline::In(cck) => self.bound(Some(cck)),
            DeviceDeadline::Unknown => self.unpredictable(UNPREDICTABLE_DEVICE_CAP_CCK),
        }
    }

    fn unpredictable(&mut self, cap_cck: u32) {
        self.exact = false;
        self.bound(Some(cap_cck));
    }
}

impl Bus {
    /// The earliest moment, in colour clocks from now, at which any device
    /// can raise an interrupt the CPU would see, write guest memory, or ask
    /// for the bus, with no CPU access in between (see the module comment).
    ///
    /// The frame structure is left to the callers: the `STOP` fast-forward
    /// also stops at the frame wrap and the display-start snapshot line,
    /// and a JIT batch at the end of the scanline.
    pub(crate) fn cpu_event_horizon(&self) -> EventHorizon {
        self.cpu_event_horizon_before(None)
    }

    /// [`Self::cpu_event_horizon`] for a caller that takes the minimum of
    /// the result and `before` colour clocks. An event at or past `before`
    /// cannot change that minimum, so a source whose search costs time in
    /// proportion to the distance may stop looking there and report either
    /// nothing or a time not earlier than `before`. Every event earlier
    /// than `before` is reported exactly as the unbounded horizon reports
    /// it.
    pub(crate) fn cpu_event_horizon_before(&self, before: Option<u32>) -> EventHorizon {
        let mut horizon = EventHorizon {
            cck: None,
            exact: true,
        };
        // A physical plugin can request the bus from its very next tick.
        #[cfg(feature = "wasm-boards")]
        if self.buster.wasm_slots != 0 {
            horizon.unpredictable(1);
        }
        // CIA timer and alarm events, and a staged interrupt's arrival at
        // Paula's external request input.
        horizon.bound(self.next_cia_event_cck());
        horizon.bound(self.next_cia_b_tod_alarm_cck());
        // An interrupt already latched in INTREQ but still inside its
        // IPL-pin recognition pipe is invisible to the CPU right now.
        horizon.bound(self.next_irq_visible_cck());
        horizon.bound(self.next_copper_wakeup_cck_before(before));
        horizon.bound(self.next_blitter_completion_cck());
        horizon.bound(self.next_blitter_irq_cck());
        horizon.bound(self.next_audio_irq_cck());
        horizon.bound(self.next_pot_event_cck());
        horizon.bound(self.floppy.next_insert_cck());
        horizon.bound(self.floppy.next_completion_cck(self.agnus.dmacon));
        horizon.bound(self.floppy.next_sync_irq_cck(self.agnus.dmacon));
        horizon.bound(self.floppy.next_index_pulse_cck());
        horizon.bound(self.next_serial_event_cck());
        if self.paula.serial.can_produce_input() {
            horizon.unpredictable(SERIAL_LIVE_CAP_CCK);
        }
        horizon.bound(self.next_keyboard_event_cck());
        // Each controller and board on its own: one that cannot predict
        // adds its fail-safe cap without hiding the others' deadlines.
        for deadline in self.storage_deadlines() {
            horizon.deadline(deadline);
        }
        horizon
    }

    /// When each storage controller and expansion board next changes
    /// state on its own -- a timed drive presenting data or completing, a
    /// delayed controller interrupt, a CD frame -- so a CPU halted in STOP
    /// waiting for it does not nap past it. A Zorro board without a
    /// deadline model reports [`DeviceDeadline::Unknown`].
    pub fn storage_deadlines(&self) -> impl Iterator<Item = DeviceDeadline> + '_ {
        use crate::zorro_device::ZorroDevice;
        [
            self.gayle.as_ref().and_then(|g| g.next_drive_event_cck()),
            self.ide_a4000
                .as_ref()
                .and_then(|ide| ide.next_drive_event_cck()),
            self.sdmac.as_ref().and_then(|s| s.next_event_cck()),
            // The CDTV drive's subcode clock and play cadence: a guest
            // asleep between subcode bytes is woken by each one.
            self.cdtv
                .as_ref()
                .and_then(crate::cdtv::CdtvController::next_event_cck),
            self.buster_pending().then_some(1),
        ]
        .into_iter()
        .map(DeviceDeadline::from_cck)
        .chain(self.akiko.as_ref().map(crate::akiko::Akiko::next_deadline))
        .chain(self.devices.iter().map(ZorroDevice::next_deadline))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zorro_device::BoardDevice;

    fn horizon_bus() -> Bus {
        let mut bus = super::super::tests::empty_bus();
        bus.agnus.dmacon = 0;
        bus
    }

    #[test]
    fn a_machine_with_only_predictable_sources_has_an_exact_horizon() {
        let bus = horizon_bus();
        assert!(bus.cpu_event_horizon().exact);
    }

    #[cfg(feature = "cd32-fmv")]
    #[test]
    fn a_board_with_no_deadline_model_fails_safe() {
        let mut bus = horizon_bus();
        let fmv = crate::cd32_fmv::Cd32Fmv::new(vec![0; 256 * 1024]).unwrap();
        bus.attach_devices(vec![BoardDevice::Cd32Fmv(Box::new(fmv))]);
        let horizon = bus.cpu_event_horizon();
        assert!(!horizon.exact, "an unknown board makes the horizon a cap");
        assert_eq!(horizon.cck, Some(UNPREDICTABLE_DEVICE_CAP_CCK));
    }

    #[test]
    fn an_idle_board_leaves_the_horizon_as_it_was() {
        let mut bus = horizon_bus();
        let before = bus.cpu_event_horizon();
        bus.attach_devices(vec![BoardDevice::Z3660(crate::z3660::Z3660::new())]);
        assert_eq!(bus.cpu_event_horizon(), before);
    }

    /// Beam positions before, on and after the lines the waits below name,
    /// across the low-byte wrap at line $100 and at the end of a line.
    const BEAMS: [(u32, u32); 8] = [
        (0x10, 0x00),
        (0x4F, 0xD0),
        (0x50, 0x10),
        (0x50, 0x30),
        (0x50, 0xDE),
        (0x51, 0x00),
        (0x100, 0x20),
        (0x137, 0xE0),
    ];

    /// WAITs with a full mask, a horizontal-only mask, a masked horizontal
    /// and a masked vertical position.
    fn copper_waits() -> [CopperWait; 6] {
        [
            CopperWait::new(0x5021, 0xFFFE),
            CopperWait::new(0x2C01, 0xFFFE),
            CopperWait::new(0xFC01, 0xFFFE),
            CopperWait::new(0x0029, 0x80FE),
            CopperWait::new(0x5021, 0xFFF0),
            CopperWait::new(0x8001, 0x7FFE),
        ]
    }

    #[test]
    fn a_bounded_copper_wait_search_finds_every_nearer_position() {
        let mut bus = horizon_bus();
        for (vpos, hpos) in BEAMS {
            bus.agnus.vpos = vpos;
            bus.agnus.hpos = hpos;
            for wait in copper_waits() {
                let exact = bus.cck_until_copper_wait_position(wait);
                for before in [1, 2, 16, 64, 227, 1000, 100_000] {
                    let bounded = bus.cck_until_copper_wait_position_before(wait, Some(before));
                    match exact {
                        Some(cck) if cck < before => assert_eq!(
                            bounded,
                            Some(cck),
                            "beam {vpos:#x},{hpos:#x} {wait:?} before {before}"
                        ),
                        _ => assert!(
                            bounded.is_none_or(|cck| cck >= before),
                            "beam {vpos:#x},{hpos:#x} {wait:?} before {before}: {bounded:?}"
                        ),
                    }
                }
            }
        }
    }

    /// A JIT batch ends at the batch ceiling or the end of the line at the
    /// latest, so its horizon searches for the Copper's wake-up no further
    /// than that. The result is the full horizon cut at those two.
    #[test]
    fn the_jit_horizon_is_the_full_horizon_cut_at_the_line_and_the_ceiling() {
        let mut bus = horizon_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
        for (vpos, hpos) in BEAMS {
            bus.agnus.vpos = vpos;
            bus.agnus.hpos = hpos;
            for wait in copper_waits() {
                bus.copper.wait(wait);
                let full = [
                    Some(JIT_BATCH_CEILING_CCK),
                    bus.cpu_event_horizon().cck,
                    bus.agnus.cck_until_line_ticks(1),
                ]
                .into_iter()
                .flatten()
                .min()
                .unwrap_or(1)
                .max(1);
                assert_eq!(
                    bus.jit_event_horizon_cck(),
                    full,
                    "beam {vpos:#x},{hpos:#x} {wait:?}"
                );
            }
        }
    }

    fn put_words(bus: &mut Bus, at: usize, words: &[u16]) {
        for (index, word) in words.iter().enumerate() {
            let at = at + index * 2;
            bus.mem.chip_ram[at..at + 2].copy_from_slice(&word.to_be_bytes());
        }
    }

    /// Colour clocks from now to the Copper's own interrupt request.
    fn step_to_copper_interrupt(bus: &mut Bus) -> u32 {
        let mut cck = 0;
        while bus.paula.intreq & INT_COPER == 0 {
            bus.advance_chipset(1);
            cck += 1;
            assert!(cck < 200_000, "the list never reached its MOVE to INTREQ");
        }
        cck
    }

    /// Looking past display writes must not put the horizon behind an
    /// interrupt the list raises after them. Without the look-ahead a running
    /// Copper is polled every two colour clocks, so the request may already
    /// be one old when it is noticed; the look-ahead may not add to that.
    #[test]
    fn the_copper_look_ahead_never_passes_an_interrupt_the_list_raises() {
        let mut random = 0x9E37_79B9u32;
        let mut next = |below: u32| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random % below
        };
        let mut looked_ahead = 0;
        for case in 0..6_000 {
            let mut bus = horizon_bus();
            bus.set_cpu_short_bus_cycle(true);
            let vpos = 0x40 + next(8);
            let mut list = Vec::new();
            for _ in 0..next(40) {
                list.extend(match next(10) {
                    0 => [((vpos + next(3)) << 8 | next(0xE0) | 1) as u16, 0xFFFE],
                    1 => [(next(0xE0) | 1) as u16, 0x00FE],
                    2 => [0x01FE, 0],
                    3 => [0x0092, 0x0038],
                    _ => [(0x0180 + next(32) * 2) as u16, 0x0123],
                });
            }
            list.extend([0x009C, 0x8010, 0xFFFF, 0xFFFE]);
            put_words(&mut bus, 0x1000, &list);
            bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
            bus.agnus.vpos = vpos;
            bus.agnus.hpos = next(226);
            bus.copper.jump(0x1000);
            for _ in 0..next(60) {
                bus.advance_chipset(1);
            }
            if bus.paula.intreq & INT_COPER != 0 {
                continue;
            }
            let Some(horizon) = bus.next_copper_wakeup_cck() else {
                continue;
            };
            bus.set_cpu_short_bus_cycle(false);
            let polled = bus.next_copper_wakeup_cck().unwrap();
            looked_ahead += u32::from(horizon > polled);
            let raised = step_to_copper_interrupt(&mut bus);
            assert!(
                horizon <= raised + 1,
                "case {case}: horizon {horizon}, raised after {raised}: {list:04X?}"
            );
        }
        assert!(looked_ahead > 2_000, "{looked_ahead}");
    }

    /// A blit may write into the part of the list that was looked at, so
    /// while one runs the Copper is polled as if there were no look-ahead.
    #[test]
    fn the_copper_look_ahead_waits_for_a_blit_that_could_rewrite_the_list() {
        let mut bus = horizon_bus();
        bus.set_cpu_short_bus_cycle(true);
        // Colour writes, whose first words the blit turns into MOVEs to
        // INTREQ from the fourth on.
        let mut list = [0x0180, 0x8010].repeat(40);
        list.extend([0xFFFF, 0xFFFE]);
        put_words(&mut bus, 0x1000, &list);
        bus.agnus.vpos = 0x40;
        bus.agnus.hpos = 0x20;
        bus.copper.jump(0x1000);
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BLTEN;
        assert!(bus.next_copper_wakeup_cck().unwrap() > 100);
        for (register, value) in [
            (0x040, 0x01F0), // D = A
            (0x042, 0x0000),
            (0x044, 0xFFFF),
            (0x046, 0xFFFF),
            (0x054, 0x0000),
            (0x056, 0x100C),
            (0x066, 0x0002),
            (0x074, 0x009C),
            (0x058, (30 << 6) | 1),
        ] {
            bus.write_custom_word_from(register, value, BeamWriteSource::Cpu);
        }
        assert!(bus.blitter.busy);
        while bus.blitter.busy && bus.paula.intreq & INT_COPER == 0 {
            let horizon = bus.next_copper_wakeup_cck().unwrap();
            assert!(horizon <= 2, "{horizon}");
            bus.advance_chipset(1);
        }
        assert_ne!(bus.paula.intreq & INT_COPER, 0, "raised under the blit");
    }

    /// So does a disk read, and the 68000 keeps the short steps throughout.
    #[test]
    fn the_copper_look_ahead_is_off_under_disk_dma_and_on_a_68000() {
        let mut bus = horizon_bus();
        put_words(&mut bus, 0x1000, &[0x0180, 0x0123].repeat(40));
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_DSKEN;
        bus.copper.jump(0x1000);
        assert_eq!(bus.next_copper_wakeup_cck(), Some(2));
        bus.set_cpu_short_bus_cycle(true);
        assert!(bus.next_copper_wakeup_cck().unwrap() > 100);
        // With DF0 selected, two writes arm DSKLEN.
        bus.floppy.write_prb(0xF7);
        assert!(!bus.floppy.write_dsklen(0x8001, 0));
        assert!(!bus.floppy.write_dsklen(0x8001, 0));
        assert!(bus.floppy.dma_active(bus.agnus.dmacon));
        assert_eq!(bus.next_copper_wakeup_cck(), Some(2));
    }

    #[test]
    fn an_unknown_device_does_not_hide_a_known_deadline() {
        use DeviceDeadline::*;
        // In either order: the fail-safe cap joins the known deadlines,
        // it does not replace them.
        for deadlines in [[Unknown, In(1), Idle], [In(1), Unknown, Idle]] {
            let mut horizon = EventHorizon {
                cck: None,
                exact: true,
            };
            for deadline in deadlines {
                horizon.deadline(deadline);
            }
            assert_eq!(horizon.cck, Some(1));
            assert!(!horizon.exact);
        }
        assert_eq!(DeviceDeadline::from_cck(None), Idle);
        assert_eq!(DeviceDeadline::from_cck(Some(0)), In(1));
    }
}
