// SPDX-License-Identifier: GPL-3.0-or-later

//! Agnus state we care about: the raster beam position counters and
//! DMACON. VPOSR/VHPOSR are read frequently by ROM polling loops; if
//! they never change, DiagROM hangs in its delay routines.

pub const PAL_LINES: u32 = 313;
pub const NTSC_LINES: u32 = 263;
pub const COLORCLOCKS_PER_LINE: u32 = 227;

/// How far ahead of the internal beam counter a VHPOSR read reports, in
/// colour clocks. vAmiga models the same pipeline as +5 at its peek
/// point; our CPU read lands after the chip-bus grant has advanced the
/// beam, so the residual offset is smaller. Calibrated against the
/// vAmigaTS Agnus/Registers/VPOS visualizations (cycle-exact register
/// readouts) and the timing-test raw-beam probes.
const VHPOSR_LOOKAHEAD_CCK: u32 = 3;
pub const NTSC_LONG_COLORCLOCKS_PER_LINE: u32 = 228;
pub const DMACON_BPLEN: u16 = 1 << 8;
pub const DMACON_DMAEN: u16 = 1 << 9;
// BEAMCON0 ($DFF1DC) control bits (ECS Agnus). PAL, VARBEAMEN, LOLDIS,
// HARDDIS, DUAL, LPENDIS, VARVBEN, and BLANKEN are interpreted.
// VARHSYEN/VARVSYEN select sync windows used by display presentation and
// beam traces. Composite-sync routing (VARCSYEN/CSCBEN) and the xSYTRUE
// pin polarities are latched without physical host output.
#[allow(dead_code)]
pub const BEAMCON0_BLANKEN: u16 = 1 << 3;
pub const BEAMCON0_VARCSYEN: u16 = 1 << 4;
pub const BEAMCON0_PAL: u16 = 1 << 5;
pub const BEAMCON0_DUAL: u16 = 1 << 6;
pub const BEAMCON0_VARBEAMEN: u16 = 1 << 7;
#[allow(dead_code)]
pub const BEAMCON0_VARHSYEN: u16 = 1 << 8;
#[allow(dead_code)]
pub const BEAMCON0_VARVSYEN: u16 = 1 << 9;
#[allow(dead_code)]
pub const BEAMCON0_CSCBEN: u16 = 1 << 10;
pub const BEAMCON0_LOLDIS: u16 = 1 << 11;
#[allow(dead_code)]
pub const BEAMCON0_VARVBEN: u16 = 1 << 12;
#[allow(dead_code)]
pub const BEAMCON0_LPENDIS: u16 = 1 << 13;
pub const BEAMCON0_HARDDIS: u16 = 1 << 14;

const BITPLANE_DDF_HARD_START: u16 = 0x0018;
const BITPLANE_DDF_HARD_STOP: u16 = 0x00D8;
/// With the hard stop disabled (ECS/AGA BEAMCON0 HARDDIS or VARBEAMEN,
/// BPLCON0 SHRES or UHRES; see `Bus::harddis_active`), the hardwired DDF stop
/// ceiling is relaxed from 0xD8 to 0xE0 -- the widest fetch that still lands
/// inside the 704px (hpos 0x30..0xE0) framebuffer. The start floor is left
/// at 0x18.
const BITPLANE_DDF_HARD_STOP_RELAXED: u16 = 0x00E0;

/// Resolve the (start_floor, stop_ceiling) DDF hard-window bounds, honoring
/// BEAMCON0.HARDDIS. Single source of truth shared by every effective-DDF
/// window helper (agnus, bus, bitplane) so they cannot drift.
pub fn ddf_hard_bounds(harddis: bool) -> (u16, u16) {
    (
        BITPLANE_DDF_HARD_START,
        if harddis {
            BITPLANE_DDF_HARD_STOP_RELAXED
        } else {
            BITPLANE_DDF_HARD_STOP
        },
    )
}
/// The BEAMCON0 half of the hard-stop rule: HARDDIS, or a programmable scan
/// (VARBEAMEN), lifts the hardwired DDF stop on an ECS Agnus or AGA Alice.
pub fn beamcon0_lifts_ddf_hard_stop(beamcon0: u16) -> bool {
    beamcon0 & (BEAMCON0_HARDDIS | BEAMCON0_VARBEAMEN) != 0
}

/// Whether the hardwired $D8 DDF stop is lifted (WinUAE `check_harddis`):
/// an ECS Agnus or AGA Alice drops it while BEAMCON0 lifts it
/// (`beamcon0_lifts`, see [`beamcon0_lifts_ddf_hard_stop`]) or BPLCON0
/// selects SHRES or UHRES. OCS has none of these controls and always
/// stops. Alice is no exception: a lo-res $28/$E0 window fetches 23 words
/// there exactly as on ECS.
pub fn ddf_hard_stop_lifted(revision: AgnusRevision, beamcon0_lifts: bool, bplcon0: u16) -> bool {
    const BPLCON0_UHRES_SHRES: u16 = 0x00C0;
    !matches!(revision, AgnusRevision::Ocs)
        && (beamcon0_lifts || bplcon0 & BPLCON0_UHRES_SHRES != 0)
}
const DEFAULT_HTOTAL: u16 = (COLORCLOCKS_PER_LINE - 1) as u16;

/// SPRxCTL bit 6, SV9: the tenth bit of a sprite's vertical start (ECS
/// Agnus and Alice).
pub const SPRCTL_SV9: u16 = 0x0040;
/// SPRxCTL bit 5, EV9: the tenth bit of a sprite's vertical stop (ECS
/// Agnus and Alice).
pub const SPRCTL_EV9: u16 = 0x0020;

/// The vertical-start bits a SPRxCTL word supplies: SV8 (bit 2), and SV9
/// (bit 6) when the comparators are ten bits wide (`v9`, see
/// [`AgnusRevision::sprite_v9`]).
pub fn sprite_ctl_vstart_high(ctl: u16, v9: bool) -> i32 {
    let v8 = i32::from(ctl & 0x0004) << 6;
    let sv9 = if v9 {
        i32::from(ctl & SPRCTL_SV9) << 3
    } else {
        0
    };
    v8 | sv9
}

/// A sprite's vertical start line from its control words: SV7-SV0 in the
/// SPRxPOS high byte plus the SPRxCTL high bits.
pub fn sprite_vstart_from_words(pos: u16, ctl: u16, v9: bool) -> i32 {
    i32::from(pos >> 8) | sprite_ctl_vstart_high(ctl, v9)
}

/// A sprite's vertical stop line from SPRxCTL: EV7-EV0 in the high byte,
/// EV8 (bit 1), and EV9 (bit 5) when the comparators are ten bits wide.
pub fn sprite_vstop_from_ctl(ctl: u16, v9: bool) -> i32 {
    let ev9 = if v9 {
        i32::from(ctl & SPRCTL_EV9) << 4
    } else {
        0
    };
    i32::from(ctl >> 8) | (i32::from(ctl & 0x0002) << 7) | ev9
}

