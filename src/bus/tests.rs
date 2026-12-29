// SPDX-License-Identifier: GPL-3.0-or-later

//! Unit tests for the chip bus: split out of `bus.rs` for size, they
//! are the same `bus::tests` module and keep full access to the
//! parent's private items via `super::`.

use super::{
    bitplane_slot_plan_bplcon0_key, bitplane_words_per_row, clipped_display_rows_before_visible,
    display_window_contains_vpos, diw_h_start, diw_h_stop, diw_v_start, diw_v_stop,
    framebuffer_x_for_live_collision_hpos, live_bitplane_collision_bits,
    live_bitplane_collision_pixel_at, live_display_window_x, live_manual_sprite_collision_sources,
    live_playfield_collision_pixel, live_sprite_playfield_collision_bits_in_range,
    live_sprite_source_framebuffer_bounds, live_sprite_source_has_pixels,
    live_sprite_source_pixel_presence, live_sprite_sprite_collision_bits,
    live_sprite_wide_presence, sprite_hstart_for_fmode, visible_start_vpos_for_diw,
    BeamChipRamWrite, BeamRegisterWrite, BeamWriteSource, BitplaneBplcon0Delay, Bus, BusSlotRecord,
    CapturedBitplaneRow, CapturedSpriteLine, ChipBusOwner, CpuBusAccessKind, CpuTraceSlot,
    CpuWaitClass, CpuWaitSample, DeviceClock, DisplaySpriteDmaState, DisplaySpriteLineData,
    FrameBusTrace, LiveCollisionControl, LiveCollisionLineReplay, LiveSpriteCollisionSource,
    PortDevice, RenderRegisterSnapshot, SpriteControlRegisterWrite,
    BLITTER_SLOWDOWN_CPU_MISS_LIMIT, BLTCON0_USE_A, BLTCON0_USE_B, BLTCON0_USE_C, BLTCON0_USE_D,
    BLTCON1_DOFF, BLTCON1_LINE, BPLCON0_ECSENA, BPLCON3_BRDRBLNK, BPLCON3_BRDSPRT,
    BPLCON3_EXTBLKEN, BPLCON3_SPRES_HIRES, BPLCON3_SPRES_SHRES, BUS_EVENT_BLIT_FINAL_D,
    BUS_EVENT_CIAA_IRQ, BUS_EVENT_COPPER_WAKE, BUS_EVENT_DDFSTRT, BUS_EVENT_INTREQ, BUS_EVENT_LOF,
    BUS_EVENT_LOL, BUS_EVENT_SPECIAL, BUS_EVENT_VB, BUS_EVENT_VDIW, BUS_EVENT_VS,
    BUS_RECORD_BLITTER, BUS_RECORD_COPPER, BUS_RECORD_CPU, BUS_RECORD_DISK, BUS_RECORD_SPRITE,
    CPU_WAIT_PC_CAP, DENISE_HPOS_LAG_CCK, DMACON_BLTEN, DMACON_BLTPRI, DMACON_BPLEN, DMACON_SPREN,
    IRQ_SOURCE_BITS, PAL_SPRITE_DMA_FIRST_ACTIVE_VPOS, RENDER_COPPER_WAIT_HPOS_FB0,
    RENDER_DIW_HSTART_FB0, RENDER_MIN_OVERSCAN_START_VPOS, RENDER_VISIBLE_START_VPOS,
    SPRITE_DMA_SLOT1_HPOS, SPRITE_OUTPUT_DELAY_LORES,
};
use crate::audio::AudioSink;
use crate::chipset::agnus::{
    AgnusRevision, AgnusTick, VideoStandard, BEAMCON0_DUAL, BEAMCON0_HARDDIS, BEAMCON0_PAL,
    BEAMCON0_VARBEAMEN, COLORCLOCKS_PER_LINE, NTSC_LONG_COLORCLOCKS_PER_LINE, PAL_LINES,
};
use crate::chipset::blitter::BlitBusAccess;
use crate::chipset::cia::{
    REG_CRA, REG_CRB, REG_DDRA, REG_DDRB, REG_ICR, REG_PRA, REG_PRB, REG_TAHI, REG_TALO, REG_TBHI,
    REG_TBLO, REG_TODHI, REG_TODLO, REG_TODMID,
};
use crate::chipset::copper::{CopperWait, DMACON_COPEN};
use crate::chipset::denise::BPLCON2_RDRAM;
use crate::chipset::denise::{rgb12_to_rgba8, DeniseRevision, DiwHigh, COLOR_TRANSPARENCY_BIT};
use crate::chipset::paula::INT_DSKBLK;
use crate::chipset::paula::{
    pending_ipl, Paula, DMACON_DMAEN, INT_AUD0, INT_BLIT, INT_COPER, INT_EXTER, INT_MASTER,
    INT_PORTS, INT_VERTB, PAULA_CLOCK_HZ,
};
use crate::floppy::{FloppyController, ADF_SIZE};
use crate::memory::Memory;
use crate::serial::SerialSink;
use crate::video::beam::BeamEventIndex;
use crate::video::{bitplane, FB_HEIGHT, FB_PIXELS, FB_WIDTH};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const STANDARD_DIW_HSTART: i32 = 0x81;
const STANDARD_VISIBLE_X0: usize = ((STANDARD_DIW_HSTART - RENDER_DIW_HSTART_FB0) * 2) as usize;
// Mirrors `COLOR_WRITE_HPOS_FB0` in src/video/bitplane.rs. COLORxx writes
// reach Denise's final palette/output phase one lores pixel ahead of
// writes that feed delayed shifter/control paths.
const RENDER_COLOR_WRITE_HPOS_FB0: u32 = 0x35;
static BUS_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[test]
fn full_bus_record_is_exactly_24_bytes_and_owner_only_trace_stays_cheap() {
    assert_eq!(
        std::mem::size_of::<BusSlotRecord>(),
        BusSlotRecord::BYTE_SIZE
    );

    let mut trace = FrameBusTrace::default();
    trace.reset_for_frame(7, 0.140, 4, 16, 1, 2, false);
    assert!(!trace.full());
    assert!(trace.records().is_none());

    trace.reset_for_frame_with_level(
        8,
        0.160,
        4,
        4,
        16,
        1,
        2,
        false,
        true,
        super::FrameRegisterSnapshot::default(),
    );
    assert!(trace.full());
    assert_eq!(trace.records().unwrap().len(), 4 * 16);

    trace.reset_for_frame_with_level(
        9,
        0.180,
        super::FRAME_ANALYZER_MAX_VPOS as u32,
        super::FRAME_ANALYZER_MAX_VPOS as u32,
        1,
        0,
        1,
        false,
        true,
        super::FrameRegisterSnapshot::default(),
    );
    assert_eq!(trace.rows, 2048);
    assert!(trace.record_row(2047).is_some());

    let record = BusSlotRecord {
        reg: 0x1234,
        kind: 2,
        subtype: 3,
        size: 8,
        ipl: 5,
        flags: 0x6789,
        addr: 0xAABB_CCDD,
        data: 0x0123_4567_89AB_CDEF,
        events: 0x1020_3040,
    };
    let mut bytes = Vec::new();
    record.write_to(&mut bytes).unwrap();
    assert_eq!(bytes.len(), BusSlotRecord::BYTE_SIZE);
    assert_eq!(&bytes[0..2], &0x1234u16.to_le_bytes());
    assert_eq!(&bytes[2..6], &[2, 3, 8, 5]);
    assert_eq!(&bytes[6..8], &0x6789u16.to_le_bytes());
    assert_eq!(&bytes[8..12], &0xAABB_CCDDu32.to_le_bytes());
    assert_eq!(&bytes[12..20], &0x0123_4567_89AB_CDEFu64.to_le_bytes());
    assert_eq!(&bytes[20..24], &0x1020_3040u32.to_le_bytes());
}

#[test]
fn full_bus_events_match_ddf_blitter_and_copper_probe_cadence() {
    // The DDF sequencer comparator fires at DDFSTRT itself ($38), one
    // colour clock before the standard low-resolution table's first fetch.
    let mut ddf = empty_bus();
    ddf.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    ddf.denise.diwstrt = 0x2C81;
    ddf.denise.diwstop = 0xF4C1;
    ddf.denise.ddfstrt = 0x0038;
    ddf.denise.ddfstop = 0x00D0;
    ddf.denise.bplcon0 = 0x1200;
    ddf.agnus.vpos = 0x50;
    ddf.agnus.hpos = 0x38;
    ddf.set_frame_analyzer_full(true);
    ddf.advance_chipset(1);
    assert_ne!(
        ddf.frame_bus_trace()
            .unwrap()
            .record_at(0x50, 0x38)
            .unwrap()
            .events
            & BUS_EVENT_DDFSTRT,
        0
    );

    // A one-word D-only blit spends the two startup clocks, the body/bubble
    // clocks, then writes its queued word on terminal F at start + 5.
    let mut blit = empty_bus();
    blit.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    blit.agnus.hpos = 0x20;
    blit.blitter.bltcon0 = BLTCON0_USE_D;
    blit.blitter.bltdpt = 0x100;
    blit.set_frame_analyzer_full(true);
    assert!(!blit.custom_write(0x058, 2, (1 << 6) | 1));
    blit.advance_chipset(8);
    let final_d = blit.frame_bus_trace().unwrap().record_at(0, 0x25).unwrap();
    assert_eq!(final_d.kind, BUS_RECORD_BLITTER);
    assert_eq!(final_d.subtype & 0x0F, 3, "terminal write is channel D");
    assert_ne!(final_d.events & BUS_EVENT_BLIT_FINAL_D, 0);

    // WAIT $0033 compares against hpos + 2, so its fixed wake cycle is
    // $30 and the following instruction fetch may land at the $32 target.
    let mut copper = empty_bus();
    copper.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    copper.agnus.hpos = 0x30;
    copper.copper.wait(CopperWait::new(0x0033, 0x80FE));
    copper.set_frame_analyzer_full(true);
    copper.advance_chipset(1);
    assert_ne!(
        copper
            .frame_bus_trace()
            .unwrap()
            .record_at(0, 0x30)
            .unwrap()
            .events
            & BUS_EVENT_COPPER_WAKE,
        0
    );
}

#[test]
fn full_bus_line_markers_match_bartman_signal_state() {
    let mut pal = empty_bus();
    pal.denise.diwstrt = 0x2C81;
    pal.denise.diwstop = 0xF4C1;

    let top = pal.beam_trace_events_at(0, 1);
    assert_ne!(top & BUS_EVENT_VB, 0);
    assert_eq!(top & (BUS_EVENT_VS | BUS_EVENT_VDIW), 0);

    let pal_sync = pal.beam_trace_events_at(3, 1);
    assert_eq!(
        pal_sync & (BUS_EVENT_VB | BUS_EVENT_VS),
        BUS_EVENT_VB | BUS_EVENT_VS
    );
    assert_eq!(pal.beam_trace_events_at(25, 1) & BUS_EVENT_VB, 0);
    assert_ne!(pal.beam_trace_events_at(PAL_LINES - 1, 1) & BUS_EVENT_VB, 0);

    assert_ne!(pal.beam_trace_events_at(44, 1) & BUS_EVENT_VDIW, 0);
    assert_ne!(pal.beam_trace_events_at(44, 3) & BUS_EVENT_LOF, 0);
    pal.agnus.lol = true;
    assert_ne!(pal.beam_trace_events_at(44, 3) & BUS_EVENT_LOL, 0);

    let mut ntsc = empty_bus();
    ntsc.set_video_standard(VideoStandard::Ntsc);
    assert_ne!(ntsc.beam_trace_events_at(3, 1) & BUS_EVENT_VS, 0);
    assert_eq!(ntsc.beam_trace_events_at(20, 1) & BUS_EVENT_VB, 0);
    assert_ne!(
        ntsc.beam_trace_events_at(ntsc.agnus.current_frame_lines() - 1, 1) & BUS_EVENT_VB,
        0
    );
}

#[test]
fn cia_vpa_transfer_feeds_start_pipeline_on_the_transfer_edge() {
    for phase in 0..5 {
        let mut bus = empty_bus();
        bus.irq_latency_setting = 6;
        bus.paula.intena = INT_MASTER | INT_PORTS;
        bus.cia_a.write(REG_TALO, 3);
        bus.cia_a.write(REG_TAHI, 0);
        bus.cia_a.write(REG_ICR, 0x81);
        bus.advance_devices(phase);
        bus.set_cpu_bus_arbitration_enabled(true);
        bus.cpu_cia_access(1);
        let transfer = bus.emulated_cck();
        bus.cia_a_write(1 + ((REG_CRA as u64) << 8), 1, 0x19);
        bus.cpu_cia_access_finish();
        assert_eq!(bus.emulated_cck(), transfer + 3);
        assert_eq!(bus.cia_a.next_underflow_ticks(), Some(6));
        // START+LOAD includes the transfer edge itself. From that edge,
        // two remaining startup stages and four counter ticks cost 30 CCK.
        while bus.emulated_cck() < transfer + 30 {
            assert_eq!(bus.paula.intreq & INT_PORTS, 0);
            bus.advance_cpu_idle_devices(1);
        }
        assert!(bus.cia_a.irq_line_asserted());
        // Ordinary output forwarding is two CCK, then Paula samples in four.
        while bus.emulated_cck() < transfer + 36 {
            assert_eq!(bus.paula.intreq & INT_PORTS, 0);
            bus.advance_cpu_idle_devices(1);
        }
        assert_ne!(bus.paula.intreq & INT_PORTS, 0);
        while bus.emulated_cck() < transfer + 40 {
            assert_eq!(bus.cpu_visible_intreq() & INT_PORTS, 0);
            bus.advance_cpu_idle_devices(1);
        }
        assert_ne!(bus.cpu_visible_intreq() & INT_PORTS, 0);
    }
}

#[test]
fn lisa_blank_requires_both_enables_and_decodes_each_fine_bit() {
    let mut b = empty_bus();
    b.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    for fine in 0..8 {
        b.custom_write(0x1c4, 2, 0x40 | (fine << 8));
        b.custom_write(0x1c6, 2, 0x41);
        for (bplcon0, bplcon3) in [(0, 1), (1, 0), (1, 1)] {
            b.custom_write(0x100, 2, bplcon0);
            b.custom_write(0x106, 2, bplcon3);
            let window = if bplcon0 & bplcon3 != 0 {
                Some((0x200 + fine as u32, 0x208))
            } else {
                None
            };
            assert_eq!(b.display_horizontal_blank(), window);
        }
    }
}

#[test]
fn full_bus_record_reports_refresh_strobes_in_both_field_phases() {
    for (standard, long, expected) in [
        (VideoStandard::Pal, false, [8, 18, 286]),
        (VideoStandard::Pal, true, [9, 17, 287]),
        (VideoStandard::Ntsc, false, [10, 11, 241]),
        (VideoStandard::Ntsc, true, [10, 11, 242]),
    ] {
        let mut b = empty_bus();
        b.agnus = crate::chipset::agnus::Agnus::with_video_standard_and_revision(
            standard,
            AgnusRevision::Ecs8375,
        );
        b.agnus.set_lace(true);
        b.agnus.lof = long;
        b.set_frame_analyzer_full(true);
        let lines = b.agnus.current_frame_lines();
        // Lines alternate long and short from line 0 of an NTSC frame.
        let mut line_end_slots = Vec::new();
        for _ in 0..lines {
            let line_cck = b.agnus.current_line_cck();
            line_end_slots.push(line_cck as usize - 1);
            b.advance_chipset(line_cck);
        }
        let trace = b.frame_bus_trace().unwrap();
        let mut counts = [0; 3];
        let mut long_strobes = 0;
        for y in 0..lines as usize {
            // The line-end refresh cycle is the first of Agnus's four and
            // carries the strobe for the line it leads into.
            let reg = trace.record_at(y, line_end_slots[y]).unwrap().reg;
            counts[usize::from((reg - 0x38) / 2)] += 1;
            // STRLONG rides the second cycle, the first slot of a long line.
            let second = trace.record_at(y, 1).unwrap().reg;
            if second == 0x3e {
                assert_eq!(line_end_slots[y], 0xe3);
                long_strobes += 1;
            } else {
                assert_eq!(second, 0x1fe);
            }
            assert_eq!(trace.record_at(y, 3).unwrap().reg, 0x1fe);
            assert_eq!(trace.record_at(y, 5).unwrap().reg, 0x1fe);
        }
        assert_eq!(counts, expected);
        let expected_long = if standard == VideoStandard::Ntsc {
            lines / 2
        } else {
            0
        };
        assert_eq!(long_strobes, expected_long);
    }
}

#[test]
fn full_bus_record_carries_cia_register_and_e_clock_phase() {
    let mut bus = empty_bus();
    bus.set_frame_analyzer_full(true);
    bus.set_cpu_bus_arbitration_enabled(true);
    bus.cpu_cia_access(1);
    let (vpos, hpos) = bus.cia_trace_slot.unwrap();
    let cia_a_offset = 1 + u64::from(REG_DDRA as u32) * 0x100;
    let _ = bus.cia_a_write(cia_a_offset, 1, 0x5A);
    bus.cpu_cia_access_finish();

    let record = bus
        .current_frame_bus_trace
        .record_at(vpos as usize, hpos as usize)
        .unwrap();
    assert_eq!(record.addr, crate::cpu::CIA_A_BASE + cia_a_offset as u32);
    assert_eq!(record.data, 0x5A);
    assert_eq!(record.size, 1);
    assert_ne!(record.flags & 1, 0, "CIA write flag");
    assert_ne!(record.flags & (1 << 1), 0, "CIA access flag");
    assert_eq!(record.flags & (1 << 2), 0, "CIA-A selector");
    assert_eq!((record.flags >> 8) & 0x0F, REG_DDRA as u16);
    assert_eq!((record.flags >> 12) & 7, 0, "initial E-clock phase");
    assert_ne!(record.events & BUS_EVENT_SPECIAL, 0);

    bus.cpu_cia_access(1);
    let (vpos, hpos) = bus.cia_trace_slot.unwrap();
    let cia_b_offset = u64::from(REG_DDRB as u32) * 0x100;
    let _ = bus.cia_b_write(cia_b_offset, 1, 0xA5);
    bus.cpu_cia_access_finish();
    let record = bus
        .current_frame_bus_trace
        .record_at(vpos as usize, hpos as usize)
        .unwrap();
    assert_eq!(record.addr, crate::cpu::CIA_B_BASE + cia_b_offset as u32);
    assert_ne!(record.flags & (1 << 2), 0, "CIA-B selector");

    bus.cpu_cia_access(1);
    let (vpos, hpos) = bus.cia_trace_slot.unwrap();
    let _ = bus.cia_b_write(cia_b_offset, 2, 0xC300);
    bus.cpu_cia_access_finish();
    let record = bus
        .current_frame_bus_trace
        .record_at(vpos as usize, hpos as usize)
        .unwrap();
    assert_eq!(record.data, 0xC300, "CIA-B words occupy the high byte lane");
    assert_eq!(record.size, 2);

    bus.cpu_cia_access(1);
    let (vpos, hpos) = bus.cia_trace_slot.unwrap();
    assert_eq!(bus.cia_b_read(cia_b_offset, 2), 0xC300);
    bus.cpu_cia_access_finish();
    let record = bus
        .current_frame_bus_trace
        .record_at(vpos as usize, hpos as usize)
        .unwrap();
    assert_eq!(
        record.data, 0xC300,
        "CIA-B word reads retain the same byte lane"
    );
    assert_eq!(record.size, 2);
}

#[test]
fn full_bus_records_intreq_edges_before_interrupt_enable() {
    let mut bus = empty_bus();
    bus.set_frame_analyzer_full(true);
    let (vpos, hpos) = (bus.agnus.vpos, bus.agnus.hpos);

    bus.paula.intreq |= INT_AUD0;
    bus.arm_irq_recognition_latency();

    let record = bus
        .current_frame_bus_trace
        .record_at(vpos as usize, hpos as usize)
        .unwrap();
    assert_ne!(record.events & BUS_EVENT_INTREQ, 0);
    assert_eq!(record.ipl, 0, "disabled source does not yet raise CPU IPL");
}

#[test]
fn copper_trace_carries_wait_subtype_and_fetched_word() {
    let mut bus = empty_bus();
    let list = 0x0100usize;
    write_chip_word(&mut bus, list, 0x5021);
    write_chip_word(&mut bus, list + 2, 0xFFFE);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(list as u32);
    bus.set_frame_analyzer_full(true);

    bus.advance_chipset(3);

    let trace = bus.frame_bus_trace().unwrap();
    let first = trace.record_at(0, 0x20).unwrap();
    assert_eq!(first.kind, BUS_RECORD_COPPER);
    assert_eq!(first.subtype, 0);
    assert_eq!(first.data, 0x5021);
    let second = trace.record_at(0, 0x22).unwrap();
    assert_eq!(second.kind, BUS_RECORD_COPPER);
    assert_eq!(second.subtype, 1);
    assert_eq!(second.data, 0xFFFE);
}

#[test]
fn copper_trace_carries_skip_and_skipped_move_fetch_data() {
    let mut bus = empty_bus();
    let list = 0x0100usize;
    write_chip_word(&mut bus, list, 0x0001);
    write_chip_word(&mut bus, list + 2, 0xFFFF);
    write_chip_word(&mut bus, list + 4, 0x0180);
    write_chip_word(&mut bus, list + 6, 0xABCD);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = 0x50;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(list as u32);
    bus.set_frame_analyzer_full(true);

    bus.advance_chipset(11);

    let trace = bus.frame_bus_trace().unwrap();
    let skip = trace.record_at(0x50, 0x22).unwrap();
    assert_eq!(skip.kind, BUS_RECORD_COPPER);
    assert_eq!(skip.subtype, 2);
    assert_eq!(skip.data, 0xFFFF);
    let skipped_move = trace.record_at(0x50, 0x2A).unwrap();
    assert_eq!(skipped_move.kind, BUS_RECORD_COPPER);
    assert_eq!(skipped_move.subtype, 2);
    assert_eq!(skipped_move.reg, 0x0180);
    assert_eq!(skipped_move.data, 0xABCD);
    assert_eq!(skipped_move.size, 2);
    assert_eq!(skipped_move.flags & 1, 0);
}

#[test]
fn ocs_longword_cpu_trace_records_distinct_word_slots() {
    let mut bus = empty_bus();
    bus.agnus.hpos = 0x20;
    bus.set_frame_analyzer_full(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 4, CpuBusAccessKind::Write);
    bus.update_last_cpu_trace_data(0x1122_3344, 4);

    let trace = &bus.current_frame_bus_trace;
    let high = trace.record_at(0, 0x20).unwrap();
    assert_eq!(high.kind, BUS_RECORD_CPU);
    assert_eq!(high.reg, 0x1000);
    assert_eq!(high.addr, 0x0002_0000);
    assert_eq!(high.size, 2);
    assert_eq!(high.data, 0x1122);
    assert_ne!(high.flags & 1, 0);

    let low = trace.record_at(0, 0x22).unwrap();
    assert_eq!(low.kind, BUS_RECORD_CPU);
    assert_eq!(low.reg, 0x1000);
    assert_eq!(low.addr, 0x0002_0002);
    assert_eq!(low.size, 2);
    assert_eq!(low.data, 0x3344);
    assert_ne!(low.flags & 1, 0);
}

#[test]
fn cpu_read_trace_peeks_exactly_each_recorded_transfer_width() {
    let mut bus = empty_bus();
    bus.mem.overlay = false;
    bus.mem.chip_ram[0x20000..0x20004].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    bus.agnus.hpos = 0x20;
    bus.set_frame_analyzer_full(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 3, CpuBusAccessKind::Read);

    let records = bus.current_frame_bus_trace.records().unwrap();
    let high = records
        .iter()
        .find(|record| record.addr == 0x0002_0000 && record.size != 0)
        .unwrap();
    assert_eq!(high.size, 2);
    assert_eq!(high.data, 0x1122);
    let tail = records
        .iter()
        .find(|record| record.addr == 0x0002_0002 && record.size != 0)
        .unwrap();
    assert_eq!(tail.size, 1);
    assert_eq!(tail.data, 0x33);
    assert_eq!(bus.peek_cpu_trace_data(0x0002_0001, 3), 0x223344);
}

#[test]
fn completed_cpu_access_updates_slots_on_both_sides_of_a_frame_boundary() {
    let mut bus = empty_bus();
    let mut previous = FrameBusTrace::default();
    previous.reset_for_frame_with_level(
        7,
        0.140,
        1,
        1,
        2,
        0,
        1,
        false,
        true,
        super::FrameRegisterSnapshot::default(),
    );
    previous.annotate_at(0, 1, |record| record.kind = BUS_RECORD_CPU);
    bus.last_frame_bus_trace = Some(previous);
    bus.current_frame_bus_trace.reset_for_frame_with_level(
        8,
        0.160,
        1,
        1,
        2,
        0,
        1,
        false,
        true,
        super::FrameRegisterSnapshot::default(),
    );
    bus.current_frame_bus_trace
        .annotate_at(0, 0, |record| record.kind = BUS_RECORD_CPU);
    bus.cpu_trace_slots = vec![
        CpuTraceSlot {
            frame: 7,
            vpos: 0,
            hpos: 1,
            value_offset: 0,
            size: 2,
        },
        CpuTraceSlot {
            frame: 8,
            vpos: 0,
            hpos: 0,
            value_offset: 2,
            size: 2,
        },
    ];

    bus.update_last_cpu_trace_data(0x1122_3344, 4);

    assert_eq!(
        bus.last_frame_bus_trace
            .as_ref()
            .unwrap()
            .record_at(0, 1)
            .unwrap()
            .data,
        0x1122
    );
    assert_eq!(
        bus.current_frame_bus_trace.record_at(0, 0).unwrap().data,
        0x3344
    );
}

#[test]
fn cpu_trace_peek_follows_agnus_chip_ram_mirroring() {
    let mut bus = empty_bus_with_chip_ram(512 * 1024);
    bus.set_agnus_revision(AgnusRevision::Ocs);
    bus.mem.chip_ram[0..2].copy_from_slice(&[0xCA, 0xFE]);

    assert_eq!(bus.peek_word_any(0x0008_0000), 0xCAFE);
    assert_eq!(bus.peek_cpu_trace_data(0x0008_0000, 2), 0xCAFE);

    // An 8372A with 512 KiB fitted is strapped with A19 following CPU A23,
    // so the first bank still repeats at $080000.
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    assert_eq!(bus.peek_word_any(0x0008_0000), 0xCAFE);
    assert_eq!(bus.peek_cpu_trace_data(0x0008_0000, 2), 0xCAFE);
}

#[test]
fn cia_irq_trace_uses_underflow_slot_during_batched_advance() {
    let mut bus = empty_bus();
    bus.cia_a.write(REG_TALO, 0);
    bus.cia_a.write(REG_TAHI, 0);
    bus.cia_a.write(REG_ICR, 0x80 | 0x01);
    bus.cia_a.write(REG_CRA, 0x09); // start, one-shot
    bus.set_frame_analyzer_full(true);

    bus.advance_devices(20);

    let trace = &bus.current_frame_bus_trace;
    assert_ne!(
        trace.record_at(0, 14).unwrap().events & BUS_EVENT_CIAA_IRQ,
        0,
        "two startup E-clocks precede the underflow at the third E-clock"
    );
    assert_eq!(
        trace.record_at(0, 20).unwrap().events & BUS_EVENT_CIAA_IRQ,
        0,
        "the event must not be stamped at the end of the 20-cck caller batch"
    );
}

#[test]
fn cia_irq_trace_rearms_after_an_icr_read_clears_the_pin() {
    let mut bus = empty_bus();
    bus.cia_a.write(REG_TALO, 0);
    bus.cia_a.write(REG_TAHI, 0);
    bus.cia_a.write(REG_ICR, 0x80 | 0x01);
    bus.cia_a.write(REG_CRA, 0x09); // start, one-shot
    bus.set_frame_analyzer_full(true);
    bus.set_bus_event_observation_enabled(true);
    bus.advance_devices(20);
    assert!(bus.trace_cia_irq_pins.0);

    let _ = bus.cia_a_read((REG_ICR as u64) << 8, 1);
    assert!(!bus.trace_cia_irq_pins.0);
    bus.cia_a.write(REG_TALO, 0);
    bus.cia_a.write(REG_TAHI, 0);
    bus.cia_a.write(REG_CRA, 0x09);
    let cursor = bus.bus_event_cursor();

    bus.advance_devices(20);

    let (events, _, dropped) = bus.bus_events_since(cursor);
    assert_eq!(dropped, 0);
    assert!(events.iter().any(|event| event.name == "cia_a_irq"));
}

#[test]
fn detailed_bus_tracing_keeps_timed_devices_on_instruction_boundary_batches() {
    let mut ordinary = empty_bus();
    let mut full_trace = empty_bus();
    let mut event_trace = empty_bus();
    for bus in [&mut ordinary, &mut full_trace, &mut event_trace] {
        bus.cia_a.write(REG_TALO, 10);
        bus.cia_a.write(REG_TAHI, 0);
        bus.cia_a.write(REG_CRA, 0x01);
    }
    full_trace.set_frame_analyzer_full(true);
    event_trace.set_bus_event_observation_enabled(true);

    for bus in [&mut ordinary, &mut full_trace, &mut event_trace] {
        for _ in 0..8 {
            let (cck, tick) = bus.advance_one_chip_bus_quantum(None);
            bus.record_slice_bus_advance(cck, tick);
        }
    }

    assert_eq!(full_trace.cia_a.ta_count, ordinary.cia_a.ta_count);
    assert_eq!(event_trace.cia_a.ta_count, ordinary.cia_a.ta_count);
    for bus in [&mut ordinary, &mut full_trace, &mut event_trace] {
        bus.flush_timed_devices();
    }
    assert_eq!(full_trace.cia_a.ta_count, ordinary.cia_a.ta_count);
    assert_eq!(event_trace.cia_a.ta_count, ordinary.cia_a.ta_count);
}

#[test]
fn demoting_full_trace_preserves_owner_samples_in_the_current_epoch() {
    let mut bus = empty_bus();
    bus.set_frame_analyzer_full(true);
    bus.advance_chipset(4);
    let before = bus.current_frame_bus_trace.owner_cck.iter().sum::<u64>();
    assert_eq!(before, 4);
    assert!(bus.current_frame_bus_trace.full());

    bus.set_frame_analyzer_full(false);

    assert_eq!(
        bus.current_frame_bus_trace.owner_cck.iter().sum::<u64>(),
        before
    );
    assert!(!bus.current_frame_bus_trace.full());
    bus.advance_chipset(1);
    assert_eq!(
        bus.current_frame_bus_trace.owner_cck.iter().sum::<u64>(),
        before + 1
    );
}

#[test]
fn recognized_irq_event_stream_uses_the_delivered_level() {
    let mut bus = empty_bus();
    bus.set_bus_event_observation_enabled(true);
    bus.paula.intena = INT_MASTER | IRQ_SOURCE_BITS;
    bus.paula.intreq = IRQ_SOURCE_BITS;

    bus.note_cpu_irq_recognized(2);

    let (events, _, dropped) = bus.bus_events_since(0);
    assert_eq!(dropped, 0);
    let event = events
        .iter()
        .find(|event| event.name == "cpu_irq_recognized")
        .unwrap();
    assert_eq!(event.ipl, 2);
    assert_ne!(
        pending_ipl(bus.paula.intena & bus.cpu_visible_intreq()),
        event.ipl,
        "the fixture must distinguish live pending IPL from the delivered level"
    );
}

#[test]
fn cpu_custom_trace_uses_cpu_bit_and_register_offset() {
    let mut bus = empty_bus();
    bus.agnus.hpos = 0x20;
    bus.set_frame_analyzer_full(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.grant_cpu_bus_access_at(Some(0x00DF_F180), 2, CpuBusAccessKind::Custom);
    bus.update_last_cpu_trace_data(0x0F00, 2);

    let record = bus.current_frame_bus_trace.record_at(0, 0x20).unwrap();
    assert_eq!(record.kind, BUS_RECORD_CPU);
    assert_eq!(record.reg, 0x1180);
    assert_eq!(record.size, 2);
    assert_eq!(record.data, 0x0F00);
}

#[test]
fn bus_event_observation_detects_blitter_final_d_without_full_trace() {
    let mut bus = empty_bus();
    bus.set_bus_event_observation_enabled(true);
    assert!(!bus.frame_analyzer_full());
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = BLTCON0_USE_D;
    bus.blitter.bltdpt = 0x100;
    assert!(!bus.custom_write(0x058, 2, (1 << 6) | 1));
    let cursor = bus.bus_event_cursor();

    bus.advance_chipset(8);

    let (events, _, dropped) = bus.bus_events_since(cursor);
    assert_eq!(dropped, 0);
    assert!(events.iter().any(|event| event.name == "blitter_final_d"));
}

#[test]
fn cpu_on_a_bus_free_blitter_phase_is_not_reported_as_a_conflict() {
    for full_trace in [false, true] {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
        bus.agnus.hpos = 0x20;
        bus.blitter.bltcon0 = BLTCON0_USE_D;
        bus.blitter.bltdpt = 0x100;
        bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);
        assert!(bus.blitter.busy);
        assert!(
            !bus.blitter.current_slot_needs_bus(),
            "the startup pipeline phase must leave the bus free"
        );
        bus.set_frame_analyzer_full(full_trace);
        bus.set_bus_event_observation_enabled(true);
        let cursor = bus.bus_event_cursor();

        bus.advance_one_chip_bus_quantum(Some(ChipBusOwner::Cpu));

        let (events, _, dropped) = bus.bus_events_since(cursor);
        assert_eq!(dropped, 0);
        assert!(
            events
                .iter()
                .all(|event| event.name != "blitter_denied_by_cpu"),
            "a bus-free pipeline phase is not a CPU/blitter conflict"
        );
    }
}

#[test]
fn reserved_disk_slot_has_no_transfer_until_floppy_dma_moves_a_word() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | (1 << 4);
    bus.floppy.write_prb(0xF7); // DF0 selected, motor off and no media.
    assert!(!bus.floppy.write_dsklen(0x8001, 0));
    assert!(!bus.floppy.write_dsklen(0x8001, 0));
    bus.agnus.hpos = 0x07;
    bus.set_frame_analyzer_full(true);

    bus.advance_chipset(1);

    let record = bus.current_frame_bus_trace.record_at(0, 0x07).unwrap();
    assert_eq!(record.kind, BUS_RECORD_DISK, "the slot remains reserved");
    assert_eq!(record.size, 0, "no floppy word was actually transferred");
    assert_eq!(record.addr, 0);
    assert_eq!(record.data, 0);
}

#[test]
fn zero_time_dma_records_preserve_every_transfer_at_one_beam_position() {
    let mut bus = empty_bus();
    bus.agnus.hpos = 0x20;
    bus.set_frame_analyzer_full(true);

    for (addr, data) in [(0x100, 0x1111), (0x102, 0x2222), (0x104, 0x3333)] {
        bus.record_instantaneous_bus_slot_at(None, BUS_RECORD_DISK, 0, 0x0008, addr, data, 2, 1);
    }

    let records = bus.current_frame_bus_trace.instantaneous_records();
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|entry| entry.hpos == 0x20));
    assert_eq!(
        records
            .iter()
            .map(|entry| (entry.record.addr, entry.record.data))
            .collect::<Vec<_>>(),
        [(0x100, 0x1111), (0x102, 0x2222), (0x104, 0x3333)]
    );
    assert_eq!(
        bus.current_frame_bus_trace.record_at(0, 0x20).unwrap().kind,
        0,
        "zero-time transfers must not overwrite each other in the raster slot"
    );
}

#[test]
fn batched_advance_places_floppy_words_in_distinct_raster_slots() {
    let path = temp_bus_adf();
    std::fs::write(&path, vec![0u8; ADF_SIZE]).unwrap();
    let mut bus = empty_bus();
    bus.floppy.insert_disk_image(0, path.clone(), true).unwrap();
    bus.floppy.write_prb(0x77); // DF0 selected, motor on.
    {
        let Bus { floppy, mem, .. } = &mut bus;
        floppy.tick(PAULA_CLOCK_HZ / 4, 0, &mut mem.chip_ram);
    }
    bus.floppy.set_dskpt_high(0);
    bus.floppy.set_dskpt_low(0x0100);
    bus.agnus.dmacon = DMACON_DMAEN | (1 << 4);
    assert!(!bus.floppy.write_dsklen(0x8002, 0));
    assert!(!bus.floppy.write_dsklen(0x8002, 0));
    bus.set_frame_analyzer_full(true);

    bus.advance_devices(256);

    let transfers: Vec<(usize, u32, u64)> = bus
        .current_frame_bus_trace
        .records()
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(_, record)| record.kind == BUS_RECORD_DISK && record.size == 2)
        .map(|(slot, record)| (slot, record.addr, record.data))
        .collect();
    assert_eq!(transfers.len(), 2, "{transfers:?}");
    assert_ne!(transfers[0].0, transfers[1].0, "one record per actual word");
    assert_eq!(transfers[0].1, 0x0100);
    assert_eq!(transfers[1].1, 0x0102);

    let _ = std::fs::remove_file(path);
}

#[test]
fn bus_event_subscription_and_cursor_survive_state_adoption() -> anyhow::Result<()> {
    let mut live = empty_bus();
    live.set_bus_event_observation_enabled(true);
    live.note_cpu_stop(false);
    let cursor = live.bus_event_cursor();

    let mut restored = empty_bus();
    restored.adopt_host_resources(&mut live)?;
    restored.note_cpu_stop(true);

    let (new_events, next, dropped) = restored.bus_events_since(cursor);
    assert_eq!(dropped, 0);
    assert_eq!(next, cursor + 1);
    assert_eq!(new_events.len(), 1);
    assert_eq!(new_events[0].sequence, cursor);
    assert_eq!(new_events[0].name, "cpu_stop_ipl_wake");
    let (all_events, _, _) = restored.bus_events_since(0);
    assert_eq!(
        all_events.len(),
        2,
        "the undrained pre-load event is retained"
    );
    Ok(())
}

#[test]
fn sprite_trace_distinguishes_control_and_data_registers() {
    let mut bus = empty_bus();
    bus.set_frame_analyzer_full(true);
    bus.display_dma_sprpt[0] = 0x100;
    write_chip_word(&mut bus, 0x100, 0xAAAA);
    write_chip_word(&mut bus, 0x102, 0x5555);
    bus.display_dma_sprite_state[0].dma_enabled = true;
    bus.display_dma_sprite_state[0].vstop = 0x60;

    bus.sprite_slot1(0, 0x2C, true, false);
    let _ = bus.sprite_slot2(0, 0x2C, true, false);
    assert_eq!(
        bus.current_frame_bus_trace
            .record_at(0x2C, SPRITE_DMA_SLOT1_HPOS[0] as usize)
            .unwrap()
            .reg,
        0x0144
    );
    assert_eq!(
        bus.current_frame_bus_trace
            .record_at(0x2C, (SPRITE_DMA_SLOT1_HPOS[0] + 2) as usize)
            .unwrap()
            .reg,
        0x0146
    );
    assert_eq!(
        bus.current_frame_bus_trace
            .record_at(0x2C, SPRITE_DMA_SLOT1_HPOS[0] as usize)
            .unwrap()
            .kind,
        BUS_RECORD_SPRITE
    );

    bus.display_dma_sprpt[0] = 0x100;
    bus.display_dma_sprite_state[0].vstop = 0x2D;
    bus.sprite_slot1(0, 0x2D, true, false);
    let _ = bus.sprite_slot2(0, 0x2D, true, false);
    assert_eq!(
        bus.current_frame_bus_trace
            .record_at(0x2D, SPRITE_DMA_SLOT1_HPOS[0] as usize)
            .unwrap()
            .reg,
        0x0140
    );
    assert_eq!(
        bus.current_frame_bus_trace
            .record_at(0x2D, (SPRITE_DMA_SLOT1_HPOS[0] + 2) as usize)
            .unwrap()
            .reg,
        0x0142
    );
}

#[test]
fn frame_analyzer_records_owner_spans_and_blitter_wait_cck() {
    let mut trace = FrameBusTrace::default();
    trace.reset_for_frame(7, 0.140, 4, 16, 1, 2, false);

    trace.record(1, 2, 3, ChipBusOwner::Bitplane, false, None);
    trace.record(1, 5, 2, ChipBusOwner::Copper, true, None);
    trace.record(1, 7, 2, ChipBusOwner::Blitter, true, None);
    trace.record(8, 0, 4, ChipBusOwner::Cpu, true, None);
    trace.finish_window(2, 1);

    assert_eq!(trace.frame, 7);
    assert_eq!(trace.rows, 4);
    assert_eq!(trace.cols, 16);
    assert_eq!(trace.visible_start_vpos, 2);
    assert_eq!(trace.visible_lines, 1);
    assert!(trace.has_samples());

    let row = trace.owner_row(1).expect("recorded beam row");
    assert_eq!(row[1], b'.');
    assert_eq!(&row[2..5], &[b'B'; 3]);
    assert_eq!(&row[5..7], &[b'C'; 2]);
    assert_eq!(&row[7..9], &[b'L'; 2]);
    assert_eq!(trace.owner_code_at(3, 0), b'.');

    assert_eq!(
        trace.owner_cck[ChipBusOwner::Bitplane.accounting_index()],
        3
    );
    assert_eq!(trace.owner_cck[ChipBusOwner::Copper.accounting_index()], 2);
    assert_eq!(trace.owner_cck[ChipBusOwner::Blitter.accounting_index()], 2);
    assert_eq!(trace.owner_cck[ChipBusOwner::Cpu.accounting_index()], 0);
    assert_eq!(trace.blitter_busy_cck, 4);
    assert_eq!(
        trace.blitter_starve_cck[ChipBusOwner::Copper.accounting_index()],
        2
    );
    assert_eq!(
        trace.blitter_starve_cck[ChipBusOwner::Blitter.accounting_index()],
        0
    );
}

#[test]
fn frame_analyzer_finalises_a_cross_frame_blit_in_both_traces() {
    let mut bus = empty_bus();
    bus.mem.overlay = false;
    bus.set_frame_analyzer_full(true);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.vpos = PAL_LINES - 1;
    bus.agnus.hpos = bus.agnus.current_line_cck() - 2;
    bus.blitter.bltcon0 = BLTCON0_USE_D | 0x00F0;
    bus.blitter.bltdpt = 0x400;
    bus.blitter.start_scheduled((2 << 6) | 2, &bus.mem.chip_ram);
    bus.record_frame_blit_start(2, 2);
    let id = bus.active_frame_blit.expect("recorded blit id");

    bus.advance_chipset(32);
    assert!(!bus.blitter.busy);
    let older = bus
        .last_frame_bus_trace
        .as_ref()
        .and_then(|trace| trace.blits.iter().find(|blit| blit.id == id))
        .expect("blit remains referenced from its starting frame");
    let newer = bus
        .current_frame_bus_trace
        .blits
        .iter()
        .find(|blit| blit.id == id)
        .expect("blit remains referenced from its ending frame");
    assert_eq!(older.end, newer.end);
    assert_eq!(older.end_frame, newer.end_frame);
    assert!(older
        .end_frame
        .is_some_and(|frame| frame > older.start_frame));
    assert!(older.cycles_used > 0);
    assert!(!older.channel_addrs[3].is_empty());
}

#[test]
fn frame_blit_metadata_decodes_modes_constants_and_real_transfers() {
    let mut bus = empty_bus();
    bus.set_frame_analyzer_full(true);
    bus.blitter.bltcon0 = BLTCON0_USE_D | 0x00CC;

    // USEB-off consumes the hold latch shifted when BLTBDAT was written,
    // even if BSH changes before the blit starts.
    bus.blitter.write_bltcon1(4 << 12);
    bus.blitter.write_bltbdat(0x000F);
    bus.blitter.write_bltbdat(0x0000);
    bus.blitter.write_bltcon1(0);
    bus.record_frame_blit_start(1, 1);
    assert_eq!(bus.current_frame_bus_trace.blits[0].data[1], 0xF000);

    // The same bit positions mean SING/SUL/SUD in line mode, not the area
    // DESC/fill flags exposed by the analyzer.
    bus.blitter.write_bltcon1(BLTCON1_LINE | 0x001A);
    bus.record_frame_blit_start(1, 1);
    let line = &bus.current_frame_bus_trace.blits[1];
    assert!(line.line_mode);
    assert!(!line.descending);
    assert!(!line.fill_mode);

    // A SING-suppressed D cycle holds the bus but transfers no word.
    bus.record_frame_blit_access(BlitBusAccess {
        channel: 3,
        addr: 0x400,
        data: 0xFFFF,
        size: 0,
        write: false,
        final_d: false,
        line: true,
        fill: false,
    });
    assert!(bus.current_frame_bus_trace.blits[1].channel_words[3].is_empty());
    assert!(bus.current_frame_bus_trace.blits[1].channel_addrs[3].is_empty());
}

#[test]
fn frame_analyzer_records_cpu_wait_samples() {
    let mut trace = FrameBusTrace::default();
    trace.reset_for_frame(7, 0.140, 4, 16, 1, 2, false);
    let wait = |class, kind, pc| Some(CpuWaitSample { class, kind, pc });

    // Three clocks denied by the display, one by a BLTPRI blitter whose
    // own slot is idle, then the grant.
    trace.record(
        1,
        2,
        3,
        ChipBusOwner::Bitplane,
        false,
        wait(CpuWaitClass::Bitplane, CpuBusAccessKind::Fetch, 0x1000),
    );
    trace.record(
        1,
        5,
        1,
        ChipBusOwner::Idle,
        true,
        wait(CpuWaitClass::BlitterNasty, CpuBusAccessKind::Read, 0x1004),
    );
    trace.record(1, 6, 1, ChipBusOwner::Cpu, true, None);

    assert_eq!(trace.cpu_wait_cck, 4);
    assert_eq!(
        trace.cpu_wait_by_class[CpuWaitClass::Bitplane.accounting_index()],
        3
    );
    assert_eq!(
        trace.cpu_wait_by_class[CpuWaitClass::BlitterNasty.accounting_index()],
        1
    );
    assert_eq!(
        trace.cpu_wait_by_kind[CpuBusAccessKind::Fetch.accounting_index()],
        3
    );
    assert_eq!(
        trace.cpu_wait_by_kind[CpuBusAccessKind::Read.accounting_index()],
        1
    );
    let row = trace.cpu_wait_row(1).expect("recorded beam row");
    assert_eq!(&row[..8], b"..BBBN..");
    assert_eq!(trace.cpu_wait_code_at(1, 5), b'N');
    assert_eq!(trace.owner_code_at(1, 5), b'.');
    assert_eq!(trace.cpu_wait_code_at(1, 6), b'.');
    assert_eq!(trace.cpu_wait_code_at(3, 0), b'.');
    // Longest wait first; a tie orders by PC.
    trace.record(
        2,
        0,
        3,
        ChipBusOwner::Copper,
        false,
        wait(CpuWaitClass::Copper, CpuBusAccessKind::Write, 0x0800),
    );
    assert_eq!(
        trace.top_stalled_pcs(8),
        vec![(0x0800, 3), (0x1000, 3), (0x1004, 1)]
    );
    assert_eq!(trace.top_stalled_pcs(1), vec![(0x0800, 3)]);
    assert_eq!(trace.stalled_pc_count(), 3);

    // The wait grid and totals reset with the frame.
    trace.reset_for_frame(8, 0.160, 4, 16, 1, 2, false);
    assert_eq!(trace.cpu_wait_cck, 0);
    assert_eq!(trace.cpu_wait_code_at(1, 2), b'.');
    assert!(trace.top_stalled_pcs(8).is_empty());
}

#[test]
fn frame_analyzer_pools_stalled_pcs_past_the_cap() {
    let mut trace = FrameBusTrace::default();
    trace.reset_for_frame(1, 0.0, 2, 8, 0, 1, false);
    for pc in 0..(CPU_WAIT_PC_CAP as u32 + 5) {
        trace.record(
            0,
            0,
            1,
            ChipBusOwner::Bitplane,
            false,
            Some(CpuWaitSample {
                class: CpuWaitClass::Bitplane,
                kind: CpuBusAccessKind::Fetch,
                pc: pc * 2,
            }),
        );
    }
    assert_eq!(trace.stalled_pc_count(), CPU_WAIT_PC_CAP);
    assert_eq!(trace.cpu_wait_pc_other, 5);
    assert_eq!(trace.cpu_wait_cck, CPU_WAIT_PC_CAP as u64 + 5);
    // A PC already kept keeps accumulating past the cap.
    trace.record(
        0,
        1,
        1,
        ChipBusOwner::Bitplane,
        false,
        Some(CpuWaitSample {
            class: CpuWaitClass::Bitplane,
            kind: CpuBusAccessKind::Fetch,
            pc: 0,
        }),
    );
    assert_eq!(trace.top_stalled_pcs(1), vec![(0, 2)]);
    assert_eq!(trace.cpu_wait_pc_other, 5);
}

#[test]
fn frame_analyzer_attributes_cpu_wait_to_nice_blitter() {
    // The blithog_clear_busy_blitter_yields_to_cpu_only_after_starvation
    // scenario with the analyzer armed: the clocks the CPU misses before
    // the nice blitter yields are attributed to the blitter with BLTPRI
    // clear, the granted clock is not, the stalled instruction is named,
    // and arming the trace moves nothing on the timeline.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x0E00;
    bus.blitter.bltcon1 = 0;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltbpt = 0x20;
    bus.blitter.bltcpt = 0x30;
    for (off, val) in [
        (0x10, 0x1111),
        (0x12, 0x2222),
        (0x14, 0x3333),
        (0x16, 0x4444),
        (0x20, 0xAAAA),
        (0x22, 0xBBBB),
        (0x24, 0xCCCC),
        (0x26, 0xDDDD),
        (0x30, 0x5555),
        (0x32, 0x6666),
        (0x34, 0x7777),
        (0x36, 0x8888),
    ] {
        write_chip_word(&mut bus, off, val);
    }
    bus.blitter.start_scheduled((1 << 6) | 4, &bus.mem.chip_ram);
    bus.advance_chipset(4);
    bus.set_frame_analyzer_enabled(true);
    bus.cpu_pc = 0x00FC_1234;
    bus.set_cpu_bus_arbitration_enabled(true);
    bus.begin_cpu_slice();

    let _ = bus.custom_read(0x002, 2);
    let (poll_cck, _) = bus.take_slice_bus_advance();
    // Same cost as the unarmed scenario pins.
    assert_eq!(poll_cck, u32::from(BLITTER_SLOWDOWN_CPU_MISS_LIMIT) + 2);

    let trace = bus
        .frame_bus_trace()
        .expect("the armed analyzer records the slice");
    let limit = usize::from(BLITTER_SLOWDOWN_CPU_MISS_LIMIT);
    assert_eq!(trace.cpu_wait_cck, limit as u64);
    assert_eq!(
        trace.cpu_wait_by_class[CpuWaitClass::BlitterNice.accounting_index()],
        limit as u64
    );
    assert_eq!(
        trace.cpu_wait_by_kind[CpuBusAccessKind::Custom.accounting_index()],
        limit as u64
    );
    let vpos = bus.agnus.vpos as usize;
    let waits = trace.cpu_wait_row(vpos).expect("traced beam row");
    let owners = trace.owner_row(vpos).expect("traced beam row");
    let first = 0x24usize;
    let grant = first + limit;
    assert_eq!(&waits[first..grant], vec![b'L'; limit].as_slice());
    assert_eq!(waits[grant], b'.');
    assert_eq!(owners[grant], b'P');
    assert_eq!(
        trace.top_stalled_pcs(4),
        vec![(0x00FC_1234, BLITTER_SLOWDOWN_CPU_MISS_LIMIT as u32)]
    );
}

#[test]
fn frame_analyzer_attributes_cpu_wait_to_fixed_dma() {
    // A CPU fetch landing on a refresh slot waits one clock for fixed
    // DMA; the trace attributes that clock to refresh and the grant that
    // follows to nobody.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN;
    bus.agnus.hpos = 0x001;
    bus.set_frame_analyzer_enabled(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.grant_cpu_bus_access(2, CpuBusAccessKind::Fetch);
    let (cck, _) = bus.take_slice_bus_advance();
    assert_eq!(cck, 3);

    let trace = bus
        .frame_bus_trace()
        .expect("the armed analyzer records the slice");
    assert_eq!(trace.cpu_wait_cck, 1);
    assert_eq!(
        trace.cpu_wait_by_class[CpuWaitClass::Refresh.accounting_index()],
        1
    );
    assert_eq!(
        trace.cpu_wait_by_kind[CpuBusAccessKind::Fetch.accounting_index()],
        1
    );
    let vpos = bus.agnus.vpos as usize;
    let waits = trace.cpu_wait_row(vpos).expect("traced beam row");
    let owners = trace.owner_row(vpos).expect("traced beam row");
    assert_eq!(waits[1], b'R');
    assert_eq!(owners[1], b'R');
    assert_eq!(waits[2], b'.');
    assert_eq!(owners[2], b'P');
}

/// A 020+ bus with a BLTPRI-clear blit that uses the chip bus on every
/// cycle (all four channels) and runs for `rows` rows of four words.
fn bus_with_short_cycle_cpu_and_busy_nice_blitter(rows: u16) -> Bus {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::Ecs8375, DeniseRevision::Ecs8373);
    bus.set_cpu_clocks_per_cck(4);
    bus.set_cpu_short_bus_cycle(true);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x40;
    bus.blitter.bltcon0 = 0x0FCA;
    bus.blitter.bltcon1 = 0;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x1000;
    bus.blitter.bltbpt = 0x2000;
    bus.blitter.bltcpt = 0x3000;
    bus.blitter.bltdpt = 0x3000;
    bus.blitter
        .start_scheduled((rows << 6) | 4, &bus.mem.chip_ram);
    bus.advance_chipset(8);
    assert!(bus.blitter.busy);
    bus.set_cpu_bus_arbitration_enabled(true);
    bus
}

#[test]
fn frame_analyzer_attributes_posted_write_drain_waits_to_the_nice_blitter() {
    // A posted 020 chip write is a bus request like a synchronous access:
    // a BLTPRI-clear blitter passes it over for the slowdown limit and then
    // gives up one bus cycle for it. The clocks it waits belong to the
    // blitter, and so do the ones the following read waits: the blitter
    // takes its cycles back while the port turns around.
    let mut bus = bus_with_short_cycle_cpu_and_busy_nice_blitter(64);
    bus.set_frame_analyzer_enabled(true);

    // The write posts without stalling; the read that follows first
    // retires it.
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
    assert_eq!(bus.take_slice_bus_advance().0, 0);
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Read);
    let _ = bus.take_slice_bus_advance();
    assert!(
        bus.blitter.busy,
        "the write retires long before the blit ends"
    );

    let trace = bus
        .frame_bus_trace()
        .expect("the armed analyzer records the slice");
    let limit = u64::from(BLITTER_SLOWDOWN_CPU_MISS_LIMIT);
    assert_eq!(
        trace.cpu_wait_by_kind[CpuBusAccessKind::Write.accounting_index()],
        limit,
        "the drain waits exactly the slowdown limit"
    );
    let nice = trace.cpu_wait_by_class[CpuWaitClass::BlitterNice.accounting_index()];
    let port = trace.cpu_wait_by_class[CpuWaitClass::Port.accounting_index()];
    assert!(nice >= limit, "drain waits are the blitter's: {nice}");
    assert_eq!(
        trace.cpu_wait_by_kind[CpuBusAccessKind::Read.accounting_index()],
        nice + port - limit,
        "the read waits for its own grant after the write retires"
    );
    assert_eq!(trace.cpu_wait_cck, nice + port);
}

#[test]
fn posted_write_request_counts_blitter_misses_while_the_cpu_runs_on() {
    // The bus request of a posted write stays asserted while the execution
    // unit carries on with work that needs no chip access, so the blitter's
    // slowdown counter runs for it and the write retires after the limit,
    // not when the blit ends.
    let mut bus = bus_with_short_cycle_cpu_and_busy_nice_blitter(64);
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
    assert_eq!(bus.take_slice_bus_advance().0, 0);
    assert_eq!(bus.cpu_posted_write_debt, 1);

    bus.advance_chipset(u32::from(BLITTER_SLOWDOWN_CPU_MISS_LIMIT));
    assert_eq!(bus.cpu_posted_write_debt, 1, "passed over for the limit");
    bus.advance_chipset(1);
    assert_eq!(bus.cpu_posted_write_debt, 0, "the blitter yields one cycle");
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Cpu);
    assert!(bus.blitter.busy);

    // The next write posts again without stalling.
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
    assert_eq!(bus.take_slice_bus_advance().0, 0);
}

#[test]
fn back_to_back_posted_writes_are_not_starved_by_a_nice_blitter() {
    // With BLTPRI clear the CPU gets one chip cycle for every three the
    // blitter takes. Back-to-back 020 chip writes therefore advance at
    // limit + 1 colour clocks each instead of waiting for the whole blit.
    let mut bus = bus_with_short_cycle_cpu_and_busy_nice_blitter(64);
    let writes = 16;
    let mut total = 0;
    for _ in 0..writes {
        bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
        total += bus.take_slice_bus_advance().0;
    }
    assert!(bus.blitter.busy, "the blit outlasts the writes");
    let per_write = u32::from(BLITTER_SLOWDOWN_CPU_MISS_LIMIT) + 1;
    assert!(
        total <= writes * per_write,
        "{writes} writes took {total} colour clocks"
    );
    assert!(
        total >= (writes - 1) * per_write - 1,
        "the blitter keeps its three cycles in four: {total}"
    );
}

#[test]
fn posted_write_waits_out_a_bltpri_blitter() {
    // With BLTPRI set the blitter never yields a bus cycle, to a posted
    // write no more than to a synchronous access.
    let mut bus = bus_with_short_cycle_cpu_and_busy_nice_blitter(2);
    bus.agnus.dmacon |= DMACON_BLTPRI;
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
    bus.advance_chipset(u32::from(BLITTER_SLOWDOWN_CPU_MISS_LIMIT) + 4);
    assert!(bus.blitter.busy);
    assert_eq!(bus.cpu_posted_write_debt, 1);
}

#[test]
fn frame_analyzer_attributes_cpu_wait_to_bltpri_bus_access() {
    // The A fetch denies the CPU, then the bus-free first-D bubble grants
    // the read while the blitter continues through its internal tail.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN | DMACON_BLTPRI;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x09F0;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    bus.mem.chip_ram[0x10] = 0x12;
    bus.mem.chip_ram[0x11] = 0x34;
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);
    bus.advance_chipset(2);
    bus.set_frame_analyzer_enabled(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.grant_cpu_bus_access(2, CpuBusAccessKind::Read);
    let (cck, _) = bus.take_slice_bus_advance();
    assert_eq!(cck, 3);
    assert!(bus.blitter.busy, "the final D write is still pending");

    let trace = bus
        .frame_bus_trace()
        .expect("the armed analyzer records the slice");
    assert_eq!(trace.cpu_wait_cck, 1);
    assert_eq!(
        trace.cpu_wait_by_class[CpuWaitClass::BlitterNasty.accounting_index()],
        1
    );
    assert_eq!(
        trace.cpu_wait_by_kind[CpuBusAccessKind::Read.accounting_index()],
        1
    );
    let vpos = bus.agnus.vpos as usize;
    let waits = trace.cpu_wait_row(vpos).expect("traced beam row");
    let owners = trace.owner_row(vpos).expect("traced beam row");
    assert_eq!(waits[0x22], b'N');
    assert_eq!(waits[0x23], b'.');
    assert_eq!(owners[0x22], b'L');
    assert_eq!(waits[0x24], b'.');
    assert_eq!(owners[0x23], b'P');
    assert_eq!(owners[0x24], b'.');
}

#[test]
fn bitplane_slot_plan_key_ignores_denise_only_bplcon0_bits() {
    let fetch_shape = 0x5000;
    let denise_only_bits = 0x0F9F;

    assert_eq!(
        bitplane_slot_plan_bplcon0_key(fetch_shape, false),
        bitplane_slot_plan_bplcon0_key(fetch_shape | denise_only_bits, false)
    );
}

#[test]
fn bitplane_slot_plan_key_tracks_fetch_shape_bplcon0_bits() {
    let base = 0x5000;

    assert_ne!(
        bitplane_slot_plan_bplcon0_key(base, false),
        bitplane_slot_plan_bplcon0_key(base ^ 0x1000, false),
        "plane-count changes alter Agnus bitplane fetch ownership"
    );
    assert_ne!(
        bitplane_slot_plan_bplcon0_key(base, false),
        bitplane_slot_plan_bplcon0_key(base | 0x8000, false),
        "hires changes alter bitplane fetch cadence"
    );
    assert_ne!(
        bitplane_slot_plan_bplcon0_key(base, false),
        bitplane_slot_plan_bplcon0_key(base | 0x0040, false),
        "shres changes alter bitplane fetch cadence"
    );

    assert_eq!(
        bitplane_slot_plan_bplcon0_key(base, false),
        bitplane_slot_plan_bplcon0_key(base | 0x0010, false),
        "OCS/ECS do not decode AGA BPU3"
    );
    assert_ne!(
        bitplane_slot_plan_bplcon0_key(base, true),
        bitplane_slot_plan_bplcon0_key(base | 0x0010, true),
        "AGA BPU3 changes bitplane fetch ownership"
    );
}

#[test]
fn bitplane_slot_plan_cache_keeps_recent_fetch_shapes() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00D0;

    let shapes = [0x1000, 0x2000, 0x5000];
    for &bplcon0 in &shapes {
        assert!(bus.bitplane_slot_plan_for_bplcon0(bplcon0).is_some());
    }
    assert!(bus.bitplane_slot_plan_for_bplcon0(shapes[0]).is_some());

    let cache = bus.bitplane_slot_plan_cache.entries_snapshot();
    let keys = shapes.map(|bplcon0| bitplane_slot_plan_bplcon0_key(bplcon0, false));
    assert_eq!(
        bus.bitplane_slot_plan_cache
            .last_hit_entry()
            .map(|(key, _)| key.bplcon0),
        Some(keys[0]),
        "a cache hit should become the next lookup fast path without moving entries"
    );
    for key in keys {
        assert!(
            cache
                .iter()
                .any(|entry| matches!(entry, Some((cached, _)) if cached.bplcon0 == key)),
            "recent fetch shape {key:#06X} should remain cached"
        );
    }
}

#[test]
fn wide_bitplane_hot_line_matches_dynamic_slot_arbitration() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0003);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0030;
    bus.denise.ddfstop = 0x00D0;
    bus.denise.bplcon0 = 0x5000;

    for hpos in 0..bus.agnus.current_line_cck() {
        assert_eq!(
            bus.bitplane_slot_active_at(bus.agnus.vpos, hpos),
            bus.dynamic_bitplane_slot_active_at(bus.agnus.vpos, hpos),
            "wide-FMODE slot mismatch at hpos {hpos:#04x}"
        );
    }
    assert!(bus.wide_bitplane_hot_line.is_current(bus.agnus.vpos));

    bus.ddf_seq_invalidate_line();
    assert_eq!(
        bus.wide_bitplane_dynamic_vpos.get(),
        Some(bus.agnus.vpos),
        "a mid-line fetch-register change must select the dynamic fallback"
    );
    for hpos in 0..bus.agnus.current_line_cck() {
        assert_eq!(
            bus.bitplane_slot_active_at(bus.agnus.vpos, hpos),
            bus.dynamic_bitplane_slot_active_at(bus.agnus.vpos, hpos)
        );
    }
}

/// Skipping the capture on a wide-FMODE line is only sound where a clock by
/// clock capture of that line would have fetched nothing.
#[test]
fn wide_capture_skips_only_colour_clocks_that_fetch_nothing() {
    let (mut skipped, mut busy) = (0u32, 0u32);
    for fmode in [0x0001, 0x0002, 0x0003] {
        for bplcon0 in [
            0x1000, 0x3000, 0x6000, 0x7000, 0x0010, // lo-res, 1 to 8 planes
            0x9000, 0xC000, 0x8010, // hi-res
            0x1040, 0x4040, // super-hi-res
        ] {
            for (ddfstrt, ddfstop) in [(0x18, 0xD8), (0x38, 0xD0), (0x3A, 0xA0), (0x60, 0x90)] {
                let mut bus = empty_bus();
                bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
                bus.agnus.write_fmode(fmode);
                bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
                bus.agnus.vpos = 0x2C;
                bus.denise.diwstrt = 0x2C81;
                bus.denise.diwstop = 0x2DC1;
                bus.denise.ddfstrt = ddfstrt;
                bus.denise.ddfstop = ddfstop;
                bus.denise.bplcon0 = bplcon0;
                let vpos = bus.agnus.vpos;
                let start_cck = bus.emulated_cck;
                bus.bitplane_slot_active_at(vpos, 0);
                assert!(bus.wide_bitplane_hot_line.is_current(vpos));
                // Which clocks move a bitplane pointer, one at a time. The
                // last one also adds the modulo, zero here.
                let captures: Vec<bool> = (0..227)
                    .map(|hpos| {
                        let before = bus.display_dma_bplpt;
                        let cck = start_cck + u64::from(hpos);
                        bus.capture_wide_bitplane_dma_words(vpos, hpos, hpos + 1, cck);
                        before != bus.display_dma_bplpt
                    })
                    .collect();
                for from in 0..227usize {
                    for to in from + 1..=(from + 24).min(227) {
                        let fetches = captures[from..to].contains(&true);
                        busy += u32::from(fetches);
                        if bus.wide_bitplane_hot_line.captures_nothing_in(
                            vpos,
                            from as u32,
                            to as u32,
                        ) {
                            assert!(
                                !fetches,
                                "fmode={fmode} bplcon0={bplcon0:#06x} \
                                 ddf={ddfstrt:#x}-{ddfstop:#x} clocks {from:#x}..{to:#x}"
                            );
                            skipped += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(skipped > 100_000 && busy > 100_000, "{skipped} {busy}");
}

/// The Agnus vertical display gate is a flop (set on a DIWSTRT.V match,
/// reset on a DIWSTOP.V match), not a level comparison of the live
/// registers. A program that closes its main window and rewrites the whole
/// DIW during the closing line for a lower screen band (Kang Fu CD32's
/// status bar) must not see fetch resume in the tail of that line: the new
/// DIWSTRT only matches at its own later line, after every bitplane
/// pointer write of the split has landed.
#[test]
fn diw_vertical_flop_ignores_mid_frame_rewrite_of_a_closed_window() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0003);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0xC200; // hires, 4 planes
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00C8;
    // Window on lines 0xA0..0xB0, written through the register path so the
    // flop comparators run.
    assert!(!bus.write_custom_word_from(0x08E, 0xA081, BeamWriteSource::Cpu));
    assert!(!bus.write_custom_word_from(0x090, 0xB0C1, BeamWriteSource::Cpu));
    let advance_to_line = |bus: &mut Bus, vpos: u32| {
        while bus.agnus.vpos != vpos {
            bus.advance_chipset(1);
        }
    };
    let line_fetches =
        |bus: &Bus, vpos: u32| (0x38..0xD8).any(|hpos| bus.bitplane_slot_active_at(vpos, hpos));
    // Crossing DIWSTRT.V sets the flop: fetch runs inside the window.
    advance_to_line(&mut bus, 0xA8);
    assert!(
        line_fetches(&bus, 0xA8),
        "display line inside the window must fetch"
    );
    // Crossing DIWSTOP.V clears it.
    advance_to_line(&mut bus, 0xB0);
    assert!(!line_fetches(&bus, 0xB0), "the DIWSTOP line must not fetch");
    // Mid-line rewrite of the whole window, split style: the new range
    // covers the current line, but the old DIWSTOP already reset the flop
    // at this line's start and the new DIWSTRT only matches at 0xB1.
    while bus.agnus.hpos < 0x20 {
        bus.advance_chipset(1);
    }
    assert!(!bus.write_custom_word_from(0x08E, 0xB181, BeamWriteSource::Cpu));
    assert!(!bus.write_custom_word_from(0x090, 0xC1C1, BeamWriteSource::Cpu));
    assert!(
        !line_fetches(&bus, 0xB0),
        "a mid-line rewrite must not re-open the closed line (level semantics did)"
    );
    // The new window's own start line fetches.
    advance_to_line(&mut bus, 0xB1);
    assert!(
        line_fetches(&bus, 0xB1),
        "the rewritten window opens at its own DIWSTRT line"
    );
    // And its DIWSTOP line closes it again.
    advance_to_line(&mut bus, 0xC1);
    assert!(!line_fetches(&bus, 0xC1));
}

/// A window whose DIWSTOP line the beam never reaches (a VSTOP below 128
/// addresses lines 256-383) stays open only to the end of its own frame:
/// the progressive frame's last line, 312 (PAL), resets the vertical flop,
/// so the next frame's top starts closed until the window's own DIWSTRT
/// matches again (timing-test/vdiwprobe-flop pins the render).
#[test]
fn diw_vertical_flop_resets_at_the_standards_fixed_line() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0003);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0xC200; // hires, 4 planes
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00C8;
    // Open at line 0xA0; VSTOP $3C addresses line 316, past every PAL frame.
    assert!(!bus.write_custom_word_from(0x08E, 0xA081, BeamWriteSource::Cpu));
    assert!(!bus.write_custom_word_from(0x090, 0x3CC1, BeamWriteSource::Cpu));
    let advance_to_line = |bus: &mut Bus, vpos: u32| {
        while bus.agnus.vpos != vpos {
            bus.advance_chipset(1);
        }
    };
    let line_fetches =
        |bus: &Bus, vpos: u32| (0x38..0xD8).any(|hpos| bus.bitplane_slot_active_at(vpos, hpos));
    // The window opens at DIWSTRT.V and, with the stop unreachable, is
    // still open on the line before the frame's last line.
    advance_to_line(&mut bus, 0xA8);
    assert!(line_fetches(&bus, 0xA8));
    advance_to_line(&mut bus, 311);
    assert!(
        line_fetches(&bus, 311),
        "an unreachable DIWSTOP keeps the window open to the frame's end"
    );
    // PAL line 312 resets the flop; the next frame's top stays closed
    // until DIWSTRT matches again.
    advance_to_line(&mut bus, 312);
    assert!(
        !line_fetches(&bus, 312),
        "the standard's fixed line 312 must reset the vertical flop"
    );
    advance_to_line(&mut bus, 0x30);
    assert!(
        !line_fetches(&bus, 0x30),
        "the next frame's top must not inherit the open window"
    );
    advance_to_line(&mut bus, 0xA0);
    assert!(
        line_fetches(&bus, 0xA0),
        "the window's own DIWSTRT re-opens it in the next frame"
    );
}

/// The forced reset follows the field being scanned, not the video
/// standard's fixed line: an interlaced PAL short field ends on line 311,
/// and that line resets the flop, so an unreachable-stop window closes with
/// its own field and the following long field starts closed until its
/// DIWSTRT matches (timing-test/vdiwprobe-lace pins the render). A reset
/// on line 312 alone (vAmiga) carries the window across the short field's
/// wrap into the long field's top.
#[test]
fn diw_vertical_flop_resets_on_an_interlaced_short_fields_last_line() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0003);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0xC204; // hires, 4 planes, LACE
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00C8;
    bus.agnus.set_lace(true);
    bus.agnus.lof = false; // start inside a short field (312 lines)
    assert_eq!(bus.agnus.current_frame_lines(), 312);
    // Open at line 0xA0; VSTOP $3C addresses line 316, never reached.
    assert!(!bus.write_custom_word_from(0x08E, 0xA081, BeamWriteSource::Cpu));
    assert!(!bus.write_custom_word_from(0x090, 0x3CC1, BeamWriteSource::Cpu));
    let advance_to_line = |bus: &mut Bus, vpos: u32| {
        while bus.agnus.vpos != vpos {
            bus.advance_chipset(1);
        }
    };
    let line_fetches =
        |bus: &Bus, vpos: u32| (0x38..0xD8).any(|hpos| bus.bitplane_slot_active_at(vpos, hpos));
    advance_to_line(&mut bus, 0xA8);
    assert!(line_fetches(&bus, 0xA8));
    advance_to_line(&mut bus, 310);
    assert!(
        line_fetches(&bus, 310),
        "an unreachable DIWSTOP keeps the window open to the field's end"
    );
    // The short field's last line (311) resets the flop.
    advance_to_line(&mut bus, 311);
    assert!(
        !line_fetches(&bus, 311),
        "a short field's last line must force-reset the flop"
    );
    // The following long field starts closed and opens at DIWSTRT.
    advance_to_line(&mut bus, 0x30);
    assert_eq!(bus.agnus.current_frame_lines(), 313);
    assert!(
        !line_fetches(&bus, 0x30),
        "the window must not carry across the short field's wrap"
    );
    advance_to_line(&mut bus, 0xA0);
    assert!(
        line_fetches(&bus, 0xA0),
        "the long field opens at its own DIWSTRT"
    );
    // The long field runs one line further: 311 fetches, 312 resets.
    advance_to_line(&mut bus, 311);
    assert!(
        line_fetches(&bus, 311),
        "a long field's line 311 is not its last line"
    );
    advance_to_line(&mut bus, 312);
    assert!(
        !line_fetches(&bus, 312),
        "the long field's last line 312 resets the flop"
    );
}

/// The A1000's DIP Agnus forces the vertical window closed on line zero,
/// where its vertical blank starts, not on the field's last line: with an
/// unreachable DIWSTOP an interlaced short field still shows its line 311
/// and a long field its line 312, and each next field's top starts closed
/// (WinUAE and Minimig model the same split). The DIP Agnus is the OCS
/// Agnus of the machine with the WCS at $FC0000; an ECS Agnus fitted to
/// that machine keeps the later Agnus's last-line rule.
#[test]
fn a1000_dip_agnus_resets_the_vertical_window_on_line_zero() {
    let laced_bus = |agnus: AgnusRevision| {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(agnus, DeniseRevision::Ocs);
        bus.mem.wcs = vec![0u8; crate::memory::WCS_SIZE];
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.bplcon0 = 0x1204; // 1 plane, LACE
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x00D0;
        bus.agnus.set_lace(true);
        bus.agnus.lof = false; // start inside a short field (312 lines)
                               // Open at line 0xA0; VSTOP $3C addresses line 316, never reached.
        assert!(!bus.write_custom_word_from(0x08E, 0xA081, BeamWriteSource::Cpu));
        assert!(!bus.write_custom_word_from(0x090, 0x3CC1, BeamWriteSource::Cpu));
        bus
    };
    let advance_to_line = |bus: &mut Bus, vpos: u32| {
        while bus.agnus.vpos != vpos {
            bus.advance_chipset(1);
        }
    };
    let open = |bus: &Bus| bus.diw_vertical_open_at(bus.agnus.vpos);

    let mut bus = laced_bus(AgnusRevision::Ocs);
    advance_to_line(&mut bus, 0xA8);
    assert!(open(&bus));
    advance_to_line(&mut bus, 311);
    assert!(open(&bus), "the A1000 shows a short field's last line");
    advance_to_line(&mut bus, 0);
    assert_eq!(bus.agnus.current_frame_lines(), 313);
    assert!(!open(&bus), "line zero closes the window");
    advance_to_line(&mut bus, 0x30);
    assert!(!open(&bus), "the long field's top starts closed");
    advance_to_line(&mut bus, 0xA0);
    assert!(open(&bus), "the long field opens at its own DIWSTRT");
    advance_to_line(&mut bus, 312);
    assert!(open(&bus), "the A1000 shows a long field's last line");
    advance_to_line(&mut bus, 0);
    assert_eq!(bus.agnus.current_frame_lines(), 312);
    assert!(!open(&bus), "line zero closes the window again");

    let mut bus = laced_bus(AgnusRevision::Ecs8372Rev4);
    advance_to_line(&mut bus, 311);
    assert!(
        !open(&bus),
        "an ECS Agnus in the A1000 resets on the short field's last line"
    );
}

/// Both fields of an interlaced NTSC screen whose DIWSTOP is the long
/// field's last line (262) open on the same DIWSTRT line: the long field
/// shows lines 21..261, the short field 21..260 (its own last line, 261,
/// resets the flop). The Video Toaster 4.2 switcher programs exactly this
/// window (DIWSTRT $155C, DIWSTOP $06D1) and sizes its planes for those
/// 241 + 240 lines; carrying the short field's window into the long field
/// started the long field a line early and wove the screen with its fields
/// swapped.
#[test]
fn interlaced_ntsc_fields_open_on_the_same_line_with_diwstop_on_the_long_fields_last_line() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.set_video_standard(VideoStandard::Ntsc);
    bus.agnus.write_fmode(0x0003);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0xC204; // hires, 4 planes, LACE
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00C8;
    bus.agnus.set_lace(true);
    bus.agnus.lof = true; // start inside a long field (263 lines)
    assert_eq!(bus.agnus.current_frame_lines(), 263);
    assert!(!bus.write_custom_word_from(0x08E, 0x155C, BeamWriteSource::Cpu));
    assert!(!bus.write_custom_word_from(0x090, 0x06D1, BeamWriteSource::Cpu));
    let advance_to_line = |bus: &mut Bus, vpos: u32| {
        while bus.agnus.vpos != vpos {
            bus.advance_chipset(1);
        }
    };
    let line_fetches =
        |bus: &Bus, vpos: u32| (0x38..0xD8).any(|hpos| bus.bitplane_slot_active_at(vpos, hpos));
    // Run the long field to its end, then check two full fields, short
    // then long, line by line around both window edges.
    advance_to_line(&mut bus, 261);
    assert!(line_fetches(&bus, 261));
    advance_to_line(&mut bus, 262);
    assert!(
        !line_fetches(&bus, 262),
        "DIWSTOP line 262 closes the long field"
    );
    for (field_lines, last_shown) in [(262, 260), (263, 261)] {
        advance_to_line(&mut bus, 0);
        assert_eq!(bus.agnus.current_frame_lines(), field_lines);
        for vpos in 0..field_lines {
            advance_to_line(&mut bus, vpos);
            assert_eq!(
                line_fetches(&bus, vpos),
                (21..=last_shown).contains(&vpos),
                "{field_lines}-line field, line {vpos}"
            );
        }
    }
}

#[test]
fn wide_bitplane_line_stays_dynamic_when_control_delay_crosses_wrap() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0003);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = bus.agnus.current_line_cck() - 1;
    bus.denise.bplcon0 = 0x1000;

    assert!(!bus.write_custom_word_from(0x100, 0x5000, BeamWriteSource::Cpu));
    bus.advance_chipset(1);

    assert_eq!(bus.agnus.vpos, 0x2D);
    assert_eq!(
        bus.wide_bitplane_dynamic_vpos.get(),
        Some(0x2D),
        "the next line must follow the delayed BPLCON0 transition dynamically"
    );
}

#[test]
fn restored_wide_bitplane_line_reenters_dynamic_arbitration() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0003);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x35;
    bus.emulated_cck = u64::from(bus.agnus.hpos);
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0030;
    bus.denise.ddfstop = 0x00D0;
    bus.denise.bplcon0 = 0;
    bus.bitplane_bplcon0_delay = Some(BitplaneBplcon0Delay {
        previous: 0x5000,
        changed_at_cck: bus.emulated_cck - 3,
    });

    // Serde-skipped cache state defaults to an apparently static line. At
    // this point the coarse delay has expired, but the current fetch block
    // still owns the previous BPLCON0 shape.
    assert!(bus.bitplane_slot_plan_for_bplcon0(0).is_none());
    assert!(
        (bus.agnus.hpos..bus.agnus.current_line_cck())
            .any(|hpos| bus.dynamic_bitplane_slot_active_at(bus.agnus.vpos, hpos)),
        "the delayed previous-value fallback should own a remaining slot"
    );

    bus.reset_transient_video_after_state_load();

    assert_eq!(
        bus.wide_bitplane_dynamic_vpos.get(),
        Some(bus.agnus.vpos),
        "the restored partial line must not publish one static fetch shape"
    );
    assert!(!bus.wide_bitplane_hot_line.is_current(bus.agnus.vpos));
    for hpos in bus.agnus.hpos..bus.agnus.current_line_cck() {
        assert_eq!(
            bus.bitplane_slot_active_at(bus.agnus.vpos, hpos),
            bus.dynamic_bitplane_slot_active_at(bus.agnus.vpos, hpos)
        );
    }
}

fn render_color_write_x(hpos: u32) -> usize {
    hpos.saturating_sub(RENDER_COLOR_WRITE_HPOS_FB0)
        .saturating_mul(4)
        .min(FB_WIDTH as u32) as usize
}

struct NoopSerial;

impl SerialSink for NoopSerial {
    fn write_byte(&mut self, _b: u8, _at_cck: u64) {}
    fn flush(&mut self) {}
}

struct NoopAudio;

impl AudioSink for NoopAudio {
    fn push(&mut self, _left: f32, _right: f32) {}
    fn flush(&mut self) {}
}

type SharedFrames = Rc<RefCell<Vec<(f32, f32)>>>;

struct CollectAudio {
    frames: SharedFrames,
}

impl AudioSink for CollectAudio {
    fn push(&mut self, left: f32, right: f32) {
        self.frames.borrow_mut().push((left, right));
    }

    fn flush(&mut self) {}
}

pub(super) fn empty_bus() -> Bus {
    empty_bus_with_chip_ram(512 * 1024)
}

fn empty_bus_with_chip_ram(chip_ram_bytes: usize) -> Bus {
    Bus::new(
        Memory {
            chip_ram: vec![0; chip_ram_bytes],
            slow_ram: Vec::new(),
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: vec![0; 512 * 1024],
            overlay: true,
            zorro: crate::zorro::ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        },
        Paula::new(Box::new(NoopSerial), Box::new(NoopAudio)),
        FloppyController::default(),
    )
}

fn empty_bus_with_collect_audio() -> (Bus, SharedFrames) {
    let frames = Rc::new(RefCell::new(Vec::new()));
    let bus = Bus::new(
        Memory {
            chip_ram: vec![0; 512 * 1024],
            slow_ram: Vec::new(),
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: vec![0; 512 * 1024],
            overlay: true,
            zorro: crate::zorro::ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        },
        Paula::new(
            Box::new(NoopSerial),
            Box::new(CollectAudio {
                frames: Rc::clone(&frames),
            }),
        ),
        FloppyController::default(),
    );
    (bus, frames)
}

fn temp_bus_adf() -> std::path::PathBuf {
    let id = BUS_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("copperline-bus-{}-{id}.adf", std::process::id()))
}

/// Drive the Amiga-side KDAT handshake the way the boot ROM does:
/// SPMODE out (KDAT low), a pulse of device time, SPMODE back in.
fn keyboard_handshake(bus: &mut Bus) {
    let cra = (REG_CRA as u64) << 8;
    let _ = bus.cia_a_write(cra, 1, 0x40);
    bus.advance_devices(310);
    let _ = bus.cia_a_write(cra, 1, 0x00);
}

fn write_chip_word(bus: &mut Bus, off: usize, val: u16) {
    let bytes = val.to_be_bytes();
    bus.mem.chip_ram[off] = bytes[0];
    bus.mem.chip_ram[off + 1] = bytes[1];
}

/// Build a captured bitplane row sized to `words_per_row`, placing
/// `plane_words[p]` into plane `p` (each a list of (word_index,
/// value)). The render path only accepts a captured row whose
/// `words_per_row` matches the value it computes from the line's
/// display window, so beam-replay tests must size their injected
/// rows to that width rather than a single word.
fn captured_row(
    nplanes: usize,
    words_per_row: usize,
    plane_words: &[&[(usize, u16)]],
) -> CapturedBitplaneRow {
    let mut planes: [Vec<u16>; 8] = Default::default();
    for (p, plane) in planes.iter_mut().enumerate().take(nplanes) {
        *plane = vec![0u16; words_per_row];
        if let Some(words) = plane_words.get(p) {
            for &(idx, value) in *words {
                plane[idx] = value;
            }
        }
    }
    CapturedBitplaneRow {
        nplanes,
        words_per_row,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes,
    }
}

fn run_copper_moves_at(bus: &mut Bus, cop1: usize, vpos: u32, hpos: u32, moves: &[(u16, u16)]) {
    for (idx, &(register, value)) in moves.iter().enumerate() {
        let off = cop1 + idx * 4;
        write_chip_word(bus, off, register);
        write_chip_word(bus, off + 2, value);
    }
    let end = cop1 + moves.len() * 4;
    write_chip_word(bus, end, 0xFFFF);
    write_chip_word(bus, end + 2, 0xFFFE);

    bus.agnus.dmacon |= DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = vpos;
    bus.agnus.hpos = hpos;
    bus.copper.jump(cop1 as u32);
    // Each MOVE spans 4 color clocks (fetch, idle, fetch+write, idle), so
    // advance four per move plus a little slack for the trailing fetch.
    bus.advance_chipset((moves.len() * 4 + 2) as u32);
}

fn write_copper_wait_then_move(
    bus: &mut Bus,
    cop1: usize,
    wait_first: u16,
    wait_second: u16,
    move_register: u16,
    move_value: u16,
) {
    write_chip_word(bus, cop1, wait_first);
    write_chip_word(bus, cop1 + 2, wait_second);
    write_chip_word(bus, cop1 + 4, move_register);
    write_chip_word(bus, cop1 + 6, move_value);
    write_chip_word(bus, cop1 + 8, 0xFFFF);
    write_chip_word(bus, cop1 + 10, 0xFFFE);
}

fn run_copper_guarded_move(revision: AgnusRevision, register: u16, cdang: bool) -> Bus {
    let mut bus = empty_bus();
    bus.set_agnus_revision(revision);
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, register);
    write_chip_word(&mut bus, cop1 + 2, 0x1234);
    write_chip_word(&mut bus, cop1 + 4, 0x0182);
    write_chip_word(&mut bus, cop1 + 6, 0x0ABC);
    write_chip_word(&mut bus, cop1 + 8, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 10, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    if cdang {
        assert!(!bus.custom_write(0x02E, 2, 0x0002));
    }
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(8);
    bus
}

fn bus_with_pending_two_word_a_to_d_blit() -> Bus {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x09F0;
    bus.blitter.bltcon1 = 0;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    write_chip_word(&mut bus, 0x10, 0x1111);
    write_chip_word(&mut bus, 0x12, 0x2222);
    write_chip_word(&mut bus, 0x14, 0x3333);

    assert!(!bus.custom_write(0x058, 2, ((1 << 6) | 2) as u64));
    assert!(bus.blitter.busy);
    assert_eq!(bus.next_blitter_completion_cck(), Some(8));
    bus
}

fn assert_busy_blitter_register_write_drains_current_blit<F>(
    off: u16,
    value: u16,
    assert_latched: F,
) where
    F: FnOnce(&Bus),
{
    let mut bus = bus_with_pending_two_word_a_to_d_blit();

    assert!(!bus.custom_write(off as u64, 2, value as u64));

    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0x11, 0x11, 0x22, 0x22]);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), None);
    assert_latched(&bus);
}

fn write_chip_word_wrapping(bus: &mut Bus, off: usize, val: u16) {
    let len = bus.mem.chip_ram.len();
    let bytes = val.to_be_bytes();
    bus.mem.chip_ram[off % len] = bytes[0];
    bus.mem.chip_ram[(off + 1) % len] = bytes[1];
}

/// POS/CTL words with `hstart` in the REGISTER domain (what the DMA
/// descriptor tests place in chip RAM and read back from captures).
fn sprite_control_words(vstart: u16, vstop: u16, hstart: u16) -> (u16, u16) {
    let pos = ((vstart & 0x00FF) << 8) | ((hstart >> 1) & 0x00FF);
    let ctl = ((vstop & 0x00FF) << 8)
        | ((vstart & 0x0100) >> 6)
        | ((vstop & 0x0100) >> 7)
        | (hstart & 0x0001);
    (pos, ctl)
}

/// POS/CTL words for a sprite whose FIRST OUTPUT PIXEL sits at lo-res
/// position `hstart`: the register value is one lo-res position lower
/// because Denise's serializer emits one lo-res pixel after the
/// comparator match (`SPRITE_OUTPUT_DELAY_LORES`). The collision tests
/// are written against output positions.
fn sprite_control_words_for_output(vstart: u16, vstop: u16, hstart: u16) -> (u16, u16) {
    sprite_control_words(vstart, vstop, hstart - SPRITE_OUTPUT_DELAY_LORES as u16)
}

/// Cross the vertical-blank reset line (PAL $19) over the whole sprite slot
/// band: the reset forces every channel's vstop to that line, so its slots
/// fetch the POS/CTL control words from SPRxPT the way hardware loads them
/// at the start of each field.
fn sprite_fetch_control_words_at_reset_line(bus: &mut Bus) {
    for sprite in 0..8 {
        let _ = bus.captured_sprite_line_at(sprite, 0x19);
    }
}

/// A state written while the device clock still had a wall-clock mode
/// carries that mode's fields. They are ignored: the state loads, and
/// nothing in it can put device time on the host's clock.
#[test]
fn a_device_clock_from_an_older_state_loads_without_its_wall_clock_fields() {
    #[derive(serde::Serialize)]
    struct OlderDeviceClock {
        realtime_enabled: bool,
        realtime_cck_remainder: u128,
        realtime_delay_remainder: u128,
        cia_tick_remainder_cck: u32,
    }
    let older = OlderDeviceClock {
        realtime_enabled: true,
        realtime_cck_remainder: 123_456_789,
        realtime_delay_remainder: 42,
        cia_tick_remainder_cck: 3,
    };
    let mut bytes = Vec::new();
    crate::savestate::chunk::encode(&older, &mut bytes).unwrap();
    let clock: DeviceClock = crate::savestate::chunk::decode(&bytes).unwrap();
    assert_eq!(clock.cia_tick_remainder_cck, 3);
}

#[test]
fn pending_vbi_collapses_into_intreq_latch() {
    let mut bus = empty_bus();
    bus.paula.intreq = INT_VERTB;
    bus.pending_vbi = 1;

    bus.flush_pending_vbi();
    assert_eq!(bus.paula.intreq, INT_VERTB);
    assert_eq!(bus.pending_vbi, 0);

    bus.paula.intreq = 0;
    bus.pending_vbi = 1;
    bus.flush_pending_vbi();
    assert_eq!(bus.paula.intreq, INT_VERTB);
    assert_eq!(bus.pending_vbi, 0);
}

#[test]
fn frame_event_deadline_tracks_next_vbi() {
    let mut bus = empty_bus();
    bus.agnus.vpos = crate::chipset::agnus::PAL_LINES - 1;
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 4;

    assert_eq!(bus.next_frame_event_cck(), 4);
    let tick = bus.advance_devices(4);
    assert_eq!(tick.new_frames, 1);
    assert_ne!(bus.paula.intreq & INT_VERTB, 0);
}

#[test]
fn display_start_deadline_tracks_snapshot_boundary() {
    let mut bus = empty_bus();
    bus.current_frame_visible_start_vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.refresh_frame_geometry_visible_start();
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS - 1;
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 3;
    bus.mem.chip_ram[0] = 0x12;

    assert_eq!(bus.next_display_start_event_cck(), Some(3));
    let tick = bus.advance_chipset(3);
    assert_eq!(tick.new_lines, 1);
    assert!(bus.current_frame_display_snapshot_taken);
    assert_eq!(
        bus.current_frame_visible_start_vpos,
        RENDER_MIN_OVERSCAN_START_VPOS
    );
    assert_eq!(
        bus.current_frame_geometry.visible_start_vpos,
        RENDER_MIN_OVERSCAN_START_VPOS
    );
    assert_eq!(bus.current_frame_chip_ram[0], 0x12);
    assert_eq!(bus.next_display_start_event_cck(), None);
}

#[test]
fn display_start_deadline_tracks_early_vertical_overscan_diw() {
    let mut bus = empty_bus();
    bus.current_frame_visible_start_vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.refresh_frame_geometry_visible_start();
    bus.denise.diwstrt = 0x1C81;
    bus.agnus.vpos = RENDER_MIN_OVERSCAN_START_VPOS - 1;
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 3;
    bus.mem.chip_ram[0] = 0x12;

    assert_eq!(bus.next_display_start_event_cck(), Some(3));
    let tick = bus.advance_chipset(3);
    assert_eq!(tick.new_lines, 1);
    assert!(bus.current_frame_display_snapshot_taken);
    assert_eq!(
        bus.current_frame_visible_start_vpos,
        RENDER_MIN_OVERSCAN_START_VPOS
    );
    assert_eq!(bus.current_frame_chip_ram[0], 0x12);
    assert_eq!(bus.next_display_start_event_cck(), None);
}

#[test]
fn cia_b_tod_alarm_deadline_tracks_hsync() {
    let mut bus = empty_bus();
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 5;
    bus.cia_b.write(REG_TODHI, 0);
    bus.cia_b.write(REG_TODMID, 0);
    bus.cia_b.write(REG_TODLO, 0);
    bus.cia_b.write(REG_CRB, 0x80);
    bus.cia_b.write(REG_TODHI, 0);
    bus.cia_b.write(REG_TODMID, 0);
    bus.cia_b.write(REG_TODLO, 2);
    bus.cia_b.write(REG_CRB, 0);

    assert_eq!(
        bus.next_cia_b_tod_alarm_cck(),
        Some(5 + COLORCLOCKS_PER_LINE)
    );
    let tick = bus.advance_devices(5 + COLORCLOCKS_PER_LINE);
    assert_eq!(tick.new_lines, 2);
    assert_ne!(bus.cia_b.read(REG_ICR) & 0x04, 0);
}

/// CIA-B's TOD pin is the horizontal sync, so the counter gains one per
/// line from wherever in the frame software loads it, whatever the length
/// of the fields it runs across.
#[test]
fn cia_b_tod_gains_one_per_line_from_a_mid_frame_load() {
    const START: u32 = 0x01_23F0;
    for (standard, lace) in [
        (VideoStandard::Pal, false),
        (VideoStandard::Pal, true),
        (VideoStandard::Ntsc, false),
        (VideoStandard::Ntsc, true),
    ] {
        let mut bus = empty_bus();
        bus.set_video_standard(standard);
        if lace {
            bus.denise.bplcon0 |= 0x0004;
            bus.agnus.set_lace(true);
        }
        bus.agnus.vpos = 100;
        bus.agnus.hpos = 50;
        let addr = |reg: usize| (reg as u64) << 8;
        let _ = bus.cia_b_write(addr(REG_TODHI), 1, u64::from(START >> 16));
        let _ = bus.cia_b_write(addr(REG_TODMID), 1, u64::from(START >> 8 & 0xFF));
        let _ = bus.cia_b_write(addr(REG_TODLO), 1, u64::from(START & 0xFF));

        let mut lines = 0;
        let mut frames = 0;
        while frames < 3 {
            let tick = bus.advance_devices(1_000);
            lines += tick.new_lines;
            frames += tick.new_frames;
            let count = u32::from(bus.cia_b.read(REG_TODHI)) << 16
                | u32::from(bus.cia_b.read(REG_TODMID)) << 8
                | u32::from(bus.cia_b.read(REG_TODLO));
            assert_eq!(
                count,
                START + lines,
                "{standard:?} lace={lace}: {lines} lines and {frames} frames after the load"
            );
        }
    }
}

/// The long-frame latch alone sets the field length, so a scan running
/// short fields without interlace also describes itself that way to the
/// renderer.
#[test]
fn a_non_laced_short_field_is_312_lines_in_the_beam_and_the_geometry() {
    let mut bus = empty_bus();
    assert_eq!(bus.frame_lines(), 313);
    assert!(!bus.write_custom_word_from(0x02A, 0x0000, BeamWriteSource::Cpu));
    let mut wraps = Vec::new();
    let mut lines = 0;
    while wraps.len() < 3 {
        let tick = bus.advance_devices(COLORCLOCKS_PER_LINE);
        lines += tick.new_lines;
        if tick.new_frames != 0 {
            wraps.push(std::mem::take(&mut lines));
            assert_eq!(bus.current_frame_geometry.frame_lines, 312);
            assert!(!bus.current_frame_geometry.lace);
        }
    }
    assert_eq!(wraps[1..], [312, 312]);
    // Setting the latch again restores long fields.
    assert!(!bus.write_custom_word_from(0x02A, 0x8000, BeamWriteSource::Cpu));
    bus.advance_devices(313 * COLORCLOCKS_PER_LINE);
    assert_eq!(bus.current_frame_geometry.frame_lines, 313);
}

#[test]
fn cia_b_mask_enable_propagates_latched_timer_interrupt_to_paula() {
    let mut bus = empty_bus();
    let addr = |reg: usize| (reg as u64) << 8;

    let _ = bus.cia_b_write(addr(REG_TALO), 1, 0);
    let _ = bus.cia_b_write(addr(REG_TAHI), 1, 0);
    let _ = bus.cia_b_write(addr(REG_CRA), 1, 0x01);

    assert!(!bus.cia_b.tick(3)); // two START stages, then the unmasked underflow
    assert_eq!(bus.paula.intreq & INT_EXTER, 0);

    let _ = bus.cia_b_write(addr(REG_ICR), 1, 0x80 | 0x01);

    // The output is delayed by the mask-write E phase; Paula then has its
    // independent four-CCK input stage. Check both sides of the raw boundary.
    assert_eq!(bus.paula.intreq & INT_EXTER, 0);
    bus.advance_devices(8);
    assert_eq!(bus.paula.intreq & INT_EXTER, 0);
    bus.advance_devices(1);
    assert_ne!(bus.paula.intreq & INT_EXTER, 0);
}

#[test]
fn cia_a_pc_strobe_reaches_parallel_port_and_ack_drives_cia_a_flag() {
    struct AckCapture(Arc<Mutex<Vec<(u8, u64)>>>);

    impl crate::parallel::ParallelPort for AckCapture {
        fn strobe(&mut self, data: u8, at_cck: u64) -> bool {
            self.0.lock().unwrap().push((data, at_cck));
            true
        }
    }

    let mut bus = empty_bus();
    let events = Arc::new(Mutex::new(Vec::new()));
    bus.attach_parallel_port(Box::new(AckCapture(Arc::clone(&events))));
    let addr = |reg: usize| (reg as u64) << 8;

    // FLAG is a delayed CIA source. Enable it, drive all eight printer data
    // pins on CIA-A port B, then access PRB: CIA-A pulses PC, the peripheral
    // accepts $A5, and its acknowledge falling edge latches CIA-A ICR.FLG.
    let _ = bus.cia_a_write(addr(REG_ICR), 1, 0x80 | 0x10);
    let _ = bus.cia_a_write(addr(REG_DDRB), 1, 0xFF);
    assert!(
        events.lock().unwrap().is_empty(),
        "DDRB sampling is not a strobe"
    );
    let _ = bus.cia_a_write(addr(REG_PRB), 1, 0xA5);

    assert_eq!(&*events.lock().unwrap(), &[(0xA5, 0)]);
    assert_ne!(bus.cia_a.debug_icr_data() & 0x10, 0);
    assert_eq!(bus.paula.intreq & INT_PORTS, 0, "FLAG pin has one-E lag");
    bus.advance_devices(5);
    assert!(bus.cia_a.irq_line_asserted());
    assert_eq!(
        bus.paula.intreq & INT_PORTS,
        0,
        "Paula input has its own stage"
    );
    bus.advance_devices(4);
    assert_ne!(bus.paula.intreq & INT_PORTS, 0);

    // A guest PRB read generates the same hardware PC pulse, so it strobes the
    // peripheral again with the latched pin levels.
    assert_eq!(bus.cia_a_read(addr(REG_PRB), 1), 0xA5);
    assert_eq!(events.lock().unwrap().len(), 2);
}

#[test]
fn parallel_peripheral_drives_cia_b_centronics_status_inputs() {
    let mut bus = empty_bus();
    let addr = |reg: usize| (reg as u64) << 8;

    // An empty port: BUSY, POUT, and SEL float high on the pull-ups, like
    // the serial handshake inputs on PA3-5 with nothing on the serial port
    // (the test bus's sink is an unplugged cable). parallel.device reads
    // this as a busy offline printer and never sends a byte, as on a real
    // machine.
    assert_eq!(bus.cia_b_read(addr(REG_PRA), 1), 0xFF);

    // A printer holds SEL high with BUSY and POUT low, so the guest reads
    // $FC: online, ready, paper loaded.
    let path = std::env::temp_dir().join(format!(
        "copperline-bus-parallel-status-{}.raw",
        std::process::id()
    ));
    let printer = crate::parallel::FileParallelPort::create(&path).unwrap();
    bus.attach_parallel_port(Box::new(printer));
    assert_eq!(bus.cia_b_read(addr(REG_PRA), 1), 0xFC);

    // Pins the guest switches to outputs stay CIA-driven: BUSY written high
    // as an output reads back high even with the printer attached.
    let _ = bus.cia_b_write(addr(REG_DDRA), 1, 0x01);
    let _ = bus.cia_b_write(addr(REG_PRA), 1, 0x01);
    assert_eq!(bus.cia_b_read(addr(REG_PRA), 1), 0xFD);

    let _ = std::fs::remove_file(path);
}

#[test]
fn cia_b_pra_writes_push_dtr_rts_to_serial_sink() {
    struct RecordOutputs(Arc<Mutex<Vec<(bool, bool)>>>);
    impl SerialSink for RecordOutputs {
        fn write_byte(&mut self, _b: u8, _at_cck: u64) {}
        fn flush(&mut self) {}
        fn set_control_outputs(&mut self, dtr: bool, rts: bool) {
            self.0.lock().unwrap().push((dtr, rts));
        }
    }
    let mut bus = empty_bus();
    let calls = Arc::new(Mutex::new(Vec::new()));
    bus.paula.serial = Box::new(RecordOutputs(Arc::clone(&calls)));
    let addr = |reg: usize| (reg as u64) << 8;

    // A DDR flip alone (PA7/PA6 still inputs, released = deasserted) must
    // also push, since it can change which side is driving the pins.
    let _ = bus.cia_b_write(addr(REG_DDRA), 1, 0x00);
    assert_eq!(*calls.lock().unwrap().last().unwrap(), (false, false));

    // Switch /DTR and /RTS to outputs and drive both low = asserted.
    let _ = bus.cia_b_write(addr(REG_DDRA), 1, 0xC0);
    let _ = bus.cia_b_write(addr(REG_PRA), 1, 0x00);
    assert_eq!(*calls.lock().unwrap().last().unwrap(), (true, true));

    // Raise /DTR, keep /RTS asserted.
    let _ = bus.cia_b_write(addr(REG_PRA), 1, 0x80);
    assert_eq!(*calls.lock().unwrap().last().unwrap(), (false, true));
}

#[test]
fn serper_write_pushes_baud_to_serial_sink() {
    struct RecordBaud(Arc<Mutex<Option<u32>>>);
    impl SerialSink for RecordBaud {
        fn write_byte(&mut self, _b: u8, _at_cck: u64) {}
        fn flush(&mut self) {}
        fn baud_changed(&mut self, bps: u32) {
            *self.0.lock().unwrap() = Some(bps);
        }
    }
    let mut bus = empty_bus();
    let baud = Arc::new(Mutex::new(None));
    bus.paula.serial = Box::new(RecordBaud(Arc::clone(&baud)));

    // Divisor 372 is the SERPER value for ~9600 bps.
    let _ = bus.write_custom_word_from(0x032, 372, BeamWriteSource::Cpu);
    assert_eq!(*baud.lock().unwrap(), Some(PAULA_CLOCK_HZ / 373));
}

#[test]
fn state_adoption_republishes_serper_rate_to_the_serial_sink() {
    // A host sink moved onto a restored machine never saw that machine's
    // SERPER written; a sink that keeps a real port at the guest's rate
    // (mode = "device") needs the restored rate pushed, the way the
    // restored /DTR and /RTS are.
    struct RecordBaud(Arc<Mutex<Vec<u32>>>);
    impl SerialSink for RecordBaud {
        fn write_byte(&mut self, _b: u8, _at_cck: u64) {}
        fn flush(&mut self) {}
        fn baud_changed(&mut self, bps: u32) {
            self.0.lock().unwrap().push(bps);
        }
    }
    let mut live = empty_bus();
    let rates = Arc::new(Mutex::new(Vec::new()));
    live.paula.serial = Box::new(RecordBaud(Arc::clone(&rates)));
    // The live machine was at 9600; the restored one had programmed
    // 19200 (divisor 184).
    let _ = live.write_custom_word_from(0x032, 372, BeamWriteSource::Cpu);
    let mut restored = empty_bus();
    restored.paula.serper = 184;
    restored.adopt_host_resources(&mut live).unwrap();
    assert_eq!(
        *rates.lock().unwrap(),
        vec![PAULA_CLOCK_HZ / 373, PAULA_CLOCK_HZ / 185]
    );
}

#[test]
fn serial_device_drives_cia_b_handshake_inputs() {
    use crate::serial::{SerialControlLines, CIAB_PA_CD, CIAB_PA_CTS, CIAB_PA_DSR};

    struct LinesSerial(SerialControlLines);
    impl SerialSink for LinesSerial {
        fn write_byte(&mut self, _b: u8, _at_cck: u64) {}
        fn flush(&mut self) {}
        fn control_lines(&self) -> SerialControlLines {
            self.0
        }
    }

    let mut bus = empty_bus();
    let addr = |reg: usize| (reg as u64) << 8;

    // Nothing on the serial port: /DSR, /CTS, and /CD float high, so a
    // 7-wire guest waits for CTS forever, as on a real machine with no
    // cable.
    assert_eq!(bus.cia_b_read(addr(REG_PRA), 1), 0xFF);

    // A present device with no carrier asserts DSR and CTS; the 1489
    // receivers invert them, so the guest reads those pins low and /CD
    // still high.
    bus.paula.serial = Box::new(LinesSerial(SerialControlLines::READY));
    assert_eq!(
        bus.cia_b_read(addr(REG_PRA), 1),
        0xFF & !(CIAB_PA_DSR | CIAB_PA_CTS) as u64
    );

    // Carrier up: all three low. This is the byte serial.device hands back
    // in SDCMD_QUERY's io_Status low byte.
    bus.paula.serial = Box::new(LinesSerial(SerialControlLines::CONNECTED));
    assert_eq!(
        bus.cia_b_read(addr(REG_PRA), 1),
        0xFF & !(CIAB_PA_DSR | CIAB_PA_CTS | CIAB_PA_CD) as u64
    );

    // The CIA's own outputs are untouched: dropping /DTR (PA7) and raising
    // /RTS (PA6) reads back exactly as written.
    let _ = bus.cia_b_write(addr(REG_DDRA), 1, 0xC0);
    let _ = bus.cia_b_write(addr(REG_PRA), 1, 0x40);
    assert_eq!(
        bus.cia_b_read(addr(REG_PRA), 1),
        0x7F & !(CIAB_PA_DSR | CIAB_PA_CTS | CIAB_PA_CD) as u64
    );

    // A handshake pin the guest switches to an output stays CIA-driven even
    // while the device asserts the line: /CTS written high as an output
    // reads back high.
    let _ = bus.cia_b_write(addr(REG_DDRA), 1, u64::from(0xC0 | CIAB_PA_CTS));
    let _ = bus.cia_b_write(addr(REG_PRA), 1, u64::from(0x40 | CIAB_PA_CTS));
    assert_eq!(
        bus.cia_b_read(addr(REG_PRA), 1),
        0x7F & !(CIAB_PA_DSR | CIAB_PA_CD) as u64
    );
}

#[test]
fn floppy_index_flag_sync_delay_is_visible_to_cia_b_icr_polling() {
    let path = temp_bus_adf();
    std::fs::write(&path, vec![0u8; ADF_SIZE]).unwrap();
    let mut bus = empty_bus();
    bus.floppy.insert_disk_image(0, path.clone(), true).unwrap();
    bus.floppy.write_prb(0x77);

    let index_cck = bus
        .floppy
        .next_index_pulse_cck()
        .expect("motor-on selected disk should report the next index edge");
    assert!(index_cck > 1);
    assert_eq!(bus.cia_b.read(REG_ICR) & 0x10, 0);

    bus.advance_devices(index_cck - 1);
    assert_eq!(bus.cia_b.read(REG_ICR) & 0x10, 0);

    bus.advance_devices(1);
    assert_eq!(bus.cia_b.read(REG_ICR) & 0x10, 0);

    bus.advance_devices(1);
    assert_ne!(bus.cia_b.read(REG_ICR) & 0x10, 0);

    let _ = std::fs::remove_file(path);
}

#[test]
fn cia_event_deadline_includes_divider_phase_and_deferred_time() {
    for phase in 0..5 {
        for pending in 0..=3 {
            let mut bus = empty_bus();
            bus.cia_a.ta_count = 2;
            bus.cia_a.ta_latch = 2;
            bus.cia_a.ta_running = true;
            bus.device_clock.cia_tick_remainder_cck = phase;
            bus.pending_device_cck = pending;
            assert_eq!(bus.next_cia_event_cck(), Some(15 - phase - pending));
        }
    }
    let mut bus = empty_bus();
    assert_eq!(bus.next_cia_event_cck(), None);
    bus.cia_b.ta_running = true;
    bus.cia_b.ta_count = 0;
    bus.device_clock.cia_tick_remainder_cck = 4;
    bus.pending_device_cck = 2;
    assert_eq!(bus.next_cia_event_cck(), Some(1));
}

#[test]
fn slice_bus_advance_ticks_shared_device_clock() {
    let mut bus = empty_bus();

    bus.record_slice_bus_advance(2, AgnusTick::default());
    bus.flush_timed_devices();

    assert_eq!(bus.device_clock.cia_tick_remainder_cck, 2);
}

#[test]
fn real_mode_cpu_bus_advance_ticks_cia_without_double_counting() {
    let mut bus = empty_bus();
    bus.cia_b.write(REG_TBLO, 4);
    bus.cia_b.write(REG_TBHI, 0);
    bus.cia_b.write(REG_CRB, 0x11);
    bus.cia_b.tick(3); // settle START+LOAD before testing bus-time accounting

    // Device ticks are deferred from the per-access advance and applied in
    // one batch at the next observation/boundary; flush to apply them here.
    bus.record_slice_bus_advance(10, AgnusTick::default());
    bus.flush_timed_devices();
    assert_eq!(bus.cia_b.tb_count, 2);

    // The cycle-exact model has no post-slice reconciliation: a slice whose
    // bus time fully covered its device time advances nothing afterwards.
    // (advance_devices flushes pending first, then ticks its own 0 cck.)
    bus.advance_devices(0);
    assert_eq!(bus.cia_b.tb_count, 2);
}

#[test]
fn audio_time_flushes_before_audio_register_write() {
    let (mut bus, frames) = empty_bus_with_collect_audio();
    bus.paula.set_led_filter_guest(false);
    bus.mem.chip_ram[0] = 0x7F;
    bus.mem.chip_ram[1] = 0x7F;
    bus.mem.chip_ram[2] = 0x7F;
    bus.mem.chip_ram[3] = 0x7F;
    bus.paula.write_audio_reg(0x00, 0, 0);
    bus.paula.write_audio_reg(0x02, 0, 0);
    bus.paula.write_audio_reg(0x04, 2, 0);
    bus.paula.write_audio_reg(0x06, 80, 0);
    bus.paula.write_audio_reg(0x08, 64, 0);
    assert!(!bus.custom_write(0xDFF096, 2, (0x8000 | DMACON_DMAEN | 0x0001) as u64));

    // Two scanlines for the two start-up fetches, then enough output time
    // for the band-limiting decimators to settle on the held sample -- the
    // mix reaches its DC level only once their tap histories have filled.
    bus.advance_chipset(6000);
    frames.borrow_mut().clear();

    let _ = bus.custom_write(0xDFF0A8, 2, 0);
    let frames = frames.borrow();
    let audible = 0.5 * 127.0 * 64.0 * crate::chipset::paula::PAULA_MIX_SCALE;
    assert!(
        frames.iter().any(|(left, _)| left.abs() > audible),
        "pending audio should be mixed with the old volume before AUD0VOL is changed: {frames:?}"
    );
}

#[test]
fn audio_irq_deadline_accounts_for_pending_audio_time() {
    let mut bus = empty_bus();
    // IRQ-mode output: a CPU AUDxDAT write starts direct playback, and every
    // word start raises the channel interrupt, so the deadline is the period
    // counter's word boundary (percnt + one period from the high byte).
    bus.paula.write_audio_reg(0x06, 10, 0);
    bus.paula.write_audio_reg(0x0A, 0x1122, 0);
    assert_eq!(bus.next_audio_irq_cck(), Some(20));

    bus.audio_pending_cck = 15;
    assert_eq!(bus.next_audio_irq_cck(), Some(5));
}

/// Until a channel plays, its next interrupt or output start comes with
/// the word its DMA slot delivers. The horizon must reach that slot's
/// colour clock and not pass it, from any beam position and on any channel.
#[test]
fn audio_irq_deadline_ends_at_a_starting_channels_dma_slot() {
    for standard in [VideoStandard::Pal, VideoStandard::Ntsc] {
        for channel in 0..4u16 {
            let slot = 0x00D + 2 * u32::from(channel);
            for hpos in [0, slot - 1, slot, slot + 1, 200, 226] {
                let mut bus = empty_bus();
                bus.set_video_standard(standard);
                bus.agnus.vpos = 60;
                bus.agnus.hpos = hpos;
                assert_eq!(bus.next_audio_irq_cck(), None, "an idle channel");
                let regs = 0x00DF_F0A0 + 0x10 * u64::from(channel);
                let _ = bus.custom_write(regs + 4, 2, 1); // AUDxLEN
                let _ = bus.custom_write(regs + 6, 2, 124); // AUDxPER
                let _ = bus.custom_write(0x00DF_F096, 2, 0x8200 | 1 << channel);
                let irq = 0x0080 << channel;

                // The two start-up words arrive in the channel's slots on
                // the next two lines.
                for (line, raises) in [(61, true), (62, false)] {
                    let mut promised_end = None;
                    while (bus.agnus.vpos, bus.agnus.hpos) != (line, slot + 1) {
                        assert_eq!(bus.paula.intreq & irq, 0);
                        let end = bus.emulated_cck()
                            + u64::from(bus.next_audio_irq_cck().expect("a slot is due"));
                        assert_eq!(*promised_end.get_or_insert(end), end);
                        bus.advance_devices(1);
                    }
                    assert_eq!(
                        promised_end,
                        Some(bus.emulated_cck()),
                        "{standard:?} AUD{channel} enabled at hpos {hpos}, line {line}"
                    );
                    assert_eq!(bus.paula.intreq & irq != 0, raises);
                    let _ = bus.custom_write(0x00DF_F09C, 2, irq.into());
                }
                // Playing now: the period counter carries the bound.
                assert!(bus.paula.audio_start_request(channel.into()).is_none());
                assert!(bus.next_audio_irq_cck().is_some());
            }
        }
    }
}

#[test]
fn enabled_audio_dma_reserves_only_actively_fetching_channel_slots() {
    let mut bus = empty_bus();
    // Channel 0 enabled but with no pending DMA request yet: its slot is NOT
    // reserved (a fixed audio slot is free for the CPU/blitter on lines the
    // channel does not fetch).
    bus.agnus.dmacon = DMACON_DMAEN | 0x0001;
    bus.agnus.hpos = 0x00D;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);

    // The DMA-enable edge posts the state machine's request; the line-end
    // transfer latches it into Agnus, and only then does the slot reserve.
    bus.paula.apply_audio_dmacon_edges(0, bus.agnus.dmacon);
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.paula.transfer_audio_dma_requests();
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Audio);

    // The even gap after it (0x00E) is not an audio cycle, and the other
    // channels' slots (0x00F/0x011/0x013) are free -- those channels are
    // disabled -- so the CPU/blitter may use all of these.
    for hpos in [0x00E, 0x00F, 0x011, 0x013, 0x015] {
        bus.agnus.hpos = hpos;
        assert_eq!(
            bus.scheduled_dma_owner(false),
            ChipBusOwner::Idle,
            "hpos {hpos:#05X} should not be reserved for audio"
        );
    }

    // Servicing channel 0's start-up fetch posts the next request (the
    // state machine runs its two-fetch start-up); switching DMACON to
    // channels 1 and 3 then leaves that already-posted request latched --
    // the audio slot is NOT gated by the DMACON bits -- alongside the new
    // channels' first requests.
    let dmacon = bus.agnus.dmacon;
    let _ = bus.paula.grant_audio_dma(0, 0, dmacon);
    bus.agnus.dmacon = DMACON_DMAEN | 0x000A;
    bus.paula
        .apply_audio_dmacon_edges(DMACON_DMAEN | 0x0001, bus.agnus.dmacon);
    bus.paula.transfer_audio_dma_requests();
    for (hpos, owner) in [
        (0x00D, ChipBusOwner::Audio),
        (0x00F, ChipBusOwner::Audio),
        (0x011, ChipBusOwner::Idle),
        (0x013, ChipBusOwner::Audio),
    ] {
        bus.agnus.hpos = hpos;
        assert_eq!(bus.scheduled_dma_owner(false), owner, "hpos {hpos:#05X}");
    }
    // Once the outstanding fetch is serviced (with the channel bit off it
    // goes nowhere: the machine idles in state 101), channel 0's slot
    // frees for the CPU/blitter.
    let dmacon = bus.agnus.dmacon;
    let _ = bus.paula.grant_audio_dma(0, 0, dmacon);
    bus.paula.transfer_audio_dma_requests();
    bus.agnus.hpos = 0x00D;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);

    // No channels enabled: nothing reserved.
    bus.agnus.dmacon = DMACON_DMAEN;
    bus.agnus.hpos = 0x00D;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
}

#[test]
fn beamcon0_dual_warns_once_on_ecs() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    assert!(!bus.uhres_dual_warned);
    // PAL bit keeps the standard; DUAL trips the one-time UHRES warning.
    bus.custom_write(0xDFF1DC, 2, (BEAMCON0_PAL | BEAMCON0_DUAL) as u64);
    assert!(bus.uhres_dual_warned);
    // A second DUAL write must not re-arm (no per-write log spam).
    bus.custom_write(0xDFF1DC, 2, (BEAMCON0_PAL | BEAMCON0_DUAL) as u64);
    assert!(bus.uhres_dual_warned);
}

#[test]
fn harddis_widens_bitplane_arbitration_window() {
    // A 4-plane lores display with ddfstop past the 0xD8 hard stop. The
    // 22nd fetch word (hpos ~0xE0..0xE7) exists only when HARDDIS relaxes
    // the ceiling to 0xE0; without it, stop clamps to 0xD8 and the last
    // fetch hpos is 0xDF. hpos 0xE1 is the plane-4 fetch of that extra word.
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0x4200; // 4 planes, lores
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00E0;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0xF4C1;
    bus.agnus.vpos = 0x40;
    bus.agnus.hpos = 0x0E1;

    // PAL bit set, no HARDDIS: stop clamps to 0xD8 -> 0xE1 is past the window.
    assert!(!bus.custom_write(0xDFF1DC, 2, BEAMCON0_PAL as u64));
    assert_ne!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);

    // HARDDIS relaxes the stop to 0xE0, adding the 22nd fetch word.
    assert!(!bus.custom_write(0xDFF1DC, 2, (BEAMCON0_PAL | BEAMCON0_HARDDIS) as u64));
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
}

#[test]
fn aga_keeps_hardwired_ddf_stop_at_fmode0() {
    // Alice keeps the ECS $D8 hard stop: the same past-$D8 lores window
    // fetches no 22nd word without HARDDIS. Relaxing it unconditionally
    // over-fetched one word per line, shearing displays whose modulo
    // assumes the clamped count (Pacmania's WHDLoad install on an A1200).
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::AgaAlice);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0x4200; // 4 planes, lores, FMODE=0
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00E0;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0xF4C1;
    bus.agnus.vpos = 0x40;
    bus.agnus.hpos = 0x0E1;

    assert!(!bus.custom_write(0xDFF1DC, 2, BEAMCON0_PAL as u64));
    assert_ne!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);

    assert!(!bus.custom_write(0xDFF1DC, 2, (BEAMCON0_PAL | BEAMCON0_HARDDIS) as u64));
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
}

/// 1.0 states recorded the render snapshot's `harddis` as the whole hard-stop
/// rule, true on every AGA machine. The BEAMCON0-only flag that replaced it
/// must not read that key, or a restored A1200 frame would render with the
/// $D8 stop lifted.
#[test]
fn render_snapshot_from_a_1_0_state_leaves_its_harddis_unread() {
    let snapshot = RenderRegisterSnapshot {
        agnus_revision: AgnusRevision::AgaAlice,
        ..RenderRegisterSnapshot::default()
    };
    let payload = rmp_serde::to_vec_named(&snapshot).unwrap();
    let mut value = rmpv::decode::read_value(&mut &payload[..]).unwrap();
    let rmpv::Value::Map(fields) = &mut value else {
        panic!("render snapshots serialize as field maps");
    };
    fields.retain(|(key, _)| key.as_str() != Some("beamcon0_lifts_ddf_stop"));
    fields.push(("harddis".into(), true.into()));
    let mut old = Vec::new();
    rmpv::encode::write_value(&mut old, &value).unwrap();

    let restored: RenderRegisterSnapshot = rmp_serde::from_slice(&old).unwrap();
    assert!(!restored.beamcon0_lifts_ddf_stop);
    assert_eq!(restored.agnus_revision, AgnusRevision::AgaAlice);
}

#[test]
fn ddf_hard_stop_relaxes_for_harddis_varbeamen_shres_and_uhres() {
    // ECS Agnus and Alice drop the $D8 stop for BEAMCON0 HARDDIS or
    // VARBEAMEN and for BPLCON0 SHRES or UHRES (WinUAE check_harddis);
    // OCS has none of these controls and always stops at $D8.
    for revision in [
        AgnusRevision::Ocs,
        AgnusRevision::Ecs8372Rev4,
        AgnusRevision::AgaAlice,
    ] {
        let relaxes = !matches!(revision, AgnusRevision::Ocs);
        let mut bus = empty_bus();
        bus.set_agnus_revision(revision);
        bus.denise.bplcon0 = 0x1200;
        bus.agnus.write_beamcon0(BEAMCON0_PAL);
        assert!(!bus.harddis_active(), "{revision:?}: plain PAL lores");

        for beamcon0 in [BEAMCON0_HARDDIS, BEAMCON0_VARBEAMEN] {
            bus.agnus.write_beamcon0(BEAMCON0_PAL | beamcon0);
            assert_eq!(
                bus.harddis_active(),
                relaxes,
                "{revision:?}: BEAMCON0 {beamcon0:#06x}"
            );
        }
        bus.agnus.write_beamcon0(BEAMCON0_PAL);

        for bplcon0 in [0x1240, 0x1280] {
            bus.denise.bplcon0 = bplcon0;
            assert_eq!(
                bus.harddis_active(),
                relaxes,
                "{revision:?}: BPLCON0 {bplcon0:#06x}"
            );
        }
    }
}

#[test]
fn audio_dma_enable_raises_intreq_when_first_startup_word_arrives() {
    let mut bus = empty_bus();
    bus.mem.chip_ram[0] = 0x12;
    bus.mem.chip_ram[1] = 0x34;

    let _ = bus.custom_write(0xDFF0A0, 2, 0);
    let _ = bus.custom_write(0xDFF0A2, 2, 0);
    let _ = bus.custom_write(0xDFF0A4, 2, 1);
    let _ = bus.custom_write(0xDFF0A6, 2, 8);
    let _ = bus.custom_write(0xDFF0A8, 2, 64);

    // The DMA-enable edge itself only posts the first fetch request; the
    // channel interrupt fires when that word arrives (line end transfers
    // the request, the next line's fixed slot services it).
    assert!(!bus.custom_write(0xDFF096, 2, (0x8000 | DMACON_DMAEN | 0x0001) as u64));
    assert_eq!(bus.paula.intreq & INT_AUD0, 0);

    bus.advance_chipset(2 * 227);
    assert_eq!(bus.paula.intreq & INT_AUD0, INT_AUD0);

    assert!(!bus.custom_write(0xDFF09C, 2, INT_AUD0 as u64));
    assert_eq!(bus.paula.intreq & INT_AUD0, 0);
}

#[test]
fn audio_dma_startup_fetches_stale_pointer_word_then_block_start() {
    let mut bus = empty_bus();
    bus.mem.chip_ram[0x04] = 0x12;
    bus.mem.chip_ram[0x05] = 0x34;
    bus.mem.chip_ram[0x06] = 0x56;
    bus.mem.chip_ram[0x07] = 0x78;
    bus.paula.write_audio_reg(0x00, 0, 0);
    bus.paula.write_audio_reg(0x02, 4, 0);
    bus.paula.write_audio_reg(0x04, 2, 0);
    bus.paula.write_audio_reg(0x06, 8, 0);
    // The DMA pointer is stale from previous playback; the enable edge
    // does not reload it.
    bus.paula.set_audio_dma_ptr_for_test(0, 0x20);
    bus.agnus.dmacon = DMACON_DMAEN | 0x0001;
    bus.paula.apply_audio_dmacon_edges(0, bus.agnus.dmacon);
    bus.paula.transfer_audio_dma_requests();
    bus.agnus.hpos = 0x00D;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Audio);

    // First slot: the start-up fetch reads the STALE pointer (its word is
    // never played), raises the channel interrupt, and resets the pointer
    // to AUDxLC for the real first word.
    bus.advance_chipset(1);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Audio);
    assert_eq!(bus.paula.intreq & INT_AUD0, INT_AUD0);
    assert_eq!(bus.paula.audio_current_sample_for_test(0), Some(0));
    assert_eq!(bus.paula.audio_dma_ptr_for_test(0), Some(4));

    // Second slot (next line): the word at AUDxLC starts playback.
    bus.paula.transfer_audio_dma_requests();
    bus.agnus.hpos = 0x00D;
    bus.advance_chipset(1);
    assert_eq!(bus.paula.audio_current_sample_for_test(0), Some(0x12));
    assert_eq!(bus.paula.audio_dma_ptr_for_test(0), Some(6));
}

#[test]
fn paula_interrupt_write_addresses_use_write_only_custom_bus_readback() {
    let mut bus = empty_bus();

    bus.paula.write_intena(0x8000 | INT_MASTER | INT_VERTB);
    bus.paula.write_intreq(0x8000 | INT_AUD0);

    assert_eq!(bus.custom_read(0x01C, 2), (INT_MASTER | INT_VERTB) as u64);
    assert_eq!(bus.custom_read(0x01E, 2), INT_AUD0 as u64);
    // Without adjacent DMA the write addresses read high, regardless of
    // the last CPU transfer or the INTENA/INTREQ latches.
    bus.data_bus = 0x1234;
    assert_eq!(bus.custom_read(0x09A, 2), 0xFFFF);
    assert_eq!(bus.custom_read(0x09C, 2), 0xFFFF);
}

#[test]
fn write_only_read_samples_dma_just_before_the_cpu_grant() {
    for revision in [AgnusRevision::Ocs, AgnusRevision::Ecs8372Rev4] {
        let mut bus = empty_bus();
        bus.set_agnus_revision(revision);
        bus.set_cpu_bus_arbitration_enabled(true);
        bus.data_bus = 0x1234;
        bus.agnus.hpos = 0x0D;
        bus.agnus.dmacon = DMACON_DMAEN | 1;
        bus.paula.apply_audio_dmacon_edges(0, bus.agnus.dmacon);
        bus.paula.transfer_audio_dma_requests();
        bus.paula.set_audio_dma_ptr_for_test(0, 0x20);
        write_chip_word(&mut bus, 0x20, 0xA53C);

        // The CPU requests the audio slot. Only the first read immediately
        // follows its transfer, even though the data latch still holds it.
        assert_eq!(bus.custom_read(0x02E, 2), 0xA53C);
        assert_eq!(bus.custom_read(0x02E, 2), 0xFFFF);
        assert_eq!(bus.data_bus, 0xA53C);
    }
}

#[test]
fn aga_write_only_custom_register_reads_float_to_the_chip_data_bus() {
    // BPLCON3 ($106) and BPL1MOD ($108) drive nothing on a read, so the
    // CPU samples the residue of the last real chip-bus transfer, not a
    // fixed zero. Software that reads a write-only register back and ORs
    // the result into a fresh write must pick up the same garbage bits it
    // would on real silicon (a floating LOCT bit in a read-back BPLCON3
    // misroutes AGA palette writes into the low nibbles, collapsing the
    // palette toward dark).
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.data_bus = 0xA53C;

    assert_eq!(bus.custom_read(0x106, 2), 0xA53C);
    assert_eq!(bus.custom_read(0x108, 2), 0xA53C);
    // A 68000 byte read takes the high data-bus lane at even addresses
    // and the low lane at odd.
    assert_eq!(bus.custom_read(0x106, 1), 0xA5);
    assert_eq!(bus.custom_read(0x107, 1), 0x3C);
    // A longword read spans two undriven word cycles; the residue holds
    // across both.
    assert_eq!(bus.custom_read(0x106, 4), 0xA53C_A53C);

    // A readable register still drives the bus with its own value.
    bus.paula.write_intena(0x8000 | INT_MASTER | INT_VERTB);
    assert_eq!(bus.custom_read(0x01C, 2), (INT_MASTER | INT_VERTB) as u64);
}

#[test]
fn long_custom_read_samples_each_word_on_its_own_chipset_bus() {
    // MOVE.L $DFF01E,Dn pairs INTREQR with write-only DSKPTH.
    let mut bus = empty_bus();
    bus.paula.write_intreq(0x8000 | INT_AUD0);
    bus.data_bus = 0x5A5A;

    let intreqr = INT_AUD0 as u64;
    assert_eq!(bus.custom_read(0x01E, 4), (intreqr << 16) | 0xFFFF);
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.data_bus = 0x5A5A;
    assert_eq!(bus.custom_read(0x01E, 4), (intreqr << 16) | intreqr);
    // The driven cycle's word stays on the bus for later undriven reads.
    assert_eq!(bus.custom_read(0x106, 2), intreqr);
}

#[test]
fn dmacon_masks_stored_bits_and_dmaconr_derives_status() {
    let mut bus = empty_bus();

    bus.agnus.write_dmacon(0x8000 | 0x7FFF);

    assert_eq!(bus.agnus.dmacon, 0x07FF);
    bus.blitter.busy = true;
    bus.blitter.bbusy = true;
    bus.blitter.bzero = true;
    assert_eq!(bus.custom_read(0x002, 2), 0x67FF);
}

#[test]
fn dmaconr_bzero_clear_propagates_after_blitter_math_and_ignores_dma_gating() {
    let mut bus = empty_bus();
    bus.blitter.bzero = true;

    // The first nonzero result clears the mathematical accumulator. The
    // custom-register status remains visible for the normal-mode pipeline.
    let transition_cck = bus.emulated_cck;
    bus.blitter.bzero = false;
    bus.note_blitter_slot_ticked(true, 3);
    assert_eq!(bus.blitter_bzero_visible_at, transition_cck + 4);
    assert_ne!(bus.custom_read(0x002, 2) & (1 << 13), 0);

    // Propagation advances with the beam even when DMA is disabled and the
    // blitter engine is idle.
    bus.advance_chipset(3);
    assert_eq!(bus.emulated_cck, transition_cck + 3);
    assert_ne!(bus.custom_read(0x002, 2) & (1 << 13), 0);
    bus.advance_chipset(1);
    assert_eq!(bus.emulated_cck, bus.blitter_bzero_visible_at);
    assert_eq!(bus.custom_read(0x002, 2) & (1 << 13), 0);
}

#[test]
fn starting_blit_clears_pending_bzero_readback_delay() {
    let mut bus = empty_bus();
    bus.blitter.bzero = false;
    bus.blitter_bzero_visible_at = bus.emulated_cck + 2;

    let _ = bus.write_custom_word_from(0x058, 1, BeamWriteSource::Cpu);

    assert_eq!(bus.blitter_bzero_visible_at, 0);
}

#[test]
fn dma_modulo_registers_are_word_aligned() {
    let mut bus = empty_bus();

    let _ = bus.custom_write(0x060, 2, 0x0001);
    let _ = bus.custom_write(0x062, 2, 0xFFFF);
    let _ = bus.custom_write(0x064, 2, 0x8001);
    let _ = bus.custom_write(0x066, 2, 0x7FFF);
    let _ = bus.custom_write(0x108, 2, 0xFFFF);
    let _ = bus.custom_write(0x10A, 2, 0x0001);

    assert_eq!(bus.blitter.bltcmod, 0);
    assert_eq!(bus.blitter.bltbmod, -2);
    assert_eq!(bus.blitter.bltamod, i16::MIN);
    assert_eq!(bus.blitter.bltdmod, 0x7FFE);
    assert_eq!(bus.denise.bpl1mod, -2);
    assert_eq!(bus.denise.bpl2mod, 0);
}

#[test]
fn custom_byte_write_drives_the_byte_onto_both_bus_halves() {
    // A 68000 byte write drives the byte on BOTH halves of the data bus,
    // and the custom chips latch the full 16-bit word (no byte lanes):
    // either byte address of a register receives $vvvv, never a merge
    // with the previously latched word. The vAmigaTS CIA/oldcnt
    // cnt1/cnt3/cnt5 ramps (move.b TALO,COLOR00+1 showing the mirrored
    // high nibble in red) photograph this on hardware.
    let mut bus = empty_bus();

    let _ = bus.custom_write(0xDFF074, 1, 0x80); // BLTADAT even byte
    assert_eq!(bus.blitter.bltadat, 0x8080);

    let _ = bus.custom_write(0xDFF075, 1, 0x01); // BLTADAT odd byte
    assert_eq!(bus.blitter.bltadat, 0x0101);

    // COLOR00: `move.b v,COLOR00+1` latches $vvvv, so the red nibble
    // mirrors the blue one ($AE -> RGB $EAE; bit 15 is the stored
    // transparency/genlock bit from the mirrored byte's bit 7).
    let _ = bus.custom_write(0xDFF181, 1, 0xAE);
    assert_eq!(bus.denise.palette[0], 0x8EAE);

    // COPCON's one-bit Agnus control latch sees the mirrored byte value,
    // so a 68000 byte bit operation such as `bset #1,COPCON` enables CDANG.
    let _ = bus.custom_write(0xDFF02E, 1, 0x02);
    assert_eq!(bus.agnus.copcon, 0x0002);
    let _ = bus.custom_write(0xDFF02E, 1, 0x00);
    assert_eq!(bus.agnus.copcon, 0x0000);

    // Paula latches the mirrored word too, so `move.b #v,AUDxPER/VOL`
    // lands the value in the low byte exactly as `move.w` would. (Magic
    // Pockets sets its echo voice volume with a byte write to AUDxVOL
    // and relies on this.)
    let _ = bus.custom_write(0xDFF0A6, 1, 0x12);
    assert_eq!(bus.paula.peek_audio_reg_latch(0x06), Some(0x1212));

    let _ = bus.custom_write(0xDFF0A7, 1, 0x34);
    assert_eq!(bus.paula.peek_audio_reg_latch(0x06), Some(0x3434));
}

#[test]
fn sync_strobes_are_documented_noops() {
    let mut bus = empty_bus();

    for off in [0x038, 0x03A, 0x03C, 0x03E] {
        assert!(!bus.custom_write(off, 2, 0xFFFF));
    }
}

#[test]
fn bplcon3_latches_without_ecsena_on_ecs_denise_and_lisa() {
    use crate::chipset::denise::BPLCON3_PF2OF_DEFAULT;

    // OCS Denise has no BPLCON3: writes never latch.
    let mut ocs = empty_bus();
    assert!(!ocs.custom_write(0x100, 2, 0x0001));
    assert!(!ocs.custom_write(0x106, 2, 0x1234));
    assert_eq!(ocs.denise.bplcon3, BPLCON3_PF2OF_DEFAULT);
    assert!(!ocs.custom_reg_present(0x106));

    // ECS Denise latches the write whatever ENBPLCN3 (BPLCON0 bit 0)
    // says; the bit enables the features, not the register.
    let mut ecs = empty_bus();
    ecs.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    assert!(ecs.custom_reg_present(0x106));
    assert!(!ecs.custom_write(0x106, 2, 0x0021));
    assert_eq!(ecs.denise.bplcon3, BPLCON3_PF2OF_DEFAULT | 0x0021);
    // The border blank it selects stays off until ENBPLCN3 is set, and
    // then needs no second BPLCON3 write.
    let border_blank = |bus: &Bus| {
        bus.denise.bplcon0 & BPLCON0_ECSENA != 0 && bus.denise.bplcon3 & BPLCON3_BRDRBLNK != 0
    };
    assert!(!border_blank(&ecs));
    assert!(!ecs.custom_write(0x100, 2, 0x0001));
    assert!(border_blank(&ecs));
    assert!(!ecs.custom_write(0x100, 2, 0x0000));
    assert!(!ecs.custom_write(0x106, 2, 0x0000));
    assert_eq!(ecs.denise.bplcon3, BPLCON3_PF2OF_DEFAULT);

    // Lisa latches every bit, also without ECSENA.
    let mut aga = empty_bus();
    aga.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    assert!(!aga.custom_write(0x106, 2, 0x9ABC));
    assert_eq!(aga.denise.bplcon3, 0x9ABC);
}

#[test]
fn ecs_denise_bplcon3_has_only_its_four_control_bits() {
    use crate::chipset::denise::BPLCON3_PF2OF_DEFAULT;

    // BRDRBLNK, BRDNTRAN, ZDCLKEN and EXTBLKEN are the 8373's whole
    // BPLCON3. Lisa's sprite-resolution, playfield 2 offset, border-sprite
    // and palette-bank fields have no flip-flops there: the playfield 2
    // colour offset stays at the fixed OCS value whatever is written.
    let mut ecs = empty_bus();
    ecs.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    assert!(!ecs.custom_write(0x100, 2, 0x0001));
    ecs.current_frame_render_events.clear();
    assert!(!ecs.custom_write(0x106, 2, 0xFFFF));
    assert_eq!(ecs.denise.bplcon3, BPLCON3_PF2OF_DEFAULT | 0x0035);
    assert!(!ecs.custom_write(0x106, 2, 0x0000));
    assert_eq!(ecs.denise.bplcon3, BPLCON3_PF2OF_DEFAULT);
    // The render replay is given what the chip latched.
    let replayed: Vec<u16> = ecs
        .current_frame_render_events
        .iter()
        .filter(|event| event.offset == 0x106)
        .map(|event| event.value)
        .collect();
    assert_eq!(
        replayed,
        [BPLCON3_PF2OF_DEFAULT | 0x0035, BPLCON3_PF2OF_DEFAULT]
    );
}

#[test]
fn killehb_is_latched_by_ecs_denise_and_lisa_but_not_ocs_denise() {
    const KILLEHB: u16 = 1 << 9;
    let latched = |agnus: AgnusRevision, denise: DeniseRevision| {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(agnus, denise);
        bus.current_frame_render_events.clear();
        assert!(!bus.custom_write(0x104, 2, u64::from(KILLEHB | 0x0024)));
        let replayed = bus
            .current_frame_render_events
            .iter()
            .rfind(|event| event.offset == 0x104)
            .map(|event| event.value);
        assert_eq!(replayed, Some(bus.denise.bplcon2));
        bus.denise.bplcon2
    };
    // The 8362 has no KILLEHB flip-flop, also beside an ECS Agnus.
    assert_eq!(latched(AgnusRevision::Ocs, DeniseRevision::Ocs), 0x0024);
    assert_eq!(
        latched(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ocs),
        0x0024
    );
    // The 8373 and Lisa have it, and need no ECSENA for it.
    assert_eq!(
        latched(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ecs8373),
        KILLEHB | 0x0024
    );
    assert_eq!(
        latched(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa),
        KILLEHB | 0x0024
    );
}

#[test]
fn ecs_denise_blanks_from_agnus_csy_pin_only_with_ecsena_and_extblken() {
    const BLANKEN: u64 = 1 << 3;
    const VARCSYEN: u64 = 1 << 4;
    const PAL: u64 = 1 << 5;
    let machine = |denise: DeniseRevision, beamcon0: u64| {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, denise);
        bus.custom_write(0x1dc, 2, PAL | beamcon0);
        bus.custom_write(0x1c4, 2, 0x40); // HBSTRT
        bus.custom_write(0x1c6, 2, 0x48); // HBSTOP
        bus.custom_write(0x1de, 2, 0x44); // HSSTRT
        bus.custom_write(0x1c2, 2, 0x50); // HSSTOP
        bus
    };

    // Agnus's BLANKEN alone changes nothing in the picture: it only puts
    // composite blank on the CSY* pin. Denise listens to that pin when
    // BPLCON3.EXTBLKEN is set and BPLCON0.ECSENA enables it.
    let mut ecs = machine(DeniseRevision::Ecs8373, BLANKEN);
    for (bplcon0, bplcon3, window) in [
        (0, 0, None),
        (1, 0, None),
        (0, 1, None),
        (1, 1, Some((0x200, 0x240))),
    ] {
        ecs.custom_write(0x100, 2, bplcon0);
        ecs.custom_write(0x106, 2, bplcon3);
        assert_eq!(ecs.display_horizontal_blank(), window);
    }

    // OCS Denise has neither bit and keeps its fixed blank decode.
    let mut ocs_denise = machine(DeniseRevision::Ocs, BLANKEN);
    ocs_denise.custom_write(0x100, 2, 1);
    ocs_denise.custom_write(0x106, 2, 1);
    assert_eq!(ocs_denise.display_horizontal_blank(), None);

    // Without BLANKEN the pin carries composite sync. The hardwired pulse
    // lies inside the fixed blank; a programmed one (VARCSYEN) blanks its
    // own width; with both bits the pin is active where they overlap.
    for (beamcon0, window) in [
        (0, None),
        (VARCSYEN, Some((0x220, 0x280))),
        (BLANKEN | VARCSYEN, Some((0x220, 0x240))),
    ] {
        let mut bus = machine(DeniseRevision::Ecs8373, beamcon0);
        bus.custom_write(0x100, 2, 1);
        bus.custom_write(0x106, 2, 1);
        assert_eq!(bus.display_horizontal_blank(), window, "{beamcon0:#06X}");
    }
}

#[test]
fn lisa_id_high_byte_is_the_motherboards() {
    // Lisa answers $F8 in the low byte. The A1200 and CD32 boards read
    // $00 above it, the A4000 board (Lisa beside Fat Gary) $FC.
    let mut a1200 = empty_bus();
    a1200.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    assert_eq!(a1200.custom_read(0x07C, 2), 0x00F8);

    let mut a4000 = empty_bus();
    a4000.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    a4000.attach_gary(crate::gary::Gary::new());
    assert_eq!(a4000.custom_read(0x07C, 2), 0xFCF8);

    // ECS Denise drives the whole word, on any board.
    let mut a3000 = empty_bus();
    a3000.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    a3000.attach_gary(crate::gary::Gary::new());
    assert_eq!(a3000.custom_read(0x07C, 2), 0xFFFC);
}

#[test]
fn ddf_low_bits_are_masked_by_fetch_mode() {
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x0038, 0x0043, false),
        bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x0038, 0x0040, false)
    );
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x003C, 0x0040, false),
        bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x0038, 0x0040, false)
    );
    // OCS DDF registers keep 4-CCK precision. The low-res fetch
    // sequencer still completes whole 8-CCK units, so DDFSTRT bit 2 can
    // change the row length when DDFSTOP is aligned to the same unit.
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x004A, 0x00B6, false),
        15
    );
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x0064, 0x00A5, false),
        9
    );
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x0034, 0x00D4, false),
        21
    );
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x0028, 0x00D4, false),
        23
    );
    // Hires DDF has 4-cck granularity: the start's low bits shift the
    // window by half a fetch unit. The sequencer still runs whole 8-cck
    // units (the unit starting at-or-after DDFSTOP completes), so the
    // half-unit shift is visible in the word count when the stop lands
    // mid-unit.
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x8000, 0, 0x003C, 0x0044, false),
        4
    );
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x8000, 0, 0x0038, 0x0044, false),
        6
    );
    // CDTV extended-ROM trademark screen: hires $64/$A8 with $28 modulos
    // requires 20 words/row (10 whole units); truncating the partial
    // tail fetched 18 and sheared every row.
    assert_eq!(
        bitplane_words_per_row(AgnusRevision::Ocs, 0x8000, 0, 0x0064, 0x00A8, false),
        20
    );
}

#[test]
fn dma_pointer_registers_follow_configured_chip_ram_mask() {
    let mut ocs = empty_bus();

    assert!(!ocs.custom_write(0x080, 2, 0x001F));
    assert!(!ocs.custom_write(0x082, 2, 0xFFFE));
    assert_eq!(ocs.agnus.cop1lc, 0x07FFFE);

    assert!(!ocs.custom_write(0x020, 2, 0x001F));
    assert!(!ocs.custom_write(0x022, 2, 0xFFFE));
    assert_eq!(ocs.floppy.dskpt(), 0x07FFFE);

    assert!(!ocs.custom_write(0x050, 2, 0x001F));
    assert!(!ocs.custom_write(0x052, 2, 0xFFFE));
    assert_eq!(ocs.blitter.bltapt, 0x07FFFE);

    assert!(!ocs.custom_write(0x0E0, 2, 0x001F));
    assert!(!ocs.custom_write(0x0E2, 2, 0xFFFE));
    assert_eq!(ocs.denise.bplpt[0], 0x07FFFE);

    assert!(!ocs.custom_write(0x120, 2, 0x001F));
    assert!(!ocs.custom_write(0x122, 2, 0xFFFE));
    assert_eq!(ocs.denise.sprpt[0], 0x07FFFE);

    assert!(!ocs.custom_write(0x0A0, 2, 0x001F));
    assert!(!ocs.custom_write(0x0A2, 2, 0xFFFE));
    assert_eq!(ocs.paula.peek_audio_reg_latch(0x00), Some(0x0007));
    assert_eq!(ocs.paula.peek_audio_reg_latch(0x02), Some(0xFFFE));

    let mut ecs = empty_bus_with_chip_ram(2 * 1024 * 1024);
    ecs.set_agnus_revision(AgnusRevision::Ecs8375);
    assert!(!ecs.custom_write(0x080, 2, 0x001F));
    assert!(!ecs.custom_write(0x082, 2, 0xFFFE));
    assert_eq!(ecs.agnus.cop1lc, 0x1FFFFE);

    // The 8372A's address bus stops at 1 MB even with 2 MB installed,
    // and an OCS Agnus at 512 KiB.
    let mut ecs_1m = empty_bus_with_chip_ram(2 * 1024 * 1024);
    ecs_1m.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    assert!(!ecs_1m.custom_write(0x080, 2, 0x001F));
    assert!(!ecs_1m.custom_write(0x082, 2, 0xFFFE));
    assert_eq!(ecs_1m.agnus.cop1lc, 0x0FFFFE);

    let mut ocs_2m = empty_bus_with_chip_ram(2 * 1024 * 1024);
    assert!(!ocs_2m.custom_write(0x080, 2, 0x001F));
    assert!(!ocs_2m.custom_write(0x082, 2, 0xFFFE));
    assert_eq!(ocs_2m.agnus.cop1lc, 0x07FFFE);
}

/// Plan 1.1: walk every DMA pointer register and check the writable
/// high bits follow the Agnus revision's address-bus reach.
#[test]
fn dma_pointer_high_bits_follow_agnus_revision() {
    for (revision, mask) in [
        (AgnusRevision::Ocs, 0x0007_FFFEu32),
        (AgnusRevision::Ecs8372Rev4, 0x000F_FFFE),
        (AgnusRevision::Ecs8375, 0x001F_FFFE),
    ] {
        let mut bus = empty_bus_with_chip_ram(2 * 1024 * 1024);
        bus.set_agnus_revision(revision);
        let write_ptr = |bus: &mut Bus, high: u16| {
            assert!(!bus.custom_write(u64::from(high), 2, 0x001F));
            assert!(!bus.custom_write(u64::from(high) + 2, 2, 0xFFFE));
        };

        write_ptr(&mut bus, 0x020);
        assert_eq!(bus.floppy.dskpt(), mask, "{revision:?} DSKPT");

        for (idx, high) in [0x048u16, 0x04C, 0x050, 0x054].iter().enumerate() {
            write_ptr(&mut bus, *high);
            let got = match idx {
                0 => bus.blitter.bltcpt,
                1 => bus.blitter.bltbpt,
                2 => bus.blitter.bltapt,
                _ => bus.blitter.bltdpt,
            };
            assert_eq!(got, mask, "{revision:?} BLTxPT {high:#X}");
        }

        write_ptr(&mut bus, 0x080);
        assert_eq!(bus.agnus.cop1lc, mask, "{revision:?} COP1LC");
        write_ptr(&mut bus, 0x084);
        assert_eq!(bus.agnus.cop2lc, mask, "{revision:?} COP2LC");

        for ch in 0..4u16 {
            write_ptr(&mut bus, 0x0A0 + ch * 0x10);
            assert_eq!(
                bus.paula.peek_audio_reg_latch(ch * 0x10),
                Some(((mask >> 16) & 0x001F) as u16),
                "{revision:?} AUD{ch}LCH"
            );
            assert_eq!(
                bus.paula.peek_audio_reg_latch(ch * 0x10 + 2),
                Some((mask & 0xFFFE) as u16),
                "{revision:?} AUD{ch}LCL"
            );
        }

        for plane in 0..6u16 {
            write_ptr(&mut bus, 0x0E0 + plane * 4);
            assert_eq!(
                bus.denise.bplpt[plane as usize], mask,
                "{revision:?} BPL{plane}PT"
            );
        }

        for sprite in 0..8u16 {
            write_ptr(&mut bus, 0x120 + sprite * 4);
            assert_eq!(
                bus.denise.sprpt[sprite as usize], mask,
                "{revision:?} SPR{sprite}PT"
            );
        }
    }
}

#[test]
fn power_on_reset_keeps_copcon_cdang_clear() {
    let bus = empty_bus();

    assert_eq!(bus.agnus.copcon, 0);
    assert!(!bus.agnus.copper_danger_enabled());
}

#[test]
fn cold_power_on_reset_clears_chip_ram_and_restores_overlay() {
    let mut bus = empty_bus();
    bus.mem.chip_ram[0] = 0xAA;
    bus.mem.chip_ram[1024] = 0x55;
    bus.mem.overlay = false;

    bus.power_on_reset();

    assert!(
        bus.mem.chip_ram.iter().all(|&b| b == 0),
        "chip RAM must be zeroed on cold boot"
    );
    assert!(
        bus.mem.overlay,
        "ROM overlay must be re-enabled on cold boot"
    );
}

/// Agnus samples the board's PAL/NTSC strap while reset is asserted, so a
/// standard that software selected through BEAMCON0's PAL bit lasts only
/// until the next reset: keyboard reset and the CPU RESET instruction both
/// bring the chip back in the board's standard.
#[test]
fn reset_returns_agnus_to_the_board_video_standard() {
    use crate::chipset::agnus::NTSC_LINES;

    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ecs8373);
    assert_eq!(bus.agnus.video_standard(), VideoStandard::Pal);

    bus.agnus.write_beamcon0(0);
    assert_eq!(bus.agnus.video_standard(), VideoStandard::Ntsc);
    assert_eq!(bus.agnus.current_frame_lines(), NTSC_LINES);
    bus.reset_for_keyboard_reset();
    assert_eq!(bus.agnus.video_standard(), VideoStandard::Pal);
    assert_eq!(bus.agnus.current_frame_lines(), PAL_LINES);
    assert_eq!(bus.agnus.read_vposr() & 0x7F00, 0x2000, "PAL ECS Agnus ID");

    bus.agnus.write_beamcon0(0);
    bus.reset_custom_chips_from_cpu_reset();
    assert_eq!(bus.agnus.video_standard(), VideoStandard::Pal);

    // An NTSC board comes back as NTSC from a PAL selection.
    bus.set_video_standard(VideoStandard::Ntsc);
    bus.agnus.write_beamcon0(BEAMCON0_PAL);
    assert_eq!(bus.agnus.video_standard(), VideoStandard::Pal);
    bus.reset_for_keyboard_reset();
    assert_eq!(bus.agnus.video_standard(), VideoStandard::Ntsc);
    assert_eq!(bus.agnus.current_frame_lines(), NTSC_LINES);
}

#[test]
fn fat_gary_coldboot_is_set_by_power_on_not_by_the_reset_line() {
    // Kickstart clears COLDBOOT on every boot and reads it at the next reset
    // to choose the warm (ExecBase-preserving) or cold path. Ctrl-Amiga-Amiga
    // and the CPU RESET instruction are warm; only a power cycle is cold.
    const COLDBOOT: u32 = crate::gary::GARY_BASE + 2;
    let mut bus = empty_bus();
    bus.attach_gary(crate::gary::Gary::new());
    let coldboot = |bus: &Bus| bus.gary.as_ref().unwrap().read_byte(COLDBOOT) & 0x80;
    assert_eq!(coldboot(&bus), 0x80, "the machine comes up cold");

    bus.gary.as_mut().unwrap().write_byte(COLDBOOT, 0x00);
    bus.reset_for_keyboard_reset();
    assert_eq!(
        coldboot(&bus),
        0x00,
        "keyboard / RESET-instruction reset is warm"
    );

    bus.power_on_reset();
    assert_eq!(coldboot(&bus), 0x80, "a power cycle is cold");
}

#[test]
fn a_reset_restarts_a_stopped_battery_clock_on_the_emulated_timeline() {
    const SEED: u64 = 1_111_111_111; // 2005-03-18 01:58:31
    let stopped_clock_at = |secs: u64| {
        let mut bus = empty_bus();
        bus.set_rtc_chip(crate::rtc::RtcChip::Rp5c01);
        bus.rtc.set_seed(Some(SEED), false);
        bus.emulated_cck = secs * PAULA_CLOCK_HZ as u64;
        // The guest clears TIMER EN: the counters stand at seed + secs.
        let now = bus.emulated_seconds();
        bus.rtc.write(0xD * 4, 4, 0x0, now);
        bus
    };

    // The CPU RESET instruction leaves emulated time running: the clock
    // starts again there, not at time zero with the session counted in.
    let mut bus = stopped_clock_at(100);
    bus.reset_custom_chips_from_cpu_reset();
    let now = bus.emulated_seconds();
    assert_eq!(now, 100.0);
    assert_eq!(bus.rtc.current_unix(now), SEED + 100);
    assert_eq!(bus.rtc.current_unix(now + 5.0), SEED + 105);

    // A keyboard reset starts emulated time again from zero, and the
    // clock it restarted counts on from where it stood.
    let mut bus = stopped_clock_at(100);
    bus.reset_for_keyboard_reset();
    assert_eq!(bus.emulated_seconds(), 0.0);
    assert_eq!(bus.rtc.current_unix(0.0), SEED + 100);
    assert_eq!(bus.rtc.current_unix(5.0), SEED + 105);
}

#[test]
fn cpu_reset_drives_external_floppy_reset_line() {
    let mut bus = empty_bus();
    bus.floppy.set_connected_drives([true, true, false, false]);
    bus.floppy.write_prb(0x6F);
    assert!(bus.floppy.activity_led_on());

    bus.reset_custom_chips_from_cpu_reset();

    assert!(!bus.floppy.activity_led_on());
}

#[test]
fn copper_jump_latches_bitplane_state_from_chip_ram() {
    let mut bus = empty_bus();
    let mut pc = 0x0100;
    for (reg, val) in [
        (0x0E0, 0x0000),
        (0x0E2, 0x6090),
        (0x100, 0x4200),
        (0x180, 0x0123),
        (0xFFFF, 0xFFFE),
    ] {
        write_chip_word(&mut bus, pc, reg);
        write_chip_word(&mut bus, pc + 2, val);
        pc += 4;
    }

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, 0x0100));
    cpu_copjmp_strobe(&mut bus, 0x088);
    // Four MOVEs at the 4-color-clock Copper cadence (last write at +14).
    bus.advance_chipset(18);

    assert_eq!(bus.denise.bplpt[0], 0x6090);
    assert_eq!(bus.denise.bplcon0, 0x4200);
    assert_eq!(bus.denise.palette[0], 0x0123);
}

#[test]
fn copper_can_fetch_list_from_chip_ram_base() {
    let mut bus = empty_bus();
    for (pc, word) in [
        (0x0000, 0x0180),
        (0x0002, 0x00F0),
        (0x0004, 0xFFFF),
        (0x0006, 0xFFFE),
    ] {
        write_chip_word(&mut bus, pc, word);
    }

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, 0x0000));
    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(6);

    assert_eq!(bus.denise.palette[0], 0x00F0);
}

#[test]
fn copper_interrupt_wait_fires_coper_at_programmed_line() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0xD421);
    write_chip_word(&mut bus, cop1 + 2, 0xFFFE);
    write_chip_word(&mut bus, cop1 + 4, 0x009C);
    write_chip_word(&mut bus, cop1 + 6, 0x8010);
    write_chip_word(&mut bus, cop1 + 8, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 10, 0xFFFE);
    bus.agnus.cop1lc = cop1 as u32;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    cpu_copjmp_strobe(&mut bus, 0x088);

    let target_cck = 0xD4 * COLORCLOCKS_PER_LINE + 0x20;
    bus.advance_chipset(target_cck);
    assert_eq!(bus.paula.intreq & INT_COPER, 0);

    // The comparator's horizontal input runs two color clocks ahead of the
    // beam, so the wait wakes on the bus-free color clock $1E, the first
    // fetch of the INTREQ MOVE lands on the $20 target, and the write lands
    // with the second fetch at $22 (the vAmiga/interfere-photo landing).
    bus.advance_chipset(2);
    assert_eq!(bus.paula.intreq & INT_COPER, 0);

    bus.advance_chipset(1);
    assert_ne!(bus.paula.intreq & INT_COPER, 0);
}

#[test]
fn copper_coper_intreq_reaches_cpu_after_chipset_irq_delay() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;
    bus.paula.intena = INT_MASTER | INT_COPER;
    bus.agnus.vpos = 0x40;
    bus.agnus.hpos = 0x20;

    assert!(bus.write_custom_word_from(0x09C, 0x8000 | INT_COPER, BeamWriteSource::Copper,));

    assert_ne!(bus.paula.intreq & INT_COPER, 0);
    assert_eq!(bus.cpu_visible_intreq() & INT_COPER, 0);

    bus.advance_chipset(1);
    assert_eq!(bus.cpu_visible_intreq() & INT_COPER, 0);

    bus.advance_chipset(1);
    assert_eq!(bus.cpu_visible_intreq() & INT_COPER, 0);
    assert_eq!(bus.next_irq_visible_cck(), Some(4));

    bus.advance_chipset(4);
    assert_ne!(bus.cpu_visible_intreq() & INT_COPER, 0);
}

fn bus_with_copper_intreq_move_on_second_word_slot() -> Bus {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x009C);
    write_chip_word(&mut bus, cop1 + 2, 0x8010);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    bus.agnus.cop1lc = cop1 as u32;
    bus.agnus.hpos = 0x20;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    cpu_copjmp_strobe(&mut bus, 0x088);

    // The first MOVE word is fetched at $20. The CPU's granted read at $21
    // samples before the Copper fetches the value and asserts INTREQ during
    // the read's trailing color clock at $22.
    bus.advance_chipset(1);
    assert_eq!(bus.agnus.hpos, 0x21);
    assert_eq!(bus.paula.intreq & INT_COPER, 0);
    bus.set_cpu_bus_arbitration_enabled(true);
    bus
}

#[test]
fn write_only_read_samples_copper_word_before_cpu_cycle_tail() {
    let mut bus = bus_with_copper_intreq_move_on_second_word_slot();
    assert_eq!(bus.custom_read(0x02E, 2), 0x009C);
    assert_eq!(bus.data_bus, 0x8010);
}

#[test]
fn intreqr_word_read_samples_before_copper_write_in_cpu_cycle_tail() {
    let mut bus = bus_with_copper_intreq_move_on_second_word_slot();

    assert_eq!(bus.custom_read(0x01E, 2), 0);
    assert_ne!(
        bus.paula.intreq & INT_COPER,
        0,
        "Copper must assert INTREQ during the CPU bus-cycle tail"
    );
    assert_eq!(bus.custom_read(0x01E, 2), INT_COPER as u64);
}

#[test]
fn intreqr_odd_byte_read_samples_before_copper_write_in_cpu_cycle_tail() {
    let mut bus = bus_with_copper_intreq_move_on_second_word_slot();

    assert_eq!(bus.custom_read(0x01F, 1), 0);
    assert_ne!(
        bus.paula.intreq & INT_COPER,
        0,
        "Copper must assert INTREQ during the CPU bus-cycle tail"
    );
    assert_eq!(bus.custom_read(0x01F, 1), (INT_COPER & 0x00FF) as u64);
}

#[test]
fn intreqr_short_bus_read_keeps_its_later_data_return_sample() {
    let mut bus = bus_with_copper_intreq_move_on_second_word_slot();
    bus.set_cpu_short_bus_cycle(true);

    // The 020+ path has no 68000 trailing bus-cycle sample point. Its custom
    // register data return remains after the modeled return clocks, by which
    // time this Copper MOVE has asserted INTREQ.
    assert_eq!(bus.custom_read(0x01E, 2), INT_COPER as u64);
}

#[test]
fn long_read_samples_intreq_word_in_its_own_bus_slot() {
    let mut bus = bus_with_copper_intreq_move_on_second_word_slot();
    bus.paula.intena = INT_MASTER;

    // The high word (INTENAR) is sampled first. Copper asserts INTREQ in its
    // tail, then the low word (INTREQR) is sampled on the next CPU slot.
    assert_eq!(
        bus.custom_read(0x01C, 4),
        ((INT_MASTER as u64) << 16) | INT_COPER as u64
    );
    assert_ne!(bus.paula.intreq & INT_COPER, 0);
}

#[test]
fn long_read_returns_its_first_word_when_that_word_cycle_completes() {
    // A 68000 long read of a custom register pair is two word cycles, two
    // colour clocks apart. The first word is the value a word read of the
    // same register returns from the same starting position, not the value
    // at the end of the second cycle.
    let bus_at = |hpos: u32| {
        let mut bus = empty_bus();
        bus.agnus.vpos = 0x40;
        bus.agnus.hpos = hpos;
        bus.set_cpu_bus_arbitration_enabled(true);
        bus
    };

    let word = bus_at(0x60).custom_read(0x006, 2);
    assert_eq!(word >> 8, 0x40);
    let long = bus_at(0x60).custom_read(0x006, 4);
    assert_eq!(long >> 16, word);

    // The pair of words therefore tears when the counter steps between the
    // two cycles: the long read's VPOSR half is one word cycle older than
    // its VHPOSR half.
    let mut bus = bus_at(0x60);
    let first = bus.custom_read(0x004, 4);
    let mut reference = bus_at(0x60);
    let vposr = reference.custom_read(0x004, 2);
    let vhposr = reference.custom_read(0x006, 2);
    assert_eq!(first >> 16, vposr);
    assert_eq!(first & 0xFFFF, vhposr);
}

#[test]
fn clearing_coper_intreq_cancels_pending_cpu_irq_delay() {
    let mut bus = empty_bus();
    assert!(bus.write_custom_word_from(0x09C, 0x8000 | INT_COPER, BeamWriteSource::Copper,));

    assert!(!bus.write_custom_word_from(0x09C, INT_COPER, BeamWriteSource::Cpu));

    assert_eq!(bus.paula.intreq & INT_COPER, 0);
    assert_eq!(bus.cpu_visible_intreq() & INT_COPER, 0);
}

#[test]
fn intena_unmasks_latched_ports_source_without_new_recognition_delay() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 65;
    bus.paula.intreq = INT_PORTS;

    assert!(!bus.custom_write(0x09A, 2, u64::from(0x8000 | INT_MASTER | INT_PORTS)));

    assert_ne!(bus.paula.intena & INT_MASTER, 0);
    assert_ne!(bus.cpu_visible_intreq() & INT_PORTS, 0);
    assert_eq!(bus.irq_latency_mask & INT_PORTS, 0);
    assert_eq!(bus.irq_latency_last_pending & INT_PORTS, INT_PORTS);
}

#[test]
fn intena_unmask_of_latched_exter_arms_recognition_delay() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 65;
    bus.paula.intreq = INT_EXTER;

    assert!(!bus.custom_write(0x09A, 2, u64::from(0x8000 | INT_MASTER | INT_EXTER)));

    assert_ne!(bus.paula.intena & INT_MASTER, 0);
    assert_eq!(bus.cpu_visible_intreq() & INT_EXTER, 0);
    assert_eq!(bus.irq_latency_mask & INT_EXTER, INT_EXTER);
    assert_eq!(bus.irq_latency_last_pending & INT_EXTER, INT_EXTER);

    bus.advance_chipset(65);
    assert_ne!(bus.cpu_visible_intreq() & INT_EXTER, 0);
}

#[test]
fn cpu_poll_lead_only_advances_internal_paula_source_deadlines() {
    fn asserted_source(source: u16, latency: u32) -> Bus {
        let mut bus = empty_bus();
        bus.irq_latency_setting = latency;
        bus.paula.intena = INT_MASTER | source;
        bus.paula.intreq = source;
        bus.arm_irq_recognition_latency();
        bus
    }

    let mut internal = asserted_source(INT_VERTB, 6);
    internal.advance_chipset(2);
    assert_eq!(internal.cpu_poll_intreq(2) & INT_VERTB, 0);
    assert_ne!(internal.cpu_poll_intreq(4) & INT_VERTB, 0);
    internal.advance_chipset(2);
    assert_eq!(internal.cpu_poll_intreq(0) & INT_VERTB, 0);
    assert_ne!(
        internal.cpu_poll_intreq(2) & INT_VERTB,
        0,
        "the calibrated internal-source poll lead reaches its deadline"
    );
    assert_ne!(internal.cpu_poll_intreq(4) & INT_VERTB, 0);

    let mut exter = asserted_source(INT_EXTER, 6);
    exter.advance_chipset(2);
    assert_eq!(exter.cpu_poll_intreq(4) & INT_EXTER, 0);
    exter.advance_chipset(2);
    assert_eq!(exter.cpu_poll_intreq(2) & INT_EXTER, 0);
    assert_eq!(exter.cpu_poll_intreq(4) & INT_EXTER, 0);
    exter.advance_chipset(2);
    assert_ne!(exter.cpu_poll_intreq(2) & INT_EXTER, 0);

    let mut software_exter = empty_bus();
    software_exter.irq_latency_setting = 6;
    software_exter.paula.intena = INT_MASTER | INT_EXTER;
    software_exter.custom_write(0x09C, 2, u64::from(0x8000 | INT_EXTER));
    software_exter.advance_chipset(1);
    assert_eq!(software_exter.cpu_poll_intreq(2) & INT_EXTER, 0);
    software_exter.advance_chipset(1);
    assert_ne!(software_exter.cpu_poll_intreq(2) & INT_EXTER, 0);

    let mut ports = asserted_source(INT_PORTS, 6);
    ports.advance_chipset(2);
    assert_eq!(ports.cpu_poll_intreq(4) & INT_PORTS, 0);
    ports.advance_chipset(2);
    assert_eq!(ports.cpu_poll_intreq(2) & INT_PORTS, 0);
    ports.advance_chipset(2);
    assert_ne!(ports.cpu_poll_intreq(2) & INT_PORTS, 0);

    let uncalibrated = asserted_source(INT_EXTER, 0);
    assert_ne!(uncalibrated.cpu_poll_intreq(2) & INT_EXTER, 0);

    let mut accelerated = asserted_source(INT_VERTB, 6);
    accelerated.cpu_clocks_per_cck = 4;
    accelerated.advance_chipset(4);
    assert_eq!(accelerated.cpu_poll_intreq(2) & INT_VERTB, 0);
    accelerated.advance_chipset(2);
    assert_ne!(accelerated.cpu_poll_intreq(2) & INT_VERTB, 0);
}

#[test]
fn a_later_interrupt_source_does_not_postpone_one_already_in_the_pipe() {
    // Every source has its own path through the level encoder, so one
    // asserting cannot hold back another already on its way to the pins. A
    // single shared countdown restarted by each new source stretched the first
    // source's delay by the second's, which on a machine with several active
    // sources jittered handler entry across whole raster lines.
    let mut bus = empty_bus();
    bus.irq_latency_setting = 20;
    bus.paula.intena = INT_MASTER | INT_VERTB | INT_BLIT;

    bus.paula.intreq = INT_VERTB;
    bus.note_irq_latches_changed();
    assert_eq!(bus.cpu_visible_intreq() & INT_VERTB, 0);

    // A second source asserts half way through the first one's pipe.
    bus.advance_chipset(10);
    bus.paula.intreq |= INT_BLIT;
    bus.note_irq_latches_changed();

    // The first source still arrives on its own schedule.
    bus.advance_chipset(10);
    assert_ne!(
        bus.cpu_visible_intreq() & INT_VERTB,
        0,
        "the later source postponed one already in the pipe"
    );
    assert_eq!(bus.cpu_visible_intreq() & INT_BLIT, 0);

    bus.advance_chipset(10);
    assert_ne!(bus.cpu_visible_intreq() & INT_BLIT, 0);
}

#[test]
fn an_interrupt_in_the_recognition_pipe_bounds_an_idle_cpu_nap() {
    // A halted CPU has nothing but the IPL pins to wake it, so the pipe delay
    // has to bound the idle fast-forward. Without this the nap ran to the next
    // unrelated device event and the handler was entered a whole nap late --
    // tens of raster lines, not the few colour clocks the pipe is worth.
    let mut bus = empty_bus();
    bus.irq_latency_setting = 20;
    bus.paula.intena = INT_MASTER | INT_VERTB;

    assert_eq!(bus.next_irq_visible_cck(), None);

    bus.paula.intreq = INT_VERTB;
    bus.note_irq_latches_changed();
    assert_eq!(bus.next_irq_visible_cck(), Some(20));

    bus.advance_chipset(8);
    assert_eq!(bus.next_irq_visible_cck(), Some(12));

    bus.advance_chipset(12);
    assert_eq!(bus.next_irq_visible_cck(), None);
    assert_ne!(bus.cpu_visible_intreq() & INT_VERTB, 0);
}

#[test]
fn intena_unmask_of_latched_vertb_arms_recognition_delay() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 65;
    bus.paula.intreq = INT_VERTB;

    assert!(!bus.custom_write(0x09A, 2, u64::from(0x8000 | INT_MASTER | INT_VERTB)));

    assert_ne!(bus.paula.intena & INT_MASTER, 0);
    assert_eq!(bus.cpu_visible_intreq() & INT_VERTB, 0);
    assert_eq!(bus.irq_latency_mask & INT_VERTB, INT_VERTB);
    assert_eq!(bus.irq_latency_last_pending & INT_VERTB, INT_VERTB);

    bus.advance_chipset(65);
    assert_ne!(bus.cpu_visible_intreq() & INT_VERTB, 0);
}

/// Advance the beam as a CPU access waiting for the chip bus does: one
/// quantum at a time, with the timed devices deferred into the batch that
/// the next observation applies. Stops `cck` colour clocks on, or at the
/// `wraps`-th frame wrap, whichever comes first.
fn defer_device_clocks(bus: &mut Bus, mut cck: u32, mut wraps: u32) {
    while cck > 0 {
        let (spent, tick) = bus.advance_one_chip_bus_quantum(None);
        bus.record_slice_bus_advance(spent, tick);
        cck = cck.saturating_sub(spent);
        if tick.new_frames != 0 {
            wraps = wraps.saturating_sub(1);
            if wraps == 0 {
                return;
            }
        }
    }
}

fn bus_a_few_clocks_before_the_frame_wrap() -> Bus {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;
    bus.agnus.vpos = bus.agnus.current_frame_lines() - 1;
    bus.agnus.hpos = bus.agnus.current_line_cck() - 5;
    bus
}

#[test]
fn vertb_masked_at_the_wrap_is_recognised_from_a_later_copper_enable() {
    // VERTB rises at the wrap whether or not INTENA lets it through. While
    // the CPU waits on the chip bus, the Copper enables it, so the pins see
    // it from that write, and the recognition delay counts from there: not
    // from the wrap, which would expose it at once, nor from when the
    // deferred device batch is next applied, which would be later still.
    let mut bus = bus_a_few_clocks_before_the_frame_wrap();
    bus.paula.intena = INT_MASTER;
    defer_device_clocks(&mut bus, 40, u32::MAX);
    assert_eq!(bus.agnus.vpos, 0);

    assert!(!bus.write_custom_word_from(0x09A, 0x8000 | INT_VERTB, BeamWriteSource::Copper));
    defer_device_clocks(&mut bus, 3, u32::MAX);
    bus.flush_timed_devices();
    assert_eq!(bus.cpu_visible_intreq() & INT_VERTB, 0);
    defer_device_clocks(&mut bus, 2, u32::MAX);
    assert_eq!(bus.cpu_visible_intreq() & INT_VERTB, 0);
    defer_device_clocks(&mut bus, 1, u32::MAX);
    assert_ne!(bus.cpu_visible_intreq() & INT_VERTB, 0);
}

#[test]
fn vertb_left_pending_across_a_second_wrap_keeps_its_first_deadline() {
    // A blit long enough to hold a waiting CPU across two frame wraps leaves
    // VERTB requested from the first; the second wrap is no new edge, so the
    // request is visible the moment the CPU next polls.
    let mut bus = bus_a_few_clocks_before_the_frame_wrap();
    bus.paula.intena = INT_MASTER | INT_VERTB;
    defer_device_clocks(&mut bus, u32::MAX, 2);
    defer_device_clocks(&mut bus, 1, u32::MAX);
    assert_eq!(bus.agnus.vpos, 0);
    assert_eq!(bus.emulated_frames(), 2);

    bus.flush_timed_devices();
    assert_ne!(bus.cpu_poll_intreq(2) & INT_VERTB, 0);
}

#[test]
fn copper_acknowledge_after_the_wrap_clears_vertb_inside_a_deferred_batch() {
    // The Copper clears VERTB after the wrap while the CPU is still waiting
    // on the chip bus. The request must stay cleared when the deferred
    // device batch holding the wrap is applied.
    let mut bus = bus_a_few_clocks_before_the_frame_wrap();
    bus.paula.intena = INT_MASTER | INT_VERTB;
    defer_device_clocks(&mut bus, 40, u32::MAX);
    assert_ne!(bus.paula.intreq & INT_VERTB, 0);

    assert!(!bus.write_custom_word_from(0x09C, INT_VERTB, BeamWriteSource::Copper));
    defer_device_clocks(&mut bus, 4, u32::MAX);
    bus.flush_timed_devices();
    assert_eq!(bus.paula.intreq & INT_VERTB, 0);
}

#[test]
fn copper_jump_does_not_raise_delayed_coper_immediately() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0xD407);
    write_chip_word(&mut bus, cop1 + 2, 0xFFFE);
    write_chip_word(&mut bus, cop1 + 4, 0x009C);
    write_chip_word(&mut bus, cop1 + 6, 0x8010);
    write_chip_word(&mut bus, cop1 + 8, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 10, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);

    assert_eq!(bus.paula.intreq & INT_COPER, 0);
}

#[test]
fn copper_dma_enable_gates_instruction_execution() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x0100);
    write_chip_word(&mut bus, cop1 + 2, 0x4200);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);

    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    assert_eq!(bus.denise.bplcon0, 0);

    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x096, 2, (0x8000 | DMACON_DMAEN | DMACON_COPEN) as u64));
    // The strobe came with DMA off, so the bus-request cycle is still owed:
    // request at 0x20, first word at 0x22, second word and write at 0x24.
    bus.advance_chipset(4);
    assert_eq!(bus.denise.bplcon0, 0);
    bus.advance_chipset(2);
    assert_eq!(bus.denise.bplcon0, 0x4200);
}

#[test]
fn copper_lc_write_retargets_dormant_copper_pc() {
    // Real Agnus: while the Copper has NOT been active in the current field
    // (Copper DMA off at the vertical-blank strobe and no COPEN edge since),
    // writing its current list's location register moves the Copper PC
    // directly instead of only loading the latch. The vAmigaTS
    // Agnus/Copper/lc tests photograph exactly this: a VERTB handler that
    // rewrites COP1LC and then enables Copper DMA runs the NEW list.
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let redirected = 0x0200usize;
    write_chip_word(&mut bus, cop1, 0x0180);
    write_chip_word(&mut bus, cop1 + 2, 0x0111);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, redirected, 0x0180);
    write_chip_word(&mut bus, redirected + 2, 0x0999);
    write_chip_word(&mut bus, redirected + 4, 0xFFFF);
    write_chip_word(&mut bus, redirected + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN; // Copper DMA off: the Copper is dormant
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088); // strobe: list 1, PC = cop1

    // Dormant retarget: the rewrite moves the PC, no strobe needed.
    assert!(!bus.custom_write(0x082, 2, redirected as u64));

    assert!(!bus.custom_write(0x096, 2, (0x8000 | DMACON_COPEN) as u64));
    bus.advance_chipset(4);
    assert_eq!(
        bus.denise.palette[0], 0x0999,
        "the redirected list must run without a COPJMP strobe"
    );
}

#[test]
fn copper_skipped_forbidden_move_still_stops_the_copper() {
    // A satisfied SKIP suppresses the following MOVE's write, but the MOVE
    // still passes through the illegal-register decode: a forbidden target
    // stops the Copper exactly as it would unskipped (real-Agnus behaviour,
    // photographed by vAmigaTS Copper/Skip/copskip4).
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x0001); // SKIP: beam already past 0,0
    write_chip_word(&mut bus, cop1 + 2, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 4, 0x003E); // forbidden MOVE (no CDANG)
    write_chip_word(&mut bus, cop1 + 6, 0x0000);
    write_chip_word(&mut bus, cop1 + 8, 0x0180); // never reached
    write_chip_word(&mut bus, cop1 + 10, 0x0F00);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = 0x50;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);
    bus.advance_chipset(16);

    assert!(
        !bus.copper.is_running(),
        "the skipped forbidden MOVE must halt"
    );
    assert_eq!(bus.denise.palette[0], 0, "the write after it must not run");
}

#[test]
fn copper_dma_enable_gates_current_pc_until_copjmp_strobe() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let stale = 0x0200usize;
    write_chip_word(&mut bus, cop1, 0x0100);
    write_chip_word(&mut bus, cop1 + 2, 0x4200);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, stale, 0x0180);
    write_chip_word(&mut bus, stale + 2, 0x0999);
    write_chip_word(&mut bus, stale + 4, 0xFFFF);
    write_chip_word(&mut bus, stale + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN;
    bus.copper.jump(stale as u32);
    // The park at `stale` implies the Copper ran this field: COPxLC writes
    // must only load the latch. (A DORMANT Copper - not active since the
    // vertical blank - has its PC retargeted by the write instead; see
    // copper_lc_written and the Copper/lc tests.)
    bus.copper_active_in_frame = true;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    assert!(!bus.custom_write(0x096, 2, (0x8000 | DMACON_COPEN) as u64));
    bus.advance_chipset(4);

    assert_eq!(bus.denise.palette[0], 0x0999);
    assert_eq!(bus.denise.bplcon0, 0);

    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(6);
    assert_eq!(bus.denise.bplcon0, 0x4200);
}

#[test]
fn copjmp_strobe_fires_on_read_access() {
    // The COPJMP strobes decode the register address alone: a CPU READ of
    // $DFF088/$DFF08A reloads the Copper PC exactly as a write does
    // (reading a write-only register performs a bus write of the floating
    // data-bus residue into it). Vertical-blank handlers rely on this to
    // flip double-buffered Copper lists with TST.W COPJMP1 so the new
    // list takes effect before this frame's display fetch begins.
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let cop2 = 0x0300usize;
    let parked = 0x0200usize;
    write_chip_word(&mut bus, cop1, 0x0100);
    write_chip_word(&mut bus, cop1 + 2, 0x4200);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, cop2, 0x0180);
    write_chip_word(&mut bus, cop2 + 2, 0x0999);
    write_chip_word(&mut bus, cop2 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop2 + 6, 0xFFFE);
    write_chip_word(&mut bus, parked, 0xFFFF);
    write_chip_word(&mut bus, parked + 2, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.copper.jump(parked as u32);
    bus.copper_active_in_frame = true;
    bus.agnus.vpos = 0x50;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    bus.advance_chipset(4);
    assert_eq!(
        bus.denise.bplcon0, 0,
        "COP1LC write alone must not move an active Copper"
    );

    bus.data_bus = 0xCAFE;
    assert_eq!(bus.custom_read(0x088, 2), 0xFFFF);
    bus.advance_chipset(6);
    assert_eq!(
        bus.denise.bplcon0, 0x4200,
        "a read of COPJMP1 must strobe the jump to COP1LC"
    );

    assert!(!bus.custom_write(0x084, 2, 0x0000));
    assert!(!bus.custom_write(0x086, 2, cop2 as u64));
    bus.data_bus = 0xBEEF;
    assert_eq!(bus.custom_read(0x08A, 2), 0xFFFF);
    bus.advance_chipset(6);
    assert_eq!(
        bus.denise.palette[0], 0x0999,
        "a read of COPJMP2 must strobe the jump to COP2LC"
    );
}

#[test]
fn automatic_copper_restart_uses_live_cop1lc_at_frame_boundary() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let cop2 = 0x0200usize;
    write_chip_word(&mut bus, cop1, 0x0180);
    write_chip_word(&mut bus, cop1 + 2, 0x0555);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, cop2, 0x0180);
    write_chip_word(&mut bus, cop2 + 2, 0x0666);
    write_chip_word(&mut bus, cop2 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop2 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    bus.agnus.cop1lc = cop2 as u32;
    bus.agnus.vpos = crate::chipset::agnus::PAL_LINES - 1;
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 1;

    // The Copper restarts at the top of the frame (vpos 0), not at the end
    // of vblank, so the live COP1LC (cop2) is picked up immediately as the
    // beam wraps -- no delay until the end of vblank.
    bus.advance_chipset(5);
    assert_eq!(bus.pending_copper_frame_start, None);
    assert_eq!(bus.denise.palette[0], 0);

    // The restarted Copper's first instruction-word fetch lands on the hpos
    // 0x02 access cycle (COPPER_FRAME_START_HPOS, vAmiga-trace calibrated),
    // so the single MOVE's write lands at hpos 0x04.
    bus.advance_chipset(2);
    assert_eq!(bus.denise.palette[0], 0x0666);
}

#[test]
fn next_copper_wakeup_cck_tracks_wait_beam_position() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = 0x50;
    bus.agnus.hpos = 0x10;
    bus.copper.wait(CopperWait::new(0x5021, 0xFFFE));

    // The comparator's horizontal input runs two color clocks ahead of the
    // beam, so the wakeup lands at $1E, two before the masked $20 target.
    assert_eq!(bus.next_copper_wakeup_cck(), Some(0x0E));

    bus.agnus.hpos = 0x20;
    assert_eq!(bus.next_copper_wakeup_cck(), Some(0));

    bus.agnus.dmacon = DMACON_COPEN;
    assert_eq!(bus.next_copper_wakeup_cck(), None);
}

fn advance_chipset_quantum_reference(bus: &mut Bus, target_cck: u32) -> AgnusTick {
    let mut total = AgnusTick::default();
    let mut remaining = target_cck;
    while remaining != 0 {
        let (cck, tick) = bus.advance_one_chip_bus_quantum_limited(None, remaining);
        remaining = remaining.saturating_sub(cck);
        super::add_agnus_tick(&mut total, tick);
    }
    total
}

fn assert_wait_deadline_bus_equivalent(actual: &Bus, expected: &Bus) {
    assert_eq!(
        (actual.agnus.vpos, actual.agnus.hpos),
        (expected.agnus.vpos, expected.agnus.hpos)
    );
    assert_eq!(actual.copper.state_label(), expected.copper.state_label());
    assert_eq!(actual.copper.waiting(), expected.copper.waiting());
    assert_eq!(actual.copper.pc(), expected.copper.pc());
    assert_eq!(actual.denise.palette, expected.denise.palette);
    assert_eq!(actual.data_bus, expected.data_bus);
    assert_eq!(actual.last_chip_bus_owner, expected.last_chip_bus_owner);
    assert_eq!(actual.display_dma_bplpt, expected.display_dma_bplpt);
    assert_eq!(
        actual.frame_captured_bitplane_rows(),
        expected.frame_captured_bitplane_rows()
    );
    assert_eq!(actual.frame_render_events(), expected.frame_render_events());
    assert_eq!(actual.paula.intreq, expected.paula.intreq);
    assert_eq!(actual.emulated_cck, expected.emulated_cck);
    assert_eq!(actual.emulated_frames, expected.emulated_frames);
}

#[test]
fn inactive_spans_match_every_serialized_field_of_quantum_execution() {
    // No display, a sequenced (FMODE 0) one, and wide-FMODE ones in lo-res
    // and hi-res.
    for (display, fmode, bplcon0) in [
        (false, 0, 0),
        (true, 0, 0x6600),
        (true, 0x0003, 0x0210),
        (true, 0x0003, 0x5200),
        (true, 0x0001, 0xC200),
    ] {
        let make_bus = || {
            let mut bus = if display {
                sleeping_copper_with_display_dma()
            } else {
                empty_bus()
            };
            if fmode != 0 {
                bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
                bus.write_custom_word_from(0x1FC, fmode, BeamWriteSource::Cpu);
                bus.write_custom_word_from(0x100, bplcon0, BeamWriteSource::Cpu);
            }
            bus.blit_irq_delay_cck = Some(83);
            bus
        };
        let mut actual = make_bus();
        let mut expected = make_bus();
        let mut random = 0x1234_5678u32;
        for index in 0..128 {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let span = 1 + (random % 1200);
            let a = actual.advance_chipset(span);
            let b = advance_chipset_quantum_reference(&mut expected, span);
            assert_eq!((a.new_lines, a.new_frames), (b.new_lines, b.new_frames));
            assert_wait_deadline_bus_equivalent(&actual, &expected);
            assert!(
                bincode::serialize(&actual).unwrap() == bincode::serialize(&expected).unwrap(),
                "all persistent hardware and capture state, display={display}, \
                 fmode={fmode}, bplcon0={bplcon0:#06x}, span {index}"
            );
        }
    }
}

/// The in-line beam step is a shortcut through the general one, so the two
/// must leave the same machine behind whatever is pending when they start.
#[test]
fn beam_steps_inside_a_line_match_the_general_beam_step() {
    fn next(random: &mut u32) -> u32 {
        *random ^= *random << 13;
        *random ^= *random >> 17;
        *random ^= *random << 5;
        *random
    }
    for (aga, fmode, programmable) in [
        (false, 0, false),
        (true, 0, false),
        (true, 0x000F, false),
        (true, 0, true),
    ] {
        let make_bus = || {
            let mut bus = if programmable {
                programmable_blank_glass_bus()
            } else {
                empty_bus()
            };
            if aga {
                bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
            }
            let mut fill = 0x2545_F491u32;
            for byte in bus.mem.chip_ram.iter_mut() {
                *byte = next(&mut fill) as u8;
            }
            for (register, value) in [
                (0x08E, 0x2C81),
                (0x090, 0x2CC1),
                (0x092, 0x0038),
                (0x094, 0x00D0),
                (0x100, 0x5200),
                (0x1FC, fmode),
                (0x096, 0x8320), // DMAEN, BPLEN, SPREN
            ] {
                bus.write_custom_word_from(register, value, BeamWriteSource::Cpu);
            }
            bus
        };
        let mut actual = make_bus();
        let mut expected = make_bus();
        let mut random = 0x0BAD_CAFEu32;
        let (mut short, mut general) = (0u32, 0u32);
        for step in 0..20_000 {
            // Now and then leave something pending that only the general
            // step may retire, or change what the line fetches.
            let event = next(&mut random) % 400;
            let value = next(&mut random);
            for bus in [&mut actual, &mut expected] {
                match event {
                    0 => bus.blit_irq_delay_cck = Some(1 + value % 40),
                    1 => bus.arm_irq_latency_bits(1 << (value % 14), 1 + value % 9),
                    2 => bus
                        .agnus
                        .set_light_pen_target(Some((bus.agnus.vpos + 1, value % 0xE0))),
                    3 => bus.agnus.set_light_pen_target(None),
                    4 => bus.pending_copper_frame_start = Some(value % 8),
                    5 => {
                        let bplcon0 = [0x5200, 0x5208, 0xC200, 0x0200][value as usize % 4];
                        bus.write_custom_word_from(0x100, bplcon0, BeamWriteSource::Cpu);
                    }
                    6 => {
                        let dmacon = [0x0020, 0x8020, 0x0100, 0x8100][value as usize % 4];
                        bus.write_custom_word_from(0x096, dmacon, BeamWriteSource::Cpu);
                    }
                    _ => {}
                }
            }
            let cck = 1 + next(&mut random) % 12;
            if actual.advance_beam_within_line(cck) {
                let tick = expected.advance_beam_full(cck);
                assert_eq!((tick.new_lines, tick.new_frames), (0, 0));
                short += 1;
            } else {
                let a = actual.advance_beam_full(cck);
                let b = expected.advance_beam_full(cck);
                assert_eq!((a.new_lines, a.new_frames), (b.new_lines, b.new_frames));
                general += 1;
            }
            assert_wait_deadline_bus_equivalent(&actual, &expected);
            if step % 64 == 0 {
                assert!(
                    bincode::serialize(&actual).unwrap() == bincode::serialize(&expected).unwrap(),
                    "all persistent state, aga={aga}, fmode={fmode:#x}, \
                     programmable={programmable}, step {step}"
                );
            }
        }
        assert!(general > 1_500, "{general} general steps");
        assert_eq!(programmable, short == 0);
        assert!(programmable || short > 7_000, "{short} short steps");
    }
}

#[test]
fn inactive_spans_stop_before_fetches_and_observers_use_quantum_path() {
    let mut bus = empty_bus();
    bus.agnus.hpos = 0x40;
    assert_eq!(bus.advance_inactive_chip_bus_span(64).unwrap().0, 64);
    bus.bus_event_observers = 1;
    assert!(bus.advance_inactive_chip_bus_span(64).is_none());
    bus.bus_event_observers = 0;
    bus.cpu_posted_write_debt = 1;
    assert!(bus.advance_inactive_chip_bus_span(64).is_none());
    bus.cpu_posted_write_debt = 0;
    bus.agnus.hpos = 0xe1;
    assert!(
        bus.advance_inactive_chip_bus_span(64).is_none(),
        "refresh boundary"
    );
    let mut display = sleeping_copper_with_display_dma();
    display.agnus.hpos = 0x34;
    if let Some((span, _)) = display.advance_inactive_chip_bus_span(100) {
        assert!(span <= 0x40 - 0x34, "Copper WAIT wake bounds the span");
    }
}

/// An idle span on a wide-FMODE line may run up to the next bitplane slot
/// and no further: a slot inside it would be granted to nobody.
#[test]
fn inactive_spans_on_wide_fetch_lines_never_cover_a_bitplane_slot() {
    for (fmode, bplcon0) in [
        (0x0003, 0x0010),
        (0x0003, 0x5000),
        (0x0001, 0x3000),
        (0x0003, 0xC000),
        (0x0001, 0x8010),
    ] {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        bus.agnus.write_fmode(fmode);
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.agnus.vpos = 0x2C;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2DC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x00D0;
        bus.denise.bplcon0 = bplcon0;
        bus.agnus.hpos = 0x34;
        let (mut idle, mut slots) = (0u32, 0u32);
        while bus.agnus.hpos < 0xE0 {
            let (vpos, from) = (bus.agnus.vpos, bus.agnus.hpos);
            if let Some((span, _)) = bus.advance_inactive_chip_bus_span(64) {
                for hpos in from..from + span {
                    assert!(
                        !bus.dynamic_bitplane_slot_active_at(vpos, hpos),
                        "fmode={fmode} bplcon0={bplcon0:#06x} span {from:#x}+{span}"
                    );
                }
                idle += span;
            } else {
                slots += u32::from(bus.bitplane_slot_active_at(vpos, from));
                bus.advance_chipset(1);
            }
        }
        assert!(idle > 20 && slots > 10, "{idle} idle, {slots} slots");

        // The mask no longer describes a line whose fetch registers change.
        bus.agnus.hpos = 0x40;
        bus.ddf_seq_invalidate_line();
        while bus.agnus.hpos < 0xE0 {
            assert!(bus.advance_inactive_chip_bus_span(64).is_none());
            bus.agnus.hpos += 1;
        }
    }
}

fn sleeping_copper_with_display_dma() -> Bus {
    let mut bus = empty_bus();
    assert!(!bus.custom_write(0x08E, 2, 0x2C90));
    assert!(!bus.custom_write(0x090, 2, 0xF4B0));
    assert!(!bus.custom_write(0x092, 2, 0x0038));
    assert!(!bus.custom_write(0x094, 2, 0x00D0));
    assert!(!bus.custom_write(0x100, 2, 0x6600));
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x64;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(0x0100);
    write_chip_word(&mut bus, 0x0100, 0x0180);
    write_chip_word(&mut bus, 0x0102, 0x0456);
    bus.copper.wait(CopperWait::new(0x6441, 0xFFFE));
    bus
}

#[test]
fn sleeping_copper_deadline_matches_per_quantum_comparator_under_display_dma() {
    let mut optimized = sleeping_copper_with_display_dma();
    let mut reference = sleeping_copper_with_display_dma();

    let optimized_tick = optimized.advance_chipset_cpu_idle(0x40);
    let reference_tick = advance_chipset_quantum_reference(&mut reference, 0x40);

    assert_eq!(
        (optimized_tick.new_lines, optimized_tick.new_frames),
        (reference_tick.new_lines, reference_tick.new_frames)
    );
    assert_wait_deadline_bus_equivalent(&optimized, &reference);
    assert_eq!(optimized.denise.palette[0], 0x0456);
}

#[test]
fn sleeping_copper_deadline_matches_reference_across_random_beam_spans() {
    let mut random = 0xC0_77_E2_55u32;
    for case in 0..512 {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let vpos = (random >> 12) % PAL_LINES;
        let hpos = (random & 0xFF) % COLORCLOCKS_PER_LINE;
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let target_vpos = (random >> 16) as u16;
        let target_hpos = ((random >> 7) & 0xFE) as u16;
        let wait = CopperWait::new((target_vpos << 8) | target_hpos | 1, 0xFFFE);
        let span = 1 + (random & 0x7FF);

        let make_bus = || {
            let mut bus = empty_bus();
            bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
            bus.agnus.vpos = vpos;
            bus.agnus.hpos = hpos;
            bus.copper.wait(wait);
            bus
        };
        let mut optimized = make_bus();
        let mut reference = make_bus();
        let optimized_tick = optimized.advance_chipset_cpu_idle(span);
        let reference_tick = advance_chipset_quantum_reference(&mut reference, span);

        assert_eq!(
            (optimized_tick.new_lines, optimized_tick.new_frames),
            (reference_tick.new_lines, reference_tick.new_frames),
            "case {case}"
        );
        assert_eq!(
            optimized.copper.state_label(),
            reference.copper.state_label(),
            "case {case}: start ({vpos:#x}, {hpos:#x}), wait ({target_vpos:#x}, {target_hpos:#x}), span {span:#x}"
        );
        assert_wait_deadline_bus_equivalent(&optimized, &reference);
    }
}

#[test]
fn next_copper_wakeup_cck_spans_the_lines_after_the_vertical_low_byte_rollover() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.copper.wait(CopperWait::new(0x1B01, 0xFFFE));

    // Sleeping on line 255 the comparator already matches ($FF >= $1B):
    // there is no later deadline to skip to.
    bus.agnus.vpos = 0xFF;
    bus.agnus.hpos = 0x40;
    assert_eq!(bus.next_copper_wakeup_cck(), Some(0));

    bus.agnus.vpos = 0x100;
    bus.agnus.hpos = 0;
    assert_eq!(
        bus.next_copper_wakeup_cck(),
        Some(0x1B * COLORCLOCKS_PER_LINE)
    );

    bus.agnus.vpos = 0x11B;
    assert_eq!(bus.next_copper_wakeup_cck(), Some(0));
}

#[test]
fn next_copper_wakeup_cck_keeps_high_half_full_mask_wait_satisfied_on_line_255() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = 0xFF;
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 1;
    bus.copper.wait(CopperWait::new(0xFC01, 0xFFFE));

    assert_eq!(bus.next_copper_wakeup_cck(), Some(0));
}

/// Run a Copper list that waits out the 8-bit vertical rollover (WAIT
/// vp=$FF hp=$DE, then WAIT vp=$36 for line $136/310) and then MOVEs
/// $0123 into COLOR00. Returns the beam line the write landed on.
fn copper_line_310_move_lands_at(bitplane_dma: bool) -> Option<u32> {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0xFFDF);
    write_chip_word(&mut bus, cop1 + 2, 0xFFFE);
    write_chip_word(&mut bus, cop1 + 4, 0x3601);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, cop1 + 8, 0x0180);
    write_chip_word(&mut bus, cop1 + 10, 0x0123);
    write_chip_word(&mut bus, cop1 + 12, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 14, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    if bitplane_dma {
        // Deep-overscan display: the last DDFSTOP=$D8 lores fetch unit
        // occupies hpos $D8..$DF, covering the wait's only releasable
        // color clock at $DE (later ccks fall in the line-end blackout).
        assert!(!bus.custom_write(0x08E, 2, 0x0571)); // DIWSTRT
        assert!(!bus.custom_write(0x090, 2, 0x40D1)); // DIWSTOP
        assert!(!bus.custom_write(0x092, 2, 0x0030)); // DDFSTRT
        assert!(!bus.custom_write(0x094, 2, 0x00D8)); // DDFSTOP
        assert!(!bus.custom_write(0x100, 2, 0x6200)); // BPLCON0 6 planes
        bus.agnus.dmacon |= DMACON_BPLEN;
    }
    bus.agnus.vpos = 0x18;
    bus.agnus.hpos = 0x30;
    bus.copper.jump(cop1 as u32);

    for _ in 0..(313 * 227) {
        bus.advance_chipset(1);
        if bus.denise.palette[0] == 0x0123 {
            return Some(bus.agnus.vpos);
        }
        if bus.agnus.vpos == 0 && bus.agnus.hpos == 0 {
            break;
        }
    }
    None
}

/// Run a Copper list whose first WAIT is `first_wait` (a position on line
/// 255), followed by WAIT vp=$36 and a MOVE of $0123 into COLOR00. Returns
/// the beam line the write landed on.
fn copper_move_behind_a_line_255_wait_lands_at(first_wait: u16) -> Option<u32> {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, first_wait);
    write_chip_word(&mut bus, cop1 + 2, 0xFFFE);
    write_chip_word(&mut bus, cop1 + 4, 0x3601);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, cop1 + 8, 0x0180);
    write_chip_word(&mut bus, cop1 + 10, 0x0123);
    write_chip_word(&mut bus, cop1 + 12, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 14, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = 0x18;
    bus.agnus.hpos = 0x30;
    bus.copper.jump(cop1 as u32);

    for _ in 0..(313 * 227) {
        bus.advance_chipset(1);
        if bus.denise.palette[0] == 0x0123 {
            return Some(bus.agnus.vpos);
        }
        if bus.agnus.vpos == 0 && bus.agnus.hpos == 0 {
            break;
        }
    }
    None
}

#[test]
fn copper_wait_evaluated_on_line_255_is_already_satisfied() {
    // The Copper compares eight vertical bits. A WAIT for line $36 that
    // is evaluated while the beam is still on line 255 sees $FF >= $36
    // and releases at once: the MOVE behind it lands on line 255, not on
    // line $136. (This is why lists hold the Copper to the end of line
    // 255 first; see the next test.)
    assert_eq!(
        copper_move_behind_a_line_255_wait_lands_at(0xFF07),
        Some(255)
    );
    assert_eq!(
        copper_move_behind_a_line_255_wait_lands_at(0xFF81),
        Some(255)
    );
}

#[test]
fn copper_wait_fetched_at_the_end_of_line_255_is_evaluated_after_the_wrap() {
    // WAIT $FFDF, $FFE1 and $FFDD all release late enough on line 255
    // that the next WAIT's comparison happens after the vertical low byte
    // has wrapped, so it waits for line 256 + $36.
    for first_wait in [0xFFDF, 0xFFE1, 0xFFDD] {
        assert_eq!(
            copper_move_behind_a_line_255_wait_lands_at(first_wait),
            Some(310),
            "first WAIT {first_wait:#06X}"
        );
    }
}

/// On NTSC, run WAIT $FB01 then a line-255 WAIT `$FFDF,second` and a MOVE of
/// $0123 into COLOR00, starting on line $F0 with long-line state `lol`.
/// Returns the beam position of the colour clock the write happened on.
/// `rebuild_wake_bound` drops the sleeping Copper's cached wake deadline
/// before every clock, so the comparator is resolved afresh each time: the
/// reference the cached deadline must reproduce.
fn ntsc_copper_move_behind_masked_line_255_wait(
    second: u16,
    lol: bool,
    rebuild_wake_bound: bool,
) -> Option<(u32, u32)> {
    let mut bus = empty_bus();
    bus.set_video_standard(VideoStandard::Ntsc);
    let cop1 = 0x0100usize;
    let list = [
        0xFB01, 0xFFFE, 0xFFDF, second, 0x0180, 0x0123, 0xFFFF, 0xFFFE,
    ];
    for (offset, word) in list.into_iter().enumerate() {
        write_chip_word(&mut bus, cop1 + offset * 2, word);
    }

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = 0xF0;
    bus.agnus.hpos = 0x30;
    bus.agnus.lol = lol;
    bus.copper.jump(cop1 as u32);

    for _ in 0..(263 * NTSC_LONG_COLORCLOCKS_PER_LINE) {
        if rebuild_wake_bound {
            bus.invalidate_copper_wake_bound();
        }
        let at = (bus.agnus.vpos, bus.agnus.hpos);
        bus.advance_chipset(1);
        if bus.denise.palette[0] == 0x0123 {
            return Some(at);
        }
    }
    None
}

#[test]
fn ntsc_masked_line_255_wait_wakes_through_alternating_line_lengths() {
    // A masked WAIT on line 255 can be true for only a couple of colour
    // clocks: with HE = $DE only comparator positions $DE and $DF reach
    // the target. The sleeping Copper's wake deadline must count NTSC's
    // alternating 228/227-clock lines as they come; counting every line
    // at the arming line's length put the deadline two clocks past that
    // window when the WAIT was armed on a long line, and the Copper slept
    // through it to the end of the field. Both long-line phases must
    // write on line 255, exactly where resolving the comparator afresh
    // every clock writes.
    for second in [0xFFDE, 0xFFD6] {
        for lol in [false, true] {
            let cached = ntsc_copper_move_behind_masked_line_255_wait(second, lol, false);
            let reference = ntsc_copper_move_behind_masked_line_255_wait(second, lol, true);
            let case = format!("WAIT $FFDF,{second:#06X} from lol={lol}");
            assert_eq!(reference.map(|(vpos, _)| vpos), Some(255), "{case}");
            assert_eq!(cached, reference, "{case}");
        }
    }
}

#[test]
fn copper_wait_past_vertical_rollover_releases_on_quiet_bus() {
    // CDTV extended-ROM boot list idiom: WAIT vp=$FF hp=$DE releases in
    // the last color clocks of line 255, then WAIT vp=$36 targets line
    // $136 (310) after the 8-bit rollover, then a MOVE turns the display
    // off. The MOVE must land at line 310.
    assert_eq!(copper_line_310_move_lands_at(false), Some(310));
}

#[test]
fn copper_wait_comparator_runs_under_fixed_bitplane_dma() {
    // Same list with overscan bitplane DMA fetching through hpos $DE:
    // the comparator is combinational on real Agnus and keeps running
    // while fixed DMA owns the bus, so the wait still releases on line
    // 255 and the display-off MOVE still lands at line 310. Regression:
    // the CDTV boot screen left bitplane DMA running through the bottom
    // vblank, fetching garbage rows past the image (noise band at the
    // bottom of the screen).
    assert_eq!(copper_line_310_move_lands_at(true), Some(310));
}

#[test]
fn copper_wait_wakeup_spends_a_free_slot_under_lores6_fetch() {
    // A sleeping WAIT whose comparator matches inside a 6-plane lores fetch
    // window. The lores plane slots sit at group offsets {1,2,3,5,6,7}, so
    // with DDFSTRT=$38 the only copper-usable color clocks around a WAIT
    // (v,$40) are hpos $40, $44, $48, ... The post-WAIT wake-up is a real
    // Copper cycle and must spend the first FREE access-parity color clock
    // (vAmiga's COP_REQ_DMA reschedules until the bus is free): wake-up at
    // $40, first fetch $44, second fetch + write $48. Without the free-slot
    // gate the wake-up collapses into the (plane-owned) release color clock
    // and the write lands one free slot early, at $44. Shadow of the Beast's
    // title band tucks per-line COLOR00 toggles against its display window
    // edge (DIWSTRT.H=$90, color clock $48) with exactly this list shape.
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_copper_wait_then_move(&mut bus, cop1, 0x6441, 0xFFFE, 0x0180, 0x0123);

    assert!(!bus.custom_write(0x08E, 2, 0x2C90)); // DIWSTRT (SotB title)
    assert!(!bus.custom_write(0x090, 2, 0xF4B0)); // DIWSTOP
    assert!(!bus.custom_write(0x092, 2, 0x0038)); // DDFSTRT
    assert!(!bus.custom_write(0x094, 2, 0x00D0)); // DDFSTOP
    assert!(!bus.custom_write(0x100, 2, 0x6600)); // BPLCON0 6 planes, dual pf
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x64;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);

    let mut landed_hpos = None;
    for _ in 0..COLORCLOCKS_PER_LINE {
        bus.advance_chipset(1);
        if bus.denise.palette[0] == 0x0123 {
            landed_hpos = Some(bus.agnus.hpos);
            break;
        }
    }
    assert_eq!(landed_hpos, Some(0x49));
}

#[test]
fn next_copper_wakeup_cck_accounts_for_ntsc_long_lines() {
    let mut bus = empty_bus();
    bus.set_video_standard(VideoStandard::Ntsc);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.copper.wait(CopperWait::new(0x0201, 0xFFFE));

    assert_eq!(
        bus.next_copper_wakeup_cck(),
        Some(COLORCLOCKS_PER_LINE + NTSC_LONG_COLORCLOCKS_PER_LINE)
    );
}

#[test]
fn copper_wait_with_bfd_caps_to_blitter_completion_after_position_match() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BLTEN;
    bus.agnus.vpos = 0x50;
    bus.agnus.hpos = 0x20;
    bus.copper.wait(CopperWait::new(0x5021, 0x7FFE));
    bus.blitter.bltcon0 = 0x0100;
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);

    assert_eq!(bus.next_blitter_completion_cck(), Some(6));
    assert_eq!(bus.next_copper_wakeup_cck(), Some(6));
}

#[test]
fn copper_wait_with_bfd_clear_resumes_after_busy_blitter_finishes() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_copper_wait_then_move(&mut bus, cop1, 0x5021, 0x7FFE, 0x0180, 0x0555);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BLTEN;
    bus.agnus.vpos = 0x50;
    bus.agnus.hpos = 0x1E;
    bus.copper.jump(cop1 as u32);
    // The WAIT instruction's two-word fetch now spans 3 color clocks
    // (fetch, idle, fetch) before the Copper parks.
    bus.advance_chipset(3);
    assert!(bus.copper.waiting().is_some());

    bus.blitter.bltcon0 = 0x0100;
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);
    assert_eq!(bus.next_copper_wakeup_cck(), Some(6));

    bus.advance_chipset(5);
    assert!(bus.copper.waiting().is_some());
    assert_eq!(bus.denise.palette[0], 0);

    bus.advance_chipset(1);
    assert!(!bus.blitter.busy);
    assert!(bus.copper.waiting().is_some());

    bus.advance_chipset(2);
    assert_eq!(bus.denise.palette[0], 0);

    // Once the blitter frees the bus with the calibrated startup, the color
    // clock where the released comparator is evaluated is
    // itself the bus-free wake-up cycle; the MOVE fetches land on the next
    // even copper slots and the write lands at hpos 0x2E (recorded at its
    // Denise-effective position, 0x30).
    bus.advance_chipset(8);
    assert_eq!(bus.denise.palette[0], 0x0555);
    assert_eq!(bus.current_render_events()[0].hpos, 0x30);
}

#[test]
fn copper_wait_with_bfd_set_ignores_busy_blitter_after_position_match() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_copper_wait_then_move(&mut bus, cop1, 0x5021, 0xFFFE, 0x0180, 0x0666);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BLTEN;
    bus.agnus.vpos = 0x50;
    bus.agnus.hpos = 0x1E;
    bus.copper.jump(cop1 as u32);
    // The WAIT instruction's two-word fetch now spans 3 color clocks.
    bus.advance_chipset(3);
    assert!(bus.copper.waiting().is_some());

    bus.blitter.bltcon0 = 0x0100;
    bus.blitter.start_scheduled((1 << 6) | 4, &bus.mem.chip_ram);
    assert_eq!(bus.next_copper_wakeup_cck(), Some(0));

    bus.advance_chipset(2);
    assert_eq!(bus.denise.palette[0], 0);

    // BFD set: the Copper ignores the busy blitter. The WAIT pays its
    // WAIT1/WAIT2 tail through hpos 0x22, the already-true comparator is
    // seen at 0x23, the wake-up spends the 0x24 access cycle, and the MOVE
    // write lands at hpos 0x28 (fetch2+6 fetch, +2 write; recorded at its
    // Denise-effective position, 0x2C).
    bus.advance_chipset(6);
    assert_eq!(bus.denise.palette[0], 0x0666);
    assert_eq!(bus.current_render_events()[0].hpos, 0x2C);
    assert!(bus.blitter.busy);
}

#[test]
fn copper_wait_immediate_match_uses_free_cycle_before_next_fetch() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_copper_wait_then_move(&mut bus, cop1, 0x0021, 0xFFFE, 0x0180, 0x0777);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);

    // WAIT fetch parks the Copper already past the target; it pays the
    // WAIT1/WAIT2 tail through hpos 0x24, sees the true comparator at 0x25,
    // wakes on the 0x26 access cycle, and the MOVE write lands at hpos 0x2A.
    bus.advance_chipset(6);
    assert_eq!(bus.denise.palette[0], 0);

    bus.advance_chipset(5);
    assert_eq!(bus.denise.palette[0], 0x0777);
    assert_eq!(bus.current_render_events()[0].hpos, 0x2E);
}

#[test]
fn copper_wait_wakeup_yields_free_cycle_after_late_match() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_copper_wait_then_move(&mut bus, cop1, 0x0025, 0xFFFE, 0x0180, 0x0888);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);

    // The wait matches at hpos 0x24; the Copper yields that free cycle,
    // spends a dummy wake-up cycle, then writes at hpos 0x2A.
    bus.advance_chipset(8);
    assert_eq!(bus.denise.palette[0], 0);

    bus.advance_chipset(3);
    assert_eq!(bus.denise.palette[0], 0x0888);
    assert_eq!(bus.current_render_events()[0].hpos, 0x2E);
}

#[test]
fn copper_line_end_lockout_defers_fetch_to_the_refresh_slot() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let start_vpos = 0x40;
    write_chip_word(&mut bus, cop1, 0x0180);
    write_chip_word(&mut bus, cop1 + 2, 0x0999);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = start_vpos;
    bus.agnus.hpos = bus.copper_bus_lockout_hpos();
    bus.copper.jump(cop1 as u32);

    // $E0 on a PAL short line is the Copper's end-of-line bus lockout: the
    // slot is claimed (nobody else can use it, vAmiga's BLOCKED marker) but
    // no instruction word is fetched.
    bus.advance_chipset(1);
    assert_eq!(bus.copper.pc(), cop1 as u32);
    assert_eq!(bus.denise.palette[0], 0);

    // $E1 is the Copper's idle half; the Copper stays parked on the first
    // word through it.
    bus.advance_chipset(1);
    assert_eq!(bus.copper.pc(), cop1 as u32);
    assert_eq!(bus.denise.palette[0], 0);

    // $E2 is a free access-parity color clock (the line-end refresh access
    // must not steal the Copper's fetch grid; see refresh_slot_active_at),
    // so the first instruction word is fetched before the wrap.
    bus.advance_chipset(1);
    assert_eq!(bus.copper.pc(), cop1 as u32 + 2);
    assert_eq!(bus.agnus.vpos, start_vpos + 1);
    assert_eq!(bus.agnus.hpos, 0);
    assert_eq!(bus.denise.palette[0], 0);

    // Hpos 0x00 after the wrap is the next access-parity clock: the Copper
    // fetches the second word and the MOVE write lands (recorded at its
    // Denise-effective position, 0x04).
    bus.advance_chipset(1);
    assert_eq!(bus.denise.palette[0], 0x0999);
    assert_eq!(bus.current_render_events()[0].vpos, start_vpos + 1);
    assert_eq!(bus.current_render_events()[0].hpos, 0x04);
}

#[test]
fn copper_skip_does_not_skip_wait_instruction() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x0001);
    write_chip_word(&mut bus, cop1 + 2, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 4, 0x5021);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, cop1 + 8, 0x0180);
    write_chip_word(&mut bus, cop1 + 10, 0x0555);
    write_chip_word(&mut bus, cop1 + 12, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 14, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = 0x00;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);
    // The SKIP runs the full hardware sequence: a 4-color-clock fetch plus
    // its bus-free WAITSKIP1/WAITSKIP2 tail on the two following access
    // cycles (next fetch at fetch2+6), then the WAIT spends its own
    // 4-color-clock fetch, so the Copper reaches and parks on the WAIT
    // after 11 color clocks.
    bus.advance_chipset(11);

    assert!(bus.copper.waiting().is_some());
    assert_eq!(bus.denise.palette[0], 0);
}

#[test]
fn copper_skip_over_move_consumes_move_fetch_slots_before_next_instruction() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x0001);
    write_chip_word(&mut bus, cop1 + 2, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 4, 0x0180);
    write_chip_word(&mut bus, cop1 + 6, 0x0111);
    write_chip_word(&mut bus, cop1 + 8, 0x0182);
    write_chip_word(&mut bus, cop1 + 10, 0x0222);
    write_chip_word(&mut bus, cop1 + 12, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 14, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);
    // SKIP fetch is 4 color clocks and is still in its tail cycles here, so
    // neither MOVE has run yet.
    bus.advance_chipset(4);

    assert_eq!(bus.denise.palette[0], 0);
    assert_eq!(bus.denise.palette[1], 0);

    // The SKIP's tail runs through the compare cycle at fetch2+4, the
    // skipped MOVE still spends its 4-color-clock fetch, then the second
    // MOVE spends its own before writing palette[1] at hpos 0x2E.
    bus.advance_chipset(11);

    assert_eq!(bus.denise.palette[0], 0);
    assert_eq!(bus.denise.palette[1], 0x0222);
}

#[test]
fn copper_wait_wakeup_keeps_vp7_loop_switch_on_scanline_boundary() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let comb2 = cop1 + 4 + 42 * 4 + 4 + 4 + 8;
    let mut pc = cop1;

    write_chip_word(&mut bus, pc, 0x0033); // horizontal wait, VP7 low half
    write_chip_word(&mut bus, pc + 2, 0x80FE);
    pc += 4;
    for i in 0..42u16 {
        write_chip_word(&mut bus, pc, 0x0102); // BPLCON1
        write_chip_word(&mut bus, pc + 2, 0x0100 | i);
        pc += 4;
    }
    write_chip_word(&mut bus, pc, 0x7FE1); // skip COPJMP1 at vpos 127, hpos 224
    write_chip_word(&mut bus, pc + 2, 0xFFFF);
    pc += 4;
    write_chip_word(&mut bus, pc, 0x0088); // COPJMP1
    write_chip_word(&mut bus, pc + 2, 0x0000);
    pc += 4;
    write_chip_word(&mut bus, pc, 0x0080); // COP1LCH = comb2
    write_chip_word(&mut bus, pc + 2, ((comb2 >> 16) & 0x001F) as u16);
    pc += 4;
    write_chip_word(&mut bus, pc, 0x0082); // COP1LCL = comb2
    write_chip_word(&mut bus, pc + 2, (comb2 & 0xFFFE) as u16);

    pc = comb2;
    write_chip_word(&mut bus, pc, 0x8033); // horizontal wait, VP7 high half
    write_chip_word(&mut bus, pc + 2, 0x80FE);
    pc += 4;
    for i in 0..42u16 {
        write_chip_word(&mut bus, pc, 0x0102); // BPLCON1
        write_chip_word(&mut bus, pc + 2, 0x0200 | i);
        pc += 4;
    }
    write_chip_word(&mut bus, pc, 0xFFFF);
    write_chip_word(&mut bus, pc + 2, 0xFFFE);

    bus.agnus.cop1lc = cop1 as u32;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.vpos = 126;
    bus.agnus.hpos = 0;
    bus.copper.jump(cop1 as u32);
    bus.advance_chipset(COLORCLOCKS_PER_LINE * 4);

    let bplcon1_writes_on = |vpos| {
        bus.current_render_events()
            .iter()
            .filter(|event| {
                event.source == BeamWriteSource::Copper
                    && event.offset == 0x0102
                    && event.vpos == vpos
            })
            .count()
    };
    assert_eq!(bplcon1_writes_on(126), 42);
    assert_eq!(bplcon1_writes_on(127), 42);
    assert_eq!(bplcon1_writes_on(128), 42);

    let line_128_hpos: Vec<_> = bus
        .current_render_events()
        .iter()
        .filter(|event| {
            event.source == BeamWriteSource::Copper && event.offset == 0x0102 && event.vpos == 128
        })
        .map(|event| event.hpos)
        .collect();
    // Each blast starts fetching at h=$32 (the WAIT's comparator lookahead
    // wakes it at $30), so the first BPLCON1 write lands at $34 and the
    // 42nd at $D8 -- the same positions on every line. The recorded render
    // events sit four colour clocks later, at the writes' Denise-effective
    // positions ($38..$DC).
    assert_eq!(line_128_hpos.first(), Some(&0x38));
    assert_eq!(line_128_hpos.last(), Some(&0xDC));
}

#[test]
fn copper_masked_end_of_list_stops_instead_of_waiting() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 2, 0xFFFC);
    write_chip_word(&mut bus, cop1 + 4, 0x0180);
    write_chip_word(&mut bus, cop1 + 6, 0x0555);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);
    bus.advance_chipset(4);

    assert!(!bus.copper.is_running());
    assert!(bus.copper.waiting().is_none());
    assert_eq!(bus.denise.palette[0], 0);
}

#[test]
fn blitter_completion_deadline_skips_fixed_dma_slots() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00D0;
    bus.agnus.vpos = 0x40; // inside the default vertical display window
    bus.agnus.hpos = 0x03A;
    bus.blitter.bltcon0 = 0x09F0; // A -> D copy: every A/D slot is a bus access
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    write_chip_word(&mut bus, 0x10, 0x1234);
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);

    assert_eq!(bus.blitter.scheduled_slots_remaining(), Some(6));
    // Two internal startup cycles elapse at 0x3A-0x3B regardless of DMA,
    // the A fetch lands at 0x3C, then the idle D pipeline bubble must skip the
    // plane-1 bitplane fetch slot at 0x3F (idle phases stall through fixed
    // DMA); the internal E cycle runs at 0x3E and the final F write is
    // delayed from 0x3F to 0x40: 7 color clocks in all.
    assert_eq!(bus.next_blitter_completion_cck(), Some(7));

    // After five clocks the final F write is pending and the bitplane fetch
    // owns its fixed slot.
    bus.advance_chipset(5);
    assert!(bus.blitter.busy);
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);

    bus.advance_chipset(1);
    assert!(bus.blitter.busy);
    bus.advance_chipset(1);
    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0x12, 0x34]);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), None);
}

#[test]
fn blitter_completion_deadline_accounts_for_copper_dma_slots() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x0180);
    write_chip_word(&mut bus, cop1 + 2, 0x0123);
    write_chip_word(&mut bus, cop1 + 4, 0x0182);
    write_chip_word(&mut bus, cop1 + 6, 0x0456);
    write_chip_word(&mut bus, cop1 + 8, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 10, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);
    bus.blitter.bltcon0 = 0x09F0; // A -> D copy: every A/D slot is a bus access
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    write_chip_word(&mut bus, 0x10, 0x1234);
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);

    assert_eq!(bus.blitter.scheduled_slots_remaining(), Some(6));
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Copper);
    // Two internal startup cycles pass under the Copper's fetches at
    // 0x20-0x21, the A access takes the Copper's idle half at 0x23, the
    // idle D bubble and E pass under later fetches; the final F write is
    // blocked by Copper ownership: 8 color clocks in all.
    assert_eq!(bus.next_blitter_completion_cck(), Some(8));

    bus.advance_chipset(6);
    assert!(bus.blitter.busy);
    assert_eq!(bus.next_blitter_completion_cck(), Some(2));

    bus.advance_chipset(1);
    // One color clock before the deadline, the terminal D write is pending
    // and the interrupt remains clear.
    assert!(bus.blitter.busy);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    bus.advance_chipset(1);
    assert!(!bus.blitter.busy);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), Some(1));
    bus.advance_chipset(1);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), None);
}

#[test]
fn copper_move_writes_visible_registers_on_second_dma_slot() {
    let mut bus = empty_bus();
    run_copper_moves_at(
        &mut bus,
        0x0100,
        RENDER_VISIBLE_START_VPOS,
        RENDER_COPPER_WAIT_HPOS_FB0,
        &[(0x0182, 0x00F0), (0x0092, 0x0040), (0x0100, 0x1200)],
    );

    let events = bus.current_render_events();
    assert_eq!(events.len(), 3);
    assert_eq!(
        events
            .iter()
            .map(|event| (event.offset, event.value, event.hpos, event.source))
            .collect::<Vec<_>>(),
        vec![
            // Writes land at +2/+6/+10 on the second-word fetches; the
            // recorded render events sit at the writes' Denise-effective
            // positions (+4).
            (
                0x0182,
                0x00F0,
                RENDER_COPPER_WAIT_HPOS_FB0 + 6,
                BeamWriteSource::Copper
            ),
            (
                0x0092,
                0x0040,
                RENDER_COPPER_WAIT_HPOS_FB0 + 10,
                BeamWriteSource::Copper
            ),
            (
                0x0100,
                0x1200,
                RENDER_COPPER_WAIT_HPOS_FB0 + 14,
                BeamWriteSource::Copper
            ),
        ]
    );
    assert_eq!(bus.denise.palette[1], 0x00F0);
    assert_eq!(bus.denise.ddfstrt, 0x0040);
    assert_eq!(bus.denise.bplcon0, 0x1200);
}

#[test]
fn copper_move_palette_write_affects_pixels_after_second_dma_slot() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.agnus.dmacon = DMACON_DMAEN;
    run_copper_moves_at(
        &mut bus,
        0x0100,
        RENDER_VISIBLE_START_VPOS,
        RENDER_COPPER_WAIT_HPOS_FB0 + 30,
        &[(0x0182, 0x00F0)],
    );

    let event_hpos = bus.current_render_events()[0].hpos;
    // MOVE write lands on its second-word fetch, two color clocks into the
    // 4-color-clock cadence from the start hpos (+30); the recorded event
    // sits at its Denise-effective position (+4).
    assert_eq!(event_hpos, RENDER_COPPER_WAIT_HPOS_FB0 + 36);
    let words_per_row = bitplane_words_per_row(
        bus.agnus.revision(),
        bus.denise.bplcon0,
        bus.agnus.fmode(),
        bus.denise.ddfstrt,
        bus.denise.ddfstop,
        bus.harddis_active(),
    );
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            Vec::new(),
            Vec::new(),
        ],
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    let event_x = render_color_write_x(event_hpos);
    assert!(event_x > STANDARD_VISIBLE_X0);
    assert_eq!(fb[event_x - 1], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[event_x], rgb12_to_rgba8(0x00F0));
}

#[test]
fn copper_write_restrictions_require_copcon_for_blitter_registers() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x0040);
    write_chip_word(&mut bus, cop1 + 2, 0x1234);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(4);
    assert_eq!(bus.blitter.bltcon0, 0);

    assert!(!bus.custom_write(0x02E, 2, 0x0002));
    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(4);
    assert_eq!(bus.blitter.bltcon0, 0x1234);
}

#[test]
fn copper_forbidden_move_ranges_match_copcon_cdang_on_ocs_and_ecs() {
    let cases_by_revision = [
        (
            AgnusRevision::Ocs,
            [
                (0x000, false, false),
                (0x000, true, false),
                (0x03E, true, false),
                (0x040, false, false),
                (0x040, true, true),
                (0x07E, false, false),
                (0x07E, true, true),
                (0x080, false, true),
                (0x180, false, true),
            ],
        ),
        (
            AgnusRevision::Ecs8372Rev4,
            [
                (0x000, false, false),
                (0x000, true, true),
                (0x03E, true, true),
                (0x040, false, false),
                (0x040, true, true),
                (0x07E, false, false),
                (0x07E, true, true),
                (0x080, false, true),
                (0x180, false, true),
            ],
        ),
    ];

    for (revision, cases) in cases_by_revision {
        for (register, cdang, should_continue) in cases {
            let bus = run_copper_guarded_move(revision, register, cdang);
            assert_eq!(
                bus.denise.palette[1] == 0x0ABC,
                should_continue,
                "revision={revision:?} register={register:#05X} cdang={cdang}"
            );
        }
    }
}

#[test]
fn ecs_copper_can_clear_copcon_then_loses_lower_register_access() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x002E);
    write_chip_word(&mut bus, cop1 + 2, 0x0000);
    write_chip_word(&mut bus, cop1 + 4, 0x0040);
    write_chip_word(&mut bus, cop1 + 6, 0x1234);
    write_chip_word(&mut bus, cop1 + 8, 0x0182);
    write_chip_word(&mut bus, cop1 + 10, 0x0ABC);
    write_chip_word(&mut bus, cop1 + 12, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 14, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x02E, 2, 0x0002));
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(8);

    assert_eq!(bus.agnus.copcon, 0);
    assert_eq!(bus.blitter.bltcon0, 0);
    assert_eq!(bus.denise.palette[1], 0);
}

#[test]
fn copper_halts_on_forbidden_register_move_until_next_strobe() {
    let mut bus = empty_bus();
    let illegal = 0x0100usize;
    let legal = 0x0200usize;
    write_chip_word(&mut bus, illegal, 0x0000);
    write_chip_word(&mut bus, illegal + 2, 0x0000);
    write_chip_word(&mut bus, illegal + 4, 0x0180);
    write_chip_word(&mut bus, illegal + 6, 0x0555);
    write_chip_word(&mut bus, legal, 0x0180);
    write_chip_word(&mut bus, legal + 2, 0x0666);
    write_chip_word(&mut bus, legal + 4, 0xFFFF);
    write_chip_word(&mut bus, legal + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, illegal as u64));
    assert!(!bus.custom_write(0x084, 2, 0x0000));
    assert!(!bus.custom_write(0x086, 2, legal as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);

    bus.advance_chipset(8);
    assert_eq!(bus.denise.palette[0], 0);
    assert!(!bus.copper.is_running());

    cpu_copjmp_strobe(&mut bus, 0x08A);
    bus.advance_chipset(4);
    assert_eq!(bus.denise.palette[0], 0x0666);
}

#[test]
fn forbidden_copper_move_recovers_at_start_of_frame_from_cop1lc() {
    let mut bus = empty_bus();
    let illegal = 0x0100usize;
    let legal = 0x0200usize;
    write_chip_word(&mut bus, illegal, 0x0000);
    write_chip_word(&mut bus, illegal + 2, 0x0000);
    write_chip_word(&mut bus, illegal + 4, 0x0180);
    write_chip_word(&mut bus, illegal + 6, 0x0555);
    write_chip_word(&mut bus, legal, 0x0180);
    write_chip_word(&mut bus, legal + 2, 0x0666);
    write_chip_word(&mut bus, legal + 4, 0xFFFF);
    write_chip_word(&mut bus, legal + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, legal as u64));
    assert!(!bus.custom_write(0x084, 2, 0x0000));
    assert!(!bus.custom_write(0x086, 2, illegal as u64));
    cpu_copjmp_strobe(&mut bus, 0x08A);
    bus.advance_chipset(8);

    assert_eq!(bus.denise.palette[0], 0);
    assert!(!bus.copper.is_running());

    bus.agnus.vpos = crate::chipset::agnus::PAL_LINES - 1;
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 1;
    bus.advance_chipset(7);
    // Restart is immediate at the top of the frame, recovering from the
    // forbidden MOVE via the live COP1LC.
    assert_eq!(bus.pending_copper_frame_start, None);
    // From hpos 0 the restarted Copper spends its initial idle half, then its
    // MOVE fetches on the next two even (access-parity) color clocks: write
    // at hpos 0x0C.
    bus.advance_chipset(7);

    assert_eq!(bus.denise.palette[0], 0x0666);
}

#[test]
fn copper_move_updates_cop1lc_location_register() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x0080);
    write_chip_word(&mut bus, cop1 + 2, 0x0003);
    write_chip_word(&mut bus, cop1 + 4, 0x0082);
    write_chip_word(&mut bus, cop1 + 6, 0x0200);
    write_chip_word(&mut bus, cop1 + 8, 0x0180);
    write_chip_word(&mut bus, cop1 + 10, 0x0555);
    write_chip_word(&mut bus, cop1 + 12, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 14, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(12);

    assert_eq!(bus.agnus.cop1lc, 0x030200);
    assert_eq!(bus.denise.palette[0], 0x0555);
}

#[test]
fn copper_cannot_set_copcon_itself() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x002E);
    write_chip_word(&mut bus, cop1 + 2, 0x0002);
    write_chip_word(&mut bus, cop1 + 4, 0x0040);
    write_chip_word(&mut bus, cop1 + 6, 0x4321);
    write_chip_word(&mut bus, cop1 + 8, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 10, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(8);

    assert_eq!(bus.agnus.copcon, 0);
    assert_eq!(bus.blitter.bltcon0, 0);
}

/// Strobe COPJMP1/COPJMP2 from the CPU so that the Copper's first fetch
/// from the new list is due at the current beam position. After a CPU
/// strobe the Copper spends one access-parity cycle requesting the bus
/// (see `Copper::cpu_strobe`), so the strobe is issued two colour clocks
/// earlier and the request cycle is run off here. Tests about what a list
/// does, rather than about the strobe's own latency, start their lists
/// with this. At the very start of a line there is no earlier colour clock
/// to issue the strobe from, so the request cycle is left to run in line.
fn cpu_copjmp_strobe(bus: &mut Bus, register: u64) {
    if bus.agnus.hpos < 2 {
        assert!(!bus.custom_write(register, 2, 0xFFFF));
        return;
    }
    bus.agnus.hpos -= 2;
    assert!(!bus.custom_write(register, 2, 0xFFFF));
    bus.advance_chipset(2);
}

#[test]
fn cpu_copjmp1_strobe_spends_a_request_cycle_before_the_first_fetch() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    write_chip_word(&mut bus, cop1, 0x0180);
    write_chip_word(&mut bus, cop1 + 2, 0x0123);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    assert!(!bus.custom_write(0x088, 2, 0x0000));

    // Bus request at 0x20 (no memory cycle), idle half at 0x21, first-word
    // fetch at 0x22, idle half at 0x23.
    bus.advance_chipset(1);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);
    bus.advance_chipset(3);
    assert_eq!(bus.denise.palette[0], 0);
    assert!(bus.current_render_events().is_empty());

    // Second-word fetch and write at 0x24 (recorded at its
    // Denise-effective position, 0x28).
    bus.advance_chipset(1);
    assert_eq!(bus.denise.palette[0], 0x0123);
    let event = &bus.current_render_events()[0];
    assert_eq!(event.hpos, 0x28);
    assert_eq!(event.source, super::BeamWriteSource::Copper);
}

#[test]
fn double_copjmp1_strobe_restarts_a_list_that_rewrites_cop1lc() {
    // CLR.W COPJMP1 strobes twice, on its read cycle and on its write
    // cycle four colour clocks later. A list that begins by rewriting
    // COP1LC must not have that MOVE take effect between the two: the
    // second strobe would then jump to the half-written address ($10100
    // here, the new high word with the old low word) instead of
    // restarting the list.
    let list = 0x0100usize;
    let next = 0x0001_0300usize;
    let half_written = 0x0001_0100usize;
    for first_strobe_hpos in [0x20, 0x21] {
        let mut bus = empty_bus();
        write_chip_word(&mut bus, list, 0x0080); // COP1LCH = $0001
        write_chip_word(&mut bus, list + 2, 0x0001);
        write_chip_word(&mut bus, list + 4, 0x0082); // COP1LCL = $0300
        write_chip_word(&mut bus, list + 6, 0x0300);
        write_chip_word(&mut bus, list + 8, 0x0180); // COLOR00: the list ran
        write_chip_word(&mut bus, list + 10, 0x00F0);
        write_chip_word(&mut bus, list + 12, 0xFFFF);
        write_chip_word(&mut bus, list + 14, 0xFFFE);
        write_chip_word(&mut bus, half_written, 0x0180); // must never run
        write_chip_word(&mut bus, half_written + 2, 0x0F00);
        write_chip_word(&mut bus, half_written + 4, 0xFFFF);
        write_chip_word(&mut bus, half_written + 6, 0xFFFE);

        bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
        bus.agnus.hpos = first_strobe_hpos;
        assert!(!bus.custom_write(0x080, 2, 0x0000));
        assert!(!bus.custom_write(0x082, 2, list as u64));
        let _ = bus.read_custom_word(0x088); // the read cycle
        bus.advance_chipset(4);
        assert_eq!(
            bus.agnus.cop1lc, list as u32,
            "hpos {first_strobe_hpos:#x}: no MOVE has landed before the second strobe"
        );
        assert!(!bus.custom_write(0x088, 2, 0x0000)); // the write cycle
        bus.advance_chipset(24);

        assert_eq!(
            bus.denise.palette[0], 0x00F0,
            "hpos {first_strobe_hpos:#x}: the list was restarted"
        );
        assert_eq!(bus.agnus.cop1lc, next as u32);
    }
}

#[test]
fn copper_move_to_copjmp2_loads_second_list() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let cop2 = 0x0200usize;
    write_chip_word(&mut bus, cop1, 0x008A);
    write_chip_word(&mut bus, cop1 + 2, 0x0000);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, cop2, 0x0180);
    write_chip_word(&mut bus, cop2 + 2, 0x0456);
    write_chip_word(&mut bus, cop2 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop2 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    assert!(!bus.custom_write(0x084, 2, 0x0000));
    assert!(!bus.custom_write(0x086, 2, cop2 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    // COPJMP2 MOVE fetch (4 cck), the strobe's two tail cycles
    // (COP_JMP1/COP_JMP2, reloading the program counter), then the cop2
    // MOVE fetch: write at hpos 0x2A.
    bus.advance_chipset(11);

    assert_eq!(bus.denise.palette[0], 0x0456);
    assert_eq!(
        bus.frame_render_events()[0].source,
        super::BeamWriteSource::Copper
    );
}

#[test]
fn copper_copjmp2_strobe_waits_for_target_instruction_dma_slots() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let cop2 = 0x0200usize;
    write_chip_word(&mut bus, cop1, 0x008A);
    write_chip_word(&mut bus, cop1 + 2, 0x0000);
    write_chip_word(&mut bus, cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 6, 0xFFFE);
    write_chip_word(&mut bus, cop2, 0x0180);
    write_chip_word(&mut bus, cop2 + 2, 0x0456);
    write_chip_word(&mut bus, cop2 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop2 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    assert!(!bus.custom_write(0x084, 2, 0x0000));
    assert!(!bus.custom_write(0x086, 2, cop2 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);

    bus.advance_chipset(2);
    assert_eq!(bus.denise.palette[0], 0);
    assert!(bus.current_render_events().is_empty());

    bus.advance_chipset(1);
    assert_eq!(bus.denise.palette[0], 0);
    assert!(bus.current_render_events().is_empty());

    // COPJMP2 strobe completes at 0x22, spends its two tail cycles
    // (COP_JMP1 0x24, COP_JMP2 0x26 reloading the program counter), then
    // the cop2 MOVE fetch writes at hpos 0x2A (recorded at its
    // Denise-effective position, 0x2E).
    bus.advance_chipset(8);
    assert_eq!(bus.denise.palette[0], 0x0456);
    let event = &bus.current_render_events()[0];
    assert_eq!(event.hpos, 0x2E);
    assert_eq!(event.source, super::BeamWriteSource::Copper);
}

#[test]
fn copper_can_program_cop2lc_before_copjmp2_loop_branch() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let stale_cop2 = 0x0200usize;
    let programmed_cop2 = 0x0300usize;
    write_chip_word(&mut bus, cop1, 0x0084);
    write_chip_word(&mut bus, cop1 + 2, 0x0000);
    write_chip_word(&mut bus, cop1 + 4, 0x0086);
    write_chip_word(&mut bus, cop1 + 6, programmed_cop2 as u16);
    write_chip_word(&mut bus, cop1 + 8, 0x008A);
    write_chip_word(&mut bus, cop1 + 10, 0x0000);
    write_chip_word(&mut bus, cop1 + 12, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 14, 0xFFFE);
    write_chip_word(&mut bus, stale_cop2, 0x0180);
    write_chip_word(&mut bus, stale_cop2 + 2, 0x0111);
    write_chip_word(&mut bus, programmed_cop2, 0x0180);
    write_chip_word(&mut bus, programmed_cop2 + 2, 0x0789);
    write_chip_word(&mut bus, programmed_cop2 + 4, 0xFFFF);
    write_chip_word(&mut bus, programmed_cop2 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    assert!(!bus.custom_write(0x084, 2, 0x0000));
    assert!(!bus.custom_write(0x086, 2, stale_cop2 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    // Three programming MOVEs, the strobe's two tail cycles
    // (COP_JMP1/COP_JMP2), then the jumped-to MOVE: the final write lands
    // at hpos 0x32.
    bus.advance_chipset(19);

    assert_eq!(bus.agnus.cop2lc, programmed_cop2 as u32);
    assert_eq!(bus.denise.palette[0], 0x0789);
}

#[test]
fn copper_can_program_cop1lc_before_copjmp1_loop_branch() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let programmed_cop1 = 0x0300usize;
    write_chip_word(&mut bus, cop1, 0x0080);
    write_chip_word(&mut bus, cop1 + 2, 0x0000);
    write_chip_word(&mut bus, cop1 + 4, 0x0082);
    write_chip_word(&mut bus, cop1 + 6, programmed_cop1 as u16);
    write_chip_word(&mut bus, cop1 + 8, 0x0088);
    write_chip_word(&mut bus, cop1 + 10, 0x0000);
    write_chip_word(&mut bus, cop1 + 12, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 14, 0xFFFE);
    write_chip_word(&mut bus, programmed_cop1, 0x0180);
    write_chip_word(&mut bus, programmed_cop1 + 2, 0x0789);
    write_chip_word(&mut bus, programmed_cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, programmed_cop1 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    // Two programming MOVEs and the COPJMP1 MOVE, the strobe's two tail
    // cycles (COP_JMP1/COP_JMP2), then the jumped-to MOVE: the final write
    // lands at hpos 0x32.
    bus.advance_chipset(19);

    assert_eq!(bus.agnus.cop1lc, programmed_cop1 as u32);
    assert_eq!(bus.denise.palette[0], 0x0789);
}

#[test]
fn copper_programmed_cop1lc_sets_automatic_frame_restart() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let programmed_cop1 = 0x0300usize;
    write_chip_word(&mut bus, cop1, 0x0080);
    write_chip_word(&mut bus, cop1 + 2, 0x0000);
    write_chip_word(&mut bus, cop1 + 4, 0x0082);
    write_chip_word(&mut bus, cop1 + 6, programmed_cop1 as u16);
    write_chip_word(&mut bus, cop1 + 8, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 10, 0xFFFE);
    write_chip_word(&mut bus, programmed_cop1, 0x0180);
    write_chip_word(&mut bus, programmed_cop1 + 2, 0x0789);
    write_chip_word(&mut bus, programmed_cop1 + 4, 0xFFFF);
    write_chip_word(&mut bus, programmed_cop1 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    bus.advance_chipset(8);

    assert_eq!(bus.agnus.cop1lc, programmed_cop1 as u32);

    bus.agnus.vpos = crate::chipset::agnus::PAL_LINES - 1;
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 1;
    bus.advance_chipset(7);

    // Restart is immediate at the top of the frame, picking up the
    // copper-programmed COP1LC straight away.
    assert_eq!(bus.pending_copper_frame_start, None);
    bus.advance_chipset(10);
    assert_eq!(bus.denise.palette[0], 0x0789);
}

#[test]
fn automatic_vblank_reload_restarts_cop1_after_copjmp2_branch() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    let cop2 = 0x0200usize;
    write_chip_word(&mut bus, cop1, 0x0180);
    write_chip_word(&mut bus, cop1 + 2, 0x0111);
    write_chip_word(&mut bus, cop1 + 4, 0x008A);
    write_chip_word(&mut bus, cop1 + 6, 0x0000);
    write_chip_word(&mut bus, cop1 + 8, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 10, 0xFFFE);
    write_chip_word(&mut bus, cop2, 0x0180);
    write_chip_word(&mut bus, cop2 + 2, 0x0222);
    write_chip_word(&mut bus, cop2 + 4, 0xFFFF);
    write_chip_word(&mut bus, cop2 + 6, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x080, 2, 0x0000));
    assert!(!bus.custom_write(0x082, 2, cop1 as u64));
    assert!(!bus.custom_write(0x084, 2, 0x0000));
    assert!(!bus.custom_write(0x086, 2, cop2 as u64));
    cpu_copjmp_strobe(&mut bus, 0x088);
    // MOVE 0x0111 writes at 0x22; the COPJMP2 MOVE, its two strobe tail
    // cycles (COP_JMP1/COP_JMP2), then the cop2 MOVE follow, writing 0x0222
    // at hpos 0x2E. Recorded render events sit at the writes'
    // Denise-effective positions (+4).
    bus.advance_chipset(15);

    assert_eq!(bus.denise.palette[0], 0x0222);
    assert_eq!(bus.current_render_events()[0].hpos, 0x26);
    assert_eq!(bus.current_render_events()[1].hpos, 0x32);

    bus.agnus.vpos = crate::chipset::agnus::PAL_LINES - 1;
    bus.agnus.hpos = COLORCLOCKS_PER_LINE - 1;
    bus.advance_chipset(5);

    // Restart is immediate at the top of the frame (vpos 0), not delayed to
    // the end of vblank: the live COP1LC reload happens as the beam wraps.
    assert_eq!(bus.pending_copper_frame_start, None);
    assert_eq!(bus.denise.palette[0], 0x0222);

    let event_count = bus.current_render_events().len();

    // The vertical-blank strobe wakes the Copper at COPPER_FRAME_START_HPOS
    // (vAmiga-trace calibrated), so the restarted MOVE fetches on the first
    // free access-parity color clocks from there and the write lands at
    // hpos 0x04 (recorded at its Denise-effective position, 0x08).
    bus.advance_chipset(6);
    assert_eq!(bus.denise.palette[0], 0x0111);
    let event = &bus.current_render_events()[event_count];
    assert_eq!(event.vpos, 0);
    assert_eq!(event.hpos, 0x08);
    assert_eq!(event.source, super::BeamWriteSource::Copper);
}

#[test]
fn cpu_palette_writes_route_aga_banked_entries_by_bplcon3() {
    // Lisa decodes every COLORxx write against the BPLCON3 latch standing at
    // the write: BANK (bits 15-13) selects the 32-entry block and LOCT
    // (bit 9) the nibble half. An 8-bank CPU palette upload (Bubble and
    // Squeak's level fade) must not collapse onto entries 0..31, or the next
    // frame, which opens with this palette, shows every other bank black.
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);

    // Bank 0 high nibbles, then low nibbles via LOCT.
    assert!(!bus.custom_write(0x106, 2, 0x0000));
    assert!(!bus.custom_write(0x182, 2, 0x0123));
    assert!(!bus.custom_write(0x106, 2, 0x0200));
    assert!(!bus.custom_write(0x182, 2, 0x0456));
    // Bank 1 (BPLCON3 BANK=001): must land on entry 33, not entry 1.
    assert!(!bus.custom_write(0x106, 2, 0x2000));
    assert!(!bus.custom_write(0x182, 2, 0x0789));

    assert_eq!(bus.denise.palette[1], 0x0123, "bank 0 high word");
    assert_eq!(
        bus.denise.palette.rgb24(1),
        0x14_25_36,
        "bank 0 24-bit colour from high+low nibble writes"
    );
    assert_eq!(bus.denise.palette[33], 0x0789, "bank 1 entry");

    bus.begin_new_beam_frame();
    let base = bus.current_render_base();
    assert_eq!(base.palette.rgb24(1), 0x14_25_36);
    assert_eq!(base.palette[33], 0x0789);
}

#[test]
fn cpu_palette_render_event_uses_actual_write_beam() {
    let mut bus = empty_bus();

    // A palette write inside a Copper interrupt handler is an ordinary CPU
    // write: the render event records it at the write's chip-bus slot plus
    // the Denise write-effect delay (record_render_write), whatever
    // interrupt the CPU happens to be serving.
    bus.agnus.vpos = 0xD4;
    bus.delivered_irq_pending = INT_COPER;
    assert!(!bus.custom_write(0x09C, 2, INT_COPER as u64));
    bus.agnus.vpos = 0xFA;
    bus.agnus.hpos = 0x40;
    assert!(!bus.custom_write(0x180, 2, 0x0222));

    let render_event = bus.frame_render_events().last().unwrap();
    assert_eq!(render_event.vpos, 0xFA);
    assert_eq!(render_event.hpos, 0x44);
    assert_eq!(render_event.source, BeamWriteSource::Cpu);
}

#[test]
fn saved_cpu_copper_irq_render_writes_load_as_cpu_writes() {
    // States saved by 1.3 and earlier tag some CPU palette writes in the
    // render journal `CpuCopperIrq`. The tag is gone, but those states must
    // still load, with the writes as the CPU writes they were.
    use crate::savestate::chunk::{decode, encode};

    // The state dialect stores a unit variant as its name.
    let mut copper = Vec::new();
    encode(&BeamWriteSource::Copper, &mut copper).unwrap();
    let mut copper_name = Vec::new();
    encode("Copper", &mut copper_name).unwrap();
    assert_eq!(copper, copper_name);

    let mut retired = Vec::new();
    encode("CpuCopperIrq", &mut retired).unwrap();
    assert_eq!(
        decode::<BeamWriteSource>(&retired).unwrap(),
        BeamWriteSource::Cpu
    );
}

#[test]
fn palette_written_in_a_copper_interrupt_is_not_replayed_into_later_frames() {
    // Denise holds one colour table; a COLORxx write lasts until the next
    // write to that entry, in any frame. A palette a program loads once
    // just after a Copper interrupt near the display bottom (Planet
    // Rocklobster's spacecut part setting up its colours) must not come
    // back in later frames: once a top-of-frame write has replaced it, a
    // frame with no palette writes of its own shows the replacement on
    // every line. Issue #1039: such a frame was split at the old
    // interrupt's line.
    let mut bus = empty_bus();

    // Frame 1: the handler acknowledges COPER at the bottom of the display
    // and the CPU then loads all sixteen colours.
    bus.agnus.vpos = 0xD4;
    bus.agnus.hpos = 0x10;
    bus.delivered_irq_pending = INT_COPER;
    assert!(!bus.custom_write(0x09C, 2, INT_COPER as u64));
    for idx in 0..16u64 {
        let colour = if idx == 0 { 0x0F00 } else { 0x0100 + idx };
        assert!(!bus.custom_write(0x180 + idx * 2, 2, colour));
    }
    bus.begin_new_beam_frame();

    // Frame 2: COLOR00 is rewritten in the vertical blank.
    bus.agnus.vpos = 5;
    bus.agnus.hpos = 0x10;
    assert!(!bus.custom_write(0x180, 2, 0x000F));
    bus.begin_new_beam_frame();

    // Frame 3: no palette writes at all.
    bus.begin_new_beam_frame();
    assert!(bus
        .frame_render_events()
        .iter()
        .all(|event| !matches!(event.offset & 0x01FE, 0x180..=0x1BE)));

    let mut fb = vec![0u32; FB_PIXELS];
    bitplane::render_from_input(&bitplane::RenderInput::from_bus(&bus), &mut fb);

    // Reference: a machine whose COLOR00 was only ever frame 2's value.
    let mut reference = empty_bus();
    assert!(!reference.custom_write(0x180, 2, 0x000F));
    reference.begin_new_beam_frame();
    reference.begin_new_beam_frame();
    let mut expected = vec![0u32; FB_PIXELS];
    bitplane::render_from_input(&bitplane::RenderInput::from_bus(&reference), &mut expected);
    assert!(
        expected.iter().all(|&px| px == expected[0]),
        "the reference frame is one colour"
    );
    assert!(
        fb == expected,
        "frame 3 must show frame 2's COLOR00 on every line"
    );
}

#[test]
fn cpu_palette_write_landing_past_the_field_end_shows_from_the_next_field() {
    // A COLORxx write reaches Denise's palette output four colour clocks
    // after the chip-bus slot that carried it. A CPU write granted three
    // slots before the field ends is applied while the beam is still in
    // that field, but it takes effect on the next field's first line: the
    // ending field keeps the colour it had, and the next field opens with
    // the new one.
    fn solid(colour: u64) -> Vec<u32> {
        let mut reference = empty_bus();
        assert!(!reference.custom_write(0x180, 2, colour));
        reference.begin_new_beam_frame();
        reference.begin_new_beam_frame();
        let mut fb = vec![0u32; FB_PIXELS];
        bitplane::render_from_input(&bitplane::RenderInput::from_bus(&reference), &mut fb);
        assert!(fb.iter().all(|&px| px == fb[0]), "reference is one colour");
        fb
    }
    let (green, blue) = (0x00F0, 0x000F);
    let mut bus = empty_bus();
    assert!(!bus.custom_write(0x180, 2, 0x0F00));
    bus.begin_new_beam_frame();

    // Field 1: green in the vertical blank, blue from the field's last
    // slots, the write applied after the bus cycle's tail.
    bus.agnus.vpos = 5;
    bus.agnus.hpos = 0x10;
    assert!(!bus.custom_write(0x180, 2, green));
    let last_line = bus.agnus.current_frame_lines() - 1;
    bus.agnus.vpos = last_line;
    let line_cck = bus.agnus.current_line_cck();
    bus.cpu_custom_access_slot = Some((last_line, line_cck - 3));
    bus.agnus.hpos = line_cck - 1;
    assert!(!bus.custom_write(0x180, 2, blue));
    bus.cpu_custom_access_slot = None;
    bus.begin_new_beam_frame();

    let mut field1 = vec![0u32; FB_PIXELS];
    bitplane::render_from_input(&bitplane::RenderInput::from_bus(&bus), &mut field1);
    assert!(
        field1 == solid(green),
        "the field that carried the write shows the colour it had"
    );
    let opening = bus
        .current_frame_render_events
        .first()
        .expect("the held write opens the next field's journal");
    assert_eq!(
        (opening.vpos, opening.hpos, opening.value),
        (0, 1, blue as u16)
    );

    // Field 2 writes no colours of its own.
    bus.begin_new_beam_frame();
    let mut field2 = vec![0u32; FB_PIXELS];
    bitplane::render_from_input(&bitplane::RenderInput::from_bus(&bus), &mut field2);
    assert!(
        field2 == solid(blue),
        "the next field opens with the new colour"
    );
}

#[test]
fn frame_chip_ram_uses_completed_frame_display_start_snapshot() {
    let mut bus = empty_bus();

    bus.mem.chip_ram[0] = 0x12;
    bus.begin_new_beam_frame();
    bus.mem.chip_ram[0] = 0x34;
    bus.capture_current_frame_display_start();
    bus.mem.chip_ram[0] = 0x56;
    bus.begin_new_beam_frame();
    bus.mem.chip_ram[0] = 0x78;

    assert_eq!(bus.frame_chip_ram()[0], 0x34);
}

#[test]
fn bitplane_dma_capture_samples_words_at_fetch_time() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3E;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    bus.advance_chipset(2);
    write_chip_word(&mut bus, 0x0100, 0xAAAA);
    write_chip_word(&mut bus, 0x0102, 0xBBBB);
    bus.advance_chipset(8);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.planes[0], vec![0x1111, 0xBBBB]);
    assert_eq!(bus.display_dma_bplpt[0], 0x0104);
}

#[test]
fn bitplane_dma_capture_clips_ddfstart_to_hard_fetch_window() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x16;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0010;
    bus.denise.ddfstop = 0x0018;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    bus.advance_chipset(10);

    // Flop model: the DDFSTRT comparator at $10 fires while the hardware
    // start window (SHW, $18) is still down, so OCS never starts a run;
    // the old value-window model clamped the start to $18 and fetched.
    assert!(bus.frame_captured_bitplane_rows()[0].is_none());
    assert_eq!(bus.display_dma_bplpt[0], 0x0100);
}

#[test]
fn ocs_bitplane_dma_capture_extends_equal_ddf_window_to_hard_stop() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3E;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    for word in 0..21 {
        write_chip_word(&mut bus, 0x0100 + word * 2, 0x8000 | word as u16);
    }

    bus.advance_chipset(0x00E0 - 0x003E);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 21);
    assert_eq!(row.planes[0].len(), 21);
    assert_eq!(row.planes[0][0], 0x8000);
    assert_eq!(row.planes[0][20], 0x8014);
    assert_eq!(bus.display_dma_bplpt[0], 0x012A);
}

#[test]
fn bplxptl_half_write_merges_into_dma_advanced_live_pointer() {
    // BPLxPT is one live counter in Agnus: fetches and the end-of-line
    // modulo advance it with carry across the 16-bit register boundary,
    // and a BPLxPTL write replaces only the low half of that advanced
    // value. Software leans on this to flip 8-bitplane double buffers
    // with half the Copper writes: the modulo is sized so the carry
    // lands the high half on the next buffer, then only PTL is rewritten.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    // Set up before the 0x3E pointer-update conflict window.
    bus.agnus.hpos = 0x3D;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    assert!(!bus.custom_write(0x0E0, 2, 0x0001)); // BPL1PTH
    assert!(!bus.custom_write(0x0E2, 2, 0xFFF8)); // BPL1PTL
    assert!(!bus.custom_write(0x108, 2, 0x0010)); // BPL1MOD

    // Two lores words fetched (0x1FFF8 -> 0x1FFFC), then the line-end
    // modulo add carries into the high word: 0x1FFFC + 0x10 = 0x2000C.
    bus.advance_chipset(11);
    assert_eq!(bus.display_dma_bplpt[0], 0x0002_000C);

    // A PTL-only rewrite keeps the DMA-advanced high half, not the high
    // half of the last register write.
    assert!(!bus.custom_write(0x0E2, 2, 0x0100));
    assert_eq!(bus.display_dma_bplpt[0], 0x0002_0100);
    assert_eq!(bus.denise.bplpt[0], 0x0002_0100);
}

#[test]
fn bitplane_pointers_carry_across_vertical_blank_without_reload() {
    // Real Agnus never reloads BPLxPT at the top of a field: the counter
    // keeps its end-of-frame value until software rewrites it. Snapping
    // back to the last-written latch would break PTL-only buffer flips.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    // Set up before the 0x3E pointer-update conflict window.
    bus.agnus.hpos = 0x3D;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    assert!(!bus.custom_write(0x0E0, 2, 0x0000));
    assert!(!bus.custom_write(0x0E2, 2, 0x0100));

    bus.advance_chipset(11);
    assert_eq!(bus.display_dma_bplpt[0], 0x0104);

    // Stop bitplane DMA and run past the next vertical blank; the live
    // pointer must survive the frame boundary untouched.
    bus.agnus.dmacon = DMACON_DMAEN;
    bus.advance_chipset(80_000);
    assert_eq!(bus.display_dma_bplpt[0], 0x0104);
}

#[test]
fn aga_lores_eight_plane_dma_capture_fetches_all_eight_streams() {
    // FMODE=0 lo-res with BPLCON0 BPU3 set: Alice schedules all eight
    // plane streams inside the eight-colour-clock fetch unit (plane 8 in
    // the slot OCS/ECS leaves free at unit offset 0, plane 7 at offset 4),
    // so every plane's words reach Denise. A screen whose colours come
    // from the upper half of the 256-entry palette needs plane 8's bit.
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x30;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x0210; // BPU3 | COLOR: eight lo-res bitplanes
    for plane in 0..8 {
        let ptr = 0x0200 + plane as u32 * 0x0100;
        bus.denise.bplpt[plane] = ptr;
        bus.display_dma_bplpt[plane] = ptr;
        write_chip_word(&mut bus, ptr as usize, 0x1000 | plane as u16);
        write_chip_word(&mut bus, ptr as usize + 2, 0x2000 | plane as u16);
    }

    bus.advance_chipset(0x0050 - 0x0030);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.nplanes, 8);
    assert_eq!(row.words_per_row, 2);
    for plane in 0..8 {
        assert_eq!(
            row.planes[plane],
            vec![0x1000 | plane as u16, 0x2000 | plane as u16],
            "plane {} fetched both words",
            plane + 1
        );
        assert_eq!(
            bus.display_dma_bplpt[plane],
            0x0200 + plane as u32 * 0x0100 + 4,
            "plane {} pointer advanced twice",
            plane + 1
        );
    }
}

#[test]
fn wide_fmode_dma_capture_packs_lores_slots_in_fetch_units() {
    // Lores FMODE=3 (32-cck fetch units) with DDFSTRT $30 / DDFSTOP
    // $D0: Agnus runs six 32-cck units from the DDFSTRT comparator and
    // packs the lores plane slots into the first eight CCK of each unit.
    // The final unit still completes before the PAL line edge, so the row
    // modulo advances after all 24 fetched words.
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0003); // BPL32 | BPAGEM = 64-bit fetches
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x16;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0030;
    bus.denise.ddfstop = 0x00D0;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bpl1mod = 0x0010;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    for word in 0..24 {
        write_chip_word(&mut bus, 0x0100 + word * 2, 0x9000 | word as u16);
    }

    // Advance through the whole line: every fetch unit lies inside it.
    bus.advance_chipset(0x00E3 - 0x16);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 24);
    assert_eq!(row.planes[0][0], 0x9000);
    assert_eq!(row.planes[0][23], 0x9017);
    // The line completed, so the modulo advanced the pointer past the
    // 48 fetched bytes.
    assert_eq!(bus.display_dma_bplpt[0], 0x0100 + 48 + 0x10);
}

/// Seven lo-res planes at FMODE=3, DDFSTRT moved from $2C to $18 while the
/// beam sits between the two comparator positions.
fn wide_fmode_seven_plane_bus(hpos: u32) -> Bus {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0003); // BPL32 | BPAGEM = 64-bit fetches
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = hpos;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x002C;
    bus.denise.ddfstop = 0x00B0;
    bus.denise.bplcon0 = 0x7200; // BPU=7 | COLOR: seven lo-res bitplanes
    for plane in 0..7 {
        let ptr = 0x1000 + plane as u32 * 0x0100;
        bus.denise.bplpt[plane] = ptr;
        bus.display_dma_bplpt[plane] = ptr;
    }
    bus
}

#[test]
fn wide_fmode_missed_stop_restarts_at_the_hard_window() {
    // $F0 never matches on a PAL line. The preceding border line sets
    // BPHSTART without fetching, so Alice starts at $18 when DIW opens.
    // Seven 64-bit transfers fit from $18 through $D8. Starting at $30
    // would put the last transfer and the modulo beyond the line end.
    let mut bus = wide_fmode_seven_plane_bus(0);
    bus.agnus.vpos = 0x2B;
    bus.denise.ddfstrt = 0x0030;
    bus.denise.ddfstop = 0x00F0;
    bus.denise.diwstop = 0x2EC1;
    bus.denise.bpl1mod = 8;
    bus.denise.bpl2mod = 8;
    let ptrs = bus.display_dma_bplpt;
    for (plane, &ptr) in ptrs[..7].iter().enumerate() {
        write_chip_word(&mut bus, ptr as usize + 54, 0xA000 + plane as u16);
        write_chip_word(&mut bus, ptr as usize + 64, 0xB000 + plane as u16);
    }
    let line = bus.agnus.current_line_cck();
    bus.advance_chipset(line);
    assert_eq!(bus.display_dma_bplpt, ptrs);
    for hpos in 0..line {
        let slot = (0x18..0xE0).contains(&hpos) && (1..8).contains(&((hpos - 0x18) % 32));
        assert_eq!(
            bus.bitplane_slot_active_at(0x2C, hpos),
            slot,
            "cached {hpos:#x}"
        );
        assert_eq!(
            bus.dynamic_bitplane_slot_active_at(0x2C, hpos),
            slot,
            "dynamic {hpos:#x}"
        );
    }
    bus.advance_chipset(2 * line);
    let rows = bus.frame_captured_bitplane_rows();
    let first = rows[0].as_ref().unwrap();
    let second = rows[1].as_ref().unwrap();
    assert_eq!(first.fetch_origin_cck, Some(0x18));
    assert_eq!(first.words_per_row, 28);
    for (plane, &ptr) in ptrs[..7].iter().enumerate() {
        assert_eq!(first.planes[plane][27], 0xA000 + plane as u16);
        assert_eq!(second.planes[plane][0], 0xB000 + plane as u16);
        assert_eq!(bus.display_dma_bplpt[plane], ptr + 128);
    }
}

#[test]
fn wide_fmode_reachable_stop_clears_the_latch_after_the_hard_stop() {
    // $E0 is past RHW but still inside a PAL line. Both stops clamp to
    // $D8 for the fetch count, but only $E0 clears BPHSTART for next time.
    let mut bus = wide_fmode_seven_plane_bus(0);
    bus.denise.diwstop = 0x30C1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00F0;
    let line = bus.agnus.current_line_cck();
    assert!(!bus.bitplane_slot_active_at(0x2C, 0x1F));
    bus.advance_chipset(line);
    bus.denise.ddfstop = 0x00E0;
    assert!(bus.bitplane_slot_active_at(0x2D, 0x1F));
    bus.advance_chipset(line);
    assert!(!bus.bitplane_slot_active_at(0x2E, 0x1F));
    assert!(bus.bitplane_slot_active_at(0x2E, 0x3F));
}

#[test]
fn wide_fmode_ddfstrt_write_behind_beam_skips_the_line_for_every_plane() {
    // The DDF flop sets on the single colour clock where the horizontal
    // counter equals DDFSTRT. Moving DDFSTRT behind the beam before the old
    // position has fired leaves the flop unset for the rest of the line, so
    // no plane fetches and no pointer advances. Restarting the fetch mid-unit
    // instead would only run the lo-res slots left in the truncated unit
    // (BPL5 and BPL1, slots 6 and 7), desynchronising those two pointers from
    // the other five for the rest of the display (Microcosm's CD32 status
    // panel, whose copper burst overruns the line and commits DDFSTRT $18 at
    // hpos ~$1E on the panel's first line).
    let mut bus = wide_fmode_seven_plane_bus(0x1E);
    assert!(!bus.write_custom_word_from(0x092, 0x0018, BeamWriteSource::Cpu));
    bus.advance_chipset(0x00E3 - 0x1E);

    assert!(bus.frame_captured_bitplane_rows()[0].is_none());
    for plane in 0..7 {
        assert_eq!(
            bus.display_dma_bplpt[plane],
            0x1000 + plane as u32 * 0x0100,
            "plane {} pointer stayed put",
            plane + 1
        );
    }

    // Without the write the same line fetches all six units, so the check
    // above is not vacuous.
    let mut bus = wide_fmode_seven_plane_bus(0x1E);
    bus.advance_chipset(0x00E3 - 0x1E);
    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 24);
    for plane in 0..7 {
        assert_eq!(
            bus.display_dma_bplpt[plane],
            0x1000 + plane as u32 * 0x0100 + 48,
            "plane {} pointer advanced one row",
            plane + 1
        );
    }
}

#[test]
fn wide_fmode_ddfstop_rewrite_after_the_run_stopped_does_not_restart_it() {
    // A stopped run is over for the line: only a DDFSTRT match starts one,
    // and this line's match has passed. Rewriting DDFSTOP afterwards -- to
    // $00, below DDFSTRT, which on a fresh line leaves the run going to the
    // hard stop -- must not restart fetching from the write and apply the
    // modulo a second time. $38/$58 is two 64-bit gulps: 8 words a plane.
    let mut bus = wide_fmode_seven_plane_bus(0x00);
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0058;
    bus.advance_chipset(0x96);
    assert!(!bus.write_custom_word_from(0x094, 0x0000, BeamWriteSource::Cpu));
    bus.advance_chipset(0x00E3 - 0x96);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 8);
    for plane in 0..7 {
        assert_eq!(
            bus.display_dma_bplpt[plane],
            0x1000 + plane as u32 * 0x0100 + 16,
            "plane {} pointer advanced one 8-word row",
            plane + 1
        );
    }
}

#[test]
fn wide_fmode_ddfstop_rewrite_before_the_stop_fires_takes_effect() {
    // The mirror case: written while the $58 stop is still pending, the new
    // $00 is below DDFSTRT and can never fire, so the run continues to the
    // hard stop -- six gulps, 24 words a plane -- as on a line that started
    // with that pair.
    let mut bus = wide_fmode_seven_plane_bus(0x00);
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0058;
    bus.advance_chipset(0x40);
    assert!(!bus.write_custom_word_from(0x094, 0x0000, BeamWriteSource::Cpu));
    bus.advance_chipset(0x00E3 - 0x40);

    for plane in 0..7 {
        assert_eq!(
            bus.display_dma_bplpt[plane],
            0x1000 + plane as u32 * 0x0100 + 48,
            "plane {} pointer advanced one 24-word row",
            plane + 1
        );
    }
}

#[test]
fn wide_fmode_ddfstrt_write_just_before_the_old_match_keeps_the_line_fetching() {
    // A DDFSTRT write reaches the comparators DDF_WRITE_COMMIT_CCK after its
    // write slot, so the outgoing value still fires anywhere strictly before
    // that clock. Written at $2A the new value is live from $2E, which leaves
    // the outgoing $2C match to fire and start the line - even though the
    // incoming $18 is behind the beam. Judging the write at its own slot
    // instead kills a line the hardware fetches.
    //
    // Only the start decision is asserted here: the wide-FMODE path has no run
    // state, so it places the rest of the line on the incoming value's grid
    // (see the TODO on `record_ddfstrt_write_match_miss`).
    let mut bus = wide_fmode_seven_plane_bus(0x2A);
    assert!(!bus.write_custom_word_from(0x092, 0x0018, BeamWriteSource::Cpu));
    bus.advance_chipset(0x00E3 - 0x2A);

    assert!(bus.frame_captured_bitplane_rows()[0].is_some());
    for plane in 0..7 {
        assert_ne!(
            bus.display_dma_bplpt[plane],
            0x1000 + plane as u32 * 0x0100,
            "plane {} fetched",
            plane + 1
        );
    }
}

#[test]
fn wide_fmode_ddfstrt_write_landing_on_the_new_match_skips_the_line() {
    // The mirror case: the incoming value fires only strictly after its
    // effect clock. Written at $1C it is live from $20, so an incoming $20
    // cannot match either, and the outgoing $2C is superseded before its own
    // match - the line has no start at all.
    let mut bus = wide_fmode_seven_plane_bus(0x1C);
    assert!(!bus.write_custom_word_from(0x092, 0x0020, BeamWriteSource::Cpu));
    bus.advance_chipset(0x00E3 - 0x1C);

    assert!(bus.frame_captured_bitplane_rows()[0].is_none());
    for plane in 0..7 {
        assert_eq!(
            bus.display_dma_bplpt[plane],
            0x1000 + plane as u32 * 0x0100,
            "plane {} pointer stayed put",
            plane + 1
        );
    }
}

#[test]
fn wide_fmode_ddfstrt_rewrite_after_the_match_keeps_the_line_fetching() {
    // Once the comparator has fired, the run belongs to DDFSTOP: a DDFSTRT
    // write landing behind the beam cannot un-start it. A copper that repeats
    // the value it already programmed must not lose the line.
    let mut bus = wide_fmode_seven_plane_bus(0x16);
    bus.advance_chipset(0x0040 - 0x16);
    assert!(!bus.write_custom_word_from(0x092, 0x002C, BeamWriteSource::Cpu));
    bus.advance_chipset(0x00E3 - 0x40);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 24);
    for plane in 0..7 {
        assert_eq!(
            bus.display_dma_bplpt[plane],
            0x1000 + plane as u32 * 0x0100 + 48,
            "plane {} pointer advanced one row",
            plane + 1
        );
    }
}

#[test]
fn ecs_bitplane_dma_capture_extends_equal_ddf_window_to_hard_stop() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3E;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0xCAFE);
    write_chip_word(&mut bus, 0x0102, 0xBEEF);

    bus.advance_chipset(0x00E0 - 0x003E);

    // Flop model: the merged equal DDFSTRT/DDFSTOP strobe starts the run
    // with no stop pending on ECS too (the stop flop only latches while a
    // run is up), so the fetch extends to the hardware-stop drain:
    // 21 units at $38..$DF.
    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 21);
    assert_eq!(row.planes[0][0], 0xCAFE);
    assert_eq!(row.planes[0][1], 0xBEEF);
    assert_eq!(bus.display_dma_bplpt[0], 0x0100 + 21 * 2);
}

#[test]
fn bitplane_dmacon_enable_reaches_fetcher_after_two_cck() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3E;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    assert!(!bus.write_custom_word_from(0x096, 0x8000 | DMACON_BPLEN, BeamWriteSource::Cpu));
    bus.advance_chipset(0x0048 - 0x003E);

    // The enable reaches the sequencer two colour clocks after the write,
    // at $40 - the same strobe as the DDFSTOP match, which clears the
    // latched BPHSTART before the BMAPEN logic evaluates: no run starts
    // (flop model; the earlier $3F slot stayed idle either way).
    assert!(bus.frame_captured_bitplane_rows()[0].is_none());
    assert_eq!(bus.display_dma_bplpt[0], 0x0100);
}

#[test]
fn odd_cck_dma_start_keeps_the_first_partial_fetch_unit() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ocs);
    bus.agnus.vpos = 0x40;
    bus.agnus.hpos = 0x4D;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0xF4C1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00D0;
    bus.denise.bplcon0 = 0x2200;
    bus.display_dma_bplpt[..2].copy_from_slice(&[0x0100, 0x0200]);
    write_chip_word(&mut bus, 0x0100, 0xFFFF);
    write_chip_word(&mut bus, 0x0200, 0xFFFF);
    bus.ddf_seq_on_line_rollover(0x3F);

    // The enable reaches Agnus at $4F, past counter zero. Both planes
    // still fetch in this partial unit, at $51 and $55, then again eight
    // clocks later. The second unit must not overwrite the first words.
    bus.write_custom_word_from(
        0x096,
        0x8000 | DMACON_DMAEN | DMACON_BPLEN,
        BeamWriteSource::Cpu,
    );
    bus.advance_chipset(0x5E - 0x4D);

    let y = (0x40 - bus.current_frame_visible_start_vpos) as usize;
    let row = bus.frame_captured_bitplane_rows()[y].as_ref().unwrap();
    assert_eq!(row.fetch_origin_cck, Some(0x4E));
    assert_eq!(row.first_bpl1dat.load(), Some((0x55, 0)));
    assert_eq!(&row.planes[0][..2], &[0xFFFF, 0]);
    assert_eq!(&row.planes[1][..2], &[0xFFFF, 0]);
}

#[test]
fn bitplane_dmacon_clear_reaches_fetcher_after_two_cck() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3E;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    assert!(!bus.write_custom_word_from(0x096, DMACON_BPLEN, BeamWriteSource::Cpu));
    bus.advance_chipset(0x0048 - 0x003E);

    // The clear reaches the sequencer two colour clocks after the write
    // ($40) and drops BPRUN immediately: the DDFSTOP drain unit does not
    // run, so only the $3F fetch of the first unit happened.
    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 1);
    assert_eq!(row.planes[0], vec![0x1111]);
    assert_eq!(bus.display_dma_bplpt[0], 0x0102);
}

#[test]
fn bitplane_bplcon0_enable_reaches_fetcher_after_three_cck() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3D;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x0000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    assert!(!bus.write_custom_word_from(0x100, 0x1000, BeamWriteSource::Cpu));
    bus.advance_chipset(0x0048 - 0x003D);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 2);
    assert_eq!(row.planes[0], vec![0x0000, 0x1111]);
    assert_eq!(bus.display_dma_bplpt[0], 0x0102);
}

#[test]
fn bitplane_bplcon0_clear_reaches_fetcher_after_three_cck() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3D;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    assert!(!bus.write_custom_word_from(0x100, 0x0000, BeamWriteSource::Cpu));
    bus.advance_chipset(0x0048 - 0x003D);

    // The BPLCON0 clear reaches the sequencer three colour clocks after the
    // write ($40): the DDFSTOP drain unit still runs, but with zero planes
    // it carries no fetch slots, so only the $3F fetch happened.
    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 1);
    assert_eq!(row.planes[0], vec![0x1111]);
    assert_eq!(bus.display_dma_bplpt[0], 0x0102);
}

#[test]
fn lowering_bplcon0_mid_row_preserves_the_planes_already_fetched() {
    for revision in [AgnusRevision::Ocs, AgnusRevision::Ecs8372Rev4] {
        for new_bplcon0 in [0, 0x1000] {
            let mut bus = empty_bus();
            bus.set_chipset_revisions(revision, DeniseRevision::Ocs);
            bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
            bus.agnus.vpos = 0x2C;
            bus.agnus.hpos = 0x38;
            bus.denise.diwstrt = 0x2C81;
            bus.denise.diwstop = 0x2DC1;
            bus.denise.ddfstrt = 0x38;
            bus.denise.ddfstop = 0x50;
            bus.denise.bplcon0 = 0x5000;
            for plane in 0..5 {
                let ptr = (plane + 1) * 0x100;
                bus.display_dma_bplpt[plane] = ptr as u32;
                for word in 0..4 {
                    write_chip_word(&mut bus, ptr + word * 2, (ptr + word) as u16);
                }
            }

            // Two complete groups, then BPL4 and BPL2 still fetch at
            // $49 and $4B before Agnus sees the reduced count at $4C.
            bus.advance_chipset(0x48 - 0x38);
            bus.write_custom_word_from(0x100, new_bplcon0, BeamWriteSource::Copper);
            bus.advance_chipset(0x58 - 0x48);

            let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
            assert_eq!(row.nplanes, 5, "{revision:?} BPLCON0={new_bplcon0:#06x}");
            assert_eq!(&row.planes[4][..2], &[0x500, 0x501]);
            assert_eq!(&row.planes[1][..3], &[0x200, 0x201, 0x202]);
            if new_bplcon0 == 0 {
                assert_eq!(row.planes[0], [0x100, 0x101, 0]);
            } else {
                assert_eq!(row.planes[0], [0x100, 0x101, 0x102, 0x103]);
            }
        }
    }
}

#[test]
fn bitplane_dma_latches_plane_count_per_fetch_block() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x30;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0030;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x5200;
    bus.denise.bpl2mod = 4;
    for plane in 0..6 {
        let ptr = 0x0100 + plane * 0x0100;
        bus.denise.bplpt[plane] = ptr as u32;
        bus.display_dma_bplpt[plane] = ptr as u32;
        write_chip_word(&mut bus, ptr, 0x1000 | plane as u16);
        write_chip_word(&mut bus, ptr + 2, 0x2000 | plane as u16);
    }

    bus.advance_chipset(2);
    assert_eq!(bus.agnus.hpos, 0x32);
    assert!(!bus.write_custom_word_from(0x100, 0x6200, BeamWriteSource::Cpu));
    bus.advance_chipset(0x0040 - 0x0032);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.nplanes, 6);
    assert_eq!(row.words_per_row, 2);
    assert_eq!(row.planes[5], vec![0x0000, 0x1005]);
    assert_eq!(bus.display_dma_bplpt[0], 0x0104);
    assert_eq!(bus.display_dma_bplpt[4], 0x0504);
    assert_eq!(bus.display_dma_bplpt[5], 0x0606);
}

#[test]
fn bitplane_ddfstrt_write_at_match_does_not_start_current_line() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x38;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0050;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    assert!(!bus.write_custom_word_from(0x092, 0x0038, BeamWriteSource::Cpu));
    bus.advance_chipset(0x0048 - 0x0038);

    assert!(bus.frame_captured_bitplane_rows()[0].is_none());
    assert_eq!(bus.display_dma_bplpt[0], 0x0100);
}

#[test]
fn bitplane_ddfstrt_write_before_match_starts_current_line() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x37;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0050;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    // A DDFSTRT write commits to the comparator four colour clocks after
    // the write slot (vAmiga's DMA_CYCLES(4) model): written at $37 it is
    // live from $3B, so a match position of $44 still fires this line. The
    // run then misses the already-passed $40 stop and extends to the
    // hardware-stop drain.
    assert!(!bus.write_custom_word_from(0x092, 0x0044, BeamWriteSource::Cpu));
    bus.advance_chipset(0x004C - 0x0037);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 19);
    assert_eq!(row.planes[0][0], 0x1111);
    assert_eq!(bus.display_dma_bplpt[0], 0x0102);
}

#[test]
fn bitplane_dma_capture_scans_fetch_window_independent_of_owner_hint() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3F;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0xCAFE);

    // Render capture is derived from the beam interval and DMA registers;
    // a coarse bus-owner hint must not suppress a due fetch.
    let (cck, tick) = bus.advance_one_chip_bus_quantum_limited(Some(ChipBusOwner::Idle), 2);

    assert_eq!(cck, 1);
    assert_eq!(tick.new_lines, 0);
    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    // Equal DDFSTRT/DDFSTOP plans to the hardware-stop drain (21 units);
    // the $3F fetch executed despite the Idle owner hint.
    assert_eq!(row.words_per_row, 21);
    assert_eq!(row.planes[0][0], 0xCAFE);
    assert_eq!(bus.display_dma_bplpt[0], 0x0102);
}

#[test]
fn bitplane_dma_capture_maps_early_vertical_overscan_to_first_framebuffer_row() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.current_frame_visible_start_vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.refresh_frame_geometry_visible_start();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.agnus.hpos = 0x3E;
    bus.denise.diwstrt = 0x1C81;
    bus.denise.diwstop = 0x1DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0xCAFE);

    bus.capture_current_frame_display_start();
    bus.advance_chipset(2);

    assert_eq!(
        bus.current_frame_visible_start_vpos,
        RENDER_MIN_OVERSCAN_START_VPOS
    );
    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    // Equal DDFSTRT/DDFSTOP plans to the hardware-stop drain; one unit has
    // fetched so far.
    assert_eq!(row.words_per_row, 21);
    assert_eq!(row.planes[0][0], 0xCAFE);
    assert_eq!(bus.display_dma_bplpt[0], 0x0102);
}

/// A display window opened in vertical blank (DIWSTRT.V = 1) with BPLEN left
/// on across the frame wrap, the Copper dropping BPLEN and reloading the
/// bitplane pointers on line 25, then raising BPLEN again on line 26.
/// Regression example: the Copper list of Krypton Force's 6 Days credits
/// screen (issue #1051). Leaves the frame-start registers in the render base
/// and the line 25/26 writes journaled, with the beam on line 26.
fn vblank_window_bitplane_reload_frame(bus: &mut Bus, reload: u32) {
    bus.current_frame_visible_start_vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.refresh_frame_geometry_visible_start();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x0181;
    bus.denise.diwstop = 0x37D1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00D0;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.bplpt[0] = 0x8000;
    bus.display_dma_bplpt[0] = 0x8000;
    bus.current_frame_render_base = bus.capture_render_snapshot();

    write_at_beam(bus, 25, 0x04, 0x096, 0x0100);
    write_at_beam(bus, 25, 0x10, 0x0E0, (reload >> 16) as u16);
    write_at_beam(bus, 25, 0x12, 0x0E2, reload as u16);
    write_at_beam(bus, 26, 0x04, 0x096, 0x8100);
}

#[test]
fn clipped_rows_advance_bitplane_dma_only_after_vblank_pointer_reload() {
    // Only lines 26 and 27 fetch between the reload and the canvas top.
    let mut bus = empty_bus();
    vblank_window_bitplane_reload_frame(&mut bus, 0x2000);
    advance_to_pal_beam(&mut bus, RENDER_MIN_OVERSCAN_START_VPOS, 0);

    // DDFSTRT $38..DDFSTOP $D0 lores: 20 words a row, no modulo.
    assert_eq!(bus.display_dma_bplpt[0], 0x2000 + 2 * 40);
}

#[test]
fn clipped_rows_render_fallback_starts_after_vblank_pointer_reload() {
    // The renderer's own pointer replay for rows the DMA capture did not
    // record must agree: the first visible row shows bitmap row 2.
    let mut bus = empty_bus();
    write_chip_word(&mut bus, 0x2000 + 2 * 40, 0xFFFF);
    vblank_window_bitplane_reload_frame(&mut bus, 0x2000);
    advance_to_pal_beam(&mut bus, RENDER_MIN_OVERSCAN_START_VPOS, 0);

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[STANDARD_VISIBLE_X0 + 10], rgb12_to_rgba8(0x0F00));
    assert_eq!(
        fb[FB_WIDTH + STANDARD_VISIBLE_X0 + 10],
        rgb12_to_rgba8(0x0000)
    );
}

/// One-plane OCS lores frame whose display window opens on line 26, two
/// lines above the captured canvas, so lines 26 and 27 fetch unrecorded.
/// The frame starts with BPL1PT at $8000; each test journals its own
/// line-27 writes on top.
fn clipped_line_one_plane_frame(bus: &mut Bus, ddfstrt: u16, ddfstop: u16) {
    bus.current_frame_visible_start_vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.refresh_frame_geometry_visible_start();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x1A81;
    bus.denise.diwstop = 0x37D1;
    bus.denise.ddfstrt = ddfstrt;
    bus.denise.ddfstop = ddfstop;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.bplpt[0] = 0x8000;
    bus.display_dma_bplpt[0] = 0x8000;
    bus.current_frame_render_base = bus.capture_render_snapshot();
}

fn write_at_beam(bus: &mut Bus, vpos: u32, hpos: u32, offset: u16, value: u16) {
    advance_to_pal_beam(bus, vpos, hpos);
    bus.write_custom_word_from(offset, value, BeamWriteSource::Copper);
}

fn advance_to_pal_beam(bus: &mut Bus, vpos: u32, hpos: u32) {
    let target = vpos * COLORCLOCKS_PER_LINE + hpos;
    let now = bus.agnus.vpos * COLORCLOCKS_PER_LINE + bus.agnus.hpos;
    bus.advance_chipset(target - now);
    assert_eq!((bus.agnus.vpos, bus.agnus.hpos), (vpos, hpos));
}

/// Bitplane pointer for the first captured line after the clipped span, as
/// the DMA capture and the renderer's fallback each reconstruct it. The
/// renderer's is read back from the plane-1 word it fetches: `marker` is
/// the address expected, holding $FFFF in otherwise empty chip RAM.
fn clipped_line_first_visible_pointer(bus: &mut Bus, marker: u32) -> (u32, bool) {
    write_chip_word(bus, marker as usize, 0xFFFF);
    advance_to_pal_beam(bus, RENDER_MIN_OVERSCAN_START_VPOS, 0);
    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(bus, &mut fb);
    let rendered = fb[STANDARD_VISIBLE_X0 + 10] == rgb12_to_rgba8(0x0F00);
    (bus.display_dma_bplpt[0], rendered)
}

#[test]
fn clipped_rows_land_pointer_write_before_plane_slot_ahead_of_the_row() {
    // DDF $38 lores puts BPL1's first fetch at $3F (the eighth slot of the
    // unit), so a BPL1PTL write at $3A, past DDFSTRT, still lands ahead of
    // all 20 of the line's fetches.
    let mut bus = empty_bus();
    clipped_line_one_plane_frame(&mut bus, 0x0038, 0x00D0);
    write_at_beam(&mut bus, 27, 0x10, 0x0E0, 0x0000);
    write_at_beam(&mut bus, 27, 0x3A, 0x0E2, 0x2000);

    assert_eq!(
        clipped_line_first_visible_pointer(&mut bus, 0x2000 + 40),
        (0x2000 + 40, true)
    );
}

#[test]
fn clipped_rows_drop_a_pointer_write_only_when_its_plane_fetches() {
    let mut bus = empty_bus();
    clipped_line_one_plane_frame(&mut bus, 0x0038, 0x00D0);
    // The same one-clock lead over the pending BPL1 slot ($3F) is safe
    // during PAL vertical blank, and loses to DMA after blank ends.
    bus.denise.diwstrt = 0x0581;
    bus.current_frame_render_base = bus.capture_render_snapshot();
    write_at_beam(&mut bus, 24, 0x3E, 0x0E2, 0x2000);
    assert_eq!(bus.display_dma_bplpt[0], 0x2000);
    write_at_beam(&mut bus, 25, 0x3E, 0x0E2, 0x3000);
    assert_eq!(bus.display_dma_bplpt[0], 0x2000);
    assert_eq!(
        clipped_line_first_visible_pointer(&mut bus, 0x2000 + 3 * 40),
        (0x2000 + 3 * 40, true)
    );
}

#[test]
fn clipped_rows_skip_pal_vertical_blank_with_or_without_a_video_slot_card() {
    struct IdleCard;
    impl crate::videoslot::VideoSlotDevice for IdleCard {
        fn name(&self) -> &'static str {
            "idle"
        }

        fn wants_completed_fields(&self) -> bool {
            false
        }
    }

    for (agnus, denise, card) in [
        (AgnusRevision::Ocs, DeniseRevision::Ocs, false),
        (AgnusRevision::Ocs, DeniseRevision::Ocs, true),
        (AgnusRevision::AgaAlice, DeniseRevision::AgaLisa, false),
    ] {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(agnus, denise);
        if card {
            bus.attach_video_slot(Box::new(IdleCard));
        }
        clipped_line_one_plane_frame(&mut bus, 0x0038, 0x00D0);
        bus.denise.diwstrt = 0x0581;
        bus.current_frame_visible_start_vpos = bus.capture_start_vpos();
        bus.refresh_frame_geometry_visible_start();
        bus.current_frame_render_base = bus.capture_render_snapshot();
        write_at_beam(&mut bus, 0, 0x12, 0x0E2, 0x2000);
        advance_to_pal_beam(&mut bus, 28, 0);
        assert_eq!(
            bus.display_dma_bplpt[0],
            0x2000 + 3 * 40,
            "{agnus:?} card={card}"
        );

        if card {
            // PAL line 310 is outside the card's captured rows and still
            // unblanked, with DIW open. It must retain the old DMA frontier.
            advance_to_pal_beam(&mut bus, 310, 0);
            assert!(!bus.beam_vblank_active(310));
            assert!(bus.diw_vertical_open_at(310));
            let pointer = bus.display_dma_bplpt[0];
            advance_to_pal_beam(&mut bus, 311, 0);
            assert_eq!(bus.display_dma_bplpt[0], pointer);
        }
    }
}

#[test]
fn bitplane_pointer_write_lands_during_programmable_bottom_blank() {
    use crate::chipset::agnus::{BEAMCON0_PAL, BEAMCON0_VARBEAMEN, BEAMCON0_VARVBEN};

    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ecs8373);
    clipped_line_one_plane_frame(&mut bus, 0x0038, 0x00D0);
    bus.agnus.write_htotal(226);
    bus.agnus.write_vtotal(625);
    let beamcon0 = BEAMCON0_PAL | BEAMCON0_VARBEAMEN;
    bus.agnus.write_beamcon0(beamcon0);
    bus.begin_new_beam_frame();
    bus.agnus.vpos = 615;
    bus.diw_vertical_open = Some(true);
    bus.advance_chipset(0x3E);
    assert!(bus.bitplane_pointer_write_conflicts_with_dma(0, (615, 0x3E)));

    // Switch blanking on while the frame still has full-height capture
    // geometry. The same slot now does neither a fetch nor a pointer add.
    bus.agnus.write_vbstrt(613);
    bus.agnus.write_vbstop(44);
    bus.agnus.write_beamcon0(beamcon0 | BEAMCON0_VARVBEN);
    bus.write_custom_word_from(0x0E2, 0x2000, BeamWriteSource::Copper);
    bus.advance_chipset(2);
    assert_eq!(bus.display_dma_bplpt[0], 0x2000);
}

#[test]
fn clipped_rows_land_pointer_write_between_fetch_slots_mid_row() {
    // A BPL1PTL write at $80 follows BPL1's fetches at $3F..$7F (nine
    // words) and precedes the remaining eleven, which continue from it.
    let mut bus = empty_bus();
    clipped_line_one_plane_frame(&mut bus, 0x0038, 0x00D0);
    write_at_beam(&mut bus, 27, 0x10, 0x0E0, 0x0000);
    write_at_beam(&mut bus, 27, 0x80, 0x0E2, 0x2000);

    assert_eq!(
        clipped_line_first_visible_pointer(&mut bus, 0x2000 + 22),
        (0x2000 + 22, true)
    );
}

#[test]
fn full_overscan_keeps_a_wide_lower_band_in_place_across_copper_restarts() {
    use crate::config::Overscan;
    use crate::video::present_common::PresentationLatch;

    // The previous list may have restarted before frame wrap. Both
    // starting snapshots produce the same standard picture and wide
    // lower band once the Copper reprograms the windows.
    let mut latch = PresentationLatch::default();
    for wide_at_wrap in [true, false] {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.denise.bplcon0 = 0x2200;
        let standard = [0x2F81, 0x2BC1, 0x0038, 0x00D0];
        let wide = [0x2F68, 0x2BD1, 0x0028, 0x00D8];
        let initial = if wide_at_wrap { wide } else { standard };
        bus.denise.diwstrt = initial[0];
        bus.denise.diwstop = initial[1];
        bus.denise.ddfstrt = initial[2];
        bus.denise.ddfstop = initial[3];
        bus.current_frame_render_base = bus.capture_render_snapshot();
        for (line, values) in [(0, standard), (280, wide), (305, standard)] {
            for (i, value) in values.into_iter().enumerate() {
                write_at_beam(
                    &mut bus,
                    line,
                    0x10 + i as u32 * 4,
                    0x08E + i as u16 * 2,
                    value,
                );
            }
        }
        advance_to_pal_beam(&mut bus, 310, 0);
        assert!(bus
            .frame_captured_bitplane_rows()
            .iter()
            .flatten()
            .any(|row| row.words_per_row > 20));
        assert_eq!(latch.frame_h_shift(&bus, Overscan::Full), 0);
    }
}

#[test]
fn clipped_rows_fetch_with_the_ddf_window_active_on_their_line() {
    // Line 27 runs DDF $58..$60, so the pointer reload at $4A lands ahead
    // of its two fetches. The rewrite to $38..$40 after that run governs
    // only later lines; taking it for line 27 would put the reload after
    // the line's fetches.
    let mut bus = empty_bus();
    clipped_line_one_plane_frame(&mut bus, 0x0058, 0x0060);
    write_at_beam(&mut bus, 27, 0x48, 0x0E0, 0x0000);
    write_at_beam(&mut bus, 27, 0x4A, 0x0E2, 0x2000);
    write_at_beam(&mut bus, 27, 0x70, 0x092, 0x0038);
    write_at_beam(&mut bus, 27, 0x72, 0x094, 0x0040);

    assert_eq!(
        clipped_line_first_visible_pointer(&mut bus, 0x2000 + 4),
        (0x2000 + 4, true)
    );
}

#[test]
fn clipped_row_advances_each_plane_from_its_first_enabled_fetch_slot() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::Ocs, DeniseRevision::Ocs);
    clipped_line_one_plane_frame(&mut bus, 0x0038, 0x00D0);
    bus.denise.bplcon0 = 0x0200;
    bus.denise.palette.write_ocs(2, 0x00F0);
    bus.display_dma_bplpt[2] = 0x9002;
    bus.display_dma_bplpt[4] = 0xA000;
    bus.current_frame_render_base = bus.capture_render_snapshot();
    write_chip_word(&mut bus, 0x9000 + 78, 0xFFFF);

    write_at_beam(&mut bus, 26, 0x42, 0x100, 0x6400);
    advance_to_pal_beam(&mut bus, RENDER_MIN_OVERSCAN_START_VPOS, 0);

    // The write takes effect at $46, after BPL3's slot at $45 and in
    // time for BPL5 and BPL1. The next row fetches all twenty words.
    assert_eq!(bus.display_dma_bplpt[0], 0x8000 + 78);
    assert_eq!(bus.display_dma_bplpt[2], 0x9000 + 78);
    assert_eq!(bus.display_dma_bplpt[4], 0xA000 + 78);
    assert!(bus
        .frame_captured_bitplane_rows()
        .iter()
        .all(Option::is_none));
    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 10], rgb12_to_rgba8(0x00F0));
}

#[test]
fn ecs_diwstrt_current_line_write_starts_live_bitplane_dma() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = 0x30;
    bus.current_frame_visible_start_vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.refresh_frame_geometry_visible_start();
    bus.denise.diwstrt = ((RENDER_VISIBLE_START_VPOS + 1) as u16) << 8 | 0x0083;
    bus.denise.diwstop = ((RENDER_VISIBLE_START_VPOS + 2) as u16) << 8 | 0x00C1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    assert!(!bus.write_custom_word_from(
        0x08E,
        (RENDER_VISIBLE_START_VPOS as u16) << 8 | 0x0083,
        BeamWriteSource::Cpu
    ));
    bus.advance_chipset(0x20);

    assert!(bus.current_frame_display_snapshot_taken);
    assert_eq!(
        bus.current_frame_visible_start_vpos,
        RENDER_MIN_OVERSCAN_START_VPOS
    );
    let fb_y = (RENDER_VISIBLE_START_VPOS - RENDER_MIN_OVERSCAN_START_VPOS) as usize;
    let row = bus.frame_captured_bitplane_rows()[fb_y].as_ref().unwrap();
    assert_eq!(row.words_per_row, 2);
    assert_eq!(row.planes[0], vec![0x1111, 0x2222]);
}

#[test]
fn ocs_diwstrt_current_line_write_does_not_start_live_bitplane_dma() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = 0x30;
    bus.current_frame_visible_start_vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.refresh_frame_geometry_visible_start();
    bus.denise.diwstrt = ((RENDER_VISIBLE_START_VPOS + 1) as u16) << 8 | 0x0083;
    bus.denise.diwstop = ((RENDER_VISIBLE_START_VPOS + 2) as u16) << 8 | 0x00C1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    assert!(!bus.write_custom_word_from(
        0x08E,
        (RENDER_VISIBLE_START_VPOS as u16) << 8 | 0x0083,
        BeamWriteSource::Cpu
    ));
    bus.advance_chipset(0x20);

    assert!(!bus.current_frame_display_snapshot_taken);
    let fb_y = (RENDER_VISIBLE_START_VPOS - RENDER_MIN_OVERSCAN_START_VPOS) as usize;
    assert!(bus.frame_captured_bitplane_rows()[fb_y].is_none());
    assert_eq!(bus.display_dma_bplpt[0], 0x0100);
}

#[test]
fn ecs_diwstrt_diwstop_write_reverts_to_implicit_diwhigh() {
    // ECS DIWHIGH only supplies the window MSBs when written after
    // DIWSTRT/DIWSTOP. A later DIWSTRT or DIWSTOP write must revert to
    // implicit (OCS-complement) decoding so that a program which sets the
    // window without DIWHIGH after an ECS display wrote DIWHIGH is not
    // clipped by a stale DIWHIGH.
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);

    assert!(!bus.write_custom_word_from(0x1E4, 0x0100, BeamWriteSource::Cpu));
    assert!(bus.denise.diwhigh_written);

    // A later DIWSTOP write clears the DIWHIGH-active state.
    assert!(!bus.write_custom_word_from(0x090, 0x34D1, BeamWriteSource::Cpu));
    assert!(!bus.denise.diwhigh_written);

    // Re-arm DIWHIGH, then a DIWSTRT write clears it too.
    assert!(!bus.write_custom_word_from(0x1E4, 0x0100, BeamWriteSource::Cpu));
    assert!(bus.denise.diwhigh_written);
    assert!(!bus.write_custom_word_from(0x08E, 0x2C81, BeamWriteSource::Cpu));
    assert!(!bus.denise.diwhigh_written);
}

#[test]
fn ocs_ignores_diwhigh_write_when_capturing_bitplane_dma() {
    let mut bus = empty_bus();
    assert!(!bus.write_custom_word_from(0x1E4, 0x0100, BeamWriteSource::Cpu));
    assert_eq!(bus.denise.diwhigh, 0);
    assert!(!bus.denise.diwhigh_written);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = 0x36;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2CC1;
    bus.denise.ddfstrt = 0x0030;
    bus.denise.ddfstop = 0x0030;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0xCAFE);

    bus.capture_current_frame_display_start();
    bus.advance_chipset(2);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.planes[0][0], 0xCAFE);
}

#[test]
fn ocs_display_window_synthesizes_restricted_msb_ranges() {
    let implicit = DiwHigh::ocs_implicit();

    assert_eq!(diw_v_start(0xFC00, implicit), 0x00FC);
    assert_eq!(diw_h_start(0x00FC, implicit), 0x00FC);
    assert_eq!(diw_v_stop(0x7F00, implicit), 0x017F);
    assert_eq!(diw_v_stop(0x8000, implicit), 0x0080);
    assert_eq!(diw_h_stop(0x0001, implicit), 0x0101);
}

#[test]
fn ocs_display_window_zero_start_opens_from_beam_zero() {
    let implicit = DiwHigh::ocs_implicit();

    assert_eq!(
        visible_start_vpos_for_diw(0x0000, 0x2CC1, implicit, RENDER_MIN_OVERSCAN_START_VPOS),
        RENDER_MIN_OVERSCAN_START_VPOS
    );
    assert_eq!(
        clipped_display_rows_before_visible(
            0x0000,
            0x2CC1,
            implicit,
            RENDER_MIN_OVERSCAN_START_VPOS
        ),
        RENDER_MIN_OVERSCAN_START_VPOS as usize
    );
    assert!(display_window_contains_vpos(
        0x0000,
        0x2CC1,
        implicit,
        RENDER_MIN_OVERSCAN_START_VPOS,
    ));
    assert_eq!(
        live_display_window_x(0x0000, 0x2CC1, implicit),
        (0, (0x01C1 - RENDER_DIW_HSTART_FB0) * 2)
    );
    assert_eq!(
        visible_start_vpos_for_diw(0x0000, 0x0000, implicit, RENDER_MIN_OVERSCAN_START_VPOS),
        RENDER_VISIBLE_START_VPOS
    );
}

#[test]
fn empty_vertical_display_window_is_closed_on_every_line() {
    // DIWSTRT.V == DIWSTOP.V (parked on line 301 via DIWHIGH, the Nexus 7
    // scene-blanking programming): the flop's set and reset comparators tie
    // on that line and reset wins, so the window never opens. The level
    // approximation must agree, not wrap the tie into an always-open window.
    let diwhigh = DiwHigh::ecs_explicit(0x2101);
    assert_eq!(diw_v_start(0x2D81, diwhigh), 301);
    assert_eq!(diw_v_stop(0x2DC1, diwhigh), 301);
    for vpos in 0..313 {
        assert!(
            !display_window_contains_vpos(0x2D81, 0x2DC1, diwhigh, vpos),
            "vpos {vpos} must be outside an empty vertical window"
        );
    }
}

#[test]
fn ecs_diwhigh_write_zero_selects_direct_display_window_msbs() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);

    let before_diwhigh_write = bus.effective_diwhigh();
    assert_eq!(diw_v_stop(0x7F00, before_diwhigh_write), 0x017F);
    assert_eq!(diw_h_stop(0x0001, before_diwhigh_write), 0x0101);

    assert!(!bus.write_custom_word_from(0x1E4, 0x0000, BeamWriteSource::Cpu));
    let explicit_zero = bus.effective_diwhigh();
    assert_eq!(explicit_zero, DiwHigh::ecs_explicit(0));
    assert_eq!(diw_v_start(0xFC00, explicit_zero), 0x00FC);
    assert_eq!(diw_h_start(0x00FC, explicit_zero), 0x00FC);
    assert_eq!(diw_v_stop(0x7F00, explicit_zero), 0x007F);
    assert_eq!(diw_h_stop(0x0001, explicit_zero), 0x0001);
}

#[test]
fn manual_bpl1dat_write_sets_sprite_display_enable_at_denise_hpos() {
    let mut bus = empty_bus();
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = RENDER_COPPER_WAIT_HPOS_FB0 + DENISE_HPOS_LAG_CCK + 2;

    assert!(!bus.write_custom_word_from(0x110, 0x8000, BeamWriteSource::Cpu));

    assert_eq!(bus.frame_sprite_display_enable_x_by_y()[0], Some(8));
}

#[test]
fn bitplane_dma_sets_sprite_display_enable_at_display_window_start() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = 0x38;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x4000);

    bus.advance_chipset(8);

    assert_eq!(
        bus.frame_sprite_display_enable_x_by_y()[0],
        Some(((0x81 - RENDER_DIW_HSTART_FB0) * 2) as usize)
    );
}

#[test]
fn late_bitplane_fetch_records_coarse_display_enable_at_diw_start() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = 0x50;
    bus.denise.diwstrt = 0x2C91;
    bus.denise.diwstop = 0x2CC1;
    bus.denise.ddfstrt = 0x0050;
    bus.denise.ddfstop = 0x0050;
    bus.denise.bplcon0 = 0x3200;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x4000);

    bus.advance_chipset(8);

    assert_eq!(
        bus.frame_sprite_display_enable_x_by_y()[0],
        Some(((0x91 - RENDER_DIW_HSTART_FB0) * 2) as usize)
    );
}

#[test]
fn bitplane_dma_capture_keeps_pal_overscan_bottom_rows() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.current_frame_visible_start_vpos = RENDER_MIN_OVERSCAN_START_VPOS;
    bus.refresh_frame_geometry_visible_start();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x1C81;
    bus.denise.diwstop = 0x3EC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0xFACE);

    bus.capture_current_frame_display_start();
    // The final PAL line starts vertical blank. The preceding line is
    // still in the captured overscan and can fetch bitplane data.
    bus.agnus.vpos = bus.agnus.current_frame_lines() - 2;
    let last_overscan_line = (bus.agnus.vpos - RENDER_MIN_OVERSCAN_START_VPOS) as usize;
    bus.agnus.hpos = 0x3E;
    bus.advance_chipset(2);

    let row = bus.frame_captured_bitplane_rows()[last_overscan_line]
        .as_ref()
        .unwrap();
    // Equal DDFSTRT/DDFSTOP: the merged strobe starts the run without a
    // pending stop, so the plan extends to the hardware-stop drain (21
    // units); only the first unit's fetch has executed at this point.
    assert_eq!(row.words_per_row, 21);
    assert_eq!(row.planes[0][0], 0xFACE);
    assert_eq!(bus.display_dma_bplpt[0], 0x0102);
}

#[test]
fn bitplane_dma_capture_preserves_words_when_ddfstop_extends_same_line() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3E;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    bus.advance_chipset(2);
    bus.write_custom_word_from(0x094, 0x0040, BeamWriteSource::Cpu);
    bus.advance_chipset(8);

    // The equal start/stop strobe already started a run with no stop
    // pending, so the plan runs to the hardware-stop drain; the new $40
    // stop commits at $44, after $40 has passed, and never matches.
    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 21);
    assert_eq!(row.planes[0][0], 0x1111);
    assert_eq!(row.planes[0][1], 0x2222);
    assert_eq!(bus.display_dma_bplpt[0], 0x0104);
}

#[test]
fn bitplane_ddfstop_shrink_write_commits_too_late_to_cancel_the_match() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3E;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0102, 0x2222);

    bus.advance_chipset(2);
    // Written at $40, the new stop commits at $44 - after the old $40
    // value already matched, so the stop request stands and the drain
    // unit fetches the second word regardless of the rewrite.
    bus.write_custom_word_from(0x094, 0x0038, BeamWriteSource::Cpu);
    bus.advance_chipset(8);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.words_per_row, 2);
    assert_eq!(row.planes[0], vec![0x1111, 0x2222]);
    assert_eq!(bus.display_dma_bplpt[0], 0x0104);
}

#[test]
fn captured_bitplane_rows_render_after_later_dmacon_clears_bplen() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x4000);
    bus.current_frame_render_base = bus.capture_render_snapshot();

    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3E;
    bus.advance_chipset(2);
    assert!(bus.frame_captured_bitplane_rows()[0].is_some());

    bus.write_custom_word_from(0x096, DMACON_BPLEN, BeamWriteSource::Cpu);
    assert_eq!(bus.agnus.dmacon & DMACON_BPLEN, 0);

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // Content columns sit 2 fb px right of the hardware window edge
    // (bitmap positions are beam-anchored; STANDARD_VISIBLE_X0 moved to 62).
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 2], rgb12_to_rgba8(0x0F00));
}

#[test]
fn beam_timed_display_window_changes_clip_later_bitplane_rows() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2EC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0048;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.bplpt[0] = 0x0100;
    bus.current_frame_render_base = bus.capture_render_snapshot();
    for y in 0..2 {
        bus.current_frame_bitplane_rows[y] = Some(CapturedBitplaneRow {
            nplanes: 1,
            words_per_row: 3,
            fetch_origin_cck: None,
            first_bpl1dat: Default::default(),
            planes: [
                vec![0x4000, 0, 0],
                vec![0; 3],
                vec![0; 3],
                vec![0; 3],
                vec![0; 3],
                vec![0; 3],
                Vec::new(),
                Vec::new(),
            ],
        });
    }
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS + 1,
        hpos: 0x38,
        offset: 0x08E,
        value: 0x2CA3,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // Content columns sit 2 fb px right of the hardware window edge
    // (bitmap positions are beam-anchored; STANDARD_VISIBLE_X0 moved to 62).
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 2], rgb12_to_rgba8(0x0F00));
    assert_eq!(
        fb[FB_WIDTH + STANDARD_VISIBLE_X0 + 2],
        rgb12_to_rgba8(0x0000)
    );
}

#[test]
fn render_reports_the_playfield_content_envelope() {
    // One plane fetching two rows inside a much taller programmed
    // window (VSTOP 0x8C, high bit set by value, so no wraparound
    // term). The returned envelope is what the presentation-side
    // autocrop feeds on: the display-window rows that carry fetched
    // bitplane data, not the bare window -- Kickstart routinely leaves
    // the 256-line window open around a 200-line picture, and cropping
    // must tighten to the picture, not the window.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x8CC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0048;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.bplpt[0] = 0x0100;
    bus.current_frame_render_base = bus.capture_render_snapshot();
    for y in 0..2 {
        bus.current_frame_bitplane_rows[y] = Some(CapturedBitplaneRow {
            nplanes: 1,
            words_per_row: 3,
            fetch_origin_cck: None,
            first_bpl1dat: Default::default(),
            planes: [
                vec![0x4000, 0, 0],
                vec![0; 3],
                vec![0; 3],
                vec![0; 3],
                vec![0; 3],
                vec![0; 3],
                Vec::new(),
                Vec::new(),
            ],
        });
    }

    let mut fb = vec![0; FB_PIXELS];
    let content = bitplane::render(&mut bus, &mut fb).expect("playfield painted");
    // The two fetched rows -- not the 96 the window spans -- and a
    // column span that holds the painted pixel and stays on the canvas.
    assert_eq!((content.y0, content.y1), (0, 2));
    assert!(content.x0 <= STANDARD_VISIBLE_X0 + 2);
    assert!(content.x1 > STANDARD_VISIBLE_X0 + 2);
    assert!(content.x1 <= FB_WIDTH);

    // A border-only frame (no planes anywhere) reports no envelope.
    let mut bus = empty_bus();
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    let mut fb = vec![0; FB_PIXELS];
    assert!(bitplane::render(&mut bus, &mut fb).is_none());
}

#[test]
fn hblank_tail_color_write_paints_following_row_from_left_edge() {
    // A copper COLOR00 write in the horizontal-blank tail (hpos < 0x12)
    // belongs to the previous output row's invisible tail; the following
    // row must show the new colour from its first framebuffer column.
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x0200;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS + 20,
        hpos: 0x06,
        offset: 0x180,
        value: 0x0F00,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS + 20,
        hpos: 0xDE,
        offset: 0x180,
        value: 0x0333,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    let row = 20 * FB_WIDTH;
    assert_eq!(fb[row], rgb12_to_rgba8(0x0F00), "x=0");
    assert_eq!(fb[row + 8], rgb12_to_rgba8(0x0F00), "x=8");
    assert_eq!(fb[row + 20], rgb12_to_rgba8(0x0F00), "x=20");
}

#[test]
fn beam_timed_diwstrt_rewrite_after_window_open_does_not_reclip_line() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0048;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 3,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF, 0xFFFF, 0xFFFF],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x08E,
        value: 0x2C97,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // The window flip-flop opened at the original HSTART before the
    // rewrite reached the comparators; a later HSTART only re-matches an
    // already-open window, so the line shows bitplanes continuously.
    assert_eq!(fb[68], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[106], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[108], rgb12_to_rgba8(0x0F00));
}

#[test]
fn beam_timed_diwstrt_clips_hidden_bitplane_pixels_without_rebasing_fetch_origin() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0048;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 3,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0x0400, 0, 0],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x39,
        offset: 0x08E,
        value: 0x2C84,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // Content columns sit 2 fb px right of the hardware window edge
    // (bitmap positions are beam-anchored; STANDARD_VISIBLE_X0 moved to 62).
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 6], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 8], rgb12_to_rgba8(0x0F00));
}

#[test]
fn beam_timed_diwstrt_extends_later_bitplane_pixels_left_on_same_line() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2CA1;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0048;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 3,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF, 0xFFFF, 0xFFFF],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x08E,
        value: 0x2C83,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // The rewrite reaches the comparators before the new HSTART's match
    // position, so the window opens there (not at the write position) and
    // shows bitplanes up to the fetched row's end.
    assert_eq!(fb[64], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[68], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[94], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[132], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[160], rgb12_to_rgba8(0x0000));
}

#[test]
fn beam_timed_diwstrt_can_enable_current_bitplane_line() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2D93;
    bus.denise.diwstop = 0x2EC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0048;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 3,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF, 0xFFFF, 0xFFFF],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x08E,
        value: 0x2C93,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[STANDARD_VISIBLE_X0 + 34], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 36], rgb12_to_rgba8(0x0F00));
}

#[test]
fn beam_timed_diwstop_can_enable_current_bitplane_line() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C93;
    bus.denise.diwstop = 0x2C93;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0048;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 3,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF, 0xFFFF, 0xFFFF],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x090,
        value: 0x2DC1,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[STANDARD_VISIBLE_X0 + 34], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 36], rgb12_to_rgba8(0x0F00));
}

#[test]
fn beam_timed_diwstop_extends_later_bitplane_pixels_on_same_line() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2D93;
    bus.denise.diwhigh = 0x0100;
    bus.denise.diwhigh_written = true;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0048;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 3,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF, 0xFFFF, 0xFFFF],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            vec![0; 3],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x090,
        value: 0x2DC1,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[STANDARD_VISIBLE_X0 + 30], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 64], rgb12_to_rgba8(0x0F00));
}

#[test]
fn beam_timed_bitplane_pointer_changes_later_fallback_fetch_rows() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2EC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x4000);
    write_chip_word(&mut bus, 0x0102, 0x4000);
    write_chip_word(&mut bus, 0x0200, 0x0000);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS + 1,
        hpos: 0x38,
        offset: 0x0E2,
        value: 0x0200,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // Content columns sit 2 fb px right of the hardware window edge
    // (bitmap positions are beam-anchored; STANDARD_VISIBLE_X0 moved to 62).
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 2], rgb12_to_rgba8(0x0F00));
    assert_eq!(
        fb[FB_WIDTH + STANDARD_VISIBLE_X0 + 2],
        rgb12_to_rgba8(0x0000)
    );
}

#[test]
fn beam_timed_bitplane_pointer_changes_later_fallback_fetch_words() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2CA1;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0050;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x0000);
    write_chip_word(&mut bus, 0x0102, 0x0000);
    write_chip_word(&mut bus, 0x0104, 0x4000);
    write_chip_word(&mut bus, 0x0106, 0x4000);
    write_chip_word(&mut bus, 0x0200, 0x0000);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x50,
        offset: 0x0E2,
        value: 0x0200,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    let x_start = STANDARD_VISIBLE_X0 + 66;
    // Content columns sit 2 fb px right of the hardware window edge
    // (bitmap positions are beam-anchored; STANDARD_VISIBLE_X0 moved to 62).
    assert_eq!(fb[x_start], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[x_start + 32], rgb12_to_rgba8(0x0000));
}

#[test]
fn bplmod_write_before_last_lowres_fetch_slot_advances_next_line_pointer() {
    let pointer_after_mod_write = |write_hpos| {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
        bus.agnus.hpos = 0x3E;
        bus.denise.diwstrt = 0x2C83;
        bus.denise.diwstop = 0x2DC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x0040;
        bus.denise.bplcon0 = 0x1000;
        bus.denise.bplpt[0] = 0x0100;
        bus.display_dma_bplpt[0] = 0x0100;

        bus.advance_chipset(write_hpos - bus.agnus.hpos);
        bus.write_custom_word_from(0x108, 0x0004, BeamWriteSource::Copper);
        bus.advance_chipset(0x48 - bus.agnus.hpos);
        bus.display_dma_bplpt[0]
    };

    assert_eq!(pointer_after_mod_write(0x46), 0x0108);
    assert_eq!(pointer_after_mod_write(0x48), 0x0104);
}

#[test]
fn manual_bitplane_data_respects_display_window_clip() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DD1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    // First write: its serialiser grid slot (-2..30) sits entirely left of
    // the DIW edge at x 62, so the whole batch is border-clipped.
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x30,
        offset: 0x0110,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    // Second write: slot 62..94, opening exactly at the window edge.
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0x8000,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[0], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[31], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[61], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[62], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[63], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[64], rgb12_to_rgba8(0x0000));
}

/// The serialiser parallel-loads a manually written word on its free-running
/// word cadence, not at the write position: writes 4 ccks apart can land in
/// the same 32-pixel lores slot, and a per-line raced stream clips to a
/// straight DIW edge (the Hamazing Hexagon field's left edge; grid calibrated
/// against vAmiga by timing-test/bplprobe-dat.asm).
#[test]
fn manual_bpl1dat_batches_snap_to_serializer_word_grid() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DD1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    for (line, hpos) in [(0, 0x3C), (1, 0x40), (2, 0x44)] {
        bus.current_frame_render_events.push(BeamRegisterWrite {
            vpos: RENDER_VISIBLE_START_VPOS + line,
            hpos,
            offset: 0x0110,
            value: 0xFFFF,
            source: BeamWriteSource::Copper,
        });
    }

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // Lines 0 and 1: writes 4 ccks apart, same slot 62..94, flush with the
    // window edge.
    for line in [0usize, 1] {
        assert_eq!(fb[line * FB_WIDTH + 61], rgb12_to_rgba8(0x0000));
        assert_eq!(fb[line * FB_WIDTH + 62], rgb12_to_rgba8(0x0F00));
        assert_eq!(fb[line * FB_WIDTH + 93], rgb12_to_rgba8(0x0F00));
        assert_eq!(fb[line * FB_WIDTH + 94], rgb12_to_rgba8(0x0000));
    }
    // Line 2: 4 ccks later again, next slot 94..126.
    assert_eq!(fb[2 * FB_WIDTH + 93], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[2 * FB_WIDTH + 94], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[2 * FB_WIDTH + 125], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[2 * FB_WIDTH + 126], rgb12_to_rgba8(0x0000));
}

/// Re-arming BPL1DAT before the next serialiser load strobe replaces the held
/// word: back-to-back writes in one slot display the second value once, with
/// no second batch in the following slot (bplprobe-dat's double-write band).
#[test]
fn manual_bpl1dat_rearm_before_load_replaces_held_word() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DD1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x0110,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0xF0F0,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // Slot 62..94 shows the second word's comb, not the first's solid bar.
    assert_eq!(fb[62], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[69], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[70], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[78], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[86], rgb12_to_rgba8(0x0000));
    // And no second batch in the next slot.
    assert_eq!(fb[94], rgb12_to_rgba8(0x0000));
}

/// Hires manual batches load on the 16-pixel hires word cadence (probe bands
/// @51/@53: a 2-cck WAIT step moves the bar one hires slot).
#[test]
fn manual_bpl1dat_hires_batches_snap_to_hires_word_grid() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DD1;
    bus.denise.bplcon0 = 0x9200;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    for (line, hpos) in [(0, 0x40), (1, 0x42), (2, 0x44)] {
        bus.current_frame_render_events.push(BeamRegisterWrite {
            vpos: RENDER_VISIBLE_START_VPOS + line,
            hpos,
            offset: 0x0110,
            value: 0xFFFF,
            source: BeamWriteSource::Copper,
        });
    }

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // Lines 0 and 1: slot 62..78; line 2: one hires slot later, 78..94.
    for line in [0usize, 1] {
        assert_eq!(fb[line * FB_WIDTH + 61], rgb12_to_rgba8(0x0000));
        assert_eq!(fb[line * FB_WIDTH + 62], rgb12_to_rgba8(0x0F00));
        assert_eq!(fb[line * FB_WIDTH + 77], rgb12_to_rgba8(0x0F00));
        assert_eq!(fb[line * FB_WIDTH + 78], rgb12_to_rgba8(0x0000));
    }
    assert_eq!(fb[2 * FB_WIDTH + 77], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[2 * FB_WIDTH + 78], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[2 * FB_WIDTH + 93], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[2 * FB_WIDTH + 94], rgb12_to_rgba8(0x0000));
}

#[test]
fn bpl1dat_write_triggers_output_while_bitplane_dma_enabled() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 2,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0x8000,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // The write's batch snaps to serialiser slot 62..94; its set bit is the
    // first lores pixel of the slot.
    assert_eq!(fb[61], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[62], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[63], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[64], rgb12_to_rgba8(0x0000));
}

#[test]
fn previsible_bpl1dat_write_does_not_draw_first_visible_line() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS - 1,
        hpos: 0x40,
        offset: 0x0110,
        value: 0x8000,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[32], rgb12_to_rgba8(0x0000));
}

#[test]
fn same_line_diwstrt_extension_clips_later_manual_bitplane_pixels() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C93;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    // The DIWSTRT rewrite lands at beam x 80, mid-way through the batch in
    // serialiser slot 62..94: pixels left of it stay under the original
    // narrow window (start x 98, invisible), pixels from 80 see the extended
    // window (start x 66) and show.
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x008E,
        value: 0x2C83,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[68], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[79], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[80], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[93], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[94], rgb12_to_rgba8(0x0000));
}

#[test]
fn same_line_palette_write_colors_later_manual_bitplane_pixels() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x4A,
        offset: 0x0182,
        value: 0x00F0,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    let event_x = render_color_write_x(0x4A);
    assert_eq!(fb[event_x - 1], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[event_x], rgb12_to_rgba8(0x00F0));
}

#[test]
fn same_line_bplcon0_plane_count_clips_later_manual_bitplane_pixels() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    // A CPU BPLCON0 write just before the copper arm: its output-stage
    // effect lands at beam x 88, mid-way through the batch in serialiser
    // slot 62..94. (An ordered copper stream cannot cut its own batch: the
    // earliest post-arm MOVE's beam effect always lands past the slot end.)
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3E,
        offset: 0x0100,
        value: 0x0000,
        source: BeamWriteSource::Cpu,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[87], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[88], rgb12_to_rgba8(0x0000));
}

#[test]
fn same_line_bplcon0_hires_changes_later_manual_bitplane_pixel_repeat() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    // CPU hires switch effective at beam x 88, mid-way through the batch in
    // slot 62..94: word bit 10 shifts out lores-wide before it (x 72..74),
    // bit 2 shifts out one hires pixel wide after it (x 88..89).
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3E,
        offset: 0x0100,
        value: 0x9000,
        source: BeamWriteSource::Cpu,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0x0404,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[71], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[72], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[73], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[74], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[88], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[89], rgb12_to_rgba8(0x0000));
}

#[test]
fn manual_ham_bitplane_words_carry_previous_pixel_color() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x6800;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0123);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    // Two batches in adjacent serialiser slots (62..94 and 94..126): the
    // first sets the base colour, the second's HAM modify starts from the
    // first batch's last pixel.
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x44,
        offset: 0x0114,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x44,
        offset: 0x011A,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x48,
        offset: 0x0110,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[79], rgb12_to_rgba8(0x0123));
    assert_eq!(fb[80], rgb12_to_rgba8(0x0123));
    assert_eq!(fb[93], rgb12_to_rgba8(0x0123));
    // The second batch's first lores pixel carries the held colour; the
    // modify shows from the next lores pixel on.
    assert_eq!(fb[94], rgb12_to_rgba8(0x0123));
    assert_eq!(fb[96], rgb12_to_rgba8(0x0523));
}

#[test]
fn same_line_ham_enable_does_not_retime_earlier_playfield_color() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0123);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 6,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xC000],
            vec![0x0000],
            vec![0x2000],
            vec![0x0000],
            vec![0x2000],
            vec![0x0000],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x39,
        offset: 0x0100,
        value: 0x6800,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[2], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[4], rgb12_to_rgba8(0x0000));
}

#[test]
fn same_line_ham_enable_modifies_previous_manual_bitplane_color() {
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0123);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    // CPU HAM enable effective at beam x 88, inside the first batch (slot
    // 62..94, index 1: HAM set = the same palette colour on both sides of
    // the switch); the second batch (slot 94..126, index 20) then modifies
    // blue from the first batch's last pixel.
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3E,
        offset: 0x0100,
        value: 0x6800,
        source: BeamWriteSource::Cpu,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0110,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x44,
        offset: 0x0114,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x44,
        offset: 0x0118,
        value: 0xFFFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x48,
        offset: 0x0110,
        value: 0x0000,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[80], rgb12_to_rgba8(0x0123));
    assert_eq!(fb[93], rgb12_to_rgba8(0x0123));
    // The second batch's first lores pixel carries the held colour; the
    // modify shows from the next lores pixel on.
    assert_eq!(fb[94], rgb12_to_rgba8(0x0123));
    assert_eq!(fb[96], rgb12_to_rgba8(0x0124));
}

#[test]
fn beam_timed_ddfstop_shrink_blanks_later_fallback_fetch_words_on_same_line() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x0000);
    write_chip_word(&mut bus, 0x0102, 0x8000);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x094,
        value: 0x0038,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[0], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[32], rgb12_to_rgba8(0x0000));
}

#[test]
fn beam_timed_bplcon1_scroll_changes_later_pixels_on_same_line() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplcon1 = 0;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(captured_row(1, 21, &[&[(0, 0x5000)]]));
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x39,
        offset: 0x0102,
        value: 0x0004,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // The mid-line BPLCON1 write (horizontal scroll = 4) shifts this
    // word's lit pixels right by four lores pixels (eight framebuffer
    // columns): 0xA000's set pixels land at columns 40 and 44 instead
    // of the unscrolled origin at 32 and 36.
    let red = rgb12_to_rgba8(0x0F00);
    let black = rgb12_to_rgba8(0x0000);
    assert_eq!(fb[72], red);
    assert_eq!(fb[76], red);
    assert_eq!(fb[64], black);
    assert_eq!(fb[68], black);
}

#[test]
fn beam_timed_bplcon1_scroll_decrease_reveals_later_pixels_on_same_line() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplcon1 = 4;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(captured_row(1, 21, &[&[(0, 0x1000)]]));
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x39,
        offset: 0x0102,
        value: 0x0000,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // The mid-line BPLCON1 write drops the scroll from 4 back to 0,
    // so the lit lores pixel 2 is revealed at the unscrolled origin
    // (columns 36/37) instead of the scrolled-by-4 position (44/45).
    let red = rgb12_to_rgba8(0x0F00);
    let black = rgb12_to_rgba8(0x0000);
    assert_eq!(fb[68], red);
    assert_eq!(fb[69], red);
    assert_eq!(fb[76], black);
    assert_eq!(fb[64], black);
}

#[test]
fn same_line_bplcon2_killehb_changes_later_extra_half_brite_pixels() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x6000;
    bus.denise.bplcon2 = 0;
    bus.denise.palette.write_ocs(1, 0x0E00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 6,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0xFFFF],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x0104,
        value: 0x0200,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[68], rgb12_to_rgba8(0x0700));
    assert_eq!(fb[80], rgb12_to_rgba8(0x0E00));
}

#[test]
fn beam_timed_bplcon0_hires_narrows_later_bitplane_pixels() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x003C;
    bus.denise.ddfstop = 0x0044;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 4,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0x0000, 0x0000, 0x2000, 0x0000],
            vec![0; 4],
            vec![0; 4],
            vec![0; 4],
            vec![0; 4],
            vec![0; 4],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0100,
        value: 0x9000,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // Content columns sit flush against the hardware window edge
    // (STANDARD_VISIBLE_X0 = 62): standard hi-res places its first fetched
    // sample at the window edge, so the set bit lands two fb px left of the
    // old beam-anchored placement.
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 32], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 34], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 35], rgb12_to_rgba8(0x0000));
}

#[test]
fn beam_timed_bplcon0_lowres_widens_later_bitplane_pixels() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x003C;
    bus.denise.ddfstop = 0x003C;
    bus.denise.bplcon0 = 0x9000;
    bus.denise.palette.write_ocs(0, 0x0000);
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 2,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0x0000, 0x4000],
            vec![0; 2],
            vec![0; 2],
            vec![0; 2],
            vec![0; 2],
            vec![0; 2],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0100,
        value: 0x1000,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    // The lo-res reinterpretation places the picture on the lo-res shifter
    // reload grid: DDFSTRT $3C rounds UP to the $40 slot (hardware-verified
    // on the arosddf1 ECS photo), so the widened word-1 bit sits one 8-cck
    // unit right of a floor-aligned placement.
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 64], rgb12_to_rgba8(0x0000));
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 66], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[STANDARD_VISIBLE_X0 + 67], rgb12_to_rgba8(0x0F00));
}

#[test]
fn same_line_bplcon2_priority_change_reveals_later_sprite_pixels() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN | DMACON_SPREN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplcon2 = 0;
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.palette.write_ocs(17, 0x00F0);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_sprite_dma_observed = true;
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_sprite_lines.push(CapturedSpriteLine {
        sprite: 0,
        hstart: RENDER_DIW_HSTART_FB0 + 34 - SPRITE_OUTPUT_DELAY_LORES,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: RENDER_VISIBLE_START_VPOS as i32,
        data: 0xFFFF,
        datb: 0,
        attached: false,
        data_ext: [0; 3],
        datb_ext: [0; 3],
        width_words: 1,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x0104,
        value: 0x0008,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[68], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[80], rgb12_to_rgba8(0x00F0));
}

#[test]
fn same_line_bplcon3_spres_narrows_later_sprite_pixels() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0;
    bus.denise.bplcon3 = 0;
    bus.denise.palette.write_ocs(17, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_sprite_dma_observed = true;
    bus.current_frame_sprite_lines.push(CapturedSpriteLine {
        sprite: 0,
        hstart: RENDER_DIW_HSTART_FB0 + 34 - SPRITE_OUTPUT_DELAY_LORES,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: RENDER_VISIBLE_START_VPOS as i32,
        data: 0x0100,
        datb: 0,
        attached: false,
        data_ext: [0; 3],
        datb_ext: [0; 3],
        width_words: 1,
    });
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x0106,
        value: BPLCON3_SPRES_HIRES,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[81], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[82], rgb12_to_rgba8(0x0000));
}

#[test]
fn same_line_bplcon3_pf2of_changes_later_dual_playfield_pixels() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x2400;
    bus.denise.bplcon3 = 0;
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.denise.palette.write_ocs(17, 0x00F0);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 2,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0],
            vec![0xFFFF],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x3C,
        offset: 0x0106,
        value: 0x1000,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[68], rgb12_to_rgba8(0x0F00));
    assert_eq!(fb[80], rgb12_to_rgba8(0x00F0));
}

#[test]
fn lowres_fallback_fetches_ignore_chip_ram_writes_after_plane_slot() {
    let mut bus = empty_bus();
    let mut snapshot = RenderRegisterSnapshot {
        dmacon: DMACON_DMAEN | DMACON_BPLEN,
        bplcon0: 0x2000,
        diwstrt: 0x2C83,
        diwstop: 0x2DC1,
        ddfstrt: 0x0038,
        ddfstop: 0x0038,
        ..RenderRegisterSnapshot::default()
    };
    snapshot.palette.write_ocs(0, 0x0000);
    snapshot.palette.write_ocs(1, 0x0F00);
    snapshot.bplpt[0] = 0x0100;
    snapshot.bplpt[1] = 0x0200;
    bus.last_frame_render_base = Some(snapshot);
    bus.last_frame_chip_ram = std::sync::Arc::new(vec![0; bus.mem.chip_ram.len()]);
    bus.last_frame_chip_ram_writes
        .push(BeamChipRamWrite::from_bytes(
            RENDER_VISIBLE_START_VPOS,
            0x40,
            0x0100,
            &[0x80, 0x00],
        ));

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[0], rgb12_to_rgba8(0x0000));
}

#[test]
fn lowres_fallback_fetches_ignore_pointer_writes_after_plane_slot() {
    let mut bus = empty_bus();
    let mut snapshot = RenderRegisterSnapshot {
        dmacon: DMACON_DMAEN | DMACON_BPLEN,
        bplcon0: 0x2000,
        diwstrt: 0x2C83,
        diwstop: 0x2DC1,
        ddfstrt: 0x0038,
        ddfstop: 0x0038,
        ..RenderRegisterSnapshot::default()
    };
    snapshot.palette.write_ocs(0, 0x0000);
    snapshot.palette.write_ocs(1, 0x0F00);
    snapshot.bplpt[0] = 0x0100;
    snapshot.bplpt[1] = 0x0200;
    bus.last_frame_render_base = Some(snapshot);
    bus.last_frame_chip_ram = std::sync::Arc::new(vec![0; bus.mem.chip_ram.len()]);
    std::sync::Arc::make_mut(&mut bus.last_frame_chip_ram)[0x0300] = 0x80;
    bus.last_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: 0x40,
        offset: 0x0E2,
        value: 0x0300,
        source: BeamWriteSource::Copper,
    });

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(fb[0], rgb12_to_rgba8(0x0000));
}

/// SPRxCTL bit 6 (SV9) and bit 5 (EV9) are the tenth bits of a sprite's
/// vertical start and stop on an ECS Agnus or Alice, so a channel can be
/// placed below line 511 of a tall programmable scan. Sprite DMA then
/// fetches its data on those lines and nowhere 512 lines above them. OCS
/// compares nine bits and ignores the two CTL bits.
#[test]
fn sprite_dma_compares_ten_vertical_bits_on_ecs_agnus() {
    // VSTART $210, VSTOP $212, HSTART $83, with SV9 and EV9 set.
    let (pos, ctl) = (0x1041u16, 0x1261u16);
    for revision in [AgnusRevision::Ecs8372Rev4, AgnusRevision::AgaAlice] {
        let mut bus = empty_bus();
        bus.set_agnus_revision(revision);
        bus.agnus.write_vtotal(0x270);
        bus.agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
        let sprite_ptr = 0x0100usize;
        write_chip_word(&mut bus, sprite_ptr, pos);
        write_chip_word(&mut bus, sprite_ptr + 2, ctl);
        write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
        write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
        write_chip_word(&mut bus, sprite_ptr + 8, 0x3333);
        write_chip_word(&mut bus, sprite_ptr + 10, 0x4444);
        write_chip_word(&mut bus, sprite_ptr + 12, 0);
        write_chip_word(&mut bus, sprite_ptr + 14, 0);
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
        bus.denise.sprpt[0] = sprite_ptr as u32;
        bus.display_dma_sprpt[0] = sprite_ptr as u32;

        sprite_fetch_control_words_at_reset_line(&mut bus);
        let state = bus.display_dma_sprite_state[0];
        assert_eq!((state.vstrt, state.vstop), (0x210, 0x212), "{revision:?}");

        // Nothing on the lines the low nine bits alone would select...
        assert!(
            bus.captured_sprite_line_at(0, 0x110).is_none(),
            "{revision:?}"
        );
        assert!(
            bus.captured_sprite_line_at(0, 0x20F).is_none(),
            "{revision:?}"
        );
        // ...and the two data lines where the ten-bit compare puts them.
        let first = bus
            .captured_sprite_line_at(0, 0x210)
            .expect("line $210 fetches data");
        assert_eq!(
            (first.beam_y, first.data, first.datb),
            (0x210, 0x1111, 0x2222)
        );
        let second = bus
            .captured_sprite_line_at(0, 0x211)
            .expect("line $211 fetches data");
        assert_eq!(
            (second.beam_y, second.data, second.datb),
            (0x211, 0x3333, 0x4444)
        );
        // The stop line fetches the next control words instead of data.
        assert!(
            bus.captured_sprite_line_at(0, 0x212).is_none(),
            "{revision:?}"
        );
        assert_eq!(bus.display_dma_sprpt[0], sprite_ptr as u32 + 16);
    }

    let mut ocs = empty_bus();
    ocs.poke_display_sprite_control_at(0, pos, SpriteControlRegisterWrite::Pos, 0);
    ocs.poke_display_sprite_control_at(0, ctl, SpriteControlRegisterWrite::Ctl, 0);
    let state = ocs.display_dma_sprite_state[0];
    assert_eq!((state.vstrt, state.vstop), (0x010, 0x012));
}

/// The vertical blank's last line (PAL $19, NTSC $14) fetches each
/// channel's first control words, but the sprite comparators still treat it
/// as blank: a VSTART naming that line matches neither when the fetched CTL
/// lands nor at a later line start, so the channel fetches no data and its
/// pointer stays on the next control-word pair until VSTOP matches. The
/// next line is the first a sprite can display. A garbage sprite list whose
/// first pair started the channel there instead walked SPRxPT a whole field
/// of data further, and a later DMA switch-off left it armed as a
/// full-height bar (A.S.S. by Essence, issue 1059).
#[test]
fn sprite_vstart_on_the_vertical_blank_last_line_never_starts_dma() {
    for (standard, blank_last) in [(VideoStandard::Pal, 0x19u16), (VideoStandard::Ntsc, 0x14)] {
        // VSTART on the reset line: idle until VSTOP refetches the list.
        let mut bus = empty_bus();
        bus.set_video_standard(standard);
        let sprite_ptr = 0x0100usize;
        let (pos, ctl) = sprite_control_words(blank_last, 0x40, 0x0083);
        let (next_pos, next_ctl) = sprite_control_words(0x60, 0x61, 0x0090);
        write_chip_word(&mut bus, sprite_ptr, pos);
        write_chip_word(&mut bus, sprite_ptr + 2, ctl);
        write_chip_word(&mut bus, sprite_ptr + 4, next_pos);
        write_chip_word(&mut bus, sprite_ptr + 6, next_ctl);
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
        bus.denise.sprpt[0] = sprite_ptr as u32;
        bus.display_dma_sprpt[0] = sprite_ptr as u32;

        for sprite in 0..8 {
            let _ = bus.captured_sprite_line_at(sprite, u32::from(blank_last));
        }
        let state = bus.display_dma_sprite_state[0];
        assert_eq!(
            (state.vstrt, state.vstop, state.dma_enabled),
            (i32::from(blank_last), 0x40, false),
            "{standard:?}: the reset line's CTL fetch must not start DMA"
        );
        for line in u32::from(blank_last) + 1..0x40 {
            assert!(
                bus.captured_sprite_line_at(0, line).is_none(),
                "{standard:?}: no data on line {line:#x}"
            );
        }
        assert_eq!(
            bus.display_dma_sprpt[0],
            sprite_ptr as u32 + 4,
            "{standard:?}"
        );
        // VSTOP still matches outside the blank and loads the next pair.
        assert!(bus.captured_sprite_line_at(0, 0x40).is_none());
        let state = bus.display_dma_sprite_state[0];
        assert_eq!((state.vstrt, state.vstop), (0x60, 0x61), "{standard:?}");
        assert_eq!(
            bus.display_dma_sprpt[0],
            sprite_ptr as u32 + 8,
            "{standard:?}"
        );

        // The line after the blank is the first one a sprite displays.
        let mut bus = empty_bus();
        bus.set_video_standard(standard);
        let (pos, ctl) = sprite_control_words(blank_last + 1, blank_last + 2, 0x0083);
        write_chip_word(&mut bus, sprite_ptr, pos);
        write_chip_word(&mut bus, sprite_ptr + 2, ctl);
        write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
        write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
        bus.denise.sprpt[0] = sprite_ptr as u32;
        bus.display_dma_sprpt[0] = sprite_ptr as u32;
        for sprite in 0..8 {
            let _ = bus.captured_sprite_line_at(sprite, u32::from(blank_last));
        }
        let first = bus
            .captured_sprite_line_at(0, u32::from(blank_last) + 1)
            .expect("the first line after the blank displays");
        assert_eq!((first.data, first.datb), (0x1111, 0x2222), "{standard:?}");

        // A Copper or CPU write on the reset line is held off the same way.
        let mut bus = empty_bus();
        bus.set_video_standard(standard);
        let (pos, ctl) = sprite_control_words(blank_last, 0x40, 0x0083);
        let line = u32::from(blank_last);
        bus.poke_display_sprite_control_at(0, ctl, SpriteControlRegisterWrite::Ctl, line);
        bus.poke_display_sprite_control_at(0, pos, SpriteControlRegisterWrite::Pos, line);
        assert!(
            !bus.display_dma_sprite_state[0].dma_enabled,
            "{standard:?}: a reset-line poke must not start DMA"
        );
    }
}

/// A SPRxPOS write after SPRxCTL keeps both CTL-supplied start bits
/// (SV8 and SV9) and replaces only the low eight.
#[test]
fn sprite_pos_write_keeps_the_ctl_supplied_start_high_bits() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.poke_display_sprite_control_at(0, 0x0044, SpriteControlRegisterWrite::Ctl, 0);
    bus.poke_display_sprite_control_at(0, 0x5A00, SpriteControlRegisterWrite::Pos, 0);
    assert_eq!(bus.display_dma_sprite_state[0].vstrt, 0x35A);
}

#[test]
fn sprite_dma_capture_samples_line_words_at_beam_time() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0);
    write_chip_word(&mut bus, sprite_ptr + 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(1);
    write_chip_word(&mut bus, sprite_ptr + 4, 0xAAAA);
    write_chip_word(&mut bus, sprite_ptr + 6, 0xBBBB);
    // Crosses the first slot ($15): DATA is sampled here.
    bus.advance_chipset(1);
    write_chip_word(&mut bus, sprite_ptr + 4, 0xCCCC);
    write_chip_word(&mut bus, sprite_ptr + 6, 0xDDDD);
    // Crosses the second slot ($17): DATB is sampled here, after the
    // rewrite, so the two words of one line see different memory states.
    bus.advance_chipset(2);

    let lines = bus.frame_captured_sprite_lines();
    assert!(bus.frame_sprite_dma_observed());
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].sprite, 0);
    assert_eq!(lines[0].beam_y, 0x2C);
    assert_eq!(lines[0].hstart, 0x0083);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xDDDD);
}

#[test]
fn inactive_sprite_pointer_write_before_pair_slot_seeds_next_descriptor_fetch() {
    let mut bus = empty_bus();
    let old_ptr = 0x0100usize;
    let new_ptr = 0x0200usize;
    let (old_pos, old_ctl) = sprite_control_words(0x2C, 0x30, 0x0083);
    let (new_pos, new_ctl) = sprite_control_words(0x2C, 0x30, 0x00A1);
    write_chip_word(&mut bus, old_ptr, old_pos);
    write_chip_word(&mut bus, old_ptr + 2, old_ctl);
    write_chip_word(&mut bus, old_ptr + 4, 0x1111);
    write_chip_word(&mut bus, old_ptr + 6, 0x2222);
    write_chip_word(&mut bus, new_ptr, new_pos);
    write_chip_word(&mut bus, new_ptr + 2, new_ctl);
    write_chip_word(&mut bus, new_ptr + 4, 0xAAAA);
    write_chip_word(&mut bus, new_ptr + 6, 0xBBBB);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = old_ptr as u32;
    bus.display_dma_sprpt[0] = old_ptr as u32;
    bus.sprite_dma_frame_start_ptr[0] = old_ptr as u32;
    bus.current_frame_render_base.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.current_frame_render_base.sprpt[0] = old_ptr as u32;

    // The reload must land before the vertical-blank reset line: that
    // line's slots consume SPRxPT for the field's control-word fetch.
    bus.agnus.vpos = 0x10;
    bus.agnus.hpos = 0;
    let _ = bus.write_custom_word_from(0x120, (new_ptr >> 16) as u16, BeamWriteSource::Copper);
    let _ = bus.write_custom_word_from(0x122, new_ptr as u16, BeamWriteSource::Copper);

    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0;
    bus.capture_current_frame_display_start();
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert!(bus.frame_sprite_dma_observed());
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].sprite, 0);
    assert_eq!(lines[0].beam_y, 0x2C);
    assert_eq!(lines[0].hstart, 0x00A1);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
}

#[test]
fn vertical_blank_sprite_pointer_write_reloads_descriptor_in_offscreen_replay() {
    let mut bus = empty_bus();
    let old_ptr = 0x0100usize;
    let new_ptr = 0x0200usize;
    let (old_pos, old_ctl) = sprite_control_words(0x2C, 0x30, 0x0083);
    let (new_pos, new_ctl) = sprite_control_words(0x2C, 0x30, 0x00A1);
    write_chip_word(&mut bus, old_ptr, old_pos);
    write_chip_word(&mut bus, old_ptr + 2, old_ctl);
    write_chip_word(&mut bus, old_ptr + 4, 0x1111);
    write_chip_word(&mut bus, old_ptr + 6, 0x2222);
    write_chip_word(&mut bus, new_ptr, new_pos);
    write_chip_word(&mut bus, new_ptr + 2, new_ctl);
    write_chip_word(&mut bus, new_ptr + 4, 0xAAAA);
    write_chip_word(&mut bus, new_ptr + 6, 0xBBBB);

    bus.current_frame_render_base.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.sprite_dma_frame_start_ptr[0] = old_ptr as u32;
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: PAL_SPRITE_DMA_FIRST_ACTIVE_VPOS - 1,
        hpos: 0,
        offset: 0x120,
        value: (new_ptr >> 16) as u16,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: PAL_SPRITE_DMA_FIRST_ACTIVE_VPOS - 1,
        hpos: 0x0A,
        offset: 0x122,
        value: new_ptr as u16,
        source: BeamWriteSource::Copper,
    });

    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.capture_current_frame_display_start();
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].hstart, 0x00A1);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
}

#[test]
fn post_vertical_blank_sprite_pointer_write_retargets_pending_descriptor() {
    let mut bus = empty_bus();
    let descriptor_ptr = 0x0100usize;
    let data_ptr = 0x0200usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x30, 0x0083);
    write_chip_word(&mut bus, descriptor_ptr, pos);
    write_chip_word(&mut bus, descriptor_ptr + 2, ctl);
    write_chip_word(&mut bus, descriptor_ptr + 4, 0x1111);
    write_chip_word(&mut bus, descriptor_ptr + 6, 0x2222);
    write_chip_word(&mut bus, data_ptr, 0xAAAA);
    write_chip_word(&mut bus, data_ptr + 2, 0xBBBB);

    bus.current_frame_render_base.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.sprite_dma_frame_start_ptr[0] = descriptor_ptr as u32;
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: PAL_SPRITE_DMA_FIRST_ACTIVE_VPOS + 11,
        hpos: SPRITE_DMA_SLOT1_HPOS[0],
        offset: 0x120,
        value: (data_ptr >> 16) as u16,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: PAL_SPRITE_DMA_FIRST_ACTIVE_VPOS + 11,
        hpos: SPRITE_DMA_SLOT1_HPOS[0] + 2,
        offset: 0x122,
        value: data_ptr as u16,
        source: BeamWriteSource::Copper,
    });

    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.capture_current_frame_display_start();
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].hstart, 0x0083);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
}

#[test]
fn manual_sprite_control_write_fetches_data_from_sprpt() {
    let mut bus = empty_bus();
    let data_ptr = 0x0200usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2E, 0x0083);
    write_chip_word(&mut bus, data_ptr, 0xAAAA);
    write_chip_word(&mut bus, data_ptr + 2, 0xBBBB);
    write_chip_word(&mut bus, data_ptr + 4, 0xCCCC);
    write_chip_word(&mut bus, data_ptr + 6, 0xDDDD);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = data_ptr as u32;
    bus.display_dma_sprpt[0] = data_ptr as u32;

    bus.agnus.vpos = 0x28;
    bus.agnus.hpos = 0;
    assert!(!bus.write_custom_word_from(0x140, pos, BeamWriteSource::Copper));
    assert!(!bus.write_custom_word_from(0x142, ctl, BeamWriteSource::Copper));

    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);
    bus.agnus.vpos = 0x2D;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert!(bus.frame_sprite_dma_observed());
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].sprite, 0);
    assert_eq!(lines[0].beam_y, 0x2C);
    assert_eq!(lines[0].hstart, 0x0083);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
    assert_eq!(lines[1].beam_y, 0x2D);
    assert_eq!(lines[1].data, 0xCCCC);
    assert_eq!(lines[1].datb, 0xDDDD);
}

#[test]
fn pending_register_control_sprite_pointer_write_retargets_data_stream() {
    let mut bus = empty_bus();
    let old_data_ptr = 0x0200usize;
    let new_data_ptr = 0x0300usize;
    let (pos, ctl) = sprite_control_words(0x40, 0x42, 0x0101);
    write_chip_word(&mut bus, old_data_ptr, 0x1111);
    write_chip_word(&mut bus, old_data_ptr + 2, 0x2222);
    write_chip_word(&mut bus, new_data_ptr, 0xAAAA);
    write_chip_word(&mut bus, new_data_ptr + 2, 0xBBBB);
    write_chip_word(&mut bus, new_data_ptr + 4, 0xCCCC);
    write_chip_word(&mut bus, new_data_ptr + 6, 0xDDDD);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.display_dma_sprpt[0] = old_data_ptr as u32;
    bus.denise.sprpt[0] = old_data_ptr as u32;

    bus.agnus.vpos = 0x20;
    bus.agnus.hpos = 0;
    assert!(!bus.write_custom_word_from(0x140, pos, BeamWriteSource::Copper));
    assert!(!bus.write_custom_word_from(0x142, ctl, BeamWriteSource::Copper));

    bus.agnus.vpos = 0x24;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0];
    let _ = bus.write_custom_word_from(0x120, (new_data_ptr >> 16) as u16, BeamWriteSource::Copper);
    let _ = bus.write_custom_word_from(0x122, new_data_ptr as u16, BeamWriteSource::Copper);

    bus.agnus.vpos = 0x40;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);
    bus.agnus.vpos = 0x41;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].hstart, 0x0101);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
    assert_eq!(lines[1].hstart, 0x0101);
    assert_eq!(lines[1].data, 0xCCCC);
    assert_eq!(lines[1].datb, 0xDDDD);
}

#[test]
fn pending_descriptor_sprite_pointer_write_retargets_data_stream() {
    let mut bus = empty_bus();
    let old_ptr = 0x0200usize;
    let new_data_ptr = 0x0300usize;
    let (pos, ctl) = sprite_control_words(0x60, 0x62, 0x0101);
    write_chip_word(&mut bus, old_ptr, pos);
    write_chip_word(&mut bus, old_ptr + 2, ctl);
    write_chip_word(&mut bus, old_ptr + 4, 0x1111);
    write_chip_word(&mut bus, old_ptr + 6, 0x2222);
    write_chip_word(&mut bus, new_data_ptr, 0xAAAA);
    write_chip_word(&mut bus, new_data_ptr + 2, 0xBBBB);
    write_chip_word(&mut bus, new_data_ptr + 4, 0xCCCC);
    write_chip_word(&mut bus, new_data_ptr + 6, 0xDDDD);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = old_ptr as u32;
    bus.display_dma_sprpt[0] = old_ptr as u32;

    sprite_fetch_control_words_at_reset_line(&mut bus);
    let pending = bus.display_dma_sprite_state[0];
    assert_eq!(pending.vstrt, 0x60);
    assert!(!pending.dma_enabled);

    bus.agnus.vpos = 0x30;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0];
    let _ = bus.write_custom_word_from(0x120, (new_data_ptr >> 16) as u16, BeamWriteSource::Copper);
    let _ = bus.write_custom_word_from(0x122, new_data_ptr as u16, BeamWriteSource::Copper);

    bus.agnus.vpos = 0x60;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);
    bus.agnus.vpos = 0x61;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].hstart, 0x0101);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
    assert_eq!(lines[1].data, 0xCCCC);
    assert_eq!(lines[1].datb, 0xDDDD);
}

#[test]
fn armed_pointer_reload_before_vstart_fetches_descriptor_words() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0200usize;
    let (pos, ctl) = sprite_control_words(0x40, 0x42, 0x0101);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0xAAAA);
    write_chip_word(&mut bus, sprite_ptr + 6, 0xBBBB);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.diwstrt = (0x2C << 8) | 0x0081;
    bus.denise.diwstop = (0x80 << 8) | 0x00C1;

    // Reload SPRxPT during the vertical blank; the reset-line control-word
    // fetch consumes it.
    bus.agnus.vpos = 0x10;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0];
    let _ = bus.write_custom_word_from(0x120, (sprite_ptr >> 16) as u16, BeamWriteSource::Copper);
    let _ = bus.write_custom_word_from(0x122, sprite_ptr as u16, BeamWriteSource::Copper);

    sprite_fetch_control_words_at_reset_line(&mut bus);

    bus.agnus.vpos = 0x40;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].hstart, 0x0101);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
}

#[test]
fn after_slot_armed_sprite_pointer_write_seeds_dma_data_stream() {
    let mut bus = empty_bus();
    let data_ptr = 0x0300usize;
    let (pos, ctl) = sprite_control_words(0x40, 0x44, 0x0101);
    write_chip_word(&mut bus, data_ptr, 0xAAAA);
    write_chip_word(&mut bus, data_ptr + 2, 0xBBBB);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x40;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0];
    let _ = bus.write_custom_word_from(0x140, pos, BeamWriteSource::Cpu);
    let _ = bus.write_custom_word_from(0x142, ctl, BeamWriteSource::Cpu);
    bus.denise.spr_armed[0] = true;

    let _ = bus.write_custom_word_from(0x120, (data_ptr >> 16) as u16, BeamWriteSource::Copper);
    let _ = bus.write_custom_word_from(0x122, data_ptr as u16, BeamWriteSource::Copper);
    bus.agnus.vpos = 0x41;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].hstart, 0x0101);
    assert_eq!(lines[0].beam_y, 0x41);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
}

#[test]
fn active_sprite_control_rewrite_preserves_descriptor_data_origin() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x30, 0x0083);
    let (moved_pos, moved_ctl) = sprite_control_words(0x2D, 0x30, 0x0091);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 10, 0x4444);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    bus.agnus.vpos = 0x2D;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 8;
    assert!(!bus.write_custom_word_from(0x140, moved_pos, BeamWriteSource::Copper));
    assert!(!bus.write_custom_word_from(0x142, moved_ctl, BeamWriteSource::Copper));

    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert!(bus.frame_sprite_dma_observed());
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].data, 0x1111);
    assert_eq!(lines[0].datb, 0x2222);
    assert_eq!(lines[1].beam_y, 0x2D);
    assert_eq!(lines[1].hstart, 0x0091);
    assert_eq!(lines[1].data, 0x3333);
    assert_eq!(lines[1].datb, 0x4444);
}

#[test]
fn sprite_pointer_write_after_pair_slot_seeds_next_descriptor_fetch() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x000C); // SPR32 | SPAGEM: 64-bit sprite fetches.

    let old_ptr = 0x0100usize;
    let new_ptr = 0x0200usize;
    let (old_pos, old_ctl) = sprite_control_words(0x2C, 0x30, 0x0083);
    let (new_pos, new_ctl) = sprite_control_words(0x2C, 0x30, 0x00C1);
    write_chip_word(&mut bus, old_ptr, old_pos);
    write_chip_word(&mut bus, old_ptr + 8, old_ctl);
    write_chip_word(&mut bus, old_ptr + 16, 0x1111);
    write_chip_word(&mut bus, old_ptr + 24, 0x2222);
    write_chip_word(&mut bus, new_ptr, new_pos);
    write_chip_word(&mut bus, new_ptr + 8, new_ctl);
    for w in 0..4 {
        write_chip_word(&mut bus, new_ptr + 16 + w * 2, 0xA000 + w as u16);
        write_chip_word(&mut bus, new_ptr + 24 + w * 2, 0xB000 + w as u16);
    }

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[2] = old_ptr as u32;
    bus.display_dma_sprpt[2] = old_ptr as u32;

    let slot = SPRITE_DMA_SLOT1_HPOS[2];
    bus.agnus.vpos = 0;
    bus.agnus.hpos = slot - 1;
    bus.advance_chipset(4);
    let _ = bus.write_custom_word_from(0x128, (new_ptr >> 16) as u16, BeamWriteSource::Copper);
    let _ = bus.write_custom_word_from(0x12A, new_ptr as u16, BeamWriteSource::Copper);

    // The reset-line control fetch consumes the rewritten pointer.
    sprite_fetch_control_words_at_reset_line(&mut bus);

    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = slot - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert!(bus.frame_sprite_dma_observed());
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].sprite, 2);
    assert_eq!(lines[0].beam_y, 0x2C);
    assert_eq!(lines[0].hstart, 0x00C1);
    assert_eq!(lines[0].data, 0xA000);
    assert_eq!(lines[0].data_ext, [0xA001, 0xA002, 0xA003]);
    assert_eq!(lines[0].datb, 0xB000);
    assert_eq!(lines[0].datb_ext, [0xB001, 0xB002, 0xB003]);
}

/// An inverted vertical pair (vstop < vstart) does not disable a sprite:
/// Agnus arms it at vstart and, since the vstop comparator already passed,
/// keeps fetching data to the bottom of the frame instead of terminating.
/// Previously vstop<vstart killed sprites that deliberately reuse the same
/// fetched strip across the remaining field.
#[test]
fn sprite_dma_inverted_vstop_refetches_control_words_on_vstop_line() {
    // An inverted vertical pair (vstop < vstart) does not disable or clamp
    // the sprite: the vstop comparator simply fires first, and that line's
    // DMA slots consume the following words as the next POS/CTL control
    // pair (vAmiga semantics). Software that shows full-height strips this
    // way keeps rewriting SPRxPOS/SPRxCTL per line, which the register
    // pokes model directly.
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x20, 0x0083); // vstop < vstart
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0xAAAA);
    write_chip_word(&mut bus, sprite_ptr + 6, 0xBBBB);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    let loaded = bus.display_dma_sprite_state[0];
    assert_eq!(loaded.vstrt, 0x2C);
    assert_eq!(loaded.vstop, 0x20);

    // The vstop line's slots (an off-screen line here, so driven the way
    // the pre-display replay does) fetch the data words as the next
    // POS/CTL.
    let emitted = bus.captured_sprite_line_at(0, 0x20);
    assert!(emitted.is_none(), "the control-fetch line displays nothing");

    let state = bus.display_dma_sprite_state[0];
    assert_eq!(state.pos, 0xAAAA);
    assert_eq!(state.ctl, 0xBBBB);
    assert_eq!(
        bus.display_dma_sprpt[0],
        sprite_ptr as u32 + 8,
        "the control refetch advances SPRxPT past the consumed words"
    );
    assert!(bus.frame_captured_sprite_lines().is_empty());
}

/// Plan 3.4: FMODE SPR32/SPAGEM widen the sprite fetch. The descriptor
/// strides scale with the quantum (POS in the first word of the first
/// wide fetch, CTL in the first word of the second) and each line
/// carries 2/4 words per channel.
#[test]
fn fmode_wide_sprite_dma_captures_extension_words() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x000C); // SPR32 | SPAGEM = 64-bit sprites

    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    // Control fetch pair: POS at +0, CTL at +8 (first word of the
    // second 64-bit fetch); line data starts at +16.
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 8, ctl);
    for w in 0..4 {
        write_chip_word(&mut bus, sprite_ptr + 16 + w * 2, 0xA000 + w as u16);
        write_chip_word(&mut bus, sprite_ptr + 24 + w * 2, 0xB000 + w as u16);
    }

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].width_words, 4);
    assert_eq!(lines[0].data, 0xA000);
    assert_eq!(lines[0].data_ext, [0xA001, 0xA002, 0xA003]);
    assert_eq!(lines[0].datb, 0xB000);
    assert_eq!(lines[0].datb_ext, [0xB001, 0xB002, 0xB003]);
}

#[test]
fn fmode_page_sprite_dma_observer_reports_only_driven_addresses() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x0008); // SPAGEM: both words alias to the group base.

    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 4, ctl);
    write_chip_word(&mut bus, sprite_ptr + 8, 0xAAAA);
    write_chip_word(&mut bus, sprite_ptr + 12, 0xBBBB);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;
    sprite_fetch_control_words_at_reset_line(&mut bus);
    assert_eq!(bus.display_dma_sprpt[0], sprite_ptr as u32 + 8);

    // SPAGEM drives +8 twice, then advances to +12. It never drives +10,
    // even though the logical 32-bit fetch consumes that pointer width.
    bus.set_ui_mem_watches(&[(sprite_ptr + 10) as u32]);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    assert!(bus.take_ui_mem_reads().is_empty());
    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1, "the watched data fetch must have run");
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].data_ext[0], 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
    assert_eq!(lines[0].datb_ext[0], 0xBBBB);
}

/// FMODE SSCAN2 doubles each fetched sprite data line across two display
/// lines, and a chained descriptor starts after the halved data block.
#[test]
fn fmode_sscan2_sprite_dma_doubles_each_data_line() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_fmode(0x8000); // SSCAN2

    let sprite_ptr = 0x0100usize;
    // POS.SH10 opts this channel into doubling (four lines from two rows).
    let (pos, ctl) = sprite_control_words(0x2C, 0x30, 0x0183);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 10, 0x4444);
    // Chained descriptor immediately after the two data lines.
    let (pos2, ctl2) = sprite_control_words(0x33, 0x35, 0x0091);
    write_chip_word(&mut bus, sprite_ptr + 12, pos2);
    write_chip_word(&mut bus, sprite_ptr + 14, ctl2);
    write_chip_word(&mut bus, sprite_ptr + 16, 0x5555);
    write_chip_word(&mut bus, sprite_ptr + 18, 0x6666);
    write_chip_word(&mut bus, sprite_ptr + 20, 0x7777);
    write_chip_word(&mut bus, sprite_ptr + 22, 0x8888);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    for vpos in 0x2C..=0x34u32 {
        bus.agnus.vpos = vpos;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.advance_chipset(4);
        if [0x2d, 0x2f, 0x34].contains(&vpos) {
            assert_eq!(
                bus.sprite_slot_active_at(SPRITE_DMA_SLOT1_HPOS[0]),
                vpos == 0x34
            );
        }
    }

    let lines = bus.frame_captured_sprite_lines();
    let words: Vec<(i32, u16, u16)> = lines
        .iter()
        .map(|line| (line.beam_y, line.data, line.datb))
        .collect();
    assert_eq!(
        words,
        vec![
            (0x2C, 0x1111, 0x2222),
            (0x2D, 0x1111, 0x2222),
            (0x2E, 0x3333, 0x4444),
            (0x2F, 0x3333, 0x4444),
            (0x33, 0x5555, 0x6666),
            (0x34, 0x7777, 0x8888),
        ]
    );
}

#[test]
fn fmode_sscan2_masks_sprite_horizontal_comparator_high_bit() {
    assert_eq!(sprite_hstart_for_fmode(0x165, 0), 0x165);
    assert_eq!(sprite_hstart_for_fmode(0x165, 0x8000), 0x065);
    assert_eq!(sprite_hstart_for_fmode(0x080, 0x8000), 0x080);

    let line = CapturedSpriteLine {
        sprite: 0,
        hstart: 0x165,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: 42,
        data: 0x8000,
        datb: 0,
        data_ext: [0; 3],
        datb_ext: [0; 3],
        width_words: 1,
        attached: false,
    };
    let timeline = super::SpriteDmaMatchTimeline::new(0x8000, std::iter::empty());
    let sources = super::live_sprite_collision_sources_with_beam_gated_odd(&[line], 42, &timeline);
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0].hstart, 0x065);
    assert_eq!(sources[1].hstart, 0x165);
}

#[test]
fn sscan2_dma_matches_use_fmode_at_each_beam_position() {
    let line = CapturedSpriteLine {
        sprite: 4,
        hstart: 159,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: 42,
        data: 0x8000,
        datb: 0,
        data_ext: [0; 3],
        datb_ext: [0; 3],
        width_words: 1,
        attached: false,
    };
    let events = [
        BeamRegisterWrite {
            vpos: 43,
            hpos: 0,
            offset: 0x1FC,
            value: 0x800C,
            source: BeamWriteSource::Copper,
        },
        BeamRegisterWrite {
            vpos: 43,
            hpos: 180,
            offset: 0x1FC,
            value: 0x000C,
            source: BeamWriteSource::Copper,
        },
    ];
    let timeline = super::SpriteDmaMatchTimeline::new(0, &events);
    assert_eq!(timeline.match_hstarts(&line), [Some(159), None]);
    let next = CapturedSpriteLine { beam_y: 43, ..line };
    assert_eq!(timeline.match_hstarts(&next), [Some(159), None]);

    let always_on = super::SpriteDmaMatchTimeline::new(0x800C, std::iter::empty());
    assert_eq!(always_on.match_hstarts(&line), [Some(159), Some(415)]);
    let enable_between_matches = BeamRegisterWrite {
        vpos: 42,
        hpos: 180,
        ..events[0]
    };
    let timeline = super::SpriteDmaMatchTimeline::new(0, &[enable_between_matches]);
    assert_eq!(timeline.match_hstarts(&line), [Some(159), Some(415)]);
    let timeline = super::SpriteDmaMatchTimeline::new(0, &events);
    assert_eq!(
        super::live_sprite_collision_sources_with_beam_gated_odd(&[next], 43, &timeline).len(),
        1
    );
}

#[test]
fn sscan2_live_collision_repeat_obeys_same_line_sprite_arming() {
    let line = CapturedSpriteLine {
        sprite: 4,
        hstart: 159,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: 42,
        data: 0x8000,
        datb: 0,
        data_ext: [0; 3],
        datb_ext: [0; 3],
        width_words: 1,
        attached: false,
    };
    let disarm = BeamRegisterWrite {
        vpos: 42,
        hpos: 180,
        offset: 0x162, // SPR4CTL, between the first and repeated matches.
        value: 0,
        source: BeamWriteSource::Copper,
    };
    let timeline = super::SpriteDmaMatchTimeline::new(0x800C, &[disarm]);
    let sources = super::live_sprite_collision_sources_with_beam_gated_odd(&[line], 42, &timeline);
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].hstart, 159);

    let rearm = BeamRegisterWrite {
        hpos: 190,
        offset: 0x164, // SPR4DATA
        ..disarm
    };
    let timeline = super::SpriteDmaMatchTimeline::new(0x800C, &[disarm, rearm]);
    assert_eq!(
        super::live_sprite_collision_sources_with_beam_gated_odd(&[line], 42, &timeline).len(),
        2
    );
}

/// Frame geometry latches at the frame wrap: a standard frame reports
/// the fixed canvas (FB_HEIGHT rows, 227-cck lines); a VARBEAMEN frame
/// reports the programmable scan derived from HTOTAL/VTOTAL and the
/// programmable vertical blank. The renderer-facing accessor describes
/// the completed frame, so the programmable values appear one wrap
/// after the registers are programmed.
#[test]
fn frame_geometry_latches_programmable_scan_at_frame_wrap() {
    use crate::chipset::agnus::{BEAMCON0_PAL, BEAMCON0_VARBEAMEN, BEAMCON0_VARVBEN};
    use crate::video::FB_HEIGHT;

    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ecs8373);

    let standard = bus.frame_geometry();
    assert!(!standard.programmable);
    assert_eq!(standard.visible_lines, FB_HEIGHT);
    assert_eq!(standard.line_cck, 227);
    assert_eq!(standard.frame_lines, PAL_LINES);
    assert_eq!(standard.visible_start_vpos, RENDER_VISIBLE_START_VPOS);

    // Programmable 31 kHz scan.
    bus.agnus.write_htotal(113);
    bus.agnus.write_vtotal(625);
    bus.agnus
        .write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN | BEAMCON0_VARVBEN);
    bus.agnus.write_vbstrt(613);
    bus.agnus.write_vbstop(44);

    // The frame in progress when the registers were written still
    // reports standard geometry...
    bus.begin_new_beam_frame();
    assert!(!bus.frame_geometry().programmable);

    // ...and the first frame that starts under the programmable beam
    // reports the programmable scan once it completes.
    bus.begin_new_beam_frame();
    let geometry = bus.frame_geometry();
    assert!(geometry.programmable);
    assert_eq!(geometry.visible_start_vpos, 44);
    assert_eq!(geometry.visible_lines, 569);
    assert_eq!(geometry.line_cck, 114);
    assert_eq!(geometry.frame_lines, 626);
}

/// One field of [`laced_dblpal_glass`]: its long-frame latch, line count,
/// captured rows and presentation glass.
#[derive(Debug)]
struct LacedField {
    long: bool,
    frame_lines: u32,
    rows: usize,
    glass: Option<(i32, u32)>,
}

/// Run four fields of the AmigaOS DblPAL constellation, interlaced, with
/// the given programmed vertical blank (VARVBEN when `vblank` is Some).
fn laced_dblpal_glass(vblank: Option<(u16, u16)>) -> Vec<LacedField> {
    use crate::chipset::agnus::{BEAMCON0_PAL, BEAMCON0_VARBEAMEN, BEAMCON0_VARVBEN};
    const BEAMCON0_VARVSYEN: u16 = 1 << 9;

    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_htotal(0x81);
    bus.agnus.write_vtotal(0x23D);
    bus.agnus.write_vsstrt(0x07);
    bus.agnus.write_vsstop(0x0E);
    let mut beamcon0 = BEAMCON0_PAL | BEAMCON0_VARBEAMEN | BEAMCON0_VARVSYEN;
    if let Some((vbstrt, vbstop)) = vblank {
        bus.agnus.write_vbstrt(vbstrt);
        bus.agnus.write_vbstop(vbstop);
        beamcon0 |= BEAMCON0_VARVBEN;
    }
    bus.agnus.write_beamcon0(beamcon0);
    bus.denise.bplcon0 = 0x0004; // LACE

    let mut seen = Vec::new();
    for _ in 0..4 {
        bus.begin_new_beam_frame();
        let geometry = bus.current_frame_geometry;
        assert!(geometry.programmable && geometry.lace);
        seen.push(LacedField {
            long: bus.agnus.lof,
            frame_lines: geometry.frame_lines,
            rows: geometry.visible_lines,
            glass: bus.current_frame_presentation_v_window,
        });
    }
    let long = seen.iter().filter(|field| field.long).count();
    assert_eq!(long, 2, "{seen:?}");
    assert!(
        seen.iter()
            .all(|field| field.frame_lines == if field.long { 0x23F } else { 0x23E }),
        "{seen:?}"
    );
    seen
}

/// The long field of an interlaced programmable scan is one line longer
/// than the short one. Both fields must still present the same number of
/// glass rows, or the deinterlacer would see two different scans and stop
/// weaving them into one picture.
#[test]
fn laced_programmable_fields_present_the_same_glass_rows() {
    // The AmigaOS DblPAL blank: the captured field is the unblanked window,
    // VBSTOP $16 to VBSTRT $23E (past the short field's end), and so is the
    // glass, on both fields.
    let seen = laced_dblpal_glass(Some((0x23E, 0x16)));
    assert!(
        seen.iter().all(|field| field.rows == 0x23E - 0x16),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .all(|field| field.glass == Some((0, 0x23E - 0x16))),
        "{seen:?}"
    );

    // An unblanked window that wraps through the frame top (VBSTRT $02
    // before VBSTOP $20, the blank still enclosing the sync) takes in the
    // long field's extra last line: the glass takes the long field's rows
    // on both fields.
    let seen = laced_dblpal_glass(Some((0x02, 0x20)));
    let long_rows: usize = 0x23F - 0x20 + 0x02;
    assert!(
        seen.iter()
            .all(|field| field.rows == if field.long { long_rows } else { long_rows - 1 }),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .all(|field| field.glass == Some((0, long_rows as u32))),
        "{seen:?}"
    );

    // A blank clear of the sync pulse is not the retrace interval: the
    // glass stays anchored at the sync, the captured field placed below it.
    let seen = laced_dblpal_glass(Some((0x10, 0x30)));
    assert!(
        seen.iter()
            .all(|field| field.glass == Some((0x30 - 0x0E, 0x23E - 7))),
        "{seen:?}"
    );

    // No programmed blank: the sync-anchored glass, 574 lines less the
    // seven of vertical sync, for both fields.
    let seen = laced_dblpal_glass(None);
    assert!(
        seen.iter()
            .all(|field| field.glass == Some((-0x0E, 0x23E - 7))),
        "{seen:?}"
    );
}

/// A programmable scan's horizontal glass is its unblanked line when the
/// picture takes a programmed blank enclosing the sync pulse, and the
/// sync-to-sync line otherwise. The AmigaOS DblNTSC constellation: a
/// 130-colour-clock line, sync $0B..$15 inside blank $01..$21, so the
/// unblanked span runs from colour clock 33 to 131 -- 98 colour clocks,
/// 392 framebuffer pixels from x = 8 (the capture starts at colour clock
/// 31). A 640-pixel super-hires screen fills 80 of them; the sync-anchored
/// line would give it 80 of 120.
#[test]
fn programmable_glass_spans_the_unblanked_line() {
    use crate::chipset::agnus::{BEAMCON0_BLANKEN, BEAMCON0_VARBEAMEN, BEAMCON0_VARHSYEN};

    let dblntsc = |hblank: (u16, u16), extblken: bool, varhsyen: bool| {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        bus.agnus.write_htotal(0x81);
        bus.agnus.write_vtotal(0x1DD);
        bus.agnus.write_hsstrt(0x0B);
        bus.agnus.write_hsstop(0x15);
        bus.agnus.write_hbstrt(hblank.0);
        bus.agnus.write_hbstop(hblank.1);
        let sync = if varhsyen { BEAMCON0_VARHSYEN } else { 0 };
        bus.agnus
            .write_beamcon0(BEAMCON0_VARBEAMEN | BEAMCON0_BLANKEN | sync);
        bus.denise.bplcon0 = BPLCON0_ECSENA;
        bus.denise.bplcon3 = if extblken { BPLCON3_EXTBLKEN } else { 0 };
        bus.begin_new_beam_frame();
        bus.begin_new_beam_frame();
        assert!(bus.current_frame_geometry.programmable);
        assert_eq!(bus.current_frame_geometry.line_cck, 130);
        bus.current_frame_presentation_h_window
    };

    assert_eq!(dblntsc((0x01, 0x21), true, true), Some((8, 392)));
    // A blank that starts after it stops wraps through the line start and
    // leaves the span between unblanked: colour clocks 24..120.
    assert_eq!(dblntsc((0x78, 0x18), true, true), Some((-28, 384)));
    // The sync-anchored line, less the pulse's ten colour clocks, when the
    // picture ignores the blank (no BPLCON3.EXTBLKEN)...
    assert_eq!(dblntsc((0x01, 0x21), false, true), Some((-40, 480)));
    // ...or the blank is not the retrace interval around the sync pulse:
    // a slit in the picture, or one that leaves part of the pulse clear.
    assert_eq!(dblntsc((0x60, 0x61), true, true), Some((-40, 480)));
    assert_eq!(dblntsc((0x78, 0x0E), true, true), Some((-40, 480)));
    // No programmed sync: neither window, the whole line maps time-linearly.
    assert_eq!(dblntsc((0x01, 0x21), true, false), None);
}

/// A DblNTSC scan (HTOTAL $81, VTOTAL $1DD) with a programmed sync pulse
/// at colour clocks $0B..$15 and a blank $01..$21 around it, the blank
/// reaching the picture (ECSENA and EXTBLKEN), run on to the first frame
/// latched as programmable. Its glass is the unblanked span (8, 392) when a
/// frame's retraces run under the blank and the sync-anchored line
/// (-40, 480) otherwise.
fn programmable_blank_glass_bus() -> Bus {
    use crate::chipset::agnus::{BEAMCON0_BLANKEN, BEAMCON0_VARBEAMEN, BEAMCON0_VARHSYEN};
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.agnus.write_htotal(0x81);
    bus.agnus.write_vtotal(0x1DD);
    bus.agnus.write_hsstrt(0x0B);
    bus.agnus.write_hsstop(0x15);
    bus.agnus.write_hbstrt(0x01);
    bus.agnus.write_hbstop(0x21);
    bus.agnus
        .write_beamcon0(BEAMCON0_VARBEAMEN | BEAMCON0_BLANKEN | BEAMCON0_VARHSYEN);
    bus.denise.bplcon0 = BPLCON0_ECSENA;
    bus.denise.bplcon3 = BPLCON3_EXTBLKEN;
    run_to_programmable_blank_glass_wrap(&mut bus);
    assert!(bus.current_frame_geometry.programmable);
    bus
}

const PROGRAMMABLE_BLANK_GLASS: Option<(i32, u32)> = Some((8, 392));
const PROGRAMMABLE_SYNC_GLASS: Option<(i32, u32)> = Some((-40, 480));
/// BPLCON3 as a Copper list selecting AGA palette bank 7 writes it: bank 7
/// and border blank, EXTBLKEN clear.
const BPLCON3_BANK7_BRDRBLNK: u16 = 0xE020;

/// Step the beam a colour clock at a time to horizontal position `hpos`.
fn step_programmable_blank_glass_to_hpos(bus: &mut Bus, hpos: u32) {
    while bus.agnus.hpos != hpos {
        bus.advance_chipset(1);
    }
}

/// Step the beam to the next frame wrap, stopping at its first colour clock.
fn run_to_programmable_blank_glass_wrap(bus: &mut Bus) {
    let frames = bus.emulated_frames;
    while bus.emulated_frames == frames {
        bus.advance_chipset(1);
    }
    assert_eq!((bus.agnus.vpos, bus.agnus.hpos), (0, 0));
}

/// The picture's programmed blank counts for the glass on any line of the
/// frame, not only at the wrap. An AGA Copper list that selects a palette
/// bank writes the whole of BPLCON3, so a menu setting colour 255 on each
/// text line clears EXTBLKEN from there to the end of the frame. The lines
/// above still retraced under the blank, so the DblNTSC glass stays the
/// unblanked span; a whole frame without the blank brings back the
/// sync-anchored line.
#[test]
fn programmable_glass_keeps_a_blank_cleared_partway_down_the_frame() {
    let mut bus = programmable_blank_glass_bus();
    run_to_programmable_blank_glass_wrap(&mut bus);
    assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_BLANK_GLASS);

    bus.advance_chipset(20 * 130);
    bus.denise.bplcon3 = BPLCON3_BANK7_BRDRBLNK;
    run_to_programmable_blank_glass_wrap(&mut bus);
    assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_BLANK_GLASS);

    run_to_programmable_blank_glass_wrap(&mut bus);
    assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_SYNC_GLASS);
}

/// Each completed field presents the glass its own retraces set, not the
/// one the field before it left: fields that alternate between taking the
/// blank and not present the unblanked span and the sync-anchored line in
/// step with them.
#[test]
fn programmable_glass_belongs_to_the_field_that_took_the_blank() {
    let mut bus = programmable_blank_glass_bus();
    for blanked in [true, false, true, false] {
        bus.denise.bplcon3 = if blanked {
            BPLCON3_EXTBLKEN
        } else {
            BPLCON3_BANK7_BRDRBLNK
        };
        run_to_programmable_blank_glass_wrap(&mut bus);
        let expected = if blanked {
            PROGRAMMABLE_BLANK_GLASS
        } else {
            PROGRAMMABLE_SYNC_GLASS
        };
        assert_eq!(bus.frame_presentation_h_window(), expected);
    }
}

/// The glass samples the blank where the retrace runs, at the programmed
/// sync pulse, not where the line counter rolls over. EXTBLKEN set late in
/// each line and cleared again as the next begins never covers a retrace;
/// set as each line begins and cleared past the sync it covers every one.
#[test]
fn programmable_glass_samples_the_blank_at_the_retrace() {
    let mut bus = programmable_blank_glass_bus();
    bus.denise.bplcon3 = BPLCON3_BANK7_BRDRBLNK;
    run_to_programmable_blank_glass_wrap(&mut bus);

    for _ in 0..2 {
        let frames = bus.emulated_frames;
        while bus.emulated_frames == frames {
            step_programmable_blank_glass_to_hpos(&mut bus, 112);
            bus.denise.bplcon3 = BPLCON3_EXTBLKEN;
            step_programmable_blank_glass_to_hpos(&mut bus, 0);
            bus.denise.bplcon3 = BPLCON3_BANK7_BRDRBLNK;
        }
        assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_SYNC_GLASS);
    }

    for _ in 0..2 {
        let frames = bus.emulated_frames;
        while bus.emulated_frames == frames {
            bus.denise.bplcon3 = BPLCON3_EXTBLKEN;
            step_programmable_blank_glass_to_hpos(&mut bus, 40);
            bus.denise.bplcon3 = BPLCON3_BANK7_BRDRBLNK;
            step_programmable_blank_glass_to_hpos(&mut bus, 0);
        }
        assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_BLANK_GLASS);
    }
}

/// A blank programmed away from the sync pulse later in the frame is a
/// slit in the picture: it neither replaces the retrace blank the frame's
/// earlier lines took nor, as the live blank, hides that one.
#[test]
fn programmable_glass_keeps_the_retrace_blank_over_a_later_slit() {
    let mut bus = programmable_blank_glass_bus();
    run_to_programmable_blank_glass_wrap(&mut bus);
    bus.advance_chipset(20 * 130);
    bus.agnus.write_hbstrt(0x60);
    bus.agnus.write_hbstop(0x68);
    bus.advance_chipset(20 * 130);
    assert_eq!(
        bus.compute_presentation_h_window(),
        PROGRAMMABLE_BLANK_GLASS
    );
    run_to_programmable_blank_glass_wrap(&mut bus);
    assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_BLANK_GLASS);

    run_to_programmable_blank_glass_wrap(&mut bus);
    assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_SYNC_GLASS);
}

/// The glass's blank history is emulated state, so a state taken at the
/// wrap rebuilds the window the uninterrupted run holds for the field
/// starting there, and the field after the load presents the blank its
/// first lines took although EXTBLKEN is clear at every wrap.
#[test]
fn programmable_glass_rebuilds_at_a_state_load_on_the_wrap() {
    let mut bus = programmable_blank_glass_bus();
    for _ in 0..2 {
        bus.denise.bplcon3 = BPLCON3_EXTBLKEN;
        bus.advance_chipset(20 * 130);
        bus.denise.bplcon3 = BPLCON3_BANK7_BRDRBLNK;
        run_to_programmable_blank_glass_wrap(&mut bus);
        assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_BLANK_GLASS);
    }

    let in_progress = bus.current_frame_presentation_h_window;
    bus.reset_transient_video_after_state_load();
    assert_eq!(bus.current_frame_presentation_h_window, in_progress);

    bus.denise.bplcon3 = BPLCON3_EXTBLKEN;
    bus.advance_chipset(20 * 130);
    bus.denise.bplcon3 = BPLCON3_BANK7_BRDRBLNK;
    run_to_programmable_blank_glass_wrap(&mut bus);
    assert_eq!(bus.frame_presentation_h_window(), PROGRAMMABLE_BLANK_GLASS);
}

/// The renderer draws the frame that just completed. If the next frame
/// programs a shorter VARBEAMEN scan before the host presents that
/// completed standard frame, the standard frame's bottom border still
/// belongs to the completed 313-line PAL field and must not be blanked
/// using the live shorter beam length.
#[test]
fn render_uses_completed_frame_line_count_for_bottom_border() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.current_frame_visible_start_vpos = 28;
    bus.refresh_frame_geometry_visible_start();
    bus.denise.palette.write_ocs(0, 0x0123);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.begin_new_beam_frame();

    bus.agnus.write_vtotal(298);
    bus.agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
    assert_eq!(bus.agnus.current_frame_lines(), 299);
    assert_eq!(bus.frame_lines(), PAL_LINES);

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(
        fb[(FB_HEIGHT - 1) * FB_WIDTH + (FB_WIDTH - 1)],
        rgb12_to_rgba8(0x0123)
    );
}

/// Save-state restore rebuilds transient render metadata from serialized
/// Agnus/Denise state. A restored standard PAL frame must keep the fixed
/// PAL frame end even if live Agnus has already been programmed for a
/// shorter VARBEAMEN frame.
#[test]
fn state_load_rebuilds_standard_frame_lines_from_fixed_video_standard() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.current_frame_visible_start_vpos = 28;
    bus.refresh_frame_geometry_visible_start();
    bus.current_frame_geometry.frame_lines = 0;
    bus.denise.palette.write_ocs(0, 0x0123);
    bus.current_frame_render_base = bus.capture_render_snapshot();

    bus.agnus.write_vtotal(298);
    bus.agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
    assert_eq!(bus.agnus.current_frame_lines(), 299);

    bus.reset_transient_video_after_state_load();
    assert_eq!(bus.frame_lines(), PAL_LINES);

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);

    assert_eq!(
        fb[(FB_HEIGHT - 1) * FB_WIDTH + (FB_WIDTH - 1)],
        rgb12_to_rgba8(0x0123)
    );
}

/// FMODE BSCAN2 makes both plane groups share one end-of-line modulo,
/// selected by line parity relative to DIWSTRT's vertical start.
#[test]
fn fmode_bscan2_selects_shared_modulo_by_line_parity() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.denise.bpl1mod = -40;
    bus.denise.bpl2mod = 8;
    bus.denise.diwstrt = 0x2C81;

    bus.agnus.write_fmode(0x4000); // BSCAN2
    assert_eq!(bus.display_dma_modulo_for_plane(0, 0x2C), -40);
    assert_eq!(bus.display_dma_modulo_for_plane(1, 0x2C), -40);
    assert_eq!(bus.display_dma_modulo_for_plane(0, 0x2D), 8);
    assert_eq!(bus.display_dma_modulo_for_plane(1, 0x2D), 8);

    bus.agnus.write_fmode(0);
    assert_eq!(bus.display_dma_modulo_for_plane(0, 0x2D), -40);
    assert_eq!(bus.display_dma_modulo_for_plane(1, 0x2D), 8);
}

#[test]
fn sprite_dma_capture_preserves_sprite_started_before_visible_area() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let vstart = RENDER_VISIBLE_START_VPOS as u16 - 2;
    let vstop = RENDER_VISIBLE_START_VPOS as u16 + 1;
    let (pos, ctl) = sprite_control_words(vstart, vstop, 0x0083);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 10, 0x4444);
    write_chip_word(&mut bus, sprite_ptr + 12, 0x5555);
    write_chip_word(&mut bus, sprite_ptr + 14, 0x6666);
    write_chip_word(&mut bus, sprite_ptr + 16, 0);
    write_chip_word(&mut bus, sprite_ptr + 18, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    // The offscreen sprite-DMA replay seeds from the frame-start DMACON and
    // the carried SPRxPT frontier (and replays $096/$120..$13F writes across
    // the span); mirror what begin_new_beam_frame records so SPREN and the
    // sprite pointer are live for the offscreen lines this sprite starts on.
    bus.current_frame_render_base.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.current_frame_render_base.sprpt[0] = sprite_ptr as u32;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = 0;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;
    bus.sprite_dma_frame_start_ptr[0] = sprite_ptr as u32;

    bus.capture_current_frame_display_start();
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].sprite, 0);
    assert_eq!(lines[0].beam_y, RENDER_VISIBLE_START_VPOS as i32);
    assert_eq!(lines[0].hstart, 0x0083);
    assert_eq!(lines[0].data, 0x5555);
    assert_eq!(lines[0].datb, 0x6666);
}

#[test]
fn pending_sprite_control_rewrite_preserves_descriptor_data_origin() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let vstart = RENDER_VISIBLE_START_VPOS as u16 + 10;
    let vstop = vstart + 1;
    let (pos, ctl) = sprite_control_words(vstart, vstop, 0x0083);
    let (moved_pos, moved_ctl) = sprite_control_words(vstart, vstop, 0x00A1);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0);
    write_chip_word(&mut bus, sprite_ptr + 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.current_frame_render_base.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.current_frame_render_base.sprpt[0] = sprite_ptr as u32;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = 0;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;
    bus.sprite_dma_frame_start_ptr[0] = sprite_ptr as u32;

    bus.capture_current_frame_display_start();

    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS + 2;
    bus.agnus.hpos = 0;
    assert!(!bus.write_custom_word_from(0x140, moved_pos, BeamWriteSource::Copper));
    assert!(!bus.write_custom_word_from(0x142, moved_ctl, BeamWriteSource::Copper));

    bus.agnus.vpos = vstart as u32;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].sprite, 0);
    assert_eq!(lines[0].beam_y, vstart as i32);
    assert_eq!(lines[0].hstart, 0x00A1);
    assert_eq!(lines[0].data, 0x1111);
    assert_eq!(lines[0].datb, 0x2222);
}

#[test]
fn early_sprite_reposition_preserves_line_start_match() {
    let mut bus = empty_bus();
    let ptr = 0x0100;
    let (pos, ctl) = sprite_control_words(0x2C, 0x120, 0x0080);
    write_chip_word(&mut bus, ptr, pos);
    write_chip_word(&mut bus, ptr + 2, ctl);
    write_chip_word(&mut bus, ptr + 4, 0x1111);
    write_chip_word(&mut bus, ptr + 6, 0x2222);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.display_dma_sprpt[0] = ptr as u32;
    sprite_fetch_control_words_at_reset_line(&mut bus);

    // The Copper supplies only horizontal coordinates on the very line
    // that starts DMA. Both writes precede sprite 0's first slot at $15.
    let (moved_pos, moved_ctl) = sprite_control_words(0, 0, 0x00A1);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 8;
    bus.write_custom_word_from(0x140, moved_pos, BeamWriteSource::Copper);
    bus.agnus.hpos = 12;
    bus.write_custom_word_from(0x142, moved_ctl, BeamWriteSource::Copper);
    bus.advance_chipset(12);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].hstart, 0x00A1);
    assert_eq!((lines[0].data, lines[0].datb), (0x1111, 0x2222));
    assert_eq!(bus.display_dma_sprpt[0], ptr as u32 + 8);
}

#[test]
fn early_sprite_ctl_write_preserves_line_stop_match() {
    let mut bus = empty_bus();
    let ptr = 0x0100;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0080);
    write_chip_word(&mut bus, ptr, pos);
    write_chip_word(&mut bus, ptr + 2, ctl);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.display_dma_sprpt[0] = ptr as u32;
    sprite_fetch_control_words_at_reset_line(&mut bus);
    assert!(bus.captured_sprite_line_at(0, 0x2C).is_some());

    // Moving VSTOP before the slots can prevent a control fetch, but
    // the line-start comparison has already switched off data DMA.
    bus.agnus.vpos = 0x2D;
    bus.agnus.hpos = 8;
    bus.write_custom_word_from(0x142, 0x3000, BeamWriteSource::Cpu);
    assert!(bus.captured_sprite_line_at(0, 0x2D).is_none());
    assert_eq!(bus.display_dma_sprpt[0], ptr as u32 + 8);
}

#[test]
fn active_sprite_pos_write_retimes_hstart_without_clearing_dma_stream() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x30, 0x0083);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 10, 0x4444);
    write_chip_word(&mut bus, sprite_ptr + 12, 0x5555);
    write_chip_word(&mut bus, sprite_ptr + 14, 0x6666);
    write_chip_word(&mut bus, sprite_ptr + 16, 0);
    write_chip_word(&mut bus, sprite_ptr + 18, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    // Rewriting SPRxPOS while DMA is already enabled changes the horizontal
    // comparator. It must not recompute the active descriptor from the
    // software-visible SPRxCTL value, which may not be the DMA-fetched CTL.
    let moved_pos = ((0x00A1 >> 1) & 0x00FF) as u16;
    bus.agnus.vpos = 0x2D;
    bus.agnus.hpos = 0;
    assert!(!bus.write_custom_word_from(0x140, moved_pos, BeamWriteSource::Copper));
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    bus.agnus.vpos = 0x2E;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let words: Vec<(i32, i32, u16, u16)> = bus
        .frame_captured_sprite_lines()
        .iter()
        .map(|line| (line.beam_y, line.hstart, line.data, line.datb))
        .collect();
    assert_eq!(
        words,
        vec![
            (0x2C, 0x0083, 0x1111, 0x2222),
            (0x2D, 0x00A1, 0x3333, 0x4444),
            (0x2E, 0x00A1, 0x5555, 0x6666),
        ]
    );
}

#[test]
fn finished_sprite_channel_carries_dma_frontier_across_frame_boundary() {
    // Real Agnus advances SPRxPT through sprite DMA. A channel that has read
    // its terminating descriptor leaves the pointer parked at the DMA
    // frontier past the consumed list; it does NOT snap back to the last
    // value the Copper/CPU wrote into SPRxPT. begin_new_beam_frame must seed
    // the next frame's sprite-DMA replay from that frontier for a finished
    // channel (so a reused descriptor buffer that software overwrites every
    // field is not re-armed from its stale address before the Copper reloads
    // SPRxPT), and from the written pointer for a channel still mid-field.
    let mut bus = empty_bus();

    // Channel 0 finished the field: SPRxPT advanced through its fetches and
    // sits at the DMA frontier past the consumed list. denise.sprpt still
    // holds the now-overwritten descriptor address the Copper wrote earlier.
    let frontier0 = 0x0005_F3E4u32;
    bus.denise.sprpt[0] = 0x0005_F0BC;
    bus.display_dma_sprpt[0] = frontier0;

    // Channel 1 is mid-stream at frame end: its live pointer sits at the
    // next data word.
    let mid_stream1 = 0x0006_0104u32;
    bus.denise.sprpt[1] = 0x0006_0000;
    bus.display_dma_sprpt[1] = mid_stream1;

    // Channel 2 never fetched this field: the live pointer still equals the
    // written value.
    bus.denise.sprpt[2] = 0x0007_0000;
    bus.display_dma_sprpt[2] = 0x0007_0000;

    bus.begin_new_beam_frame();

    assert_eq!(
        bus.sprite_dma_frame_start_ptr[0], frontier0,
        "finished channel must carry the DMA frontier, not the stale written pointer"
    );
    assert_eq!(
        bus.sprite_dma_frame_start_ptr[1], mid_stream1,
        "mid-stream channel carries its live pointer"
    );
    assert_eq!(
        bus.sprite_dma_frame_start_ptr[2], 0x0007_0000,
        "channel that never fetched keeps the written SPRxPT"
    );
}

#[test]
fn sprite_dma_capture_treats_zero_pointer_as_chip_address() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    write_chip_word(&mut bus, 0, pos);
    write_chip_word(&mut bus, 2, ctl);
    write_chip_word(&mut bus, 4, 0x1111);
    write_chip_word(&mut bus, 6, 0x2222);
    write_chip_word(&mut bus, 8, 0);
    write_chip_word(&mut bus, 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = 0;
    bus.denise.sprpt[1] = 0x20;
    bus.display_dma_sprpt[0] = 0;
    bus.display_dma_sprpt[1] = 0x20;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].sprite, 0);
    assert_eq!(lines[0].hstart, 0x0083);
    assert_eq!(lines[0].data, 0x1111);
    assert_eq!(lines[0].datb, 0x2222);
}

#[test]
fn state_load_resets_transient_video_latches() {
    let mut bus = empty_bus();
    bus.last_frame_render_base = Some(RenderRegisterSnapshot::default());
    bus.last_frame_render_events.push(BeamRegisterWrite {
        vpos: 0x2C,
        hpos: 0x40,
        offset: 0x180,
        value: 0x0FFF,
        source: BeamWriteSource::Copper,
    });
    bus.last_frame_chip_ram = std::sync::Arc::new(vec![0xA5; bus.mem.chip_ram.len()]);
    bus.last_frame_chip_ram_writes
        .push(BeamChipRamWrite::from_bytes(0x2C, 0x40, 0x0100, &[0x12]));
    bus.current_frame_chip_ram.clear();
    bus.current_frame_chip_ram_writes
        .push(BeamChipRamWrite::from_bytes(0x2C, 0x40, 0x0100, &[0x34]));
    std::sync::Arc::make_mut(&mut bus.last_frame_bitplane_rows)[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: std::array::from_fn(|_| vec![0xFFFF]),
    });
    bus.current_frame_sprite_lines.push(CapturedSpriteLine {
        sprite: 0,
        hstart: 0x80,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: 0x2C,
        data: 0x1111,
        datb: 0x2222,
        data_ext: [0; 3],
        datb_ext: [0; 3],
        width_words: 1,
        attached: false,
    });
    bus.display_dma_sprite_state[0] = DisplaySpriteDmaState {
        vstrt: 0x20,
        vstop: 0x40,
        dma_enabled: true,
        last_line: Some(DisplaySpriteLineData {
            hstart: 0x80,
            hsub_70ns: false,
            hsub_35ns: false,
            data: 0x1111,
            datb: 0x2222,
            data_ext: [0; 3],
            datb_ext: [0; 3],
            width_words: 1,
            attached: false,
        }),
        ..DisplaySpriteDmaState::default()
    };

    bus.reset_transient_video_after_state_load();

    assert!(bus.last_frame_render_base.is_none());
    assert!(!bus.current_frame_render_blocked);
    assert!(bus.last_frame_render_events.is_empty());
    assert_eq!(bus.current_frame_chip_ram, bus.mem.chip_ram);
    assert!(bus.last_frame_chip_ram.is_empty());
    assert!(bus.current_frame_chip_ram_writes.is_empty());
    assert!(bus.last_frame_chip_ram_writes.is_empty());
    assert!(bus.current_frame_bitplane_rows.iter().all(Option::is_none));
    assert!(bus.last_frame_bitplane_rows.iter().all(Option::is_none));
    assert!(bus.current_frame_sprite_lines.is_empty());
    assert!(bus.last_frame_sprite_lines.is_empty());
    // The sprite DMA state is chip state (register copies, DMA flip-flops,
    // display latches): a state load restores it rather than clearing it.
    let restored = bus.display_dma_sprite_state[0];
    assert_eq!(restored.vstrt, 0x20);
    assert_eq!(restored.vstop, 0x40);
    assert!(restored.dma_enabled);
    assert!(restored.last_line.is_some());
}

#[test]
fn state_load_after_display_start_suppresses_partial_render_frame() {
    let mut bus = empty_bus();
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS + 20;
    bus.current_frame_render_base = RenderRegisterSnapshot {
        bplcon0: 0x1200,
        ..RenderRegisterSnapshot::default()
    };
    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS + 20,
        hpos: 0x40,
        offset: 0x180,
        value: 0x0FFF,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: std::array::from_fn(|_| vec![0xFFFF]),
    });
    bus.current_frame_sprite_lines.push(CapturedSpriteLine {
        sprite: 0,
        hstart: 0x80,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: RENDER_VISIBLE_START_VPOS as i32 + 20,
        data: 0x1111,
        datb: 0x2222,
        data_ext: [0; 3],
        datb_ext: [0; 3],
        width_words: 1,
        attached: false,
    });

    bus.reset_transient_video_after_state_load();
    assert!(bus.current_frame_render_blocked);

    bus.current_frame_render_events.push(BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS + 21,
        hpos: 0x40,
        offset: 0x180,
        value: 0x00F0,
        source: BeamWriteSource::Copper,
    });
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: std::array::from_fn(|_| vec![0xAAAA]),
    });
    bus.current_frame_sprite_lines.push(CapturedSpriteLine {
        sprite: 1,
        hstart: 0x90,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: RENDER_VISIBLE_START_VPOS as i32 + 21,
        data: 0x3333,
        datb: 0x4444,
        data_ext: [0; 3],
        datb_ext: [0; 3],
        width_words: 1,
        attached: false,
    });

    bus.begin_new_beam_frame();

    assert!(!bus.frame_render_available());
    assert!(!bus.current_frame_render_blocked);
    assert!(bus.last_frame_render_base.is_none());
    assert!(bus.last_frame_render_events.is_empty());
    assert!(bus.last_frame_bitplane_rows.iter().all(Option::is_none));
    assert!(bus.last_frame_sprite_lines.is_empty());
}

#[test]
fn sprite_dma_zero_height_descriptor_terminates_stream() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (zero_pos, zero_ctl) = sprite_control_words(0x2C, 0x2C, 0x0083);
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0091);
    write_chip_word(&mut bus, sprite_ptr, zero_pos);
    write_chip_word(&mut bus, sprite_ptr + 2, zero_ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, pos);
    write_chip_word(&mut bus, sprite_ptr + 6, ctl);
    write_chip_word(&mut bus, sprite_ptr + 8, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 10, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 12, 0);
    write_chip_word(&mut bus, sprite_ptr + 14, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert!(lines.is_empty());
}

#[test]
fn sprite_dma_fetches_land_in_hardware_latch_view() {
    // A DMA DATA fetch arms the hardware-true display latch and overwrites
    // its data words; a DMA CTL fetch (the vstop control words, here the
    // 0/0 terminator) disarms it and leaves the fetched control words in
    // the registers. The CPU/Copper write shadow never sees DMA, so the
    // calibrated manual replay keeps its inputs. Software relies on the
    // hardware view across a scene switch: Hamazing re-arms its sprites
    // with SPRxDATA=$0000 after a DMA sprite scene and expects the
    // DMA-written zeros (an invisible sprite), not a redisplay of the last
    // manually written pattern as full-height stale bars.
    let mut bus = empty_bus();

    // A manual arm long before the DMA scene: both views hold the bar.
    assert!(!bus.write_custom_word_from(0x140, 0x1080, BeamWriteSource::Cpu));
    assert!(!bus.write_custom_word_from(0x146, 0xAAAA, BeamWriteSource::Cpu));
    assert!(!bus.write_custom_word_from(0x144, 0xFFFF, BeamWriteSource::Cpu));
    assert!(bus.denise.spr_armed[0]);
    assert!(bus.denise.spr_hw_armed[0]);

    // One DMA data line, then the 0/0 terminator.
    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0091);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1234);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x0000);
    write_chip_word(&mut bus, sprite_ptr + 8, 0);
    write_chip_word(&mut bus, sprite_ptr + 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    sprite_fetch_control_words_at_reset_line(&mut bus);
    let line = bus.captured_sprite_line_at(0, 0x2C);
    assert!(line.is_some());
    assert!(
        bus.denise.spr_hw_armed[0],
        "the DATA fetch arms the hardware latch"
    );
    assert_eq!(bus.denise.spr_hw_data[0], 0x1234);
    assert_eq!(bus.denise.spr_hw_datb[0], 0x0000);

    // The vstop line consumes the terminator: POS/CTL land in the hardware
    // view and the CTL write disarms it.
    let line = bus.captured_sprite_line_at(0, 0x2D);
    assert!(line.is_none());
    assert!(
        !bus.denise.spr_hw_armed[0],
        "the terminator CTL fetch disarms the hardware latch"
    );
    assert_eq!(bus.denise.spr_hw_pos[0], 0);
    assert_eq!(bus.denise.spr_hw_ctl[0], 0);

    // The write shadow never sees DMA: still the manual bar.
    assert!(bus.denise.spr_armed[0]);
    assert_eq!(bus.denise.sprdata[0], 0xFFFF);
    assert_eq!(bus.denise.sprdatb[0], 0xAAAA);

    // The scene-switch arm-with-zero: the hardware view arms with A=0 over
    // the DMA-written B=0 -- an invisible sprite, not the stale manual bar.
    assert!(!bus.write_custom_word_from(0x144, 0x0000, BeamWriteSource::Cpu));
    assert!(bus.denise.spr_hw_armed[0]);
    assert_eq!(bus.denise.spr_hw_data[0], 0x0000);
    assert_eq!(bus.denise.spr_hw_datb[0], 0x0000);
}

#[test]
fn sprite_dma_capture_wraps_control_words_at_chip_ram_end() {
    let mut bus = empty_bus();
    let sprite_ptr = bus.mem.chip_ram.len() - 2;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0091);
    write_chip_word_wrapping(&mut bus, sprite_ptr, pos);
    write_chip_word_wrapping(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word_wrapping(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word_wrapping(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word_wrapping(&mut bus, sprite_ptr + 8, 0);
    write_chip_word_wrapping(&mut bus, sprite_ptr + 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].hstart, 0x0091);
    assert_eq!(lines[0].data, 0x1111);
    assert_eq!(lines[0].datb, 0x2222);
}

#[test]
fn sprite_dma_zero_height_descriptor_terminates_after_chip_address_wrap() {
    let mut bus = empty_bus();
    let sprite_ptr = bus.mem.chip_ram.len() - 2;
    let (zero_pos, zero_ctl) = sprite_control_words(0x2C, 0x2C, 0x0083);
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0091);
    write_chip_word_wrapping(&mut bus, sprite_ptr, zero_pos);
    write_chip_word_wrapping(&mut bus, sprite_ptr + 2, zero_ctl);
    let active_ptr = sprite_ptr + 4;
    write_chip_word_wrapping(&mut bus, active_ptr, pos);
    write_chip_word_wrapping(&mut bus, active_ptr + 2, ctl);
    write_chip_word_wrapping(&mut bus, active_ptr + 4, 0x1111);
    write_chip_word_wrapping(&mut bus, active_ptr + 6, 0x2222);
    write_chip_word_wrapping(&mut bus, active_ptr + 8, 0);
    write_chip_word_wrapping(&mut bus, active_ptr + 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;
    bus.denise.sprpt[1] = 0x0200;
    bus.display_dma_sprpt[1] = 0x0200;

    bus.advance_chipset(2);

    let lines = bus.frame_captured_sprite_lines();
    assert!(lines.is_empty());
}

#[test]
fn sprite_dma_capture_latches_control_words_until_stop() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2E, 0x0083);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 10, 0x4444);
    write_chip_word(&mut bus, sprite_ptr + 12, 0);
    write_chip_word(&mut bus, sprite_ptr + 14, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let (rewritten_pos, rewritten_ctl) = sprite_control_words(0x2D, 0x2E, 0x0091);
    write_chip_word(&mut bus, sprite_ptr, rewritten_pos);
    write_chip_word(&mut bus, sprite_ptr + 2, rewritten_ctl);
    bus.agnus.vpos = 0x2D;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].hstart, 0x0083);
    assert_eq!(lines[0].data, 0x1111);
    assert_eq!(lines[1].beam_y, 0x2D);
    assert_eq!(lines[1].hstart, 0x0083);
    assert_eq!(lines[1].data, 0x3333);
    assert_eq!(lines[1].datb, 0x4444);
}

#[test]
fn sprite_dma_capture_samples_later_pairs_at_their_fetch_slot() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    let sprite0_ptr = 0x0100usize;
    let sprite6_ptr = 0x0200usize;
    for ptr in [sprite0_ptr, sprite6_ptr] {
        write_chip_word(&mut bus, ptr, pos);
        write_chip_word(&mut bus, ptr + 2, ctl);
        write_chip_word(&mut bus, ptr + 8, 0);
        write_chip_word(&mut bus, ptr + 10, 0);
    }
    write_chip_word(&mut bus, sprite0_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite0_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite6_ptr + 4, 0x6666);
    write_chip_word(&mut bus, sprite6_ptr + 6, 0x7777);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite0_ptr as u32;
    bus.denise.sprpt[6] = sprite6_ptr as u32;
    bus.display_dma_sprpt[0] = sprite0_ptr as u32;
    bus.display_dma_sprpt[6] = sprite6_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(2);
    write_chip_word(&mut bus, sprite0_ptr + 4, 0xAAAA);
    write_chip_word(&mut bus, sprite6_ptr + 4, 0xBBBB);
    let remaining = SPRITE_DMA_SLOT1_HPOS[6] + 3 - bus.agnus.hpos;
    bus.advance_chipset(remaining);

    let lines = bus.frame_captured_sprite_lines();
    let sprite0 = lines.iter().find(|line| line.sprite == 0).unwrap();
    let sprite6 = lines.iter().find(|line| line.sprite == 6).unwrap();
    assert_eq!(sprite0.data, 0x1111);
    assert_eq!(sprite6.data, 0xBBBB);
}

#[test]
fn sprite_pointer_write_at_pair_slot_seeds_next_line_descriptor_fetch() {
    let mut bus = empty_bus();
    let old_ptr = 0x0100usize;
    let new_ptr = 0x0200usize;
    let (old_pos, old_ctl) = sprite_control_words(0x40, 0x44, 0x0083);
    let (new_pos, new_ctl) = sprite_control_words(0x40, 0x44, 0x00C1);

    write_chip_word(&mut bus, old_ptr, old_pos);
    write_chip_word(&mut bus, old_ptr + 2, old_ctl);
    write_chip_word(&mut bus, old_ptr + 4, 0x1111);
    write_chip_word(&mut bus, old_ptr + 6, 0x2222);
    write_chip_word(&mut bus, new_ptr, new_pos);
    write_chip_word(&mut bus, new_ptr + 2, new_ctl);
    write_chip_word(&mut bus, new_ptr + 4, 0xAAAA);
    write_chip_word(&mut bus, new_ptr + 6, 0xBBBB);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = old_ptr as u32;
    bus.display_dma_sprpt[0] = old_ptr as u32;

    bus.agnus.vpos = 0x10;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(1);
    let _ = bus.write_custom_word_from(0x120, (new_ptr >> 16) as u16, BeamWriteSource::Copper);
    let _ = bus.write_custom_word_from(0x122, new_ptr as u16, BeamWriteSource::Copper);
    assert_eq!(
        bus.display_dma_sprpt[0], new_ptr as u32,
        "the pointer write must seed the next control-word fetch"
    );

    // The vertical-blank reset line fetches POS/CTL from the new pointer.
    sprite_fetch_control_words_at_reset_line(&mut bus);

    bus.agnus.vpos = 0x40;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].hstart, 0x00C1);
    assert_eq!(lines[0].data, 0xAAAA);
    assert_eq!(lines[0].datb, 0xBBBB);
}

#[test]
fn empty_sprite_dma_slot_does_not_mark_frame_dma_observed() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;

    bus.advance_chipset(4);

    assert!(bus.frame_captured_sprite_lines().is_empty());
    assert!(
        !bus.frame_sprite_dma_observed(),
        "enabled sprite slots without fetched sprite data must not suppress register/manual sprites"
    );
}

#[test]
fn sprite_dma_capture_blocks_sprite_seven_when_ddfstrt_uses_early_fetch_slot() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    let sprite6_ptr = 0x0200usize;
    let sprite7_ptr = 0x0300usize;
    for ptr in [sprite6_ptr, sprite7_ptr] {
        write_chip_word(&mut bus, ptr, pos);
        write_chip_word(&mut bus, ptr + 2, ctl);
        write_chip_word(&mut bus, ptr + 8, 0);
        write_chip_word(&mut bus, ptr + 10, 0);
    }
    write_chip_word(&mut bus, sprite6_ptr + 4, 0x6666);
    write_chip_word(&mut bus, sprite6_ptr + 6, 0x7777);
    write_chip_word(&mut bus, sprite7_ptr + 4, 0x8888);
    write_chip_word(&mut bus, sprite7_ptr + 6, 0x9999);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[6] - 1;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.ddfstrt = 0x0028;
    bus.denise.ddfstop = 0x0038;
    bus.denise.sprpt[6] = sprite6_ptr as u32;
    bus.denise.sprpt[7] = sprite7_ptr as u32;
    bus.display_dma_sprpt[6] = sprite6_ptr as u32;
    bus.display_dma_sprpt[7] = sprite7_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[6] - 1;
    bus.advance_chipset(SPRITE_DMA_SLOT1_HPOS[7] + 1 - bus.agnus.hpos);

    let lines = bus.frame_captured_sprite_lines();
    assert!(lines.iter().any(|line| line.sprite == 6));
    assert!(!lines.iter().any(|line| line.sprite == 7));
}

#[test]
fn sprite_dma_capture_keeps_sprite_seven_when_ddfstrt_matches_sprite_slot() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    let sprite6_ptr = 0x0200usize;
    let sprite7_ptr = 0x0300usize;
    for ptr in [sprite6_ptr, sprite7_ptr] {
        write_chip_word(&mut bus, ptr, pos);
        write_chip_word(&mut bus, ptr + 2, ctl);
        write_chip_word(&mut bus, ptr + 8, 0);
        write_chip_word(&mut bus, ptr + 10, 0);
    }
    write_chip_word(&mut bus, sprite6_ptr + 4, 0x6666);
    write_chip_word(&mut bus, sprite6_ptr + 6, 0x7777);
    write_chip_word(&mut bus, sprite7_ptr + 4, 0x8888);
    write_chip_word(&mut bus, sprite7_ptr + 6, 0x9999);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[6] - 1;
    bus.denise.bplcon0 = 0x3000;
    bus.denise.ddfstrt = 0x0030;
    bus.denise.ddfstop = 0x0038;
    bus.denise.sprpt[6] = sprite6_ptr as u32;
    bus.denise.sprpt[7] = sprite7_ptr as u32;
    bus.display_dma_sprpt[6] = sprite6_ptr as u32;
    bus.display_dma_sprpt[7] = sprite7_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[6] - 1;
    bus.advance_chipset(SPRITE_DMA_SLOT1_HPOS[7] + 3 - bus.agnus.hpos);

    let lines = bus.frame_captured_sprite_lines();
    assert!(lines.iter().any(|line| line.sprite == 6));
    assert!(lines.iter().any(|line| line.sprite == 7));
}

#[test]
fn vertical_blank_sprite_control_fetch_reads_chip_ram_at_its_own_beam_time() {
    // Agnus latches each channel's POS/CTL at the vertical-blank reset line
    // (PAL $19), long before the display window opens. Software that rewrites
    // its sprite descriptor buffer from the vertical-blank interrupt -- after
    // that fetch but before the display -- cannot change what the channel
    // already read. Replaying the whole pre-display span in one batch at the
    // display start sampled chip RAM far too late and latched the rewritten
    // words instead, which left the channel's vertical comparators pointing at
    // the wrong lines for the rest of the field.
    let mut bus = empty_bus();
    let sprite = 7usize;
    let ptr = 0x0400usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x80, 0x0080);
    write_chip_word(&mut bus, ptr, pos);
    write_chip_word(&mut bus, ptr + 2, ctl);

    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.current_frame_render_base.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[sprite] = ptr as u32;
    bus.display_dma_sprpt[sprite] = ptr as u32;
    bus.sprite_dma_frame_start_ptr[sprite] = ptr as u32;

    // Sweep the beam from the top of the field past the reset line.
    bus.agnus.vpos = 0;
    bus.agnus.hpos = 0;
    while bus.agnus.vpos < 0x1A {
        bus.advance_chipset(2);
    }

    // The vertical-blank interrupt now rewrites the descriptor buffer.
    write_chip_word(&mut bus, ptr, 0xFFFF);
    write_chip_word(&mut bus, ptr + 2, 0x0000);

    // Carry on into the display window, which is where the pre-display span
    // used to be replayed in one batch.
    while bus.agnus.vpos < 0x2D {
        bus.advance_chipset(2);
    }

    let state = bus.display_dma_sprite_state[sprite];
    assert_eq!(
        state.vstrt, 0x2C,
        "vstart came from the rewritten descriptor"
    );
    assert_eq!(
        state.vstop, 0x80,
        "vstop came from the rewritten descriptor"
    );
}

#[test]
fn sprite_dma_capture_repeats_last_fetched_line_after_dma_disable_until_vstop() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2E, 0x0083);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 10, 0x4444);
    write_chip_word(&mut bus, sprite_ptr + 12, 0);
    write_chip_word(&mut bus, sprite_ptr + 14, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);
    bus.agnus.dmacon = DMACON_DMAEN;
    bus.agnus.vpos = 0x2D;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);
    bus.agnus.vpos = 0x2E;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    let first = lines
        .iter()
        .find(|line| line.sprite == 0 && line.beam_y == 0x2C)
        .unwrap();
    let repeated = lines
        .iter()
        .find(|line| line.sprite == 0 && line.beam_y == 0x2D)
        .unwrap();
    assert_eq!((first.data, first.datb), (0x1111, 0x2222));
    assert_eq!((repeated.data, repeated.datb), (0x1111, 0x2222));
    assert!(!lines
        .iter()
        .any(|line| line.sprite == 0 && line.beam_y == 0x2E));
}

#[test]
fn sprite_dma_capture_does_not_start_descriptor_at_or_before_current_vpos() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (pos, ctl) = sprite_control_words(0x2C, 0x2E, 0x0083);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 10, 0x4444);
    write_chip_word(&mut bus, sprite_ptr + 12, 0);
    write_chip_word(&mut bus, sprite_ptr + 14, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    bus.advance_chipset(4);
    bus.agnus.vpos = 0x2D;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    assert!(bus
        .frame_captured_sprite_lines()
        .iter()
        .all(|line| line.sprite != 0));
}

#[test]
fn sprite_dma_reuse_skips_descriptor_with_vstart_before_current_vpos() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (first_pos, first_ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    let (past_pos, past_ctl) = sprite_control_words(0x2C, 0x2F, 0x0091);
    write_chip_word(&mut bus, sprite_ptr, first_pos);
    write_chip_word(&mut bus, sprite_ptr + 2, first_ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, past_pos);
    write_chip_word(&mut bus, sprite_ptr + 10, past_ctl);
    write_chip_word(&mut bus, sprite_ptr + 12, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 14, 0x4444);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2B;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2B;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);
    bus.agnus.vpos = 0x2D;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(4);

    let lines = bus.frame_captured_sprite_lines();
    assert!(lines
        .iter()
        .any(|line| line.sprite == 0 && line.beam_y == 0x2C));
    assert!(!lines
        .iter()
        .any(|line| line.sprite == 0 && line.beam_y == 0x2D));
}

#[test]
fn sprite_dma_chained_descriptor_with_same_vstart_arms_after_control_fetch_line() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0100usize;
    let (first_pos, first_ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    let (same_line_pos, same_line_ctl) = sprite_control_words(0x2D, 0x30, 0x0091);
    let (later_pos, later_ctl) = sprite_control_words(0x31, 0x32, 0x00A1);
    write_chip_word(&mut bus, sprite_ptr, first_pos);
    write_chip_word(&mut bus, sprite_ptr + 2, first_ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x1111);
    write_chip_word(&mut bus, sprite_ptr + 6, 0x2222);
    write_chip_word(&mut bus, sprite_ptr + 8, same_line_pos);
    write_chip_word(&mut bus, sprite_ptr + 10, same_line_ctl);
    write_chip_word(&mut bus, sprite_ptr + 12, 0x3333);
    write_chip_word(&mut bus, sprite_ptr + 14, 0x4444);
    write_chip_word(&mut bus, sprite_ptr + 16, 0x5555);
    write_chip_word(&mut bus, sprite_ptr + 18, 0x6666);
    write_chip_word(&mut bus, sprite_ptr + 20, later_pos);
    write_chip_word(&mut bus, sprite_ptr + 22, later_ctl);
    write_chip_word(&mut bus, sprite_ptr + 24, 0x7777);
    write_chip_word(&mut bus, sprite_ptr + 26, 0x8888);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    for vpos in 0x2C..=0x31u32 {
        bus.agnus.vpos = vpos;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.advance_chipset(4);
    }

    let words: Vec<(i32, i32, u16, u16)> = bus
        .frame_captured_sprite_lines()
        .iter()
        .filter(|line| line.sprite == 0)
        .map(|line| (line.beam_y, line.hstart, line.data, line.datb))
        .collect();
    assert_eq!(
        words,
        vec![
            (0x2C, 0x0083, 0x1111, 0x2222),
            (0x2E, 0x0091, 0x3333, 0x4444),
            (0x2F, 0x0091, 0x5555, 0x6666),
            (0x31, 0x00A1, 0x7777, 0x8888),
        ]
    );
}

// These graphical fixtures stage write events in the render-write domain.
// Observe the same framebuffer pixels using the absolute pixel-counter clock;
// write-event and comparator origins are deliberately different domains.
fn advance_collision_fixture_observation(bus: &mut Bus, cck: u32) {
    let pixel_origin = super::RENDER_DIW_HSTART_FB0 as u32 / 2;
    let write_origin = super::RENDER_COPPER_WAIT_HPOS_FB0;
    bus.advance_chipset(cck + pixel_origin - write_origin);
}

#[test]
fn visible_sprite_pixels_accumulate_live_sprite_sprite_clxdat() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    let sprite0_ptr = 0x0100usize;
    let sprite2_ptr = 0x0200usize;
    for ptr in [sprite0_ptr, sprite2_ptr] {
        write_chip_word(&mut bus, ptr, pos);
        write_chip_word(&mut bus, ptr + 2, ctl);
        write_chip_word(&mut bus, ptr + 4, 0x8000);
        write_chip_word(&mut bus, ptr + 6, 0);
        write_chip_word(&mut bus, ptr + 8, 0);
        write_chip_word(&mut bus, ptr + 10, 0);
    }

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.sprpt[0] = sprite0_ptr as u32;
    bus.denise.sprpt[2] = sprite2_ptr as u32;
    bus.display_dma_sprpt[0] = sprite0_ptr as u32;
    bus.display_dma_sprpt[2] = sprite2_ptr as u32;
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(1);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);

    let remaining = SPRITE_DMA_SLOT1_HPOS[1] + 1 - bus.agnus.hpos;
    bus.advance_chipset(remaining);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);

    let remaining = 0x3A - bus.agnus.hpos;
    advance_collision_fixture_observation(&mut bus, remaining);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8200);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn palette_register_writes_do_not_feed_live_collision_replay() {
    let mut bus = empty_bus();

    bus.write_custom_word_from(0x180, 0x0ABC, BeamWriteSource::Copper);
    bus.write_custom_word_from(0x098, 1 << 12, BeamWriteSource::Copper);

    assert_eq!(bus.current_frame_render_events.len(), 2);
    assert_eq!(bus.current_frame_collision_events.len(), 1);
    assert_eq!(bus.current_frame_collision_events[0].offset, 0x098);
    assert_eq!(bus.current_frame_collision_control_events.len(), 1);
    assert_eq!(bus.current_frame_collision_control_events[0].offset, 0x098);
    assert!(bus.current_frame_collision_bpldat_events.is_empty());
    assert!(bus.current_frame_collision_sprite_events.is_empty());
}

#[test]
fn sprite_data_writes_do_not_feed_live_collision_control_replay() {
    let mut bus = empty_bus();

    bus.write_custom_word_from(0x144, 0x8000, BeamWriteSource::Cpu);

    assert_eq!(bus.current_frame_collision_events.len(), 1);
    assert_eq!(bus.current_frame_collision_events[0].offset, 0x144);
    assert_eq!(bus.current_frame_collision_sprite_events.len(), 1);
    assert_eq!(bus.current_frame_collision_sprite_events[0].offset, 0x144);
    assert!(bus.current_frame_collision_control_events.is_empty());
    assert!(bus.current_frame_collision_bpldat_events.is_empty());
}

#[test]
fn beam_timed_collision_indexes_are_reused_until_relevant_register_writes() {
    let mut bus = empty_bus();

    bus.write_custom_word_from(0x098, 1 << 12, BeamWriteSource::Copper);
    bus.ensure_current_collision_control_index();
    assert!(bus.current_frame_collision_control_index.is_some());

    bus.write_custom_word_from(0x180, 0x0ABC, BeamWriteSource::Copper);
    assert!(bus.current_frame_collision_control_index.is_some());

    bus.ensure_current_collision_sprite_index();
    assert!(bus.current_frame_collision_sprite_index.is_some());
    bus.write_custom_word_from(0x144, 0x8000, BeamWriteSource::Cpu);
    assert!(bus.current_frame_collision_control_index.is_some());
    assert!(bus.current_frame_collision_sprite_index.is_none());

    bus.ensure_current_collision_bpldat_index();
    assert!(bus.current_frame_collision_bpldat_index.is_some());
    bus.write_custom_word_from(0x110, 0xFFFF, BeamWriteSource::Copper);
    assert!(bus.current_frame_collision_control_index.is_none());
    assert!(bus.current_frame_collision_bpldat_index.is_none());
}

#[test]
fn manual_sprite_data_writes_accumulate_live_sprite_sprite_clxdat() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    bus.agnus.vpos = 0x2C;
    // The staged beam position is the write's chip-bus slot; the collision
    // event records at slot + DENISE_WRITE_EFFECT_DELAY_CCK ($38), and the
    // advance below runs the beam past it.
    bus.agnus.hpos = 0x34;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.write_sprpos(0, pos);
    bus.denise.write_sprctl(0, ctl);
    bus.denise.write_sprpos(2, pos);
    bus.denise.write_sprctl(2, ctl);
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_render_base = bus.capture_render_snapshot();

    bus.write_custom_word_from(0x144, 0x8000, BeamWriteSource::Cpu);
    bus.write_custom_word_from(0x154, 0x8000, BeamWriteSource::Cpu);
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8200);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn frame_end_completes_unread_live_sprite_sprite_clxdat() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    bus.agnus.vpos = 0x2C;
    // Slot $34: the write events record at $38 (slot + write-effect delay).
    bus.agnus.hpos = 0x34;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.write_sprpos(0, pos);
    bus.denise.write_sprctl(0, ctl);
    bus.denise.write_sprpos(2, pos);
    bus.denise.write_sprctl(2, ctl);
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_render_base = bus.capture_render_snapshot();

    bus.write_custom_word_from(0x144, 0x8000, BeamWriteSource::Cpu);
    bus.write_custom_word_from(0x154, 0x8000, BeamWriteSource::Cpu);
    bus.accumulate_live_collisions_to_frame_end();

    assert_eq!(bus.custom_read(0x00E, 2), 0x8200);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn attached_manual_sprite_data_writes_accumulate_live_sprite_sprite_clxdat() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    bus.agnus.vpos = 0x2C;
    // Slot $34: the write events record at $38 (slot + write-effect delay).
    bus.agnus.hpos = 0x34;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.write_sprpos(0, pos);
    bus.denise.write_sprctl(0, ctl);
    bus.denise.write_sprpos(1, pos);
    bus.denise.write_sprctl(1, ctl | 0x0080);
    bus.denise.write_sprpos(2, pos);
    bus.denise.write_sprctl(2, ctl);
    bus.denise.clxcon = 1 << 12;
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_render_base = bus.capture_render_snapshot();

    bus.write_custom_word_from(0x144, 0x0000, BeamWriteSource::Cpu);
    bus.write_custom_word_from(0x14C, 0x8000, BeamWriteSource::Cpu);
    bus.write_custom_word_from(0x154, 0x8000, BeamWriteSource::Cpu);
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8200);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn attached_manual_sprite_odd_data_writes_accumulate_later_live_sprite_sprite_clxdat() {
    let mut bus = empty_bus();
    // The sprites sit at hstart $8C so the overlap pixels land exactly at
    // the second odd-DATA write's effective position (slot $3A plus the
    // write-effect delay = event $3E, write-domain x 88): pixels before it
    // replay the first odd word, pixels from it replay the rewrite.
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x008C);
    bus.agnus.vpos = 0x2C;
    // Slot $34: the write events record at $38 (slot + write-effect delay).
    bus.agnus.hpos = 0x34;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.write_sprpos(0, pos);
    bus.denise.write_sprctl(0, ctl);
    bus.denise.write_sprpos(1, pos);
    bus.denise.write_sprctl(1, ctl | 0x0080);
    bus.denise.write_sprpos(2, pos);
    bus.denise.write_sprctl(2, ctl);
    bus.denise.clxcon = 1 << 12;
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_render_base = bus.capture_render_snapshot();

    bus.write_custom_word_from(0x144, 0x0000, BeamWriteSource::Cpu);
    bus.write_custom_word_from(0x14C, 0x8000, BeamWriteSource::Cpu);
    bus.write_custom_word_from(0x154, 0x2000, BeamWriteSource::Cpu);
    bus.advance_chipset(6);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);

    bus.write_custom_word_from(0x14C, 0x2000, BeamWriteSource::Cpu);
    advance_collision_fixture_observation(&mut bus, 9);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8200);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn attached_manual_sprite_sources_preserve_even_intervals_outside_odd_attachment() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
    bus.denise.write_sprpos(0, pos);
    bus.denise.write_sprctl(0, ctl);
    bus.denise.write_sprdata(0, 0xA000);
    bus.denise.spr_armed[0] = true;
    bus.denise.write_sprpos(1, pos);
    bus.denise.write_sprctl(1, ctl | 0x0080);
    let frame_base = bus.capture_render_snapshot();
    let events = [BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: RENDER_COPPER_WAIT_HPOS_FB0 + 1,
        offset: 0x014C,
        value: 0x2000,
        source: BeamWriteSource::Cpu,
    }];

    let event_index = BeamEventIndex::from_register_writes(&events);
    let sources = live_manual_sprite_collision_sources(frame_base, &event_index, 0x2C, 0, 8, true);

    assert!(sources.iter().any(|source| {
        source.sprite == 0
            && source.x_start == 0
            && source.x_stop == 8
            && source.source.words == [0xA000, 0, 0, 0]
            && !source.source.requires_odd_enable
    }));
    assert!(sources.iter().any(|source| {
        source.sprite == 1
            && source.x_start == 4
            && source.x_stop == 8
            && source.source.words == [0x2000, 0, 0, 0]
            && source.source.requires_odd_enable
    }));
}

#[test]
fn manual_sprite_position_write_uses_sprite_compare_domain_for_live_sources() {
    let event_hpos = 96;
    let event = BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: event_hpos,
        offset: 0x0150,
        value: 0,
        source: BeamWriteSource::Cpu,
    };
    let sprite_compare_hpos = event_hpos.saturating_sub(DENISE_HPOS_LAG_CCK);
    let sprite_compare_x = (sprite_compare_hpos as i32 * 2 - RENDER_DIW_HSTART_FB0) * 2;
    let colour_output_x = (event_hpos as i32 - RENDER_COPPER_WAIT_HPOS_FB0 as i32) * 4;

    assert_eq!(super::live_manual_sprite_event_x(event), sprite_compare_x);
    assert_ne!(super::live_manual_sprite_event_x(event), colour_output_x);
}

#[test]
fn manual_sprite_position_write_on_compare_boundary_preserves_live_source() {
    let mut bus = empty_bus();
    let first_hstart = 0x007E;
    let second_hstart = 0x008E;
    let (first_pos, ctl) = sprite_control_words(0x2C, 0x2D, first_hstart);
    let (second_pos, _) = sprite_control_words(0x2C, 0x2D, second_hstart);
    bus.denise.write_sprpos(0, first_pos);
    bus.denise.write_sprctl(0, ctl);
    bus.denise.write_sprdata(0, 0xFFFF);
    bus.denise.spr_armed[0] = true;
    let frame_base = bus.capture_render_snapshot();
    let boundary_hpos = u32::from(first_hstart / 2) + DENISE_HPOS_LAG_CCK;
    let event = BeamRegisterWrite {
        vpos: RENDER_VISIBLE_START_VPOS,
        hpos: boundary_hpos,
        offset: 0x0140,
        value: second_pos,
        source: BeamWriteSource::Cpu,
    };
    let event_index = BeamEventIndex::from_register_writes(&[event]);
    let first_base_x = (i32::from(first_hstart) - RENDER_DIW_HSTART_FB0) * 2;

    let sources = live_manual_sprite_collision_sources(
        frame_base,
        &event_index,
        0x2C,
        first_base_x,
        first_base_x + 2,
        true,
    );

    assert!(sources.iter().any(|source| {
        source.sprite == 0
            && source.x_start == first_base_x
            && source.x_stop == first_base_x + 2
            && source.source.words == [0xFFFF, 0, 0, 0]
    }));
}

#[test]
fn manual_sprite_data_writes_accumulate_live_sprite_playfield_clxdat() {
    let mut bus = empty_bus();
    // hstart +1 vs the pre-fix value: sprite comparator positions share
    // Denise's counter and moved with the corrected window-edge anchor
    // (2H-196); the beam-anchored playfield sample did not.
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0082);
    bus.agnus.vpos = 0x2C;
    // Slot $34: the write event records at $38 (slot + write-effect delay).
    bus.agnus.hpos = 0x34;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    // One-bitplane playfield: match only bitplane 1 so the absent planes 2-6
    // still match (CLXCON_RESET's all-six-planes=1 never matches one plane ->
    // no collision on hardware).
    bus.denise.clxcon = 0x0FC1;
    bus.denise.write_sprpos(0, pos);
    bus.denise.write_sprctl(0, ctl);
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0x4000],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            Vec::new(),
            Vec::new(),
        ],
    });

    bus.write_custom_word_from(0x144, 0x8000, BeamWriteSource::Cpu);
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8022);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

/// One lores bitplane row whose second pixel is set, on the framebuffer row
/// of line $2C, with CLXCON matching bitplane 1 only.
fn stage_one_plane_collision_row(bus: &mut Bus) {
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.clxcon = 0x0FC1;
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0x4000],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            Vec::new(),
            Vec::new(),
        ],
    });
}

#[test]
fn latched_sprite_collides_in_a_frame_with_no_sprite_register_writes() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0082);
    // Sprite DMA is off. The CPU positions sprite 0 and arms it with an
    // SPR0DATA write, then leaves the sprite registers alone.
    assert!(!bus.custom_write(0x140, 2, u64::from(pos)));
    assert!(!bus.custom_write(0x142, 2, u64::from(ctl)));
    assert!(!bus.custom_write(0x146, 2, 0x0000));
    assert!(!bus.custom_write(0x144, 2, 0x8000));
    assert!(bus.denise.spr_hw_armed[0]);

    // A later frame: no sprite register is written in it, and Denise's
    // display latch is still armed, so the sprite serializes on every
    // line and still collides with the playfield.
    bus.begin_new_beam_frame();
    assert!(bus.current_frame_collision_sprite_events.is_empty());
    let _ = bus.custom_read(0x00E, 2);
    bus.current_frame_visible_start_vpos = 0x2C;
    stage_one_plane_collision_row(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x38;
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8022);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn armed_sprite_collides_on_every_line_whatever_its_control_words_say() {
    // Denise has no vertical comparator: VSTART/VSTOP only steer Agnus's
    // sprite DMA. With sprite DMA off, a sprite armed by an SPRxDATA write
    // whose control words describe an empty window (VSTART = VSTOP = 0)
    // still serializes, and collides, on every line.
    let (pos, ctl) = sprite_control_words_for_output(0, 0, 0x0082);
    assert_eq!((pos >> 8, ctl >> 8, ctl & 0x0006), (0, 0, 0));
    let arm = |bus: &mut Bus| {
        assert!(!bus.custom_write(0x140, 2, u64::from(pos)));
        assert!(!bus.custom_write(0x142, 2, u64::from(ctl)));
        assert!(!bus.custom_write(0x146, 2, 0x0000));
        assert!(!bus.custom_write(0x144, 2, 0x8000));
    };
    let observe = |bus: &mut Bus| {
        let _ = bus.custom_read(0x00E, 2);
        bus.current_frame_visible_start_vpos = 0x2C;
        stage_one_plane_collision_row(bus);
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = 0x38;
        advance_collision_fixture_observation(bus, 6);
        bus.custom_read(0x00E, 2)
    };

    // The frame the sprite is armed in: the writes land before the line.
    let mut bus = empty_bus();
    bus.begin_new_beam_frame();
    bus.agnus.vpos = 0x20;
    bus.agnus.hpos = 0x40;
    arm(&mut bus);
    assert!(!bus.current_frame_collision_sprite_events.is_empty());
    assert_eq!(observe(&mut bus), 0x8022);

    // A later frame with no sprite register writes at all.
    let mut bus = empty_bus();
    arm(&mut bus);
    bus.begin_new_beam_frame();
    assert!(bus.current_frame_collision_sprite_events.is_empty());
    assert_eq!(observe(&mut bus), 0x8022);

    // While sprite DMA runs, the write shadow is not the whole register
    // history and stays limited to its control words' window.
    let mut bus = empty_bus();
    bus.begin_new_beam_frame();
    bus.agnus.vpos = 0x20;
    bus.agnus.hpos = 0x40;
    arm(&mut bus);
    bus.current_frame_sprite_dma_observed = true;
    assert_eq!(observe(&mut bus), 0x8000);
}

#[test]
fn sprite_disarmed_by_sprctl_does_not_collide_in_later_frames() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0082);
    assert!(!bus.custom_write(0x140, 2, u64::from(pos)));
    assert!(!bus.custom_write(0x146, 2, 0x0000));
    assert!(!bus.custom_write(0x144, 2, 0x8000));
    // The SPR0CTL write clears the display latch for good.
    assert!(!bus.custom_write(0x142, 2, u64::from(ctl)));
    assert!(!bus.denise.spr_hw_armed[0]);

    bus.begin_new_beam_frame();
    let _ = bus.custom_read(0x00E, 2);
    bus.current_frame_visible_start_vpos = 0x2C;
    stage_one_plane_collision_row(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x38;
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn latched_sprite_state_is_not_a_collision_source_while_sprite_dma_runs() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0082);
    assert!(!bus.custom_write(0x140, 2, u64::from(pos)));
    assert!(!bus.custom_write(0x142, 2, u64::from(ctl)));
    assert!(!bus.custom_write(0x146, 2, 0x0000));
    assert!(!bus.custom_write(0x144, 2, 0x8000));

    // Once Agnus has fetched sprite data in the frame, the captured DMA
    // lines are the collision sources and the latch is not replayed on
    // top of them.
    bus.begin_new_beam_frame();
    bus.current_frame_sprite_dma_observed = true;
    let _ = bus.custom_read(0x00E, 2);
    bus.current_frame_visible_start_vpos = 0x2C;
    stage_one_plane_collision_row(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x38;
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn attached_manual_sprite_data_writes_accumulate_live_sprite_playfield_clxdat() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0083);
    bus.agnus.vpos = 0x2C;
    // Slot $34: the write events record at $38 (slot + write-effect delay).
    bus.agnus.hpos = 0x34;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.write_sprpos(0, pos);
    bus.denise.write_sprctl(0, ctl);
    bus.denise.write_sprpos(1, pos);
    bus.denise.write_sprctl(1, ctl | 0x0080);
    bus.denise.clxcon = 1 << 12;
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0x8000],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            Vec::new(),
            Vec::new(),
        ],
    });

    bus.write_custom_word_from(0x144, 0x0000, BeamWriteSource::Cpu);
    bus.write_custom_word_from(0x14C, 0x8000, BeamWriteSource::Cpu);
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8022);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn bplcon3_spres_hires_narrows_live_sprite_sprite_clxdat() {
    let clxdat_after_visible_sprite_pixels = |bplcon3| {
        let mut bus = empty_bus();
        let (pos0, ctl0) = sprite_control_words_for_output(0x2C, 0x2D, 0x0083);
        let (pos2, ctl2) = sprite_control_words_for_output(0x2C, 0x2D, 0x0084);
        let sprite0_ptr = 0x0100usize;
        let sprite2_ptr = 0x0200usize;

        write_chip_word(&mut bus, sprite0_ptr, pos0);
        write_chip_word(&mut bus, sprite0_ptr + 2, ctl0);
        write_chip_word(&mut bus, sprite0_ptr + 4, 0x4000);
        write_chip_word(&mut bus, sprite0_ptr + 6, 0);
        write_chip_word(&mut bus, sprite0_ptr + 8, 0);
        write_chip_word(&mut bus, sprite0_ptr + 10, 0);
        write_chip_word(&mut bus, sprite2_ptr, pos2);
        write_chip_word(&mut bus, sprite2_ptr + 2, ctl2);
        write_chip_word(&mut bus, sprite2_ptr + 4, 0x8000);
        write_chip_word(&mut bus, sprite2_ptr + 6, 0);
        write_chip_word(&mut bus, sprite2_ptr + 8, 0);
        write_chip_word(&mut bus, sprite2_ptr + 10, 0);

        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.denise.bplcon0 = 0x8000;
        bus.denise.bplcon3 = bplcon3;
        bus.denise.sprpt[0] = sprite0_ptr as u32;
        bus.denise.sprpt[2] = sprite2_ptr as u32;
        bus.display_dma_sprpt[0] = sprite0_ptr as u32;
        bus.display_dma_sprpt[2] = sprite2_ptr as u32;
        bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);

        let remaining = 0x3A - bus.agnus.hpos;
        // Control words load at the vertical-blank reset line.
        sprite_fetch_control_words_at_reset_line(&mut bus);
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        advance_collision_fixture_observation(&mut bus, remaining);

        bus.custom_read(0x00E, 2)
    };

    assert_eq!(clxdat_after_visible_sprite_pixels(0), 0x8200);
    assert_eq!(
        clxdat_after_visible_sprite_pixels(BPLCON3_SPRES_HIRES),
        0x8000
    );
}

#[test]
fn aga_bplcon1_scroll_decodes_to_35ns_samples_for_collisions() {
    // PF1 H0..H7 are BPLCON1 bits 8, 9, 0, 1, 2, 3, 10, 11; PF2's are the
    // same four bits higher. The value wraps at the fetched width.
    let lores = 0x1000;
    assert_eq!(super::live_aga_scroll_35ns(lores, 0x0100, 0, false), 1);
    assert_eq!(super::live_aga_scroll_35ns(lores, 0x0200, 0, false), 2);
    assert_eq!(super::live_aga_scroll_35ns(lores, 0x0001, 0, false), 4);
    assert_eq!(super::live_aga_scroll_35ns(lores, 0x0302, 0, false), 11);
    assert_eq!(super::live_aga_scroll_35ns(lores, 0x3020, 0, true), 11);
    assert_eq!(super::live_aga_scroll_35ns(lores, 0x0400, 0, false), 0);
    assert_eq!(super::live_aga_scroll_35ns(lores, 0x0400, 3, false), 64);
    // Hi-res wraps at 16 hi-res pixels: the old three-bit rule.
    assert_eq!(super::live_aga_scroll_35ns(0x9000, 0x000F, 0, false), 28);
}

#[test]
fn aga_sprite_meets_a_quarter_pixel_scrolled_playfield_at_35ns_positions() {
    // A one-pixel lo-res sprite stepped across a playfield edge in 35 ns
    // steps (SPRxPOS/SPRxCTL: 140 ns, bit 4 = 70 ns, bit 3 = 35 ns) first
    // touches the playfield when its last quarter reaches the edge. The
    // edge itself moves with BPLCON1 in 35 ns steps: bits 9-8 below a
    // lo-res pixel, bits 3-0 whole lo-res pixels.
    let mut planes: [Vec<u16>; 8] = std::array::from_fn(|_| Vec::new());
    planes[0] = (0..20)
        .map(|word| if word >= 10 { 0xFFFF } else { 0 })
        .collect();
    for plane in planes.iter_mut().skip(1).take(5) {
        *plane = vec![0; 20];
    }
    let row = CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 20,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes,
    };
    let first_touch = |revision, bplcon1: u16| {
        let control = LiveCollisionControl::from_current(
            revision,
            0x1000,
            bplcon1,
            0,
            0x0041,
            0,
            0x2C81,
            0x2CC1,
            DiwHigh::ocs_implicit(),
            0x0038,
            [0; 8],
        );
        let replay = super::LiveCollisionLineReplay {
            line_start: control,
            segments: Vec::new(),
        };
        let aga = matches!(revision, AgnusRevision::AgaAlice);
        (4 * 0x100..4 * 0x140).find(|&position: &i32| {
            let source = LiveSpriteCollisionSource {
                group: 0,
                hstart: position >> 2,
                hsub_70ns: aga && position & 2 != 0,
                hsub_35ns: aga && position & 1 != 0,
                words: [0x8000, 0, 0, 0],
                requires_odd_enable: false,
                wide_presence: [0; 3],
                width_words: 1,
            };
            let (x_start, x_stop) = super::live_sprite_source_framebuffer_bounds(&source);
            (x_start..x_stop).any(|x| {
                let sprite =
                    super::live_sprite_source_collision_halves(&source, &replay, 0x0041, x);
                super::live_playfield_collision_halves(&row, control, x).is_some_and(|playfield| {
                    super::live_sprite_playfield_half_matches(sprite, playfield).0
                })
            })
        })
    };

    let aga_base = first_touch(AgnusRevision::AgaAlice, 0x0000).expect("sprite reaches the edge");
    for (bplcon1, samples) in [
        (0x0100, 1),
        (0x0200, 2),
        (0x0300, 3),
        (0x0001, 4),
        (0x0101, 5),
        (0x0302, 11),
        (0x0005, 20),
    ] {
        assert_eq!(
            first_touch(AgnusRevision::AgaAlice, bplcon1),
            Some(aga_base + samples),
            "BPLCON1 {bplcon1:#06X}"
        );
    }

    // ECS has neither the sub-pixel scroll bits nor a sprite position below
    // a lo-res pixel here: the first touch moves in whole lo-res pixels.
    let ecs_base = first_touch(AgnusRevision::Ecs8372Rev4, 0x0000).expect("sprite reaches");
    assert_eq!(ecs_base % 4, 0);
    assert_eq!(
        first_touch(AgnusRevision::Ecs8372Rev4, 0x0300),
        Some(ecs_base)
    );
    assert_eq!(
        first_touch(AgnusRevision::Ecs8372Rev4, 0x0001),
        Some(ecs_base + 4)
    );
}

#[test]
fn aga_spres_shres_combines_adjacent_sprite_samples_for_live_clxdat() {
    let clxdat_after_visible_sprite_pixels = |bplcon3| {
        let mut bus = empty_bus();
        bus.set_agnus_revision(AgnusRevision::AgaAlice);
        let (pos0, ctl0) = sprite_control_words_for_output(0x2C, 0x2D, 0x0083);
        let (pos2, ctl2) = sprite_control_words_for_output(0x2C, 0x2D, 0x0083);
        let sprite0_ptr = 0x0100usize;
        let sprite2_ptr = 0x0200usize;

        write_chip_word(&mut bus, sprite0_ptr, pos0);
        write_chip_word(&mut bus, sprite0_ptr + 2, ctl0);
        write_chip_word(&mut bus, sprite0_ptr + 4, 0x4000);
        write_chip_word(&mut bus, sprite0_ptr + 6, 0);
        write_chip_word(&mut bus, sprite0_ptr + 8, 0);
        write_chip_word(&mut bus, sprite0_ptr + 10, 0);
        write_chip_word(&mut bus, sprite2_ptr, pos2);
        write_chip_word(&mut bus, sprite2_ptr + 2, ctl2);
        write_chip_word(&mut bus, sprite2_ptr + 4, 0x8000);
        write_chip_word(&mut bus, sprite2_ptr + 6, 0);
        write_chip_word(&mut bus, sprite2_ptr + 8, 0);
        write_chip_word(&mut bus, sprite2_ptr + 10, 0);

        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.denise.bplcon0 = 0x8000;
        bus.denise.bplcon3 = bplcon3;
        bus.denise.sprpt[0] = sprite0_ptr as u32;
        bus.denise.sprpt[2] = sprite2_ptr as u32;
        bus.display_dma_sprpt[0] = sprite0_ptr as u32;
        bus.display_dma_sprpt[2] = sprite2_ptr as u32;
        bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);

        let remaining = 0x3A - bus.agnus.hpos;
        sprite_fetch_control_words_at_reset_line(&mut bus);
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        advance_collision_fixture_observation(&mut bus, remaining);

        bus.custom_read(0x00E, 2)
    };

    // At 70 ns, bit 14 follows bit 15 into the next collision column.
    assert_eq!(
        clxdat_after_visible_sprite_pixels(BPLCON3_SPRES_HIRES),
        0x8000
    );
    // At 35 ns, those adjacent bits share one collision column.
    assert_eq!(
        clxdat_after_visible_sprite_pixels(BPLCON3_SPRES_SHRES),
        0x8200
    );
}

#[test]
fn same_line_clxcon_odd_sprite_enable_does_not_retime_earlier_live_sprite_sprite_clxdat() {
    let clxdat_after_visible_sprite_pixels = |initial_clxcon, enable_hpos: Option<u32>| {
        let mut bus = empty_bus();
        let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0083);
        let sprite1_ptr = 0x0100usize;
        let sprite2_ptr = 0x0200usize;
        for ptr in [sprite1_ptr, sprite2_ptr] {
            write_chip_word(&mut bus, ptr, pos);
            write_chip_word(&mut bus, ptr + 2, ctl);
            write_chip_word(&mut bus, ptr + 4, 0x8000);
            write_chip_word(&mut bus, ptr + 6, 0);
            write_chip_word(&mut bus, ptr + 8, 0);
            write_chip_word(&mut bus, ptr + 10, 0);
        }

        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.denise.clxcon = initial_clxcon;
        bus.denise.sprpt[1] = sprite1_ptr as u32;
        bus.denise.sprpt[2] = sprite2_ptr as u32;
        bus.display_dma_sprpt[1] = sprite1_ptr as u32;
        bus.display_dma_sprpt[2] = sprite2_ptr as u32;
        bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
        bus.current_frame_render_base = bus.capture_render_snapshot();

        let after_pair_capture = SPRITE_DMA_SLOT1_HPOS[1] + 1 - bus.agnus.hpos;
        // Control words load at the vertical-blank reset line.
        sprite_fetch_control_words_at_reset_line(&mut bus);
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.advance_chipset(after_pair_capture);

        if let Some(enable_hpos) = enable_hpos {
            let before_enable = enable_hpos - bus.agnus.hpos;
            bus.advance_chipset(before_enable);
            bus.write_custom_word_from(0x098, 1 << 12, BeamWriteSource::Cpu);
        }
        let remaining = 0x44 - bus.agnus.hpos;
        bus.advance_chipset(remaining);

        bus.custom_read(0x00E, 2)
    };

    // Match-register writes use the absolute comparator coordinate and
    // a two-CCK delay: slot $3E -> $40 (before the sprite at H=$41.5), whereas
    // slot $40 -> $42 is after its first opaque pixel.
    assert_eq!(clxdat_after_visible_sprite_pixels(1 << 12, None), 0x8200);
    assert_eq!(clxdat_after_visible_sprite_pixels(0, Some(0x3E)), 0x8200);
    assert_eq!(clxdat_after_visible_sprite_pixels(0, Some(0x40)), 0x8000);
}

#[test]
fn ocs_lowres_bitplane_dma_fetches_plane_two_before_plane_one() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3A;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x2000;
    bus.denise.bplpt[0] = 0x0100;
    bus.denise.bplpt[1] = 0x0200;
    bus.display_dma_bplpt[0] = 0x0100;
    bus.display_dma_bplpt[1] = 0x0200;
    write_chip_word(&mut bus, 0x0100, 0x1111);
    write_chip_word(&mut bus, 0x0200, 0x2222);

    bus.advance_chipset(2);
    write_chip_word(&mut bus, 0x0100, 0xAAAA);
    write_chip_word(&mut bus, 0x0200, 0xBBBB);
    bus.advance_chipset(4);

    let row = bus.frame_captured_bitplane_rows()[0].as_ref().unwrap();
    assert_eq!(row.planes[0][0], 0xAAAA);
    assert_eq!(row.planes[1][0], 0x2222);
    assert_eq!(bus.display_dma_bplpt[0], 0x0102);
    assert_eq!(bus.display_dma_bplpt[1], 0x0202);
}

#[test]
fn bitplane_dma_fetch_loads_bpldat_latch() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3A;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    write_chip_word(&mut bus, 0x0100, 0x8001);

    bus.advance_chipset(6);

    assert_eq!(bus.denise.bpldat[0], 0x8001);
}

#[test]
fn bitplane_dma_capture_accumulates_live_dual_playfield_clxdat() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3A;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x2400;
    bus.denise.clxcon = 0x00c3;
    bus.denise.bplpt[0] = 0x0100;
    bus.denise.bplpt[1] = 0x0200;
    bus.display_dma_bplpt[0] = 0x0100;
    bus.display_dma_bplpt[1] = 0x0200;
    write_chip_word(&mut bus, 0x0100, 0x4000);
    write_chip_word(&mut bus, 0x0200, 0x4000);

    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8001);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn latched_playfield_playfield_clxdat_bit_skips_completed_row_scan() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3A;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x2400;
    bus.denise.clxdat = 1;
    bus.denise.bplpt[0] = 0x0100;
    bus.denise.bplpt[1] = 0x0200;
    bus.display_dma_bplpt[0] = 0x0100;
    bus.display_dma_bplpt[1] = 0x0200;
    write_chip_word(&mut bus, 0x0100, 0x4000);
    write_chip_word(&mut bus, 0x0200, 0x8000);

    bus.advance_chipset(6);

    assert_eq!(bus.video_pipeline_stats.collision_calls, 0);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8001);
}

#[test]
fn horizontal_diw_clips_live_playfield_clxdat() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3A;
    bus.denise.diwstrt = 0x2C84;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x2400;
    bus.denise.bplpt[0] = 0x0100;
    bus.denise.bplpt[1] = 0x0200;
    bus.display_dma_bplpt[0] = 0x0100;
    bus.display_dma_bplpt[1] = 0x0200;
    write_chip_word(&mut bus, 0x0100, 0x4000);
    write_chip_word(&mut bus, 0x0200, 0x8000);

    bus.advance_chipset(6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn shifted_horizontal_diw_offsets_live_playfield_clxdat_fetch_origin() {
    let row = CapturedBitplaneRow {
        nplanes: 2,
        words_per_row: 2,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0, 0x1000],
            vec![0, 0x1000],
            vec![0; 2],
            vec![0; 2],
            vec![0; 2],
            vec![0; 2],
            Vec::new(),
            Vec::new(),
        ],
    };
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        0x2400,
        0,
        0,
        0,
        0,
        0x2C93,
        0x2DC1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );

    assert_eq!(
        live_bitplane_collision_bits(
            &row,
            &LiveCollisionLineReplay::from_index(
                control,
                RenderRegisterSnapshot::default(),
                &BeamEventIndex::from_register_writes(&[]),
                RENDER_VISIBLE_START_VPOS as i32,
            ),
            RENDER_VISIBLE_START_VPOS as i32,
        ),
        1
    );
}

#[test]
fn late_bpl1dat_keeps_playfield_collisions_off_until_the_actual_transfer() {
    let row = CapturedBitplaneRow {
        nplanes: 2,
        words_per_row: 24,
        fetch_origin_cck: Some(0x38),
        first_bpl1dat: crate::bus::Bpl1DatCapture::Loaded {
            hpos: 0x47,
            word_idx: 1,
        },
        planes: std::array::from_fn(|_| vec![0; 24]),
    };
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        0x2200,
        0,
        0,
        0,
        0,
        0x2C50,
        0x2DC1,
        DiwHigh::ocs_implicit(),
        0x38,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay {
        line_start: control,
        segments: Vec::new(),
    };
    let source = LiveSpriteCollisionSource {
        group: 0,
        hstart: 0x8C - SPRITE_OUTPUT_DELAY_LORES,
        hsub_70ns: false,
        hsub_35ns: false,
        words: [0xFFFF, 0, 0, 0],
        requires_odd_enable: false,
        wide_presence: [0; 3],
        width_words: 1,
    };
    let beam_y = RENDER_VISIBLE_START_VPOS as i32;
    let gate_x = super::framebuffer_x_for_collision_beam(0x49) - 2;
    let bitplane_bits = |row: &CapturedBitplaneRow, start, stop| {
        super::live_bitplane_collision_bits_in_range(row, &replay, beam_y, start, stop)
    };
    let sprite_bits = |row: &CapturedBitplaneRow, start, stop| {
        live_sprite_playfield_collision_bits_in_range(
            row,
            &[source],
            &replay,
            &replay,
            beam_y,
            start,
            stop,
            Some(0),
            0,
        )
    };

    // CLXCON=0 matches the zero pixels as soon as comparison is enabled.
    assert_eq!(bitplane_bits(&row, gate_x - 12, gate_x), 0);
    assert_eq!(sprite_bits(&row, gate_x - 12, gate_x), 0);
    assert_eq!(bitplane_bits(&row, gate_x, gate_x + 2), 1);
    assert_eq!(sprite_bits(&row, gate_x, gate_x + 2), (1 << 1) | (1 << 5));

    let pending = CapturedBitplaneRow {
        first_bpl1dat: crate::bus::Bpl1DatCapture::Pending,
        ..row
    };
    assert_eq!(bitplane_bits(&pending, gate_x - 12, gate_x + 2), 0);
    assert_eq!(sprite_bits(&pending, gate_x - 12, gate_x + 2), 0);
}

#[test]
fn denise_horizontal_delay_aligns_sprite_playfield_collision_domain() {
    let display_x = live_display_window_x(0x2C81, 0x2DC1, DiwHigh::ocs_implicit()).0;
    // The hardware window edge (62) is off the 4-px copper/register grid;
    // the nearest register-domain position maps one lo-res pixel later.
    let copper_hpos = RENDER_COPPER_WAIT_HPOS_FB0 + ((display_x as u32 + 2) / 4);
    assert_eq!(display_x, STANDARD_VISIBLE_X0 as i32);
    assert_eq!(
        framebuffer_x_for_live_collision_hpos(copper_hpos),
        display_x + 2
    );

    let row = CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0x8000],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            Vec::new(),
            Vec::new(),
        ],
    };
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        0x1000,
        0,
        0,
        0,
        0,
        0x2C81,
        0x2DC1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay {
        line_start: control,
        segments: Vec::new(),
    };
    let source = LiveSpriteCollisionSource {
        group: 0,
        hstart: 0x81 - SPRITE_OUTPUT_DELAY_LORES,
        hsub_70ns: false,
        hsub_35ns: false,
        words: [0x8000, 0, 0, 0],
        requires_odd_enable: false,
        wide_presence: [0; 3],
        width_words: 1,
    };

    assert_eq!(
        live_sprite_playfield_collision_bits_in_range(
            &row,
            &[source],
            &replay,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            display_x - 2,
            display_x,
            Some(0),
            0,
        ),
        0
    );
    assert_ne!(
        live_sprite_playfield_collision_bits_in_range(
            &row,
            &[source],
            &replay,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            display_x,
            display_x + 2,
            Some(0),
            0,
        ) & (1 << 5),
        0
    );
}

#[test]
fn aga_wide_sprite_collision_source_covers_32_and_64_pixels() {
    // FMODE SPR32/SPAGEM make a sprite 32 or 64 pixels wide. Its collision
    // source carries every word the serializer shifts out, not only the
    // first sixteen pixels.
    let control = LiveCollisionControl::from_current(
        AgnusRevision::AgaAlice,
        0x1000,
        0,
        0,
        0,
        0,
        0x2C81,
        0x2DC1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay::from_index(
        control,
        RenderRegisterSnapshot::default(),
        &BeamEventIndex::from_register_writes(&[]),
        RENDER_VISIBLE_START_VPOS as i32,
    );
    for (width_words, pixels) in [(1u8, 16), (2, 32), (4, 64)] {
        let source = LiveSpriteCollisionSource {
            group: 0,
            hstart: 0x81 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0xFFFF, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: live_sprite_wide_presence([0xFFFF; 3], [0; 3], width_words),
            width_words,
        };
        let (start, stop) = live_sprite_source_framebuffer_bounds(&source);
        assert_eq!(stop - start, 2 * pixels, "{width_words} words");
        // Two framebuffer pixels per lores sprite pixel.
        for pixel in 0..80 {
            let presence = live_sprite_source_pixel_presence(&source, &replay, start + 2 * pixel);
            assert_eq!(
                presence.even,
                pixel < pixels,
                "{width_words} words, sprite pixel {pixel}"
            );
        }
    }
}

#[test]
fn aga_wide_sprite_collision_source_reads_each_word_in_output_order() {
    // A 64-pixel sprite whose only set pixels are the last pixel of the
    // second word (DATB) and the first pixel of the fourth word (DATA).
    let control = LiveCollisionControl::from_current(
        AgnusRevision::AgaAlice,
        0x1000,
        0,
        0,
        0,
        0,
        0x2C81,
        0x2DC1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay::from_index(
        control,
        RenderRegisterSnapshot::default(),
        &BeamEventIndex::from_register_writes(&[]),
        RENDER_VISIBLE_START_VPOS as i32,
    );
    let source = LiveSpriteCollisionSource {
        group: 0,
        hstart: 0x81 - SPRITE_OUTPUT_DELAY_LORES,
        hsub_70ns: false,
        hsub_35ns: false,
        words: [0, 0, 0, 0],
        requires_odd_enable: false,
        wide_presence: live_sprite_wide_presence([0, 0, 0x8000], [0x0001, 0, 0], 4),
        width_words: 4,
    };
    assert!(live_sprite_source_has_pixels(&source));
    let (start, _) = live_sprite_source_framebuffer_bounds(&source);
    let lit: Vec<i32> = (0..64)
        .filter(|&pixel| {
            live_sprite_source_pixel_presence(&source, &replay, start + 2 * pixel).even
        })
        .collect();
    assert_eq!(lit, [31, 48]);

    // A narrower mode ignores the words it does not shift out.
    assert_eq!(
        live_sprite_wide_presence([0x1111, 0x2222, 0x3333], [0; 3], 2),
        [0x1111, 0, 0]
    );
    assert_eq!(
        live_sprite_wide_presence([0x1111, 0x2222, 0x3333], [0; 3], 1),
        [0; 3]
    );
}

#[test]
fn aga_wide_sprite_collision_sources_take_every_serialized_word() {
    // A DMA-fetched 64-pixel line whose first word is empty still collides:
    // the source is built from all four words the fetch delivered.
    let line = CapturedSpriteLine {
        sprite: 2,
        hstart: 0x90,
        hsub_70ns: false,
        hsub_35ns: false,
        beam_y: 42,
        data: 0,
        datb: 0,
        data_ext: [0, 0x0100, 0],
        datb_ext: [0, 0, 0x0001],
        width_words: 4,
        attached: false,
    };
    let timeline = super::SpriteDmaMatchTimeline::new(0x000C, std::iter::empty());
    let sources = super::live_sprite_collision_sources_with_beam_gated_odd(&[line], 42, &timeline);
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].width_words, 4);
    assert_eq!(sources[0].wide_presence, [0, 0x0100, 0x0001]);

    // A CPU-written SPRxDATA/SPRxDATB pair repeats across the width FMODE
    // selects; with FMODE clear the sprite stays 16 pixels wide.
    for (fmode, width_words, wide_presence) in [
        (0x0000, 1, [0; 3]),
        (0x0004, 2, [0xA005, 0, 0]),
        (0x0008, 2, [0xA005, 0, 0]),
        (0x000C, 4, [0xA005; 3]),
    ] {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        bus.agnus.write_fmode(fmode);
        let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
        bus.denise.sprpos[0] = pos;
        bus.denise.sprctl[0] = ctl;
        bus.denise.sprdata[0] = 0xA000;
        bus.denise.sprdatb[0] = 0x0005;
        bus.denise.spr_armed[0] = true;
        let frame_base = bus.capture_render_snapshot();
        let event_index = BeamEventIndex::from_register_writes(&[]);
        let sources = live_manual_sprite_collision_sources(
            frame_base,
            &event_index,
            0x2C,
            0,
            super::RENDER_FRAMEBUFFER_WIDTH,
            true,
        );
        assert_eq!(sources.len(), 1, "FMODE {fmode:#06X}");
        assert_eq!(sources[0].source.words, [0xA000, 0x0005, 0, 0]);
        assert_eq!(
            sources[0].source.width_words, width_words,
            "FMODE {fmode:#06X}"
        );
        assert_eq!(
            sources[0].source.wide_presence, wide_presence,
            "FMODE {fmode:#06X}"
        );
    }
}

#[test]
fn sprite_sprite_clxdat_waits_for_bpl1dat_display_enable() {
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        0x1000,
        0,
        0,
        0,
        0,
        ((RENDER_VISIBLE_START_VPOS as u16) << 8) | RENDER_DIW_HSTART_FB0 as u16,
        ((RENDER_VISIBLE_START_VPOS as u16 + 1) << 8) | 0x00C1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay {
        line_start: control,
        segments: Vec::new(),
    };
    let sources = [
        LiveSpriteCollisionSource {
            group: 0,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
        LiveSpriteCollisionSource {
            group: 1,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
    ];

    assert_eq!(
        live_sprite_sprite_collision_bits(
            &sources,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            0,
            2,
            None,
            0,
        ),
        0
    );
    assert_eq!(
        live_sprite_sprite_collision_bits(
            &sources,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            0,
            2,
            Some(2),
            0,
        ),
        0
    );
    assert_eq!(
        live_sprite_sprite_collision_bits(
            &sources,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            0,
            2,
            Some(0),
            0,
        ) & (1 << 9),
        1 << 9
    );
}

#[test]
fn live_sprite_sprite_clxdat_skips_already_latched_bits() {
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        0x1000,
        0,
        0,
        0,
        0,
        ((RENDER_VISIBLE_START_VPOS as u16) << 8) | RENDER_DIW_HSTART_FB0 as u16,
        ((RENDER_VISIBLE_START_VPOS as u16 + 1) << 8) | 0x00C1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay {
        line_start: control,
        segments: Vec::new(),
    };
    let sources = [
        LiveSpriteCollisionSource {
            group: 0,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
        LiveSpriteCollisionSource {
            group: 1,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
        LiveSpriteCollisionSource {
            group: 2,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
    ];

    let clxdat = live_sprite_sprite_collision_bits(
        &sources,
        &replay,
        RENDER_VISIBLE_START_VPOS as i32,
        0,
        2,
        Some(0),
        1 << 9,
    );

    assert_eq!(clxdat & (1 << 9), 0);
    assert_ne!(clxdat & (1 << 10), 0);
    assert_ne!(clxdat & (1 << 12), 0);
}

#[test]
fn live_sprite_playfield_clxdat_skips_already_latched_bits() {
    let display_x = live_display_window_x(0x2C81, 0x2DC1, DiwHigh::ocs_implicit()).0;
    let row = CapturedBitplaneRow {
        nplanes: 1,
        words_per_row: 1,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0x8000],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            Vec::new(),
            Vec::new(),
        ],
    };
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        0x1000,
        0,
        0,
        0,
        0,
        0x2C81,
        0x2DC1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay {
        line_start: control,
        segments: Vec::new(),
    };
    let source = LiveSpriteCollisionSource {
        group: 0,
        hstart: 0x81 - SPRITE_OUTPUT_DELAY_LORES,
        hsub_70ns: false,
        hsub_35ns: false,
        words: [0x8000, 0, 0, 0],
        requires_odd_enable: false,
        wide_presence: [0; 3],
        width_words: 1,
    };

    let clxdat = live_sprite_playfield_collision_bits_in_range(
        &row,
        &[source],
        &replay,
        &replay,
        RENDER_VISIBLE_START_VPOS as i32,
        display_x,
        display_x + 2,
        Some(0),
        1 << 5,
    );
    assert_ne!(clxdat & (1 << 1), 0);
    assert_eq!(clxdat & (1 << 5), 0);
    assert_eq!(
        live_sprite_playfield_collision_bits_in_range(
            &row,
            &[source],
            &replay,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            display_x,
            display_x + 2,
            Some(0),
            (1 << 1) | (1 << 5),
        ),
        0
    );
    assert_ne!(
        live_sprite_playfield_collision_bits_in_range(
            &row,
            &[source],
            &replay,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            display_x,
            display_x + 2,
            Some(0),
            1 << 1,
        ) & (1 << 5),
        0
    );
}

#[test]
fn brdsprt_bypasses_bpl1dat_display_enable_for_live_sprite_clxdat() {
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        BPLCON0_ECSENA | 0x1000,
        0,
        BPLCON3_BRDSPRT,
        0,
        0,
        ((RENDER_VISIBLE_START_VPOS as u16) << 8) | RENDER_DIW_HSTART_FB0 as u16,
        ((RENDER_VISIBLE_START_VPOS as u16 + 1) << 8) | 0x00C1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay {
        line_start: control,
        segments: Vec::new(),
    };
    let sources = [
        LiveSpriteCollisionSource {
            group: 0,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
        LiveSpriteCollisionSource {
            group: 1,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
    ];

    assert_eq!(
        live_sprite_sprite_collision_bits(
            &sources,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            0,
            2,
            None,
            0,
        ) & (1 << 9),
        1 << 9
    );
}

#[test]
fn brdrblnk_suppresses_brdsprt_live_sprite_clxdat_bypass() {
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        BPLCON0_ECSENA | 0x1000,
        0,
        BPLCON3_BRDSPRT | BPLCON3_BRDRBLNK,
        0,
        0,
        ((RENDER_VISIBLE_START_VPOS as u16) << 8) | RENDER_DIW_HSTART_FB0 as u16,
        ((RENDER_VISIBLE_START_VPOS as u16 + 1) << 8) | 0x00C1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay {
        line_start: control,
        segments: Vec::new(),
    };
    let sources = [
        LiveSpriteCollisionSource {
            group: 0,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
        LiveSpriteCollisionSource {
            group: 1,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
    ];

    assert_eq!(
        live_sprite_sprite_collision_bits(
            &sources,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            0,
            2,
            None,
            0,
        ) & (1 << 9),
        0
    );
}

#[test]
fn manual_bpl1dat_display_enable_allows_live_sprite_clxdat_on_vertically_closed_diw_line() {
    let control = LiveCollisionControl::from_current(
        AgnusRevision::Ocs,
        0x1000,
        0,
        0,
        0,
        0,
        ((RENDER_VISIBLE_START_VPOS as u16 + 10) << 8) | RENDER_DIW_HSTART_FB0 as u16,
        ((RENDER_VISIBLE_START_VPOS as u16 + 20) << 8) | 0x00C1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
    );
    let replay = LiveCollisionLineReplay {
        line_start: control,
        segments: Vec::new(),
    };
    let sources = [
        LiveSpriteCollisionSource {
            group: 0,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
        LiveSpriteCollisionSource {
            group: 1,
            hstart: RENDER_DIW_HSTART_FB0 - SPRITE_OUTPUT_DELAY_LORES,
            hsub_70ns: false,
            hsub_35ns: false,
            words: [0x8000, 0, 0, 0],
            requires_odd_enable: false,
            wide_presence: [0; 3],
            width_words: 1,
        },
    ];

    assert_eq!(
        live_sprite_sprite_collision_bits(
            &sources,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            0,
            2,
            None,
            0,
        ) & (1 << 9),
        0
    );
    assert_eq!(
        live_sprite_sprite_collision_bits(
            &sources,
            &replay,
            RENDER_VISIBLE_START_VPOS as i32,
            0,
            2,
            Some(0),
            0,
        ) & (1 << 9),
        1 << 9
    );
}

#[test]
fn bpldat_writes_update_latched_planes_for_live_playfield_clxdat() {
    let clxdat_after_row_capture = |bpldat_hpos: Option<u32>| {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = 0x3A;
        bus.denise.diwstrt = 0x2C83;
        bus.denise.diwstop = 0x2DC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x0040;
        bus.denise.bplcon0 = 0x7400;
        bus.denise.clxcon = 0x0861;
        for plane in 0..4 {
            let ptr = 0x0100 + plane * 0x40;
            bus.denise.bplpt[plane] = ptr as u32;
            bus.display_dma_bplpt[plane] = ptr as u32;
        }
        bus.current_frame_render_base = bus.capture_render_snapshot();
        write_chip_word(&mut bus, 0x0100, 0);
        write_chip_word(&mut bus, 0x0102, 0x8000);

        if let Some(bpldat_hpos) = bpldat_hpos {
            let before_bpldat = bpldat_hpos - bus.agnus.hpos;
            bus.advance_chipset(before_bpldat);
            bus.write_custom_word_from(0x11A, 0x8000, BeamWriteSource::Cpu);
        }
        let remaining = 0x48 - bus.agnus.hpos;
        advance_collision_fixture_observation(&mut bus, remaining);

        bus.custom_read(0x00E, 2)
    };

    // Slot $3A: the BPLxDAT event records at $3E (slot + write-effect
    // delay), the boundary the pre-delay test staged directly.
    assert_eq!(clxdat_after_row_capture(None), 0x8000);
    assert_eq!(clxdat_after_row_capture(Some(0x3A)), 0x8001);
}

#[test]
fn same_line_bplcon0_dual_playfield_enable_preserves_pf_pf_collision() {
    let clxdat_after_row_capture = |initial_bplcon0, enable_hpos: Option<u32>| {
        let mut bus = empty_bus();
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = 0x3A;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2DC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x0040;
        bus.denise.bplcon0 = initial_bplcon0;
        bus.denise.clxcon = 0x00c3;
        bus.denise.bplpt[0] = 0x0100;
        bus.denise.bplpt[1] = 0x0200;
        bus.display_dma_bplpt[0] = 0x0100;
        bus.display_dma_bplpt[1] = 0x0200;
        bus.current_frame_render_base = bus.capture_render_snapshot();
        write_chip_word(&mut bus, 0x0100, 0x4000);
        write_chip_word(&mut bus, 0x0102, 0);
        write_chip_word(&mut bus, 0x0200, 0x4000);
        write_chip_word(&mut bus, 0x0202, 0);

        if let Some(enable_hpos) = enable_hpos {
            let before_enable = enable_hpos - bus.agnus.hpos;
            bus.advance_chipset(before_enable);
            bus.write_custom_word_from(0x100, 0x2400, BeamWriteSource::Cpu);
        }
        let remaining = 0x48 - bus.agnus.hpos;
        bus.advance_chipset(remaining);

        bus.custom_read(0x00E, 2)
    };

    assert_eq!(clxdat_after_row_capture(0x2400, None), 0x8001);
    assert_eq!(clxdat_after_row_capture(0x2000, Some(0x40)), 0x8001);
}

#[test]
fn captured_sprite_and_bitplane_rows_accumulate_live_sprite_playfield_clxdat() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0300usize;
    // hstart +1 vs the pre-fix value: sprite comparator positions share
    // Denise's counter and moved with the corrected window-edge anchor
    // (2H-196); the beam-anchored playfield sample did not.
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0082);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x8000);
    write_chip_word(&mut bus, sprite_ptr + 6, 0);
    write_chip_word(&mut bus, sprite_ptr + 8, 0);
    write_chip_word(&mut bus, sprite_ptr + 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    // One-bitplane playfield: match only bitplane 1 so the absent (zero)
    // planes 2-6 still match. The default CLXCON_RESET wants all six planes
    // = 1, which one plane cannot satisfy -> no collision on hardware.
    bus.denise.clxcon = 0x0FC1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
    write_chip_word(&mut bus, 0x0100, 0x4000);

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(1);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
    let remaining = 0x40 - bus.agnus.hpos;
    advance_collision_fixture_observation(&mut bus, remaining);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8022);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn explicit_bpl1dat_output_accumulates_live_sprite_playfield_clxdat() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0300usize;
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0083);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x8000);
    write_chip_word(&mut bus, sprite_ptr + 6, 0);
    write_chip_word(&mut bus, sprite_ptr + 8, 0);
    write_chip_word(&mut bus, sprite_ptr + 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x1000;
    // One-bitplane playfield: enable all plane-collision inputs but only match
    // bitplane 1 (MVBP1), so the absent planes 2-6 (which read 0) still match.
    // The default CLXCON_RESET (0x0FFF) demands all six planes = 1, which a
    // one-plane playfield can never satisfy -> no collision on real hardware.
    bus.denise.clxcon = 0x0FC1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;
    bus.current_frame_render_base = bus.capture_render_snapshot();

    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(2);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);

    // Slot $34: the BPL1DAT event records at $38 (slot + write-effect
    // delay), the same boundary the pre-delay test staged directly.
    let before_bpl1dat = 0x34 - bus.agnus.hpos;
    bus.advance_chipset(before_bpl1dat);
    bus.write_custom_word_from(0x110, 0x8000, BeamWriteSource::Cpu);
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8020);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn manual_sprite_and_bpl1dat_writes_accumulate_live_sprite_playfield_clxdat() {
    let mut bus = empty_bus();
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0083);
    bus.agnus.vpos = 0x2C;
    // Slot $34: the write events record at $38 (slot + write-effect delay).
    bus.agnus.hpos = 0x34;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.bplcon0 = 0x1000;
    // One-bitplane playfield: match only bitplane 1 (absent planes 2-6 read 0
    // and still match); CLXCON_RESET's all-six-planes=1 never matches.
    bus.denise.clxcon = 0x0FC1;
    bus.denise.write_sprpos(0, pos);
    bus.denise.write_sprctl(0, ctl);
    bus.current_frame_render_base = bus.capture_render_snapshot();

    bus.write_custom_word_from(0x144, 0x8000, BeamWriteSource::Cpu);
    bus.write_custom_word_from(0x110, 0x8000, BeamWriteSource::Cpu);
    advance_collision_fixture_observation(&mut bus, 6);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8020);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn same_line_bplcon1_scroll_increase_latches_later_live_sprite_playfield_clxdat() {
    let mut bus = empty_bus();
    let sprite_ptr = 0x0300usize;
    // hstart +1 vs the pre-fix value: sprite comparator positions share
    // Denise's counter and moved with the corrected window-edge anchor
    // (2H-196); the beam-anchored playfield sample did not.
    let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0094);
    write_chip_word(&mut bus, sprite_ptr, pos);
    write_chip_word(&mut bus, sprite_ptr + 2, ctl);
    write_chip_word(&mut bus, sprite_ptr + 4, 0x8000);
    write_chip_word(&mut bus, sprite_ptr + 6, 0);
    write_chip_word(&mut bus, sprite_ptr + 8, 0);
    write_chip_word(&mut bus, sprite_ptr + 10, 0);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.denise.diwstrt = 0x2C83;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.bplcon1 = 0;
    // One-bitplane playfield: match only bitplane 1 (absent planes 2-6 read 0
    // and still match); CLXCON_RESET's all-six-planes=1 never matches.
    bus.denise.clxcon = 0x0FC1;
    bus.denise.sprpt[0] = sprite_ptr as u32;
    bus.display_dma_sprpt[0] = sprite_ptr as u32;
    bus.denise.bplpt[0] = 0x0100;
    bus.display_dma_bplpt[0] = 0x0100;
    bus.current_frame_render_base = bus.capture_render_snapshot();
    write_chip_word(&mut bus, 0x0100, 0x0001);

    // Slot $3C: the BPLCON1 event records at $40 (slot + write-effect
    // delay), the same boundary the pre-delay test staged directly.
    let before_scroll_write = 0x3C - bus.agnus.hpos;
    // Control words load at the vertical-blank reset line.
    sprite_fetch_control_words_at_reset_line(&mut bus);
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
    bus.advance_chipset(before_scroll_write);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);

    bus.write_custom_word_from(0x102, 0x0004, BeamWriteSource::Cpu);
    let remaining = 0x48 - bus.agnus.hpos;
    advance_collision_fixture_observation(&mut bus, remaining);

    assert_eq!(bus.custom_read(0x00E, 2), 0x8022);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn same_line_clxcon_odd_sprite_enable_does_not_retime_earlier_live_sprite_playfield_clxdat() {
    let clxdat_after_row_capture = |initial_clxcon, enable_hpos: Option<u32>| {
        let mut bus = empty_bus();
        let sprite_ptr = 0x0300usize;
        let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0083);
        write_chip_word(&mut bus, sprite_ptr, pos);
        write_chip_word(&mut bus, sprite_ptr + 2, ctl);
        write_chip_word(&mut bus, sprite_ptr + 4, 0x8000);
        write_chip_word(&mut bus, sprite_ptr + 6, 0);
        write_chip_word(&mut bus, sprite_ptr + 8, 0);
        write_chip_word(&mut bus, sprite_ptr + 10, 0);

        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN | DMACON_BPLEN;
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.denise.diwstrt = 0x2C83;
        bus.denise.diwstop = 0x2DC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x0040;
        bus.denise.bplcon0 = 0x1000;
        bus.denise.clxcon = initial_clxcon;
        bus.denise.sprpt[1] = sprite_ptr as u32;
        bus.display_dma_sprpt[1] = sprite_ptr as u32;
        bus.denise.bplpt[0] = 0x0100;
        bus.display_dma_bplpt[0] = 0x0100;
        bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
        bus.current_frame_render_base = bus.capture_render_snapshot();
        write_chip_word(&mut bus, 0x0100, 0x8000);
        write_chip_word(&mut bus, 0x0102, 0);

        // Control words load at the vertical-blank reset line.
        sprite_fetch_control_words_at_reset_line(&mut bus);
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.advance_chipset(1);
        assert_eq!(bus.custom_read(0x00E, 2), 0x8000);

        if let Some(enable_hpos) = enable_hpos {
            let before_enable = enable_hpos - bus.agnus.hpos;
            bus.advance_chipset(before_enable);
            bus.write_custom_word_from(0x098, 1 << 12, BeamWriteSource::Cpu);
        }
        let remaining = 0x48 - bus.agnus.hpos;
        bus.advance_chipset(remaining);

        bus.custom_read(0x00E, 2)
    };

    assert_eq!(clxdat_after_row_capture(1 << 12, None), 0x8022);
    assert_eq!(clxdat_after_row_capture(0, Some(0x40)), 0x8000);
}

#[test]
fn bplcon3_spres_hires_narrows_live_sprite_playfield_clxdat() {
    let clxdat_after_bitplane_row_capture = |bplcon3| {
        let mut bus = empty_bus();
        let sprite_ptr = 0x0300usize;
        // hstart +1 vs the pre-fix value: see the sibling clxdat tests.
        let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0082);
        write_chip_word(&mut bus, sprite_ptr, pos);
        write_chip_word(&mut bus, sprite_ptr + 2, ctl);
        write_chip_word(&mut bus, sprite_ptr + 4, 0x8000);
        write_chip_word(&mut bus, sprite_ptr + 6, 0);
        write_chip_word(&mut bus, sprite_ptr + 8, 0);
        write_chip_word(&mut bus, sprite_ptr + 10, 0);

        // SPRES is a Lisa field: ECS Denise has no such BPLCON3 bits.
        bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN | DMACON_BPLEN;
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2DC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x0038;
        bus.denise.bplcon0 = 0x9000 | BPLCON0_ECSENA;
        bus.denise.bplcon3 = bplcon3;
        // One-bitplane playfield: match only bitplane 1 so the absent planes
        // 2-6 still match (CLXCON_RESET's all-six=1 never matches one plane).
        bus.denise.clxcon = 0x0FC1;
        bus.denise.sprpt[0] = sprite_ptr as u32;
        bus.display_dma_sprpt[0] = sprite_ptr as u32;
        bus.denise.bplpt[0] = 0x0100;
        bus.display_dma_bplpt[0] = 0x0100;
        write_chip_word(&mut bus, 0x0100, 0x0004);
        write_chip_word(&mut bus, 0x0102, 0);

        // Control words load at the vertical-blank reset line.
        sprite_fetch_control_words_at_reset_line(&mut bus);
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.advance_chipset(1);
        let remaining = 0x40 - bus.agnus.hpos;
        advance_collision_fixture_observation(&mut bus, remaining);

        bus.custom_read(0x00E, 2)
    };

    assert_eq!(clxdat_after_bitplane_row_capture(0), 0x8022);
    assert_eq!(
        clxdat_after_bitplane_row_capture(BPLCON3_SPRES_HIRES),
        0x8020
    );
}

#[test]
fn same_line_bplcon3_spres_write_does_not_retime_earlier_live_sprite_playfield_clxdat() {
    let clxdat_after_bitplane_row_capture = |spres_hpos: Option<u32>| {
        let mut bus = empty_bus();
        let sprite_ptr = 0x0300usize;
        // hstart +1 vs the pre-fix value: see the sibling clxdat tests.
        let (pos, ctl) = sprite_control_words_for_output(0x2C, 0x2D, 0x0082);
        write_chip_word(&mut bus, sprite_ptr, pos);
        write_chip_word(&mut bus, sprite_ptr + 2, ctl);
        write_chip_word(&mut bus, sprite_ptr + 4, 0x8000);
        write_chip_word(&mut bus, sprite_ptr + 6, 0);
        write_chip_word(&mut bus, sprite_ptr + 8, 0);
        write_chip_word(&mut bus, sprite_ptr + 10, 0);

        // SPRES is a Lisa field: ECS Denise has no such BPLCON3 bits.
        bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN | DMACON_BPLEN;
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.denise.diwstrt = 0x2C81;
        bus.denise.diwstop = 0x2DC1;
        bus.denise.ddfstrt = 0x0038;
        bus.denise.ddfstop = 0x0038;
        bus.denise.bplcon0 = 0x9000 | BPLCON0_ECSENA;
        bus.denise.bplcon3 = 0;
        // One-bitplane playfield: match only bitplane 1 so the absent planes
        // 2-6 still match (CLXCON_RESET's all-six=1 never matches one plane).
        bus.denise.clxcon = 0x0FC1;
        bus.denise.sprpt[0] = sprite_ptr as u32;
        bus.display_dma_sprpt[0] = sprite_ptr as u32;
        bus.denise.bplpt[0] = 0x0100;
        bus.display_dma_bplpt[0] = 0x0100;
        bus.current_frame_render_base = bus.capture_render_snapshot();
        write_chip_word(&mut bus, 0x0100, 0x0004);
        write_chip_word(&mut bus, 0x0102, 0);

        // Control words load at the vertical-blank reset line.
        sprite_fetch_control_words_at_reset_line(&mut bus);
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = SPRITE_DMA_SLOT1_HPOS[0] - 1;
        bus.advance_chipset(1);
        if let Some(spres_hpos) = spres_hpos {
            let before_spres = spres_hpos - bus.agnus.hpos;
            bus.advance_chipset(before_spres);
            bus.write_custom_word_from(0x106, BPLCON3_SPRES_HIRES, BeamWriteSource::Cpu);
        }
        let remaining = 0x40 - bus.agnus.hpos;
        advance_collision_fixture_observation(&mut bus, remaining);

        bus.custom_read(0x00E, 2)
    };

    // The BPLCON3 events record at the write slot + the write-effect delay:
    // slot $34 -> event $38 (retimes the sprite before its pixels), slot
    // $36 -> event $3A (too late) -- the same recorded boundary the
    // pre-delay test staged directly at $38/$3A.
    assert_eq!(clxdat_after_bitplane_row_capture(None), 0x8022);
    assert_eq!(clxdat_after_bitplane_row_capture(Some(0x34)), 0x8020);
    assert_eq!(clxdat_after_bitplane_row_capture(Some(0x36)), 0x8022);
}

#[test]
fn serial_receive_completion_preempts_the_cpu_slice() {
    // A word finishing in Paula's receiver raises RBF through the same
    // slice-preempting path as every other interrupt source. Regression:
    // the serial tick's bits were OR'd into INTREQ silently, so a running
    // CPU stayed blind to RBF until its instruction slice ran out --
    // longer than a character time at BBS baud rates, overrunning the
    // one-word receive buffer before the guest handler ran.
    let mut bus = empty_bus();
    let (sink, handle) = crate::serial::ChannelSerialSink::pair();
    bus.paula.serial = Box::new(sink);
    bus.paula.serper = 0; // 1 cck per bit: a word completes in 10 ccks
    handle.push_input(b"a");
    bus.begin_cpu_slice();

    bus.advance_devices(20);

    assert!(bus.slice_preempted);
    assert_ne!(bus.paula.intreq & crate::chipset::paula::INT_RBF, 0);
}

#[test]
fn bltsize_starts_dma_and_preempts_cpu_slice_without_irq_preempt() {
    let mut bus = empty_bus();
    bus.paula.intena = INT_BLIT;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x0100;
    bus.begin_cpu_slice();

    let preempt = bus.custom_write(0x058, 2, (1 << 6) | 1);

    assert!(!preempt);
    assert!(bus.slice_preempted);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert!(bus.blitter.busy);
    assert_eq!(bus.next_blitter_completion_cck(), Some(6));
    bus.advance_chipset(1);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert!(bus.blitter.busy);
    assert_eq!(bus.next_blitter_completion_cck(), Some(5));
    bus.advance_chipset(8);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert!(!bus.blitter.busy);
    assert_eq!(bus.next_blitter_completion_cck(), None);
}

#[test]
fn lowmem_blit_diagnostic_uses_mode_specific_write_gate() {
    let mut bus = empty_bus();
    bus.blitter.bltdpt = 0x0FFE;

    bus.blitter.bltcon0 = BLTCON0_USE_D;
    bus.blitter.bltcon1 = 0;
    assert!(
        bus.blitter_start_may_write_lowmem(),
        "normal mode writes through channel D"
    );

    bus.blitter.bltcon1 = BLTCON1_DOFF;
    assert!(
        !bus.blitter_start_may_write_lowmem(),
        "normal mode DOFF suppresses the D-channel store"
    );

    bus.blitter.bltcon0 = BLTCON0_USE_C;
    bus.blitter.bltcon1 = BLTCON1_LINE;
    assert!(
        bus.blitter_start_may_write_lowmem(),
        "line mode stores are gated by channel C"
    );

    bus.blitter.bltcon0 = BLTCON0_USE_D;
    assert!(
        !bus.blitter_start_may_write_lowmem(),
        "line mode does not use channel D enable as the store gate"
    );

    bus.blitter.bltcon0 = BLTCON0_USE_C;
    bus.blitter.bltdpt = 0x1000;
    assert!(
        !bus.blitter_start_may_write_lowmem(),
        "the diagnostic only trips for the exception-vector area"
    );

    bus.diag_lowmem_blit = true;
    bus.reset_transient_diagnostics_after_state_load();
    assert!(
        !bus.diag_lowmem_blit,
        "a restored save state must not replay stale diagnostic alarms"
    );

    // The alarm is host diagnostics, not machine state: it never enters
    // the serialized layout, so a state written while it is latched is
    // byte-identical to one written while it is clear.
    bus.diag_lowmem_blit = true;
    let latched = bincode::serialize(&bus).expect("serialize bus with the alarm latched");
    bus.diag_lowmem_blit = false;
    let clear = bincode::serialize(&bus).expect("serialize bus with the alarm clear");
    assert_eq!(
        latched, clear,
        "diag_lowmem_blit must be excluded from the save-state layout"
    );
}

#[test]
fn blit_start_preserves_masked_request_until_acknowledged() {
    for extended in [false, true] {
        let mut bus = empty_bus();
        if extended {
            bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
        }
        bus.irq_latency_setting = 6;
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
        bus.agnus.hpos = 0x20;
        bus.blitter.bltcon0 = BLTCON0_USE_D;
        bus.begin_cpu_slice();

        // Poll the first blit with BLIT interrupts disabled.
        bus.custom_write(0x058, 2, (1 << 6) | 1);
        bus.advance_chipset(8);
        assert!(!bus.blitter.busy);
        assert_ne!(bus.read_custom_word(0x01E) & INT_BLIT, 0);

        // Enable BLIT while the second transfer is still running.
        if extended {
            bus.custom_write(0x05C, 2, 1);
            bus.custom_write(0x05E, 2, 16);
        } else {
            bus.custom_write(0x058, 2, (1 << 6) | 16);
        }
        assert_ne!(bus.read_custom_word(0x01E) & INT_BLIT, 0);
        bus.write_custom_word_from(0x09A, 0x8000 | INT_MASTER | INT_BLIT, BeamWriteSource::Cpu);
        assert_eq!(bus.next_irq_visible_cck(), Some(6));
        bus.advance_chipset(6);
        assert!(bus.blitter.busy);
        assert_ne!(bus.cpu_visible_intreq() & INT_BLIT, 0);

        bus.write_custom_word_from(0x09C, INT_BLIT, BeamWriteSource::Cpu);
        assert_eq!(bus.read_custom_word(0x01E) & INT_BLIT, 0);
        bus.advance_chipset(64);
        assert_ne!(bus.cpu_visible_intreq() & INT_BLIT, 0);
    }
}

#[test]
fn blit_start_preserves_previous_completions_irq_countdown() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = BLTCON0_USE_D;
    bus.begin_cpu_slice();
    bus.custom_write(0x058, 2, (1 << 6) | 1);
    bus.advance_chipset(bus.next_blitter_completion_cck().unwrap());
    assert_eq!(bus.next_blitter_irq_cck(), Some(1));

    bus.custom_write(0x058, 2, (1 << 6) | 16);
    assert_eq!(bus.read_custom_word(0x01E) & INT_BLIT, 0);
    bus.advance_chipset(1);
    assert!(bus.blitter.busy);
    assert_ne!(bus.read_custom_word(0x01E) & INT_BLIT, 0);
}

#[test]
fn intreq_blit_ack_rearms_interrupt_recognition_for_next_completion() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;
    bus.paula.intena = INT_MASTER | INT_BLIT;
    bus.paula.intreq = INT_BLIT;
    bus.arm_irq_recognition_latency();
    assert_eq!(bus.irq_latency_last_pending & INT_BLIT, INT_BLIT);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x0100;
    bus.begin_cpu_slice();

    assert!(!bus.custom_write(0x058, 2, (1 << 6) | 1));
    assert_eq!(bus.irq_latency_last_pending & INT_BLIT, INT_BLIT);
    bus.write_custom_word_from(0x09C, INT_BLIT, BeamWriteSource::Cpu);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.irq_latency_last_pending & INT_BLIT, 0);
    assert_eq!(bus.irq_latency_mask & INT_BLIT, 0);

    let completion_cck = bus.next_blitter_completion_cck().unwrap();
    bus.advance_chipset(completion_cck);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), Some(1));
    bus.advance_chipset(1);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_ne!(bus.read_custom_word(0x01E) & INT_BLIT, 0);
    assert_eq!(bus.irq_latency_mask & INT_BLIT, INT_BLIT);
    assert_eq!(bus.cpu_visible_intreq() & INT_BLIT, 0);
    assert_eq!(bus.next_irq_visible_cck(), Some(4));

    // Earlier readback does not move the absolute CPU recognition deadline.
    bus.advance_chipset(3);
    assert_eq!(bus.cpu_visible_intreq() & INT_BLIT, 0);
    bus.advance_chipset(1);
    assert_ne!(bus.cpu_visible_intreq() & INT_BLIT, 0);
}

#[test]
fn software_intreq_blit_write_keeps_the_full_irq_recognition_delay() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;
    bus.paula.intena = INT_MASTER | INT_BLIT;

    assert!(bus.write_custom_word_from(0x09C, 0x8000 | INT_BLIT, BeamWriteSource::Cpu,));

    assert_ne!(bus.read_custom_word(0x01E) & INT_BLIT, 0);
    assert_eq!(bus.next_irq_visible_cck(), Some(6));
    assert_eq!(bus.cpu_visible_intreq() & INT_BLIT, 0);
    bus.advance_chipset(5);
    assert_eq!(bus.cpu_visible_intreq() & INT_BLIT, 0);
    bus.advance_chipset(1);
    assert_ne!(bus.cpu_visible_intreq() & INT_BLIT, 0);
}

// Paula's IPL outputs trail INTENA on both edges: a source software unmasks
// and masks again three colour clocks later still shows at the IPL inputs,
// from the unmask's recognition deadline until the same delay after the
// mask write. Only the machines outside the measured 68000 A500 poll model
// take this path.
#[test]
fn cpu_masked_source_still_reaches_the_ipl_inputs_as_a_pulse() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;
    bus.set_cpu_clocks_per_cck(4);
    bus.paula.intena = INT_MASTER;
    bus.paula.intreq = INT_DSKBLK;
    bus.note_irq_latches_changed();
    bus.advance_chipset(20);

    bus.write_custom_word_from(0x09A, 0x8000 | INT_DSKBLK, BeamWriteSource::Cpu);
    bus.advance_chipset(3);
    assert_eq!(bus.cpu_visible_intreq() & INT_DSKBLK, 0);
    bus.write_custom_word_from(0x09A, INT_DSKBLK, BeamWriteSource::Cpu);
    assert_eq!(bus.cpu_masked_irq_pulse(), 0, "unmask deadline not reached");
    // The CPU may not be run past the moment it arrives.
    assert_eq!(bus.next_irq_visible_cck(), Some(3));
    bus.advance_chipset(2);
    assert_eq!(bus.cpu_masked_irq_pulse(), 0, "five cck after the unmask");
    assert_eq!(bus.next_irq_visible_cck(), Some(1));
    bus.advance_chipset(1);
    assert_eq!(bus.cpu_masked_irq_pulse(), INT_DSKBLK, "the unmask arrives");
    assert_eq!(bus.next_irq_visible_cck(), None);
    bus.advance_chipset(2);
    assert_eq!(bus.cpu_masked_irq_pulse(), INT_DSKBLK);
    bus.advance_chipset(1);
    assert_eq!(bus.cpu_masked_irq_pulse(), 0, "the mask write arrives");
}

// A source that was already visible when it was masked stays eligible for
// the same delay, and acknowledging it in INTREQ ends the pulse at once.
#[test]
fn cpu_masked_visible_source_lingers_until_acknowledged() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;
    bus.set_cpu_clocks_per_cck(4);
    bus.paula.intena = INT_MASTER | INT_DSKBLK;
    bus.paula.intreq = INT_DSKBLK;
    bus.note_irq_latches_changed();
    bus.advance_chipset(20);
    assert_ne!(bus.cpu_visible_intreq() & INT_DSKBLK, 0);

    bus.write_custom_word_from(0x09A, INT_DSKBLK, BeamWriteSource::Cpu);
    assert_eq!(bus.cpu_masked_irq_pulse(), INT_DSKBLK);
    bus.advance_chipset(5);
    assert_eq!(bus.cpu_masked_irq_pulse(), INT_DSKBLK);
    bus.write_custom_word_from(0x09C, INT_DSKBLK, BeamWriteSource::Cpu);
    assert_eq!(bus.cpu_masked_irq_pulse(), 0);
}

// The stock 68000 machine keeps its measured poll model: no pulse.
#[test]
fn stock_68000_poll_model_has_no_masked_source_pulse() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;
    bus.paula.intena = INT_MASTER | INT_DSKBLK;
    bus.paula.intreq = INT_DSKBLK;
    bus.note_irq_latches_changed();
    bus.advance_chipset(20);

    bus.write_custom_word_from(0x09A, INT_DSKBLK, BeamWriteSource::Cpu);
    assert_eq!(bus.cpu_masked_irq_pulse(), 0);
}

#[test]
fn disabled_native_blit_irq_gets_full_delay_when_later_enabled() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;

    bus.raise_blit_irq("scheduled", 3);
    assert_eq!(bus.irq_latency_mask & INT_BLIT, 0);

    bus.paula.intena = INT_MASTER | INT_BLIT;
    bus.note_irq_latches_changed();
    assert_eq!(bus.next_irq_visible_cck(), Some(6));
    bus.advance_chipset(5);
    assert_eq!(bus.cpu_visible_intreq() & INT_BLIT, 0);
    bus.advance_chipset(1);
    assert_ne!(bus.cpu_visible_intreq() & INT_BLIT, 0);
}

#[test]
fn busy_blitter_register_writes_finish_current_blit_before_latching_next_state() {
    assert_busy_blitter_register_write_drains_current_blit(0x044, 0x0FF0, |bus| {
        assert_eq!(bus.blitter.bltafwm, 0x0FF0);
    });
    assert_busy_blitter_register_write_drains_current_blit(0x046, 0xF0F0, |bus| {
        assert_eq!(bus.blitter.bltalwm, 0xF0F0);
    });
    assert_busy_blitter_register_write_drains_current_blit(0x04A, 0x0060, |bus| {
        assert_eq!(bus.blitter.bltcpt, 0x0060);
    });
    assert_busy_blitter_register_write_drains_current_blit(0x04E, 0x0070, |bus| {
        assert_eq!(bus.blitter.bltbpt, 0x0070);
    });
    assert_busy_blitter_register_write_drains_current_blit(0x052, 0x0080, |bus| {
        assert_eq!(bus.blitter.bltapt, 0x0080);
    });
    assert_busy_blitter_register_write_drains_current_blit(0x056, 0x0090, |bus| {
        assert_eq!(bus.blitter.bltdpt, 0x0090);
    });
    assert_busy_blitter_register_write_drains_current_blit(0x064, 0x0032, |bus| {
        assert_eq!(bus.blitter.bltamod, 0x0032);
    });
    assert_busy_blitter_register_write_drains_current_blit(0x066, 0x0042, |bus| {
        assert_eq!(bus.blitter.bltdmod, 0x0042);
    });
}

#[test]
fn unused_modulo_writes_preserve_scheduled_clear_and_next_blit_stride() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = BLTCON0_USE_D;
    bus.blitter.bltdpt = 0x1000;
    bus.mem.chip_ram[0x1000..0x1020].fill(0xFF);
    assert!(!bus.custom_write(0x058, 2, (2 << 6) | 8));
    bus.advance_chipset(10);
    assert_eq!(&bus.mem.chip_ram[0x1000..0x1002], &[0, 0]);

    // Prepare the next blit while the display can still fetch the uncleared tail.
    let remaining = bus.next_blitter_completion_cck();
    assert!(!bus.custom_write(0x060, 2, 0x0005));
    assert!(!bus.custom_write(0x062, 2, 0xFFFD));
    assert!(!bus.custom_write(0x064, 2, 0x0012));
    assert_eq!(bus.next_blitter_completion_cck(), remaining);
    assert_ne!(bus.custom_read(0x002, 2) & (1 << 14), 0);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(&bus.mem.chip_ram[0x101E..0x1020], &[0xFF, 0xFF]);
    bus.advance_chipset(48);
    assert_eq!(&bus.mem.chip_ram[0x1000..0x1020], &[0; 32]);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.blitter.bltamod, 0x12);
    assert_eq!(bus.blitter.bltbmod, -4);

    // Two single-word rows, with the four-byte C modulo programmed above.
    write_chip_word(&mut bus, 0x2000, 0x1234);
    write_chip_word(&mut bus, 0x2006, 0xABCD);
    bus.blitter.bltcpt = 0x2000;
    bus.blitter.bltdpt = 0x1000;
    bus.blitter.bltcon0 = BLTCON0_USE_C | BLTCON0_USE_D | 0xAA;
    assert!(!bus.custom_write(0x058, 2, (2 << 6) | 1));
    bus.advance_chipset(32);
    assert_eq!(&bus.mem.chip_ram[0x1000..0x1004], &[0x12, 0x34, 0xAB, 0xCD]);
}

#[test]
fn modulo_writes_follow_the_scheduled_blit_mode() {
    let mut bus = bus_with_pending_two_word_a_to_d_blit();
    assert!(!bus.custom_write(0x042, 2, BLTCON1_LINE as u64));
    assert!(!bus.custom_write(0x060, 2, 0x0012));
    assert!(!bus.custom_write(0x062, 2, 0x0022));
    assert!(bus.blitter.bbusy);
    bus.advance_chipset(12);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0x11, 0x11, 0x22, 0x22]);
    assert_eq!(bus.blitter.bltcmod, 0x12);
    assert_eq!(bus.blitter.bltbmod, 0x22);

    // A line steps D through C and uses BMOD even with B DMA disabled.
    bus.blitter.bltcon0 = BLTCON0_USE_A | BLTCON0_USE_C | 0xFA;
    bus.blitter.bltcpt = 0x1000;
    bus.blitter.bltdpt = 0x1000;
    assert!(!bus.custom_write(0x058, 2, (8 << 6) | 2));
    assert!(!bus.custom_write(0x066, 2, 0x002C));
    assert!(bus.blitter.bbusy);
    assert!(!bus.custom_write(0x062, 2, 0));
    assert!(!bus.blitter.busy);
    assert_eq!(bus.blitter.bltdmod, 0x2C);
}

#[test]
fn busy_bltcon0_write_disables_remaining_d_output_without_draining_blit() {
    let mut bus = bus_with_pending_two_word_a_to_d_blit();
    bus.advance_chipset(4);
    assert!(bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0, 0, 0, 0]);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);

    assert!(!bus.custom_write(0x040, 2, 0x0000));

    assert!(bus.blitter.busy);
    assert_eq!(bus.blitter.bltcon0, 0x0000);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0, 0, 0, 0]);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);

    bus.advance_chipset(8);
    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0, 0, 0, 0]);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
}

/// A CPU can observe BBUSY clear while a DMA-stalled terminal D write is
/// still queued, then write BLTCON0 for its next blit before the final
/// D word lands. That write belongs to the next blit: the pending D
/// word must still be written. Regression example: graphics.library's
/// per-plane BltBitMap loop on a fast A4000 lost a whole bitplane of
/// one-word, one-row copies (p96cts ClipBlit-disjoint, issue #573).
#[test]
fn bltcon0_write_after_bbusy_poll_keeps_pending_final_d_write() {
    let mut bus = empty_bus();
    bus.set_cpu_bus_arbitration_enabled(true);
    bus.set_cpu_short_bus_cycle(true);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x40;
    // BltBitMap's copy: A is the BLTADAT window under the first/last-word
    // masks, D = AB + !AC, one word by one row.
    bus.blitter.bltcon0 = BLTCON0_USE_B | BLTCON0_USE_C | BLTCON0_USE_D | 0x00CA;
    bus.blitter.bltcon1 = 0;
    bus.blitter.bltafwm = 0xFF00;
    bus.blitter.bltalwm = 0xFF00;
    bus.blitter.bltadat = 0xFFFF;
    bus.blitter.bltbpt = 0x10;
    bus.blitter.bltcpt = 0x20;
    bus.blitter.bltdpt = 0x20;
    write_chip_word(&mut bus, 0x10, 0xAAAA);
    write_chip_word(&mut bus, 0x20, 0x5555);
    assert!(!bus.custom_write(0x058, 2, (1 << 6) | 1));

    advance_to_terminal_cycles(&mut bus);
    // Hold the final D transfer across the CPU read/write bus cycles. With
    // the measured later BBUSY drop, an uncontended D slot can finish before
    // the polling read returns; DMA suspension exercises the pending case.
    bus.agnus.dmacon &= !DMACON_BLTEN;
    assert_eq!(bus.custom_read(0x002, 2) as u16 & (1 << 14), 0);
    assert!(bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0x55, 0x55]);

    assert!(!bus.custom_write(0x040, 2, 0x0FF0));
    assert_eq!(bus.blitter.bltcon0, 0x0FF0);
    bus.agnus.dmacon |= DMACON_BLTEN;
    bus.advance_chipset(8);

    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0xAA, 0x55]);
}

/// Once BBUSY drops the register file is software's: values written during
/// the terminal cycles must survive the blit's completion instead of being
/// overwritten by its end-of-blit register state.
#[test]
fn register_writes_after_bbusy_drop_survive_blit_completion() {
    // Normal blit: C DMA loads BLTCDAT, and the first BLTBDAT write after
    // BBUSY drops starts from a cleared B old register.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = BLTCON0_USE_A | BLTCON0_USE_C | BLTCON0_USE_D | 0x00F0;
    bus.blitter.bltcon1 = 4 << 12;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltcpt = 0x40;
    bus.blitter.bltdpt = 0x20;
    write_chip_word(&mut bus, 0x40, 0x1357);
    write_chip_word(&mut bus, 0x42, 0x2468);
    assert!(!bus.custom_write(0x072, 2, 0x1234));
    assert!(!bus.custom_write(0x058, 2, ((1 << 6) | 2) as u64));
    advance_to_terminal_cycles(&mut bus);
    assert!(!bus.custom_write(0x070, 2, 0xC0DE));
    assert!(!bus.custom_write(0x072, 2, 0xF00F));
    bus.advance_chipset(8);
    assert!(!bus.blitter.busy);
    assert_eq!(bus.blitter.bltcdat, 0xC0DE);
    assert_eq!(bus.blitter.b_hold_latch(), 0x0F00);

    // Line blit: completion must not restore the line's BLTCON0/BLTCON1
    // over the next blit's control words.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = BLTCON0_USE_A | BLTCON0_USE_C | BLTCON0_USE_D | 0x00CA;
    bus.blitter.bltcon1 = BLTCON1_LINE;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltadat = 0x8000;
    bus.blitter.bltcpt = 0x1000;
    bus.blitter.bltdpt = 0x1000;
    assert!(!bus.custom_write(0x058, 2, ((4 << 6) | 2) as u64));
    advance_to_terminal_cycles(&mut bus);
    assert!(!bus.custom_write(0x040, 2, 0x09F0));
    assert!(!bus.custom_write(0x042, 2, 0x0000));
    bus.advance_chipset(8);
    assert!(!bus.blitter.busy);
    assert_eq!(bus.blitter.bltcon0, 0x09F0);
    assert_eq!(bus.blitter.bltcon1, 0x0000);
}

/// Software that programs the next blit without waiting for a busy line
/// writes BLTCON0/BLTCON1 while BBUSY is still set. Agnus steps ASH, SIGN
/// and BSH inside those live registers, so the writes replace them; the
/// pointer write that drains the line must not publish the line's end
/// state back over them, or the following area clear starts as a line.
/// Regression example: Gods' "Apocalypse" clears its screen this way at
/// the top of each frame of its line part; the clear ran as a 256-pixel
/// line up through the demo's code on OCS/ECS (issue #1073).
#[test]
fn bltcon_writes_during_busy_line_survive_the_drain_into_the_next_blit() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    // A 32-pixel OR-minterm line in octant 0, starting at ASH 8.
    bus.blitter.bltcon0 = (8 << 12) | BLTCON0_USE_A | BLTCON0_USE_C | BLTCON0_USE_D | 0x00FA;
    bus.blitter.bltcon1 = BLTCON1_LINE;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltadat = 0x8000;
    bus.blitter.bltbdat = 0xFFFF;
    bus.blitter.bltcmod = 40;
    bus.blitter.bltdmod = 40;
    bus.blitter.bltcpt = 0x1000;
    bus.blitter.bltdpt = 0x1000;
    for addr in (0x2000..0x2008).step_by(2) {
        write_chip_word(&mut bus, addr, 0xFFFF);
    }
    assert!(!bus.custom_write(0x058, 2, ((32 << 6) | 2) as u64));
    bus.advance_chipset(16);
    assert!(bus.blitter.bbusy, "the line must still be drawing");

    // The clear's programming, in the order the 68000 code writes it.
    assert!(!bus.custom_write(0x040, 2, 0x0100));
    assert!(!bus.custom_write(0x042, 2, 0x0000));
    assert!(!bus.custom_write(0x054, 2, 0x0000));
    assert!(!bus.custom_write(0x056, 2, 0x2000));
    assert!(!bus.custom_write(0x066, 2, 0x0000));
    assert_eq!(bus.blitter.bltcon0, 0x0100);
    assert_eq!(bus.blitter.bltcon1, 0x0000);
    assert!(!bus.custom_write(0x058, 2, ((2 << 6) | 2) as u64));
    assert_eq!(bus.blitter.pending_is_line(), Some(false));

    let mut guard = 0;
    while bus.blitter.busy {
        bus.advance_chipset(1);
        guard += 1;
        assert!(guard < 64, "the clear must finish");
    }
    assert_eq!(&bus.mem.chip_ram[0x2000..0x2008], &[0; 8]);
    assert_eq!(bus.blitter.bltcon0, 0x0100);
    assert_eq!(bus.blitter.bltcon1, 0x0000);
}

/// Draw a six-pixel rightward line with blitter DMA held off, optionally
/// rewrite a control word before its first pixel, then let it run and
/// complete normally. A second, two-pixel line at a clean destination
/// reuses the published control words without reprogramming them.
/// Returns (BLTCON0, BLTCON1) after the first line and the second line's
/// first destination word.
fn chained_line_after_control_rewrite(
    con0: u16,
    texture: u16,
    rewrite: Option<(u16, u16)>,
) -> (u16, u16, u16) {
    fn run_until_idle(bus: &mut Bus) {
        let mut guard = 0;
        while bus.blitter.busy {
            bus.advance_chipset(1);
            guard += 1;
            assert!(guard < 256, "the line must finish");
        }
    }
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN;
    bus.agnus.hpos = 0x20;
    // Octant with SUD set and SIGN set: dx = 6, dy = 2.
    bus.blitter.bltcon0 = con0;
    bus.blitter.bltcon1 = 0x0051;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltadat = 0x8000;
    bus.blitter.bltbmod = 4 * 2;
    bus.blitter.bltamod = 4 * (2 - 6);
    bus.blitter.bltapt = (4 * 2 - 2 * 6) as u16 as u32;
    bus.blitter.bltcmod = 40;
    bus.blitter.bltdmod = 40;
    bus.blitter.bltcpt = 0x1000;
    bus.blitter.bltdpt = 0x1000;
    assert!(!bus.custom_write(0x072, 2, texture as u64));
    assert!(!bus.custom_write(0x058, 2, ((6 << 6) | 2) as u64));
    if let Some((reg, value)) = rewrite {
        assert!(!bus.custom_write(reg as u64, 2, value as u64));
    }
    assert!(!bus.custom_write(0x096, 2, (0x8000 | DMACON_BLTEN) as u64));
    run_until_idle(&mut bus);
    let published = (bus.blitter.bltcon0, bus.blitter.bltcon1);

    assert!(!bus.custom_write(0x048, 2, 0x0000));
    assert!(!bus.custom_write(0x04A, 2, 0x2000));
    assert!(!bus.custom_write(0x054, 2, 0x0000));
    assert!(!bus.custom_write(0x056, 2, 0x2000));
    assert!(!bus.custom_write(0x058, 2, ((2 << 6) | 2) as u64));
    run_until_idle(&mut bus);
    let word = u16::from_be_bytes([bus.mem.chip_ram[0x2000], bus.mem.chip_ram[0x2001]]);
    (published.0, published.1, word)
}

/// A control word rewritten before a line's DMA-clocked pixels keeps being
/// stepped by them: Agnus advances ASH, BSH and SIGN inside the live
/// registers. Rewriting the same value therefore publishes the same end
/// state as not writing at all, and a chained line that reuses the control
/// words starts from the stepped shifts.
#[test]
fn bltcon_rewrite_before_dma_clocked_line_pixels_keeps_stepping_shifts() {
    // BLTCON0 (ASH) with the OR minterm.
    let con0 = BLTCON0_USE_A | BLTCON0_USE_C | BLTCON0_USE_D | 0x00FA;
    let control = chained_line_after_control_rewrite(con0, 0xFFFF, None);
    assert_eq!(control.0 >> 12, 6, "six rightward pixels step ASH to 6");
    assert_eq!(control.2, 0x0300);
    assert_eq!(
        chained_line_after_control_rewrite(con0, 0xFFFF, Some((0x040, con0))),
        control
    );
    // A different written ASH is stepped from the written value.
    let rewritten = chained_line_after_control_rewrite(con0, 0xFFFF, Some((0x040, con0 | 0x3000)));
    assert_eq!(rewritten.0, con0 | 0x9000);

    // BLTCON1 (BSH, SIGN) with a textured minterm and one-bit textures.
    let con0 = BLTCON0_USE_A | BLTCON0_USE_C | BLTCON0_USE_D | 0x00CA;
    let mut textured_pixels = 0;
    for bit in 0..16 {
        let texture = 1u16 << bit;
        let control = chained_line_after_control_rewrite(con0, texture, None);
        assert_eq!(control.1 >> 12, 10, "six pixels step BSH from 0 to 10");
        textured_pixels += usize::from(control.2 != 0);
        assert_eq!(
            chained_line_after_control_rewrite(con0, texture, Some((0x042, 0x0051))),
            control,
            "texture {texture:#06X}"
        );
    }
    assert_ne!(
        textured_pixels, 0,
        "the textures must reach the chained line"
    );
}

fn advance_to_terminal_cycles(bus: &mut Bus) {
    let mut guard = 0;
    while bus.blitter.bbusy {
        bus.advance_chipset(1);
        guard += 1;
        assert!(guard < 64, "blit must reach its terminal cycles");
    }
    assert!(bus.blitter.busy, "terminal cycles still pending");
}

#[test]
fn busy_bltcon1_line_bit_write_updates_register_without_reinterpreting_pipeline_snapshot() {
    let mut bus = bus_with_pending_two_word_a_to_d_blit();

    assert!(!bus.custom_write(0x042, 2, 0x0001));

    assert!(bus.blitter.busy);
    assert_eq!(bus.blitter.bltcon1, 0x0001);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);

    bus.advance_chipset(11);
    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0x11, 0x11, 0x22, 0x22]);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
}

#[test]
fn ecs_busy_bltcon0l_write_finishes_current_blit_before_latching_minterm() {
    let mut bus = bus_with_pending_two_word_a_to_d_blit();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);

    assert!(!bus.custom_write(0x05A, 2, 0x00A5));

    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0x11, 0x11, 0x22, 0x22]);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.blitter.bltcon0, 0x09A5);
}

#[test]
fn busy_bltsize_write_finishes_current_blit_then_starts_replacement() {
    let mut bus = bus_with_pending_two_word_a_to_d_blit();

    assert!(!bus.custom_write(0x058, 2, ((1 << 6) | 1) as u64));

    assert!(bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0x11, 0x11, 0x22, 0x22]);
    // The first transfer completed during the drain. Acknowledge its request
    // so we can distinguish the replacement's completion below.
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    bus.write_custom_word_from(0x09C, INT_BLIT, BeamWriteSource::Cpu);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_completion_cck(), Some(6));

    bus.advance_chipset(8);
    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x24..0x26], &[0x33, 0x33]);
    // The replacement blit's completion raises the request.
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
}

#[test]
fn busy_blitter_dmacon_clear_gates_dma_without_finishing_pending_blit() {
    let mut bus = bus_with_pending_two_word_a_to_d_blit();

    assert!(!bus.custom_write(0x096, 2, DMACON_BLTEN as u64));

    assert!(bus.blitter.busy);
    assert_eq!(bus.agnus.dmacon & DMACON_BLTEN, 0);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_completion_cck(), None);
    assert_ne!(bus.custom_read(0x002, 2) as u16 & (1 << 14), 0);

    bus.advance_chipset(8);
    assert!(bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0, 0, 0, 0]);

    assert!(!bus.custom_write(0x096, 2, (0x8000 | DMACON_BLTEN) as u64));
    assert_eq!(bus.next_blitter_completion_cck(), Some(8));
    bus.advance_chipset(11);

    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0x11, 0x11, 0x22, 0x22]);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
}

#[test]
fn blithog_clear_busy_blitter_yields_to_cpu_only_after_starvation() {
    // With BLTPRI=0 the blitter is "nice" but still holds the chip bus while
    // it has work: it does not hand the CPU a regular alternate slot. A
    // BLITWAIT-ing CPU is made to wait BLITTER_SLOWDOWN_CPU_MISS_LIMIT cycles
    // (the blitter advancing its scheduled slots) before the blitter yields
    // and the CPU gets its access. This matches real OCS giving a busy
    // blitter roughly 2:1 over the CPU.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    // ABC source-only blit: after the lead-in every pipeline phase needs
    // the bus, so this directly exercises the nice-blitter starvation
    // yield rather than the D-output pipeline bubble.
    bus.blitter.bltcon0 = 0x0E00;
    bus.blitter.bltcon1 = 0;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltbpt = 0x20;
    bus.blitter.bltcpt = 0x30;
    write_chip_word(&mut bus, 0x10, 0x1111);
    write_chip_word(&mut bus, 0x12, 0x2222);
    write_chip_word(&mut bus, 0x14, 0x3333);
    write_chip_word(&mut bus, 0x16, 0x4444);
    write_chip_word(&mut bus, 0x20, 0xAAAA);
    write_chip_word(&mut bus, 0x22, 0xBBBB);
    write_chip_word(&mut bus, 0x24, 0xCCCC);
    write_chip_word(&mut bus, 0x26, 0xDDDD);
    write_chip_word(&mut bus, 0x30, 0x5555);
    write_chip_word(&mut bus, 0x32, 0x6666);
    write_chip_word(&mut bus, 0x34, 0x7777);
    write_chip_word(&mut bus, 0x36, 0x8888);
    bus.blitter.start_scheduled((1 << 6) | 4, &bus.mem.chip_ram);
    // Walk the blit past its two startup cycles (those are
    // CPU-available) so its pending slot is an A-channel bus access.
    bus.advance_chipset(2);
    let initial_slots = bus.blitter.scheduled_slots_remaining();
    bus.set_cpu_bus_arbitration_enabled(true);
    bus.begin_cpu_slice();

    let dmaconr = bus.custom_read(0x002, 2) as u16;
    let (poll_cck, poll_tick) = bus.take_slice_bus_advance();
    // The CPU was starved for BLITTER_SLOWDOWN_CPU_MISS_LIMIT cycles, then
    // granted its access (one slot) plus the bus-free tail cck -- one access
    // takes limit + 2 color clocks.
    assert_eq!(poll_cck, u32::from(BLITTER_SLOWDOWN_CPU_MISS_LIMIT) + 2);
    assert_eq!(poll_tick.new_lines, 0);
    assert_ne!(dmaconr & (1 << 14), 0);
    // The blitter kept running through the CPU's wait (it did not yield its
    // regular slots), so it advanced its scheduled work.
    assert!(bus.blitter.scheduled_slots_remaining() < initial_slots);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(
        bus.agnus.hpos,
        0x22 + u32::from(BLITTER_SLOWDOWN_CPU_MISS_LIMIT) + 2
    );
    // The granted slot was the CPU's; the trailing bus-free tail cck is
    // reclaimed by the still-busy blitter, so it is the last chip-bus owner.
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Blitter);
}

#[test]
fn blithog_clear_bls_count_yields_blitter_priority_slot_to_cpu() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x22;
    bus.blitter.bltcon0 = 0x09F0;
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);
    // Walk the blit past its two startup cycles (those are
    // CPU-available) so its pending slot is an A-channel bus access.
    bus.advance_chipset(2);

    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Blitter);

    bus.blitter_slowdown_cpu_misses = BLITTER_SLOWDOWN_CPU_MISS_LIMIT - 1;
    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Blitter);

    bus.blitter_slowdown_cpu_misses = BLITTER_SLOWDOWN_CPU_MISS_LIMIT;
    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Idle);
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Blitter);
}

#[test]
fn alice_final_d_precedes_a_waiting_cpu_on_gayle_and_fat_gary_boards() {
    for (alice, gayle, gary, protected) in [
        (true, true, false, true),
        (true, false, true, true),
        (true, false, false, false), // Model fallback for CD32. Its BLS timing is unverified.
        (false, true, false, false),
    ] {
        let mut bus = empty_bus();
        if alice {
            bus.set_agnus_revision(AgnusRevision::AgaAlice);
        }
        if gayle {
            bus.attach_gayle(crate::gayle::Gayle::new(0xd0));
        }
        if gary {
            bus.attach_gary(crate::gary::Gary::new());
        }
        bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
        bus.agnus.hpos = 0x20;
        bus.blitter.bltcon0 = 0x09f0; // A -> D
        bus.blitter.bltafwm = 0xffff;
        bus.blitter.bltalwm = 0xffff;
        bus.blitter.bltapt = 0x10;
        bus.blitter.bltdpt = 0x20;
        write_chip_word(&mut bus, 0x10, 0xabcd);
        bus.blitter.start_scheduled(65, &bus.mem.chip_ram);
        bus.blitter_slowdown_cpu_misses = BLITTER_SLOWDOWN_CPU_MISS_LIMIT;
        for _ in 0..8 {
            if bus.blitter.final_d_write_pending() {
                break;
            }
            assert!(bus.blitter_yields_to_waiting_cpu());
            bus.blitter.tick_scheduled_slot(&mut bus.mem.chip_ram);
        }
        assert!(bus.blitter.final_d_write_pending());
        assert!(!bus.blitter.bbusy);
        assert_eq!(
            bus.scheduled_dma_owner(true),
            if protected {
                ChipBusOwner::Blitter
            } else {
                ChipBusOwner::Idle
            }
        );
        assert_eq!(
            bus.scheduled_dma_owner_after_fixed(true, Some(ChipBusOwner::Bitplane)),
            ChipBusOwner::Bitplane
        );
        bus.blitter.tick_scheduled_slot(&mut bus.mem.chip_ram);
        assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0xab, 0xcd]);
    }
}

#[test]
fn fixed_dma_misses_feed_bls_during_normal_blitter_idle_slots() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.blitter.bltcon0 = 0x0100; // D-only clear.
    bus.blitter.bltdpt = 0x20;
    bus.blitter.start_scheduled((1 << 6) | 2, &bus.mem.chip_ram);
    bus.agnus.hpos = 0x01; // Refresh owns this slot, even with idle blit DMA.
    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Refresh);

    // Walk to the first normal-mode A phase. It is a disabled-channel idle
    // slot. A CPU miss caused by refresh/fixed DMA still feeds BLS: the
    // counter follows the denied CPU, independent of the blit channel.
    for _ in 0..2 {
        assert!(!bus.blitter.tick_scheduled_slot(&mut bus.mem.chip_ram));
    }
    bus.note_cpu_missed_chip_bus_cycle(1);
    assert_eq!(bus.blitter_slowdown_cpu_misses, 1);

    // The first D phase is also the empty destination pipeline bubble.
    assert!(!bus.blitter.tick_scheduled_slot(&mut bus.mem.chip_ram)); // A0.
    bus.note_cpu_missed_chip_bus_cycle(1);
    assert_eq!(bus.blitter_slowdown_cpu_misses, 2);

    // Once a real destination write is pending, misses do feed BLS pressure.
    assert!(!bus.blitter.tick_scheduled_slot(&mut bus.mem.chip_ram)); // D0 bubble.
    assert!(!bus.blitter.tick_scheduled_slot(&mut bus.mem.chip_ram)); // A1.
    bus.note_cpu_missed_chip_bus_cycle(1);
    assert_eq!(
        bus.blitter_slowdown_cpu_misses,
        BLITTER_SLOWDOWN_CPU_MISS_LIMIT
    );
    assert!(bus.blitter_yields_to_waiting_cpu());
    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Refresh);
    bus.agnus.hpos = 0x20;
    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Idle);
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Blitter);
    bus.note_cpu_granted_chip_bus_cycle();
    assert_eq!(bus.blitter_slowdown_cpu_misses, 0);
}

#[test]
fn fill_idle_slots_feed_bls_back_pressure() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.blitter.bltcon0 = 0x09F0; // A -> D.
    bus.blitter.bltcon1 = 0x0012; // DESC + exclusive fill.
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);

    for _ in 0..6 {
        assert!(!bus.blitter.tick_scheduled_slot(&mut bus.mem.chip_ram));
    }
    bus.blitter_slowdown_cpu_misses = 0;
    bus.note_cpu_missed_chip_bus_cycle(1);
    assert_eq!(bus.blitter_slowdown_cpu_misses, 1);
}

#[test]
fn bltcon0l_updates_only_minterm_byte() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.blitter.bltcon0 = 0xABCD;

    assert!(!bus.custom_write(0x05A, 2, 0x0012));

    assert_eq!(bus.blitter.bltcon0, 0xAB12);
}

#[test]
fn ocs_ignores_ecs_blitter_extension_registers() {
    let mut bus = empty_bus();
    bus.blitter.bltcon0 = 0xABCD;

    assert!(!bus.custom_write(0x05A, 2, 0x0012));
    assert!(!bus.custom_write(0x05C, 2, 0x1234));
    assert!(!bus.custom_write(0x05E, 2, 0x0001));

    assert_eq!(bus.blitter.bltcon0, 0xABCD);
    assert_eq!(bus.blitter.bltsizv, 0);
    assert!(!bus.blitter.busy);
    assert_eq!(bus.custom_read(0x05A, 2), 0xFFFF);
    assert_eq!(bus.custom_read(0x05C, 2), 0xFFFF);
}

#[test]
fn ecs_bltcon1_doff_suppresses_destination_writes_but_advances_pointer() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x09F0;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    write_chip_word(&mut bus, 0x10, 0x1234);
    write_chip_word(&mut bus, 0x20, 0xAAAA);

    assert!(!bus.custom_write(0x042, 2, BLTCON1_DOFF as u64));
    assert!(!bus.custom_write(0x058, 2, ((1 << 6) | 1) as u64));

    bus.advance_chipset(3);
    assert!(bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0xAA, 0xAA]);
    assert_eq!(bus.blitter.bltdpt, 0x20);

    // BBUSY and register handoff follow the internal E flush.
    bus.advance_chipset(2);
    assert!(bus.blitter.busy);
    assert!(!bus.blitter.bbusy);
    assert!(!bus.blitter.bzero);
    assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0xAA, 0xAA]);
    assert_eq!(bus.blitter.bltdpt, 0x22);

    bus.advance_chipset(2);

    assert!(!bus.blitter.busy);
    assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0xAA, 0xAA]);
    assert_eq!(bus.blitter.bltdpt, 0x22);
    assert!(!bus.blitter.bzero);
}

#[test]
fn ocs_masks_ecs_bltcon1_doff_bit() {
    let mut bus = empty_bus();

    assert!(!bus.custom_write(0x042, 2, BLTCON1_DOFF as u64));
    assert_eq!(bus.blitter.bltcon1 & BLTCON1_DOFF, 0);

    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    assert!(!bus.custom_write(0x042, 2, BLTCON1_DOFF as u64));
    assert_eq!(bus.blitter.bltcon1 & BLTCON1_DOFF, BLTCON1_DOFF);
}

#[test]
fn ecs_bltsizv_bltsizh_start_extended_blit() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    bus.paula.intena = INT_BLIT;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x09F0;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    write_chip_word(&mut bus, 0x10, 0x1234);
    write_chip_word(&mut bus, 0x12, 0x5678);

    assert!(!bus.custom_write(0x05C, 2, 0x0002));
    assert!(!bus.blitter.busy);
    assert!(!bus.custom_write(0x05E, 2, 0x0001));

    assert!(bus.blitter.busy);
    bus.advance_chipset(16);
    assert!(!bus.blitter.busy);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(&bus.mem.chip_ram[0x20..0x24], &[0x12, 0x34, 0x56, 0x78]);
}

#[test]
fn cpu_chip_access_waits_through_refresh_slots() {
    let mut bus = empty_bus();
    bus.set_cpu_bus_arbitration_enabled(true);
    // Start on a refresh slot (hardware model: refresh occupies 0x001,
    // 0x003, 0x005, and one line-end slot). The CPU misses that slot and
    // is granted the following free color clock.
    bus.agnus.hpos = 0x003;

    bus.grant_cpu_bus_access(2, CpuBusAccessKind::Read);

    // The CPU waits one cck through the refresh slot (0x003), is granted the
    // following free color clock (0x004 = CPU slot), then spends one bus-free
    // "tail" cck (0x005): wait + slot + tail = three color clocks.
    let (cck, tick) = bus.take_slice_bus_advance();
    assert_eq!(cck, 3);
    assert_eq!(tick.new_lines, 0);
    assert_eq!(bus.agnus.hpos, 0x006);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Refresh);
}

#[test]
fn cpu_chip_access_uses_two_color_clocks_slot_plus_bus_free_tail() {
    let mut bus = empty_bus();
    bus.agnus.hpos = 0x21;
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.grant_cpu_bus_access(2, CpuBusAccessKind::Read);

    // A single-word CPU chip access now costs two color clocks: one granted
    // chip-bus slot (the CPU owns hpos 0x21) plus one bus-free "tail" cck
    // (hpos 0x22), modelling the 68000's 4-clock bus cycle. The tail cck is
    // not a CPU bus slot, so the bus is free for whatever the chipset gives
    // (here Idle, since no DMA channel is active).
    let (cck, tick) = bus.take_slice_bus_advance();
    assert_eq!(cck, 2);
    assert_eq!(tick.new_lines, 0);
    assert_eq!(bus.agnus.hpos, 0x23);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);
}

#[test]
fn stock_cpu_cycle_waits_before_crossing_line_end_refresh() {
    let mut bus = empty_bus();
    bus.set_cpu_bus_arbitration_enabled(true);
    bus.agnus.hpos = 0x0e0;
    assert!(bus.cpu_can_use_current_slot());
    bus.agnus.hpos = 0x0e1;
    assert!(
        !bus.cpu_cycle_crosses_line_end_refresh(),
        "uncontended reads keep their phase"
    );
    bus.last_chip_bus_owner = ChipBusOwner::Copper;
    assert!(bus.cpu_cycle_crosses_line_end_refresh());
    assert!(matches!(bus.cpu_bus_denial_class(), CpuWaitClass::Refresh));
    bus.grant_cpu_bus_access(2, CpuBusAccessKind::Read);
    let (cck, tick) = bus.take_slice_bus_advance();
    assert!(cck > 2);
    assert_eq!(tick.new_lines, 1);
    bus.agnus.hpos = 0x0e1;
    bus.set_cpu_short_bus_cycle(true);
    assert!(
        bus.cpu_can_use_current_slot(),
        "020 bus scheduling remains independent"
    );
    for kind in [CpuBusAccessKind::Custom, CpuBusAccessKind::Write] {
        let mut other = empty_bus();
        other.set_cpu_bus_arbitration_enabled(true);
        other.agnus.hpos = 0x0e1;
        other.last_chip_bus_owner = ChipBusOwner::Copper;
        other.grant_cpu_bus_access(2, kind);
        assert_eq!(
            other.take_slice_bus_advance().0,
            2,
            "writes/registers preserve their grant phase"
        );
    }
}

#[test]
fn aga_68020_chip_reads_wait_for_data_but_writes_are_posted() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.set_cpu_clocks_per_cck(4);
    bus.set_cpu_short_bus_cycle(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.agnus.hpos = 0x20;
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Read);
    let (chip_read_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(chip_read_cck, 2);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);

    // The write posts: no beam advance at issue, and the transfer's 3 clocks
    // are credited back against the instruction's CPU charge.
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
    let (chip_write_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(chip_write_cck, 0);
    assert_eq!(bus.take_cpu_bus_overlap_clocks(), 3);

    // The next access first retires the posted write into a free slot, then
    // waits out the port's 2-cck turnaround before its own grant: drain +
    // turnaround wait + grant + fetch data return.
    bus.grant_cpu_bus_access_at(Some(0x0002_0004), 2, CpuBusAccessKind::Fetch);
    let (chip_fetch_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(chip_fetch_cck, 4);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);

    // A custom-register read crosses to Agnus/Denise/Paula and back over the
    // 16-bit chipset bus, one colour clock beyond the chip-RAM data return.
    let _ = bus.custom_read(0x002, 2);
    let (custom_read_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(custom_read_cck, 3);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);
}

/// Fat Gary ends a chip RAM cycle with both DSACKs and a register cycle with
/// DSACK1 alone, so an A3000's CPU moves a chip RAM longword in one slot
/// although its ECS Agnus is on a 16-bit bus. Without a Fat Gary the CPU
/// shares that bus and takes two.
#[test]
fn fat_gary_makes_ecs_chip_ram_a_32_bit_cpu_port() {
    use CpuBusAccessKind::{Custom, Fetch, Read, Write};
    const CHIP: u32 = 0x0002_0000;
    const REGISTER: u32 = 0x00DF_F01C;

    let machine = |fat_gary: bool| {
        let mut bus = empty_bus();
        bus.set_chipset_revisions(AgnusRevision::Ecs8375, DeniseRevision::Ecs8373);
        if fat_gary {
            bus.attach_gary(crate::gary::Gary::new());
        }
        bus.set_cpu_clocks_per_cck(7);
        bus.set_cpu_short_bus_cycle(true);
        bus.set_cpu_bus_arbitration_enabled(true);
        bus.agnus.hpos = 0x40;
        bus
    };
    // Colour clocks from the first of a pair of equal accesses to the end of
    // the second. The second is one that finds the port as the first left it,
    // and a posted write shows its cycles only there.
    let pair = |fat_gary: bool, first: u32, second: u32, size: usize, kind| {
        let mut bus = machine(fat_gary);
        bus.grant_cpu_bus_access_at(Some(first), size, kind);
        bus.grant_cpu_bus_access_at(Some(second), size, kind);
        bus.settle_cpu_posted_writes();
        bus.take_slice_bus_advance().0
    };

    for kind in [Read, Write] {
        let word = pair(true, CHIP, CHIP + 4, 2, kind);
        assert_eq!(pair(true, CHIP, CHIP + 4, 4, kind), word);
        // The 16-bit port: a word costs the same, a longword a slot more in
        // each access.
        assert_eq!(pair(false, CHIP, CHIP + 4, 2, kind), word);
        assert!(pair(false, CHIP, CHIP + 4, 4, kind) >= word + 4);
    }

    // One cycle fetches both opcode words of a longword.
    let one_longword = pair(true, CHIP, CHIP + 2, 2, Fetch);
    let two_longwords = pair(true, CHIP, CHIP + 4, 2, Fetch);
    assert!(one_longword < two_longwords);
    assert_eq!(
        pair(false, CHIP, CHIP + 2, 2, Fetch),
        pair(false, CHIP, CHIP + 4, 2, Fetch)
    );

    // The registers are a 16-bit port on both boards.
    for size in [2, 4] {
        assert_eq!(
            pair(true, REGISTER, REGISTER, size, Custom),
            pair(false, REGISTER, REGISTER, size, Custom)
        );
    }
    assert!(pair(true, REGISTER, REGISTER, 4, Custom) > pair(true, REGISTER, REGISTER, 2, Custom));
}

/// The bus cycles of an operand depend on its address as well as its size:
/// one for each aligned longword it touches on a 32-bit port, one for each
/// aligned word on a 16-bit port (MC68020 User's Manual, Table 5-6; MC68030
/// User's Manual, Table 7-6).
#[test]
fn misaligned_operands_take_a_bus_cycle_for_each_port_unit_they_touch() {
    use CpuBusAccessKind::{Read, Write};
    const CHIP: u32 = 0x0002_0000;
    // Rows: operand bytes, then cycles at A1:A0 = 0, 1, 2, 3.
    const PORT_32: [(usize, [u32; 4]); 4] = [
        (1, [1, 1, 1, 1]),
        (2, [1, 1, 1, 2]),
        (3, [1, 1, 2, 2]),
        (4, [1, 2, 2, 2]),
    ];
    const PORT_16: [(usize, [u32; 4]); 4] = [
        (1, [1, 1, 1, 1]),
        (2, [1, 2, 1, 2]),
        (3, [2, 2, 2, 2]),
        (4, [2, 3, 2, 3]),
    ];
    enum Board {
        Alice,
        FatGary,
        Ecs,
    }
    for (board, table) in [
        (Board::Alice, PORT_32),
        (Board::FatGary, PORT_32),
        (Board::Ecs, PORT_16),
    ] {
        for (size, cycles) in table {
            for (offset, expected) in cycles.into_iter().enumerate() {
                for kind in [Read, Write] {
                    let mut bus = empty_bus();
                    match board {
                        Board::Alice => {
                            bus.set_chipset_revisions(
                                AgnusRevision::AgaAlice,
                                DeniseRevision::AgaLisa,
                            );
                        }
                        Board::FatGary | Board::Ecs => {
                            bus.set_chipset_revisions(
                                AgnusRevision::Ecs8375,
                                DeniseRevision::Ecs8373,
                            );
                        }
                    }
                    if matches!(board, Board::FatGary) {
                        bus.attach_gary(crate::gary::Gary::new());
                    }
                    bus.set_cpu_clocks_per_cck(7);
                    bus.set_cpu_short_bus_cycle(true);
                    bus.set_cpu_bus_arbitration_enabled(true);
                    bus.agnus.hpos = 0x40;
                    bus.grant_cpu_bus_access_at(Some(CHIP + offset as u32), size, kind);
                    let taken = if matches!(kind, Write) {
                        // A posted write overlaps three clocks a cycle.
                        bus.take_cpu_bus_overlap_clocks() / 3
                    } else {
                        bus.cpu_granted_chip_slots() as u32
                    };
                    assert_eq!(taken, expected, "{size} bytes at +{offset}, {kind:?}");
                }
            }
        }
    }
}

/// Opcodes come through one 32-bit cache holding register (MC68030 User's
/// Manual, 11.2.2): the second word of the longword just fetched needs no
/// bus cycle, and a longword the register no longer holds is fetched again.
/// Only the instruction cache can keep a loop of two longwords off the bus.
#[test]
fn a_loop_over_two_longwords_fetches_both_on_every_pass() {
    use CpuBusAccessKind::Fetch;
    const CHIP: u32 = 0x0002_0000;
    const PASSES: u64 = 10;
    for fat_gary in [false, true] {
        let mut bus = empty_bus();
        if fat_gary {
            bus.set_chipset_revisions(AgnusRevision::Ecs8375, DeniseRevision::Ecs8373);
            bus.attach_gary(crate::gary::Gary::new());
        } else {
            bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        }
        bus.set_cpu_clocks_per_cck(7);
        bus.set_cpu_short_bus_cycle(true);
        bus.set_cpu_bus_arbitration_enabled(true);
        let mut fetches = |words: &[u32]| {
            let before = bus.cpu_granted_chip_slots();
            for _ in 0..PASSES {
                for offset in words {
                    bus.grant_cpu_bus_access_at(Some(CHIP + offset), 2, Fetch);
                }
            }
            bus.cpu_granted_chip_slots() - before
        };
        assert_eq!(fetches(&[0, 2, 4, 6]), 2 * PASSES, "two longwords");
        assert_eq!(fetches(&[10, 12]), 2 * PASSES, "across a boundary");
        assert_eq!(fetches(&[16, 18]), 1, "inside one longword");

        // A long immediate behind its opcode: its first half came with the
        // opcode, and the next opcode comes with its second.
        let before = bus.cpu_granted_chip_slots();
        for (offset, size) in [(32, 2), (34, 4), (38, 2)] {
            bus.grant_cpu_bus_access_at(Some(CHIP + offset), size, Fetch);
        }
        assert_eq!(bus.cpu_granted_chip_slots() - before, 2);
    }
}

/// An AGA 68020 bus at the A1200's 4 CPU clocks per colour clock, with the
/// per-instruction charging that keeps the shared chip clock phase current.
fn phase_synced_020_bus() -> Bus {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.set_cpu_clocks_per_cck(4);
    bus.set_cpu_short_bus_cycle(true);
    bus.set_cpu_bus_arbitration_enabled(true);
    bus.set_cpu_access_phase_sync(true);
    bus.agnus.hpos = 0x20;
    let _ = bus.take_slice_bus_advance();
    bus
}

#[test]
fn aga_68020_read_return_sync_clock_accumulates_to_a_slot() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.set_cpu_clocks_per_cck(4);
    bus.set_cpu_short_bus_cycle(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    // Without the shared chip clock phase (the JIT slice, and any caller that
    // has not opted in) each read bills grant + data return (2 cck) plus one
    // CPU clock of domain-crossing synchronizer, so at 4 clocks per cck the
    // fourth read's accumulated clock crosses a slot boundary.
    bus.agnus.hpos = 0x20;
    let mut total = 0;
    for _ in 0..4 {
        bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Read);
        let (cck, _) = bus.take_slice_bus_advance();
        total += cck;
    }
    assert_eq!(total, 9);
}

/// A 68020 chip read cannot begin part way through a colour clock: it stalls
/// out the remainder first. Real-hardware basis in `timing-test/rdprobe.asm`.
#[test]
fn aga_68020_chip_read_synchronises_to_the_colour_clock() {
    let mut bus = phase_synced_020_bus();

    // On a boundary the read costs grant + data return and leaves the CPU two
    // clocks into the following colour clock.
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Read);
    assert_eq!(bus.take_slice_bus_advance().0, 2);
    assert_eq!(bus.cpu_chip_clock_phase(), 2);

    // Mid-colour-clock the next read stalls out the remainder first.
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Read);
    assert_eq!(bus.take_slice_bus_advance().0, 3);
    assert_eq!(bus.cpu_chip_clock_phase(), 2);
}

/// A chip-read loop runs a whole number of colour clocks per iteration, and
/// the same loop costs the same whatever phase it was entered with. This is
/// the property the two probe disks disagreed on before the CPU and the chip
/// bus shared one timeline (`rdprobe` row 0 against `timing-test` row 2).
#[test]
fn aga_68020_chip_read_loop_period_is_phase_independent() {
    // `move.w (a0),d0` = 6 clocks, taken `dbra` = 6 at pc%4==2 (rdprobe row 0)
    // and 7 at pc%4==0 (row 1).
    for (branch_clocks, want_cck) in [(6u32, 4u32), (7, 5)] {
        let mut periods = Vec::new();
        for entry_phase in 0..4u32 {
            let mut bus = phase_synced_020_bus();
            // Enter the loop at each possible sub-colour-clock phase.
            bus.charge_cpu_clocks_to_cck(entry_phase);
            let _ = bus.take_slice_bus_advance();
            // Two warm-up iterations, then measure the next four.
            let mut measured = 0;
            for iteration in 0..6 {
                bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Read);
                let overlap = bus.take_cpu_bus_overlap_clocks();
                bus.charge_cpu_clocks_to_cck(6u32.saturating_sub(overlap));
                bus.charge_cpu_clocks_to_cck(branch_clocks);
                let (cck, _) = bus.take_slice_bus_advance();
                if iteration >= 2 {
                    measured += cck;
                }
            }
            periods.push(measured);
        }
        assert!(
            periods.iter().all(|p| *p == want_cck * 4),
            "branch {branch_clocks} clocks: want {} cck per iteration from every entry phase, got {periods:?}",
            want_cck
        );
    }
}

/// Execution that never touches the chip bus is not synchronised, so its loop
/// period stays fractional (`rdprobe` rows 4 and 5).
#[test]
fn aga_68020_execution_only_loop_is_not_quantised() {
    let mut bus = phase_synced_020_bus();
    // 2-clock register move plus a 7-clock branch = 9 clocks = 2.25 cck.
    for _ in 0..4 {
        bus.charge_cpu_clocks_to_cck(2);
        bus.charge_cpu_clocks_to_cck(7);
    }
    assert_eq!(bus.take_slice_bus_advance().0, 9);
}

/// The phase is machine state, not slice state: it must survive the
/// arbitration toggle that brackets every CPU slice.
#[test]
fn cpu_chip_clock_phase_survives_a_slice_boundary() {
    let mut bus = phase_synced_020_bus();
    bus.charge_cpu_clocks_to_cck(2);
    assert_eq!(bus.cpu_chip_clock_phase(), 2);
    bus.set_cpu_bus_arbitration_enabled(false);
    bus.set_cpu_bus_arbitration_enabled(true);
    assert_eq!(bus.cpu_chip_clock_phase(), 2);
}

#[test]
fn aga_68020_posted_write_drains_during_internal_advance() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.set_cpu_clocks_per_cck(4);
    bus.set_cpu_short_bus_cycle(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.agnus.hpos = 0x20;
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
    let (issue_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(issue_cck, 0);

    // Execution time passing on the CPU retires the write into a free slot
    // behind the execution unit's back...
    bus.advance_cpu_internal_cycles(2);
    let _ = bus.take_slice_bus_advance();

    // ...so a following write posts again without stalling.
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
    let (second_issue_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(second_issue_cck, 0);
}

#[test]
fn aga_68020_back_to_back_chip_writes_pace_to_port_cadence() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.set_cpu_clocks_per_cck(4);
    bus.set_cpu_short_bus_cycle(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    // With no execution time between them, each write after the first stalls
    // until the previous one retires, settling to the port's one-slot-every-
    // other-cck cadence (timing-test rows 3/10: ~8 CPU clocks per write on a
    // real A1200): 0 + 1 + 2 + 2.
    bus.agnus.hpos = 0x20;
    let mut total = 0;
    for _ in 0..4 {
        bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
        let (cck, _) = bus.take_slice_bus_advance();
        total += cck;
    }
    assert_eq!(total, 5);
}

#[test]
fn ecs_68020_chip_and_custom_reads_wait_for_16_bit_data_return() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::Ecs8375, DeniseRevision::Ecs8373);
    bus.set_cpu_clocks_per_cck(4);
    bus.set_cpu_short_bus_cycle(true);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.agnus.hpos = 0x20;
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Read);
    let (chip_read_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(chip_read_cck, 2);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);

    // Writes post on the 16-bit chip bus too: the ECS 020's bus unit is the
    // same silicon, only the data path is narrower.
    bus.grant_cpu_bus_access_at(Some(0x0002_0000), 2, CpuBusAccessKind::Write);
    let (chip_write_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(chip_write_cck, 0);
    assert_eq!(bus.take_cpu_bus_overlap_clocks(), 3);

    // The custom read first retires the posted write (drain + the port's
    // 2-cck turnaround), then pays grant + data return + register crossing.
    let _ = bus.custom_read(0x002, 2);
    let (custom_read_cck, _) = bus.take_slice_bus_advance();
    assert_eq!(custom_read_cck, 5);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);
}

#[test]
fn running_copper_yields_alternate_chip_bus_slot_to_waiting_cpu() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    // A list of back-to-back MOVEs keeps the Copper in the running state
    // so it competes for every contended slot.
    write_chip_word(&mut bus, 0x100, 0x0180); // MOVE COLOR00, $0000
    write_chip_word(&mut bus, 0x102, 0x0000);
    write_chip_word(&mut bus, 0x104, 0x0180);
    write_chip_word(&mut bus, 0x106, 0x0000);
    bus.copper.jump(0x100);
    assert!(bus.copper.is_running());
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.grant_cpu_bus_access(2, CpuBusAccessKind::Read);

    // The Copper takes one slot, then yields the next color clock to the
    // waiting CPU instead of monopolising the bus. The single-word access
    // then costs a third color clock for its bus-free "tail": Copper +
    // CPU slot + tail = three color clocks, not a full Copper run. This
    // models the OCS Copper's 4-color-clock MOVE cadence, which leaves the
    // alternate cycles free for the CPU. The bus-free tail cck is not a CPU
    // slot, so the still-running Copper reclaims the bus on it.
    let (cck, _) = bus.take_slice_bus_advance();
    assert_eq!(cck, 3);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Copper);
}

// Audit: drive the CPU across one display line under 6-plane lores bitplane
// DMA and print the per-access contention, to localise the fractional
// over-charge the timing-test ROM measured (Copperline ~0.25 cck/line/plane high
// vs FS-UAE/vAmiga). Run with: cargo test audit_six_plane_cpu_contention -- --nocapture
#[test]
fn audit_six_plane_cpu_contention() {
    let mut bus = empty_bus();
    bus.set_cpu_bus_arbitration_enabled(true);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS + 20;
    bus.agnus.hpos = 0;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2CC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00D0;
    bus.denise.bplcon0 = 0x6000; // 6 bitplanes, lores
    for i in 0..6 {
        bus.denise.bplpt[i] = 0x0002_0000;
        bus.display_dma_bplpt[i] = 0x0002_0000;
    }
    let line_cck = bus.agnus.current_line_cck();
    let mut total = 0u32;
    let mut accesses = 0u32;
    eprintln!("=== 6-plane lores: CPU access cost by start hpos (DDF $38..$D0) ===");
    while bus.agnus.hpos + 4 < line_cck {
        let h0 = bus.agnus.hpos;
        bus.grant_cpu_bus_access(2, CpuBusAccessKind::Write);
        let owner = bus.last_chip_bus_owner();
        let (cck, _) = bus.take_slice_bus_advance();
        total += cck;
        accesses += 1;
        let in_ddf = (0x38..=0xD7).contains(&h0);
        if in_ddf {
            eprintln!("  h={h0:#04X} cost={cck} last_owner={owner:?}");
        }
    }
    eprintln!("total cck for {accesses} accesses across line = {total}");
}

#[test]
fn copper_move_spends_four_color_clocks_leaving_alternate_cycles_free() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x30;
    write_chip_word(&mut bus, 0x100, 0x0180); // MOVE COLOR00, $0ABC
    write_chip_word(&mut bus, 0x102, 0x0ABC);
    write_chip_word(&mut bus, 0x104, 0xFFFF);
    write_chip_word(&mut bus, 0x106, 0xFFFE);
    bus.copper.jump(0x100);

    // A MOVE fetches its two words on alternate color clocks (Copper, free,
    // Copper, free), spanning four color clocks, with the register write on
    // the second fetch and the idle halves left for the blitter/CPU.
    bus.advance_chipset(1);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Copper);
    assert_eq!(bus.denise.palette[0], 0);

    bus.advance_chipset(1);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);
    assert_eq!(bus.denise.palette[0], 0);

    bus.advance_chipset(1);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Copper);
    assert_eq!(bus.denise.palette[0], 0x0ABC);

    bus.advance_chipset(1);
    assert_eq!(bus.last_chip_bus_owner(), ChipBusOwner::Idle);
}

#[test]
fn blitter_completion_prediction_matches_actual_with_running_copper() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    // A long run of back-to-back MOVEs keeps the Copper contending for the
    // bus the whole time the blitter is running.
    for i in 0..8usize {
        write_chip_word(&mut bus, cop1 + i * 4, 0x0180);
        write_chip_word(&mut bus, cop1 + i * 4 + 2, 0x0000);
    }
    write_chip_word(&mut bus, cop1 + 32, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 34, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);
    bus.blitter.bltcon0 = 0;
    bus.blitter.start_scheduled((1 << 6) | 3, &bus.mem.chip_ram);

    // The predicted completion (which simulates the Copper's cadence on a
    // clone via the shared step primitive) must match when the blitter
    // actually finishes once executed, or wake-up scheduling would drift.
    let predicted = bus.next_blitter_completion_cck().expect("blitter deadline");
    assert!(predicted > 1);
    bus.advance_chipset(predicted - 1);
    assert!(bus.blitter.busy);
    bus.advance_chipset(1);
    assert!(!bus.blitter.busy);
}

#[test]
fn blitter_completion_prediction_matches_actual_across_the_refresh_slot() {
    // The same prediction-equals-execution contract with the Copper stream
    // crossing the line wrap: the live arbiter lets the Copper fetch
    // through the E2 line-end refresh access, so the predictor's cloned
    // Copper must fetch there too or it runs a word behind the live
    // machine and misplaces where the stream ends - and with it, which
    // color clocks the blitter wins after the Copper goes to sleep. The
    // blit stays inside BLITTER_DEADLINE_SLOT_SCAN_LIMIT so the exact
    // predictor (not its conservative fallback) is what is under test.
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    for i in 0..10usize {
        write_chip_word(&mut bus, cop1 + i * 4, 0x0180);
        write_chip_word(&mut bus, cop1 + i * 4 + 2, 0x0000);
    }
    write_chip_word(&mut bus, cop1 + 40, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 42, 0xFFFE);

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_COPEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x0C0;
    bus.copper.jump(cop1 as u32);
    bus.blitter.bltcon0 = 0x09F0; // A->D copy: every slot needs the bus
    bus.blitter
        .start_scheduled((12 << 6) | 2, &bus.mem.chip_ram);

    let predicted = bus.next_blitter_completion_cck().expect("blitter deadline");
    assert!(predicted > 1);
    bus.advance_chipset(predicted - 1);
    assert!(bus.blitter.busy);
    bus.advance_chipset(1);
    assert!(!bus.blitter.busy);
}

#[test]
fn fixed_agnus_dma_slot_bands_drive_owner_selection() {
    let mut bus = empty_bus();

    for hpos in [0x001, 0x003, 0x005, 0x0E2, 0x0E3] {
        assert!(
            Bus::refresh_slot_active_at(hpos),
            "hpos {hpos:#05X} should be a refresh slot"
        );
    }
    for hpos in [0x000, 0x007, 0x0E1, 0x0E4] {
        assert!(
            !Bus::refresh_slot_active_at(hpos),
            "hpos {hpos:#05X} should not be a refresh slot"
        );
    }
    // The line-end refresh slots stall the CPU/blitter but must not block
    // a Copper fetch (Nexus 7's per-band palette reload saturates the
    // line; the refresh RGA strobe overlaps a Copper transfer on the real
    // chip). The arbiter's carve-out is keyed on line_end_refresh_slot.
    assert!(Bus::line_end_refresh_slot(0x0E2));
    assert!(Bus::line_end_refresh_slot(0x0E3));
    assert!(!Bus::line_end_refresh_slot(0x001));
    assert!(!Bus::line_end_refresh_slot(0x005));
    assert_eq!(Bus::audio_dma_channel_at(0x00D), Some(0));
    assert_eq!(Bus::audio_dma_channel_at(0x00F), Some(1));
    assert_eq!(Bus::audio_dma_channel_at(0x011), Some(2));
    assert_eq!(Bus::audio_dma_channel_at(0x013), Some(3));
    assert_eq!(Bus::audio_dma_channel_at(0x015), None);

    bus.agnus.dmacon = DMACON_DMAEN;
    bus.agnus.hpos = 0x005;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Refresh);
    bus.agnus.hpos = 0x007;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);

    bus.agnus.dmacon = DMACON_DMAEN | 0x0001;
    bus.paula.apply_audio_dmacon_edges(0, bus.agnus.dmacon);
    bus.paula.transfer_audio_dma_requests();
    bus.agnus.hpos = 0x00D;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Audio);
    bus.agnus.hpos = 0x016;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    // Drain the channel's start-up request chain so the latched-request
    // slot reservation (independent of DMACON) does not leak into the
    // sprite checks below: service the two start-up fetches, then let the
    // machine idle with the channel bit off.
    let dmacon = bus.agnus.dmacon;
    let _ = bus.paula.grant_audio_dma(0, 0, dmacon);
    bus.agnus.dmacon = DMACON_DMAEN;
    bus.paula.apply_audio_dmacon_edges(dmacon, bus.agnus.dmacon);
    bus.paula.transfer_audio_dma_requests();
    let _ = bus.paula.grant_audio_dma(0, 0, bus.agnus.dmacon);
    bus.paula.transfer_audio_dma_requests();

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    // A sprite's slot is reserved only while that sprite is actually
    // fetching (its DMA flip-flop is set, or the line is its vstop line
    // fetching POS/CTL); a parked sprite frees it. Sprite N owns the odd
    // color clocks $15+4N and $17+4N (hardware slot chart).
    bus.agnus.vpos = 0x2C;
    bus.display_dma_sprite_state[0].vstop = 0x60;
    bus.agnus.hpos = 0x015;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.display_dma_sprite_state[0].dma_enabled = true;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Sprite);
    bus.agnus.hpos = 0x017;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Sprite);
    // The even color clock inside the band stays free for the Copper/CPU,
    // and another sprite's slot stays free while that sprite is parked.
    bus.agnus.hpos = 0x016;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x019;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x035;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.display_dma_sprite_state[0].dma_enabled = false;
    bus.agnus.vpos = 0;

    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00D0;
    bus.agnus.vpos = 0x40; // inside the default vertical display window
    bus.agnus.hpos = 0x036;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x038;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x03A;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x03E;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x03F;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
    bus.agnus.hpos = 0x040;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x0E4;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
}

#[test]
fn bitplane_dma_ownership_gated_to_vertical_display_window() {
    // Bitplane DMA only runs inside the vertical display window. The same
    // fetch hpos that the arbiter hands to the bitplane on a display line
    // must be left free (Idle, available to a busy blitter) on a
    // top-border / vertical-blank line. Guards against over-reserving
    // display DMA outside the vertical window. See docs/internals/timing.md.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00D0;
    // Explicit vertical display window: lines 0x2C..0xF4.
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0xF4C1;
    bus.agnus.hpos = 0x03F;

    bus.agnus.vpos = 0x40; // inside the window -> bitplane owns the slot
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);

    bus.agnus.vpos = 0x10; // top border, before vstart -> slot is free
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);

    bus.agnus.vpos = 0xF8; // past vstop -> slot is free
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
}

#[test]
fn bitplane_dma_ownership_clips_ddfstart_to_hard_fetch_window() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.ddfstrt = 0x0010;
    bus.denise.ddfstop = 0x0018;
    bus.agnus.vpos = 0x40; // inside the default vertical display window

    // Flop model: the DDFSTRT comparator at $10 fires while the hardware
    // start window (SHW, $18) is still down; OCS starts no run at all.
    bus.agnus.hpos = 0x017;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x01F;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x020;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
}

#[test]
fn bitplane_dma_ownership_clips_ddfstop_to_hard_fetch_window() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.ddfstrt = 0x00D8;
    bus.denise.ddfstop = 0x00E0;
    bus.agnus.vpos = 0x40; // inside the default vertical display window

    bus.agnus.hpos = 0x0DF;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
    bus.agnus.hpos = 0x0E0;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
}

#[test]
fn bitplane_dma_ownership_matches_revision_for_equal_ddf_window() {
    let mut ocs = empty_bus();
    ocs.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    ocs.denise.bplcon0 = 0x1000;
    ocs.denise.ddfstrt = 0x0038;
    ocs.denise.ddfstop = 0x0038;
    ocs.agnus.vpos = 0x40; // inside the default vertical display window

    ocs.agnus.hpos = 0x047;
    assert_eq!(ocs.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
    ocs.agnus.hpos = 0x0DF;
    assert_eq!(ocs.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
    ocs.agnus.hpos = 0x0E0;
    assert_eq!(ocs.scheduled_dma_owner(false), ChipBusOwner::Idle);
    // Flop model: ECS behaves like OCS here - the merged equal-value
    // strobe starts a run with no stop pending, which only the
    // hardware-stop drain ends.

    let mut ecs = empty_bus();
    ecs.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    ecs.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    ecs.denise.bplcon0 = 0x1000;
    ecs.denise.ddfstrt = 0x0038;
    ecs.denise.ddfstop = 0x0038;
    ecs.agnus.vpos = 0x40; // inside the default vertical display window

    ecs.agnus.hpos = 0x047;
    assert_eq!(ecs.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
    ecs.agnus.hpos = 0x0DF;
    assert_eq!(ecs.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
    ecs.agnus.hpos = 0x0E0;
    assert_eq!(ecs.scheduled_dma_owner(false), ChipBusOwner::Idle);
}

#[test]
fn hires_bitplane_dma_ownership_uses_four_cck_fetch_cadence() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.bplcon0 = 0x9000;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0040;
    bus.agnus.vpos = 0x40; // inside the default vertical display window

    // Flop model (vAmiga fetch tables): a hires unit carries H4 H2 H3 H1
    // twice over its 8 colour clocks, so a single-plane display only
    // reserves the H1 slots at unit offsets 3 and 7; the other clocks are
    // free for the copper/CPU.
    bus.agnus.hpos = 0x038;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x03B;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
    bus.agnus.hpos = 0x03C;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Idle);
    bus.agnus.hpos = 0x03F;
    assert_eq!(bus.scheduled_dma_owner(false), ChipBusOwner::Bitplane);
}

#[test]
fn bltpri_cpu_uses_first_d_bubble_but_waits_for_bus_accesses() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN | DMACON_BLTPRI;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x09F0;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    bus.mem.chip_ram[0x10] = 0x12;
    bus.mem.chip_ram[0x11] = 0x34;
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);
    // Walk the blit past its two startup cycles so its pending
    // slot is the A-channel access.
    bus.advance_chipset(2);
    bus.set_cpu_bus_arbitration_enabled(true);

    let initial_dmaconr = bus.read_custom_word(0x002);
    assert_ne!(initial_dmaconr & (1 << 14), 0);
    assert_eq!(bus.debug_custom_word(0x002), Some(initial_dmaconr));

    bus.grant_cpu_bus_access(2, CpuBusAccessKind::Read);

    // The A read consumes one denied clock. The following empty D pipeline
    // bubble is bus-free, so the CPU read grants there and uses E as its tail;
    // the final D write remains pending until the next clock.
    let (cck, _) = bus.take_slice_bus_advance();
    assert_eq!(cck, 3);
    assert!(bus.blitter.busy);
    // E has cleared BBUSY, while F's final D write is still pending. The
    // debugger view and CPU-visible DMACONR must report the same phase.
    let after_e = bus.read_custom_word(0x002);
    assert_eq!(after_e & (1 << 14), 0);
    assert_eq!(bus.debug_custom_word(0x002), Some(after_e));
    assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0, 0]);
    bus.advance_chipset(1);
    assert!(!bus.blitter.busy);
    let after_f = bus.read_custom_word(0x002);
    assert_eq!(after_f & (1 << 14), 0);
    assert_eq!(bus.debug_custom_word(0x002), Some(after_f));
    assert_eq!(&bus.mem.chip_ram[0x20..0x22], &[0x12, 0x34]);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), Some(1));
    bus.advance_chipset(1);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), None);
}

#[test]
fn blithog_set_blocks_cpu_slowdown_back_pressure_until_blitter_finishes() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN | DMACON_BLTPRI;
    bus.agnus.hpos = 0x20;
    // Use an ABC source-only blit so there are no idle destination bubbles
    // before completion; BLTPRI should block the nice-blitter starvation
    // yield for the whole remaining source cadence.
    bus.blitter.bltcon0 = 0x0E00;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltbpt = 0x20;
    bus.blitter.bltcpt = 0x30;
    write_chip_word(&mut bus, 0x10, 0x1111);
    write_chip_word(&mut bus, 0x12, 0x2222);
    write_chip_word(&mut bus, 0x14, 0x3333);
    write_chip_word(&mut bus, 0x16, 0x4444);
    write_chip_word(&mut bus, 0x20, 0xAAAA);
    write_chip_word(&mut bus, 0x22, 0xBBBB);
    write_chip_word(&mut bus, 0x24, 0xCCCC);
    write_chip_word(&mut bus, 0x26, 0xDDDD);
    write_chip_word(&mut bus, 0x30, 0x5555);
    write_chip_word(&mut bus, 0x32, 0x6666);
    write_chip_word(&mut bus, 0x34, 0x7777);
    write_chip_word(&mut bus, 0x36, 0x8888);
    bus.blitter.start_scheduled((1 << 6) | 4, &bus.mem.chip_ram);
    // Walk the blit past its two startup cycles so its pending
    // slot is the first A-channel access.
    bus.advance_chipset(2);
    bus.set_cpu_bus_arbitration_enabled(true);

    bus.grant_cpu_bus_access(2, CpuBusAccessKind::Read);

    // With BLTPRI set the CPU gets no starvation yield: it waits through
    // all twelve A/B/C accesses of the four words (a source-only blit has
    // no bus-free micro-cycles to release the request line), then spends
    // its granted slot plus the bus-free tail cck, costing 14 color
    // clocks. The terminal (internal) E/F cycles ride the CPU's
    // granted/tail clocks -- BBUSY has already dropped -- so the engine
    // finishes within the same span. The interrupt request trails the
    // engine completion by one color clock.
    let (cck, _) = bus.take_slice_bus_advance();
    assert_eq!(cck, 14);
    assert!(!bus.blitter.busy);
    assert_eq!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), Some(1));
    bus.advance_chipset(1);
    assert_ne!(bus.paula.intreq & INT_BLIT, 0);
    assert_eq!(bus.next_blitter_irq_cck(), None);
}

#[test]
fn bltpri_line_blit_bresenham_cycles_stay_cpu_available() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN | DMACON_BLTPRI;
    bus.agnus.hpos = 0x20;
    // Canonical 4-pixel line draw: USEA|USEC|USED, octant 0. The per-pixel
    // cadence is [L1 -, L2 C-fetch, L3 -, L4 D-write]: two bus accesses and
    // two bus-free Bresenham cycles.
    bus.blitter.bltcon0 = BLTCON0_USE_A | BLTCON0_USE_C | BLTCON0_USE_D | 0x00CA;
    bus.blitter.bltcon1 = BLTCON1_LINE;
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0;
    bus.blitter.bltcpt = 0x1000;
    bus.blitter.bltdpt = 0x1000;
    bus.blitter.start_scheduled((4 << 6) | 2, &bus.mem.chip_ram);

    // Startup and line-mode internal Bresenham cycles (L1/L3) release the bus
    // request, so the CPU may use them even under BLTPRI. Bus cycles (C fetch,
    // D write) still deny the CPU.
    let mut cpu_available = 0;
    let mut guard = 0;
    while bus.blitter.busy {
        let owner = bus.scheduled_dma_owner(true);
        if bus.blitter.current_slot_needs_bus() {
            assert_eq!(owner, ChipBusOwner::Blitter);
        } else if owner == ChipBusOwner::Idle {
            cpu_available += 1;
        }
        bus.advance_chipset(1);
        guard += 1;
        assert!(guard < 64, "4-pixel line must finish within 64 cck");
    }
    assert!(
        cpu_available >= 8,
        "expected at least 2 CPU-available cycles per pixel, got {cpu_available}"
    );
}

#[test]
fn bltpri_leaves_startup_and_first_d_bubble_available_to_cpu() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN | DMACON_BLTPRI;
    bus.agnus.hpos = 0x20;
    bus.blitter.bltcon0 = 0x09F0; // A-to-D copy.
    bus.blitter.bltafwm = 0xFFFF;
    bus.blitter.bltalwm = 0xFFFF;
    bus.blitter.bltapt = 0x10;
    bus.blitter.bltdpt = 0x20;
    bus.blitter.start_scheduled((1 << 6) | 1, &bus.mem.chip_ram);

    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Idle);
    bus.advance_chipset(2);
    assert_eq!(bus.agnus.hpos, 0x22);
    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Blitter); // A read.
    bus.advance_chipset(1);
    assert_eq!(bus.agnus.hpos, 0x23);
    assert!(!bus.blitter.current_slot_needs_bus());
    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Idle); // Empty D bubble.
    bus.advance_chipset(2);
    assert_eq!(bus.agnus.hpos, 0x25);
    assert_eq!(bus.scheduled_dma_owner(true), ChipBusOwner::Blitter); // Final D write.
    assert!(bus.blitter.busy);
}

#[test]
fn front_panel_power_led_follows_cia_a_led_bit() {
    let mut bus = empty_bus();
    // /LED engaged at power-on: the LED starts at full brightness.
    assert!(bus.front_panel_status().power_led_bright);

    // Drive PA1 (/LED) as an output, as the OS does, so the written level
    // reaches the pin the LED and the filter follow.
    let ddra = (REG_DDRA as u64) << 8;
    let _ = bus.cia_a_write(ddra, 1, 0x02);

    let pra = (REG_PRA as u64) << 8;
    // Bit 1 high = /LED released = LED dimmed, filter bypassed.
    let _ = bus.cia_a_write(pra, 1, 0x02);
    assert!(!bus.front_panel_status().power_led_bright);
    // Bit 1 low = /LED asserted = LED bright, filter engaged.
    let _ = bus.cia_a_write(pra, 1, 0x00);
    assert!(bus.front_panel_status().power_led_bright);
}

#[test]
fn front_panel_power_led_ignores_the_host_filter_override() {
    use crate::config::AudioFilterMode;
    let mut bus = empty_bus();
    let ddra = (REG_DDRA as u64) << 8;
    let pra = (REG_PRA as u64) << 8;
    let _ = bus.cia_a_write(ddra, 1, 0x02);
    let _ = bus.cia_a_write(pra, 1, 0x02); // /LED released: LED dimmed

    // Forcing the filter on is a host mix preference; the LED stays on
    // the pin, dimmed, while the effective filter engages.
    bus.paula.set_led_filter_mode(AudioFilterMode::On);
    assert!(bus.paula.led_filter_enabled());
    assert!(!bus.front_panel_status().power_led_bright);

    // And forcing it off never dims a bright LED.
    let _ = bus.cia_a_write(pra, 1, 0x00); // /LED engaged
    bus.paula.set_led_filter_mode(AudioFilterMode::Off);
    assert!(!bus.paula.led_filter_enabled());
    assert!(bus.front_panel_status().power_led_bright);
}

#[test]
fn a1000_led_line_does_not_switch_the_audio_filter() {
    use crate::chipset::cia::REG_DDRA;
    let ddra = (REG_DDRA as u64) << 8;
    let pra = (REG_PRA as u64) << 8;

    // A post-A1000 machine: CIA-A PRA bit 1 (/LED) switches the analogue
    // audio low-pass filter. Drive bits 0 (/OVL, kept high) and 1 as
    // outputs, then toggle /LED. The filter starts engaged.
    let mut normal = empty_bus();
    assert!(normal.paula.led_filter_enabled());
    let _ = normal.cia_a_write(ddra, 1, 0x03);
    let _ = normal.cia_a_write(pra, 1, 0x03); // /LED high -> filter bypassed
    assert!(!normal.paula.led_filter_enabled());
    let _ = normal.cia_a_write(pra, 1, 0x01); // /LED low -> filter engaged
    assert!(normal.paula.led_filter_enabled());

    // The A1000 (identified by its WCS) lacks that circuit: its fixed
    // filter stays engaged no matter what the LED line does, and its
    // power LED -- fed straight from the supply -- stays bright.
    let mut a1000 = empty_bus();
    a1000.mem.wcs = vec![0u8; crate::memory::WCS_SIZE];
    let _ = a1000.cia_a_write(ddra, 1, 0x03);
    let _ = a1000.cia_a_write(pra, 1, 0x03); // /LED high: no effect on the filter
    assert!(a1000.paula.led_filter_enabled());
    assert!(a1000.front_panel_status().power_led_bright);
}

#[test]
fn cd32_pad_serial_protocol_shifts_button_bits() {
    use crate::chipset::cia::REG_DDRA;
    let mut bus = empty_bus();
    bus.input.set_port_device(1, PortDevice::Cd32Pad);
    // Pressed: Red (fire line), Green, Play. Released: Blue, Yellow,
    // FFW, RWD.
    bus.input.ports[1].fire = true;
    bus.input.ports[1].cd32_green = true;
    bus.input.ports[1].cd32_play = true;

    // lowlevel.library's read: drive /FIR1 as output high, put the
    // pad into serial mode by driving POT1X low through POTGO, then
    // sample POT1Y and clock with /FIR1 falling/rising edges.
    let ddra = (REG_DDRA as u64) << 8;
    let pra = (REG_PRA as u64) << 8;
    let _ = bus.cia_a_write(ddra, 1, 0x80);
    let _ = bus.cia_a_write(pra, 1, 0x80);
    bus.custom_write(0x034, 2, 0x2000); // POTGO: OUTRX, DATRX=0

    // Shift order from 8: Blue, Red, Yellow, Green, FFW, RWD, Play,
    // then the pad-present bit, then zeros. Active low.
    let expected = [
        true,  // 8 Blue released
        false, // 7 Red pressed
        true,  // 6 Yellow released
        false, // 5 Green pressed
        true,  // 4 FFW released
        true,  // 3 RWD released
        false, // 2 Play pressed
        true,  // 1 pad-present
        false, // 0 zeros
        false, // stays zero
    ];
    for (step, want) in expected.iter().enumerate() {
        let potgor = bus.custom_read(0x016, 2) as u16;
        assert_eq!(potgor & (1 << 14) != 0, *want, "serial bit at step {step}");
        let _ = bus.cia_a_write(pra, 1, 0x00); // falling edge: shift
        let _ = bus.cia_a_write(pra, 1, 0x80); // rising edge
    }

    // Leaving serial mode reloads the shifter: Blue again first.
    bus.custom_write(0x034, 2, 0x3000); // POT1X driven high
    let _ = bus.custom_read(0x016, 2);
    bus.custom_write(0x034, 2, 0x2000);
    let potgor = bus.custom_read(0x016, 2) as u16;
    assert!(potgor & (1 << 14) != 0, "Blue (released) after reload");
    // And P5 reads low while in serial mode.
    assert_eq!(potgor & (1 << 12), 0);
}

#[test]
fn cd32_pad_held_blue_does_not_ground_the_serial_report() {
    use crate::chipset::cia::REG_DDRA;
    let mut bus = empty_bus();
    bus.input.set_port_device(1, PortDevice::Cd32Pad);
    // Blue arrives as the port's second button; Yellow gives the report a
    // later pressed bit of its own.
    bus.input
        .set_joystick(1, false, false, false, false, false, true);
    bus.input
        .set_cd32_buttons(1, false, false, false, false, true);

    let ddra = (REG_DDRA as u64) << 8;
    let pra = (REG_PRA as u64) << 8;
    let _ = bus.cia_a_write(ddra, 1, 0x80);
    let _ = bus.cia_a_write(pra, 1, 0x80);
    bus.custom_write(0x034, 2, 0x2000); // POTGO: OUTRX, DATRX=0

    // The pad's 4021 output follows Blue only in load mode: while the
    // register is clocking, the held Blue reads low as its own bit and
    // every later bit still reflects its own button line (active low).
    let expected = [
        false, // 8 Blue pressed
        true,  // 7 Red released
        false, // 6 Yellow pressed
        true,  // 5 Green released
        true,  // 4 FFW released
        true,  // 3 RWD released
        true,  // 2 Play released
        true,  // 1 pad-present
        false, // 0 zeros
    ];
    for (step, want) in expected.iter().enumerate() {
        let potgor = bus.custom_read(0x016, 2) as u16;
        assert_eq!(potgor & (1 << 14) != 0, *want, "serial bit at step {step}");
        let _ = bus.cia_a_write(pra, 1, 0x00); // falling edge: shift
        let _ = bus.cia_a_write(pra, 1, 0x80); // rising edge
    }
}

#[test]
fn cd32_pad_serial_protocol_on_port_1_uses_pot0x_fir0_and_pot0y() {
    use crate::chipset::cia::REG_DDRA;
    let mut bus = empty_bus();
    bus.input.set_port_device(0, PortDevice::Cd32Pad);
    // Pressed: Red (fire line), Green, Play. Released: Blue, Yellow,
    // FFW, RWD.
    bus.input.ports[0].fire = true;
    bus.input.ports[0].cd32_green = true;
    bus.input.ports[0].cd32_play = true;

    // The port-1 mirror of the pad read: drive /FIR0 (PA6) as output
    // high, select serial mode by driving POT0X low through POTGO
    // (OUTLX set, DATLX clear -> bits 9/8 = 10), then sample POT0Y
    // (bit 10) and clock with /FIR0 edges.
    let ddra = (REG_DDRA as u64) << 8;
    let pra = (REG_PRA as u64) << 8;
    let _ = bus.cia_a_write(ddra, 1, 0x40);
    let _ = bus.cia_a_write(pra, 1, 0x40);
    bus.custom_write(0x034, 2, 0x0200);

    let expected = [
        true,  // 8 Blue released
        false, // 7 Red pressed
        true,  // 6 Yellow released
        false, // 5 Green pressed
        true,  // 4 FFW released
        true,  // 3 RWD released
        false, // 2 Play pressed
        true,  // 1 pad-present
        false, // 0 zeros
        false, // stays zero
    ];
    for (step, want) in expected.iter().enumerate() {
        let potgor = bus.custom_read(0x016, 2) as u16;
        assert_eq!(potgor & (1 << 10) != 0, *want, "serial bit at step {step}");
        // The mode-select POT0X pin reads low throughout.
        assert_eq!(potgor & (1 << 8), 0, "POT0X driven low at step {step}");
        let _ = bus.cia_a_write(pra, 1, 0x00); // falling edge: shift
        let _ = bus.cia_a_write(pra, 1, 0x40); // rising edge
    }

    // Leaving serial mode reloads the shifter: Blue again first.
    bus.custom_write(0x034, 2, 0x0300); // POT0X driven high
    let _ = bus.custom_read(0x016, 2);
    bus.custom_write(0x034, 2, 0x0200);
    let potgor = bus.custom_read(0x016, 2) as u16;
    assert!(potgor & (1 << 10) != 0, "Blue (released) after reload");
}

#[test]
fn cd32_pads_shift_independently_per_port() {
    use crate::chipset::cia::REG_DDRA;
    let mut bus = empty_bus();
    bus.input.set_port_device(0, PortDevice::Cd32Pad);
    bus.input.set_port_device(1, PortDevice::Cd32Pad);
    // Red pressed on both pads: a pad that has shifted once reports Red
    // (0), one still at the reload position reports Blue released (1).
    bus.input.ports[0].fire = true;
    bus.input.ports[1].fire = true;

    let ddra = (REG_DDRA as u64) << 8;
    let pra = (REG_PRA as u64) << 8;
    // Only /FIR1 is CPU-driven; /FIR0 stays an input.
    let _ = bus.cia_a_write(ddra, 1, 0x80);
    let _ = bus.cia_a_write(pra, 1, 0x80);
    // Both X pins driven low: both pads in serial mode.
    bus.custom_write(0x034, 2, 0x2200);

    // Clock /FIR1 once: only the port-2 shifter advances to Red.
    let _ = bus.cia_a_write(pra, 1, 0x00);
    let _ = bus.cia_a_write(pra, 1, 0x80);
    let potgor = bus.custom_read(0x016, 2) as u16;
    assert_eq!(potgor & (1 << 14), 0, "port 2 shifted to Red (pressed)");
    assert_ne!(potgor & (1 << 10), 0, "port 1 still at Blue (released)");
}

#[test]
fn mouse_middle_button_grounds_potx_pin_per_port() {
    let mut bus = empty_bus();
    assert_eq!(bus.custom_read(0x016, 2) & 0x1100, 0x1100);
    bus.input.set_mouse_button(0, 2, true);
    assert_eq!(bus.custom_read(0x016, 2) & 0x1100, 0x1000);
    bus.input.set_mouse_button(1, 2, true);
    bus.input.set_mouse_button(0, 2, false);
    assert_eq!(bus.custom_read(0x016, 2) & 0x1100, 0x0100);
}

#[test]
fn analogue_stick_position_latches_as_potxdat_count_per_port() {
    let mut bus = empty_bus();
    bus.input.set_analogue(0, 100, 200);
    bus.input.set_analogue(1, 30, 60);

    // START the scan, then advance well past the 8 discharge lines plus
    // the 255-count ramp.
    assert!(!bus.custom_write(0x034, 2, 0x0001));
    bus.advance_devices(227 * 300);

    assert_eq!(bus.custom_read(0x012, 2), 0xC864); // POT0DAT: y=200, x=100
    assert_eq!(bus.custom_read(0x014, 2), 0x3C1E); // POT1DAT: y=60, x=30
}

#[test]
fn analogue_buttons_read_through_joydat_left_right_lines() {
    let mut bus = empty_bus();
    bus.input.set_analogue(0, 10, 10);
    bus.input.set_analogue(1, 10, 10);

    // Driving the joystick lines on an analogue port must not change the
    // device: the left/right switch lines ARE the paddle buttons.
    bus.input
        .set_joystick(0, false, false, true, false, false, false);
    bus.input
        .set_joystick(1, false, false, false, true, false, false);
    assert_eq!(bus.input.device(0), PortDevice::Analogue);
    assert_eq!(bus.input.device(1), PortDevice::Analogue);

    // Button 1 (left line) reads back as JOYxDAT bit 9, button 2 (right
    // line) as bit 1, on top of the idle counters.
    assert_eq!(bus.custom_read(0x00A, 2), 0x0200);
    assert_eq!(bus.custom_read(0x00C, 2), 0x0002);
    // The paddle buttons do not touch the /FIRx lines.
    assert_eq!(bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0xC0, 0xC0);
}

#[test]
fn unplugging_a_device_releases_its_lines_but_keeps_the_counters() {
    let mut bus = empty_bus();
    assert!(!bus.custom_write(0x036, 2, 0x1234)); // JOYTEST loads counters
    bus.input
        .set_joystick(1, true, false, false, false, true, true);
    assert_eq!(
        bus.custom_read(0x00C, 2) as u16,
        0x1034 | super::digital_joydat(true, false, false, false)
    );

    // Swapping the joystick for a mouse releases fire and button 2, and
    // the chip-side quadrature counters still hold the JOYTEST value.
    bus.input.set_port_device(1, PortDevice::Mouse);
    assert_eq!(bus.custom_read(0x00C, 2), 0x1034);
    assert_ne!(bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0x80, 0);
    assert_ne!(bus.custom_read(0x016, 2) & 0x4000, 0);
}

#[test]
fn machine_reset_restarts_the_pre_display_sprite_dma_replay() {
    // The replay cursor indexes the field's render-event log and the sprite
    // DMA pointers, all of which the reset clears. A cursor carried across
    // would resume part way down a field that no longer exists, so the first
    // field after a reset would skip its pre-display sprite DMA.
    let mut bus = empty_bus();
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_SPREN;
    bus.current_frame_render_base.dmacon = DMACON_DMAEN | DMACON_SPREN;

    bus.advance_sprite_dma_replay_to(0x20, 0);
    assert!(bus.sprite_dma_replay.started);
    assert_ne!(bus.sprite_dma_replay.vpos, 0);

    bus.reset_for_keyboard_reset();

    assert!(!bus.sprite_dma_replay.started);
    assert_eq!(bus.sprite_dma_replay.vpos, 0);
    assert_eq!(bus.sprite_dma_replay.slot_idx, 0);
    assert_eq!(bus.sprite_dma_replay.event_idx, 0);
}

#[test]
fn machine_reset_keeps_plugged_devices_and_knob_positions() {
    let mut bus = empty_bus();
    bus.input.set_port_device(0, PortDevice::Cd32Pad);
    bus.input.set_analogue(1, 50, 200);
    bus.input.ports[0].fire = true;
    bus.input.ports[0].up = true;
    assert!(!bus.custom_write(0x036, 2, 0x1234)); // JOYTEST loads counters

    // A reset does not unplug anything: Ctrl-Amiga-Amiga, the CPU RESET
    // instruction, and a cold boot all leave the physical controllers
    // (and a paddle's knob position) where they are, while the chip-side
    // counters clear. /RESET never reaches a controller's switches, so
    // whatever the hand holds closed stays closed.
    bus.reset_for_keyboard_reset();
    assert_eq!(bus.input.device(0), PortDevice::Cd32Pad);
    assert_eq!(bus.input.device(1), PortDevice::Analogue);
    assert_eq!(
        bus.input.ports[1].pot_x_ohms,
        Some(crate::chipset::paula::pot_position_resistance_ohms(50))
    );
    assert!(bus.input.ports[0].fire, "a held fire switch stays closed");
    assert!(bus.input.ports[0].up, "a held direction stays closed");
    assert_eq!(bus.input.ports[0].counter_x, 0, "chip counters cleared");
    assert_eq!(bus.input.ports[0].cd32_shifter, 8, "pad shifter reloaded");
}

#[test]
fn mouse_buttons_held_through_reset_still_read_pressed() {
    // Kickstart 2.0+ opens its Early Startup Control when it finds both
    // mouse buttons down: left on /FIR0 (CIA-A PRA bit 6), right on POT0Y
    // (POTINP DATLY, bit 10). The usual way in is to hold both across
    // Ctrl-Amiga-Amiga, so the contacts must still ground those pins once
    // the CIAs and Paula come out of reset, with nothing re-pressed.
    let mut bus = empty_bus();
    bus.input.set_mouse_button(0, 0, true);
    bus.input.set_mouse_button(0, 1, true);
    bus.reset_for_keyboard_reset();
    assert_eq!(
        bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0x40,
        0,
        "left button still grounds /FIR0 after a keyboard reset"
    );
    assert_eq!(
        bus.custom_read(0x016, 2) & 0x0400,
        0,
        "right button still grounds POT0Y after a keyboard reset"
    );

    // The CPU RESET instruction drives the same line.
    bus.reset_custom_chips_from_cpu_reset();
    assert_eq!(bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0x40, 0);
    assert_eq!(bus.custom_read(0x016, 2) & 0x0400, 0);

    // Letting go after the reset releases the pins as usual.
    bus.input.set_mouse_button(0, 0, false);
    bus.input.set_mouse_button(0, 1, false);
    assert_ne!(bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0x40, 0);
    assert_ne!(bus.custom_read(0x016, 2) & 0x0400, 0);
}

#[test]
fn parallel_adapter_switches_held_through_reset_stay_closed() {
    let mut bus = empty_bus();
    bus.input
        .set_joystick(2, true, false, false, false, true, false);
    bus.reset_for_keyboard_reset();
    assert_eq!(
        bus.input.parallel_data_pull_downs() & 0x01,
        0x01,
        "port 3 up still grounds D0"
    );
    assert_ne!(
        bus.input.parallel_status_pull_downs() & crate::parallel::CTL_SEL,
        0,
        "port 3 fire still grounds SEL"
    );
}

#[test]
fn empty_port_reads_like_an_idle_mouse() {
    let mut bus = empty_bus();
    bus.input.set_port_device(0, PortDevice::None);
    assert!(!bus.custom_write(0x036, 2, 0xABCD));

    // Nothing drives the pins: JOY0DAT reports the counters (JOYTEST
    // loads their bits 7-2), the pot pins float high, and /FIR0 stays
    // released.
    assert_eq!(bus.custom_read(0x00A, 2), 0xA8CC);
    assert_eq!(bus.custom_read(0x016, 2) & 0x0500, 0x0500);
    assert_ne!(bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0x40, 0);
}

#[test]
fn front_panel_hdd_led_follows_gayle_activity_with_hold() {
    let mut bus = empty_bus();
    // No Gayle: no HDD LED at all.
    assert_eq!(bus.front_panel_status().hdd_led, None);

    bus.attach_gayle(crate::gayle::Gayle::new(0xD1));
    assert_eq!(bus.front_panel_status().hdd_led, Some(false));

    bus.note_hdd_activity();
    assert_eq!(bus.front_panel_status().hdd_led, Some(true));

    // The hold expires once emulated time passes the deadline.
    bus.emulated_cck += u64::from(PAULA_CLOCK_HZ);
    assert_eq!(bus.front_panel_status().hdd_led, Some(false));
}

#[test]
fn front_panel_hdd_led_present_for_filesys_mount() {
    let mut bus = empty_bus();
    // No storage controller and no filesys mount: no HDD LED at all.
    assert_eq!(bus.front_panel_status().hdd_led, None);

    // A host-folder filesystem board with a mount lights the HDD LED like
    // any other storage device, even without a real disk controller.
    let mount = crate::filesys::MountSpec {
        path: std::env::temp_dir(),
        volume: "Work".to_string(),
        boot_pri: 0,
        readonly: true,
    };
    bus.attach_devices(vec![crate::zorro_device::BoardDevice::Filesys(
        crate::filesys::FilesysBoard::new(vec![mount]),
    )]);
    assert_eq!(bus.front_panel_status().hdd_led, Some(false));

    bus.note_hdd_activity();
    assert_eq!(bus.front_panel_status().hdd_led, Some(true));
}

#[test]
fn front_panel_hdd_led_present_for_zorro_ide() {
    let mut bus = empty_bus();
    // No storage controller: no HDD LED at all.
    assert_eq!(bus.front_panel_status().hdd_led, None);

    // A lide-compatible Zorro IDE board is a hard-disk controller, so its
    // presence alone gives the machine an HDD LED -- even hardware-only
    // (no boot ROM) with no drives attached.
    let board =
        crate::ide_zorro::IdeZorro::new(crate::ide_zorro::LidePersonality::Ripple, Vec::new())
            .unwrap();
    bus.attach_devices(vec![crate::zorro_device::BoardDevice::IdeZorro(board)]);
    assert_eq!(bus.front_panel_status().hdd_led, Some(false));

    bus.note_hdd_activity();
    assert_eq!(bus.front_panel_status().hdd_led, Some(true));

    // The hold expires once emulated time passes the deadline.
    bus.emulated_cck += u64::from(PAULA_CLOCK_HZ);
    assert_eq!(bus.front_panel_status().hdd_led, Some(false));
}

#[test]
fn front_panel_hdd_led_present_for_sf2000sd() {
    let mut bus = empty_bus();
    assert_eq!(bus.front_panel_status().hdd_led, None);

    // The SF2000 SD card controller is a hard-disk controller too, so its
    // presence alone gives the machine an HDD LED -- even hardware-only
    // (no boot ROM, no card) like the Zorro IDE board above.
    let board = crate::sf2000sd::Sf2000Sd::new(Vec::new(), None).unwrap();
    bus.attach_devices(vec![crate::zorro_device::BoardDevice::Sf2000Sd(board)]);
    assert_eq!(bus.front_panel_status().hdd_led, Some(false));

    bus.note_hdd_activity();
    assert_eq!(bus.front_panel_status().hdd_led, Some(true));

    bus.emulated_cck += u64::from(PAULA_CLOCK_HZ);
    assert_eq!(bus.front_panel_status().hdd_led, Some(false));
}

#[test]
fn front_panel_reports_host_output_volume() {
    let mut bus = empty_bus();

    assert_eq!(bus.front_panel_status().output_volume_percent, 100);
    bus.set_output_volume_percent(35);
    assert_eq!(bus.front_panel_status().output_volume_percent, 35);
    bus.adjust_output_volume_percent(-50);
    assert_eq!(bus.front_panel_status().output_volume_percent, 0);
    bus.adjust_output_volume_percent(150);
    assert_eq!(bus.front_panel_status().output_volume_percent, 100);
}

#[test]
fn front_panel_cd_state_stays_on_the_primary_drive_when_it_is_empty() {
    let path = std::env::temp_dir().join(format!(
        "copperline-bus-front-panel-cd-{}-{}.iso",
        std::process::id(),
        BUS_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, vec![0u8; crate::cdrom::DATA_SECTOR_BYTES]).unwrap();

    let mut sdmac = crate::sdmac::Sdmac::new();
    sdmac.attach_drive(2, crate::scsi::ScsiCdRom::open(&path).unwrap());
    let mut bus = empty_bus();
    bus.attach_sdmac(sdmac);
    assert_eq!(bus.front_panel_status().cd_track, Some(1));
    assert!(bus.cd_disc_inserted());

    // The built-in controller owns the front panel and insert/eject controls
    // by presence, even while its tray is empty. Do not borrow the expansion
    // drive's track or media state merely because it has a disc.
    bus.attach_cdtv(crate::cdtv::CdtvController::new());
    assert_eq!(bus.front_panel_status().cd_track, None);
    assert!(!bus.cd_disc_inserted());
    bus.cd_eject_disc();
    assert!(bus.scsi_cd_ref().unwrap().has_disc());

    drop(bus);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn joy0dat_reports_wrapping_mouse_counters() {
    let mut bus = empty_bus();

    bus.input.add_mouse_delta(0, 5, -2);
    assert_eq!(bus.custom_read(0x00A, 2), 0xFE05);

    bus.input.add_mouse_delta(0, -6, 4);
    assert_eq!(bus.custom_read(0x00A, 2), 0x02FF);
}

#[test]
fn mouse_on_port_2_counts_through_real_deltas() {
    let mut bus = empty_bus();

    bus.input.add_mouse_delta(1, -1, 3);

    assert_eq!(bus.custom_read(0x00C, 2), 0x03FF);
    // Port 1's counters are independent.
    assert_eq!(bus.custom_read(0x00A, 2), 0x0000);
}

/// The decode an Amiga game (or AmigaTestKit) applies to a JOYxDAT word to
/// recover digital-joystick directions, per the HRM: right = bit1,
/// down = bit1 ^ bit0, left = bit9, up = bit9 ^ bit8. The encoding must
/// round-trip through it.
fn decode_digital_joydat(joy: u16) -> (bool, bool, bool, bool) {
    let right = joy & 0x0002 != 0;
    let down = (joy ^ (joy >> 1)) & 0x0001 != 0;
    let left = joy & 0x0200 != 0;
    let up = (joy ^ (joy >> 1)) & 0x0100 != 0;
    (up, down, left, right)
}

#[test]
fn digital_joystick_directions_round_trip_through_joydat_on_both_ports() {
    // Every direction combination read back through JOY0DAT/JOY1DAT must
    // decode to the same directions a game would read.
    for bits in 0u8..16 {
        let (up, down, left, right) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);

        let mut bus = empty_bus();
        bus.input
            .set_joystick(0, up, down, left, right, false, false);
        bus.input
            .set_joystick(1, up, down, left, right, false, false);

        let p1 = bus.custom_read(0x00A, 2) as u16;
        let p2 = bus.custom_read(0x00C, 2) as u16;
        assert_eq!(
            decode_digital_joydat(p1),
            (up, down, left, right),
            "port1 {bits:#04b}"
        );
        assert_eq!(
            decode_digital_joydat(p2),
            (up, down, left, right),
            "port2 {bits:#04b}"
        );
    }
}

#[test]
fn joydat_reports_mouse_until_joystick_engaged() {
    let mut bus = empty_bus();
    bus.input.ports[1].counter_x = 0x12;
    bus.input.ports[1].counter_y = 0x34;
    // Direction lines set but the port is still a mouse: JOY1DAT must keep
    // reporting the quadrature counters.
    bus.input.ports[1].right = true;
    assert_eq!(bus.custom_read(0x00C, 2), 0x3412);

    // Engaging the joystick puts its switches on the quadrature inputs:
    // bits 1-0 of each counter take the direction encoding, while bits
    // 7-2 keep the count the mouse left in the chip.
    bus.input
        .set_joystick(1, false, false, false, true, false, false);
    assert_eq!(
        bus.custom_read(0x00C, 2) as u16,
        0x3410 | super::digital_joydat(false, false, false, true)
    );
}

#[test]
fn fire_drives_cia_a_pra_fir0_and_fir1_per_port() {
    let mut bus = empty_bus();
    // Released: /FIR0 (PRA bit 6) and /FIR1 (PRA bit 7) read high.
    bus.input
        .set_joystick(0, false, false, false, false, false, false);
    bus.input
        .set_joystick(1, false, false, false, false, false, false);
    assert_eq!(bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0xC0, 0xC0);
    // Port-1 fire pulls only /FIR0 low (active-low).
    bus.input
        .set_joystick(0, false, false, false, false, true, false);
    assert_eq!(bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0xC0, 0x80);
    // Port-2 fire pulls only /FIR1 low.
    bus.input
        .set_joystick(0, false, false, false, false, false, false);
    bus.input
        .set_joystick(1, false, false, false, false, true, false);
    assert_eq!(bus.cia_a_read((REG_PRA as u64) * 256, 1) & 0xC0, 0x40);
}

#[test]
fn joystick_button2_drives_potxy_through_potgor_per_port() {
    let mut bus = empty_bus();
    // Released: POT0Y (bit 10) and POT1Y (bit 14) read high (input pins,
    // buttons up).
    bus.input
        .set_joystick(0, false, false, false, false, false, false);
    bus.input
        .set_joystick(1, false, false, false, false, false, false);
    assert_eq!(bus.custom_read(0x016, 2) & 0x4400, 0x4400);
    // Port-2 button 2 pulls only POT1Y low.
    bus.input
        .set_joystick(1, false, false, false, false, false, true);
    assert_eq!(bus.custom_read(0x016, 2) & 0x4400, 0x0400);
    // Port-1 button 2 pulls only POT0Y low.
    bus.input
        .set_joystick(0, false, false, false, false, false, true);
    bus.input
        .set_joystick(1, false, false, false, false, false, false);
    assert_eq!(bus.custom_read(0x016, 2) & 0x4400, 0x4000);
}

#[test]
fn fire_buttons_read_through_potgo_pullup_mode() {
    // Software reads fire 2/3 by enabling the pot pin pull-ups and then
    // sampling POTGOR; e.g. AmigaTestKit writes POTGO = 0x0f00 << (port*4),
    // which sets output-enable + data 1 on POT0X/Y (port 1) or POT1X/Y
    // (port 2). A pressed button still pulls its pull-up pin low, so the
    // button must remain visible despite output being enabled.
    let mut bus = empty_bus();

    // Port 2 pull-ups (POT1X bits 12/13, POT1Y bits 14/15).
    assert!(!bus.custom_write(0x034, 2, 0xF000));
    bus.input
        .set_joystick(1, false, false, false, false, false, false);
    assert_ne!(bus.custom_read(0x016, 2) & 0x4000, 0); // button 2 up -> high
    bus.input
        .set_joystick(1, false, false, false, false, false, true);
    assert_eq!(bus.custom_read(0x016, 2) & 0x4000, 0); // button 2 down -> low

    // Port 1 pull-ups (POT0X bits 8/9, POT0Y bits 10/11): the right mouse
    // button reads through POT0Y the same way.
    assert!(!bus.custom_write(0x034, 2, 0x0F00));
    bus.input.set_mouse_button(0, 1, false);
    assert_ne!(bus.custom_read(0x016, 2) & 0x0400, 0); // RMB up -> high
    bus.input.set_mouse_button(0, 1, true);
    assert_eq!(bus.custom_read(0x016, 2) & 0x0400, 0); // RMB down -> low
}

#[test]
fn grounded_pot_output_clocks_its_counter_without_start() {
    let mut bus = empty_bus();
    assert!(!bus.custom_write(0x034, 2, 0x0F00));
    assert_eq!(bus.next_pot_event_cck(), None);
    assert_eq!(bus.custom_read(0x012, 2), 0);

    bus.input.set_mouse_button(0, 1, true);
    assert_eq!(bus.next_pot_event_cck(), None);
    bus.advance_devices(bus.agnus.cck_until_line_ticks(3).unwrap());
    assert_eq!(bus.custom_read(0x012, 2), 0x0300);
    assert_eq!(bus.custom_read(0x014, 2), 0);

    bus.input.set_mouse_button(0, 1, false);
    assert_eq!(bus.next_pot_event_cck(), None);
    bus.advance_devices(bus.agnus.cck_until_line_ticks(1).unwrap());
    assert_eq!(bus.custom_read(0x012, 2), 0x0300);
}

#[test]
fn vposw_and_vhposw_update_beam_register_reads() {
    let mut bus = empty_bus();

    assert!(!bus.custom_write(0x02A, 2, 0x8001));
    assert!(!bus.custom_write(0x02C, 2, 0x2034));

    assert_eq!(bus.custom_read(0x004, 2), 0x8001);
    // The readback reports a few colour clocks ahead of the written counter
    // (the calibrated VHPOSR lookahead).
    assert_eq!(bus.custom_read(0x006, 2), 0x2037);
}

#[test]
fn joytest_loads_bits_7_to_2_of_all_four_counters() {
    let mut bus = empty_bus();
    bus.input.set_port_device(0, PortDevice::Mouse);
    bus.input.set_port_device(1, PortDevice::Mouse);

    assert!(!bus.custom_write(0x036, 2, 0xFFFF));

    // HRM appendix A: JOYTEST data bits 15-10 load Y7-Y2 and bits 7-2 load
    // X7-X2 of both ports' counters; bits 9-8 and 1-0 are not written.
    assert_eq!(bus.custom_read(0x00A, 2), 0xFCFC);
    assert_eq!(bus.custom_read(0x00C, 2), 0xFCFC);

    assert!(!bus.custom_write(0x036, 2, 0x1234));
    assert_eq!(bus.custom_read(0x00A, 2), 0x1034);
    assert_eq!(bus.custom_read(0x00C, 2), 0x1034);
}

#[test]
fn joytest_leaves_the_quadrature_bits_of_each_counter() {
    let mut bus = empty_bus();
    bus.input.set_port_device(0, PortDevice::Mouse);
    // Three counts right and one down: the low two bits of each counter
    // are the quadrature phase the mouse left its pins at.
    bus.input.add_mouse_delta(0, 3, 1);
    assert_eq!(bus.custom_read(0x00A, 2), 0x0103);

    assert!(!bus.custom_write(0x036, 2, 0x0000));
    assert_eq!(bus.custom_read(0x00A, 2), 0x0103);

    assert!(!bus.custom_write(0x036, 2, 0xA5C3));
    assert_eq!(bus.custom_read(0x00A, 2), 0xA5C3);
    assert!(!bus.custom_write(0x036, 2, 0x5A3C));
    assert_eq!(bus.custom_read(0x00A, 2), 0x593F);
}

#[test]
fn joytest_counter_bits_read_back_behind_a_joystick() {
    let mut bus = empty_bus();
    bus.input.set_port_device(1, PortDevice::Joystick);

    // The counters are in the chip, not in the controller: with a switch
    // joystick plugged in, bits 7-2 still read back what JOYTEST loaded
    // and bits 1-0 of each counter still follow the direction switches.
    assert!(!bus.custom_write(0x036, 2, 0xFFFF));
    assert_eq!(bus.custom_read(0x00C, 2), 0xFCFC);

    bus.input
        .set_joystick(1, false, true, false, true, false, false);
    assert_eq!(
        bus.custom_read(0x00C, 2) as u16,
        0xFCFC | super::digital_joydat(false, true, false, true)
    );

    assert!(!bus.custom_write(0x036, 2, 0x0000));
    assert_eq!(
        bus.custom_read(0x00C, 2) as u16,
        super::digital_joydat(false, true, false, true)
    );
}

#[test]
fn potgo_starts_counters_and_potgor_reflects_button_pins() {
    let mut bus = empty_bus();
    bus.input.set_mouse_button(0, 1, true);

    assert!(!bus.custom_write(0x034, 2, 0x0001));
    // The pot counters clock at H-sync, so while the scan runs it caps the
    // advance at the next line boundary, and POT0DAT reads 0 during discharge.
    assert!(bus.next_pot_event_cck().is_some());
    assert_eq!(bus.custom_read(0x012, 2), 0);

    // Advance well past the 8-line discharge phase; both POT0DAT bytes (X and Y
    // pin counters) ramp together and stay below the 256 wrap.
    bus.advance_devices(227 * 40);

    let pot0 = bus.custom_read(0x012, 2);
    assert_ne!(pot0, 0);
    assert_eq!(pot0 & 0xFF, (pot0 >> 8) & 0xFF);
    assert!(bus.next_pot_event_cck().is_some());
    assert_eq!(bus.custom_read(0x016, 2) & (1 << 10), 0);
}

#[test]
fn clxdat_uses_absolute_pixel_clock_and_transfer_start() {
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.agnus.vpos = 0x2C;
    bus.agnus.hpos = 0x3A;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x2400;
    bus.denise.clxcon = 0x00c3;
    for (plane, addr) in [(0, 0x100), (1, 0x200)] {
        bus.denise.bplpt[plane] = addr;
        bus.display_dma_bplpt[plane] = addr;
        write_chip_word(&mut bus, addr as usize, 0x8000);
    }
    bus.advance_chipset(6);
    assert_eq!(bus.agnus.hpos, 0x40);
    bus.set_cpu_bus_arbitration_enabled(true);
    // DIW $81 opens half-way through H=$40: pixel x=62. The word
    // starts before that pixel, while its trailing clocks run past it.
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8001);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn clxdat_transfer_leaves_bus_tail_collision_for_next_read() {
    for (addr, size, first, second) in [
        (0x00E, 2, 0x8000, 0x8200),
        (0x00E, 1, 0x80, 0x82),
        (0x00E, 4, 0x8000_0000, 0x8200_0000),
        (0x00C, 4, 0x8000, 0x8200),
    ] {
        let mut bus = empty_bus();
        let (pos, ctl) = sprite_control_words(0x2C, 0x2D, 0x0083);
        bus.agnus.vpos = 0x2C;
        bus.agnus.hpos = 0x34;
        bus.denise.diwstrt = 0x2C83;
        bus.denise.diwstop = 0x2DC1;
        for sprite in [0, 2] {
            bus.denise.write_sprpos(sprite, pos);
            bus.denise.write_sprctl(sprite, ctl);
        }
        bus.current_frame_sprite_display_enable_x_by_y[0] = Some(0);
        bus.current_frame_render_base = bus.capture_render_snapshot();
        bus.write_custom_word_from(0x144, 0x8000, BeamWriteSource::Cpu);
        bus.write_custom_word_from(0x154, 0x8000, BeamWriteSource::Cpu);
        // The sprite at POS $83 emits at absolute H=$42. Start this
        // read at H=$41, so that pixel is clocked during its tail.
        // For a long read at $00C, CLXDAT is the second bus transfer.
        bus.advance_chipset(if addr == 0x00C { 11 } else { 13 });
        bus.set_cpu_bus_arbitration_enabled(true);
        assert_eq!(
            bus.custom_read(addr, size),
            first,
            "first size={size} addr={addr:x}"
        );
        assert_eq!(
            bus.custom_read(addr, size),
            second,
            "next size={size} addr={addr:x}"
        );
        assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
    }
}

#[test]
fn clxdat_reads_and_clears_collision_latch() {
    let mut bus = empty_bus();

    bus.denise.or_clxdat(0x1234);

    assert_eq!(bus.custom_read(0x00E, 2), 0x9234);
    assert_eq!(bus.custom_read(0x00E, 2), 0x8000);
}

#[test]
fn denise_write_only_reads_on_an_idle_ocs_bus_return_ones() {
    let mut bus = empty_bus();

    assert!(!bus.custom_write(0x098, 2, 0x0A5A));
    assert!(!bus.custom_write(0x104, 2, 0x1434));
    assert!(!bus.custom_write(0x180, 2, u64::from(COLOR_TRANSPARENCY_BIT | 0x0BCD)));
    assert!(!bus.custom_write(0x1BE, 2, 0x0FED));

    assert_eq!(bus.denise.clxcon, 0x0A5A);
    assert_eq!(bus.denise.bplcon2, 0x1434);
    assert_eq!(bus.denise.palette[0], COLOR_TRANSPARENCY_BIT | 0x0BCD);
    assert_eq!(bus.denise.palette[31], 0x0FED);
    assert_eq!(bus.custom_read(0x098, 2), 0xFFFF);
    assert_eq!(bus.custom_read(0x104, 2), 0xFFFF);
    assert_eq!(bus.custom_read(0x180, 2), 0xFFFF);
    assert_eq!(bus.custom_read(0x1BE, 2), 0xFFFF);
    assert_eq!(bus.custom_read(0x099, 1), 0xFF);
    assert_eq!(bus.custom_read(0x181, 1), 0xFF);
}

#[test]
fn aga_rdram_reads_banked_palette_nibbles_and_blocks_writes() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);

    // Bank 2, COLOR05: write independently distinguishable high/low nibbles.
    assert!(!bus.custom_write(0x106, 2, 0x4000));
    assert!(!bus.custom_write(0x18A, 2, 0x8123));
    assert!(!bus.custom_write(0x106, 2, 0x4200));
    assert!(!bus.custom_write(0x18A, 2, 0x0456));

    assert!(!bus.custom_write(0x104, 2, u64::from(BPLCON2_RDRAM)));
    assert!(!bus.custom_write(0x106, 2, 0x4000));
    assert_eq!(bus.custom_read(0x18A, 2), 0x8123);
    assert!(!bus.custom_write(0x106, 2, 0x4200));
    assert_eq!(bus.custom_read(0x18A, 2), 0x0456);

    // The COLOR window is read-only while RDRAM is active.
    assert!(!bus.custom_write(0x18A, 2, 0x0FFF));
    assert_eq!(bus.custom_read(0x18A, 2), 0x0456);
    assert_eq!(bus.denise.palette.read_banked(2, 5, false), 0x8123);
    assert_eq!(bus.denise.palette.read_banked(2, 5, true), 0x0456);

    // Clearing RDRAM restores writes immediately.
    assert!(!bus.custom_write(0x104, 2, 0));
    assert!(!bus.custom_write(0x18A, 2, 0x0789));
    assert_eq!(bus.denise.palette.read_banked(2, 5, true), 0x0789);
}

#[test]
fn custom_writes_latch_sprite_pointer_and_data_registers() {
    let mut bus = empty_bus();

    assert!(!bus.custom_write(0x120, 2, 0x0002));
    assert!(!bus.custom_write(0x122, 2, 0x3456));
    assert_eq!(bus.denise.sprpt[0], 0x0002_3456);

    assert!(!bus.custom_write(0x140, 2, 0x2C40));
    assert!(!bus.custom_write(0x142, 2, 0x3000));
    assert!(!bus.custom_write(0x144, 2, 0x8000));
    assert!(!bus.custom_write(0x146, 2, 0x0000));
    assert_eq!(bus.denise.sprpos[0], 0x2C40);
    assert_eq!(bus.denise.sprctl[0], 0x3000);
    assert_eq!(bus.denise.sprdata[0], 0x8000);
    assert_eq!(bus.denise.sprdatb[0], 0x0000);
}

#[test]
fn manual_sprite_data_arm_persists_across_frame_start() {
    let mut bus = empty_bus();

    assert!(!bus.custom_write(0x140, 2, 0x2C40));
    assert!(!bus.custom_write(0x142, 2, 0x2D00));
    assert!(!bus.custom_write(0x146, 2, 0x4000));
    assert!(!bus.custom_write(0x144, 2, 0x8000));

    bus.begin_new_beam_frame();

    assert!(bus.denise.spr_armed[0]);
    assert_eq!(bus.denise.sprdata[0], 0x8000);
    assert_eq!(bus.denise.sprdatb[0], 0x4000);
    assert!(bus.current_frame_render_base.spr_armed[0]);
    assert_eq!(bus.current_frame_render_base.sprdata[0], 0x8000);
    assert_eq!(bus.current_frame_render_base.sprdatb[0], 0x4000);
}

/// One emulated keyboard byte takes 8 bits x 3 phases x ~20 us.
const KEYBOARD_BYTE_CCK: u32 = 8 * 3 * 71;

fn unmask_cia_a_sp(bus: &mut Bus) {
    let icr = (crate::chipset::cia::REG_ICR as u64) << 8;
    let _ = bus.cia_a_write(icr, 1, 0x88); // set SP mask bit
}

fn read_cia_a_sdr_and_ack(bus: &mut Bus) -> u8 {
    let sdr = bus.cia_a.read(crate::chipset::cia::REG_SDR);
    bus.cia_a.read(crate::chipset::cia::REG_ICR);
    bus.paula.intreq &= !INT_PORTS;
    sdr
}

/// Walk the keyboard MCU through its post-power-on flow at the bus
/// level: self-test, lone-bit sync, then the $FD/$FE stream, each
/// handshaked the way keyboard.device does. Leaves the MCU idle.
fn complete_keyboard_power_up(bus: &mut Bus) {
    unmask_cia_a_sp(bus);
    // Self-test (50 ms) plus the first sync bit.
    bus.advance_devices(180_000);
    keyboard_handshake(bus);
    // $FD then $FE, each handshaked.
    for _ in 0..2 {
        bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
        read_cia_a_sdr_and_ack(bus);
        keyboard_handshake(bus);
    }
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    assert_eq!(bus.next_keyboard_event_cck(), None, "MCU should be idle");
}

#[test]
fn keyboard_power_up_streams_fd_fe_over_the_bit_path() {
    let mut bus = empty_bus();
    unmask_cia_a_sp(&mut bus);
    // Self-test, then the lone sync bit; handshake it.
    bus.advance_devices(180_000);
    keyboard_handshake(&mut bus);
    // $FD ("initiate power-up key stream"), rotated on the wire.
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    assert_eq!(read_cia_a_sdr_and_ack(&mut bus), !0xFDu8.rotate_left(1));
    keyboard_handshake(&mut bus);
    // $FE ("terminate key stream").
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    assert_eq!(read_cia_a_sdr_and_ack(&mut bus), !0xFEu8.rotate_left(1));
}

#[test]
fn keyboard_chord_runs_reset_protocol_and_requests_machine_reset() {
    let mut bus = empty_bus();
    complete_keyboard_power_up(&mut bus);
    bus.enqueue_key_event(0x63, true);
    bus.enqueue_key_event(0x66, true);
    bus.enqueue_key_event(0x67, true);

    // Nobody handshakes the $78 warnings; the keyboard still pulls
    // KCLK low and, 500 ms later, requests the system reset.
    // ($78 byte + 143 ms window + 500 ms hold, with margin.)
    assert!(!bus.keyboard_system_reset_pending);
    bus.advance_devices(4_000_000);
    assert!(bus.keyboard_system_reset_pending);
}

#[test]
fn keyboard_bit_stream_delivers_encoded_transition_to_sdr() {
    let mut bus = empty_bus();
    complete_keyboard_power_up(&mut bus);
    bus.enqueue_key_event(0x01, true);

    // Half a byte: no SP interrupt yet.
    bus.advance_devices(KEYBOARD_BYTE_CCK / 2);
    assert_eq!(bus.paula.intreq & INT_PORTS, 0);
    // The full byte arrives bit by bit over KCLK/KDAT; the CIA pin edge
    // follows one E-cycle behind the final shift.
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    bus.advance_devices(8);
    assert_ne!(bus.paula.intreq & INT_PORTS, 0);
    assert_eq!(bus.cia_a.read(crate::chipset::cia::REG_SDR), 0xFD);
}

#[test]
fn keyboard_second_byte_waits_for_a_timed_handshake() {
    let mut bus = empty_bus();
    complete_keyboard_power_up(&mut bus);
    bus.enqueue_key_event(0x01, true);
    bus.enqueue_key_event(0x02, true);
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    assert_eq!(bus.cia_a.read(crate::chipset::cia::REG_SDR), 0xFD);

    // No handshake: the second byte must not transmit.
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    assert_eq!(bus.cia_a.read(crate::chipset::cia::REG_SDR), 0xFD);

    // A zero-width CRA double-write (SPMODE set then cleared with no
    // emulated time between) is not a timed pulse and is ignored.
    let cra = (REG_CRA as u64) << 8;
    let _ = bus.cia_a_write(cra, 1, 0x40);
    let _ = bus.cia_a_write(cra, 1, 0x00);
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    assert_eq!(bus.cia_a.read(crate::chipset::cia::REG_SDR), 0xFD);

    // A brief but real KDAT pulse releases the next byte.
    keyboard_handshake(&mut bus);
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    assert_eq!(bus.cia_a.read(crate::chipset::cia::REG_SDR), 0xFB);
}

#[test]
fn keyboard_burst_requires_a_handshake_between_each_byte() {
    let mut bus = empty_bus();
    complete_keyboard_power_up(&mut bus);
    bus.enqueue_key_event(0x01, true);
    bus.enqueue_key_event(0x02, true);
    bus.enqueue_key_event(0x03, true);

    for expected in [0xFDu8, 0xFB, 0xF9] {
        bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
        assert_eq!(bus.cia_a.read(crate::chipset::cia::REG_SDR), expected);
        keyboard_handshake(&mut bus);
    }
}

#[test]
fn keyboard_event_deadline_caps_idle_fast_forward_while_active() {
    let mut bus = empty_bus();
    // During power-up the MCU always has a deadline.
    assert!(bus.next_keyboard_event_cck().is_some());
    complete_keyboard_power_up(&mut bus);
    assert_eq!(bus.next_keyboard_event_cck(), None);
    bus.enqueue_key_event(0x01, true);
    assert_eq!(bus.next_keyboard_event_cck(), Some(1));
    bus.advance_devices(400);
    // Mid-transmission: the next KCLK edge bounds the fast-forward.
    let deadline = bus.next_keyboard_event_cck().expect("edge deadline");
    assert!(deadline <= 71, "deadline {deadline} cck");
    // After the byte, the resync timeout still provides a deadline.
    bus.advance_devices(2 * KEYBOARD_BYTE_CCK);
    assert!(bus.next_keyboard_event_cck().is_some());
}

// ------------------------------------------------------------------
// Custom-register cross-check (HRM Appendix A/B drift guard).
//
// These tests are the machine-checked replacement for the
// hand-maintained custom-register audit prose: they enumerate the
// $DFFxxx map as a single source of truth and assert the bus's
// read/latch/write dispatch matches it. A register that is added,
// removed, or mis-classified fails here -- not silently in a demo.
// When a previously-unmodeled register is implemented, the matching
// table below must be updated, which is exactly the conscious audit
// step we want to force.
// ------------------------------------------------------------------

/// Every CPU-readable custom register (the `read_custom_word` arms),
/// HRM Appendix A read column. Everything else returns the undriven
/// custom-bus fallback. The 4-channel audio block ($0A0-$0DE) is
/// dispatched to Paula as well but is handled separately below because
/// HRM marks those write-only and Copperline returns the latch as an
/// approximation.
const CPU_READABLE_CUSTOM_REGS: &[(u16, &str)] = &[
    (0x002, "DMACONR"),
    (0x004, "VPOSR"),
    (0x006, "VHPOSR"),
    (0x008, "DSKDATR"),
    (0x00A, "JOY0DAT"),
    (0x00C, "JOY1DAT"),
    (0x00E, "CLXDAT"),
    (0x010, "ADKCONR"),
    (0x012, "POT0DAT"),
    (0x014, "POT1DAT"),
    (0x016, "POTGOR"),
    (0x018, "SERDATR"),
    (0x01A, "DSKBYTR"),
    (0x01C, "INTENAR"),
    (0x01E, "INTREQR"),
    // DENISEID: ECS drives 0xFFFC; OCS floats the undriven bus high to 0xFFFF.
    // Either way it reads a fixed non-zero value, so it is a readable register.
    (0x07C, "DENISEID"),
];

fn is_readable_custom_off(off: u16) -> bool {
    CPU_READABLE_CUSTOM_REGS.iter().any(|&(o, _)| o == off)
        // Paula audio block reads back its latches in this model.
        || (0x0A0..=0x0DE).contains(&off)
}

#[test]
fn custom_register_read_map_matches_dispatch() {
    // Drive distinctive state through the write side and read it back
    // through the read side, pinning both halves of the dispatch for a
    // representative readable register from each chip.
    let mut bus = empty_bus();
    bus.custom_write(0x096, 2, u64::from(0x8000 | DMACON_DMAEN)); // DMACON SET
    assert_ne!(
        bus.custom_read(0x002, 2) & u64::from(DMACON_DMAEN),
        0,
        "DMACONR must reflect a DMACON SET write"
    );
    bus.custom_write(0x09E, 2, 0x8000 | 0x0100); // ADKCON SET bit 8
    assert_ne!(bus.custom_read(0x010, 2) & 0x0100, 0, "ADKCONR readback");
    bus.custom_write(0x09A, 2, u64::from(0x8000 | INT_BLIT)); // INTENA SET
    assert_ne!(
        bus.custom_read(0x01C, 2) & u64::from(INT_BLIT),
        0,
        "INTENAR readback"
    );
    bus.custom_write(0x09C, 2, u64::from(0x8000 | INT_BLIT)); // INTREQ SET
    assert_ne!(
        bus.custom_read(0x01E, 2) & u64::from(INT_BLIT),
        0,
        "INTREQR readback"
    );

    // On an idle OCS bus only BLTDDAT retains the previous CPU word.
    let mut fresh = empty_bus();
    fresh.data_bus = 0x1234;
    let mut off = 0x000u16;
    while off <= 0x1FE {
        if !is_readable_custom_off(off) {
            assert_eq!(
                fresh.custom_read(u64::from(off), 2),
                if off == 0 { 0x1234 } else { 0xFFFF },
                "write-only/unmodeled custom register {off:#05X} must read as the bus fallback"
            );
        }
        off += 2;
    }
}

/// ECS-only registers whose debugger latch view (and dispatch) appears
/// only on ECS Agnus/Denise. The bus gates these on the configured
/// revision; this list is the single place that fact is asserted.
const ECS_ONLY_LATCHED_REGS: &[(u16, &str)] = &[
    (0x05A, "BLTCON0L"),
    (0x05C, "BLTSIZV"),
    (0x078, "SPRHDAT"),
    (0x1C0, "HTOTAL"),
    (0x1C2, "HSSTOP"),
    (0x1C4, "HBSTRT"),
    (0x1C6, "HBSTOP"),
    (0x1C8, "VTOTAL"),
    (0x1CA, "VSSTOP"),
    (0x1CC, "VBSTRT"),
    (0x1CE, "VBSTOP"),
    (0x1DC, "BEAMCON0"),
    (0x1DE, "HSSTRT"),
    (0x1E0, "VSSTRT"),
    (0x1E2, "HCENTER"),
    (0x1E4, "DIWHIGH"),
];

#[test]
fn custom_register_ecs_latches_follow_agnus_revision() {
    // OCS: the ECS-only latches must report "unmodeled" so the debugger
    // does not invent state for registers the chipset does not have.
    let ocs = empty_bus();
    for &(off, name) in ECS_ONLY_LATCHED_REGS {
        assert!(
            ocs.custom_reg_latch(off).is_none(),
            "{name} ({off:#05X}) must not latch on OCS"
        );
    }

    // ECS: the same registers gain a debugger latch view.
    let mut ecs = empty_bus();
    ecs.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    for &(off, name) in ECS_ONLY_LATCHED_REGS {
        assert!(
            ecs.custom_reg_latch(off).is_some(),
            "{name} ({off:#05X}) must latch on ECS"
        );
    }

    // Revision-independent anchors: a few always-latched registers and a
    // few never-latched offsets, so a wholesale latch-map change is
    // caught regardless of revision.
    for bus in [&ocs, &ecs] {
        // COPCON, BLTCON0, BPLCON0, BPL1PTH, BPL1DAT, SPR0PTH, SPR0POS,
        // COLOR00 -- a spread across the latched register groups.
        for off in [0x02E, 0x040, 0x100, 0x0E0, 0x110, 0x120, 0x140, 0x180] {
            assert!(
                bus.custom_reg_latch(off).is_some(),
                "always-latched register {off:#05X}"
            );
        }
        // DMACONR (read-only), COPJMP1 and DMACON (strobes): no latch.
        for off in [0x002, 0x088, 0x096] {
            assert!(
                bus.custom_reg_latch(off).is_none(),
                "read-only/strobe register {off:#05X} must not latch"
            );
        }
    }
}

#[test]
fn ecs_scan_registers_latch_only_on_ecs_agnus() {
    // ECS: each programmable sync/blank latch (and the UHRES SPRHDAT)
    // stores the written value, masked to its register width. OCS ignores
    // the write. No scan-rate geometry is derived from them yet.
    let mut ecs = empty_bus();
    ecs.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    ecs.custom_write(0x1DE, 2, 0x1234); // HSSTRT (9-bit)
    ecs.custom_write(0x1C2, 2, 0x1235); // HSSTOP
    ecs.custom_write(0x1C4, 2, 0x1236); // HBSTRT
    ecs.custom_write(0x1C6, 2, 0x1237); // HBSTOP
    ecs.custom_write(0x1E2, 2, 0x1238); // HCENTER
    ecs.custom_write(0x1C8, 2, 0x1244); // VTOTAL (11-bit)
    ecs.custom_write(0x1E0, 2, 0x1245); // VSSTRT
    ecs.custom_write(0x1CA, 2, 0x1246); // VSSTOP
    ecs.custom_write(0x1CC, 2, 0x1247); // VBSTRT
    ecs.custom_write(0x1CE, 2, 0x1248); // VBSTOP
    ecs.custom_write(0x078, 2, 0x1249); // SPRHDAT (raw u16)

    assert_eq!(ecs.agnus.hsstrt(), 0x1234 & 0x01FF);
    assert_eq!(ecs.agnus.hsstop(), 0x1235 & 0x01FF);
    assert_eq!(ecs.agnus.hbstrt(), 0x1236 & 0x01FF);
    assert_eq!(ecs.agnus.hbstop(), 0x1237 & 0x01FF);
    assert_eq!(ecs.agnus.hcenter(), 0x1238 & 0x01FF);
    assert_eq!(ecs.agnus.vtotal(), 0x1244 & 0x07FF);
    assert_eq!(ecs.agnus.vsstrt(), 0x1245 & 0x07FF);
    assert_eq!(ecs.agnus.vsstop(), 0x1246 & 0x07FF);
    assert_eq!(ecs.agnus.vbstrt(), 0x1247 & 0x07FF);
    assert_eq!(ecs.agnus.vbstop(), 0x1248 & 0x07FF);
    assert_eq!(ecs.agnus.sprhdat(), 0x1249);

    // OCS Agnus has none of these; writes are dropped and the fields stay
    // at their reset 0.
    let mut ocs = empty_bus();
    for off in [
        0x1DEu64, 0x1C2, 0x1C4, 0x1C6, 0x1E2, 0x1C8, 0x1E0, 0x1CA, 0x1CC, 0x1CE, 0x078,
    ] {
        ocs.custom_write(off, 2, 0x1FFF);
    }
    assert_eq!(ocs.agnus.hsstrt(), 0);
    assert_eq!(ocs.agnus.hcenter(), 0);
    assert_eq!(ocs.agnus.vtotal(), 0);
    assert_eq!(ocs.agnus.vbstop(), 0);
    assert_eq!(ocs.agnus.sprhdat(), 0);
}

#[test]
fn deniseid_reads_ecs_denise_id_on_ecs_only() {
    // ECS Denise (8373) drives DENISEID = 0xFFFC; the low byte 0xFC is how
    // software detects ECS. OCS Denise has no such register, so $07C reads the
    // undriven custom bus, which floats high to 0xFFFF (low byte 0xFF != 0xFC,
    // so software correctly detects OCS).
    let mut ecs = empty_bus();
    ecs.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    let id = ecs.custom_read(0x07C, 2) as u16;
    assert_eq!(id, 0xFFFC, "ECS Denise DENISEID");
    assert_eq!(id & 0x00FF, 0x00FC, "ECS detection low byte");

    let mut ocs = empty_bus();
    let ocs_id = ocs.custom_read(0x07C, 2) as u16;
    assert_eq!(ocs_id, 0xFFFF, "OCS Denise $07C floats high");
    assert_ne!(
        ocs_id & 0x00FF,
        0x00FC,
        "OCS low byte is not the ECS marker"
    );
}

/// Plan 1.3: the chip revisions are independent. Late A500s shipped an
/// ECS Agnus with an OCS Denise; software must see the split ids.
#[test]
fn chip_revisions_split_deniseid_from_vposr_id() {
    let mut mixed = empty_bus();
    mixed.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::Ocs);
    assert_eq!(
        mixed.custom_read(0x07C, 2),
        0xFFFF,
        "OCS Denise $07C floats high"
    );
    assert_eq!(
        mixed.custom_read(0x004, 2) & 0x7F00,
        0x2000,
        "ECS Agnus VPOSR id"
    );

    let mut mixed = empty_bus();
    mixed.set_chipset_revisions(AgnusRevision::Ocs, DeniseRevision::Ecs8373);
    assert_eq!(mixed.custom_read(0x07C, 2), 0xFFFC, "ECS Denise id");
    assert_eq!(
        mixed.custom_read(0x004, 2) & 0x7F00,
        0x0000,
        "OCS Agnus VPOSR id"
    );
}

/// AGA identification and register latches, gated on the Alice/Lisa
/// revisions that `Chipset::Aga` selects.
#[test]
fn aga_ids_and_register_latches_gate_on_alice_lisa() {
    let mut aga = empty_bus();
    aga.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    assert_eq!(aga.custom_read(0x004, 2) & 0x7F00, 0x2300, "Alice PAL id");
    assert_eq!(aga.custom_read(0x07C, 2), 0x00F8, "Lisa DENISEID");

    assert!(!aga.custom_write(0x1FC, 2, 0xFFFF));
    assert_eq!(aga.agnus.fmode(), 0xC00F, "FMODE defined bits latch");
    assert!(!aga.custom_write(0x10C, 2, 0x1234));
    assert_eq!(aga.denise.bplcon4, 0x1234);
    assert!(!aga.custom_write(0x10E, 2, 0xFFFF));
    assert_eq!(aga.denise.clxcon2, 0x0FFF);

    // ECS machines ignore the AGA registers entirely.
    let mut ecs = empty_bus();
    ecs.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    assert!(!ecs.custom_write(0x1FC, 2, 0xFFFF));
    assert_eq!(ecs.agnus.fmode(), 0);
    assert!(!ecs.custom_write(0x10C, 2, 0x1234));
    assert_eq!(ecs.denise.bplcon4, 0x0011, "BPLCON4 keeps its reset value");
    assert!(!ecs.custom_write(0x10E, 2, 0x0FFF));
    assert_eq!(ecs.denise.clxcon2, 0);
}

/// Plan 3.2: Lisa routes COLORxx writes through BPLCON3 BANK/LOCT into
/// the 256-entry store; bank 0 with LOCT clear stays OCS-compatible.
#[test]
fn lisa_palette_writes_follow_bplcon3_bank_and_loct() {
    let mut aga = empty_bus();
    aga.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    // ENBPLCN3 so BPLCON3 writes latch.
    assert!(!aga.custom_write(0x100, 2, 0x0001));
    assert!(!aga.custom_write(0x106, 2, 1 << 13)); // BANK = 1
    assert!(!aga.custom_write(0x180, 2, 0x0123)); // COLOR00 -> entry 32
    assert_eq!(aga.denise.palette.rgb24(32), 0x0011_2233);
    assert_eq!(aga.denise.palette[0], 0, "bank 0 untouched");

    // LOCT set: low nibbles only.
    assert!(!aga.custom_write(0x106, 2, (1 << 13) | 0x0200));
    assert!(!aga.custom_write(0x180, 2, 0x0FFF));
    assert_eq!(aga.denise.palette.rgb24(32), 0x001F_2F3F);

    // Bank 0, LOCT clear: classic OCS write, visible in the render view.
    assert!(!aga.custom_write(0x106, 2, 0));
    assert!(!aga.custom_write(0x182, 2, 0x0ABC)); // COLOR01
    assert_eq!(aga.denise.palette[1], 0x0ABC);
}

#[test]
fn live_collision_replay_accepts_lisa_clxcon2_with_ecs_agnus() {
    let mut bus = empty_bus();
    bus.set_chipset_revisions(AgnusRevision::Ecs8372Rev4, DeniseRevision::AgaLisa);
    bus.agnus.vpos = RENDER_VISIBLE_START_VPOS;
    bus.agnus.hpos = 0x34;
    bus.current_frame_render_base = bus.capture_render_snapshot();

    // Require the otherwise-clear plane 7 through Lisa's CLXCON2, then
    // clear that extension through the hardware CLXCON reset side effect.
    // Both writes go through CPU custom-register dispatch so this exercises
    // Lisa-gated capture as well as replay on the mixed chipset pair.
    assert!(!bus.custom_write(0x10E, 2, (1 << 6) | 1));
    bus.advance_chipset(4);
    assert!(!bus.custom_write(0x098, 2, 0));
    assert_eq!(bus.current_frame_collision_control_events.len(), 2);

    bus.ensure_current_collision_control_index();
    let current_control = LiveCollisionControl::from_current(
        bus.agnus.revision(),
        bus.denise.bplcon0,
        bus.denise.bplcon1,
        bus.denise.bplcon3,
        bus.denise.clxcon,
        bus.denise.clxcon2,
        bus.denise.diwstrt,
        bus.denise.diwstop,
        bus.effective_diwhigh(),
        bus.denise.ddfstrt,
        bus.denise.bpldat,
    );
    let replay = LiveCollisionLineReplay::from_index(
        current_control,
        bus.current_frame_render_base,
        bus.current_frame_collision_control_index.as_ref().unwrap(),
        RENDER_VISIBLE_START_VPOS as i32,
    );
    let enable_x =
        super::framebuffer_x_for_collision_beam(bus.current_frame_collision_control_events[0].hpos);
    let reset_x =
        super::framebuffer_x_for_collision_beam(bus.current_frame_collision_control_events[1].hpos);

    let before = replay.control_for_x(enable_x - 1);
    let enabled = replay.control_for_x(enable_x);
    let reset = replay.control_for_x(reset_x);
    assert_eq!(before.clxcon2, 0);
    assert_eq!(enabled.clxcon2, (1 << 6) | 1);
    assert_eq!(reset.clxcon2, 0);
    assert!(live_playfield_collision_pixel(0, 0, before.clxcon2, false).pf1_match);
    assert!(
        !live_playfield_collision_pixel(0, 0, enabled.clxcon2, false).pf1_match,
        "the replayed plane-7 requirement gates the collision match"
    );
    assert!(live_playfield_collision_pixel(0, 0, reset.clxcon2, false).pf1_match);
}

#[test]
fn hhposr_reads_hhposw_latch_on_ecs_agnus_only() {
    let mut ocs = empty_bus();
    assert!(!ocs.custom_write(0x1D8, 2, 0x0155));
    assert_eq!(ocs.custom_read(0x1DA, 2), 0xFFFF, "no HHPOSR on OCS");

    let mut ecs = empty_bus();
    ecs.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
    assert!(!ecs.custom_write(0x1D8, 2, 0x0155));
    assert_eq!(ecs.custom_read(0x1DA, 2), 0x0155);
}

fn pcmcia_test_image(sectors: usize) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let image = std::env::temp_dir().join(format!(
        "copperline-bus-pcmcia-{}-{}.hdf",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&image, vec![0u8; 512 * sectors]).unwrap();
    image
}

/// A CF card in the slot: the CIS reads from attribute memory at even
/// addresses, the power-on memory-mapped layout puts the task file at the
/// start of common memory, a Configuration Option Register write moves it
/// to the I/O windows (with the odd-byte window reaching the odd
/// registers), and the reset register drops the configuration again.
#[test]
fn pcmcia_cf_card_maps_the_ata_task_file_by_configuration() {
    use crate::ata::{ST_DRDY, ST_DRQ, ST_DSC};
    use crate::gayle::Gayle;
    use crate::pcmcia::{CfCard, PcmciaCard, PIN_CCDET, PIN_WR};

    let image = pcmcia_test_image(64);
    let mut bus = empty_bus();
    // No slot yet: the window is unmapped.
    assert_eq!(bus.pcmcia_read(0x00A0_0000, 1), None);
    bus.attach_gayle(Gayle::new(0xD1));
    // Empty socket: the reset register answers, nothing else does.
    assert_eq!(bus.pcmcia_read(0x00A0_0000, 1), None);
    assert_eq!(bus.pcmcia_read(0x0060_0000, 2), None);
    assert!(bus.pcmcia_write(0x00A4_0000, 1, 0));

    bus.pcmcia_insert(PcmciaCard::cf(CfCard::open(&image).unwrap()));
    let g = bus.gayle.as_ref().unwrap();
    assert_eq!(g.card_pins() & (PIN_CCDET | PIN_WR), PIN_CCDET | PIN_WR);

    // Attribute memory: CISTPL_DEVICE at $A00000, one CIS byte per even
    // address, odd bytes mirroring; a word read pairs them.
    assert_eq!(bus.pcmcia_read(0x00A0_0000, 1), Some(0x01));
    assert_eq!(bus.pcmcia_read(0x00A0_0002, 1), Some(0x04));
    assert_eq!(bus.pcmcia_read(0x00A0_0001, 1), Some(0x01));
    assert_eq!(bus.pcmcia_read(0x00A0_0000, 2), Some(0x0101));
    assert_eq!(bus.pcmcia_read(0x00A0_0000, 4), Some(0x0101_0404));
    // COR reads zero at power-on: memory-mapped configuration.
    assert_eq!(bus.pcmcia_read(0x00A0_0200, 1), Some(0));

    // Memory-mapped: status at common +7, alternate status at +$E; the
    // I/O windows do not answer.
    assert_eq!(
        bus.pcmcia_read(0x0060_0007, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );
    assert_eq!(
        bus.pcmcia_read(0x0060_000E, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );
    assert_eq!(bus.pcmcia_read(0x00A2_0007, 1), None);
    // The block repeats every 2 KiB (A10-A0 decode).
    assert_eq!(
        bus.pcmcia_read(0x0060_0807, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );
    // IDENTIFY through the memory-mapped block: drive/head at +6,
    // command at +7, data words through the $400 window.
    bus.pcmcia_write(0x0060_0006, 1, 0xA0);
    bus.pcmcia_write(0x0060_0007, 1, 0xEC);
    assert_eq!(
        bus.pcmcia_read(0x0060_000E, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC | ST_DRQ)
    );
    let word0 = bus.pcmcia_read(0x0060_0400, 2).unwrap() as u16;
    assert_eq!(word0.swap_bytes(), 0x045A, "IDENTIFY word 0, lane-swapped");
    for _ in 1..256 {
        bus.pcmcia_read(0x0060_0400, 2);
    }
    assert_eq!(
        bus.pcmcia_read(0x0060_0007, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );

    // Configure contiguous I/O (index 1) through the COR at attribute $200.
    bus.pcmcia_write(0x00A0_0200, 1, 0x01);
    assert_eq!(bus.pcmcia_read(0x00A0_0200, 1), Some(0x01));
    assert_eq!(
        bus.pcmcia_read(0x0060_0007, 1),
        Some(0),
        "registers left common memory"
    );
    assert_eq!(
        bus.pcmcia_read(0x00A2_0007, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );
    // The odd-byte window: $A30006 is I/O register 7 (status).
    assert_eq!(
        bus.pcmcia_read(0x00A3_0006, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );
    // A word read of registers 6/7 lands drive/head high, status low.
    assert_eq!(
        bus.pcmcia_read(0x00A2_0006, 2).map(|v| v as u16),
        Some(0xA000 | u16::from(ST_DRDY | ST_DSC))
    );
    // Read a sector through the I/O data port and check the interrupt
    // reaches Gayle's busy/IRQ pin as a level, on INT2 by default.
    bus.gayle.as_mut().unwrap().write(0x00DA_A000, 1, 0xEC);
    bus.gayle.as_mut().unwrap().write(0x00DA_9000, 1, 0);
    bus.pcmcia_write(0x00A2_0006, 1, 0x40); // LBA, drive 0
    bus.pcmcia_write(0x00A2_0003, 1, 0);
    bus.pcmcia_write(0x00A2_0004, 1, 0);
    bus.pcmcia_write(0x00A2_0005, 1, 0);
    bus.pcmcia_write(0x00A2_0002, 1, 1);
    bus.pcmcia_write(0x00A2_0007, 1, 0x20); // READ SECTORS
    assert!(bus.gayle.as_ref().unwrap().int2_line(), "IREQ# on INT2");
    bus.advance_devices(4);
    assert_ne!(bus.paula.intreq & INT_PORTS, 0);
    for _ in 0..256 {
        bus.pcmcia_read(0x00A2_0000, 2);
    }
    // The status read dropped INTRQ; acknowledging at Gayle clears the line.
    bus.pcmcia_read(0x00A2_0007, 1);
    bus.gayle.as_mut().unwrap().write(0x00DA_9000, 1, 0);
    assert!(!bus.gayle.as_ref().unwrap().int2_line());

    // PC-style primary I/O (index 2): $1F7 and $3F6.
    bus.pcmcia_write(0x00A0_0200, 1, 0x02);
    assert_eq!(bus.pcmcia_read(0x00A2_0007, 1), Some(0));
    assert_eq!(
        bus.pcmcia_read(0x00A2_01F7, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );
    assert_eq!(
        bus.pcmcia_read(0x00A2_03F6, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );
    // Card reset: a write to $A40000 drops the COR back to memory mode.
    assert!(bus.pcmcia_write(0x00A4_0000, 1, 0));
    assert_eq!(bus.pcmcia_read(0x00A0_0200, 1), Some(0));
    assert_eq!(
        bus.pcmcia_read(0x0060_0007, 1).map(|v| v as u8),
        Some(ST_DRDY | ST_DSC)
    );
    assert_eq!(bus.pcmcia_read(0x00A4_0000, 1), Some(0), "reset release");

    // Ejecting latches the detect change on INT6 and empties the window.
    bus.gayle.as_mut().unwrap().write(0x00DA_9000, 1, 0);
    assert!(bus.pcmcia_eject().is_some());
    assert!(bus.gayle.as_ref().unwrap().int6_line());
    bus.advance_devices(4);
    assert_ne!(bus.paula.intreq & INT_EXTER, 0);
    assert_eq!(bus.pcmcia_read(0x00A0_0000, 1), None);
    std::fs::remove_file(image).ok();
}

/// An SRAM card: its CIS in attribute memory, its RAM through the common
/// window (reads past its size undecoded), the write-protect switch on
/// the WR pin, and the slot going dark when fast RAM shadows it.
#[test]
fn pcmcia_sram_card_common_memory_and_fast_ram_shadowing() {
    use crate::gayle::Gayle;
    use crate::pcmcia::{PcmciaCard, SramCard, PIN_CCDET, PIN_WR};

    let mut bus = empty_bus();
    bus.attach_gayle(Gayle::new(0xD0));
    bus.pcmcia_insert(PcmciaCard::Sram(
        SramCard::new(512 * 1024, None, false).unwrap(),
    ));
    // CISTPL_DEVICE: SRAM, 100 ns; 512 KiB is one 512 KiB unit (code 5).
    assert_eq!(bus.pcmcia_read(0x00A0_0004, 1), Some(0x64));
    assert_eq!(bus.pcmcia_read(0x00A0_0006, 1), Some(0x05));
    assert!(bus.pcmcia_write(0x0060_1000, 2, 0xCAFE));
    assert!(bus.pcmcia_write(0x0060_1002, 4, 0x1234_5678));
    assert_eq!(bus.pcmcia_read(0x0060_1000, 4), Some(0xCAFE_1234));
    assert_eq!(bus.pcmcia_read(0x0060_1004, 2), Some(0x5678));
    assert_eq!(bus.pcmcia_read(0x0060_1001, 1), Some(0xFE));
    assert_eq!(bus.pcmcia_read(0x0068_0000, 2), Some(0), "past the card");
    // An I/O cycle to a memory card floats.
    assert_eq!(bus.pcmcia_read(0x00A2_0000, 2), None);
    let g = bus.gayle.as_ref().unwrap();
    assert_eq!(g.card_pins() & (PIN_CCDET | PIN_WR), PIN_CCDET | PIN_WR);

    // Guest-disabled slot ($DA8000 DIS): the window goes away, the card
    // stays in the socket, and re-enabling brings it back untouched.
    bus.gayle.as_mut().unwrap().write(0x00DA_8000, 1, 0x01);
    assert_eq!(bus.pcmcia_read(0x0060_1000, 2), None);
    bus.gayle.as_mut().unwrap().write(0x00DA_8000, 1, 0x00);
    assert_eq!(bus.pcmcia_read(0x0060_1000, 2), Some(0xCAFE));

    // The fast-RAM rule: with the slot shadowed nothing decodes and Gayle
    // reports an empty socket.
    bus.gayle.as_mut().unwrap().set_slot_shadowed(true);
    assert_eq!(bus.pcmcia_read(0x0060_1000, 2), None);
    assert_eq!(bus.pcmcia_read(0x00A0_0000, 1), None);
    assert_eq!(
        bus.gayle.as_mut().unwrap().read(0x00DA_8000, 1) as u8 & PIN_CCDET,
        0
    );
    assert!(bus.pcmcia_card().is_some(), "the card is still inserted");
}

#[test]
fn gayle_int2_level_keeps_setting_paula_ports_intreq() {
    use crate::gayle::{Gayle, IdeDrive};

    let image =
        std::env::temp_dir().join(format!("copperline-bus-gayle-{}.hdf", std::process::id()));
    std::fs::write(&image, vec![0u8; 512 * 16]).unwrap();

    let mut bus = empty_bus();
    let mut gayle = Gayle::new(0xD0);
    gayle.attach_drive(
        0,
        IdeDrive::open(&image, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
    );
    bus.attach_gayle(gayle);

    // Enable the IDE interrupt at $DAA000 and issue a READ SECTORS via
    // the memory-mapped interface.
    let g = bus.gayle.as_mut().unwrap();
    g.write(0x00DA_A000, 1, 0x80); // INTENA.IDE
    g.write(0x00DA_2018, 1, 0x40); // LBA, drive 0
    g.write(0x00DA_200C, 1, 0); // LBA 0
    g.write(0x00DA_2010, 1, 0);
    g.write(0x00DA_2014, 1, 0);
    g.write(0x00DA_2008, 1, 1); // one sector
    g.write(0x00DA_201C, 1, 0x20); // READ SECTORS
    assert!(bus.gayle.as_ref().unwrap().int2_line());

    // The timed-device tick re-latches INTREQ.PORTS while the line holds.
    bus.advance_devices(4);
    assert_ne!(bus.paula.intreq & INT_PORTS, 0);
    bus.paula.intreq &= !INT_PORTS;
    bus.advance_devices(4);
    assert_ne!(
        bus.paula.intreq & INT_PORTS,
        0,
        "level interrupt re-latches after a clear"
    );

    // Acknowledging at Gayle (write-to-clear) drops the line.
    let g = bus.gayle.as_mut().unwrap();
    g.write(0x00DA_9000, 1, 0x7F);
    assert!(!bus.gayle.as_ref().unwrap().int2_line());
    bus.paula.intreq &= !INT_PORTS;
    bus.advance_devices(4);
    assert_eq!(bus.paula.intreq & INT_PORTS, 0);
    std::fs::remove_file(image).ok();
}

#[test]
fn bplcon0_lpen_enables_light_pen_latch_via_bus() {
    let mut bus = empty_bus();
    assert!(!bus.custom_write(0x100, 2, 0x0008));
    bus.advance_chipset(5 * 227 + 0x40);
    bus.light_pen_pulse();
    bus.advance_chipset(20);
    assert_eq!(bus.custom_read(0x006, 2), (5 << 8) | 0x40);
}

#[test]
fn custom_register_space_sweep_is_panic_free_and_unused_offsets_inert() {
    // Sweeping every register with byte/word/long reads and writes on
    // both revisions must never panic.
    for ecs in [false, true] {
        let mut bus = empty_bus();
        if ecs {
            bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
        }
        let mut off = 0x000u16;
        while off <= 0x1FE {
            let addr = u64::from(off);
            bus.custom_write(addr, 2, 0xFFFF);
            bus.custom_write(addr, 1, 0xAA);
            bus.custom_write(addr | 1, 1, 0x55);
            bus.custom_write(addr, 4, 0x1234_5678);
            let _ = bus.custom_read(addr, 1);
            let _ = bus.custom_read(addr, 2);
            let _ = bus.custom_read(addr, 4);
            off += 2;
        }
    }

    // Offsets with no modelled register stay inert: a write leaves no
    // readable state behind. Catches a reserved offset accidentally
    // gaining a read arm or a stored latch.
    let mut bus = empty_bus();
    for off in [0x1F0u16, 0x1F2, 0x1F4, 0x1F6, 0x1F8, 0x1FA, 0x1FC, 0x1FE] {
        assert!(bus.custom_reg_latch(off).is_none());
        bus.custom_write(u64::from(off), 2, 0x1234);
        assert_eq!(
            bus.custom_read(u64::from(off), 2),
            0xFFFF,
            "unused custom offset {off:#05X} must stay inert"
        );
    }
}

#[test]
fn render_input_refill_from_bus_matches_fresh_snapshot() {
    // Snapshot one frame state into a RenderInput, then mutate the machine
    // into a visibly different frame and refill the same RenderInput from
    // it. The recycled snapshot must render pixel-identically to a freshly
    // allocated one: refill_from_bus only reuses buffers, never state.
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0037);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    let mut recycled = bitplane::RenderInput::from_bus(&bus);

    // Second frame: a copper palette event plus a captured bitplane row so
    // the refill has to replace event lists, captured rows, and chip RAM.
    bus.denise.palette.write_ocs(1, 0x0F00);
    bus.current_frame_render_base = bus.capture_render_snapshot();
    run_copper_moves_at(
        &mut bus,
        0x0100,
        RENDER_VISIBLE_START_VPOS,
        RENDER_COPPER_WAIT_HPOS_FB0 + 30,
        &[(0x0182, 0x00F0)],
    );
    let words_per_row = bitplane_words_per_row(
        bus.agnus.revision(),
        bus.denise.bplcon0,
        bus.agnus.fmode(),
        bus.denise.ddfstrt,
        bus.denise.ddfstop,
        bus.harddis_active(),
    );
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            Vec::new(),
            Vec::new(),
        ],
    });

    let fresh = bitplane::RenderInput::from_bus(&bus);
    recycled.refill_from_bus(&bus);

    let mut fb_fresh = vec![0u32; FB_PIXELS];
    let mut fb_recycled = vec![0u32; FB_PIXELS];
    bitplane::render_from_input(&fresh, &mut fb_fresh);
    bitplane::render_from_input(&recycled, &mut fb_recycled);
    assert!(
        fb_fresh == fb_recycled,
        "recycled RenderInput must render identically to a fresh snapshot"
    );
    assert!(
        fb_fresh.iter().any(|&px| px != fb_fresh[0]),
        "frame must contain non-uniform pixels for the comparison to mean anything"
    );
}

#[test]
fn line_without_captured_fetch_paints_no_playfield() {
    // Agnus arms a line's fetch run at the DDFSTRT comparator match; a
    // BPLCON0 raised mid-line only after that point starts no run until the
    // next line. The DMA capture records which lines ran, so a line with no
    // captured fetch fetched nothing and the renderer must not synthesize a
    // picture for it from the register-derived window (regression: the
    // Rampage bottom-scroller band entry painted a phantom, word-skewed
    // copy of the first bitmap row one line above the real first fetch row).
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2FC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x00D0;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(1, 0x0FFF);
    bus.denise.bplpt[0] = 0x0100;
    let words_per_row = bitplane_words_per_row(
        bus.agnus.revision(),
        bus.denise.bplcon0,
        bus.agnus.fmode(),
        bus.denise.ddfstrt,
        bus.denise.ddfstop,
        bus.harddis_active(),
    );
    // Non-zero bitmap behind the pointer so a synthesized re-fetch of the
    // uncaptured line would visibly paint.
    for word in 0..words_per_row {
        write_chip_word(&mut bus, 0x0100 + word * 2, 0xFFFF);
    }
    bus.current_frame_render_base = bus.capture_render_snapshot();
    let captured_row = || {
        Some(CapturedBitplaneRow {
            nplanes: 1,
            words_per_row,
            fetch_origin_cck: None,
            first_bpl1dat: Default::default(),
            planes: std::array::from_fn(|plane| {
                if plane == 0 {
                    vec![0xFFFF; words_per_row]
                } else {
                    vec![0; words_per_row]
                }
            }),
        })
    };

    let lit_rows = |fb: &[u32]| -> Vec<usize> {
        let background = fb[0];
        (0..FB_HEIGHT)
            .filter(|row| {
                fb[row * FB_WIDTH..(row + 1) * FB_WIDTH]
                    .iter()
                    .any(|&px| px != background)
            })
            .collect()
    };

    // Only line 1 recorded a fetch: line 0's sequencer never ran.
    bus.current_frame_bitplane_rows[1] = captured_row();
    let mut fb_skipped = vec![0u32; FB_PIXELS];
    bitplane::render_from_input(&bitplane::RenderInput::from_bus(&bus), &mut fb_skipped);

    // Both lines recorded fetches: shows where line 0's picture would sit.
    bus.current_frame_bitplane_rows[0] = captured_row();
    let mut fb_both = vec![0u32; FB_PIXELS];
    bitplane::render_from_input(&bitplane::RenderInput::from_bus(&bus), &mut fb_both);

    let skipped = lit_rows(&fb_skipped);
    let both = lit_rows(&fb_both);
    assert!(!skipped.is_empty(), "the captured line must paint");
    assert!(
        both.first() < skipped.first(),
        "the two-capture render must start a line above ({both:?} vs {skipped:?})"
    );
    assert!(
        skipped.iter().all(|row| both.contains(row)),
        "the uncaptured line must not add pixels of its own"
    );
}

#[test]
fn beam_trap_fires_at_exact_position_and_one_shot_disarms() {
    let mut bus = empty_bus();
    // From power-on the beam sits at (0, 0). A one-shot trap two lines
    // and a few clocks ahead fires only once the beam crosses it.
    bus.ui_arm_beam_trap_once(2, Some(10));
    assert!(bus.take_ui_beam_hit().is_none());
    bus.advance_devices(COLORCLOCKS_PER_LINE * 2 + 9); // beam just short of (2, 10)
    assert!(bus.take_ui_beam_hit().is_none());
    bus.advance_devices(1);
    assert_eq!(bus.take_ui_beam_hit(), Some((2, 10)));
    // One-shot: disarmed by the hit; a later frame does not re-fire it.
    assert!(bus.ui_beam_traps().is_empty());
    let frame_lines = bus.agnus.current_frame_lines();
    bus.advance_devices(COLORCLOCKS_PER_LINE * (frame_lines + 3));
    assert!(bus.take_ui_beam_hit().is_none());
}

#[test]
fn beam_trap_line_start_persistent_refires_each_frame() {
    let mut bus = empty_bus();
    // hpos None = the first colour clock of the line.
    assert!(bus.ui_toggle_beam_trap(1, None));
    bus.advance_devices(COLORCLOCKS_PER_LINE);
    assert_eq!(bus.take_ui_beam_hit(), Some((1, 0)));
    // Persistent: still armed, and it fires again a frame later.
    assert_eq!(bus.ui_beam_traps().len(), 1);
    let frame_lines = bus.agnus.current_frame_lines();
    bus.advance_devices(COLORCLOCKS_PER_LINE * (frame_lines + 1));
    assert_eq!(bus.take_ui_beam_hit(), Some((1, 0)));
    // Toggling the same position removes it.
    assert!(!bus.ui_toggle_beam_trap(1, None));
    assert!(bus.ui_beam_traps().is_empty());
}

#[test]
fn beam_trap_beyond_scan_does_not_fire_at_frame_wrap() {
    let mut bus = empty_bus();
    let frame_lines = bus.agnus.current_frame_lines();
    // A trap on a line the scan never reaches must not fire spuriously
    // when the beam order wraps at the end of the frame.
    assert!(bus.ui_toggle_beam_trap((frame_lines + 10).min(u32::from(u16::MAX)) as u16, None));
    bus.advance_devices(COLORCLOCKS_PER_LINE * (frame_lines + 5));
    assert!(bus.take_ui_beam_hit().is_none());
}

#[test]
fn beam_trap_hit_survives_beam_only_advance_without_cpu() {
    // The check lives on the beam advance itself, so a hit lands even
    // when no CPU instruction retires (the CPU sitting in STOP while
    // the chipset free-runs).
    let mut bus = empty_bus();
    bus.ui_arm_beam_trap_once(0, Some(100));
    bus.advance_devices(COLORCLOCKS_PER_LINE * 3);
    assert_eq!(bus.take_ui_beam_hit(), Some((0, 100)));
}

#[test]
fn copper_breakpoint_fires_when_the_list_reaches_the_address() {
    let mut bus = empty_bus();
    let cop1 = 0x0100usize;
    // Two MOVEs then end-of-list; break on the second MOVE's address.
    write_chip_word(&mut bus, cop1, 0x0180);
    write_chip_word(&mut bus, cop1 + 2, 0x0111);
    write_chip_word(&mut bus, cop1 + 4, 0x0182);
    write_chip_word(&mut bus, cop1 + 6, 0x0222);
    write_chip_word(&mut bus, cop1 + 8, 0xFFFF);
    write_chip_word(&mut bus, cop1 + 10, 0xFFFE);
    assert!(bus.ui_toggle_copper_break(cop1 as u32 + 4));

    bus.agnus.dmacon |= DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);
    // Nothing fires before the Copper completes the first MOVE.
    assert!(bus.take_ui_copper_hit().is_none());
    bus.advance_chipset(12);
    let (pc, _vpos, _hpos) = bus.take_ui_copper_hit().expect("copper breakpoint hit");
    assert_eq!(pc, cop1 as u32 + 4);
    // Both MOVEs still executed (the breakpoint does not stall the
    // chipset itself; the CPU machine is what pauses).
    assert!(bus.take_ui_copper_hit().is_none());
}

#[test]
fn copper_breakpoint_does_not_refire_while_the_pc_rests_there() {
    let mut bus = empty_bus();
    let cop1 = 0x0200usize;
    // A WAIT that parks the Copper, then a MOVE at the breakpointed
    // address: the PC arrives once and rests during the wait.
    write_copper_wait_then_move(&mut bus, cop1, 0x8001, 0xFFFE, 0x0180, 0x0FFF);
    assert!(bus.ui_toggle_copper_break(cop1 as u32 + 4));

    bus.agnus.dmacon |= DMACON_DMAEN | DMACON_COPEN;
    bus.agnus.hpos = 0x20;
    bus.copper.jump(cop1 as u32);
    bus.advance_chipset(12);
    // The WAIT retired: the PC arrived at the MOVE's address and fired.
    assert!(bus.take_ui_copper_hit().is_some());
    // Many more colour clocks of waiting must not re-fire it.
    bus.advance_chipset(40);
    assert!(bus.take_ui_copper_hit().is_none());
}

#[test]
fn debug_plane_mask_hides_pixels_but_not_collisions() {
    // A one-plane display with a solid row: masking plane 1 must blank
    // the playfield pixels while leaving the collision result untouched
    // (layer isolation is an output-only filter).
    let mut bus = empty_bus();
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x2C81;
    bus.denise.diwstop = 0x2DC1;
    bus.denise.ddfstrt = 0x0038;
    bus.denise.ddfstop = 0x0038;
    bus.denise.bplcon0 = 0x1000;
    bus.denise.palette.write_ocs(0, 0x0007);
    bus.denise.palette.write_ocs(1, 0x0F00);
    // Odd-plane collisions include plane 1 so the clxdat comparison is
    // sensitive to the sample index staying unmasked.
    bus.denise.clxcon = 0x1040;
    let words_per_row = bitplane_words_per_row(
        bus.agnus.revision(),
        bus.denise.bplcon0,
        bus.agnus.fmode(),
        bus.denise.ddfstrt,
        bus.denise.ddfstop,
        bus.harddis_active(),
    );
    bus.current_frame_bitplane_rows[0] = Some(CapturedBitplaneRow {
        nplanes: 1,
        words_per_row,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0xFFFF; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            vec![0; words_per_row],
            Vec::new(),
            Vec::new(),
        ],
    });
    bus.current_frame_render_base = bus.capture_render_snapshot();

    let full = bitplane::RenderInput::from_bus(&bus).with_debug_masks(0xFF, 0xFF);
    let masked = bitplane::RenderInput::from_bus(&bus).with_debug_masks(0xFE, 0xFF);

    let mut fb_full = vec![0u32; FB_PIXELS];
    let mut fb_masked = vec![0u32; FB_PIXELS];
    let result_full = bitplane::render_from_input(&full, &mut fb_full);
    let result_masked = bitplane::render_from_input(&masked, &mut fb_masked);

    assert!(
        fb_full.iter().any(|&px| px != fb_full[0]),
        "the unmasked frame must show the plane"
    );
    assert_ne!(
        fb_full, fb_masked,
        "masking the only plane must change the picture"
    );
    assert_eq!(
        result_full.clxdat, result_masked.clxdat,
        "layer isolation must never change the collision result"
    );
    // The plane's colour (COLOR01 = $F00, bright red in framebuffer RGBA)
    // is present unmasked and fully gone when the plane is hidden.
    let red = 0xFF00_00FF_u32;
    assert!(
        fb_full.contains(&red),
        "the unmasked frame must contain the plane colour"
    );
    assert!(
        !fb_masked.contains(&red),
        "a masked plane's colour must not reach the framebuffer"
    );
}

/// OCS/ECS BPLCON1 scroll nibbles count lo-res pixels, so a hi-res
/// playfield shifts two hi-res samples per scroll step (Denise reloads the
/// shifter when the low 3 nibble bits match the pixel counter; the vAmiga
/// event model encodes the same grid as scrollOdd cck phase plus a
/// 2-hires-pixel LSB offset). With the scroll halved, the whole picture
/// sat one colour clock left of hardware. Regression example: Kickstart
/// 2.05's insert-disk screen (hi-res, DDFSTRT $40, DIWSTRT hstart $95,
/// BPLCON1 $44, BPL1MOD -6) clipped the first text column at the window's
/// left edge and leaked the negative-modulo overlap words - the NEXT
/// row's first characters - into the last pixels before the right edge.
#[test]
fn ecs_hires_bplcon1_scroll_counts_lores_pixels_on_late_ddf_row() {
    let mut bus = empty_bus();
    bus.set_agnus_revision(AgnusRevision::Ecs8375);
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
    bus.denise.diwstrt = 0x6395;
    bus.denise.diwstop = 0xF4AD;
    bus.denise.ddfstrt = 0x0040;
    bus.denise.ddfstop = 0x00D0;
    bus.denise.bplcon0 = 0x9200;
    bus.denise.bplcon1 = 0x0044;
    // Re-fetch the identical 38-word row on every line, mirroring the boot
    // screen's negative-modulo overlap in the simplest form.
    bus.denise.bpl1mod = -76;
    bus.denise.palette.write_ocs(1, 0x0FFF);
    // Comb bitmap: a marker at the start of every fetched word, with the
    // second and third words width-coded so the placement is unambiguous.
    for w in 0..38 {
        let val = match w {
            1 => 0xC000,
            2 => 0xE000,
            _ => 0x8000,
        };
        write_chip_word(&mut bus, 0x1000 + w * 2, val);
    }
    bus.denise.bplpt[0] = 0x1000;
    bus.display_dma_bplpt[0] = 0x1000;
    bus.current_frame_render_base = bus.capture_render_snapshot();

    bus.agnus.vpos = 0x63;
    bus.agnus.hpos = 0;
    for _ in 0..2 * COLORCLOCKS_PER_LINE {
        bus.advance_chipset(1);
    }

    let mut fb = vec![0; FB_PIXELS];
    bitplane::render(&mut bus, &mut fb);
    let white = rgb12_to_rgba8(0x0FFF);
    // The window spans fb x [102, 662). DDFSTRT $40 places the row's first
    // sample 4 colour clocks (16 hi-res px) right of the standard $3C
    // picture, and the scroll delays it another 8 hi-res px (4 lo-res px),
    // so sample 0 sits at fb x 86 and the window edge shows fetch x 16.
    let row = (0x63 + 1 - 0x2C) * FB_WIDTH;
    // Word 1's two-pixel marker (fetch x 16, 17) is flush at the window
    // edge: the first character column is fully visible.
    assert_eq!(fb[row + 102], white, "fetch x 16 at the window edge");
    assert_eq!(fb[row + 103], white, "fetch x 17 beside it");
    assert_ne!(fb[row + 104], white, "marker is exactly two px wide");
    // Word 2's three-pixel marker confirms the origin (86 + 32 = 118).
    for x in 118..=120 {
        assert_eq!(fb[row + x], white, "word 2 marker at x={x}");
    }
    assert_ne!(fb[row + 121], white, "marker is exactly three px wide");
    // The last visible word marker is fetch x 560 at fb x 646. The three
    // overlap words (fetch x 576+) belong past the window's right edge and
    // must not leak inside it: with the hi-res scroll halved they painted
    // at fb x 658+, which showed the next row's first characters.
    assert_eq!(fb[row + 646], white, "fetch x 560 still inside the window");
    for x in 647..662 {
        assert_ne!(
            fb[row + x],
            white,
            "overlap word content leaked inside the window at x={x}"
        );
    }
}

// ---------------------------------------------------------------------------
// Waveform (VCD) capture taps
// ---------------------------------------------------------------------------

fn temp_vcd_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("copperline-wave-{}-{name}.vcd", std::process::id()))
}

fn wave_opts(path: std::path::PathBuf) -> crate::waveform::WaveOptions {
    crate::waveform::WaveOptions::new(path)
}

#[test]
fn waveform_capture_records_beam_and_owner_changes() {
    let mut bus = empty_bus();
    let path = temp_vcd_path("beam-owner");
    let _ = std::fs::remove_file(&path);
    let mut opts = wave_opts(path.clone());
    opts.duration = crate::waveform::WaveDuration::Cck(500);
    bus.wave_arm(opts).unwrap();
    assert_eq!(bus.wave_status().unwrap().state, "capturing");

    // Start a small A->D blit so the blitter's owner slots and pipeline
    // labels land in the trace alongside the idle bus's refresh slots.
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.blitter.bltcon0 = 0x09F0;
    bus.blitter.start_scheduled((4 << 6) | 2, &bus.mem.chip_ram);

    // Refresh slots, beam movement, and line rollovers are sampled even
    // with the CPU quiet. Run well past the 500 cck window so it expires.
    for _ in 0..2000 {
        bus.advance_one_chip_bus_quantum(None);
    }
    let status = bus.wave_status().unwrap();
    assert_eq!(status.state, "done");
    assert!(status.samples > 0, "{status:?}");
    assert!(status.captured_cck >= 490, "{status:?}");

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("$timescale 1 us $end"), "{text}");
    assert!(text.contains("$enddefinitions $end"));
    // All eight signal-group scopes are declared by default.
    for scope in [
        "beam", "bus", "cpu", "copper", "blitter", "regs", "irq", "audio",
    ] {
        assert!(
            text.contains(&format!("$scope module {scope} $end")),
            "missing scope {scope}"
        );
    }
    // The beam moved: many timestamps, and hpos changes between them.
    let stamps = text.lines().filter(|l| l.starts_with('#')).count();
    assert!(stamps > 50, "only {stamps} timestamps:\n{text}");
    // Owner names appear as string-var changes (refresh slots at least).
    assert!(text.contains("srefresh "), "{text}");
    // The blit shows up as the blitter owning bus slots and as its
    // pipeline labels (A fetches and D writes for an A->D copy).
    assert!(text.contains("sblitter "), "{text}");
    assert!(text.contains("sA "), "{text}");
    assert!(text.contains("sD "), "{text}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn waveform_reg_trigger_fires_on_custom_register_write() {
    let mut bus = empty_bus();
    let path = temp_vcd_path("reg-trigger");
    let _ = std::fs::remove_file(&path);
    let mut opts = wave_opts(path.clone());
    opts.trigger = crate::waveform::Trigger::RegWrite(0x180);
    opts.duration = crate::waveform::WaveDuration::Cck(100);
    bus.wave_arm(opts).unwrap();

    // Unrelated writes and bus activity leave the capture armed.
    bus.write_custom_word_from(0x096, 0x8000, BeamWriteSource::Cpu);
    for _ in 0..50 {
        bus.advance_one_chip_bus_quantum(None);
    }
    assert_eq!(bus.wave_status().unwrap().state, "armed");

    // The matching write (COLOR00) fires the trigger and is itself the
    // first recorded regs-group sample.
    bus.write_custom_word_from(0x180, 0x0F0F, BeamWriteSource::Cpu);
    assert_eq!(bus.wave_status().unwrap().state, "capturing");
    for _ in 0..500 {
        bus.advance_one_chip_bus_quantum(None);
    }
    let status = bus.wave_status().unwrap();
    assert_eq!(status.state, "done");

    let text = std::fs::read_to_string(&path).unwrap();
    // The regs group recorded offset $180 (9-bit vector 110000000) and
    // value $0F0F at the trigger point, attributed to the CPU.
    assert!(text.contains("b110000000 "), "{text}");
    assert!(text.contains("b0000111100001111 "), "{text}");
    assert!(text.contains("scpu "), "{text}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn waveform_stop_finishes_early_and_rearm_replaces() {
    let mut bus = empty_bus();
    let path = temp_vcd_path("stop-early");
    let _ = std::fs::remove_file(&path);
    let mut opts = wave_opts(path.clone());
    opts.duration = crate::waveform::WaveDuration::Secs(5.0);
    bus.wave_arm(opts).unwrap();
    for _ in 0..50 {
        bus.advance_one_chip_bus_quantum(None);
    }
    let status = bus.wave_stop().unwrap();
    assert_eq!(status.state, "done");
    assert!(bus.wave_status().is_none());
    // The finished file is flushed and parseable.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("$enddefinitions $end"));

    // Re-arming with a beam trigger works after a stop, and the beam
    // crossing fires it (line 5, any hpos).
    let path2 = temp_vcd_path("beam-trigger");
    let _ = std::fs::remove_file(&path2);
    let mut opts = wave_opts(path2.clone());
    opts.trigger = crate::waveform::Trigger::Beam {
        vpos: 5,
        hpos: None,
    };
    opts.duration = crate::waveform::WaveDuration::Cck(50);
    bus.wave_arm(opts).unwrap();
    assert_eq!(bus.wave_status().unwrap().state, "armed");
    // 5 lines of 227 cck arrive within ~2000 quanta on an idle bus.
    for _ in 0..4000 {
        bus.advance_one_chip_bus_quantum(None);
        if bus.wave_status().unwrap().state != "armed" {
            break;
        }
    }
    assert_ne!(bus.wave_status().unwrap().state, "armed");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&path2);
}

/// The debugger-facing helpers must reach the Ramsey motherboard RAM bank:
/// peek_word_any serves memory dumps at its bus address and
/// writable_ram_regions offers it to the memory hunt.
#[test]
fn motherboard_ram_reaches_the_debugger_helpers() {
    let mut bus = empty_bus();
    bus.mem.fit_mb_ram(1024 * 1024);
    let base = bus.mem.mb_ram_base() as u32;
    assert_eq!(base, 0x07F0_0000);
    let top = bus.mem.mb_ram.len();
    bus.mem.mb_ram[top - 2] = 0xBE;
    bus.mem.mb_ram[top - 1] = 0xEF;
    assert_eq!(bus.peek_word_any(0x07FF_FFFE), 0xBEEF);
    // Below the fitted bank nothing answers.
    assert_eq!(bus.peek_word_any(base - 2), 0);
    assert!(bus
        .writable_ram_regions()
        .contains(&(base, 1024 * 1024_u32)));
}

#[test]
fn a1000_wcs_reaches_debugger_reads_and_rom_symbols() {
    let mut bus = empty_bus();
    bus.mem
        .rom
        .truncate((crate::memory::WCS_BASE - crate::memory::ROM_BASE) as usize);
    bus.mem.wcs = vec![0u8; crate::memory::WCS_SIZE];
    bus.mem.wcs[0x20] = 0x4E;
    bus.mem.wcs[0x21] = 0xF9;
    assert_eq!(
        bus.peek_word_any(crate::memory::WCS_BASE as u32 + 0x20),
        0x4EF9
    );
    assert!(bus.searchable_regions().contains(&(
        crate::memory::WCS_BASE as u32,
        crate::memory::WCS_SIZE as u32
    )));
    let symbols = crate::amigaos::symbols::snapshot_on_bus(&bus);
    assert!(symbols.is_rom_address(crate::memory::WCS_BASE as u32));
    assert!(
        symbols.is_rom_address(crate::memory::WCS_BASE as u32 + crate::memory::WCS_SIZE as u32 - 1)
    );
}

/// A debugger pattern search sweeps the decoded map, so it must offer the
/// RAM banks that sit past the 24-bit space -- the Ramsey motherboard
/// bank, the CPU-slot accelerator bank, and Zorro III boards -- alongside
/// the chip window and the ROMs. Chip RAM is offered as the whole
/// $000000-$1FFFFF select window so the Agnus image repeats are searched.
#[test]
fn searchable_regions_cover_the_32_bit_ram_banks() {
    let mut bus = empty_bus();
    bus.mem.fit_mb_ram(4 * 1024 * 1024);
    bus.mem.fit_accel_ram(8 * 1024 * 1024);
    bus.mem
        .zorro
        .add_board_configured_at(
            crate::zorro::BoardSpec::z3_ram(16 * 1024 * 1024),
            0x1000_0000,
        )
        .expect("Z3 RAM board");

    let regions = bus.searchable_regions();
    assert!(regions.contains(&(0, crate::memory::CHIP_WINDOW_SIZE as u32)));
    assert!(regions.contains(&(0x07C0_0000, 4 * 1024 * 1024)));
    assert!(regions.contains(&(crate::memory::ACCEL_RAM_BASE as u32, 8 * 1024 * 1024)));
    assert!(
        regions
            .iter()
            .any(|(base, len)| *base >= 0x1000_0000 && *len == 16 * 1024 * 1024),
        "Zorro III RAM board missing: {regions:08X?}"
    );
    assert!(regions.contains(&(crate::memory::ROM_BASE as u32, 512 * 1024)));
    assert!(
        regions.windows(2).all(|w| w[0].0 <= w[1].0),
        "regions must be in ascending address order: {regions:08X?}"
    );
}

#[test]
fn live_clxcon2_extends_playfield_collision_match_to_planes_seven_and_eight() {
    // Plane index 6 (AGA plane 7) set, everything else empty.
    let idx = 0b0100_0000u8;
    // CLXCON2 with ENBP7 (bit 6) and MVBP7 (bit 0): plane 7 enabled and
    // required to be set.
    let clxcon2 = (1 << 6) | (1 << 0);
    // Pre-AGA decode ignores the extra planes entirely: the match is true
    // because no CLXCON plane is enabled.
    let ocs = live_playfield_collision_pixel(idx, 0, 0, false);
    assert!(ocs.pf1_match && ocs.pf2_match);
    // AGA decode: plane 7 participates; it matches when enabled+set.
    let aga = live_playfield_collision_pixel(idx, 0, clxcon2, false);
    assert!(aga.pf1_match && aga.pf2_match);
    // The same pixel with plane 7 cleared fails the enabled-plane match.
    let aga_clear = live_playfield_collision_pixel(0, 0, clxcon2, false);
    assert!(!aga_clear.pf1_match || !aga_clear.pf2_match);
    // A zero CLXCON2 leaves the classic six-plane behaviour untouched even
    // under the AGA decode.
    let aga_zero = live_playfield_collision_pixel(idx, 0, 0, false);
    assert_eq!(aga_zero.pf1_match, ocs.pf1_match);
    assert_eq!(aga_zero.pf2_match, ocs.pf2_match);
}

#[test]
fn beam_timed_live_pixel_decode_applies_clxcon2_like_the_renderer() {
    // Dual-playfield row: planes 1 and 2 carry overlapping odd/even group
    // pixels, plane 8 data gates an AGA CLXCON2 requirement.
    let row = CapturedBitplaneRow {
        nplanes: 8,
        words_per_row: 2,
        fetch_origin_cck: None,
        first_bpl1dat: Default::default(),
        planes: [
            vec![0, 0],
            vec![0, 0xFFFF],
            vec![0, 0xFFFF],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0xFFFF],
        ],
    };
    let pixel_at = |agnus: AgnusRevision, clxcon: u16, clxcon2: u16| {
        live_bitplane_collision_pixel_at(
            &row,
            agnus,
            // DBLPF plus the AGA 8-plane encoding (BPU=0 with bit 4).
            0x0610,
            0,
            clxcon,
            clxcon2,
            0x2C93,
            0x2DC1,
            DiwHigh::ocs_implicit(),
            0x0038,
            [0; 8],
            100,
        )
        .expect("the sampled x lands inside the display window")
    };
    // CLXCON requires plane 6 to be set; its data is clear, so the even
    // match (pf2_match) fails under every decode.
    let clxcon_requires_clear_plane = (1 << (6 + 5)) | (1 << 5);
    let ocs = pixel_at(AgnusRevision::Ocs, clxcon_requires_clear_plane, 0);
    let aga_zero_clxcon2 = pixel_at(AgnusRevision::AgaAlice, clxcon_requires_clear_plane, 0);
    assert_eq!(ocs.pf1_match, aga_zero_clxcon2.pf1_match);
    assert_eq!(ocs.pf2_match, aga_zero_clxcon2.pf2_match);
    assert!(
        !aga_zero_clxcon2.pf2_match,
        "the unmet plane-6 requirement fails the match"
    );

    // AGA with plane 8 enabled and required instead: the enabled-plane
    // match now passes on the same line content.
    let aga = pixel_at(AgnusRevision::AgaAlice, 0, (1 << 7) | (1 << 1));
    assert!(aga.pf1 && aga.pf2);
    assert!(aga.pf1_match && aga.pf2_match);

    // And a plane-8 requirement against cleared plane-8 data must fail:
    let row_clear = CapturedBitplaneRow {
        planes: [
            vec![0, 0],
            vec![0, 0xFFFF],
            vec![0, 0xFFFF],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
            vec![0, 0],
        ],
        ..row
    };
    let aga_unmet = live_bitplane_collision_pixel_at(
        &row_clear,
        AgnusRevision::AgaAlice,
        0x0610,
        0,
        0,
        (1 << 7) | (1 << 1),
        0x2C93,
        0x2DC1,
        DiwHigh::ocs_implicit(),
        0x0038,
        [0; 8],
        100,
    )
    .unwrap();
    assert!(
        !aga_unmet.pf2_match,
        "an unmet plane-8 requirement must fail the even match"
    );
    assert!(
        aga_unmet.pf1 && aga_unmet.pf2 && !aga_unmet.pf2_match,
        "raw pixels overlap but the gated match fails"
    );
}

/// A stub freezer-cartridge image with the 2.x config-block tag.
fn stub_cartridge_image() -> Vec<u8> {
    let mut image = vec![0u8; 0x60];
    image[4..8].copy_from_slice(b"HRT!");
    image[crate::cartridge::CFG_ID..crate::cartridge::CFG_ID + 6].copy_from_slice(b"NEWHRT");
    image[crate::cartridge::CFG_VERSION..crate::cartridge::CFG_VERSION + 2]
        .copy_from_slice(&2u16.to_be_bytes());
    image[crate::cartridge::CFG_REVISION..crate::cartridge::CFG_REVISION + 2]
        .copy_from_slice(&39u16.to_be_bytes());
    image
}

#[test]
fn cartridge_config_block_describes_the_machine_and_is_rewritten_by_a_reset() {
    use crate::cartridge::{
        Cartridge, CFG_A1200, CFG_AGA, CFG_CD32, CFG_COLOR0, CFG_ENTERED, CFG_IDE, CFG_MAX_CHIP,
        CFG_NOVBR, CFG_SCREEN, HRTMON_BASE,
    };
    // An AGA NTSC machine with a Gayle IDE port and a CD32's Akiko: every
    // field the block reports is on.
    let mut bus = empty_bus_with_chip_ram(2 * 1024 * 1024);
    bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
    bus.set_video_standard(VideoStandard::Ntsc);
    bus.attach_gayle(crate::gayle::Gayle::new(0xD0));
    bus.attach_akiko(crate::akiko::Akiko::new());
    bus.attach_cartridge(Cartridge::hrtmon(&stub_cartridge_image()).unwrap());

    let block = |bus: &Bus| bus.cartridge.as_ref().unwrap().bank()[..0x48].to_vec();
    let written = block(&bus);
    assert_eq!(
        &written[CFG_COLOR0..CFG_COLOR0 + 4],
        &[0x00, 0x5A, 0x0F, 0xFF]
    );
    assert_eq!(written[CFG_IDE], 1);
    assert_eq!(written[CFG_A1200], 1, "Gayle: the A600/A1200 IDE port");
    assert_eq!(written[CFG_AGA], 1);
    assert_eq!(written[CFG_CD32], 1);
    assert_eq!(written[CFG_SCREEN], 1, "NTSC");
    assert_eq!(written[CFG_NOVBR], 1);
    assert_eq!(written[CFG_ENTERED], 0);
    assert_eq!(
        &written[CFG_MAX_CHIP..CFG_MAX_CHIP + 4],
        &[0x00, 0x20, 0x00, 0x00]
    );
    assert_eq!(bus.cartridge.as_ref().unwrap().version(), Some((2, 39)));

    // The bank is CPU memory: the header reads through the bus, and a
    // write lands (the monitor keeps its variables there).
    assert_eq!(
        bus.peek_word_any(HRTMON_BASE + 4),
        u16::from_be_bytes(*b"HR")
    );
    assert_eq!(
        bus.peek_word_any(HRTMON_BASE + 0x1000),
        0xFFFF,
        "past the image: $FF"
    );

    // The monitor is inside and a second press is waiting when the user
    // resets: the block is rewritten for the same machine, the monitor is
    // no longer inside, and the pending interrupt goes with the reset.
    bus.cartridge.as_mut().unwrap().bank_mut()[CFG_ENTERED] = 1;
    bus.cartridge_freeze(0).unwrap();
    assert!(bus.cartridge_nmi_pending());
    bus.reset_for_keyboard_reset();
    let cartridge = bus.cartridge.as_ref().unwrap();
    assert!(!cartridge.entered());
    assert!(!cartridge.nmi_pending());
    assert_eq!(block(&bus), written, "same machine, same block");
}

#[test]
fn cartridge_shadows_follow_custom_and_cia_writes_into_the_bank_on_a_freeze() {
    use crate::cartridge::{
        Cartridge, HRTMON_CIAA_SHADOW, HRTMON_CIAB_SHADOW, HRTMON_CUSTOM_SHADOW,
    };
    let mut bus = empty_bus();
    bus.attach_cartridge(Cartridge::hrtmon(&stub_cartridge_image()).unwrap());
    // Write-only custom registers the monitor cannot read back, one CPU
    // write and one Copper write, and a CIA register on each chip.
    assert!(!bus.custom_write(0x180, 2, 0x0F00)); // COLOR00 from the CPU
    let _ = bus.write_custom_word_from(0x182, 0x0ABC, BeamWriteSource::Copper); // COLOR01
    let _ = bus.cia_a_write(0x00BF_E001 + 0x02 * 0x100, 1, 0x03); // CIA-A DDRA
    let _ = bus.cia_b_write(0x00BF_D000 + 0x100, 1, 0x7F); // CIA-B PRB
    let shadow = bus.cartridge.as_ref().unwrap().custom_shadow();
    assert_eq!(&shadow[0x180..0x184], &[0x0F, 0x00, 0x0A, 0xBC]);

    bus.cartridge_freeze(0).unwrap();
    let bank = bus.cartridge.as_ref().unwrap().bank();
    assert_eq!(
        &bank[HRTMON_CUSTOM_SHADOW + 0x180..HRTMON_CUSTOM_SHADOW + 0x184],
        &[0x0F, 0x00, 0x0A, 0xBC]
    );
    assert_eq!(bank[HRTMON_CIAA_SHADOW + 0x02 * 0x100 + 1], 0x03);
    assert_eq!(bank[HRTMON_CIAB_SHADOW + 0x100], 0x7F);
    assert_eq!(&bus.mem.chip_ram[0x7C..0x80], &0x00A1_000Cu32.to_be_bytes());
}

#[test]
fn parallel_joystick_adapter_grounds_input_pins_by_socket() {
    const CIA_A_PRB: u64 = 0x00BF_E101;
    const CIA_A_DDRB: u64 = 0x00BF_E301;
    const CIA_B_PRA: u64 = 0x00BF_D000;
    let mut bus = empty_bus();
    bus.input.set_parallel_adapter(true, [true, true]);
    // The four-player titles read the port as inputs (DDRB = 0): the
    // pull-ups read every data pin high with the sticks centred, and the
    // Centronics status lines all high with nothing pressed.
    assert_eq!(bus.cia_a_read(CIA_A_PRB, 1), 0xFF);
    assert_eq!(bus.cia_b_read(CIA_B_PRA, 1) as u8 & 0x07, 0x07);

    // Port 3 up + left + fire, port 4 down + right + button 2: D0/D2 and
    // D5/D7 grounded; SEL (PA2) low for port 3's fire, POUT (PA1) low for
    // the second button, BUSY (PA0) still high.
    bus.input
        .set_joystick(2, true, false, true, false, true, false);
    bus.input
        .set_joystick(3, false, true, false, true, false, true);
    assert_eq!(
        bus.cia_a_read(CIA_A_PRB, 1),
        0xFF & !(0x01 | 0x04 | 0x20 | 0x80)
    );
    assert_eq!(bus.cia_b_read(CIA_B_PRA, 1) as u8 & 0x07, 0x01);
    // Port 4 fire is BUSY (PA0); its second button released frees POUT.
    bus.input
        .set_joystick(3, false, false, false, false, true, false);
    assert_eq!(bus.cia_b_read(CIA_B_PRA, 1) as u8 & 0x07, 0x02);

    // Pins the guest drives as outputs are the CIA's, whatever the switches
    // do: with D0-D3 switched to outputs and written high, port 3's held
    // directions vanish while port 4's still ground D5/D7.
    let _ = bus.cia_a_write(CIA_A_PRB, 1, 0xFF);
    let _ = bus.cia_a_write(CIA_A_DDRB, 1, 0x0F);
    bus.input
        .set_joystick(3, false, true, false, true, false, false);
    assert_eq!(bus.cia_a_read(CIA_A_PRB, 1), 0x5F);

    // Pulling the adapter releases every switch.
    bus.input.set_parallel_adapter(false, [false, false]);
    assert_eq!(bus.cia_a_read(CIA_A_PRB, 1), 0xFF);
    assert_eq!(bus.cia_b_read(CIA_B_PRA, 1) as u8 & 0x07, 0x07);
}

#[test]
fn light_pen_device_latches_the_beam_where_the_pen_is_held() {
    let mut bus = empty_bus();
    // An A500-class board (no WCS): Agnus LP is port 2's pin 6.
    assert_eq!(bus.light_pen_wired_port(), 1);
    bus.input.set_port_device(1, PortDevice::LightPen);
    bus.input.set_light_pen_position(Some((320, 100)));
    assert!(!bus.custom_write(0x100, 2, 0x0008)); // BPLCON0 LPEN
    let (target_v, target_h) = bus.light_pen_beam_target().expect("pen on the glass");
    assert_eq!(target_v, bus.frame_geometry().visible_start_vpos + 100);
    assert!(target_h < 227, "beam column {target_h}");

    // The pen is aimed at each frame start and latches as the beam sweeps
    // past it; read the latch back on the field after, from line 0.
    let field = bus.frame_lines() * 227;
    bus.advance_chipset(2 * field + 10);
    let expect = (((target_v & 0xFF) << 8) | (target_h & 0xFF)) as u64;
    assert_eq!(bus.custom_read(0x006, 2), expect, "VHPOSR");
    assert_eq!(
        bus.custom_read(0x004, 2) & 0x0001,
        ((target_v >> 8) & 1) as u64,
        "VPOSR V8"
    );

    // Lifted off the glass the pen sees no beam: the field ends with the
    // end-of-field default in the latch instead.
    bus.input.set_light_pen_position(None);
    bus.advance_chipset(2 * field);
    assert_ne!(bus.custom_read(0x006, 2), expect);

    // A pen in the port the board does not wire to LP never reaches Agnus.
    bus.input.set_port_device(1, PortDevice::Joystick);
    bus.input.set_port_device(0, PortDevice::LightPen);
    bus.input.set_light_pen_position(Some((320, 100)));
    assert_eq!(bus.light_pen_beam_target(), None);
    bus.advance_chipset(2 * field);
    assert_ne!(bus.custom_read(0x006, 2), expect);

    // The A1000 (identified by its WCS) wires port 1 instead.
    let mut a1000 = empty_bus();
    a1000.mem.wcs = vec![0u8; crate::memory::WCS_SIZE];
    assert_eq!(a1000.light_pen_wired_port(), 0);
    a1000.input.set_port_device(0, PortDevice::LightPen);
    a1000.input.set_light_pen_position(Some((320, 100)));
    assert!(a1000.light_pen_beam_target().is_some());
}

#[test]
fn light_pen_switch_reads_on_the_third_button_line_not_fire() {
    let mut bus = empty_bus();
    bus.input.set_port_device(1, PortDevice::LightPen);
    // The left "click" is the pen's tip switch: POT1X grounded, /FIR1
    // untouched (that pin is the pulse line).
    bus.input.set_mouse_button(1, 0, true);
    assert!(!bus.input.ports[1].fir_asserted());
    assert!(!bus.input.ports[1].pot_x_released());
    // A joystick-style fire on the pen port is the same switch, and the
    // pen keeps its device rather than turning into a joystick.
    bus.input.set_mouse_button(1, 0, false);
    bus.input
        .set_joystick(1, true, false, false, false, true, false);
    assert_eq!(bus.input.device(1), PortDevice::LightPen);
    assert!(!bus.input.ports[1].pot_x_released());
    assert!(!bus.input.ports[1].up, "a pen has no directions");
}

/// The clipboard unit's doorbell reaches Paula as a level-2 (PORTS)
/// interrupt the way any expansion board's INT2 does: sampled at the
/// device tick while the board holds the line, and gone once the guest's
/// server acknowledges it through the register bank. Host text staged
/// through the bus-level accessor the window and control protocol use.
#[test]
fn clipboard_doorbell_raises_int2_until_the_guest_acknowledges() {
    use crate::clipboard::*;
    use crate::zorro_device::{DeviceHost, ZorroDevice};
    let mut bus = empty_bus();
    let base = 0x00E9_0000u32;
    bus.mem
        .zorro
        .add_board_configured_at(crate::zorro::BoardSpec::copperline_services(0), base)
        .expect("services board");
    bus.attach_devices(vec![crate::zorro_device::BoardDevice::Filesys(
        crate::filesys::FilesysBoard::new_with_clipboard(Vec::new(), true),
    )]);
    // The CPU's path to a device window: the board's slot and the offset
    // within its window, then the device's own write.
    let write = |bus: &mut Bus, addr: u32, value: u32| {
        let (backing, off) = bus
            .mem
            .zorro
            .device_region_at(addr, 4)
            .expect("in the window");
        let crate::zorro::BoardBacking::Device(slot) = backing else {
            panic!("not a device window");
        };
        let mut host = DeviceHost::for_slot(&mut bus.mem, slot);
        ZorroDevice::write(&mut bus.devices[slot], off, 4, value, &mut host);
    };
    write(&mut bus, base + 0x7E00, base); // DIAG_DOORBELL
    let bank = base + CLIP_REGS_OFFSET;

    bus.paula.intreq = 0;
    let board = bus.filesys_board_mut().expect("fitted");
    assert!(board.clipboard_sharing());
    assert_eq!(board.stage_host_clipboard("paste me"), Some(1));
    bus.advance_devices(4);
    assert_eq!(bus.paula.intreq & INT_PORTS, 0, "no bridge, no interrupt");

    write(&mut bus, bank + CLIP_REG_CTRL, CLIP_CTRL_ENABLE);
    bus.advance_devices(4);
    assert_ne!(bus.paula.intreq & INT_PORTS, 0, "doorbell rung");
    bus.paula.intreq = 0;
    bus.advance_devices(4);
    assert_ne!(bus.paula.intreq & INT_PORTS, 0, "level-sensitive: held");

    write(&mut bus, bank + CLIP_REG_CTRL, CLIP_CTRL_IRQACK);
    bus.paula.intreq = 0;
    bus.advance_devices(4);
    assert_eq!(bus.paula.intreq & INT_PORTS, 0, "acknowledged");

    // The text is where the guest reads it, through the window base.
    write(&mut bus, bank + CLIP_REG_OFFSET, 0);
    write(&mut bus, bank + CLIP_REG_CTRL, CLIP_CTRL_FETCH);
    assert_eq!(
        bus.peek_word_any(base + CLIP_H2G_OFFSET),
        u16::from_be_bytes(*b"pa")
    );
    assert_eq!(bus.peek_word_any(bank + CLIP_REG_LEN + 2), 8);

    // A second text while the bridge is up rings again; sharing off
    // silences the line entirely.
    let board = bus.filesys_board_mut().unwrap();
    assert_eq!(board.stage_host_clipboard("again"), Some(2));
    bus.advance_devices(4);
    assert_ne!(bus.paula.intreq & INT_PORTS, 0);
    bus.filesys_board_mut()
        .unwrap()
        .set_clipboard_sharing(false);
    write(&mut bus, bank + CLIP_REG_CTRL, CLIP_CTRL_IRQACK);
    bus.paula.intreq = 0;
    bus.filesys_board_mut().unwrap().set_clipboard_sharing(true);
    assert_eq!(
        bus.filesys_board_mut().unwrap().stage_host_clipboard("x"),
        Some(3)
    );
    bus.advance_devices(4);
    assert_ne!(bus.paula.intreq & INT_PORTS, 0);
}

#[test]
fn copper_blitter_start_latches_progress_without_dma_and_cpu_is_already_strobed() {
    for source in [BeamWriteSource::Copper, BeamWriteSource::Cpu] {
        for ecs_size in [false, true] {
            let mut bus = empty_bus();
            bus.set_agnus_revision(AgnusRevision::Ecs8372Rev4);
            bus.agnus.dmacon = 0; // Register strobes are independent of DMAEN.
            bus.blitter.bltcon0 = 0x01ff;
            bus.blitter.bltdpt = 0x1000;
            bus.blitter.bzero = false;
            if ecs_size {
                bus.blitter.bltsizv = 1;
            }
            let (register, size) = if ecs_size { (0x05e, 1) } else { (0x058, 0x41) };
            assert!(!bus.write_custom_word_from(register, size, source));
            if matches!(source, BeamWriteSource::Copper) {
                assert!(!bus.blitter.bbusy && !bus.blitter.bzero);
                bus.advance_chipset(1);
                assert!(!bus.blitter.bbusy && !bus.blitter.bzero);
                bus.advance_chipset(1);
                assert!(bus.blitter.bbusy && !bus.blitter.bzero);
                bus.advance_chipset(2);
                assert!(bus.blitter.bbusy && bus.blitter.bzero);
                assert!(!bus.blitter.start_strobe_pending());
            } else {
                assert!(bus.blitter.bbusy && bus.blitter.bzero);
                assert!(!bus.blitter.start_strobe_pending());
            }
            assert_eq!(bus.mem.chip_ram[0x1000], 0);
        }
    }
}

#[test]
fn copper_written_ports_and_exter_use_internal_poll_phase_but_keep_stop_deadline() {
    for source in [INT_PORTS, INT_EXTER] {
        let mut bus = empty_bus();
        bus.irq_latency_setting = 6;
        bus.paula.intena = INT_MASTER | source;
        bus.write_custom_word_from(0x09c, 0x8000 | source, BeamWriteSource::Copper);
        assert_ne!(bus.paula.intreq & source, 0, "raw request is immediate");
        assert_eq!(bus.cpu_visible_intreq() & source, 0);
        bus.advance_chipset(4);
        assert_eq!(bus.cpu_visible_intreq() & source, 0, "STOP still waits");
        assert_ne!(bus.cpu_poll_intreq(2) & source, 0, "running poll qualifies");
        bus.advance_chipset(2);
        assert_ne!(bus.cpu_visible_intreq() & source, 0);
        bus.write_custom_word_from(0x09c, source, BeamWriteSource::Cpu);
        assert_eq!(bus.irq_software_request_mask & source, 0);
        bus.paula.intreq |= source; // A later external pin edge has no poll lead.
        bus.arm_irq_recognition_latency();
        bus.advance_chipset(4);
        assert_eq!(bus.cpu_poll_intreq(2) & source, 0);
    }
}

#[test]
fn copper_request_origin_survives_snapshot_and_defaults_for_older_states() {
    let mut bus = empty_bus();
    bus.irq_latency_setting = 6;
    bus.paula.intena = INT_MASTER | INT_EXTER;
    bus.write_custom_word_from(0x09c, 0x8000 | INT_EXTER, BeamWriteSource::Copper);
    bus.advance_chipset(4);
    let payload = rmp_serde::to_vec_named(&bus).unwrap();
    let restored: Bus = rmp_serde::from_slice(&payload).unwrap();
    assert_eq!(restored.irq_software_request_mask, INT_EXTER);
    assert_ne!(restored.cpu_poll_intreq(2) & INT_EXTER, 0);
    assert_eq!(restored.cpu_visible_intreq() & INT_EXTER, 0);

    let mut old = rmpv::decode::read_value(&mut &payload[..]).unwrap();
    let rmpv::Value::Map(fields) = &mut old else {
        panic!("Bus snapshot must use named fields");
    };
    let mut copper_only_fields = fields.clone();
    for (key, _) in &mut copper_only_fields {
        if key.as_str() == Some("irq_software_request_mask") {
            *key = rmpv::Value::from("irq_copper_request_mask");
        }
    }
    let mut copper_only_payload = Vec::new();
    rmpv::encode::write_value(
        &mut copper_only_payload,
        &rmpv::Value::Map(copper_only_fields),
    )
    .unwrap();
    let copper_only: Bus = rmp_serde::from_slice(&copper_only_payload).unwrap();
    assert_eq!(copper_only.irq_software_request_mask, INT_EXTER);
    fields.retain(|(key, _)| key.as_str() != Some("irq_software_request_mask"));
    let mut legacy = Vec::new();
    rmpv::encode::write_value(&mut legacy, &old).unwrap();
    let legacy: Bus = rmp_serde::from_slice(&legacy).unwrap();
    assert_eq!(legacy.irq_software_request_mask, 0);
    assert_eq!(legacy.cpu_poll_intreq(2) & INT_EXTER, 0);
}

#[test]
fn cpu_software_request_and_unmask_share_a500_recognition_phase() {
    for source in [INT_PORTS, INT_EXTER, INT_COPER] {
        for unmask in [false, true] {
            let mut bus = empty_bus();
            bus.irq_latency_setting = 6;
            if !unmask {
                bus.paula.intena = INT_MASTER | source;
            }
            bus.write_custom_word_from(0x09c, 0x8000 | source, BeamWriteSource::Cpu);
            if unmask {
                bus.write_custom_word_from(
                    0x09a,
                    0x8000 | INT_MASTER | source,
                    BeamWriteSource::Cpu,
                );
            }
            assert_ne!(bus.paula.intreq & source, 0);
            assert_eq!(bus.cpu_visible_intreq() & source, 0);
            bus.advance_chipset(2);
            assert_ne!(bus.cpu_poll_intreq(2) & source, 0);
            assert_eq!(bus.cpu_visible_intreq() & source, 0);
            bus.advance_chipset(2);
            assert_ne!(bus.cpu_visible_intreq() & source, 0);
            bus.write_custom_word_from(0x09c, source, BeamWriteSource::Cpu);
            assert_eq!(bus.irq_software_request_mask & source, 0);
        }
    }
}

#[test]
fn normal_blitter_startup_preserves_a500_cpu_source_write_order() {
    // A500 kind77: source overwrite wins at delay0 with four planes, and
    // delays0..2 with six. No display DMA and later writes copy the old word.
    for planes in [0, 4, 6] {
        for nasty in [false, true] {
            for nops in 0..4 {
                let mut bus = empty_bus();
                bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
                if planes != 0 {
                    bus.agnus.dmacon |= DMACON_BPLEN;
                }
                if nasty {
                    bus.agnus.dmacon |= DMACON_BLTPRI;
                }
                bus.agnus.vpos = 0x42;
                bus.agnus.hpos = if planes == 6 { 178 } else { 130 };
                bus.denise.diwstrt = 0x2c81;
                bus.denise.diwstop = 0xf4c1;
                bus.denise.ddfstrt = 0x38;
                bus.denise.ddfstop = 0xd0;
                bus.denise.bplcon0 = (planes << 12) | 0x0200;
                bus.blitter.bltcon0 = 0x09f0;
                bus.blitter.bltafwm = 0xffff;
                bus.blitter.bltalwm = 0xffff;
                bus.blitter.bltapt = 0x12000;
                bus.blitter.bltdpt = 0x10000;
                write_chip_word(&mut bus, 0x12000, 0xaaaa);
                bus.blitter.start_scheduled(0x41, &bus.mem.chip_ram);
                bus.advance_chipset(2 + 2 * nops);
                bus.set_cpu_bus_arbitration_enabled(true);
                bus.begin_cpu_slice();
                bus.grant_cpu_bus_access_at(Some(0x12000), 2, CpuBusAccessKind::Write);
                write_chip_word(&mut bus, 0x12000, 0x5555);
                bus.advance_chipset(40);
                let new_wins = (planes == 4 && nops == 0) || (planes == 6 && nops <= 2);
                let expected: u16 = if new_wins { 0x5555 } else { 0xaaaa };
                assert_eq!(
                    &bus.mem.chip_ram[0x10000..0x10002],
                    &expected.to_be_bytes(),
                    "planes={planes} nasty={nasty} nops={nops}"
                );
            }
        }
    }
}

#[test]
fn bitplane_pointer_half_writes_lose_only_to_the_selected_dma_counter_window() {
    for source in [BeamWriteSource::Cpu, BeamWriteSource::Copper] {
        for plane in 0..2 {
            for half in [0, 2] {
                for delta in [-1_i32, 0, 1] {
                    let mut bus = empty_bus();
                    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BPLEN;
                    bus.agnus.vpos = 0x42;
                    // Two-plane lores: BPL2 at 0x3B, BPL1 at 0x3F.
                    let fetch = if plane == 0 { 0x3F } else { 0x3B };
                    bus.agnus.hpos = (fetch - 1 + delta) as u32;
                    if matches!(source, BeamWriteSource::Cpu) {
                        bus.cpu_custom_access_slot = Some((bus.agnus.vpos, bus.agnus.hpos));
                        bus.agnus.hpos += 2; // Apply after the CPU cycle's tail.
                    }
                    bus.denise.diwstrt = 0x2C81;
                    bus.denise.diwstop = 0xF4C1;
                    bus.denise.ddfstrt = 0x0038;
                    bus.denise.ddfstop = 0x00D0;
                    bus.denise.bplcon0 = 0x2000;
                    bus.display_dma_bplpt[plane] = 0x1A000;
                    bus.denise.bplpt[plane] = 0x1A000;
                    let off = 0xE0 + plane as u16 * 4 + half;
                    let value = if half == 0 { 5 } else { 0x9000 };
                    bus.write_custom_word_from(off, value, source);
                    let expected = if delta == 0 {
                        0x1A000
                    } else if half == 0 {
                        0x5A000
                    } else {
                        0x19000
                    };
                    assert_eq!(
                        bus.display_dma_bplpt[plane], expected,
                        "plane={plane} half={half} delta={delta}"
                    );
                    if delta == 0 {
                        assert!(!bus
                            .current_frame_render_events
                            .iter()
                            .any(|e| e.offset == off));
                        // Another plane's counter is not being updated.
                        let other = 1 - plane;
                        bus.write_custom_word_from(0xE2 + other as u16 * 4, 0x9000, source);
                        assert_eq!(bus.display_dma_bplpt[other] & 0xFFFF, 0x9000);
                    }
                }
            }
        }
    }
}

/// A timed SCSI disk's next event -- here a TEST UNIT READY's completion,
/// due after the drive's command overhead -- must reach the STOP-state
/// idle horizon through every controller that can carry one, or a halted
/// CPU waiting for the interrupt naps straight past it.
#[test]
fn timed_scsi_completions_cap_the_stop_horizon() {
    use crate::scsi::{ScsiDisk, ScsiTarget, Wd33c93, WD_CDB_1, WD_COMMAND, WD_DESTINATION_ID};
    let path = std::env::temp_dir().join(format!(
        "copperline-bus-timed-scsi-{}-{:?}.hdf",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::write(&path, vec![0u8; 2048 * 512]).unwrap();
    let profile = crate::harddrive::profiles::builtin_profile("quantum-lps-52s").unwrap();
    let timed = || {
        ScsiTarget::from(
            ScsiDisk::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        )
        .with_mechanics(|total| {
            Some(crate::harddrive::mechanics::DriveMechanics::new(
                &profile, total, 3_546_895, false,
            ))
        })
    };
    let test_unit_ready = |wd: &mut Wd33c93| {
        wd.write_sasr(WD_DESTINATION_ID);
        wd.write_data_port(0);
        wd.write_sasr(WD_CDB_1);
        for _ in 0..6 {
            wd.write_data_port(0);
        }
        wd.write_sasr(WD_COMMAND);
        wd.write_data_port(0x08); // Select-with-ATN-and-Transfer
    };

    use crate::zorro_device::DeviceDeadline;
    let mut bus = empty_bus();
    assert!(bus.storage_deadlines().all(|d| d == DeviceDeadline::Idle));
    let mut a2091 = crate::a2091::A2091::new(vec![0u8; 0x4000]).unwrap();
    a2091.attach_drive(0, timed());
    test_unit_ready(&mut a2091.wd);
    bus.attach_devices(vec![crate::zorro_device::BoardDevice::A2091(a2091)]);
    let Some(DeviceDeadline::In(horizon)) =
        bus.storage_deadlines().find(|d| *d != DeviceDeadline::Idle)
    else {
        panic!("the A2091 reports its deadline");
    };
    assert!(
        horizon > 1000,
        "the drive's overhead, not an immediate event: {horizon}"
    );
    assert_eq!(bus.cpu_event_horizon().cck, Some(horizon));

    let mut bus = empty_bus();
    let mut sdmac = crate::sdmac::Sdmac::new();
    sdmac.attach_drive(0, timed());
    test_unit_ready(&mut sdmac.wd);
    bus.attach_sdmac(sdmac);
    assert!(
        bus.storage_deadlines()
            .any(|d| matches!(d, DeviceDeadline::In(_))),
        "the SDMAC reports its deadline"
    );
    let _ = std::fs::remove_file(path);
}

mod playfield_modes;

mod video_slot;

fn bus_with_chip_and_slow_ram(chip: usize, slow: usize, agnus: AgnusRevision) -> Bus {
    let mut bus = empty_bus_with_chip_ram(chip);
    bus.mem.slow_ram = vec![0; slow];
    bus.set_agnus_revision(agnus);
    bus
}

/// Program BLTDPT through the registers and run a one-word D-only blit
/// that stores $FFFF there.
fn blit_ones_through_registers(bus: &mut Bus, dpt: u32) {
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    assert!(!bus.custom_write(0x040, 2, u64::from(BLTCON0_USE_D | 0x00FF)));
    assert!(!bus.custom_write(0x042, 2, 0));
    assert!(!bus.custom_write(0x054, 2, u64::from(dpt >> 16)));
    assert!(!bus.custom_write(0x056, 2, u64::from(dpt & 0xFFFF)));
    assert!(!bus.custom_write(0x058, 2, (1 << 6) | 1));
    let mut guard = 0;
    while bus.blitter.busy {
        bus.advance_chipset(1);
        guard += 1;
        assert!(guard < 256, "one-word blit must complete");
    }
}

#[test]
fn ecs_8372a_512k_chip_dma_with_a19_reaches_trapdoor_ram() {
    // A500 rev 6A strapped for 512 KiB chip + 512 KiB trapdoor RAM: the
    // trapdoor RAM is the 8372A's second DRAM bank, so a blit aimed at
    // $0A0964 stores into it ($C20964 for the CPU) instead of wrapping
    // onto chip RAM $020964 (issue #1031).
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 512 * 1024, AgnusRevision::Ecs8372Rev4);
    blit_ones_through_registers(&mut bus, 0x000A_0964);
    assert_eq!(&bus.mem.slow_ram[0x2_0964..0x2_0966], &[0xFF, 0xFF]);
    assert!(bus.mem.chip_ram.iter().all(|&b| b == 0));
}

#[test]
fn ecs_8372a_512k_chip_dma_with_a19_and_no_trapdoor_ram_goes_nowhere() {
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 0, AgnusRevision::Ecs8372Rev4);
    blit_ones_through_registers(&mut bus, 0x000A_0964);
    assert!(bus.mem.chip_ram.iter().all(|&b| b == 0));
}

#[test]
fn ocs_agnus_drops_a19_and_wraps_dma_onto_chip_ram() {
    // The 8370/8371 pointer registers hold 19 bits: the same blit lands on
    // chip RAM, as it does on an early A500.
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 512 * 1024, AgnusRevision::Ocs);
    blit_ones_through_registers(&mut bus, 0x000A_0964);
    assert_eq!(&bus.mem.chip_ram[0x2_0964..0x2_0966], &[0xFF, 0xFF]);
    assert!(bus.mem.slow_ram.iter().all(|&b| b == 0));
}

#[test]
fn ecs_8372a_1m_chip_dma_with_a19_stays_in_chip_ram() {
    let mut bus = bus_with_chip_and_slow_ram(1024 * 1024, 0, AgnusRevision::Ecs8372Rev4);
    blit_ones_through_registers(&mut bus, 0x000A_0964);
    assert_eq!(&bus.mem.chip_ram[0xA_0964..0xA_0966], &[0xFF, 0xFF]);
    assert_eq!(&bus.mem.chip_ram[0x2_0964..0x2_0966], &[0x00, 0x00]);
}

#[test]
fn display_and_audio_dma_with_a19_read_trapdoor_ram_on_8372a_512k() {
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 512 * 1024, AgnusRevision::Ecs8372Rev4);
    bus.mem.slow_ram[0x10..0x12].copy_from_slice(&[0x12, 0x34]);
    bus.mem.chip_ram[0x10..0x12].copy_from_slice(&[0x56, 0x78]);
    assert_eq!(bus.dma_read_word_wrapping(0x0008_0010), 0x1234);
    assert_eq!(bus.read_chip_word_for_audio_dma(0x0008_0010), 0x1234);
    assert_eq!(bus.dma_read_word_wrapping(0x0000_0010), 0x5678);

    // No trapdoor RAM: the second bank is undriven and the read floats
    // to the chip data bus.
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 0, AgnusRevision::Ecs8372Rev4);
    bus.mem.chip_ram[0x10..0x12].copy_from_slice(&[0x56, 0x78]);
    bus.data_bus = 0xBEEF;
    assert_eq!(bus.dma_read_word_wrapping(0x0008_0010), 0xBEEF);
    assert_eq!(bus.read_chip_word_for_audio_dma(0x0008_0010), 0xBEEF);
}

#[test]
fn undriven_blitter_read_of_empty_second_bank_floats_to_the_previous_blitter_word() {
    // 512 KiB of chip RAM on an 8372A with no trapdoor RAM: channel A reads
    // $ABCD from chip RAM, channel B reads the empty second bank, and D
    // stores B. The B read floats to the word A just put on the data bus,
    // not to whatever the bus held before the blit.
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 0, AgnusRevision::Ecs8372Rev4);
    bus.mem.chip_ram[0x0400..0x0402].copy_from_slice(&[0xAB, 0xCD]);
    bus.data_bus = 0x1234;
    bus.agnus.dmacon = DMACON_DMAEN | DMACON_BLTEN;
    bus.agnus.hpos = 0x20;
    const USE_A: u16 = 1 << 11;
    const USE_B: u16 = 1 << 10;
    // D = B.
    assert!(!bus.custom_write(0x040, 2, u64::from(USE_A | USE_B | BLTCON0_USE_D | 0x00CC)));
    assert!(!bus.custom_write(0x042, 2, 0));
    assert!(!bus.custom_write(0x044, 2, 0xFFFF));
    assert!(!bus.custom_write(0x046, 2, 0xFFFF));
    for (reg, ptr) in [
        (0x050, 0x0000_0400u32),
        (0x04C, 0x0008_0400),
        (0x054, 0x0000_0800),
    ] {
        assert!(!bus.custom_write(reg, 2, u64::from(ptr >> 16)));
        assert!(!bus.custom_write(reg + 2, 2, u64::from(ptr & 0xFFFF)));
    }
    assert!(!bus.custom_write(0x058, 2, (1 << 6) | 1));
    let mut guard = 0;
    while bus.blitter.busy {
        bus.advance_chipset(1);
        guard += 1;
        assert!(guard < 256, "one-word blit must complete");
    }
    assert_eq!(&bus.mem.chip_ram[0x0800..0x0802], &[0xAB, 0xCD]);
}

#[test]
fn frame_replay_writes_reach_every_repeat_of_smaller_chip_ram_in_the_first_bank() {
    // 256 KiB of chip RAM repeats through the first bank of an 8372A that
    // routes its second bank to trapdoor RAM, and the frame RAM image lays
    // both copies out, so one CPU write is replayed into each.
    let mut bus = bus_with_chip_and_slow_ram(256 * 1024, 512 * 1024, AgnusRevision::Ecs8372Rev4);
    let before = bus.current_frame_chip_ram_writes.len();
    bus.record_cpu_chip_ram_write(0x0100, 2, 0xFFFF);
    let offsets: Vec<u32> = bus.current_frame_chip_ram_writes[before..]
        .iter()
        .map(|write| write.offset)
        .collect();
    assert_eq!(offsets, vec![0x0_0100, 0x4_0100]);

    // A full first bank, or a board without the routed bank, logs one copy.
    for (chip, agnus) in [
        (512 * 1024, AgnusRevision::Ecs8372Rev4),
        (256 * 1024, AgnusRevision::Ocs),
    ] {
        let mut bus = bus_with_chip_and_slow_ram(chip, 512 * 1024, agnus);
        let before = bus.current_frame_chip_ram_writes.len();
        bus.record_cpu_chip_ram_write(0x0100, 2, 0xFFFF);
        assert_eq!(bus.current_frame_chip_ram_writes.len(), before + 1);
    }
}

#[test]
fn copper_disassembly_reads_a_list_in_the_routed_second_bank() {
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 512 * 1024, AgnusRevision::Ecs8372Rev4);
    bus.mem.slow_ram[0x7_FFFE..0x8_0000].copy_from_slice(&[0x01, 0x80]);
    bus.mem.chip_ram[0x7_FFFE..0x8_0000].copy_from_slice(&[0x12, 0x34]);
    // The Copper fetches $0FFFFE from the trapdoor RAM; the CPU's view of
    // that address is something else.
    assert_eq!(bus.peek_copper_word(0x000F_FFFE), 0x0180);
    assert_ne!(bus.peek_word_any(0x000F_FFFE), 0x0180);
    // Elsewhere the reader matches the CPU's view.
    assert_eq!(bus.peek_copper_word(0x0007_FFFE), 0x1234);
    let bus = bus_with_chip_and_slow_ram(512 * 1024, 512 * 1024, AgnusRevision::Ocs);
    assert_eq!(
        bus.peek_copper_word(0x0007_FFFE),
        bus.peek_word_any(0x0007_FFFE)
    );
}

#[test]
fn frame_ram_image_carries_trapdoor_ram_as_second_bank_for_the_renderer() {
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 256 * 1024, AgnusRevision::Ecs8372Rev4);
    bus.mem.chip_ram[0x20] = 0x11;
    bus.mem.slow_ram[0x20] = 0x22;
    assert_eq!(bus.frame_ram_image_len(), 1024 * 1024);
    let mut image = Vec::new();
    bus.fill_frame_ram_image(&mut image);
    assert_eq!(image.len(), 1024 * 1024);
    assert_eq!(image[0x20], 0x11);
    assert_eq!(image[0x8_0020], 0x22);
    // Past the 256 KiB of trapdoor RAM fitted in the bank.
    assert!(image[0xC_0000..].iter().all(|&b| b == 0));

    // A CPU write to trapdoor RAM is replayed at its second-bank offset.
    bus.record_cpu_second_bank_write(0x40, 2, 0xA55A);
    let write = bus.current_frame_chip_ram_writes.last().expect("logged");
    assert_eq!(write.offset as usize, 0x8_0040);

    // Other boards keep the plain chip RAM image and log nothing extra.
    let mut bus = bus_with_chip_and_slow_ram(512 * 1024, 512 * 1024, AgnusRevision::Ocs);
    assert_eq!(bus.frame_ram_image_len(), 512 * 1024);
    let before = bus.current_frame_chip_ram_writes.len();
    bus.record_cpu_second_bank_write(0x40, 2, 0xA55A);
    assert_eq!(bus.current_frame_chip_ram_writes.len(), before);
}