const OCS_LORES_BPL_SEQUENCE: [usize; 8] = [8, 4, 6, 2, 7, 3, 5, 1];

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VideoStandard {
    Pal,
    Ntsc,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgnusRevision {
    #[default]
    Ocs,
    Ecs8372Rev4,
    /// The 2 MB ECS Agnus (8375, aka 8372B / "8372 rev 5" in the HRM
    /// identification table).
    Ecs8375,
    /// AGA Alice (8374 rev 3/4).
    AgaAlice,
}

impl AgnusRevision {
    fn chipset_id(self, video_standard: VideoStandard) -> u16 {
        match (self, video_standard) {
            // OCS has one part per standard, and the NTSC one sets bit 4:
            // the AA registers list gives "8361 (regular) or 8370 (fat)
            // (agnus-ntsc) = 10" and "8367 (pal) or 8371 (fat-pal) = 00".
            (Self::Ocs, VideoStandard::Pal) => 0x00,
            (Self::Ocs, VideoStandard::Ntsc) => 0x10,
            // Every ECS Agnus reports the same ID: the HRM's "8372 (Fat-hr)
            // rev 5" = $22 row is a part that apparently never shipped, and the
            // 2 MB Agnus is not distinguishable from the 1 MB one here. $22 is
            // Alice territory -- with it, ShowConfig calls an ECS A3000 an AGA
            // machine. WinUAE/amiberry disable that row too (custom.cpp VPOSR).
            (Self::Ecs8372Rev4 | Self::Ecs8375, VideoStandard::Pal) => 0x20,
            (Self::Ecs8372Rev4 | Self::Ecs8375, VideoStandard::Ntsc) => 0x30,
            // HRM table: "8374 (Alice) rev 3 thru rev 4" = $23 PAL / $33 NTSC.
            (Self::AgaAlice, VideoStandard::Pal) => 0x23,
            (Self::AgaAlice, VideoStandard::Ntsc) => 0x33,
        }
    }

    /// ECS Agnus behaviour (BEAMCON0, DIWHIGH, ECS blitter) is a subset of
    /// Alice's, so AGA reports true here.
    pub fn is_ecs(self) -> bool {
        !matches!(self, Self::Ocs)
    }

    /// Whether the sprite vertical comparators are ten bits wide. The ECS
    /// Agnus and Alice take a tenth start and stop bit from SPRxCTL (SV9,
    /// EV9) so a sprite can sit below line 511 of a programmable scan;
    /// OCS compares nine bits and leaves those CTL bits unused.
    pub fn sprite_v9(self) -> bool {
        self.is_ecs()
    }

    /// Highest chip address this Agnus can drive: the writable DMA pointer
    /// high bits follow the chip's address bus, not the installed RAM.
    /// OCS (8370/8371) stops at 512 KiB, the 8372A at 1 MiB, and the
    /// 8375/8372B and Alice at 2 MiB.
    pub fn dma_addr_capability_mask(self) -> u32 {
        match self {
            Self::Ocs => 0x0007_FFFF,
            Self::Ecs8372Rev4 => 0x000F_FFFF,
            Self::Ecs8375 | Self::AgaAlice => 0x001F_FFFF,
        }
    }

    /// Address bits Agnus decodes for a CPU access inside the chip-RAM
    /// window, given the fitted chip RAM. This is the DMA reach except on
    /// an 8372A board strapped for 512 KiB of chip RAM. The 8372A's A19
    /// input picks its second 512 KiB DRAM bank, and the motherboard wires
    /// that pin to CPU A19 only when the second bank is chip RAM (the 1 MiB
    /// position of JP2 on an A500 rev 6A). In the 512 KiB position the pin
    /// follows CPU A23 instead, which is what places the second bank at
    /// $C00000 as trapdoor RAM. A chip-window access then always reaches
    /// Agnus with A19 low, so the first bank repeats every 512 KiB exactly
    /// as on an OCS machine.
    pub fn cpu_chip_decode_mask(self, fitted_chip_ram: usize) -> u32 {
        if self.second_bank_is_trapdoor(fitted_chip_ram) {
            0x0007_FFFF
        } else {
            self.dma_addr_capability_mask()
        }
    }

    /// Whether Agnus's second DRAM bank is the trapdoor RAM rather than
    /// chip RAM: an 8372A board strapped for 512 KiB of chip RAM (see
    /// [`Self::cpu_chip_decode_mask`]). The strap only rewires the CPU's
    /// path into Agnus; DMA keeps the 8372A's full 1 MiB reach, so a DMA
    /// address with A19 set selects the second bank, which then holds the
    /// trapdoor RAM, or nothing when none is fitted
    /// ([`crate::chipset::dma_ram`]).
    pub fn second_bank_is_trapdoor(self, fitted_chip_ram: usize) -> bool {
        matches!(self, Self::Ecs8372Rev4)
            && fitted_chip_ram <= crate::chipset::dma_ram::DRAM_BANK_BYTES
    }
}

impl VideoStandard {
    /// Lines in a field of the fixed scan. The long-frame latch (LOF)
    /// alone selects the count: BPLCON0.LACE only makes the latch toggle
    /// at each field boundary, so a latch left or written clear outside
    /// interlace runs short fields until something sets it again.
    pub(crate) fn field_lines(self, long_field: bool) -> u32 {
        if long_field {
            self.long_frame_lines()
        } else {
            self.short_frame_lines()
        }
    }

    fn short_frame_lines(self) -> u32 {
        match self {
            Self::Pal => PAL_LINES - 1,
            Self::Ntsc => NTSC_LINES - 1,
        }
    }

    fn long_frame_lines(self) -> u32 {
        match self {
            Self::Pal => PAL_LINES,
            Self::Ntsc => NTSC_LINES,
        }
    }
}

/// Whether a blank window wholly covers a sync pulse. The blank asserts
/// at its first position and clears at its second, wrapping through the
/// line (or frame) origin when the first is not below the second; the
/// pulse is a plain `strt < stop` interval in the same units. A mode's
/// retrace blank encloses its sync pulse (the porches either side), which
/// is what tells it from a blank placed anywhere else on the scan.
pub(crate) fn blank_window_encloses(blank: (u32, u32), sync: (u32, u32)) -> bool {
    let ((strt, stop), (sync_strt, sync_stop)) = (blank, sync);
    if strt < stop {
        strt <= sync_strt && sync_stop <= stop
    } else {
        sync_strt >= strt || sync_stop <= stop
    }
}

/// Overlap of two horizontal windows on a line of `line_cck` colour
/// clocks. Each window asserts at its first position and clears at its
/// second, wrapping through the line origin when the first is not below
/// the second; the result uses the same convention. Two wrapping windows
/// can overlap in two pieces; the longer piece is returned.
fn circular_window_overlap(a: (u32, u32), b: (u32, u32), line_cck: u32) -> Option<(u32, u32)> {
    let contains = |(strt, stop): (u32, u32), pos: u32| {
        if strt < stop {
            pos >= strt && pos < stop
        } else {
            pos >= strt || pos < stop
        }
    };
    let both = |pos: u32| contains(a, pos) && contains(b, pos);
    // Start the walk on a position outside the overlap so that no run
    // straddles the walk's own origin.
    let origin = (0..line_cck).find(|&pos| !both(pos))?;
    let mut best: Option<(u32, u32)> = None;
    let mut run: Option<(u32, u32)> = None;
    for step in 1..=line_cck {
        let pos = (origin + step) % line_cck;
        if both(pos) {
            run = Some(run.map_or((pos, 1), |(start, len)| (start, len + 1)));
        } else if let Some(found) = run.take() {
            if best.is_none_or(|(_, len)| found.1 > len) {
                best = Some(found);
            }
        }
    }
    best.map(|(start, len)| (start, (start + len) % line_cck))
}

fn beamcon0_reset_value(video_standard: VideoStandard) -> u16 {
    match video_standard {
        VideoStandard::Pal => 1 << 5,
        VideoStandard::Ntsc => 0,
    }
}

/// Beam-counter snapshot taken when BPLCON0.ERSY is set with no genlock:
/// VPOSR/VHPOSR read these frozen values until ERSY is cleared.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
struct ErsyFreeze {
    vpos: u32,
    hpos: u32,
    lof: bool,
    lol: bool,
}

#[derive(Default, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct AgnusTick {
    pub new_lines: u32,
    pub new_frames: u32,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Agnus {
    pub vpos: u32,
    pub hpos: u32,
    pub dmacon: u16,
    pub copcon: u16,
    pub lof: bool,
    pub lol: bool,
    /// Copper list 1 address. Programs write the halves via COP1LCH
    /// ($DFF080) and COP1LCL ($DFF082), then trigger with COPJMP1.
    pub cop1lc: u32,
    /// Copper list 2 address. System copper lists can jump here with
    /// COPJMP2; boot ROM display code uses this path for the insert-disk view.
    pub cop2lc: u32,
    /// Color clocks consumed via nudge_hpos that should be deducted
    /// from the next call to advance_by_cck() so total emulated time stays
    /// proportional to instructions executed.
    nudge_cck: u32,
    /// Line/frame crossings accumulated by both nudge_hpos and
    /// advance_by_cck(); returned and reset by advance_by_cck().
    pending_tick: AgnusTick,
    video_standard: VideoStandard,
    /// The board's PAL/NTSC strap, the level the chip samples while reset
    /// is asserted: the N*_P pin on the 8372A, 8375 and Alice, the part
    /// fitted on OCS. BEAMCON0 bit 5 reselects the standard afterwards,
    /// but only until the next reset. `None` comes from a save state
    /// written before the field existed and means the standard in force.
    #[serde(default)]
    board_standard: Option<VideoStandard>,
    revision: AgnusRevision,
    lace: bool,
    beamcon0: u16,
    htotal: u16,
    // ECS Agnus programmable horizontal/vertical sync/blank latches plus the
    // UHRES sprite identifier. All are latched (ECS-gated); the blank windows
    // (HBSTRT/HBSTOP under BLANKEN, VBSTRT/VBSTOP under VARVBEN) and the
    // VARBEAMEN totals are interpreted, while the sync-position latches only
    // affect monitor sync pulses the emulated display always locks to.
    hsstrt: u16,
    hsstop: u16,
    hbstrt: u16,
    hbstop: u16,
    hcenter: u16,
    vtotal: u16,
    vsstrt: u16,
    vsstop: u16,
    vbstrt: u16,
    vbstop: u16,
    sprhdat: u16,
    dma_addr_mask: u32,
    vpos_read_delay: Option<u32>,
    /// BPLCON0.LPEN (bit 3), mirrored in from the bus on BPLCON0 writes:
    /// BPLCON0.ERSY (bit 1) turns the HSYNC/VSYNC pins into inputs for
    /// genlock resynchronization. With no genlock driving the pins the beam
    /// counters stop, so VPOSR/VHPOSR freeze at the position where ERSY was
    /// set. The boot ROM genlock probe relies on this: it sets ERSY,
    /// reads VHPOSR twice and concludes a genlock is present if the counter
    /// still advances (which would wrongly hide the non-genlock programmable
    /// 31 kHz display modes). Copperline has no genlock, so
    /// the readback is frozen while ERSY is set; the internal timing chain
    /// keeps running. TODO: a full model would halt the sync generators and
    /// every beam-derived process, not just the CPU-visible counters.
    ersy_freeze: Option<ErsyFreeze>,
    /// A genlock is attached and supplying sync (`[chipset] genlock`, or a
    /// video-slot card such as the Video Toaster). ERSY then slaves the
    /// beam to that sync instead of stopping it; the external sync is
    /// modelled as running at the machine's own timing, so the counters
    /// stay live.
    #[serde(default)]
    genlock_sync: bool,
    /// the light-pen beam latch lives in Agnus but its enable is a Denise
    /// register bit Agnus snoops off the shared register bus.
    lpen_enabled: bool,
    /// Latched (vpos, hpos) the moment the light-pen pulse arrived. While
    /// LPEN is enabled and a latch is held, VPOSR/VHPOSR read the latch
    /// instead of the live beam.
    lpen_latch: Option<(u32, u32)>,
    /// Whether a pen pulse latched during the current field; re-armed at
    /// every field wrap.
    lpen_triggered_this_field: bool,
    /// Beam position a fitted light pen sees the beam at (see
    /// [`Self::set_light_pen_target`]); the pulse fires as the counters
    /// sweep past it.
    #[serde(default)]
    lpen_target: Option<(u32, u32)>,
    /// HHPOSW latch (ECS). The UHRES dual-mode horizontal counter itself is
    /// not emulated (BEAMCON0.DUAL logs a one-time warning), so HHPOSR reads
    /// back the last written value.
    hhpos: u16,
    /// AGA FMODE ($1FC): bitplane/sprite fetch width. Alice-gated; drives
    /// the bitplane fetch quantum/period, the sprite fetch width, and
    /// SSCAN2 scan doubling. FMODE=0 stays byte-identical to the OCS/ECS
    /// slot timing.
    fmode: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct BitplaneDmaFetchConfig {
    pub revision: AgnusRevision,
    pub dmacon: u16,
    pub bplcon0: u16,
    /// AGA FMODE latch; 0 on OCS/ECS.
    pub fmode: u16,
    pub ddfstrt: u16,
    pub ddfstop: u16,
    /// Bitplane pointer state at `old_hpos`; callers that plan a partial
    /// scanline range should pass pointers already advanced by earlier slots.
    pub bplpt: [u32; 8],
    pub bpl1mod: i16,
    pub bpl2mod: i16,
    pub addr_mask: u32,
    /// BEAMCON0.HARDDIS active: relax the hardwired DDF stop ceiling.
    pub harddis: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct BitplaneDmaFetchSlot {
    pub hpos: u32,
    pub order: u32,
    pub word_idx: usize,
    pub plane: usize,
    pub addr: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct BitplaneDmaFetchPlan {
    pub dma_planes: usize,
    pub words_per_row: usize,
    pub slots: Vec<BitplaneDmaFetchSlot>,
    pub ptrs_after_range: [u32; 8],
    pub line_complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
struct BitplaneDmaFetchTiming {
    hpos: u32,
    order: u32,
    word_idx: usize,
    plane: usize,
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn plan_bitplane_dma_fetches(
    config: BitplaneDmaFetchConfig,
    old_hpos: u32,
    new_hpos: u32,
) -> Option<BitplaneDmaFetchPlan> {
    if config.dmacon & (DMACON_DMAEN | DMACON_BPLEN) != (DMACON_DMAEN | DMACON_BPLEN) {
        return None;
    }
    let dma_planes = bitplane_dma_planes_for_fmode(
        config.bplcon0,
        config.fmode,
        matches!(config.revision, AgnusRevision::AgaAlice),
    );
    if dma_planes == 0 {
        return None;
    }
    let (ddfstart, _ddfstop) = effective_bitplane_ddf_window(
        config.revision,
        config.bplcon0,
        config.ddfstrt,
        config.ddfstop,
        config.harddis,
    )?;
    let ddfstart = u32::from(anchor_bitplane_fetch_start(
        ddfstart,
        bitplane_fetch_unit(config.bplcon0, config.fmode),
    ));
    if new_hpos <= ddfstart {
        return None;
    }

    let words_per_row = bitplane_words_per_row(
        config.revision,
        config.bplcon0,
        config.fmode,
        config.ddfstrt,
        config.ddfstop,
        config.harddis,
    );
    let mut ptrs = config.bplpt;
    let mut slots = Vec::new();
    let timings = bitplane_dma_fetch_timings(
        config.bplcon0,
        config.fmode,
        ddfstart,
        words_per_row,
        dma_planes,
    );
    let last_fetch = timings.last().copied();
    let mut line_complete = false;

    for timing in timings {
        if timing.hpos < old_hpos {
            continue;
        }
        if timing.hpos >= new_hpos {
            break;
        }
        let plane = timing.plane;
        let quantum = bitplane_fetch_quantum(config.fmode) as usize;
        let word_in_fetch = timing.word_idx % quantum;
        slots.push(BitplaneDmaFetchSlot {
            hpos: timing.hpos,
            order: timing.order,
            word_idx: timing.word_idx,
            plane,
            addr: wide_fetch_word_address(ptrs[plane], config.fmode & 0x0003, word_in_fetch)
                & config.addr_mask,
        });
        if word_in_fetch + 1 == quantum {
            ptrs[plane] = ptrs[plane].wrapping_add(2 * quantum as u32) & config.addr_mask;
        }
        if Some(timing) == last_fetch {
            line_complete = true;
        }
    }

    if line_complete {
        apply_bitplane_modulos(
            &mut ptrs,
            dma_planes,
            config.bpl1mod,
            config.bpl2mod,
            config.addr_mask,
        );
    }

    Some(BitplaneDmaFetchPlan {
        dma_planes,
        words_per_row,
        slots,
        ptrs_after_range: ptrs,
        line_complete,
    })
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn bitplane_words_per_row(
    revision: AgnusRevision,
    bplcon0: u16,
    fmode: u16,
    ddfstrt: u16,
    ddfstop: u16,
    harddis: bool,
) -> usize {
    let fallback = if bitplane_shres(bplcon0) {
        1280
    } else if bitplane_hires(bplcon0) {
        640
    } else {
        320
    } / 16;
    let Some((start, stop)) =
        effective_bitplane_ddf_window(revision, bplcon0, ddfstrt, ddfstop, harddis)
    else {
        return fallback;
    };
    let unit = bitplane_fetch_unit(bplcon0, fmode);
    let start = anchor_bitplane_fetch_start(start, unit);
    let blocks = bitplane_fetch_blocks(u32::from(stop - start), unit);
    let words = blocks * (unit / bitplane_fetch_cck_per_word(bplcon0)) as usize;
    words.max(1)
}

/// Whole fetch units run for a DDF window spanning `rel` colour clocks.
/// A DDFSTOP inside a unit stops the fetch only after the unit starting
/// at-or-after it completes, so the partial tail rounds up (CDTV trademark
/// screen, hires $64/$A8 with $28 modulos: 10 units = 20 words/row;
/// truncating fetched 18 and sheared every row). Wide-FMODE units use the
/// same rule; their 16/32-cck unit is longer, but the active lores plane
/// slots are still packed into the first eight cycles of the unit.
pub fn bitplane_fetch_blocks(rel: u32, unit: u32) -> usize {
    (rel.div_ceil(unit) + 1) as usize
}

/// Bitplane fetch starts from the DDFSTRT comparator. The wide-FMODE unit
/// length controls how far the sequencer runs before the next group, but it
/// does not move the first active group back to an absolute unit boundary.
pub fn anchor_bitplane_fetch_start(start: u16, unit: u32) -> u16 {
    let _ = unit;
    start
}

pub(crate) fn bitplane_shres(bplcon0: u16) -> bool {
    bplcon0 & 0x0040 != 0
}

pub(crate) fn bitplane_hires(bplcon0: u16) -> bool {
    bplcon0 & 0x8000 != 0 && !bitplane_shres(bplcon0)
}

pub(crate) fn bitplane_fetch_cck_per_word(bplcon0: u16) -> u32 {
    if bitplane_shres(bplcon0) {
        2
    } else if bitplane_hires(bplcon0) {
        4
    } else {
        8
    }
}

/// AGA FMODE: 16-bit words moved per bitplane fetch (BPL32/BPAGEM).
pub fn bitplane_fetch_quantum(fmode: u16) -> u32 {
    match fmode & 0x0003 {
        0 => 1,
        3 => 4,
        _ => 2,
    }
}

/// Address driven for one word inside an AGA wide fetch. Alice supplies the
/// low address bits from the fetch phase instead of incrementing the complete
/// pointer. Consequently an unaligned pointer aliases words within the fetch,
/// and page mode (`10`) reads the first word twice while still advancing the
/// pointer by the full 32-bit fetch width.
pub(crate) fn wide_fetch_word_address(ptr: u32, mode: u16, word: usize) -> u32 {
    match mode & 0x0003 {
        0 => ptr,
        1 | 3 => ptr | (2 * word as u32),
        2 => ptr,
        _ => unreachable!(),
    }
}

/// Colour clocks between successive fetches of one plane.
pub(crate) fn bitplane_fetch_period(bplcon0: u16, fmode: u16) -> u32 {
    bitplane_fetch_cck_per_word(bplcon0) * bitplane_fetch_quantum(fmode)
}

/// The DDF block quantum in colour clocks: the fetch sequencer always
/// completes a whole unit. 8 cck at FMODE=0 (the classic block), growing
/// with the fetch width when the per-plane period exceeds it (lores 16/32,
/// hires 16 at FMODE=3).
pub(crate) fn bitplane_fetch_unit(bplcon0: u16, fmode: u16) -> u32 {
    bitplane_fetch_period(bplcon0, fmode).max(8)
}

pub(crate) fn ddf_register_mask(revision: AgnusRevision) -> u16 {
    if matches!(revision, AgnusRevision::Ocs) {
        0x00FC
    } else {
        0x00FE
    }
}

pub fn effective_bitplane_ddf_start_hpos(revision: AgnusRevision, bplcon0: u16, raw: u16) -> u16 {
    let _ = bplcon0;
    raw & ddf_register_mask(revision)
}

pub fn effective_bitplane_ddf_stop_hpos(revision: AgnusRevision, bplcon0: u16, raw: u16) -> u16 {
    let _ = bplcon0;
    raw & ddf_register_mask(revision)
}

/// The value-range view of one line's bitplane fetch run: the DDF start
/// and the position the run stops at, or `None` when no run starts.
///
/// A DDFSTOP comparator that fires before the DDFSTRT match on the line
/// finds no run up, and the stop flop only latches while a run is up, so it
/// cannot stop the run DDFSTRT then starts: that run ends at the hardwired
/// stop (RHW) instead, as in the flop walk (`chipset::ddf_sequencer`,
/// vAmiga's `processSignal`). A DDFSTOP above $FF aliases below the start
/// through the register mask and behaves the same way.
///
/// TODO: an ECS Agnus or AGA Alice also latches BPHSTART across the line
/// end, and SHW at $18 restarts a run from that latch. A DDFSTOP at or below
/// $18 clears the latch first, leaving the single DDFSTRT run modelled here,
/// but a DDFSTOP between $18 and DDFSTRT ends the restarted run instead: the
/// line fetches $18..DDFSTOP and DDFSTRT..$D8 (vAmigaTS Agnus/DDF/hwstop2,
/// whose A500 ECS and A1200 photos agree). This single window keeps only the
/// DDFSTRT run. The flop walk has both at FMODE=0 (`bus::ddf_line`); wide
/// FMODE needs that walk to replace this view.
pub fn effective_bitplane_ddf_window(
    revision: AgnusRevision,
    bplcon0: u16,
    ddfstrt: u16,
    ddfstop: u16,
    harddis: bool,
) -> Option<(u16, u16)> {
    let (hard_start, hard_stop) = ddf_hard_bounds(harddis);
    let start = effective_bitplane_ddf_start_hpos(revision, bplcon0, ddfstrt);
    let mut stop = effective_bitplane_ddf_stop_hpos(revision, bplcon0, ddfstop);
    if start == 0 || start > hard_stop {
        return None;
    }
    if stop < start || (matches!(revision, AgnusRevision::Ocs) && stop == start) {
        stop = hard_stop;
    }
    let start = start.max(hard_start);
    let stop = stop.min(hard_stop);
    (stop >= start).then_some((start, stop))
}

pub fn sprite_dma_disabled_by_bitplane_ddf(
    sprite: usize,
    revision: AgnusRevision,
    bplcon0: u16,
    fmode: u16,
    dmacon: u16,
    ddfstrt: u16,
    ddfstop: u16,
    harddis: bool,
) -> bool {
    if sprite != 7 || dmacon & (DMACON_DMAEN | DMACON_BPLEN) != (DMACON_DMAEN | DMACON_BPLEN) {
        return false;
    }
    if bitplane_dma_planes_for_fmode(bplcon0, fmode, matches!(revision, AgnusRevision::AgaAlice))
        == 0
    {
        return false;
    }
    let Some((ddfstart, ddfstop)) =
        effective_bitplane_ddf_window(revision, bplcon0, ddfstrt, ddfstop, harddis)
    else {
        return false;
    };
    let unit = bitplane_fetch_unit(bplcon0, fmode);
    let ddfstart = u32::from(anchor_bitplane_fetch_start(ddfstart, unit));
    let blocks = bitplane_fetch_blocks(u32::from(ddfstop) - ddfstart, unit) as u32;
    let last_block_start = ddfstart + blocks.saturating_sub(1) * unit;
    let sprite7_block_start = 0x0030;
    ddfstart < sprite7_block_start
        && last_block_start >= sprite7_block_start
        && (sprite7_block_start - ddfstart).is_multiple_of(unit)
}

pub fn bitplane_dma_planes(bplcon0: u16, aga: bool) -> usize {
    let code = ((bplcon0 >> 12) & 0x0007) as usize;
    if aga {
        // Alice: BPU3 (bit 4) requests 8 planes, overriding BPU2-0; the
        // OCS lowres BPU=7 overfetch quirk does not apply.
        return if bplcon0 & 0x0010 != 0 { 8 } else { code };
    }
    // OCS/ECS fetch-unit table (hardware-verified: the invplanes1 A500
    // photo shows no fetch at all for hi-res BPU>4): lo-res BPU=7 is the
    // overprogrammed 4-plane fetch, hi-res schedules at most 4 plane
    // streams (BPU 5-7 fetch nothing), SHRES at most 2 (BPU 3-7 fetch
    // nothing).
    if bitplane_shres(bplcon0) {
        if code <= 2 {
            code
        } else {
            0
        }
    } else if bitplane_hires(bplcon0) {
        if code <= 4 {
            code
        } else {
            0
        }
    } else if code == 7 {
        4
    } else {
        code
    }
}

/// Fetchable bitplane streams for the selected resolution and AGA fetch mode.
/// Lisa can display eight BPLDAT latches in every resolution, but Alice's DMA
/// table has narrower ceilings at the lower fetch widths. Like OCS/ECS
/// overprogramming, requesting more than the table can schedule disables the
/// bitplane fetch rather than clamping it.
pub fn bitplane_dma_planes_for_fmode(bplcon0: u16, fmode: u16, aga: bool) -> usize {
    let planes = bitplane_dma_planes(bplcon0, aga);
    if !aga {
        return planes;
    }

    let mode = fmode & 0x0003;
    let max = if bitplane_shres(bplcon0) {
        match mode {
            0 => 2,
            1 | 2 => 4,
            3 => 8,
            _ => unreachable!(),
        }
    } else if bitplane_hires(bplcon0) && mode == 0 {
        4
    } else {
        8
    };
    if planes <= max {
        planes
    } else {
        0
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn bitplane_dma_fetch_timings(
    bplcon0: u16,
    fmode: u16,
    ddfstart: u32,
    words_per_row: usize,
    dma_planes: usize,
) -> Vec<BitplaneDmaFetchTiming> {
    let mut timings = Vec::new();
    for word_idx in 0..words_per_row {
        for plane in 0..dma_planes.min(8) {
            timings.push(BitplaneDmaFetchTiming {
                hpos: bitplane_fetch_slot_hpos(bplcon0, fmode, ddfstart, word_idx, plane),
                order: bitplane_fetch_order(bplcon0, plane),
                word_idx,
                plane,
            });
        }
    }
    timings.sort_by_key(|timing| (timing.hpos, timing.order, timing.word_idx));
    timings
}

/// Colour clock of the DMA slot fetching word `word_idx` of `plane`'s row
/// on a line whose fetch starts at `ddfstart`. FMODE>0 moves `quantum`
/// consecutive words per slot, so the words of one group share it; lores
/// keeps the OCS slot sequence packed into the first eight cycles of the
/// (possibly wider) fetch unit.
fn bitplane_fetch_slot_hpos(
    bplcon0: u16,
    fmode: u16,
    ddfstart: u32,
    word_idx: usize,
    plane: usize,
) -> u32 {
    let group = word_idx as u32 / bitplane_fetch_quantum(fmode);
    if bitplane_hires(bplcon0) || bitplane_shres(bplcon0) {
        ddfstart + group * bitplane_fetch_period(bplcon0, fmode)
    } else {
        ddfstart
            + group * bitplane_fetch_unit(bplcon0, fmode)
            + bitplane_fetch_order(bplcon0, plane)
    }
}

/// How far one line's bitplane DMA has got when a register write lands at
/// `hpos`, on the slots `plan_bitplane_dma_fetches` fetches from: the words
/// of `plane`'s row already fetched (a write on a slot's own colour clock
/// lands ahead of that fetch) and whether the end-of-row modulos, which
/// every plane takes with the line's last fetch, have been added. A
/// BPLxPT write merges into the counter at exactly this point, so later
/// fetches and the modulo continue from the written address.
pub fn bitplane_dma_line_progress(
    bplcon0: u16,
    fmode: u16,
    ddfstart: u32,
    words_per_row: usize,
    dma_planes: usize,
    plane: usize,
    hpos: u32,
) -> (usize, bool) {
    let fetched = (0..words_per_row)
        .take_while(|&word| bitplane_fetch_slot_hpos(bplcon0, fmode, ddfstart, word, plane) < hpos)
        .count();
    let last_fetch = words_per_row.checked_sub(1).and_then(|last_word| {
        (0..dma_planes.min(8))
            .map(|p| bitplane_fetch_slot_hpos(bplcon0, fmode, ddfstart, last_word, p))
            .max()
    });
    (fetched, last_fetch.is_some_and(|last| last < hpos))
}

pub(crate) fn bitplane_fetch_order(bplcon0: u16, plane: usize) -> u32 {
    if bitplane_hires(bplcon0) || bitplane_shres(bplcon0) {
        return plane as u32;
    }

    let plane_num = plane + 1;
    OCS_LORES_BPL_SEQUENCE
        .iter()
        .position(|&candidate| candidate == plane_num)
        .unwrap_or(7) as u32
}

#[cfg_attr(not(test), allow(dead_code))]
fn apply_bitplane_modulos(
    ptrs: &mut [u32; 8],
    dma_planes: usize,
    bpl1mod: i16,
    bpl2mod: i16,
    addr_mask: u32,
) {
    for (plane, ptr) in ptrs.iter_mut().enumerate().take(dma_planes.min(8)) {
        let modulo = if plane & 1 == 0 { bpl1mod } else { bpl2mod };
        *ptr = ((*ptr as i64).wrapping_add(modulo as i64) as u32) & addr_mask;
    }
}

impl Default for Agnus {
    fn default() -> Self {
        Self::new()
    }
}

impl Agnus {
    pub fn new() -> Self {
        Self::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ocs)
    }

    #[cfg(test)]
    pub fn with_video_standard(video_standard: VideoStandard) -> Self {
        Self::with_video_standard_and_revision(video_standard, AgnusRevision::Ocs)
    }

    pub fn with_video_standard_and_revision(
        video_standard: VideoStandard,
        revision: AgnusRevision,
    ) -> Self {
        Self {
            vpos: 0,
            hpos: 0,
            dmacon: 0,
            copcon: 0,
            lof: true,
            lol: false,
            cop1lc: 0,
            cop2lc: 0,
            nudge_cck: 0,
            pending_tick: AgnusTick::default(),
            video_standard,
            board_standard: Some(video_standard),
            revision,
            lace: false,
            beamcon0: beamcon0_reset_value(video_standard),
            htotal: DEFAULT_HTOTAL,
            hsstrt: 0,
            hsstop: 0,
            hbstrt: 0,
            hbstop: 0,
            hcenter: 0,
            vtotal: 0,
            vsstrt: 0,
            vsstop: 0,
            vbstrt: 0,
            vbstop: 0,
            sprhdat: 0,
            dma_addr_mask: 0x001F_FFFF,
            vpos_read_delay: None,
            ersy_freeze: None,
            genlock_sync: false,
            lpen_enabled: false,
            lpen_latch: None,
            lpen_triggered_this_field: false,
            lpen_target: None,
            hhpos: 0,
            fmode: 0,
        }
    }

    pub fn video_standard(&self) -> VideoStandard {
        self.video_standard
    }

    /// The standard the board straps the chip to, which a reset returns
    /// it to whatever BEAMCON0 selected in the meantime: "During reset, if
    /// N*_P is low, the device powers-up in NTSC mode; if N*_P is high, it
    /// powers-up in PAL mode ... PAL or NTSC modes may be reselected after
    /// power-up by writing the desired value in the BEAMCON0 register, bit
    /// 5" (Alice specification, pin description).
    pub fn board_video_standard(&self) -> VideoStandard {
        self.board_standard.unwrap_or(self.video_standard)
    }

    /// Give a state saved before the strap was recorded the standard of the
    /// machine it describes. The beam keeps the standard it was saved
    /// running; only the next reset consults the strap.
    pub fn seed_board_standard(&mut self, standard: VideoStandard) {
        self.board_standard.get_or_insert(standard);
    }

    /// Leave the strap unrecorded, as a state from before the field reads.
    #[cfg(test)]
    pub(crate) fn forget_board_standard(&mut self) {
        self.board_standard = None;
    }

    pub fn revision(&self) -> AgnusRevision {
        self.revision
    }

    pub fn set_revision(&mut self, revision: AgnusRevision) {
        self.revision = revision;
    }

    pub fn set_dma_addr_mask(&mut self, mask: u32) {
        self.dma_addr_mask = mask | 1;
        let ptr_mask = self.dma_ptr_mask();
        self.cop1lc &= ptr_mask;
        self.cop2lc &= ptr_mask;
    }

    /// Host/config entry point: authoritatively select the standard, which
    /// also rewrites the BEAMCON0 PAL bit to match. This is the board
    /// strap, so it is also what the next reset comes back to.
    pub fn set_video_standard(&mut self, video_standard: VideoStandard) {
        self.board_standard = Some(video_standard);
        self.beamcon0 =
            (self.beamcon0 & !(1 << 5)) | (beamcon0_reset_value(video_standard) & (1 << 5));
        self.apply_video_standard(video_standard);
    }

    /// Switch the active standard and re-clamp the beam, without touching the
    /// BEAMCON0 PAL bit. Shared by the host path and the ECS BEAMCON0 write
    /// path (where the program's just-written PAL bit must be preserved).
    fn apply_video_standard(&mut self, video_standard: VideoStandard) {
        self.video_standard = video_standard;
        if !matches!(video_standard, VideoStandard::Ntsc) {
            self.lol = false;
        }
        self.vpos = self.vpos.min(self.current_frame_lines().saturating_sub(1));
        self.hpos = self.hpos.min(self.current_line_cck().saturating_sub(1));
        self.vpos_read_delay = self
            .vpos_read_delay
            .map(|vpos| vpos.min(self.current_frame_lines().saturating_sub(1)));
    }

    pub fn set_lace(&mut self, lace: bool) {
        self.lace = lace;
        self.vpos = self.vpos.min(self.current_frame_lines().saturating_sub(1));
        self.vpos_read_delay = self
            .vpos_read_delay
            .map(|vpos| vpos.min(self.current_frame_lines().saturating_sub(1)));
    }

    pub fn current_frame_lines(&self) -> u32 {
        // VARBEAMEN programmable totals drive the beam entirely and replace
        // the fixed PAL/NTSC counts; interlace still lengthens the long
        // field by a line (see `programmable_frame_lines`).
        if self.beam_is_programmable() {
            return self.programmable_field_lines();
        }
        self.video_standard.field_lines(self.lof)
    }

    /// The long field's line count: the longer of the two alternating
    /// fields under interlace, and what a non-interlaced fixed scan runs
    /// every field while the long-frame latch holds its power-on state.
    /// Software that leaves the latch clear outside interlace runs one line
    /// less per field; the frontends' refresh rate deliberately does not
    /// follow that, so a program rewriting VPOSW cannot make a frontend
    /// renegotiate its timing every field.
    pub fn nominal_frame_lines(&self) -> u32 {
        if let Some(short) = self.programmable_short_field_lines() {
            return short + u32::from(self.lace);
        }
        self.video_standard.long_frame_lines()
    }

    /// Mean colour clocks per video field for a frontend's refresh rate.
    /// Interlace alternates long/short fields, on a programmable scan as
    /// on a fixed one; NTSC can also alternate line lengths.
    pub fn nominal_frame_cck(&self) -> f64 {
        let lines = f64::from(self.nominal_frame_lines()) - if self.lace { 0.5 } else { 0.0 };
        let line = if self.long_line_toggles() {
            f64::from(self.line_cck_for(false) + self.line_cck_for(true)) / 2.0
        } else {
            f64::from(self.current_line_cck())
        };
        lines * line
    }

    pub fn current_line_cck(&self) -> u32 {
        self.line_cck_for(self.lol)
    }

    /// Color clocks for a line given the long-line (`lol`) state. Single owner
    /// of the programmable-vs-227/228 selection; every beam-walk path (live
    /// advance, the frame/line deadlines, and the bus Copper-prediction clone)
    /// routes through this so they cannot drift. A long line is one colour
    /// clock longer than a short one on a programmable scan too: STRLONG
    /// marks "lines with long counts (228 - NTSC, HTOTAL+2 - VARBEAMEN=1
    /// hires chips only)" (AA register list).
    pub(crate) fn line_cck_for(&self, lol: bool) -> u32 {
        if self.beam_is_programmable() {
            return self.programmable_line_cck_for(lol);
        }
        if matches!(self.video_standard, VideoStandard::Ntsc) && lol {
            NTSC_LONG_COLORCLOCKS_PER_LINE
        } else {
            COLORCLOCKS_PER_LINE
        }
    }

    /// ECS Agnus or Alice with BEAMCON0.VARBEAMEN: HTOTAL and VTOTAL size
    /// the scan. The beam loop asks on every colour clock, and on a fixed
    /// PAL or NTSC scan this one test is all it should pay: the
    /// programmable arithmetic stays out of line so the compiler cannot
    /// fold it into the common path as unconditional work.
    #[inline]
    fn beam_is_programmable(&self) -> bool {
        self.beamcon0 & BEAMCON0_VARBEAMEN != 0 && self.revision.is_ecs()
    }

    #[cold]
    #[inline(never)]
    fn programmable_line_cck_for(&self, lol: bool) -> u32 {
        let long = matches!(self.video_standard, VideoStandard::Ntsc) && lol;
        u32::from(self.htotal).saturating_add(1).max(1) + u32::from(long)
    }

    #[cold]
    #[inline(never)]
    fn programmable_field_lines(&self) -> u32 {
        u32::from(self.vtotal).saturating_add(1).max(1) + u32::from(self.lace && self.lof)
    }

    /// Whether lines alternate long/short: with the PAL decodes off (an
    /// NTSC part, or BEAMCON0.PAL clear on ECS/AGA) and LOLDIS clear. A
    /// programmable beam does not stop the toggle by itself -- "in
    /// variable beam counter mode this bit [LOLDIS] disables the long
    /// line/short line toggle" (AA register list, BEAMCON0) -- which is
    /// why the programmable display modes set LOLDIS.
    pub(crate) fn long_line_toggles(&self) -> bool {
        matches!(self.video_standard, VideoStandard::Ntsc) && !self.loldis_active()
    }

    fn loldis_active(&self) -> bool {
        self.revision.is_ecs() && self.beamcon0 & BEAMCON0_LOLDIS != 0
    }

    /// The programmed horizontal sync pulse (HSSTRT..HSSTOP, colour
    /// clocks) of a VARBEAMEN scan whose sync generator is under
    /// programmable control, or None when the mode leaves sync on the
    /// hardware defaults or programs a degenerate pulse.
    pub fn programmable_hsync_window(&self) -> Option<(u32, u32)> {
        const BEAMCON0_VARHSYEN: u16 = 1 << 8;
        if !self.revision.is_ecs()
            || self.beamcon0 & BEAMCON0_VARBEAMEN == 0
            || self.beamcon0 & BEAMCON0_VARHSYEN == 0
        {
            return None;
        }
        let strt = u32::from(self.hsstrt);
        let stop = u32::from(self.hsstop);
        (strt < stop && stop <= u32::from(self.htotal)).then_some((strt, stop))
    }

    /// The programmed vertical sync pulse (VSSTRT..VSSTOP, lines) of a
    /// VARBEAMEN scan whose vertical sync generator is under programmable
    /// control, or None when the mode leaves sync on the hardware defaults
    /// or programs a degenerate pulse.
    pub fn programmable_vsync_window(&self) -> Option<(u32, u32)> {
        const BEAMCON0_VARVSYEN: u16 = 1 << 9;
        if !self.revision.is_ecs()
            || self.beamcon0 & BEAMCON0_VARBEAMEN == 0
            || self.beamcon0 & BEAMCON0_VARVSYEN == 0
        {
            return None;
        }
        let strt = u32::from(self.vsstrt);
        let stop = u32::from(self.vsstop);
        (strt < stop && stop <= u32::from(self.vtotal)).then_some((strt, stop))
    }

    pub fn programmable_line_cck(&self) -> Option<u32> {
        if !self.revision.is_ecs() || self.beamcon0 & BEAMCON0_VARBEAMEN == 0 {
            return None;
        }
        Some(u32::from(self.htotal).saturating_add(1).max(1))
    }

    /// Height of the current field of a programmable scan, when ECS and
    /// VARBEAMEN are set; otherwise None and the fixed PAL/NTSC frame
    /// counts apply. VTOTAL is "the line number to reset the counter, so
    /// there's this many + 1 in a field. The exception is if the LACE bit
    /// is set (BPLCON0), in which case every other field is this many +2
    /// & the short field is this many + 1" (AA register list, VTOTAL):
    /// the long field of an interlaced programmable scan runs one line
    /// past VTOTAL, which is what offsets the two fields by half a line.
    ///
    /// TODO: WinUAE ends the field at VTOTAL + 1 + LOF whatever LACE says,
    /// so a non-interlaced scan with the long-field latch set would also
    /// run VTOTAL + 2 lines. The register list words it as an interlace
    /// exception ("all fields are short if LACE=0"), and that is what is
    /// modelled until a hardware measurement settles the held-latch case.
    pub fn programmable_frame_lines(&self) -> Option<u32> {
        let short = self.programmable_short_field_lines()?;
        Some(short + u32::from(self.lace && self.lof))
    }

    /// VTOTAL + 1, the short field of a programmable scan.
    fn programmable_short_field_lines(&self) -> Option<u32> {
        if !self.revision.is_ecs() || self.beamcon0 & BEAMCON0_VARBEAMEN == 0 {
            return None;
        }
        Some(u32::from(self.vtotal).saturating_add(1).max(1))
    }

    /// ECS programmable vertical blanking: with VARVBEN set the composite
    /// vertical blank runs from VBSTRT to VBSTOP (comparator semantics: blank
    /// asserts on the VBSTRT line and clears on the VBSTOP line, wrapping
    /// through the frame top when VBSTRT >= VBSTOP). A degenerate equal pair
    /// produces no programmable blanking.
    pub fn programmable_vertical_blank(&self) -> Option<(u32, u32)> {
        if !self.revision.is_ecs()
            || self.beamcon0 & BEAMCON0_VARVBEN == 0
            || self.vbstrt == self.vbstop
        {
            return None;
        }
        Some((u32::from(self.vbstrt), u32::from(self.vbstop)))
    }

    /// The visible window of a programmable (VARBEAMEN) frame as
    /// (first visible line, visible line count). The programmable vertical
    /// blank asserts on the VBSTRT line and clears on VBSTOP, so the
    /// visible region runs from VBSTOP to VBSTRT, wrapping through the
    /// frame top; the count is the wrapped distance. With VARVBEN off (or
    /// a degenerate window) the whole frame is visible. None on
    /// fixed-geometry (non-VARBEAMEN) frames.
    pub fn programmable_visible_window(&self) -> Option<(u32, u32)> {
        let frame_lines = self.programmable_frame_lines()?;
        Some(
            self.programmable_unblanked_window()
                .unwrap_or((0, frame_lines)),
        )
    }

    /// The part of [`Self::programmable_visible_window`] a programmed
    /// vertical blank defines: (VBSTOP, lines to VBSTRT), or None when the
    /// frame is not VARBEAMEN, VARVBEN is off, the window is degenerate,
    /// or the blank never clears inside the frame (then the whole frame
    /// is visible rather than none of it).
    pub fn programmable_unblanked_window(&self) -> Option<(u32, u32)> {
        self.programmable_unblanked_window_for(self.programmable_frame_lines()?)
    }

    /// [`Self::programmable_unblanked_window`] for a field of
    /// `frame_lines` lines under the programmed blank, so the two fields
    /// of an interlaced scan can be compared whichever one is current.
    pub fn programmable_unblanked_window_for(&self, frame_lines: u32) -> Option<(u32, u32)> {
        let (vbstrt, vbstop) = self.programmable_vertical_blank()?;
        if vbstop >= frame_lines {
            return None;
        }
        let lines = if vbstrt > vbstop {
            vbstrt - vbstop
        } else {
            frame_lines - vbstop + vbstrt
        };
        Some((vbstop, lines.clamp(1, frame_lines)))
    }

    /// ECS programmable horizontal blanking: with BLANKEN set the blanking
    /// output follows HBSTRT..HBSTOP (in colour clocks, same comparator and
    /// wrap semantics as the vertical window).
    pub fn programmable_horizontal_blank(&self) -> Option<(u32, u32)> {
        if !self.revision.is_ecs()
            || self.beamcon0 & BEAMCON0_BLANKEN == 0
            || self.hbstrt == self.hbstop
        {
            return None;
        }
        Some((u32::from(self.hbstrt), u32::from(self.hbstop)))
    }

    /// The horizontal window Agnus's CSY* pin holds active, in colour
    /// clocks, for an ECS Denise that takes its blanking from that pin
    /// (BPLCON3.EXTBLKEN): None when the pin's pulse cannot reach the
    /// picture.
    ///
    /// With BEAMCON0.BLANKEN the pin carries composite blank, so the
    /// window is HBSTRT..HBSTOP. Without it the pin carries composite
    /// sync and Denise blanks for the sync pulse alone: the programmed
    /// pulse HSSTRT..HSSTOP under VARCSYEN, otherwise the hardwired one,
    /// which lies wholly inside the fixed horizontal blank and so hides
    /// nothing a display shows. With BLANKEN and VARCSYEN both set the
    /// pin is active only where the blank window and the programmed sync
    /// pulse overlap (WinUAE check_vidsyncs).
    ///
    /// The pin's vertical component (programmed vertical blank, sync
    /// serration and equalisation) is not part of this window.
    pub fn csy_pin_blank_window(&self) -> Option<(u32, u32)> {
        if !self.revision.is_ecs() {
            return None;
        }
        let blank = (self.hbstrt != self.hbstop)
            .then_some((u32::from(self.hbstrt), u32::from(self.hbstop)));
        let sync = (self.hsstrt != self.hsstop)
            .then_some((u32::from(self.hsstrt), u32::from(self.hsstop)));
        match (
            self.beamcon0 & BEAMCON0_BLANKEN != 0,
            self.beamcon0 & BEAMCON0_VARCSYEN != 0,
        ) {
            (true, false) => blank,
            (false, true) => sync,
            (true, true) => {
                let (blank, sync) = (blank?, sync?);
                circular_window_overlap(blank, sync, self.current_line_cck())
            }
            (false, false) => None,
        }
    }

    /// Colour clocks until the vertical counter wraps: the rest of this
    /// line, then every whole line left in the field. The bus arbiter asks
    /// on every quantum, so this is the sum in closed form, not a walk down
    /// the remaining lines.
    pub fn cck_until_next_frame(&self) -> u32 {
        let first = self.line_cck_for(self.lol).saturating_sub(self.hpos).max(1);
        let following = self
            .current_frame_lines()
            .saturating_sub(self.vpos.saturating_add(1));
        let rest = if following == 0 {
            0
        } else if self.long_line_toggles() {
            // The line after this one has the other length, and they
            // alternate from there.
            let long_lines = if self.lol {
                following / 2
            } else {
                following.div_ceil(2)
            };
            (following - long_lines) * self.line_cck_for(false)
                + long_lines * self.line_cck_for(true)
        } else {
            following * self.line_cck_for(self.lol)
        };
        self.nudge_cck.saturating_add(first).saturating_add(rest)
    }

    pub fn cck_until_line_start(&self, target_vpos: u32) -> Option<u32> {
        if target_vpos >= self.current_frame_lines() || self.vpos >= target_vpos {
            return None;
        }

        self.cck_until_line_ticks(target_vpos - self.vpos)
    }

    pub fn cck_until_line_ticks(&self, lines: u32) -> Option<u32> {
        if lines == 0 {
            return None;
        }
        let current_line = self.current_line_cck();
        let first_line = current_line.saturating_sub(self.hpos).max(1);
        let remaining_lines = lines.saturating_sub(1);
        let following = if self.long_line_toggles() {
            let starts_long = !self.lol;
            let long_lines = if starts_long {
                remaining_lines.div_ceil(2)
            } else {
                remaining_lines / 2
            };
            let short_cck = self.line_cck_for(false);
            let long_extra = self.line_cck_for(true) - short_cck;
            u64::from(remaining_lines)
                .saturating_mul(u64::from(short_cck))
                .saturating_add(u64::from(long_lines).saturating_mul(u64::from(long_extra)))
        } else {
            // Uniform line length: PAL, LOLDIS, or programmable VARBEAMEN.
            u64::from(remaining_lines).saturating_mul(u64::from(current_line))
        };
        let cck = u64::from(self.nudge_cck)
            .saturating_add(u64::from(first_line))
            .saturating_add(following);
        Some(cck.min(u64::from(u32::MAX)) as u32)
    }

    pub fn set_cop1lc_high(&mut self, val: u16) {
        self.cop1lc =
            ((self.cop1lc & 0x0000_FFFF) | ((val as u32 & 0x001F) << 16)) & self.dma_ptr_mask();
    }
    pub fn set_cop1lc_low(&mut self, val: u16) {
        self.cop1lc = ((self.cop1lc & 0x00FF_0000) | (val as u32 & 0xFFFE)) & self.dma_ptr_mask();
    }
    pub fn set_cop2lc_high(&mut self, val: u16) {
        self.cop2lc =
            ((self.cop2lc & 0x0000_FFFF) | ((val as u32 & 0x001F) << 16)) & self.dma_ptr_mask();
    }
    pub fn set_cop2lc_low(&mut self, val: u16) {
        self.cop2lc = ((self.cop2lc & 0x00FF_0000) | (val as u32 & 0xFFFE)) & self.dma_ptr_mask();
    }

    fn dma_ptr_mask(&self) -> u32 {
        self.dma_addr_mask & !1
    }

    /// Advance the raster beam by the given number of color clocks.
    /// Returns counts of how many scanlines and frames crossed during
    /// the advance, so the caller can clock CIA-B TOD per HSYNC and
    /// CIA-A TOD per VSYNC.
    pub fn advance_by_cck(&mut self, target_cck: u32) -> AgnusTick {
        let remaining = if self.nudge_cck > target_cck {
            self.nudge_cck -= target_cck;
            0
        } else {
            let remaining = target_cck - self.nudge_cck;
            self.nudge_cck = 0;
            remaining
        };
        self.advance_cck(remaining);
        std::mem::take(&mut self.pending_tick)
    }

    /// Bump hpos by ~one MMIO-read's worth of color clocks. Kept for
    /// the nudge-debt unit test; live CPU/custom access timing now
    /// advances through the chip-bus arbiter instead.
    #[cfg(test)]
    pub fn nudge_hpos(&mut self) {
        const NUDGE_CCK: u32 = 2;
        self.advance_cck(NUDGE_CCK);
        self.nudge_cck = self.nudge_cck.saturating_add(NUDGE_CCK);
    }

    /// `advance_by_cck` for a step that ends inside the line it began on with
    /// no light pen aimed: only the horizontal counter moves. Returns false,
    /// having changed nothing, for any other step.
    #[inline]
    pub(crate) fn advance_within_line(&mut self, cck: u32) -> bool {
        let hpos = self.hpos + cck;
        if hpos >= self.current_line_cck() || self.nudge_cck != 0 || self.lpen_target.is_some() {
            return false;
        }
        self.hpos = hpos;
        if hpos >= 2 {
            self.vpos_read_delay = None;
        }
        true
    }

    fn advance_cck(&mut self, mut cck: u32) {
        while cck > 0 {
            let line_cck = self.current_line_cck();
            let remaining_line = line_cck.saturating_sub(self.hpos).max(1);
            if cck < remaining_line {
                self.light_pen_sweep(self.hpos, self.hpos + cck);
                self.hpos += cck;
                if self.hpos >= 2 {
                    self.vpos_read_delay = None;
                }
                return;
            }

            cck -= remaining_line;
            self.light_pen_sweep(self.hpos, line_cck);
            self.hpos = 0;
            let previous_vpos = self.vpos;
            self.vpos += 1;
            self.advance_long_line_state();
            self.pending_tick.new_lines += 1;
            // The pen sitting at the very start of the new line: the
            // sweeps above cover (from, to], never colour clock 0.
            if self.lpen_target == Some((self.vpos, 0)) {
                self.trigger_light_pen_at(self.vpos, 0);
            }
            if self.vpos >= self.current_frame_lines() {
                self.vpos = 0;
                self.pending_tick.new_frames += 1;
                // Field wrap re-arms the light-pen latch. If the pen was
                // enabled but never pulsed, the latch freezes the end-of-field
                // position so polling software reads a stable out-of-range
                // value instead of the live beam (HRM "no light pen pulse"
                // behaviour).
                if self.lpen_enabled && !self.lpen_triggered_this_field {
                    self.lpen_latch = Some((previous_vpos, line_cck.saturating_sub(1)));
                }
                self.lpen_triggered_this_field = false;
            }
            self.vpos_read_delay = Some(previous_vpos);
        }
    }

    /// Advance the long-frame latch at a field boundary. Agnus auto-toggles
    /// LOF only while BPLCON0 LACE is set; outside interlace the latch keeps
    /// its value (power-on state is set, so a progressive display runs all
    /// long frames and reads LOF=1 in VPOSR; a latch written clear through
    /// VPOSW, or left clear when interlace ends on a short field, persists
    /// and runs short frames). The absolute phase matters: holding LOF set through
    /// progressive frames means the first field after software enables LACE
    /// toggles to a SHORT field, as on real hardware. The previous model
    /// forced LOF low between laced sequences, which started every laced
    /// sequence on a long field and inverted the field phase against real
    /// hardware from then on.
    pub fn update_interlace_long_frame(&mut self, lace: bool) {
        self.set_lace(lace);
        if lace {
            self.lof = !self.lof;
        }
    }

    fn advance_long_line_state(&mut self) {
        if self.long_line_toggles() {
            self.lol = !self.lol;
        } else {
            self.lol = false;
        }
    }

    /// Bit 15 of DMACON writes is the SET/CLR flag. 1 = set the bits
    /// listed in low 15, 0 = clear them. Bits above BLTPRI are derived
    /// status or unused bits and do not latch in the control register.
    pub fn write_dmacon(&mut self, val: u16) {
        let bits = val & 0x07FF;
        if val & 0x8000 != 0 {
            self.dmacon |= bits;
        } else {
            self.dmacon &= !bits;
        }
    }

    /// The vertical counter bits above V7 that VPOSR reads and VPOSW
    /// writes, as a mask over `vpos >> 8`: V8 alone on OCS, V10-V8 on an
    /// ECS Agnus or Alice, whose counter is eleven bits wide for the
    /// programmable scan rates.
    fn vpos_high_mask(&self) -> u32 {
        if self.revision.is_ecs() {
            0x7
        } else {
            0x1
        }
    }

    /// Read VPOSR: top byte is {LOF, chipset_id}, low byte is
    /// {LOL, 4'b0, V10, V9, V8}, with V10 and V9 present only on an ECS
    /// Agnus or Alice. They are the top bits of the same vertical counter
    /// VHPOSR exposes in its high byte, so the live readback steps them in
    /// the same colour clock (see [`Agnus::read_vhposr`]). With the light
    /// pen enabled and a position latched, they come from the latch (the
    /// LPENV high bits); LOF/LOL and the chipset id stay live.
    pub fn read_vposr(&self) -> u16 {
        let (vpos, lof, lol) = match (self.lpen_latch_active(), self.ersy_freeze) {
            (Some((v, _)), _) => (v, self.lof, self.lol),
            (None, Some(freeze)) => (freeze.vpos, freeze.lof, freeze.lol),
            (None, None) => (self.read_live_beam_position().0, self.lof, self.lol),
        };
        let v_high = ((vpos >> 8) & self.vpos_high_mask()) as u16;
        (u16::from(lof) << 15)
            | (self.revision.chipset_id(self.video_standard) << 8)
            | (u16::from(lol) << 7)
            | v_high
    }

    /// Read VHPOSR: top byte = V[7:0], bottom byte = the horizontal beam
    /// position in colour clocks. The live readback runs a few colour
    /// clocks ahead of the internal counter (the position is pipelined
    /// onto the bus), and for the first two reported positions of a line
    /// the vertical byte still holds the previous line's number
    /// (vAmiga's hardware-verified model). With the light pen enabled
    /// and a position latched, both halves come from the LPENV/LPENH
    /// latches. With ERSY set and no genlock, the frozen beam counters
    /// are read back instead of the live beam.
    pub fn read_vhposr(&self) -> u16 {
        let (v, h) = match (self.lpen_latch_active(), self.ersy_freeze) {
            (Some((v, h)), _) => (v, h),
            (None, Some(freeze)) => (freeze.vpos, freeze.hpos),
            (None, None) => self.read_live_beam_position(),
        };
        (((v & 0xFF) as u16) << 8) | ((h & 0xFF) as u16)
    }

    /// The live beam position as the position registers report it: the
    /// vertical counter (all of V8-V0) and the horizontal position in
    /// colour clocks. The readback runs `VHPOSR_LOOKAHEAD_CCK` ahead of
    /// the internal counter, and the vertical counter steps two reported
    /// positions into the line. VPOSR's V8 and VHPOSR's V7-V0 are the same
    /// counter and both come from here, so a read of one never disagrees
    /// with a read of the other taken in the same colour clock.
    fn read_live_beam_position(&self) -> (u32, u32) {
        let line_cck = self.current_line_cck();
        let mut h = self.hpos + VHPOSR_LOOKAHEAD_CCK;
        let mut v = self.vpos;
        if h >= line_cck {
            h -= line_cck;
            // The first two positions of a line still report the
            // previous line number.
            if h > 1 {
                v += 1;
                if v >= self.current_frame_lines() {
                    v = 0;
                }
            }
        }
        (v, h)
    }

    /// Mirror BPLCON0.ERSY (bit 1). Setting it with no genlock attached
    /// stops the beam counters: the readback latches the position at the
    /// write. Clearing ERSY releases the counters back to the live beam.
    pub fn set_ersy(&mut self, enabled: bool) {
        if self.genlock_sync {
            self.ersy_freeze = None;
            return;
        }
        match (enabled, self.ersy_freeze) {
            (true, None) => {
                self.ersy_freeze = Some(ErsyFreeze {
                    vpos: self.read_visible_vpos(),
                    hpos: self.hpos,
                    lof: self.lof,
                    lol: self.lol,
                });
            }
            (false, Some(_)) => self.ersy_freeze = None,
            _ => {}
        }
    }

    /// Attach or detach a genlock's sync. While attached, ERSY never freezes
    /// the beam readback (see `genlock_sync`); attaching releases a freeze
    /// already in force.
    pub fn set_genlock_sync(&mut self, present: bool) {
        self.genlock_sync = present;
        if present {
            self.ersy_freeze = None;
        }
    }

    pub fn genlock_sync(&self) -> bool {
        self.genlock_sync
    }

    /// The internal LPENV/LPENH latches, exposed through VPOSR/VHPOSR while
    /// BPLCON0.LPEN is set and ECS BEAMCON0.LPENDIS is clear. LPENDIS is a
    /// readback select, not a latch enable: "when the bit is a high the
    /// light-pen latched value is ignored and the actual beam counter
    /// position is read" (AA register list, BEAMCON0). The latch keeps
    /// following the pen underneath and reads back again once LPENDIS is
    /// cleared.
    fn lpen_latch_active(&self) -> Option<(u32, u32)> {
        if self.lpen_enabled && !self.lpen_readback_disabled() {
            self.lpen_latch
        } else {
            None
        }
    }

    /// Mirror BPLCON0.LPEN. Disabling the pen drops the latch so reads go
    /// back to the live beam counters.
    pub fn set_lpen(&mut self, enabled: bool) {
        if self.lpen_enabled != enabled {
            self.lpen_enabled = enabled;
            self.lpen_latch = None;
            self.lpen_triggered_this_field = false;
        }
    }

    /// ECS BEAMCON0.LPENDIS: the position registers read the running beam
    /// counters instead of the light-pen latch.
    fn lpen_readback_disabled(&self) -> bool {
        self.revision.is_ecs() && self.beamcon0 & BEAMCON0_LPENDIS != 0
    }

    /// A light-pen pulse at the current beam position. The first pulse of a
    /// field wins; later pulses in the same field are ignored, matching the
    /// latch staying frozen until it is re-armed at the field wrap.
    pub fn trigger_light_pen(&mut self) {
        self.trigger_light_pen_at(self.vpos, self.hpos);
    }

    /// The LP pin's falling edge at beam position (`vpos`, `hpos`): latch
    /// it unless the pen is disabled or this field already latched a pulse.
    /// ECS LPENDIS does not stop the latch; it only hides it from the
    /// position registers (see [`Agnus::lpen_latch_active`]).
    // A pen pulse is a rare event beside the beam loop that sweeps for it.
    #[cold]
    #[inline(never)]
    fn trigger_light_pen_at(&mut self, vpos: u32, hpos: u32) {
        if !self.lpen_enabled || self.lpen_triggered_this_field {
            return;
        }
        self.lpen_latch = Some((vpos, hpos));
        self.lpen_triggered_this_field = true;
    }

    /// Where a light pen's photodetector is held against the glass, as the
    /// beam position (`vpos`, `hpos`) whose light it sees, or `None` for a
    /// pen off the glass. The pen pulls the LP pin low as the beam sweeps
    /// past it, so the latch fires the moment the beam counters reach the
    /// position, once per field. The bus sets this from the fitted pen
    /// device at every frame start; the position is external stimulus,
    /// not chip state, and the chip only ever sees the pulse.
    pub fn set_light_pen_target(&mut self, target: Option<(u32, u32)>) {
        self.lpen_target = target;
    }

    /// The beam advancing from `from` to `to` (exclusive of `from`,
    /// inclusive of `to`) on the current line: fire the pen's pulse if its
    /// position lies in the sweep. The latch takes the pen's own colour
    /// clock, not the end of the advance, so the value software reads is
    /// independent of how the emulation chunks the line.
    fn light_pen_sweep(&mut self, from: u32, to: u32) {
        if let Some((vpos, hpos)) = self.lpen_target {
            if vpos == self.vpos && from < hpos && hpos <= to {
                self.trigger_light_pen_at(vpos, hpos);
            }
        }
    }

    pub fn hhpos(&self) -> u16 {
        self.hhpos
    }

    pub fn fmode(&self) -> u16 {
        self.fmode
    }

    /// FMODE ($1FC, AGA Alice only). The defined bits are BPL32/BPAGEM
    /// (0-1), SPR32/SPAGEM (2-3), and BSCAN2/SSCAN2 (14-15); undefined bits
    /// read back zero.
    pub fn write_fmode(&mut self, val: u16) {
        if matches!(self.revision, AgnusRevision::AgaAlice) {
            self.fmode = val & 0xC00F;
        }
    }

    /// HHPOSW ($1D8): write the UHRES horizontal beam counter. The counter
    /// itself is outside the emulated model (UHRES/DUAL is explicitly out of
    /// scope), so the value is latched for HHPOSR readback only.
    pub fn write_hhposw(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.hhpos = val & 0x01FF;
        }
    }

    pub fn beamcon0(&self) -> u16 {
        self.beamcon0
    }

    pub fn htotal(&self) -> u16 {
        self.htotal
    }

    pub fn write_beamcon0(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.beamcon0 = val;
            // The PAL bit is authoritative on ECS: a program flipping it
            // selects PAL vs NTSC geometry at runtime. apply_video_standard
            // re-clamps the beam (and is given the just-written value, so it
            // must not rewrite the PAL bit). It also re-clamps hpos for any
            // VARBEAMEN/HTOTAL line-length change.
            let new_std = if val & BEAMCON0_PAL != 0 {
                VideoStandard::Pal
            } else {
                VideoStandard::Ntsc
            };
            self.apply_video_standard(new_std);
        }
    }

    pub fn write_htotal(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.htotal = val & 0x01FF;
            self.hpos = self.hpos.min(self.current_line_cck() - 1);
        }
    }

    // ECS programmable sync/blank latches and the UHRES sprite identifier.
    // Writes are gated on ECS Agnus. The blank windows are interpreted (see
    // programmable_vertical_blank / programmable_horizontal_blank); the sync
    // windows feed presentation and beam traces. HCENTER is only latched.
    // Horizontal positions are 9-bit (& 0x01FF, like HTOTAL); line counts are 11-bit
    // (& 0x07FF). The getters back the byte-write reconstruction latch.
    pub fn hsstrt(&self) -> u16 {
        self.hsstrt
    }
    pub fn write_hsstrt(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.hsstrt = val & 0x01FF;
        }
    }

    pub fn hsstop(&self) -> u16 {
        self.hsstop
    }
    pub fn write_hsstop(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.hsstop = val & 0x01FF;
        }
    }

    pub fn hbstrt(&self) -> u16 {
        self.hbstrt
    }
    pub fn write_hbstrt(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.hbstrt = val & 0x01FF;
        }
    }

    pub fn hbstop(&self) -> u16 {
        self.hbstop
    }
    pub fn write_hbstop(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.hbstop = val & 0x01FF;
        }
    }

    pub fn hcenter(&self) -> u16 {
        self.hcenter
    }
    pub fn write_hcenter(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.hcenter = val & 0x01FF;
        }
    }

    pub fn vtotal(&self) -> u16 {
        self.vtotal
    }
    pub fn write_vtotal(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.vtotal = val & 0x07FF;
        }
    }

    pub fn vsstrt(&self) -> u16 {
        self.vsstrt
    }
    pub fn write_vsstrt(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.vsstrt = val & 0x07FF;
        }
    }

    pub fn vsstop(&self) -> u16 {
        self.vsstop
    }
    pub fn write_vsstop(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.vsstop = val & 0x07FF;
        }
    }

    pub fn vbstrt(&self) -> u16 {
        self.vbstrt
    }
    pub fn write_vbstrt(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.vbstrt = val & 0x07FF;
        }
    }

    pub fn vbstop(&self) -> u16 {
        self.vbstop
    }
    pub fn write_vbstop(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.vbstop = val & 0x07FF;
        }
    }

    pub fn sprhdat(&self) -> u16 {
        self.sprhdat
    }
    pub fn write_sprhdat(&mut self, val: u16) {
        if self.revision.is_ecs() {
            self.sprhdat = val;
        }
    }

    /// VPOSW: bit 15 loads the long-field latch and the low bits load the
    /// vertical counter above V7 (V8 on OCS, V10-V8 on an ECS Agnus or
    /// Alice). The write also clears the long-line flip-flop, on every
    /// Agnus that has one running (WinUAE VPOSW: "LOL is always reset when
    /// VPOSW is written to"); bit 7 is not a load value for it.
    pub fn write_vposw(&mut self, val: u16) {
        self.vpos_read_delay = None;
        self.lof = val & 0x8000 != 0;
        self.lol = false;
        let low = self.vpos & 0xFF;
        let high = (u32::from(val) & self.vpos_high_mask()) << 8;
        self.vpos = (high | low).min(self.current_frame_lines() - 1);
    }

    pub fn write_vhposw(&mut self, val: u16) {
        self.vpos_read_delay = None;
        let high = self.vpos & !0xFF;
        self.vpos = (high | u32::from((val >> 8) & 0xFF)).min(self.current_frame_lines() - 1);
        // The low byte is the horizontal counter value in colour clocks,
        // matching the VHPOSR readback units.
        self.hpos = u32::from(val & 0xFF).min(self.current_line_cck() - 1);
    }

    fn read_visible_vpos(&self) -> u32 {
        if self.hpos < 2 {
            self.vpos_read_delay.unwrap_or(self.vpos)
        } else {
            self.vpos
        }
    }

    pub fn write_copcon(&mut self, val: u16) {
        self.copcon = val & 0x0002;
    }

    pub fn reset_copcon(&mut self) {
        self.copcon = 0;
    }

    pub fn copper_danger_enabled(&self) -> bool {
        self.copcon & 0x0002 != 0
    }
}

#[cfg(test)]
mod tests {
    use super::{
        bitplane_dma_planes_for_fmode, bitplane_words_per_row, effective_bitplane_ddf_window,
        plan_bitplane_dma_fetches, sprite_dma_disabled_by_bitplane_ddf, wide_fetch_word_address,
        Agnus, AgnusRevision, BitplaneDmaFetchConfig, BitplaneDmaFetchSlot, VideoStandard,
        BEAMCON0_LOLDIS, BEAMCON0_LPENDIS, BEAMCON0_PAL, BEAMCON0_VARBEAMEN, BEAMCON0_VARVBEN,
        COLORCLOCKS_PER_LINE, DMACON_BPLEN, DMACON_DMAEN, NTSC_LINES,
        NTSC_LONG_COLORCLOCKS_PER_LINE, PAL_LINES, VHPOSR_LOOKAHEAD_CCK,
    };

    #[test]
    fn csy_pin_carries_blank_under_blanken_and_sync_otherwise() {
        use super::{BEAMCON0_BLANKEN, BEAMCON0_VARCSYEN};

        let mut agnus =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        agnus.write_hbstrt(0x10);
        agnus.write_hbstop(0x30);
        agnus.write_hsstrt(0x18);
        agnus.write_hsstop(0x24);

        // Hardwired sync on the pin: its pulse lies in the fixed blank.
        agnus.write_beamcon0(BEAMCON0_PAL);
        assert_eq!(agnus.csy_pin_blank_window(), None);
        // BLANKEN: composite blank.
        agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_BLANKEN);
        assert_eq!(agnus.csy_pin_blank_window(), Some((0x10, 0x30)));
        // VARCSYEN: the programmed sync pulse.
        agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARCSYEN);
        assert_eq!(agnus.csy_pin_blank_window(), Some((0x18, 0x24)));
        // Both: active only where blank and sync overlap.
        agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_BLANKEN | BEAMCON0_VARCSYEN);
        assert_eq!(agnus.csy_pin_blank_window(), Some((0x18, 0x24)));
        agnus.write_hsstrt(0x40);
        agnus.write_hsstop(0x50);
        assert_eq!(agnus.csy_pin_blank_window(), None);
        // A degenerate blank window never asserts.
        agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_BLANKEN);
        agnus.write_hbstop(0x10);
        assert_eq!(agnus.csy_pin_blank_window(), None);

        // OCS Agnus has no programmable pin function at all.
        let mut ocs = Agnus::with_video_standard(VideoStandard::Pal);
        ocs.write_beamcon0(BEAMCON0_PAL | BEAMCON0_BLANKEN);
        ocs.write_hbstrt(0x10);
        ocs.write_hbstop(0x30);
        assert_eq!(ocs.csy_pin_blank_window(), None);
    }

    #[test]
    fn circular_window_overlap_follows_wraps_through_the_line_origin() {
        use super::circular_window_overlap as overlap;

        // Plain intervals.
        assert_eq!(overlap((10, 30), (20, 40), 227), Some((20, 30)));
        assert_eq!(overlap((10, 20), (20, 40), 227), None);
        // One window wraps through the line origin.
        assert_eq!(overlap((200, 20), (10, 40), 227), Some((10, 20)));
        assert_eq!(overlap((200, 20), (190, 210), 227), Some((200, 210)));
        // Both wrap: the overlap wraps too.
        assert_eq!(overlap((200, 20), (210, 10), 227), Some((210, 10)));
        // Two pieces: the longer one is reported.
        assert_eq!(overlap((200, 100), (90, 205), 227), Some((90, 100)));
    }

    #[test]
    fn blank_window_encloses_follows_wraps_through_the_origin() {
        use super::blank_window_encloses as encloses;

        // The AmigaOS DblNTSC retrace blank and its sync pulse.
        assert!(encloses((1, 33), (11, 21)));
        assert!(encloses((1, 33), (1, 33)));
        assert!(!encloses((1, 33), (0, 21)));
        assert!(!encloses((1, 33), (11, 34)));
        // A blank wrapping through the origin covers a pulse on either side.
        assert!(encloses((478, 22), (7, 14)));
        assert!(encloses((120, 10), (122, 125)));
        assert!(!encloses((120, 10), (5, 15)));
        // A pulse spanning the unblanked middle is not covered.
        assert!(!encloses((120, 10), (5, 125)));
        // A slit elsewhere on the line.
        assert!(!encloses((771, 773), (88, 168)));
    }

    #[test]
    fn nudge_debt_carries_across_small_advances() {
        let mut agnus = Agnus::new();

        agnus.nudge_hpos();
        agnus.nudge_hpos();
        assert_eq!(agnus.hpos, 4);

        agnus.advance_by_cck(2);
        assert_eq!(agnus.hpos, 4);

        agnus.advance_by_cck(2);
        assert_eq!(agnus.hpos, 4);

        agnus.advance_by_cck(1);
        assert_eq!(agnus.hpos, 5);
    }

    /// With a genlock supplying sync, ERSY slaves the beam to it instead of
    /// stopping it, so the counters keep moving. The Video Toaster switcher
    /// is the regression example: it runs with ERSY set and waits for the
    /// bottom of the frame on VPOSR.V8, which never comes with a frozen
    /// readback.
    #[test]
    fn ersy_with_genlock_keeps_beam_counters_live() {
        let mut agnus =
            Agnus::with_video_standard_and_revision(VideoStandard::Ntsc, AgnusRevision::AgaAlice);
        agnus.set_genlock_sync(true);
        agnus.vpos = 0x50;
        agnus.hpos = 0x40;
        agnus.set_ersy(true);
        let before = agnus.read_vhposr();
        agnus.advance_by_cck(4);
        assert_ne!(agnus.read_vhposr(), before);
        agnus.vpos = 0x102;
        assert_eq!(agnus.read_vposr() & 1, 1, "V8 tracks the live beam");
    }

    /// Attaching a genlock while ERSY already froze the counters releases
    /// them; removing it leaves later ERSY writes freezing again.
    #[test]
    fn genlock_attach_releases_an_ersy_freeze() {
        let mut agnus =
            Agnus::with_video_standard_and_revision(VideoStandard::Ntsc, AgnusRevision::AgaAlice);
        agnus.vpos = 0x50;
        agnus.set_ersy(true);
        let frozen = agnus.read_vhposr();
        agnus.advance_by_cck(8);
        assert_eq!(agnus.read_vhposr(), frozen);
        agnus.set_genlock_sync(true);
        assert_ne!(agnus.read_vhposr(), frozen);
        agnus.set_genlock_sync(false);
        agnus.set_ersy(true);
        let frozen = agnus.read_vhposr();
        agnus.advance_by_cck(8);
        assert_eq!(agnus.read_vhposr(), frozen);
    }

    /// BPLCON0.ERSY with no genlock stops the beam counters: VPOSR/VHPOSR
    /// freeze at the set position until ERSY is cleared. The boot ROM genlock
    /// probe (set ERSY, read VHPOSR twice, "genlock present" if the counter
    /// advanced) is the regression example: a still-moving counter makes the
    /// OS hide non-genlock programmable 31 kHz display modes.
    #[test]
    fn ersy_without_genlock_freezes_beam_counter_readback() {
        let mut agnus =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ocs);
        agnus.vpos = 0x50;
        agnus.hpos = 0x40;
        agnus.set_ersy(true);
        let frozen = agnus.read_vhposr();

        agnus.vpos = 0x90;
        agnus.hpos = 0x10;
        assert_eq!(agnus.read_vhposr(), frozen);
        assert_eq!(agnus.read_vposr() & 0x0001, 0);

        // Re-asserting ERSY (e.g. another BPLCON0 write with the bit still
        // set) must not re-latch at the new position.
        agnus.set_ersy(true);
        assert_eq!(agnus.read_vhposr(), frozen);

        agnus.set_ersy(false);
        assert_eq!(
            agnus.read_vhposr(),
            (0x90 << 8) | (0x10 + VHPOSR_LOOKAHEAD_CCK as u16)
        );
    }

    #[test]
    fn vposr_reports_chipset_long_frame_long_line_and_v8() {
        let mut pal =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        assert_eq!(pal.read_vposr(), 0xA000);

        pal.lof = true;
        pal.vpos = 0x100;
        assert_eq!(pal.read_vposr(), 0xA001);

        let mut ntsc = Agnus::with_video_standard_and_revision(
            VideoStandard::Ntsc,
            AgnusRevision::Ecs8372Rev4,
        );
        assert_eq!(ntsc.read_vposr(), 0xB000);
        ntsc.lol = true;
        assert_eq!(ntsc.read_vposr(), 0xB080);
    }

    #[test]
    fn ocs_vposr_keeps_chipset_id_clear() {
        let mut agnus = Agnus::new();

        assert_eq!(agnus.read_vposr(), 0x8000);
        agnus.lof = true;
        agnus.vpos = 0x100;
        assert_eq!(agnus.read_vposr(), 0x8001);
    }

    /// The frame deadline is a closed-form sum. It must equal a walk down
    /// the remaining lines for every standard, field, line phase and
    /// programmable total, since the bus arbiter schedules against it.
    #[test]
    fn cck_until_next_frame_equals_a_walk_down_the_remaining_lines() {
        fn walk(agnus: &Agnus) -> u32 {
            let mut cck = agnus.nudge_cck;
            let mut hpos = agnus.hpos;
            let mut vpos = agnus.vpos;
            let mut lol = agnus.lol;
            let frame_lines = agnus.current_frame_lines();
            loop {
                let line_cck = agnus.line_cck_for(lol);
                cck = cck.saturating_add(line_cck.saturating_sub(hpos).max(1));
                vpos += 1;
                if agnus.long_line_toggles() {
                    lol = !lol;
                }
                if vpos >= frame_lines {
                    return cck;
                }
                hpos = 0;
            }
        }
        let mut cases = 0;
        for standard in [VideoStandard::Pal, VideoStandard::Ntsc] {
            for revision in [AgnusRevision::Ocs, AgnusRevision::Ecs8372Rev4] {
                for beamcon0 in [0, BEAMCON0_PAL, BEAMCON0_LOLDIS, BEAMCON0_VARBEAMEN] {
                    for (lace, lof, lol) in [
                        (false, false, false),
                        (false, true, true),
                        (true, false, true),
                        (true, true, false),
                    ] {
                        let mut agnus = Agnus::with_video_standard_and_revision(standard, revision);
                        agnus.write_htotal(0x71);
                        agnus.write_vtotal(0x245);
                        agnus.write_beamcon0(beamcon0);
                        agnus.set_lace(lace);
                        agnus.lof = lof;
                        agnus.lol = lol;
                        let lines = agnus.current_frame_lines();
                        for vpos in [0, 1, 2, lines / 2, lines - 2, lines - 1, lines, lines + 3] {
                            for hpos in [0, 1, 0x70, 0x71, 0xE2, 0xE3, 0xE4, 0x1FF] {
                                for nudge in [0, 1] {
                                    agnus.vpos = vpos;
                                    agnus.hpos = hpos;
                                    agnus.nudge_cck = nudge;
                                    assert_eq!(
                                        agnus.cck_until_next_frame(),
                                        walk(&agnus),
                                        "{standard:?} {revision:?} beamcon0={beamcon0:#x} \
                                         lace={lace} lof={lof} lol={lol} v={vpos} h={hpos}"
                                    );
                                    cases += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 2 * 2 * 4 * 4 * 8 * 8 * 2);
    }

    /// A programmable scan can run past line 511. The ECS Agnus and Alice
    /// carry the vertical counter to eleven bits, and VPOSR bits 2-0 read
    /// V10-V8; OCS has a nine-bit counter and reads V8 alone.
    #[test]
    fn ecs_vposr_reads_v10_to_v8_of_a_tall_programmable_scan() {
        for revision in [AgnusRevision::Ecs8372Rev4, AgnusRevision::AgaAlice] {
            let mut agnus = Agnus::with_video_standard_and_revision(VideoStandard::Pal, revision);
            agnus.write_vtotal(0x04FF);
            agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
            for (vpos, high) in [(0x0FF, 0), (0x100, 1), (0x200, 2), (0x3A5, 3), (0x4FF, 4)] {
                agnus.vpos = vpos;
                agnus.hpos = 0x40;
                assert_eq!(
                    agnus.read_vposr() & 0x0007,
                    high,
                    "{revision:?} line {vpos:#x}"
                );
                assert_eq!(agnus.read_vhposr() >> 8, (vpos & 0xFF) as u16);
            }
        }
        let mut ocs = Agnus::with_video_standard(VideoStandard::Pal);
        ocs.vpos = 0x100;
        ocs.hpos = 0x40;
        assert_eq!(ocs.read_vposr() & 0x0007, 1);
    }

    /// VPOSW loads V10-V8 on the eleven-bit counter and only V8 on OCS,
    /// keeping the low byte VHPOSW owns.
    #[test]
    fn vposw_loads_v10_to_v8_on_ecs_and_v8_alone_on_ocs() {
        let mut ecs =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        ecs.write_vtotal(0x07FF);
        ecs.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
        ecs.vpos = 0x0034;
        ecs.write_vposw(0x8005);
        assert_eq!(ecs.vpos, 0x0534);
        assert!(ecs.lof);
        ecs.write_vposw(0x0002);
        assert_eq!(ecs.vpos, 0x0234);
        assert!(!ecs.lof);

        let mut ocs = Agnus::with_video_standard(VideoStandard::Pal);
        ocs.vpos = 0x0034;
        ocs.write_vposw(0x0006);
        assert_eq!(ocs.vpos, 0x0034, "V9 and V10 do not exist on OCS");
        ocs.write_vposw(0x0007);
        assert_eq!(ocs.vpos, 0x0134);
    }

    /// SPRxCTL bit 6 (SV9) and bit 5 (EV9) are the tenth vertical start
    /// and stop bits on the ECS Agnus and Alice; OCS has nine-bit
    /// comparators and ignores them.
    #[test]
    fn sprite_control_words_carry_a_tenth_vertical_bit_on_ecs_only() {
        use super::{sprite_vstart_from_words, sprite_vstop_from_ctl};
        // Start line $234, stop line $2A0: SV9 | EV9 | EV7-EV0 = $A0,
        // SV8 clear, EV8 clear.
        let (pos, ctl) = (0x3440, 0xA060);
        assert_eq!(sprite_vstart_from_words(pos, ctl, true), 0x234);
        assert_eq!(sprite_vstop_from_ctl(ctl, true), 0x2A0);
        assert_eq!(sprite_vstart_from_words(pos, ctl, false), 0x034);
        assert_eq!(sprite_vstop_from_ctl(ctl, false), 0x0A0);
        // All three start bits and all three stop bits together.
        assert_eq!(sprite_vstart_from_words(0xFF00, 0x0044, true), 0x3FF);
        assert_eq!(sprite_vstop_from_ctl(0xFF22, true), 0x3FF);
        assert!(AgnusRevision::Ecs8372Rev4.sprite_v9());
        assert!(AgnusRevision::Ecs8375.sprite_v9());
        assert!(AgnusRevision::AgaAlice.sprite_v9());
        assert!(!AgnusRevision::Ocs.sprite_v9());
    }

    /// A BEAMCON0 write reselects the standard but leaves the board strap
    /// alone; the host selecting a standard moves the strap.
    #[test]
    fn beamcon0_pal_bit_does_not_move_the_board_standard() {
        let mut agnus =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        assert_eq!(agnus.board_video_standard(), VideoStandard::Pal);
        agnus.write_beamcon0(0);
        assert_eq!(agnus.video_standard(), VideoStandard::Ntsc);
        assert_eq!(agnus.board_video_standard(), VideoStandard::Pal);

        agnus.set_video_standard(VideoStandard::Ntsc);
        assert_eq!(agnus.board_video_standard(), VideoStandard::Ntsc);
        agnus.write_beamcon0(BEAMCON0_PAL);
        assert_eq!(agnus.video_standard(), VideoStandard::Pal);
        assert_eq!(agnus.board_video_standard(), VideoStandard::Ntsc);
    }

    /// A VPOSW write clears the long-line flip-flop whatever bit 7 of the
    /// written word says, on OCS and ECS alike.
    #[test]
    fn vposw_clears_the_long_line_flip_flop() {
        for revision in [AgnusRevision::Ocs, AgnusRevision::Ecs8372Rev4] {
            let mut ntsc = Agnus::with_video_standard_and_revision(VideoStandard::Ntsc, revision);
            ntsc.advance_by_cck(COLORCLOCKS_PER_LINE);
            assert!(ntsc.lol, "{revision:?}: second NTSC line is long");
            ntsc.write_vposw(0x8080);
            assert!(!ntsc.lol, "{revision:?}");
            assert_eq!(ntsc.read_vposr() & 0x0080, 0);
            // The alternation carries on from the cleared state.
            ntsc.advance_by_cck(COLORCLOCKS_PER_LINE);
            assert!(ntsc.lol, "{revision:?}");
        }
    }

    /// The NTSC OCS parts (8361, 8370) identify themselves with bit 4 of
    /// the ID field, the PAL ones (8367, 8371) with zero.
    #[test]
    fn ocs_ntsc_agnus_reports_chipset_id_10() {
        let ntsc = Agnus::with_video_standard_and_revision(VideoStandard::Ntsc, AgnusRevision::Ocs);
        assert_eq!(ntsc.read_vposr() & 0x7F00, 0x1000);
        let pal = Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ocs);
        assert_eq!(pal.read_vposr() & 0x7F00, 0x0000);
    }

    #[test]
    fn ntsc_timing_has_shorter_frame_and_visible_long_line_state() {
        let mut agnus = Agnus::with_video_standard(VideoStandard::Ntsc);

        agnus.advance_by_cck(COLORCLOCKS_PER_LINE);

        assert_eq!(agnus.vpos, 1);
        assert!(agnus.lol);
        assert_eq!(agnus.current_line_cck(), NTSC_LONG_COLORCLOCKS_PER_LINE);

        let remaining_frame_cck = (NTSC_LINES - 1) * COLORCLOCKS_PER_LINE
            + ((NTSC_LINES - 1) / 2) * (NTSC_LONG_COLORCLOCKS_PER_LINE - COLORCLOCKS_PER_LINE);
        let tick = agnus.advance_by_cck(remaining_frame_cck);

        assert_eq!(tick.new_frames, 1);
        assert_eq!(agnus.vpos, 0);
    }

    #[test]
    fn vhposr_reads_run_ahead_with_old_line_number_at_wrap() {
        let mut agnus = Agnus::new();
        agnus.vpos = 0x20;
        agnus.hpos = COLORCLOCKS_PER_LINE - VHPOSR_LOOKAHEAD_CCK;

        // The readback runs ahead of the counter, so the last positions
        // of a line already report the next line's start; the first two
        // reported positions keep the old line number (the
        // hardware-verified vAmiga model, offset recalibrated to this
        // bus's read point).
        assert_eq!(agnus.read_vhposr(), 0x2000); // lookahead wraps to 0
        agnus.advance_by_cck(1);
        assert_eq!(agnus.read_vhposr(), 0x2001); // reported h = 1, old v
        agnus.advance_by_cck(1);
        assert_eq!(agnus.read_vhposr(), 0x2102); // reported h = 2, new v
        agnus.advance_by_cck(1);
        assert_eq!(agnus.vpos, 0x21);
        assert_eq!(agnus.hpos, 0);
        assert_eq!(agnus.read_vhposr(), 0x2103);

        agnus.advance_by_cck(3);
        assert_eq!(agnus.read_vhposr(), 0x2106);
    }

    #[test]
    fn a_step_within_the_line_moves_the_beam_as_the_general_advance_does() {
        let mut taken = 0;
        for standard in [VideoStandard::Pal, VideoStandard::Ntsc] {
            for lol in [false, true] {
                for pen in [None, Some((0x40, 0x30))] {
                    for hpos in 0..COLORCLOCKS_PER_LINE {
                        for cck in 0..12 {
                            let mut agnus = Agnus::with_video_standard_and_revision(
                                standard,
                                AgnusRevision::Ecs8372Rev4,
                            );
                            agnus.vpos = 0x40;
                            agnus.hpos = hpos;
                            agnus.lol = lol;
                            agnus.vpos_read_delay = (hpos < 2).then_some(0x3F);
                            agnus.set_light_pen_target(pen);
                            let before = bincode::serialize(&agnus).unwrap();
                            let mut general: Agnus = bincode::deserialize(&before).unwrap();
                            if agnus.advance_within_line(cck) {
                                let tick = general.advance_by_cck(cck);
                                assert_eq!((tick.new_lines, tick.new_frames), (0, 0));
                                taken += 1;
                            } else {
                                assert!(pen.is_some() || hpos + cck >= agnus.current_line_cck());
                            }
                            assert!(
                                bincode::serialize(&agnus).unwrap()
                                    == bincode::serialize(&general).unwrap(),
                                "{standard:?} lol={lol} pen={pen:?} h={hpos} cck={cck}"
                            );
                        }
                    }
                }
            }
        }
        assert!(taken > 10_000);
    }

    #[test]
    fn vposr_v8_steps_two_reported_positions_into_the_line() {
        let mut agnus =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        agnus.vpos = 0xFF;
        agnus.hpos = COLORCLOCKS_PER_LINE - VHPOSR_LOOKAHEAD_CCK;

        // V8 is the top bit of the counter VHPOSR shows in its high byte:
        // it keeps the old line for reported positions 0 and 1 and steps
        // at position 2, in the same colour clock as V7-V0.
        assert_eq!(agnus.read_vhposr(), 0xFF00);
        assert_eq!(agnus.read_vposr(), 0xA000);

        agnus.advance_by_cck(1);
        assert_eq!(agnus.read_vhposr(), 0xFF01);
        assert_eq!(agnus.read_vposr(), 0xA000);

        agnus.advance_by_cck(1);
        assert_eq!(agnus.read_vhposr(), 0x0002);
        assert_eq!(agnus.read_vposr(), 0xA001);

        agnus.advance_by_cck(1);
        assert_eq!(agnus.vpos, 0x100);
        assert_eq!(agnus.read_vhposr(), 0x0003);
        assert_eq!(agnus.read_vposr(), 0xA001);
    }

    /// The nine-bit line number a program assembles from VPOSR's V8 and
    /// VHPOSR's V7-V0, both read in the same colour clock.
    fn reported_line(agnus: &Agnus) -> u32 {
        (u32::from(agnus.read_vposr() & 1) << 8) | u32::from(agnus.read_vhposr() >> 8)
    }

    #[test]
    fn vposr_v8_and_vhposr_line_byte_never_disagree() {
        // V8 and V7-V0 are one counter. Walking the beam through a whole
        // frame and into the next, the assembled line number only ever
        // steps by one line or wraps from the last line to 0: it never
        // pairs the low byte of one line with the V8 of another (which
        // reads as line 0 at 255 -> 256 and as line 256 at the frame wrap).
        for (standard, lines) in [
            (VideoStandard::Pal, PAL_LINES),
            (VideoStandard::Ntsc, NTSC_LINES),
        ] {
            let mut agnus =
                Agnus::with_video_standard_and_revision(standard, AgnusRevision::Ecs8372Rev4);
            let mut previous = reported_line(&agnus);
            let mut wraps = 0;
            for _ in 0..(lines + 40) * NTSC_LONG_COLORCLOCKS_PER_LINE {
                agnus.advance_by_cck(1);
                let line = reported_line(&agnus);
                if line != previous {
                    if line == 0 {
                        assert!(
                            previous >= lines - 1,
                            "{standard:?}: wrapped to line 0 from {previous}"
                        );
                        wraps += 1;
                    } else {
                        assert_eq!(line, previous + 1, "{standard:?}: line step");
                    }
                    previous = line;
                }
            }
            assert_eq!(wraps, 1, "{standard:?}: one frame wrap");
        }
    }

    #[test]
    fn ntsc_long_line_state_changes_before_vpos_read_increment() {
        let mut agnus = Agnus::with_video_standard(VideoStandard::Ntsc);

        agnus.advance_by_cck(COLORCLOCKS_PER_LINE);
        assert_eq!(agnus.vpos, 1);
        assert_eq!(agnus.hpos, 0);
        assert!(agnus.lol);
        assert_eq!(agnus.current_line_cck(), NTSC_LONG_COLORCLOCKS_PER_LINE);
        assert_eq!(agnus.read_vhposr(), 0x0103);

        agnus.advance_by_cck(2);
        assert_eq!(agnus.read_vhposr(), 0x0105);
    }

    #[test]
    fn frame_deadline_counts_remaining_beam_clocks() {
        let mut agnus = Agnus::new();
        agnus.vpos = PAL_LINES - 1;
        agnus.hpos = COLORCLOCKS_PER_LINE - 8;
        assert_eq!(agnus.cck_until_next_frame(), 8);

        agnus.nudge_hpos();
        assert_eq!(agnus.cck_until_next_frame(), 8);
    }

    /// The JIT event horizon leans on this: it bounds a batch by the end of
    /// the scanline and leaves the frame deadline out.
    #[test]
    fn frame_deadline_is_never_before_the_end_of_the_scanline() {
        for standard in [VideoStandard::Pal, VideoStandard::Ntsc] {
            let mut agnus = Agnus::with_video_standard(standard);
            let lines = agnus.current_frame_lines();
            for step in [1, 7, 113, 226, 227, 228, 5000, 70_000] {
                for _ in 0..40 {
                    agnus.advance_by_cck(step);
                    let line = agnus.cck_until_line_ticks(1).unwrap();
                    let frame = agnus.cck_until_next_frame();
                    assert!(
                        frame >= line,
                        "{standard:?} v={} h={}",
                        agnus.vpos,
                        agnus.hpos
                    );
                    if agnus.vpos + 1 >= lines {
                        assert_eq!(frame, line, "last line of the frame");
                    }
                    agnus.nudge_hpos();
                    assert!(agnus.cck_until_next_frame() >= agnus.cck_until_line_ticks(1).unwrap());
                }
            }
        }
    }

    #[test]
    fn ntsc_frame_deadline_accounts_for_long_lines() {
        let mut agnus = Agnus::with_video_standard(VideoStandard::Ntsc);

        assert_eq!(
            agnus.cck_until_next_frame(),
            NTSC_LINES * COLORCLOCKS_PER_LINE
                + (NTSC_LINES / 2) * (NTSC_LONG_COLORCLOCKS_PER_LINE - COLORCLOCKS_PER_LINE)
        );

        agnus.advance_by_cck(COLORCLOCKS_PER_LINE);
        assert_eq!(
            agnus.cck_until_next_frame(),
            (NTSC_LINES - 1) * COLORCLOCKS_PER_LINE
                + ((NTSC_LINES - 1) / 2) * (NTSC_LONG_COLORCLOCKS_PER_LINE - COLORCLOCKS_PER_LINE)
        );
    }

    #[test]
    fn line_start_deadline_counts_to_future_vpos() {
        let mut agnus = Agnus::new();
        agnus.vpos = 0x2B;
        agnus.hpos = COLORCLOCKS_PER_LINE - 6;

        assert_eq!(agnus.cck_until_line_start(0x2C), Some(6));
        assert_eq!(agnus.cck_until_line_start(0x2B), None);
    }

    #[test]
    fn line_tick_deadline_counts_multiple_hsyncs() {
        let mut agnus = Agnus::new();
        agnus.hpos = COLORCLOCKS_PER_LINE - 5;

        assert_eq!(
            agnus.cck_until_line_ticks(3),
            Some(5 + 2 * COLORCLOCKS_PER_LINE)
        );
        assert_eq!(agnus.cck_until_line_ticks(0), None);
    }

    #[test]
    fn ntsc_line_start_deadline_accounts_for_long_lines() {
        let agnus = Agnus::with_video_standard(VideoStandard::Ntsc);

        assert_eq!(
            agnus.cck_until_line_start(2),
            Some(COLORCLOCKS_PER_LINE + NTSC_LONG_COLORCLOCKS_PER_LINE)
        );
    }

    #[test]
    fn interlace_uses_short_and_long_frame_counts() {
        let mut agnus = Agnus::new();
        agnus.set_lace(true);

        assert_eq!(agnus.current_frame_lines(), 313);
        agnus.update_interlace_long_frame(true);
        assert_eq!(agnus.current_frame_lines(), 312);
        agnus.update_interlace_long_frame(true);
        assert_eq!(agnus.current_frame_lines(), 313);
        agnus.update_interlace_long_frame(false);
        assert_eq!(agnus.current_frame_lines(), 313);
        // Outside interlace the latch holds its value. The power-on one is
        // set, so the fields are long and the first field after LACE is
        // enabled toggles to a short field.
        assert!(agnus.lof);
    }

    #[test]
    fn a_clear_long_frame_latch_runs_short_fields_without_interlace() {
        for (standard, short, long) in [
            (VideoStandard::Pal, 312, 313),
            (VideoStandard::Ntsc, 262, 263),
        ] {
            let mut agnus = Agnus::with_video_standard(standard);
            // Interlace ends on a short field: the latch holds, and so does
            // the field length.
            agnus.update_interlace_long_frame(true);
            assert!(!agnus.lof);
            for _ in 0..3 {
                agnus.update_interlace_long_frame(false);
                assert_eq!(agnus.current_frame_lines(), short);
            }

            // VPOSW loads the latch without LACE as well.
            agnus.write_vposw(0x8000);
            agnus.update_interlace_long_frame(false);
            assert_eq!(agnus.current_frame_lines(), long);
            agnus.write_vposw(0x0000);
            agnus.update_interlace_long_frame(false);
            assert_eq!(agnus.current_frame_lines(), short);

            // The counter wraps after the last line of the short field.
            agnus.vpos = 0;
            agnus.hpos = 0;
            let field_cck = agnus.cck_until_next_frame();
            assert_eq!(agnus.cck_until_line_ticks(short), Some(field_cck));
            assert_eq!(agnus.advance_by_cck(field_cck - 1).new_frames, 0);
            assert_eq!(agnus.vpos, short - 1);
            assert_eq!(agnus.advance_by_cck(1).new_frames, 1);
            assert_eq!((agnus.vpos, agnus.hpos), (0, 0));
        }
    }

    #[test]
    fn bitplane_dma_plan_orders_lowres_fetch_slots_and_applies_modulos() {
        let config = BitplaneDmaFetchConfig {
            revision: AgnusRevision::Ecs8372Rev4,
            dmacon: DMACON_DMAEN | DMACON_BPLEN,
            fmode: 0,
            bplcon0: 0x2000,
            ddfstrt: 0x0038,
            ddfstop: 0x0038,
            bplpt: [0x0100, 0x0200, 0, 0, 0, 0, 0, 0],
            bpl1mod: 4,
            bpl2mod: 6,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };

        let plan = plan_bitplane_dma_fetches(config, 0x0038, 0x0040).unwrap();

        assert_eq!(plan.words_per_row, 1);
        assert_eq!(plan.dma_planes, 2);
        assert_eq!(
            plan.slots,
            vec![
                BitplaneDmaFetchSlot {
                    hpos: 0x003B,
                    order: 3,
                    word_idx: 0,
                    plane: 1,
                    addr: 0x0200,
                },
                BitplaneDmaFetchSlot {
                    hpos: 0x003F,
                    order: 7,
                    word_idx: 0,
                    plane: 0,
                    addr: 0x0100,
                },
            ]
        );
        assert!(plan.line_complete);
        assert_eq!(plan.ptrs_after_range[0], 0x0106);
        assert_eq!(plan.ptrs_after_range[1], 0x0208);
    }

    #[test]
    fn bitplane_dma_plan_clips_ddfstart_to_hard_fetch_window() {
        let config = BitplaneDmaFetchConfig {
            revision: AgnusRevision::Ocs,
            dmacon: DMACON_DMAEN | DMACON_BPLEN,
            fmode: 0,
            bplcon0: 0x1000,
            ddfstrt: 0x0010,
            ddfstop: 0x0018,
            bplpt: [0x0100, 0, 0, 0, 0, 0, 0, 0],
            bpl1mod: 0,
            bpl2mod: 0,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };

        let plan = plan_bitplane_dma_fetches(config, 0x0010, 0x0020).unwrap();

        assert_eq!(plan.words_per_row, 1);
        assert_eq!(
            plan.slots,
            vec![BitplaneDmaFetchSlot {
                hpos: 0x001F,
                order: 7,
                word_idx: 0,
                plane: 0,
                addr: 0x0100,
            }]
        );
        assert!(plan.line_complete);
        assert_eq!(plan.ptrs_after_range[0], 0x0102);
    }

    #[test]
    fn early_bitplane_ddfstart_disables_only_sprite_seven_dma() {
        assert!(!sprite_dma_disabled_by_bitplane_ddf(
            7,
            AgnusRevision::Ocs,
            0x1000,
            0,
            DMACON_DMAEN | DMACON_BPLEN,
            0x0030,
            0x0038,
            false,
        ));
        assert!(sprite_dma_disabled_by_bitplane_ddf(
            7,
            AgnusRevision::Ocs,
            0x1000,
            0,
            DMACON_DMAEN | DMACON_BPLEN,
            0x0028,
            0x0038,
            false,
        ));
        assert!(!sprite_dma_disabled_by_bitplane_ddf(
            6,
            AgnusRevision::Ocs,
            0x1000,
            0,
            DMACON_DMAEN | DMACON_BPLEN,
            0x0030,
            0x0038,
            false,
        ));
        assert!(sprite_dma_disabled_by_bitplane_ddf(
            7,
            AgnusRevision::Ocs,
            0x1000,
            0,
            DMACON_DMAEN | DMACON_BPLEN,
            0x0028,
            0x0028,
            false,
        ));
        assert!(!sprite_dma_disabled_by_bitplane_ddf(
            7,
            AgnusRevision::Ocs,
            0x1000,
            0,
            DMACON_DMAEN | DMACON_BPLEN,
            0x0038,
            0x0038,
            false,
        ));
        assert!(!sprite_dma_disabled_by_bitplane_ddf(
            7,
            AgnusRevision::Ocs,
            0x0000,
            0,
            DMACON_DMAEN | DMACON_BPLEN,
            0x0030,
            0x0038,
            false,
        ));
        assert!(!sprite_dma_disabled_by_bitplane_ddf(
            7,
            AgnusRevision::Ocs,
            0x1000,
            0,
            DMACON_DMAEN,
            0x0030,
            0x0038,
            false,
        ));
    }

    #[test]
    fn bitplane_dma_plan_clips_ddfstop_to_hard_fetch_window() {
        let config = BitplaneDmaFetchConfig {
            revision: AgnusRevision::Ocs,
            dmacon: DMACON_DMAEN | DMACON_BPLEN,
            fmode: 0,
            bplcon0: 0x1000,
            ddfstrt: 0x00D8,
            ddfstop: 0x00E0,
            bplpt: [0x0100, 0, 0, 0, 0, 0, 0, 0],
            bpl1mod: 0,
            bpl2mod: 0,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };

        let plan = plan_bitplane_dma_fetches(config, 0x00D8, 0x00E8).unwrap();

        assert_eq!(plan.words_per_row, 1);
        assert_eq!(
            plan.slots,
            vec![BitplaneDmaFetchSlot {
                hpos: 0x00DF,
                order: 7,
                word_idx: 0,
                plane: 0,
                addr: 0x0100,
            }]
        );
        assert!(plan.line_complete);
        assert_eq!(plan.ptrs_after_range[0], 0x0102);
    }

    #[test]
    fn bitplane_dma_plan_rejects_ddfstart_after_hard_fetch_window() {
        let config = BitplaneDmaFetchConfig {
            revision: AgnusRevision::Ocs,
            dmacon: DMACON_DMAEN | DMACON_BPLEN,
            fmode: 0,
            bplcon0: 0x1000,
            ddfstrt: 0x00E0,
            ddfstop: 0x00E0,
            bplpt: [0x0100, 0, 0, 0, 0, 0, 0, 0],
            bpl1mod: 0,
            bpl2mod: 0,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };

        assert!(plan_bitplane_dma_fetches(config, 0x00D8, 0x00E8).is_none());
    }

    #[test]
    fn ocs_bitplane_dma_plan_extends_equal_ddf_window_to_hard_stop() {
        let config = BitplaneDmaFetchConfig {
            revision: AgnusRevision::Ocs,
            dmacon: DMACON_DMAEN | DMACON_BPLEN,
            fmode: 0,
            bplcon0: 0x1000,
            ddfstrt: 0x0038,
            ddfstop: 0x0038,
            bplpt: [0x0100, 0, 0, 0, 0, 0, 0, 0],
            bpl1mod: 0,
            bpl2mod: 0,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };

        let plan = plan_bitplane_dma_fetches(config, 0x0038, 0x00E0).unwrap();

        assert_eq!(plan.words_per_row, 21);
        assert_eq!(plan.slots.len(), 21);
        assert_eq!(plan.slots.first().unwrap().hpos, 0x003F);
        assert_eq!(plan.slots.last().unwrap().hpos, 0x00DF);
        assert!(plan.line_complete);
        assert_eq!(plan.ptrs_after_range[0], 0x012A);
    }

    #[test]
    fn lores_ddfstop_uses_fetch_block_granularity() {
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
    }

    #[test]
    fn ecs_bitplane_dma_plan_stops_equal_ddf_window_after_one_fetch_cycle() {
        let config = BitplaneDmaFetchConfig {
            revision: AgnusRevision::Ecs8372Rev4,
            dmacon: DMACON_DMAEN | DMACON_BPLEN,
            fmode: 0,
            bplcon0: 0x1000,
            ddfstrt: 0x0038,
            ddfstop: 0x0038,
            bplpt: [0x0100, 0, 0, 0, 0, 0, 0, 0],
            bpl1mod: 0,
            bpl2mod: 0,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };

        let plan = plan_bitplane_dma_fetches(config, 0x0038, 0x0040).unwrap();

        assert_eq!(plan.words_per_row, 1);
        assert_eq!(plan.slots.len(), 1);
        assert_eq!(plan.slots[0].hpos, 0x003F);
        assert!(plan.line_complete);
        assert_eq!(plan.ptrs_after_range[0], 0x0102);
    }

    #[test]
    fn bitplane_words_per_row_obeys_hard_fetch_window_limits() {
        // ddfstop 0xE0 clamps to the 0xD8 hard stop: (0xD8-0x18)/8 + 1 = 25.
        assert_eq!(
            bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x0010, 0x00E0, false),
            25
        );
        // HARDDIS relaxes the stop ceiling to 0xE0: one more fetch slot -> 26.
        assert_eq!(
            bitplane_words_per_row(AgnusRevision::Ocs, 0x0000, 0, 0x0010, 0x00E0, true),
            26
        );
    }

    #[test]
    fn ddfstop_before_ddfstrt_runs_to_the_hardwired_stop() {
        // The stop comparator fires before the start, while no run is up,
        // so the run DDFSTRT starts ends at the hardwired stop. A DDFSTOP
        // past $FF aliases below the start through the register mask (the
        // Aladdin AGA intro programs $0100 under a 64-bit fetch).
        for (revision, ddfstop) in [
            (AgnusRevision::AgaAlice, 0x0100),
            (AgnusRevision::AgaAlice, 0x0010),
            (AgnusRevision::Ecs8372Rev4, 0x0000),
            (AgnusRevision::Ocs, 0x0030),
        ] {
            assert_eq!(
                effective_bitplane_ddf_window(revision, 0x1200, 0x0038, ddfstop, false),
                Some((0x0038, 0x00D8)),
                "{revision:?} DDFSTOP {ddfstop:#06X}"
            );
        }
        assert_eq!(
            effective_bitplane_ddf_window(AgnusRevision::AgaAlice, 0x1200, 0x0038, 0x0100, true),
            Some((0x0038, 0x00E0)),
            "HARDDIS relaxes the stop the run ends at"
        );
        // Lo-res BPL64: six 64-pixel gulps, the same row the explicit $D8
        // stop fetches, not a missing one.
        for ddfstop in [0x00D8, 0x0100, 0x0010] {
            assert_eq!(
                bitplane_words_per_row(AgnusRevision::AgaAlice, 0x1200, 3, 0x0038, ddfstop, false),
                24,
                "DDFSTOP {ddfstop:#06X}"
            );
        }
    }

    #[test]
    fn value_ddf_window_matches_the_flop_walk_for_single_run_stops() {
        // Wide-FMODE fetches take the value window; FMODE=0 fetches take
        // the flop walk. Every stop the window claims to model as a single
        // run must fetch the flop walk's steady-state word count. (An ECS
        // or AGA DDFSTOP between $18 and DDFSTRT fetches two runs and is
        // left out: see the TODO on `effective_bitplane_ddf_window`.)
        use super::ddf_register_mask;
        use crate::chipset::ddf_sequencer::{walk_static_line_into, DdfState, DDF_HARD_STOP_CCK};

        const BPLCON0: u16 = 0x1200;
        let single_run_stops: &[(u16, u16)] = &[
            (0x0038, 0x00D0),
            (0x0038, 0x00E0),
            (0x0038, 0x0000),
            (0x0038, 0x0010),
            (0x0038, 0x0018),
            (0x0038, 0x0100),
            (0x0060, 0x0000),
        ];
        let ocs_only_stops: &[(u16, u16)] = &[(0x00B0, 0x0080), (0x0060, 0x0020), (0x0060, 0x0060)];
        for (revision, ecs, aga) in [
            (AgnusRevision::Ocs, false, false),
            (AgnusRevision::Ecs8372Rev4, true, false),
            (AgnusRevision::AgaAlice, true, true),
        ] {
            let stops = single_run_stops
                .iter()
                .chain(ocs_only_stops.iter().filter(|_| !ecs));
            for &(ddfstrt, ddfstop) in stops {
                let mask = ddf_register_mask(revision);
                let mut state = DdfState {
                    bpv: true,
                    bmapen: true,
                    bplcon0: BPLCON0,
                    ..DdfState::default()
                };
                let mut words = 0usize;
                // The third line carries the flops of a settled display.
                for _ in 0..3 {
                    words = 0;
                    walk_static_line_into(
                        aga,
                        ecs,
                        ddfstrt & mask,
                        ddfstop & mask,
                        DDF_HARD_STOP_CCK,
                        COLORCLOCKS_PER_LINE as u16,
                        &mut state,
                        |fetch| words += usize::from(fetch.plane == 0),
                    );
                }
                assert_eq!(
                    bitplane_words_per_row(revision, BPLCON0, 0, ddfstrt, ddfstop, false),
                    words,
                    "{revision:?} DDFSTRT {ddfstrt:#06X} DDFSTOP {ddfstop:#06X}"
                );
            }
        }
    }

    #[test]
    fn harddis_widens_effective_ddf_window() {
        // Without HARDDIS the stop is clamped to 0xD8; with it, to 0xE0.
        assert_eq!(
            effective_bitplane_ddf_window(
                AgnusRevision::Ecs8372Rev4,
                0x1000,
                0x0038,
                0x00E0,
                false
            ),
            Some((0x0038, 0x00D8))
        );
        assert_eq!(
            effective_bitplane_ddf_window(AgnusRevision::Ecs8372Rev4, 0x1000, 0x0038, 0x00E0, true),
            Some((0x0038, 0x00E0))
        );
    }

    #[test]
    fn beamcon0_pal_bit_switches_video_standard_on_ecs() {
        let mut a =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        assert_eq!(a.video_standard(), VideoStandard::Pal);
        assert_eq!(a.current_frame_lines(), PAL_LINES);

        // Clearing the PAL bit selects NTSC geometry at runtime.
        a.write_beamcon0(0);
        assert_eq!(a.video_standard(), VideoStandard::Ntsc);
        assert_eq!(a.current_frame_lines(), NTSC_LINES);

        // Setting it again returns to PAL.
        a.write_beamcon0(BEAMCON0_PAL);
        assert_eq!(a.video_standard(), VideoStandard::Pal);
        assert_eq!(a.current_frame_lines(), PAL_LINES);

        // OCS Agnus has no BEAMCON0; the standard stays put.
        let mut ocs =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ocs);
        ocs.write_beamcon0(0);
        assert_eq!(ocs.video_standard(), VideoStandard::Pal);
    }

    #[test]
    fn beamcon0_standard_switch_clamps_vpos() {
        let mut a =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        a.vpos = 300; // valid PAL line, beyond the NTSC frame
        a.write_beamcon0(0); // -> NTSC (263 lines)
        assert!(a.vpos < NTSC_LINES);
    }

    #[test]
    fn loldis_stops_ntsc_long_line_toggle() {
        let mut a = Agnus::with_video_standard_and_revision(
            VideoStandard::Ntsc,
            AgnusRevision::Ecs8372Rev4,
        );
        // Plain NTSC alternates: after one short line, lol becomes true.
        a.advance_by_cck(COLORCLOCKS_PER_LINE);
        assert!(a.lol);

        // LOLDIS (PAL bit clear keeps NTSC) freezes the long-line toggle.
        a.write_beamcon0(BEAMCON0_LOLDIS);
        assert!(!a.long_line_toggles());
        a.advance_by_cck(a.current_line_cck());
        assert!(!a.lol);
        assert_eq!(a.current_line_cck(), COLORCLOCKS_PER_LINE);
    }

    #[test]
    fn vtotal_sets_programmable_frame_height() {
        let mut a =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        a.write_vtotal(199); // last line 199 -> 200-line frame
                             // Without VARBEAMEN the fixed PAL count still applies.
        assert_eq!(a.current_frame_lines(), PAL_LINES);

        a.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
        assert_eq!(a.current_frame_lines(), 200);
        assert_eq!(a.nominal_frame_lines(), 200);

        // Clearing VARBEAMEN reverts to the fixed standard count.
        a.write_beamcon0(BEAMCON0_PAL);
        assert_eq!(a.current_frame_lines(), PAL_LINES);
    }

    /// The visible window of a programmable scan runs from VBSTOP to
    /// VBSTRT (blank asserts at VBSTRT, clears at VBSTOP), wrapping
    /// through the frame top; without a usable programmable blank the
    /// whole frame is visible.
    #[test]
    fn programmable_visible_window_follows_vertical_blank() {
        let mut a =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        assert_eq!(a.programmable_visible_window(), None);

        // Programmable 31 kHz scan: 626 lines, blank wrapping through the top.
        a.write_vtotal(625);
        a.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
        assert_eq!(a.programmable_visible_window(), Some((0, 626)));

        a.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN | BEAMCON0_VARVBEN);
        a.write_vbstrt(613);
        a.write_vbstop(44);
        assert_eq!(a.programmable_visible_window(), Some((44, 569)));

        // Blank wholly below the frame top: visible wraps through it.
        a.write_vbstrt(10);
        a.write_vbstop(44);
        assert_eq!(a.programmable_visible_window(), Some((44, 626 - 44 + 10)));

        // Degenerate pairs fall back to the full frame.
        a.write_vbstrt(44);
        a.write_vbstop(44);
        assert_eq!(a.programmable_visible_window(), Some((0, 626)));
        a.write_vbstrt(10);
        a.write_vbstop(700); // clears past the last line
        assert_eq!(a.programmable_visible_window(), Some((0, 626)));
    }

    #[test]
    fn vtotal_overrides_lace_frame_selection() {
        let mut a =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        a.write_vtotal(149); // 150-line frame
        a.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
        // Programmable totals replace the fixed PAL counts, interlaced or
        // not: nothing here is 312 or 313 lines.
        assert_eq!(a.current_frame_lines(), 150);
        a.set_lace(true);
        assert_ne!(a.current_frame_lines(), PAL_LINES);
        assert_ne!(a.current_frame_lines(), PAL_LINES - 1);
    }

    /// An interlaced programmable scan alternates a short field of
    /// VTOTAL + 1 lines with a long field of VTOTAL + 2, following the
    /// long-field latch as the fixed standards do. Without LACE every
    /// field is VTOTAL + 1 lines whatever the latch holds.
    #[test]
    fn interlaced_programmable_scan_adds_a_line_to_the_long_field() {
        let mut a =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        a.write_htotal(0x81);
        a.write_vtotal(0x23D);
        a.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
        assert!(a.lof, "the latch powers up set");
        assert_eq!(a.current_frame_lines(), 0x23E, "no LACE: VTOTAL + 1");
        assert_eq!(a.nominal_frame_lines(), 0x23E);

        // The first laced field after a progressive display is short.
        a.update_interlace_long_frame(true);
        assert!(!a.lof);
        assert_eq!(a.current_frame_lines(), 0x23E);
        a.update_interlace_long_frame(true);
        assert!(a.lof);
        assert_eq!(a.current_frame_lines(), 0x23F, "long field: VTOTAL + 2");
        assert_eq!(a.nominal_frame_lines(), 0x23F);
        assert_eq!(a.nominal_frame_cck(), 574.5 * 130.0);

        // The beam really runs that many lines before wrapping.
        a.vpos = 0;
        a.hpos = 0;
        let tick = a.advance_by_cck(0x23E * 130);
        assert_eq!(tick.new_frames, 0);
        assert_eq!(a.vpos, 0x23E);
        assert_eq!(a.read_vposr() & 0x0007, 2);
        let tick = a.advance_by_cck(130);
        assert_eq!(tick.new_frames, 1);
        assert_eq!(a.vpos, 0);

        // VPOSW can force the latch; the field length follows it.
        a.write_vposw(0x0000);
        assert_eq!(a.current_frame_lines(), 0x23E);
        a.write_vposw(0x8000);
        assert_eq!(a.current_frame_lines(), 0x23F);

        // Leaving interlace with the latch set goes back to VTOTAL + 1.
        a.update_interlace_long_frame(false);
        assert!(a.lof);
        assert_eq!(a.current_frame_lines(), 0x23E);
    }

    /// VARBEAMEN does not stop the long/short line toggle. With the PAL
    /// bit and LOLDIS both clear the lines of a programmable scan
    /// alternate HTOTAL + 1 and HTOTAL + 2 colour clocks; LOLDIS or the
    /// PAL bit pins them at HTOTAL + 1.
    #[test]
    fn programmable_scan_toggles_long_lines_until_loldis_or_pal() {
        let mut a = Agnus::with_video_standard_and_revision(
            VideoStandard::Ntsc,
            AgnusRevision::Ecs8372Rev4,
        );
        a.write_htotal(140); // short line: 141 colour clocks
        a.write_vtotal(399);
        a.write_beamcon0(BEAMCON0_VARBEAMEN); // PAL and LOLDIS clear
        assert!(a.long_line_toggles());
        assert!(!a.lol);
        assert_eq!(a.current_line_cck(), 141);
        a.advance_by_cck(141);
        assert_eq!((a.vpos, a.hpos), (1, 0));
        assert!(a.lol);
        assert_eq!(a.current_line_cck(), 142, "long line: HTOTAL + 2");
        a.advance_by_cck(142);
        assert_eq!((a.vpos, a.hpos), (2, 0));
        assert!(!a.lol);
        assert_eq!(a.read_vposr() & 0x0080, 0);

        // The line-start deadline counts both lengths: two short lines
        // and one long line from the start of line 2 to line 5.
        assert_eq!(a.cck_until_line_start(5), Some(141 + 142 + 141));
        // Mean field length for the refresh rate: 400 lines of 141.5.
        assert_eq!(a.nominal_frame_cck(), 400.0 * 141.5);

        a.write_beamcon0(BEAMCON0_VARBEAMEN | BEAMCON0_LOLDIS);
        assert!(!a.long_line_toggles());
        a.advance_by_cck(141 * 3);
        assert_eq!(a.vpos, 5);
        assert!(!a.lol);
        assert_eq!(a.current_line_cck(), 141);

        a.write_beamcon0(BEAMCON0_VARBEAMEN | BEAMCON0_PAL);
        assert!(!a.long_line_toggles());
        a.advance_by_cck(141 * 3);
        assert_eq!(a.vpos, 8);
        assert_eq!(a.current_line_cck(), 141);
    }

    #[test]
    fn vtotal_zero_does_not_underflow() {
        let mut a =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        a.write_vtotal(0); // 1-line frame
        a.write_beamcon0(BEAMCON0_PAL | BEAMCON0_VARBEAMEN);
        assert_eq!(a.current_frame_lines(), 1);
        // These exercise the `current_frame_lines() - 1` clamp sites.
        a.set_video_standard(VideoStandard::Ntsc);
        a.set_lace(true);
        a.advance_by_cck(COLORCLOCKS_PER_LINE * 2);
    }

    #[test]
    fn bitplane_dma_plan_uses_current_pointers_for_partial_line_ranges() {
        let config = BitplaneDmaFetchConfig {
            revision: AgnusRevision::Ecs8372Rev4,
            dmacon: DMACON_DMAEN | DMACON_BPLEN,
            fmode: 0,
            bplcon0: 0x2000,
            ddfstrt: 0x0038,
            ddfstop: 0x0038,
            bplpt: [0x0100, 0x0202, 0, 0, 0, 0, 0, 0],
            bpl1mod: 4,
            bpl2mod: 6,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };

        let plan = plan_bitplane_dma_fetches(config, 0x003C, 0x0040).unwrap();

        assert_eq!(
            plan.slots,
            vec![BitplaneDmaFetchSlot {
                hpos: 0x003F,
                order: 7,
                word_idx: 0,
                plane: 0,
                addr: 0x0100,
            }]
        );
        assert!(plan.line_complete);
        assert_eq!(plan.ptrs_after_range[0], 0x0106);
        assert_eq!(plan.ptrs_after_range[1], 0x0208);
    }

    #[test]
    fn bitplane_dma_plan_requires_master_dma_enable() {
        let config = BitplaneDmaFetchConfig {
            revision: AgnusRevision::Ocs,
            dmacon: DMACON_BPLEN,
            fmode: 0,
            bplcon0: 0x1000,
            ddfstrt: 0x0038,
            ddfstop: 0x0038,
            bplpt: [0x0100, 0, 0, 0, 0, 0, 0, 0],
            bpl1mod: 0,
            bpl2mod: 0,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };

        assert!(plan_bitplane_dma_fetches(config, 0x0038, 0x0040).is_none());
    }

    /// Plan 3.3: FMODE widens the fetch. The DDF window completes whole
    /// fetch units from the DDFSTRT comparator and each active slot moves
    /// 1/2/4 consecutive words.
    #[test]
    fn fmode_scales_words_per_row_and_fetch_plan() {
        let aga = AgnusRevision::AgaAlice;
        // Standard lores window $38..$D0: 20 blocks at FMODE=0.
        assert_eq!(
            bitplane_words_per_row(aga, 0x0000, 0, 0x0038, 0x00D0, false),
            20
        );
        // FMODE=3 lores: 32-cck units, 4 words per unit. The raw $38..$D0
        // DDF span rounds up to 6 units -> 24 words.
        assert_eq!(
            bitplane_words_per_row(aga, 0x0000, 3, 0x0038, 0x00D0, false),
            24
        );
        // A window that does not divide evenly still completes the last
        // unit: from the raw $38, ($60-$38) rounds up to 2 units, then the
        // tail unit is completed -> 12 words.
        assert_eq!(
            bitplane_words_per_row(aga, 0x0000, 3, 0x0038, 0x0060, false),
            12
        );
        // Hires FMODE=1: 8-cck units of one 32-bit fetch (2 words).
        assert_eq!(
            bitplane_words_per_row(aga, 0x8000, 1, 0x003C, 0x00D4, false),
            40
        );

        // FMODE=3 lores plan: groups of 4 consecutive words share one slot
        // hpos; the lores slot sequence is packed into the first 8 cck of the
        // 32-cck unit; pointers advance 2 bytes per word.
        let config = BitplaneDmaFetchConfig {
            revision: aga,
            dmacon: DMACON_DMAEN | DMACON_BPLEN,
            bplcon0: 0x1000, // 1 plane lores
            fmode: 3,
            ddfstrt: 0x0038,
            ddfstop: 0x0060,
            bplpt: [0x0100, 0, 0, 0, 0, 0, 0, 0],
            bpl1mod: 0,
            bpl2mod: 0,
            addr_mask: 0x001F_FFFF,
            harddis: false,
        };
        let plan = plan_bitplane_dma_fetches(config, 0x0038, 0x00A0).expect("plan");
        // DDFSTRT $38 arms the sequencer directly; DDFSTOP $60 still rounds
        // through the final 32-cck unit, so the row is 12 words.
        assert_eq!(plan.words_per_row, 12);
        assert_eq!(plan.slots.len(), 12, "12 words for the single plane");
        // Plane 1's lores order-7 slot is in the first 8 cck of the unit.
        let unit_offset = 7;
        assert_eq!(plan.slots[0].hpos, 0x38 + unit_offset);
        assert_eq!(
            plan.slots[3].hpos,
            0x38 + unit_offset,
            "words share the slot"
        );
        assert_eq!(plan.slots[4].hpos, 0x38 + 32 + unit_offset, "next unit");
        let addrs: Vec<u32> = plan.slots.iter().map(|slot| slot.addr).collect();
        assert_eq!(
            addrs,
            (0..12).map(|w| 0x0100 + w * 2).collect::<Vec<_>>(),
            "consecutive words"
        );
        assert!(plan.line_complete);
        assert_eq!(plan.ptrs_after_range[0], 0x0100 + 24);
    }

    #[test]
    fn aga_wide_fetch_address_bits_come_from_the_fetch_phase() {
        // 32-bit mode: an aligned pointer reads two consecutive words, while
        // an address with bit 1 already set aliases both phases to that word.
        assert_eq!(wide_fetch_word_address(0x0100, 1, 0), 0x0100);
        assert_eq!(wide_fetch_word_address(0x0100, 1, 1), 0x0102);
        assert_eq!(wide_fetch_word_address(0x0102, 1, 0), 0x0102);
        assert_eq!(wide_fetch_word_address(0x0102, 1, 1), 0x0102);

        // Page mode duplicates the first word. A 64-bit fetch similarly ORs
        // in bits 1-2, so a pointer already carrying bit 2 aliases phases.
        assert_eq!(wide_fetch_word_address(0x0100, 2, 0), 0x0100);
        assert_eq!(wide_fetch_word_address(0x0100, 2, 1), 0x0100);
        assert_eq!(
            (0..4)
                .map(|word| wide_fetch_word_address(0x0104, 3, word))
                .collect::<Vec<_>>(),
            vec![0x0104, 0x0106, 0x0104, 0x0106]
        );
    }

    #[test]
    fn aga_resolution_and_fmode_bound_the_fetchable_plane_count() {
        let lores_8 = 0x0010;
        let hires_5 = 0xD000;
        let shres_3 = 0x3040;
        let shres_5 = 0x5040;
        let shres_8 = 0x0050;

        for fmode in 0..=3 {
            assert_eq!(bitplane_dma_planes_for_fmode(lores_8, fmode, true), 8);
        }
        assert_eq!(bitplane_dma_planes_for_fmode(hires_5, 0, true), 0);
        assert_eq!(bitplane_dma_planes_for_fmode(hires_5, 1, true), 5);
        assert_eq!(bitplane_dma_planes_for_fmode(shres_3, 0, true), 0);
        assert_eq!(bitplane_dma_planes_for_fmode(shres_3, 1, true), 3);
        assert_eq!(bitplane_dma_planes_for_fmode(shres_5, 2, true), 0);
        assert_eq!(bitplane_dma_planes_for_fmode(shres_5, 3, true), 5);
        assert_eq!(bitplane_dma_planes_for_fmode(shres_8, 3, true), 8);

        // Pre-AGA decoding is independent of FMODE, which does not exist.
        assert_eq!(bitplane_dma_planes_for_fmode(0x7000, 3, false), 4);
    }

    #[test]
    fn wide_fmode_counts_units_from_raw_ddfstart() {
        let aga = AgnusRevision::AgaAlice;
        // Hi-res FMODE=3 has 16-CCK fetch units. A lo-res-style DDFSTRT $38
        // starts the sequencer at $38, not at an absolute $30 boundary, while
        // DDFSTOP $C0 still rounds through the final unit:
        // ceil(($C0-$38)/16)+1 = 10 units * 4 words = 40 words/row. This is
        // the width expected by interleaved 8-plane effects using BPLxMOD for
        // seven skipped planes per row.
        assert_eq!(
            bitplane_words_per_row(aga, 0x8000, 3, 0x0038, 0x00C0, false),
            40
        );
        // A grid-aligned DDFSTRT gives the same count for this DDFSTOP.
        assert_eq!(
            bitplane_words_per_row(aga, 0x8000, 3, 0x0030, 0x00C0, false),
            40
        );
        // FMODE=0 has 8-CCK units, which already divide the standard hi-res
        // DDFSTRT $3C, so it is never anchored: $3C/$D4 keeps its 40 words.
        assert_eq!(
            bitplane_words_per_row(aga, 0x8000, 0, 0x003C, 0x00D4, false),
            40
        );
    }

    /// Every ECS Agnus reports one ID, 1 MB or 2 MB: $20 PAL, $30 NTSC. The
    /// $22/$23 values belong to Alice, and reporting $22 for the 2 MB part made
    /// ShowConfig call an ECS A3000 an "AGA Alice R1" machine.
    #[test]
    fn vposr_reports_the_same_chipset_id_for_every_ecs_agnus() {
        for revision in [AgnusRevision::Ecs8372Rev4, AgnusRevision::Ecs8375] {
            let pal = Agnus::with_video_standard_and_revision(VideoStandard::Pal, revision);
            assert_eq!(pal.read_vposr() & 0x7F00, 0x2000, "{revision:?} PAL");
            let ntsc = Agnus::with_video_standard_and_revision(VideoStandard::Ntsc, revision);
            assert_eq!(ntsc.read_vposr() & 0x7F00, 0x3000, "{revision:?} NTSC");
        }
        // Alice is what $23 means, and it is a different chip.
        let aga =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::AgaAlice);
        assert_eq!(aga.read_vposr() & 0x7F00, 0x2300);
    }

    #[test]
    fn light_pen_trigger_latches_beam_for_vposr_vhposr() {
        let mut agnus = Agnus::with_video_standard(VideoStandard::Pal);
        agnus.set_lpen(true);
        agnus.advance_by_cck(100 * COLORCLOCKS_PER_LINE + 0x40);
        assert_eq!(agnus.vpos, 100);
        assert_eq!(agnus.hpos, 0x40);
        agnus.trigger_light_pen();

        // The latch freezes the read while the beam moves on.
        agnus.advance_by_cck(50);
        assert_eq!(agnus.read_vhposr(), (100 << 8) | 0x40);
        assert_eq!(agnus.read_vposr() & 0x0001, 0);

        // A second pulse in the same field is ignored.
        agnus.advance_by_cck(COLORCLOCKS_PER_LINE);
        agnus.trigger_light_pen();
        assert_eq!(agnus.read_vhposr(), (100 << 8) | 0x40);

        // Disabling LPEN returns the live counters.
        agnus.set_lpen(false);
        assert_eq!(agnus.read_vhposr() >> 8, agnus.vpos as u16 & 0xFF);
    }

    #[test]
    fn light_pen_without_pulse_latches_end_of_field() {
        let mut agnus = Agnus::with_video_standard(VideoStandard::Pal);
        agnus.set_lpen(true);
        // A full field passes with no pen pulse: the latch freezes the
        // end-of-field position (last line, end of line).
        agnus.advance_by_cck(PAL_LINES * COLORCLOCKS_PER_LINE + 10);
        let expect_v = ((PAL_LINES - 1) & 0xFF) as u16;
        let expect_h = (COLORCLOCKS_PER_LINE - 1) as u16 & 0xFF;
        assert_eq!(agnus.read_vhposr(), (expect_v << 8) | expect_h);

        // The new field re-arms the latch: a pulse overwrites it.
        agnus.advance_by_cck(5 * COLORCLOCKS_PER_LINE - 10 + 0x20);
        agnus.trigger_light_pen();
        assert_eq!(agnus.read_vhposr(), (5 << 8) | 0x20);
    }

    #[test]
    fn ecs_lpendis_reads_the_running_counters_past_a_pen_pulse() {
        let mut agnus =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        agnus.set_lpen(true);
        agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_LPENDIS);
        agnus.advance_by_cck(10 * COLORCLOCKS_PER_LINE + 0x30);
        agnus.trigger_light_pen();
        // The latched value is ignored: reads stay live.
        assert_eq!(
            agnus.read_vhposr(),
            (10 << 8) | (0x30 + VHPOSR_LOOKAHEAD_CCK as u16)
        );
        agnus.advance_by_cck(2);
        assert_eq!(
            agnus.read_vhposr(),
            (10 << 8) | (0x32 + VHPOSR_LOOKAHEAD_CCK as u16)
        );
        // LPENDIS selects the readback only. The pulse was latched
        // underneath and shows as soon as the bit is cleared.
        agnus.write_beamcon0(BEAMCON0_PAL);
        assert_eq!(agnus.read_vhposr(), (10 << 8) | 0x30);
    }

    /// With LPEN set and no pen pulse the latch freezes at the end of each
    /// field, and a position latched before LPENDIS was set is still held.
    /// Neither may reach the position registers while LPENDIS is set: they
    /// read the running beam, on both VPOSR and VHPOSR.
    #[test]
    fn ecs_lpendis_reads_the_running_counters_past_a_held_latch() {
        let mut agnus =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        agnus.set_lpen(true);
        // A whole field with no pulse: the end-of-field position is held.
        agnus.advance_by_cck(PAL_LINES * COLORCLOCKS_PER_LINE + 0x20);
        let held = agnus.read_vhposr();
        assert_eq!(held >> 8, ((PAL_LINES - 1) & 0xFF) as u16);
        assert_eq!(agnus.read_vposr() & 0x0001, 1);

        agnus.write_beamcon0(BEAMCON0_PAL | BEAMCON0_LPENDIS);
        assert_eq!(
            agnus.read_vhposr(),
            0x20 + VHPOSR_LOOKAHEAD_CCK as u16,
            "line 0 of the running beam"
        );
        assert_eq!(agnus.read_vposr() & 0x0001, 0);
        agnus.advance_by_cck(3 * COLORCLOCKS_PER_LINE);
        assert_eq!(
            agnus.read_vhposr(),
            (3 << 8) | (0x20 + VHPOSR_LOOKAHEAD_CCK as u16)
        );

        // OCS has no BEAMCON0: the same write changes nothing there.
        let mut ocs = Agnus::with_video_standard(VideoStandard::Pal);
        ocs.set_lpen(true);
        ocs.advance_by_cck(PAL_LINES * COLORCLOCKS_PER_LINE + 0x20);
        let held = ocs.read_vhposr();
        ocs.write_beamcon0(BEAMCON0_PAL | BEAMCON0_LPENDIS);
        assert_eq!(ocs.read_vhposr(), held);
    }

    #[test]
    fn hhposw_latches_on_ecs_only() {
        let mut ocs = Agnus::with_video_standard(VideoStandard::Pal);
        ocs.write_hhposw(0x0123);
        assert_eq!(ocs.hhpos(), 0);

        let mut ecs =
            Agnus::with_video_standard_and_revision(VideoStandard::Pal, AgnusRevision::Ecs8372Rev4);
        ecs.write_hhposw(0x3123);
        assert_eq!(ecs.hhpos(), 0x0123, "9-bit horizontal latch");
    }

    #[test]
    fn light_pen_target_latches_at_the_pen_colour_clock_whatever_the_advance_chunk() {
        let mut agnus = Agnus::with_video_standard(VideoStandard::Pal);
        agnus.set_lpen(true);
        agnus.set_light_pen_target(Some((50, 0x60)));
        // Awkward chunks across the target line: the latch takes the pen's
        // own colour clock, not the end of whichever chunk crossed it.
        while agnus.vpos < 52 {
            agnus.advance_by_cck(37);
        }
        assert_eq!(agnus.read_vhposr(), (50 << 8) | 0x60);
        // One latch per field: moving the pen later in the same field does
        // not re-latch until the next field sweeps past it.
        agnus.set_light_pen_target(Some((60, 0x10)));
        while agnus.vpos < 62 {
            agnus.advance_by_cck(37);
        }
        assert_eq!(agnus.read_vhposr(), (50 << 8) | 0x60);
        agnus.advance_by_cck(PAL_LINES * COLORCLOCKS_PER_LINE);
        assert_eq!(agnus.read_vhposr(), (60 << 8) | 0x10);
        // Lifting the pen: the field it latched in keeps its latch, and the
        // first field with no pulse ends with the end-of-field default.
        agnus.set_light_pen_target(None);
        agnus.advance_by_cck(PAL_LINES * COLORCLOCKS_PER_LINE);
        assert_eq!(agnus.read_vhposr(), (60 << 8) | 0x10);
        agnus.advance_by_cck(PAL_LINES * COLORCLOCKS_PER_LINE);
        let expect_v = ((PAL_LINES - 1) & 0xFF) as u16;
        let expect_h = (COLORCLOCKS_PER_LINE - 1) as u16 & 0xFF;
        assert_eq!(agnus.read_vhposr(), (expect_v << 8) | expect_h);
    }

    #[test]
    fn light_pen_target_at_the_start_of_a_line_latches_colour_clock_zero() {
        let mut agnus = Agnus::with_video_standard(VideoStandard::Pal);
        agnus.set_lpen(true);
        agnus.set_light_pen_target(Some((20, 0)));
        agnus.advance_by_cck(25 * COLORCLOCKS_PER_LINE + 3);
        assert_eq!(agnus.read_vhposr(), 20 << 8);
    }
}
