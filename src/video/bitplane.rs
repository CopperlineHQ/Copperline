// SPDX-License-Identifier: GPL-3.0-or-later

//! Decode the Amiga's planar bitmap into a packed RGBA8 framebuffer.
//!
//! The Copper is executed by the bus as beam time advances. Rendering
//! replays the recorded custom-register writes for the most recently
//! completed frame so scanline and horizontal palette/control changes
//! are based on scheduled execution rather than reparsing COP1LC.

use super::FrameGeometry;
#[cfg(test)]
use super::FB_PIXELS;
use super::{FB_HEIGHT, FB_WIDTH, MAX_VISIBLE_LINES};
use crate::bus::{
    BeamChipRamWrite, BeamRegisterWrite, BeamWriteSource, Bus, CapturedBitplaneRow,
    CapturedSpriteLine, HeldSpriteLine, RenderRegisterSnapshot, VideoRenderFrameTiming,
};
use crate::chipset::agnus::{
    bitplane_dma_planes_for_fmode, ddf_hard_bounds, sprite_dma_disabled_by_bitplane_ddf,
    AgnusRevision, COLORCLOCKS_PER_LINE,
};
#[cfg(test)]
use crate::chipset::denise::BPLCON3_PF2OF_DEFAULT;
use crate::chipset::denise::{
    color_register_value, rgb12_to_rgb24, rgb12_to_rgba8, rgb24_to_rgba8, BitplaneMode,
    DeniseRevision, DiwHigh, Palette, COLOR_RGB_MASK, COLOR_TRANSPARENCY_BIT,
};
#[cfg(feature = "profile-stats")]
use crate::timebase::Instant;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

#[cfg(feature = "profile-stats")]
type RenderTimingStart = Instant;
/// Zero-sized stand-in for a render phase's start time when phase timing
/// is compiled out. A named marker rather than `()` so every phase keeps
/// its `let x_started = render_timing_start();` binding in both builds.
#[cfg(not(feature = "profile-stats"))]
#[derive(Clone, Copy)]
struct RenderTimingStart;

#[inline(always)]
fn render_timing_start() -> RenderTimingStart {
    #[cfg(feature = "profile-stats")]
    {
        Instant::now()
    }
    #[cfg(not(feature = "profile-stats"))]
    {
        RenderTimingStart
    }
}

#[inline(always)]
fn render_timing_elapsed(started: RenderTimingStart) -> u128 {
    #[cfg(feature = "profile-stats")]
    {
        started.elapsed().as_nanos()
    }
    #[cfg(not(feature = "profile-stats"))]
    {
        let _ = started;
        0
    }
}

// Beam-to-framebuffer conversion anchors for the pragmatic renderer.
// They are derived from the OCS PAL display window/fetch positions
// used by DiagROM and the boot ROM screen, not from a cycle-exact
// Denise/Agnus scheduler.
#[cfg_attr(not(test), allow(dead_code))]
const PAL_VISIBLE_LINE0: i32 = 0x2C;
// Framebuffer x=0 anchor. Held deep left of the standard display start so the
// framebuffer captures the deep-left overscan a real Denise can display,
// matching vAmiga's 716-wide regression cutout. The value pins the DIW
// comparator mapping: a DIWSTRT hstart H opens the window at framebuffer
// x = (H - this) * 2, and real hardware puts the standard $81 edge at x = 62
// (2H - 196; measured on the sblit0_A500_ECS.jpeg partial swatch columns,
// which show the bitmap's first lo-res pixel fully visible at the edge).
const DIW_HSTART_FB0: i32 = 0x62;
const STANDARD_DIW_HSTART: i32 = 0x81;
// Standard DIWSTRT $81 is the visible window edge. Both a standard lo-res
// ($38 DDF) and standard hi-res ($3C DDF) picture start their first fetched
// sample flush at that edge: the references position bitplane sample 0 at
// framebuffer x = (reference - DIW_HSTART_FB0) * 2, and DIW_HSTART_FB0 (0x62)
// with reference 0x81 puts sample 0 at x = 62, exactly where the 2H-196
// comparator opens the window. A standard 20-word lo-res / 40-word hi-res row
// then fills the window's 320 lo-res / 640 hi-res samples flush to both edges,
// matching vAmiga (verified on the vAmigaTS Denise/Registers/BPLCON0/modes
// A500 references, which reach 0.000% only when the hi-res picture sits flush).
//
// Hi-res briefly used reference 0x82: that kept the picture "beam-anchored" at
// x = 64 after the comparator moved to x = 62 (2H-196), which left the picture
// two hi-res pixels inside the window and clipped its rightmost fetched pixel
// against the window's closing edge -- e.g. the AmigaDOS window's right border
// on KS1.3 (the "binary" demo, r.adf) vanished. Because hi-res has one
// framebuffer pixel per sample (lo-res has two), the +1 reference bump that
// kept lo-res flush over-shifted hi-res by two, so hi-res needs the same 0x81
// reference as lo-res to stay flush at the window edge.
// See `fetch_reference` below.
const DIW_HSTART_FETCH_REFERENCE_LORES: i32 = 0x81;
const DIW_HSTART_FETCH_REFERENCE_HIRES: i32 = 0x81;
// Register/copper-write x=0 anchor, in colour clocks. Moved left by 8 colour
// clocks in lockstep with DIW_HSTART_FB0 (16 lo-res pixels) so register writes
// and bitplane pixels still register against each other after widening.
//
// This anchor is the beam-position -> framebuffer-x mapping of the write
// domain. It maps events recorded at their Denise-effective position (the
// carrying chip-bus slot plus DENISE_WRITE_EFFECT_DELAY_CCK, source
// independent -- see `Bus::record_render_write`), so it did NOT move when
// the Copper WAIT comparator lookahead moved copper write landings 4 colour
// clocks earlier on the bus, nor when CPU-sourced events switched from the
// post-bus-cycle beam position to the same slot-referenced delay: a write
// carried by a given bus slot produces pixels at the same place regardless
// of who performed it. Copper-vs-fetch races compare both sides through
// this same anchor, so they follow the corrected bus landings automatically.
const COPPER_WAIT_HPOS_FB0: i32 = 0x28;
/// COLORxx writes feed Denise's final colour-selection/output path. Denise
/// applies copper/CPU colour-register changes in the palette/output phase,
/// ahead of register writes that feed the bitplane shifter. This anchor keeps
/// COLORxx changes one lores pixel ahead of the generic beam/write domain,
/// matching vAmiga's model where COLORxx is recorded at the current output
/// pixel while BPLCON/DDF/sprite data paths carry explicit pixel delays. OCS
/// Denise (8362) and ECS Denise (8373) share this timing exactly -- the only
/// OCS/ECS colour-path difference is the OCS 12-bit value mask -- so this
/// anchor is revision-independent across OCS/ECS.
///
/// AGA Lisa delays colour changes by one hires pixel relative to OCS/ECS.
/// The renderer's framebuffer is hires-granularity, so the revision-specific
/// delay is applied as one output sample after this common beam anchor.
///
/// STOP before retuning this. If a scene's colours or copper-driven picture
/// look horizontally shifted, the cause is usually bitplane fetch/DDF
/// alignment, sprite arming, or a missed write-domain delay, not this final
/// colour-output anchor. The anchor maps events recorded at their
/// Denise-effective position (bus landing plus the write-effect delay, see
/// `Bus::record_render_write`), so it did not move when the Copper WAIT
/// comparator lookahead fix moved copper bus landings four colour clocks
/// earlier.
const COLOR_WRITE_HPOS_FB0: i32 = 0x35;
/// Denise's texture/output line starts at the hblank-start counter value. Beam
/// positions before this are the wrapped tail of the previous output line, so
/// a colour write there must draw at the far right of the previous row while
/// still updating the palette seen by the following row.
const DENISE_HBLANK_START_HPOS: u32 = 0x12;
/// AGA BPLCON4's low sprite-palette byte follows Lisa's sprite colour lookup
/// path, which reaches sprite output earlier than ordinary COLORxx palette
/// writes. Keep it separate from COLOR replay so copper palette gradients stay
/// in the Denise palette-output phase on OCS/ECS.
const SPRITE_PALETTE_CONTROL_HPOS_FB0: i32 = 0x36;
/// SPRxPOS and SPRxDATx writes feed Denise's sprite comparator/latches seven
/// CCK ahead of the normal register/output beam domain. Manual sprite replays
/// use this earlier domain so adjacent position writes can abut at their
/// programmed HSTARTs, and data writes that beat the comparator load the same
/// scanline.
const SPRITE_REGISTER_WRITE_PIPELINE_CCK: u32 = 7;
/// Copper-sourced sprite register writes use a shorter reposition pipeline.
/// The Copper WAIT-comparator lookahead model advanced the Copper's bus-cycle
/// bookkeeping four colour clocks so register VALUE landings match the vAmiga
/// copper trace (SPR0CTL behind a WAIT lands at hpos $22, the vAmigaTS
/// spritedma/interfere photo position). The horizontal sprite comparator
/// reload is a fixed Denise pipeline measured from the real bus write, and a
/// copper-driven sprite multiplexer's reposition intervals must land where the
/// demo author (and vAmiga) place them, so the reposition domain carries that
/// four-clock lookahead back out. Without it every per-line SPRxPOS reposition
/// lands four colour clocks early, so the sprite copies fall into the wrong
/// interval and leave horizontal streaks trailing the reveal.
const COPPER_SPRITE_REGISTER_WRITE_PIPELINE_CCK: u32 = SPRITE_REGISTER_WRITE_PIPELINE_CCK - 4;
/// Framebuffer-x offset between the copper/register coordinate
/// ([`COPPER_WAIT_HPOS_FB0`], used to place beam-timed register writes) and the
/// bitplane/DIW coordinate ([`DIW_HSTART_FB0`], used to place fetched bitplane
/// pixels, which bakes in the Agnus-fetch -> Denise-display pipeline delay).
///
/// A register write at copper-x maps to bitplane-x `copper_x - this`. Bitplane
/// control writes (BPLCON scroll/mode) feed the bitplane shifter, so the scroll
/// they set must be applied to the pixels they actually control. Without this
/// correction a per-line scroll write lands
/// to the right of the first fetched word it governs, leaving that word's left
/// edge using the previous line's stale scroll -- a duplicate ("E-clone") of the
/// playfield's left edge in the deep left overscan at maximum scroll.
const BITPLANE_CONTROL_PIPELINE_FB: usize =
    ((DIW_HSTART_FB0 - COPPER_WAIT_HPOS_FB0 * 2) * 2) as usize;
/// Framebuffer-x offset between the generic register/beam domain
/// ([`COPPER_WAIT_HPOS_FB0`]) and Denise's colour-selection/output phase
/// ([`COLOR_WRITE_HPOS_FB0`]).
///
/// BPLCON0's HAM select does not feed the bitplane shifter: it picks how the
/// already-serialised index is turned into a colour, the same final stage a
/// COLORxx write feeds. A HAM select and a COLORxx write carried by the same
/// chip-bus slot therefore change the picture at the same pixel (vAmiga
/// `Denise::setBPLCON0` records the HAM change one colour clock after the slot
/// and then backs it up by one colour clock -- `pos.pixel() - 4` in its
/// quarter-CCK pixel units -- landing exactly on the `pos.pixel()` that
/// `Denise::pokeCOLORxx` uses).
///
/// Sampled in the generic register domain instead, a mid-line HAM select lands
/// this many framebuffer pixels late: Hollywood Poker Pro turns HAM off at
/// hp $A2 to draw its EHB scoreboard beside the HAM photo, and the scoreboard's
/// left 24 lo-res columns rendered as HAM modify-blue smears of the panel greys.
const DENISE_HAM_SELECT_PIPELINE_FB: usize =
    ((COLOR_WRITE_HPOS_FB0 - COPPER_WAIT_HPOS_FB0) * 4) as usize;
/// Manual BPLxDAT display placement (the "chunky copper" technique: BPL1DAT
/// written by the copper or CPU with bitplane DMA off, e.g. the Desire
/// "Hamazing" Hexagon scene).
///
/// A manual BPL1DAT write loads Denise's holding register, but the serialiser
/// does not start shifting at the write position: it parallel-loads the held
/// word on its free-running word cadence -- the same load strobe DMA-fetched
/// words use -- so the batch snaps to the next word-grid slot after the write
/// lands and is DIW-clipped there like any fetched pixel. Measured on vAmiga
/// with `timing-test/bplprobe-dat.asm` (WAIT-position sweeps against the DIW
/// border, lores and hires): bars from writes 4 ccks apart land in the same
/// 8-cck slot in lores pairs, hires bars move per 4-cck slot, a batch whose
/// slot starts left of DIW HSTART shows only its in-window tail, and
/// re-arming before the next load strobe replaces the held word (back-to-back
/// MOVEs produce one batch, not two -- the second segment overdraws the first
/// at the same slot x).
///
/// The grid, in framebuffer x: slots repeat every shifter word (32 px lores,
/// 16 px hires, 8 px shres by extrapolation -- no shres reference exists) and
/// sit at x = 30 (mod 32) lores / 14 (mod 16) hires, i.e. the grid passes
/// exactly through the DIW HSTART $81 column (x 62). Snapping compares the slot against the
/// write's bus landing; recorded event positions carry the Denise
/// write-effect offset, backed out here as this probe-calibrated constant
/// (bands @35/@37 bracket it to 6..14 framebuffer pixels; 8 = 2 ccks).
const MANUAL_BPL_LOAD_LOOKBACK_FB: i32 = 8;
/// Lores manual-batch load-grid anchor: framebuffer x of a slot, mod 32
/// ([`MANUAL_BPL_LOAD_LOOKBACK_FB`] has the calibration story).
const MANUAL_BPL_LOAD_GRID_ANCHOR_FB: i32 = 30;
/// Framebuffer x of the left edge of the standard (non-overscan) display. The
/// columns to its left are overscan border that a real PAL display crops.
pub(crate) const STANDARD_VISIBLE_X0: usize = ((STANDARD_DIW_HSTART - DIW_HSTART_FB0) * 2) as usize;
/// Standard PAL display right edge (DIWSTOP H), in colour clocks. Columns to
/// its right are overscan a real PAL display crops. OCS forces DIWSTOP bit 8,
/// so the stock $2CC1 DIWSTOP yields $1C1.
const STANDARD_DIW_HSTOP: i32 = 0x1C1;

/// Horizontal presentation shift, in framebuffer pixels, that recentres a
/// standard (non-overscan) display inside the overscan field buffer.
///
/// The framebuffer anchors a deep slab of left overscan ([`DIW_HSTART_FB0`] is
/// 0x20 colour clocks left of the standard display start = 64 hi-res px) but
/// only a few px of right overscan, so a stock display sits right-of-centre
/// compared with vAmiga/FS-UAE, which crop overscan roughly symmetrically.
/// Shifting the picture left by half the border asymmetry centres it.
///
/// Returns 0 (leave the frame untouched) whenever the window uses left *or*
/// right overscan, so overscan demos -- which deliberately fetch into the
/// border -- are presented exactly as rendered and never clipped.
pub fn present_h_shift(diw_h_start: u16, diw_h_stop: u16) -> usize {
    let h_start = diw_h_start as i32;
    let h_stop = diw_h_stop as i32;
    if h_start < STANDARD_DIW_HSTART || h_stop > STANDARD_DIW_HSTOP {
        0
    } else {
        standard_present_h_shift()
    }
}

/// The recentring shift of the stock full-width display: the power-on
/// default carried by `PresentationLatch`, so border-only frames before the
/// first playfield present like the standard display they precede.
pub(crate) fn standard_present_h_shift() -> usize {
    let left_border = ((STANDARD_DIW_HSTART - DIW_HSTART_FB0).max(0) * 2) as usize;
    let right_x = ((STANDARD_DIW_HSTOP - DIW_HSTART_FB0).max(0) * 2) as usize;
    let right_border = FB_WIDTH.saturating_sub(right_x);
    left_border.saturating_sub(right_border) / 2
}

/// How one frame's playfield relates horizontally to the standard display
/// window, for the presentation-geometry decisions (TV aperture crop,
/// full-overscan recentring).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HorizontalContentClass {
    /// The visible playfield stays inside the standard window: a TV-style
    /// aperture can crop the borders without cutting content, and `shift`
    /// recentres the display inside the overscan field buffer
    /// ([`present_h_shift`]).
    Standard { shift: usize },
    /// Fetched content genuinely reaches into the overscan border: the
    /// frame must present on the full framebuffer, exactly as rendered.
    Overscan,
    /// Border-only frame: no bitplane content intersects the window (no
    /// valid fetch, or a fetch that misses the window entirely). Such a
    /// frame carries no evidence about the display's horizontal layout;
    /// presentation keeps its previous geometry across it
    /// (`PresentationLatch`) instead of snapping to the full framebuffer,
    /// so the blank frames a screen change emits while the copper list is
    /// rebuilt do not make the picture jump.
    Neutral,
}

/// Classify one frame's snapshot for presentation geometry.
///
/// A demo can open DIWSTRT/DIWSTOP much wider than the playfield it draws --
/// Virtual Dreams' "Absolute Inebriation" opens DIW $02..$1FF around a
/// standard 320-px lo-res picture (DDF $38..$D0) -- where the extra window
/// only reveals COLOR0 border the TV crops, not content. Wide DIW alone is
/// therefore not enough to call a frame overscan: while the window stays
/// inside the standard window the window itself is the content (including
/// any COLOR0 border it legitimately shows), and beyond that the *fetched
/// content* (DDF) clamped to the window decides -- a picture whose fetch
/// stays within the standard window is the standard display it really is,
/// while one that genuinely fetches bitplane data into the border is true
/// overscan.
pub(crate) fn horizontal_content_class(
    snapshot: &RenderRegisterSnapshot,
) -> HorizontalContentClass {
    let control = ControlState::from_render_state(&RenderState::from_snapshot(*snapshot));
    let diw_start = control.diw_h_start() as i32;
    let mut diw_stop = control.diw_h_stop() as i32;
    if diw_stop <= diw_start {
        diw_stop += 0x100;
    }
    // DIW within the standard window: the window clips everything the
    // playfield could show, so the frame is standard whatever the fetch
    // does, and stock and sub-standard displays centre on the window.
    if diw_start >= STANDARD_DIW_HSTART && diw_stop <= STANDARD_DIW_HSTOP {
        return HorizontalContentClass::Standard {
            shift: standard_present_h_shift(),
        };
    }
    // DIW reaches into the overscan: judge by the fetched content clamped
    // to the window. No fetch, or a fetch the window never shows, is a
    // border-only frame with nothing to judge.
    let Some((content_start, content_stop)) = control.bitplane_content_window_h() else {
        return HorizontalContentClass::Neutral;
    };
    let eff_start = diw_start.max(content_start);
    let eff_stop = diw_stop.min(content_stop);
    if eff_stop <= eff_start {
        return HorizontalContentClass::Neutral;
    }
    if eff_start >= STANDARD_DIW_HSTART && eff_stop <= STANDARD_DIW_HSTOP {
        HorizontalContentClass::Standard {
            shift: standard_present_h_shift(),
        }
    } else {
        HorizontalContentClass::Overscan
    }
}
const BPLCON0_ECSENA: u16 = 1 << 0;
const BPLCON0_SHRES: u16 = 1 << 6;
const BPLCON0_HAM: u16 = 1 << 11;
const BPLCON2_ZDBPSEL_SHIFT: u16 = 12;
const BPLCON2_ZDBPSEL_MASK: u16 = 0x7000;
const BPLCON2_ZDBPEN: u16 = 1 << 11;
const BPLCON2_ZDCTEN: u16 = 1 << 10;
const BPLCON2_KILLEHB: u16 = 1 << 9;
const BPLCON3_BRDSPRT: u16 = 1 << 1;
const BPLCON3_ZDCLKEN: u16 = 1 << 2;
const BPLCON3_BRDNTRAN: u16 = 1 << 4;
const BPLCON3_BRDRBLNK: u16 = 1 << 5;
const BPLCON3_SPRES_MASK: u16 = 0x00C0;
const BPLCON3_SPRES_LORES: u16 = 0x0040;
const BPLCON3_SPRES_HIRES: u16 = 0x0080;
const BPLCON3_SPRES_SHRES: u16 = 0x00C0;
const BPLCON3_PF2OF_MASK: u16 = 0x1C00;
const DMACON_SPREN: u16 = 1 << 5;
const DMACON_BPLEN: u16 = 1 << 8;
const DMACON_DMAEN: u16 = 1 << 9;

#[cfg(test)]
fn sprite_display_enabled_from_line_start() -> [Option<usize>; FB_HEIGHT] {
    [Some(0); FB_HEIGHT]
}
const BITPLANE_DDF_HARD_START: u16 = 0x0018;
const BITPLANE_DDF_HARD_STOP: u16 = 0x00D8;
const BITPLANE_FETCH_HARD_END: u32 = BITPLANE_DDF_HARD_STOP as u32 + 7;
const OCS_LORES_BPL_SEQUENCE: [usize; 8] = [8, 4, 6, 2, 7, 3, 5, 1];
#[cfg_attr(
    not(any(test, debug_assertions, feature = "display-plan-trace")),
    allow(dead_code)
)]
const SPRITE_DMA_PAIR_CAPTURE_HPOS: [u32; 4] = [0x018, 0x020, 0x028, 0x030];

#[derive(Clone, Copy)]
/// One COLORxx write replayed mid-line: at framebuffer x, the absolute
/// palette entry (bank * 32 + index on AGA, plain index otherwise) takes
/// `value` on the high-nibble plane (and low, unless `loct`). Stored as a
/// diff (not a full palette snapshot) so copper-palette-heavy frames stay
/// cheap with the 256-entry store.
struct PaletteSegment {
    x: usize,
    entry: u8,
    loct: bool,
    value: u16,
}

impl PaletteSegment {
    fn apply(&self, palette: &mut Palette) {
        palette.write_entry(usize::from(self.entry), self.loct, self.value);
    }
}

#[derive(Clone, Copy)]
struct PaletteRowDiag {
    first_vpos: u32,
    last_vpos: u32,
}

impl PaletteRowDiag {
    fn contains(self, vpos: u32) -> bool {
        (self.first_vpos..=self.last_vpos).contains(&vpos)
    }
}

/// Cached COPPERLINE_DIAG_PALETTE_ROW setting (read once). Accepted forms:
/// presence/`all` logs every COLOR write, `V` logs one beam line, and
/// `START:END` logs an inclusive beam-line range.
fn palette_row_diag() -> Option<PaletteRowDiag> {
    static SPEC: OnceLock<Option<PaletteRowDiag>> = OnceLock::new();
    *SPEC.get_or_init(|| {
        let raw = crate::envcfg::var("COPPERLINE_DIAG_PALETTE_ROW")?;
        let raw = raw.trim();
        if raw.is_empty() || raw == "1" || raw.eq_ignore_ascii_case("all") {
            return Some(PaletteRowDiag {
                first_vpos: 0,
                last_vpos: u32::MAX,
            });
        }
        if let Some((first, last)) = raw.split_once(':') {
            let first_vpos = crate::envcfg::parse_u32(first).unwrap_or(0);
            let last_vpos = crate::envcfg::parse_u32(last).unwrap_or(u32::MAX);
            return Some(PaletteRowDiag {
                first_vpos: first_vpos.min(last_vpos),
                last_vpos: first_vpos.max(last_vpos),
            });
        }
        crate::envcfg::parse_u32(raw).map(|vpos| PaletteRowDiag {
            first_vpos: vpos,
            last_vpos: vpos,
        })
    })
}

fn beam_write_source_label(source: BeamWriteSource) -> &'static str {
    match source {
        BeamWriteSource::Cpu => "cpu",
        BeamWriteSource::CpuCopperIrq => "cpu_copper_irq",
        BeamWriteSource::Copper => "copper",
    }
}

/// Cached COPPERLINE_CLAMP_PLANES setting (read once). `bitplane_mode` runs per
/// pixel in the playfield decode loop, so it must not do a map lookup (hashing
/// the name dominated the whole renderer in profiles).
fn clamp_planes_setting() -> Option<u16> {
    use std::sync::OnceLock;
    static V: OnceLock<Option<u16>> = OnceLock::new();
    *V.get_or_init(|| {
        crate::envcfg::var("COPPERLINE_CLAMP_PLANES").and_then(|v| v.trim().parse::<u16>().ok())
    })
}

/// Resolve where a COLORxx write lands in the palette store: the BPLCON3
/// BANK/LOCT mechanics on AGA, the plain entry otherwise.
fn palette_entry_for_write(bplcon3: u16, aga: bool, idx: usize) -> (u8, bool) {
    if aga {
        (
            (Palette::bank_from_bplcon3(bplcon3) * 32 + (idx & 31)) as u8,
            Palette::loct_from_bplcon3(bplcon3),
        )
    } else {
        ((idx & 31) as u8, false)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ControlState {
    agnus_revision: AgnusRevision,
    denise_revision: DeniseRevision,
    harddis: bool,
    dmacon: u16,
    bplcon0: u16,
    bplcon1: u16,
    bplcon2: u16,
    bplcon3: u16,
    bplcon4: u16,
    /// AGA FMODE latch; 0 on OCS/ECS.
    fmode: u16,
    clxcon: u16,
    clxcon2: u16,
    diwstrt: u16,
    diwstop: u16,
    diwhigh: DiwHigh,
    ddfstrt: u16,
    ddfstop: u16,
    /// A captured fetch run can start at CCK 0, which the register-only
    /// fallback otherwise treats as an unprogrammed DDF window.
    captured_ddf_window: bool,
    bpl1mod: i16,
    bpl2mod: i16,
}

fn display_window_unprogrammed(diwstrt: u16, diwstop: u16) -> bool {
    diwstrt == 0 && diwstop == 0
}

/// Horizontal display-window state for one framebuffer row, from the
/// hardware comparator model: Denise's window flip-flop opens on an exact
/// HSTART match of its horizontal counter and closes on an exact HSTOP
/// match, evaluated per lores position with the register values current
/// at that position (vAmiga's hardware-verified model). No match means no
/// change, so degenerate windows never close (or never open) and the
/// state carries across lines. `open_runs` lists the [start, end) spans
/// in framebuffer hires x where the window is open on this row.
///
/// Lisa extends both comparators by two fine bits (DIWHIGH H1 and H0), so
/// an AGA edge can sit 70 ns or 35 ns inside a low-resolution position.
/// The 70 ns step is a whole framebuffer column and simply lands in
/// `open_runs`. The 35 ns step is half a column: where the canvas has
/// 35 ns columns the open run covers the column and `closed_halves`
/// names the half that stays border; on the 70 ns canvas the step is
/// below the output pitch and is dropped.
#[derive(Clone, Debug, Default)]
pub(super) struct HWindowRow {
    open_runs: Vec<(usize, usize)>,
    /// Framebuffer x of the first HSTART comparator match on this row
    /// (None when the row's openness is only carried in from a previous
    /// line). Feeds the playfield painter's shifter-origin anchor. This is
    /// the low-resolution position of the match: Lisa's fine start bits
    /// move where the window opens, not where the fetched picture sits.
    comparator_anchor: Option<usize>,
    /// 35 ns canvas columns (two per framebuffer x) that lie inside an
    /// open run's first or last column but on the closed side of a fine
    /// edge. Empty unless the canvas is 35 ns wide.
    closed_halves: Vec<usize>,
    /// Some open run of this row starts or ends off the low-resolution
    /// grid, so a native pixel can straddle the edge and the painter must
    /// gate per column.
    fine_edges: bool,
}

impl HWindowRow {
    /// Envelope for consumers that only handle a single span (sprite
    /// windows, scroll bookkeeping): first open edge to last close edge.
    pub(super) fn span(&self) -> (usize, usize) {
        match (self.open_runs.first(), self.open_runs.last()) {
            (Some(&(start, _)), Some(&(_, end))) => (start, end),
            _ => (0, 0),
        }
    }

    pub(super) fn open_runs(&self) -> &[(usize, usize)] {
        &self.open_runs
    }

    /// Whether the window flip-flop is open at framebuffer x.
    fn open_at(&self, x: usize) -> bool {
        self.open_runs.iter().any(|&(s, e)| x >= s && x < e)
    }

    /// First open/close boundary right of x (for run chunking).
    fn next_boundary_after(&self, x: usize) -> usize {
        self.open_runs
            .iter()
            .flat_map(|&(s, e)| [s, e])
            .filter(|&b| b > x)
            .min()
            .unwrap_or(FB_WIDTH)
    }

    fn clear(&mut self) {
        self.open_runs.clear();
        self.comparator_anchor = None;
        self.closed_halves.clear();
        self.fine_edges = false;
    }

    /// Append the open run [start, end). `start_half` / `end_half` say the
    /// edge sits on the second 35 ns half of its column: an opening edge
    /// there leaves the column's first half closed, a closing edge there
    /// leaves the first half of column `end` open.
    fn push_run(&mut self, start: usize, start_half: bool, end: usize, end_half: bool) {
        let end = if end_half { end + 1 } else { end };
        if end <= start {
            return;
        }
        self.open_runs.push((start, end));
        if start_half {
            self.closed_halves.push(start * 2);
        }
        if end_half {
            self.closed_halves.push((end - 1) * 2 + 1);
        }
    }
}

/// Turns the window flip-flop's transitions on one beam line into that
/// row's open runs. Positions are comparator ticks from framebuffer
/// column 0 plus a fine offset in 35 ns samples (four per tick).
struct HWindowRunRecorder<'a> {
    row: Option<&'a mut HWindowRow>,
    /// Framebuffer x the current open run started at, and whether it
    /// started on the second 35 ns half of that column.
    open_from: Option<(usize, bool)>,
    /// The canvas has 35 ns columns, so half-column edges can be shown.
    half_columns: bool,
}

impl<'a> HWindowRunRecorder<'a> {
    fn new(row: Option<&'a mut HWindowRow>) -> Self {
        Self {
            row,
            open_from: None,
            half_columns: active_canvas_scale() == 2,
        }
    }

    /// The beam reaches framebuffer column 0 with the flip-flop in `flop`.
    fn framebuffer_starts(&mut self, flop: bool) {
        if self.row.is_some() && flop {
            self.open_from = Some((0, false));
        }
    }

    /// The flip-flop changed to `open`, `fine` samples into `fb_tick`.
    fn transition(&mut self, fb_tick: i32, fine: i32, open: bool) {
        let Some(row) = self.row.as_deref_mut() else {
            return;
        };
        if fb_tick < 0 {
            return;
        }
        let x = (fb_tick * 2 + (fine >> 1)) as usize;
        let half = self.half_columns && fine & 1 != 0;
        row.fine_edges |= fine & 2 != 0 || half;
        if x < FB_WIDTH {
            if open {
                self.open_from = Some((x, half));
                if row.comparator_anchor.is_none() {
                    row.comparator_anchor = Some((fb_tick * 2) as usize);
                }
            } else if let Some((start, start_half)) = self.open_from.take() {
                row.push_run(start, start_half, x, half);
            }
        } else if !open {
            // Closed right of the framebuffer (or in the wrapped tail):
            // the visible part of the run reaches the edge. A reopening
            // out here only matters as carry into the next line.
            if let Some((start, start_half)) = self.open_from.take() {
                row.push_run(start, start_half, FB_WIDTH, false);
            }
        }
    }

    fn finish(self) {
        if let (Some(row), Some((start, start_half))) = (self.row, self.open_from) {
            row.push_run(start, start_half, FB_WIDTH, false);
        }
    }
}

/// Apply one counter tick's comparator matches to the window flip-flop.
/// `start` / `stop` carry the matching edge's fine offset in 35 ns
/// samples. Two matches in one tick act in sample order; on the same
/// sample the stop wins, as it does for an OCS/ECS window whose HSTART
/// equals its HSTOP. `transition` is told each change of state.
fn apply_h_window_matches(
    flop: &mut bool,
    start: Option<i32>,
    stop: Option<i32>,
    mut transition: impl FnMut(i32, bool),
) {
    match (start, stop) {
        (Some(start), Some(stop)) if start != stop => {
            let edges = if start < stop {
                [(start, true), (stop, false)]
            } else {
                [(stop, false), (start, true)]
            };
            for (fine, open) in edges {
                if *flop != open {
                    *flop = open;
                    transition(fine, open);
                }
            }
        }
        _ => {
            let was_open = *flop;
            if start.is_some() {
                *flop = true;
            }
            if stop.is_some() {
                *flop = false;
            }
            if *flop != was_open {
                let fine = if *flop { start } else { stop };
                transition(fine.unwrap_or(0), *flop);
            }
        }
    }
}

/// Denise's horizontal comparator counter starts each line at the hblank
/// edge (lores position 0x24 = HBLANK_MIN colour clocks), runs 454 lores
/// positions and wraps 0x1C8 -> 2 near the line end, so positions 2..0x23
/// are a line's tail, not its head. OCS Denise does not reset the counter
/// on lines 0-8: it free-runs modulo 0x200 there, which lets otherwise
/// unreachable comparator values (0x1C8..0x1FF) fire during vertical
/// blank. Framebuffer hires x maps as x = (counter - DIW_HSTART_FB0) * 2.
/// (vAmiga's hardware-verified model, Denise::updateBorderBuffer.)
const H_COUNTER_LINE_ORIGIN: i32 = 0x24;
const H_COUNTER_TICKS_PER_LINE: i32 = 454;
const H_COUNTER_WRAP: i32 = 0x1C8;
const H_COUNTER_WRAP_TARGET: i32 = 2;
/// Scan tick (lores steps from the line origin) at which the framebuffer
/// begins, for the running render's canvas origin.
fn h_counter_fb_start_tick() -> i32 {
    diw_hstart_fb0() - H_COUNTER_LINE_ORIGIN
}
/// A DIWSTRT/DIWSTOP write reaches Denise's window comparators one colour
/// clock after the write cycle (vAmiga applies the Denise-side register
/// change with a DMA_CYCLES(1) delay).
const DIW_COMPARATOR_WRITE_DELAY_FB: i32 = 4;

/// Scan tick at which a control segment's DIW values reach the window
/// comparators. Segment x is in the copper/register coordinate; the
/// comparators sit with the bitplane controls on the other side of the
/// fetch -> display pipeline, plus the one-colour-clock write delay.
fn diw_segment_effect_tick(seg_x: usize) -> i32 {
    (seg_x as i32 - BITPLANE_CONTROL_PIPELINE_FB as i32 + DIW_COMPARATOR_WRITE_DELAY_FB) / 2
        + h_counter_fb_start_tick()
}

fn h_counter_match_tick(start: i32, target: i32, free_run: bool) -> Option<i32> {
    if free_run {
        let tick = (target - start) & 0x1FF;
        return (tick < H_COUNTER_TICKS_PER_LINE).then_some(tick);
    }

    let mut best = None;
    if (start..H_COUNTER_WRAP).contains(&target) {
        best = Some(target - start);
    }
    if (H_COUNTER_WRAP_TARGET..H_COUNTER_WRAP).contains(&target) {
        let tick = H_COUNTER_WRAP - start + target - H_COUNTER_WRAP_TARGET;
        if tick < H_COUNTER_TICKS_PER_LINE && best.is_none_or(|previous| tick < previous) {
            best = Some(tick);
        }
    }
    best.filter(|&tick| tick < H_COUNTER_TICKS_PER_LINE)
}

/// Constant-register horizontal-window scan. There are at most two comparator
/// matches on a line, so solve their ticks directly instead of stepping all
/// 454 Denise counter positions. Rows with a mid-line DIW write retain the
/// per-tick replay below.
fn scan_static_h_window_line(
    flop: &mut bool,
    beam_line: i32,
    is_ecs: bool,
    control: ControlState,
    record: Option<&mut HWindowRow>,
) {
    let hstrt = control.diw_h_start() as i32;
    let hstop = control.diw_h_stop() as i32;
    let start_fine = control.diw_h_start_fine();
    let stop_fine = control.diw_h_stop_fine();
    let free_run = beam_line < 9 && !is_ecs;
    let counter_start = if free_run {
        (H_COUNTER_LINE_ORIGIN + beam_line * 0x1C6) & 0x1FF
    } else {
        H_COUNTER_LINE_ORIGIN - active_canvas_shift_h()
    };
    let start_tick = h_counter_match_tick(counter_start, hstrt, free_run);
    let stop_tick = h_counter_match_tick(counter_start, hstop, free_run);
    let mut event_ticks = [
        start_tick.unwrap_or(i32::MAX),
        stop_tick.unwrap_or(i32::MAX),
    ];
    event_ticks.sort_unstable();

    let fb_start_tick = h_counter_fb_start_tick();
    let mut recorder = HWindowRunRecorder::new(record);
    let mut framebuffer_started = false;
    let mut event_idx = 0;
    while event_idx < event_ticks.len() {
        let tick = event_ticks[event_idx];
        if tick == i32::MAX {
            break;
        }
        while event_idx + 1 < event_ticks.len() && event_ticks[event_idx + 1] == tick {
            event_idx += 1;
        }
        if !framebuffer_started && tick >= fb_start_tick {
            framebuffer_started = true;
            recorder.framebuffer_starts(*flop);
        }
        apply_h_window_matches(
            flop,
            (start_tick == Some(tick)).then_some(start_fine),
            (stop_tick == Some(tick)).then_some(stop_fine),
            |fine, open| recorder.transition(tick - fb_start_tick, fine, open),
        );
        event_idx += 1;
    }

    if !framebuffer_started {
        recorder.framebuffer_starts(*flop);
    }
    recorder.finish();
}

/// Run the window flip-flop over one beam line, updating `flop` in place.
/// When `record` is given, [start, end) open spans clipped to the
/// framebuffer are appended to it.
fn scan_h_window_line(
    flop: &mut bool,
    beam_line: i32,
    is_ecs: bool,
    mut control: ControlState,
    segs: &[ControlSegment],
    record: Option<&mut HWindowRow>,
) {
    if segs.is_empty() {
        return scan_static_h_window_line(flop, beam_line, is_ecs, control, record);
    }
    let free_run = beam_line < 9 && !is_ecs;
    let fb_start_tick = h_counter_fb_start_tick();
    // On a programmable (VARBEAMEN) scan Denise's counter restarts with
    // the line instead of free-running at the standard 15 kHz phase; see
    // ACTIVE_CANVAS_SHIFT_H (the shift equals H_COUNTER_LINE_ORIGIN
    // there, making the line-start counter 0).
    let mut counter = if free_run {
        (H_COUNTER_LINE_ORIGIN + beam_line * 0x1C6) & 0x1FF
    } else {
        H_COUNTER_LINE_ORIGIN - active_canvas_shift_h()
    };
    let mut hstrt = control.diw_h_start() as i32;
    let mut hstop = control.diw_h_stop() as i32;
    let mut start_fine = control.diw_h_start_fine();
    let mut stop_fine = control.diw_h_stop_fine();
    let mut seg_idx = 0usize;
    let mut recorder = HWindowRunRecorder::new(record);
    for tick in 0..H_COUNTER_TICKS_PER_LINE {
        while seg_idx < segs.len() && diw_segment_effect_tick(segs[seg_idx].x) <= tick {
            control = segs[seg_idx].control;
            hstrt = control.diw_h_start() as i32;
            hstop = control.diw_h_stop() as i32;
            start_fine = control.diw_h_start_fine();
            stop_fine = control.diw_h_stop_fine();
            seg_idx += 1;
        }
        if tick == fb_start_tick {
            recorder.framebuffer_starts(*flop);
        }
        apply_h_window_matches(
            flop,
            (counter == hstrt).then_some(start_fine),
            (counter == hstop).then_some(stop_fine),
            |fine, open| recorder.transition(tick - fb_start_tick, fine, open),
        );
        counter = (counter + 1) & 0x1FF;
        if counter == H_COUNTER_WRAP && !free_run {
            counter = H_COUNTER_WRAP_TARGET;
        }
    }
    recorder.finish();
}

/// The register history the horizontal window flip-flop runs through on
/// the beam lines above the framebuffer.
#[derive(Clone, Copy)]
struct PreVisibleWindow<'a> {
    /// Register state at the start of the frame.
    start: ControlState,
    /// The frame's register writes in beam order. The DIWSTRT, DIWSTOP and
    /// DIWHIGH writes among them on lines above the framebuffer are
    /// replayed at their beam positions.
    events: &'a [BeamRegisterWrite],
}

/// Run the window flip-flop over the beam lines above the framebuffer,
/// applying each DIWSTRT/DIWSTOP/DIWHIGH write there at its beam position.
/// A stop that matches before the Copper moves both edges out of the
/// counter's reach leaves the flip-flop closed for the frame; replaying
/// the lines on the final values alone would carry the vertical-sync set
/// state through instead.
fn scan_pre_visible_h_window_lines(
    flop: &mut bool,
    is_ecs: bool,
    pre_visible: PreVisibleWindow<'_>,
    visible_line0: i32,
) {
    let mut control = pre_visible.start;
    let mut writes = pre_visible
        .events
        .iter()
        .filter(|event| matches!(event.offset & 0x01FE, 0x08E | 0x090 | 0x1E4))
        .peekable();
    let mut segments = Vec::new();
    for beam_line in 0..visible_line0.max(0) {
        let line_start = control;
        segments.clear();
        while let Some(event) = writes.next_if(|event| event.vpos as i32 <= beam_line) {
            apply_diw_write(
                &mut control.diwstrt,
                &mut control.diwstop,
                &mut control.diwhigh,
                event.offset & 0x01FE,
                event.value,
            );
            // The register-domain x a write on a framebuffer row gets.
            let x = beam_to_framebuffer_x_unclamped(event.hpos).clamp(0, FB_WIDTH as i32);
            segments.push(ControlSegment {
                x: x as usize,
                control,
            });
        }
        scan_h_window_line(flop, beam_line, is_ecs, line_start, &segments, None);
    }
}

/// Each framebuffer row's horizontal window from the comparator model.
/// `pre_visible` carries the frame's register history above the
/// framebuffer; without it (unit fixtures) those lines run on row 0's
/// values, which already include every write made there.
fn compute_h_window_rows_into(
    out: &mut Vec<HWindowRow>,
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    visible_line0: i32,
    pre_visible: Option<PreVisibleWindow<'_>>,
) {
    let rows = base_controls.len();
    out.resize_with(rows, HWindowRow::default);
    out.truncate(rows);
    for row in out.iter_mut() {
        row.clear();
    }
    if rows == 0 {
        return;
    }
    let is_ecs = base_controls[0].agnus_revision.is_ecs();
    // Vertical sync leaves the flip-flop set (vAmiga vsyncHandler). The
    // lines above the framebuffer then carry it to row 0.
    let mut flop = true;
    match pre_visible {
        Some(pre_visible) => {
            scan_pre_visible_h_window_lines(&mut flop, is_ecs, pre_visible, visible_line0);
        }
        None => {
            for beam_line in 0..visible_line0.max(0) {
                scan_h_window_line(&mut flop, beam_line, is_ecs, base_controls[0], &[], None);
            }
        }
    }
    for y in 0..rows {
        let beam_line = visible_line0 + y as i32;
        scan_h_window_line(
            &mut flop,
            beam_line,
            is_ecs,
            base_controls[y],
            &control_segments[y],
            Some(&mut out[y]),
        );
        // Software that never programs DIW keeps the pragmatic whole-
        // framebuffer window (matching display_window_x).
        if display_window_unprogrammed(base_controls[y].diwstrt, base_controls[y].diwstop)
            && control_segments[y].is_empty()
        {
            out[y].clear();
            out[y].open_runs.push((0, FB_WIDTH));
        }
    }
}

fn compute_h_window_rows(
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    visible_line0: i32,
) -> Vec<HWindowRow> {
    let mut rows = Vec::new();
    compute_h_window_rows_into(
        &mut rows,
        base_controls,
        control_segments,
        visible_line0,
        None,
    );
    rows
}

/// Repaint the horizontal window's closed intervals with border pixels
/// after compositing (see the call site). Only rows inside the vertical
/// window need it: rows outside are already all border.
#[allow(clippy::too_many_arguments)]
fn enforce_h_window_closed_intervals(
    fb: &mut [u32],
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    h_window_rows: &[HWindowRow],
    captured_open_rows: &[bool],
    visible_line0: i32,
    rows: usize,
) {
    let canvas_scale = active_canvas_scale();
    let out_w = FB_WIDTH * canvas_scale;
    for y in 0..rows {
        let open_runs = h_window_rows[y].open_runs();
        // A fine (35 ns) window edge closes half of an open run's first or
        // last column; only a 35 ns canvas has those halves as columns.
        if canvas_scale == 2 {
            for &column in &h_window_rows[y].closed_halves {
                let sx = column / 2;
                let control = control_at_x(base_controls[y], &control_segments[y], sx);
                if !(captured_open_rows.get(y).copied().unwrap_or(false)
                    || control.display_window_contains_line(y, visible_line0))
                    || control.border_sprite_enabled()
                {
                    continue;
                }
                let palette = palette_at_x(base_palettes[y], &palette_segments[y], sx);
                fb[y * out_w + column] = background_pixel(&control, palette[0], true);
            }
        }
        if open_runs.len() == 1 && open_runs[0] == (0, FB_WIDTH) {
            continue;
        }
        let row = &mut fb[y * out_w..(y + 1) * out_w];
        let mut x = 0usize;
        while x < FB_WIDTH {
            let next_open = open_runs
                .iter()
                .map(|&(s, _)| s)
                .filter(|&s| s > x)
                .min()
                .unwrap_or(FB_WIDTH);
            if open_runs.iter().any(|&(s, e)| x >= s && x < e) {
                // Inside an open run: skip to its end.
                let end = open_runs
                    .iter()
                    .find(|&&(s, e)| x >= s && x < e)
                    .map(|&(_, e)| e)
                    .unwrap_or(FB_WIDTH);
                x = end;
                continue;
            }
            let closed_end = next_open.min(FB_WIDTH);
            // Repaint [x, closed_end) as border, walking the control and
            // palette segments for the correct border colour, and skipping
            // border-sprite segments.
            let mut sx = x;
            while sx < closed_end {
                let control = control_at_x(base_controls[y], &control_segments[y], sx);
                // The border colour follows COLOR00 per pixel, so a run ends at
                // the next control OR palette (colour) segment -- not just the
                // next control change. Splitting on control alone painted a
                // whole control-run with COLOR00 sampled at its start, dropping
                // any mid-run colour write (a copper COLOR00 change inside the
                // left border, as in copper-chunky banners).
                let next_bound = control_segments[y]
                    .iter()
                    .map(|seg| seg.x)
                    .chain(palette_segments[y].iter().map(|seg| seg.x))
                    .filter(|&b| b > sx)
                    .min()
                    .unwrap_or(FB_WIDTH)
                    .min(closed_end);
                if !(captured_open_rows.get(y).copied().unwrap_or(false)
                    || control.display_window_contains_line(y, visible_line0))
                {
                    // Row is outside the vertical window here: already border.
                    sx = next_bound;
                    continue;
                }
                if control.border_sprite_enabled() {
                    sx = next_bound;
                    continue;
                }
                let palette = palette_at_x(base_palettes[y], &palette_segments[y], sx);
                let pixel = background_pixel(&control, palette[0], true);
                row[sx * canvas_scale..next_bound * canvas_scale].fill(pixel);
                sx = next_bound;
            }
            x = closed_end;
        }
    }
}

/// Framebuffer columns between the fetch slot of a plane-0 word
/// ([`bitplane_fetch_framebuffer_x`]) and the column at which that BPL1DAT
/// load opens Denise's display gate. Calibrated so that on-grid fetches
/// (DDFSTRT $38 lo-res, $3C hi-res: the BPL1DAT slot at $3F) open the gate
/// exactly at the first data pixel, DIW $81 -- the AGADDF and diwclip
/// photographs show no COLOR00 in front of on-grid data.
const BPL1DAT_DISPLAY_GATE_LAG_FB: usize = 6;

/// Framebuffer column at which a bitplane-DMA line's first BPL1DAT load
/// opens Denise's display gate.
///
/// The gate is set by the BPL1DAT write itself, not by the shifter load the
/// renderer places the picture at. For an on-grid DDFSTRT the two coincide.
/// For an off-grid lo-res DDFSTRT the picture waits for the next reload slot
/// while the gate is already open, so COLOR00 shows between them (vAmigaTS
/// Agnus/DDF/AGADDF agaddf3, DDFSTRT $3C: the A500+ and A1200 photos have a
/// grey strip left of the lo-res data that the on-grid agaddf1 lacks). The
/// gate never opens after the first painted sample (`painted_start_x`, the
/// first fetched sample before any BPLCON1 delay): a wide-FMODE picture
/// placed ahead of its fetch slot is not cut back.
fn dma_display_gate_x(painted_start_x: usize, bpl1dat_fetch_hpos: Option<u32>) -> usize {
    bpl1dat_fetch_hpos.map_or(painted_start_x, |hpos| {
        (bitplane_fetch_framebuffer_x(hpos) + BPL1DAT_DISPLAY_GATE_LAG_FB).min(painted_start_x)
    })
}

/// Colour clock of a line's first BPL1DAT load, given the start of its
/// first fetch group: BPL1DAT is the last slot of the group (lo-res offset
/// 7, hi-res 3, super-hires 1; a wide-FMODE group is that many words long).
fn bpl1dat_first_fetch_hpos(control: ControlState, word_fetch_hpos: Option<u32>) -> Option<u32> {
    word_fetch_hpos.map(|hpos| hpos + control.fetch_cck_per_word() * control.fetch_quantum() - 1)
}

/// The first fetched sample of a painted bitplane-DMA line, before any
/// BPLCON1 delay: the column the playfield paint starts from.
fn dma_painted_start_x(control: ControlState, x_start: usize, bpl_output_start_x: usize) -> usize {
    let repeat = control.framebuffer_pixel_repeat();
    let native = control.native_samples_per_framebuffer_pixel();
    let fetch_start = control.fetch_start_native_x(control.diw_h_start(), repeat);
    (x_start + fetch_start.div_ceil(native) * repeat).max(bpl_output_start_x)
}

/// Colour clocks between a manual BPL1DAT write's recorded render-event
/// position and the Denise-side column the bus records for it: the event
/// carries the write slot plus the Denise write-effect delay (4 CCK), the
/// bus enable column the slot minus Denise's pixel-counter lag (4 CCK).
const MANUAL_BPL1DAT_GATE_EVENT_LAG_CCK: i32 = 8;

fn manual_bpl1dat_gate_x(event_hpos: u32) -> usize {
    ((event_hpos as i32 - MANUAL_BPL1DAT_GATE_EVENT_LAG_CCK - copper_wait_hpos_fb0()).max(0) * 4)
        .min(FB_WIDTH as i32) as usize
}

/// Per-row column of Denise's display gate -- the first BPL1DAT load of the
/// line -- or `None` for a line with no load, which is border across its
/// full width. A painted bitplane-DMA line takes its first BPL1DAT load
/// (or an earlier manual write); any other line keeps the bus-recorded
/// column (manual BPL1DAT writes, and DMA lines the paint did not handle),
/// or failing that the column of its first manual BPL1DAT write event.
fn display_gate_x_by_line_into(
    out: &mut Vec<Option<usize>>,
    dma_display_gate_x_by_line: &[Option<usize>],
    manual_bpl_segments: &[ManualBplSegment],
    bus_display_enable_x_by_y: &[Option<usize>],
    rows: usize,
) {
    out.clear();
    out.extend((0..rows).map(|y| bus_display_enable_x_for_y(bus_display_enable_x_by_y, y)));
    for (y, gate) in out.iter_mut().enumerate() {
        if let Some(dma_x) = dma_display_gate_x_by_line.get(y).copied().flatten() {
            *gate = Some(dma_x);
        }
    }
    for seg in manual_bpl_segments {
        // A line without bitplane DMA keeps the bus-recorded write column
        // when there is one; the event-derived write column only fills a
        // gap (a frame whose events were not recorded through the bus).
        let dma_line = dma_display_gate_x_by_line
            .get(seg.line)
            .copied()
            .flatten()
            .is_some();
        let bus_recorded = bus_display_enable_x_by_y
            .get(seg.line)
            .copied()
            .flatten()
            .is_some();
        let Some(gate) = out.get_mut(seg.line) else {
            continue;
        };
        let mut manual_x = seg.x.clamp(0, FB_WIDTH as i32) as usize;
        if dma_line || !bus_recorded {
            manual_x = manual_x.min(manual_bpl1dat_gate_x(seg.hpos));
        }
        // The window is open wherever the manual word itself is shown:
        // the serialiser load can sit a little left of the write column.
        *gate = Some(gate.map_or(manual_x, |x| x.min(manual_x)));
    }
}

/// Repaint the stretch of each row where the DIW flip-flop is open but the
/// line's first BPL1DAT load has not happened yet with the border pixel.
/// Runs after the playfield paint (which never draws there) and before the
/// sprites (which the same gate clips). BRDRBLNK and COLOR00 are sampled
/// per pixel, so a mid-line BPLCON3 write lands where it was written.
#[allow(clippy::too_many_arguments)]
fn enforce_display_gate_border(
    fb: &mut [u32],
    sprite_subpixels: &mut SpriteSubpixelState,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    h_window_rows: &[HWindowRow],
    display_gate_x_by_line: &[Option<usize>],
    visible_line0: i32,
    rows: usize,
) {
    let canvas_scale = active_canvas_scale();
    let out_w = FB_WIDTH * canvas_scale;
    for y in 0..rows {
        let gate_x = display_gate_x_by_line
            .get(y)
            .copied()
            .unwrap_or(Some(0))
            .unwrap_or(FB_WIDTH)
            .min(FB_WIDTH);
        if gate_x == 0 {
            continue;
        }
        let row = &mut fb[y * out_w..(y + 1) * out_w];
        for &(open_start, open_end) in h_window_rows[y].open_runs() {
            let stop = open_end.min(gate_x);
            let mut sx = open_start;
            while sx < stop {
                let control = control_at_x(base_controls[y], &control_segments[y], sx);
                let next_bound = control_segments[y]
                    .iter()
                    .map(|seg| seg.x)
                    .chain(palette_segments[y].iter().map(|seg| seg.x))
                    .filter(|&b| b > sx)
                    .min()
                    .unwrap_or(FB_WIDTH)
                    .min(stop);
                // Outside the vertical window the background is border already.
                if control.display_window_contains_line(y, visible_line0) {
                    let palette = palette_at_x(base_palettes[y], &palette_segments[y], sx);
                    let pixel = background_pixel(&control, palette[0], true);
                    row[sx * canvas_scale..next_bound * canvas_scale].fill(pixel);
                    if let Some(halves) = sprite_subpixels
                        .pixels
                        .get_mut(y * FB_WIDTH + sx..y * FB_WIDTH + next_bound)
                    {
                        halves.fill([pixel; 2]);
                    }
                }
                sx = next_bound;
            }
        }
    }
}

impl ControlState {
    fn from_render_state(state: &RenderState) -> Self {
        Self {
            agnus_revision: state.agnus_revision,
            denise_revision: state.denise_revision,
            harddis: state.harddis,
            dmacon: state.dmacon,
            bplcon0: state.bplcon0,
            bplcon1: state.bplcon1,
            bplcon2: state.bplcon2,
            bplcon3: state.bplcon3,
            bplcon4: state.bplcon4,
            fmode: state.fmode,
            clxcon: state.clxcon,
            clxcon2: state.clxcon2,
            diwstrt: state.diwstrt,
            diwstop: state.diwstop,
            diwhigh: state.diwhigh,
            ddfstrt: state.ddfstrt,
            ddfstop: state.ddfstop,
            captured_ddf_window: false,
            bpl1mod: state.bpl1mod,
            bpl2mod: state.bpl2mod,
        }
    }

    fn bitplane_mode(&self) -> BitplaneMode {
        // Debug aid: COPPERLINE_CLAMP_PLANES=N clamps the displayed bitplane count
        // to N by masking the BPLCON0 BPU field, for A/B testing which plane is
        // responsible for a rendering artifact.
        if let Some(n) = clamp_planes_setting() {
            let bpu = (self.bplcon0 >> 12) & 0x7;
            if bpu > n {
                let clamped = (self.bplcon0 & !0x7000) | (n << 12);
                return BitplaneMode::from_bplcon0(clamped, self.aga());
            }
        }
        BitplaneMode::from_bplcon0(self.bplcon0, self.aga())
    }

    fn aga(&self) -> bool {
        matches!(self.agnus_revision, AgnusRevision::AgaAlice)
    }

    fn nplanes(&self) -> usize {
        self.bitplane_mode().display_planes()
    }

    fn dma_planes(&self) -> usize {
        bitplane_dma_planes_for_fmode(self.bplcon0, self.fmode, self.aga())
    }

    fn bitplane_dma_enabled(&self) -> bool {
        self.dmacon & (DMACON_DMAEN | DMACON_BPLEN) == (DMACON_DMAEN | DMACON_BPLEN)
    }

    fn ecsena(&self) -> bool {
        self.bplcon0 & BPLCON0_ECSENA != 0
    }

    fn border_blank_enabled(&self) -> bool {
        self.ecsena() && self.bplcon3 & BPLCON3_BRDRBLNK != 0
    }

    fn border_non_transparent_enabled(&self) -> bool {
        self.ecsena() && self.bplcon3 & BPLCON3_BRDNTRAN != 0
    }

    fn border_sprite_enabled(&self) -> bool {
        self.ecsena() && self.bplcon3 & BPLCON3_BRDSPRT != 0 && self.bplcon3 & BPLCON3_BRDRBLNK == 0
    }

    fn zd_clock_enabled(&self) -> bool {
        self.ecsena() && self.bplcon3 & BPLCON3_ZDCLKEN != 0
    }

    fn color_key_enabled(&self) -> bool {
        !self.zd_clock_enabled() && self.bplcon2 & BPLCON2_ZDCTEN != 0
    }

    fn bitplane_key_enabled(&self) -> bool {
        !self.zd_clock_enabled() && self.bplcon2 & BPLCON2_ZDBPEN != 0
    }

    fn bitplane_key_plane(&self) -> usize {
        ((self.bplcon2 & BPLCON2_ZDBPSEL_MASK) >> BPLCON2_ZDBPSEL_SHIFT) as usize
    }

    fn genlock_transparent(
        &self,
        color_latch: u16,
        sample: Option<DeniseBitplaneSample>,
        border: bool,
    ) -> bool {
        if self.zd_clock_enabled() || (border && self.border_non_transparent_enabled()) {
            return false;
        }
        let color_key = self.color_key_enabled() && color_latch & COLOR_TRANSPARENCY_BIT != 0;
        let bitplane_key = self.bitplane_key_enabled()
            && sample.is_some_and(|sample| {
                let plane = self.bitplane_key_plane();
                plane < sample.nplanes && sample.idx & (1 << plane) != 0
            });
        (border && self.border_blank_enabled()) || color_key || bitplane_key
    }

    /// Sprite pixel width in 35 ns (SuperHires) samples.
    ///
    /// The ordinary framebuffer coordinate is 70 ns, so using this finer
    /// unit is what keeps AGA SPRES=11 distinct from SPRES=10. The renderer
    /// either emits those samples directly on a doubled SHRES canvas or
    /// combines each pair for the classic canvas.
    fn sprite_pixel_repeat_subpixels(&self) -> i32 {
        match self.bplcon3 & BPLCON3_SPRES_MASK {
            0 => {
                if self.shres() {
                    2
                } else {
                    4
                }
            }
            BPLCON3_SPRES_LORES => 4,
            BPLCON3_SPRES_HIRES => 2,
            // SPRES is Lisa's field and only Lisa has the 35 ns rate. ECS
            // Denise has no such BPLCON3 bits, so the bus never hands it a
            // non-zero encoding; the 70 ns arm keeps a hand-built state on
            // the widest pitch that chip can serialize.
            BPLCON3_SPRES_SHRES => {
                if self.aga() {
                    1
                } else {
                    2
                }
            }
            _ => unreachable!(),
        }
    }

    fn display_window_contains_line(&self, line: usize, visible_line0: i32) -> bool {
        if display_window_unprogrammed(self.diwstrt, self.diwstop) {
            return true;
        }
        let start = self.diw_v_start() as i32;
        let mut stop = self.diw_v_stop() as i32;
        // DIWSTRT.V == DIWSTOP.V never opens: the vertical flop's set and
        // reset comparators both match on that line and reset wins the tie
        // (Bus::reevaluate_diw_vertical_flop; vdiwprobe-flop's tie band).
        // The wrap below would otherwise read the empty window as a full
        // wrap-around one and light every line of the frame. This level
        // test cannot see a flop an earlier DIWSTRT already opened (a
        // mid-frame rewrite to a tie leaves it open until the shared
        // comparator line): rows the DMA capture recorded override it via
        // `captured_open` at every consumer (vdiwprobe-tieopen).
        if start == stop {
            return false;
        }
        let mut v = visible_line0 + line as i32;
        if stop < start {
            stop += 0x100;
            if v < start {
                v += 0x100;
            }
        }
        v >= start && v < stop
    }

    fn display_window_x(&self) -> (usize, usize) {
        if display_window_unprogrammed(self.diwstrt, self.diwstop) {
            return (0, FB_WIDTH);
        }
        let anchor = diw_hstart_fb0() - active_canvas_shift_h();
        let start = self.diw_h_start() as i32;
        let mut stop = self.diw_h_stop() as i32;
        if stop <= start {
            stop += 0x100;
        }
        let left = ((start - anchor).max(0) as usize * 2).min(FB_WIDTH);
        let mut right = ((stop - anchor).max(0) as usize * 2).min(FB_WIDTH);
        if FB_WIDTH.saturating_sub(right) <= 2 {
            right = FB_WIDTH;
        }
        if right > left {
            (left, right)
        } else {
            (left, FB_WIDTH)
        }
    }

    fn clipped_display_rows_before_frame(&self, visible_line0: i32) -> usize {
        if display_window_unprogrammed(self.diwstrt, self.diwstop) {
            return 0;
        }
        (visible_line0 - self.diw_v_start() as i32).max(0) as usize
    }

    fn diw_v_start(&self) -> u16 {
        self.diwhigh.v_start(self.diwstrt)
    }

    fn diw_v_stop(&self) -> u16 {
        self.diwhigh.v_stop(self.diwstop)
    }

    fn diw_h_start(&self) -> u16 {
        self.diwhigh.h_start(self.diwstrt)
    }

    fn diw_h_stop(&self) -> u16 {
        self.diwhigh.h_stop(self.diwstop)
    }

    /// Lisa's fine window start, in 35 ns samples past the low-resolution
    /// position [`Self::diw_h_start`] names (DIWHIGH bits 4-3: H1 is a
    /// 70 ns step, H0 a 35 ns step). ECS Denise has no such comparator
    /// bits and ignores them.
    fn diw_h_start_fine(&self) -> i32 {
        if self.aga() {
            i32::from(self.diwhigh.h_start_fine())
        } else {
            0
        }
    }

    /// Lisa's fine window stop (DIWHIGH bits 12-11); see
    /// [`Self::diw_h_start_fine`].
    fn diw_h_stop_fine(&self) -> i32 {
        if self.aga() {
            i32::from(self.diwhigh.h_stop_fine())
        } else {
            0
        }
    }

    fn hires(&self) -> bool {
        self.bplcon0 & 0x8000 != 0 && !self.shres()
    }

    fn shres(&self) -> bool {
        self.bplcon0 & BPLCON0_SHRES != 0
    }

    /// Beam hpos the renderer treats as the origin for the first fetched
    /// bitplane pixel. Hi-res and lo-res use separate references because their
    /// fetch slots load Denise's shifter on different beam phases. Super-hi-res
    /// (ECS, effectively unused under OCS) keeps the lo-res anchor.
    fn fetch_reference(&self) -> i32 {
        if self.hires() {
            DIW_HSTART_FETCH_REFERENCE_HIRES
        } else {
            DIW_HSTART_FETCH_REFERENCE_LORES
        }
    }

    fn framebuffer_pixel_repeat(&self) -> usize {
        if self.hires() || self.shres() {
            1
        } else {
            2
        }
    }

    fn native_samples_per_framebuffer_pixel(&self) -> usize {
        if self.shres() {
            2
        } else {
            1
        }
    }

    fn fetch_cck_per_word(&self) -> u32 {
        if self.shres() {
            2
        } else if self.hires() {
            4
        } else {
            8
        }
    }

    /// AGA FMODE: 16-bit words per bitplane fetch slot.
    fn fetch_quantum(&self) -> u32 {
        if !self.aga() {
            return 1;
        }
        match self.fmode & 0x0003 {
            0 => 1,
            3 => 4,
            _ => 2,
        }
    }

    /// Colour clocks between successive fetches of one plane.
    fn fetch_period(&self) -> u32 {
        self.fetch_cck_per_word() * self.fetch_quantum()
    }

    /// DDF block quantum in colour clocks (8 at FMODE=0).
    fn fetch_unit(&self) -> u32 {
        self.fetch_period().max(8)
    }

    /// AGA BPLCON4 mask applied to the resolved playfield colour address.
    /// In HAM it selects the operation and base colour.
    fn bplam(&self) -> u8 {
        (self.bplcon4 >> 8) as u8
    }

    fn extra_half_brite(&self) -> bool {
        // OCS EHB is selected by six bitplanes with HAM and dual-playfield
        // disabled. Bitplane 6 halves the intensity of colors 0..31.
        // KILLEHB (BPLCON2 bit 9) is a flip-flop of ECS Denise and Lisa
        // only, and needs no ECSENA; the bus never latches it into an OCS
        // Denise (`Bus::denise_control_latch_value`), so it reads clear
        // here on that chip.
        self.nplanes() == 6 && self.bplcon0 & 0x0C00 == 0 && self.bplcon2 & BPLCON2_KILLEHB == 0
    }

    /// HAM6: HAMEN with five or six planes, on every Denise generation.
    /// OCS and ECS Denise decode at most two planes in super-hires, so
    /// the plane count alone keeps HAM out of that resolution there; Lisa
    /// runs both HAM modes in every resolution ("not just LORES as
    /// before", Lisa spec 391227).
    /// Callers that mean "any hold-and-modify variant" (history-dependent
    /// pixel output) must use [`Self::ham`], which also covers Lisa's HAM8.
    fn hold_and_modify(&self) -> bool {
        matches!(self.nplanes(), 5 | 6) && self.bplcon0 & 0x0800 != 0
    }

    /// Lisa's HAM8: HAMEN with all eight planes, AGA only. Mirrors the
    /// decode condition in `denise_aga_playfield_output`.
    fn ham8(&self) -> bool {
        self.aga() && self.nplanes() == 8 && self.bplcon0 & 0x0800 != 0
    }

    /// Any hold-and-modify variant. The pixel colour then depends on the
    /// previous pixel's held colour, so history-free resolution (the indexed
    /// output cache and the constant-run fast interior) must stay off.
    fn ham(&self) -> bool {
        self.hold_and_modify() || self.ham8()
    }

    fn dual_playfield(&self) -> bool {
        self.bplcon0 & 0x0400 != 0
    }

    /// ECS Denise (8373) cannot look a colour up at the super-hi-res dot
    /// rate: it combines two pixels of each lo-res-wide group of four into
    /// one colour register index and splits that register's RGB nibbles
    /// across the pair ([`ecs_denise_shres_pair_outputs`]). OCS Denise has
    /// no super-hi-res and Lisa resolves every pixel, so both keep the
    /// per-pixel lookup. Dual playfield (and HAM, which needs more planes
    /// than ECS super-hi-res fetches) keep it too: the measured rule covers
    /// a single playfield only.
    fn ecs_denise_shres_pairs_pixels(&self) -> bool {
        self.denise_revision == DeniseRevision::Ecs8373
            && self.shres()
            && !self.aga()
            && !self.dual_playfield()
            && !self.ham()
    }

    fn pf2_priority(&self) -> bool {
        self.bplcon2 & 0x0040 != 0
    }

    fn pf2_palette_offset(&self) -> usize {
        match (self.bplcon3 & BPLCON3_PF2OF_MASK) >> 10 {
            0 => 0,
            1 => 2,
            2 => 4,
            3 => 8,
            4 => 16,
            5 => 32,
            6 => 64,
            7 => 128,
            _ => unreachable!(),
        }
    }

    fn pf1_scroll(&self) -> usize {
        if self.aga() {
            return self.aga_bplcon1_scroll_samples(false);
        }
        self.classic_scroll_samples((self.bplcon1 & 0x000F) as usize)
    }

    fn pf2_scroll(&self) -> usize {
        if self.aga() {
            return self.aga_bplcon1_scroll_samples(true);
        }
        self.classic_scroll_samples(((self.bplcon1 >> 4) & 0x000F) as usize)
    }

    /// OCS/ECS BPLCON1 scroll nibbles are lo-res pixel counts: Denise
    /// reloads a playfield's shifters when the low bits of its pixel
    /// counter match the nibble, so one scroll step always spans one lo-res
    /// pixel regardless of resolution (2 hi-res / 4 super-hi-res samples),
    /// and the comparison narrows with the word cadence - hi-res compares
    /// 3 nibble bits, super-hi-res 2 (vAmiga: the Agnus draw-flag grid uses
    /// scrollOdd & 0b11/0b01 plus the nibble LSB as a 2-hires-pixel output
    /// offset). Regression example: Kickstart 2.05's insert-disk screen
    /// (hi-res, DDFSTRT $40, BPLCON1 $44, BPL1MOD -6) leaks the next row's
    /// first character column into the window's right edge and clips the
    /// first character at the left when the hi-res scroll is halved.
    fn classic_scroll_samples(&self, nibble: usize) -> usize {
        if self.shres() {
            (nibble & 0x3) * 4
        } else if self.hires() {
            (nibble & 0x7) * 2
        } else {
            nibble
        }
    }

    /// AGA Lisa expands BPLCON1 to two 8-bit scroll counters in 35 ns
    /// super-hires units. The old OCS/ECS nibble bits are renamed to H2..H5,
    /// preserving old lo-res scroll values, while the new bits provide
    /// sub-lores positioning and the extra range needed by wide FMODE fetches.
    /// This is the scroll in 35 ns samples, wrapped to the fetch width.
    fn aga_bplcon1_scroll_35ns(&self, pf2: bool) -> usize {
        let shres_scroll = if pf2 {
            ((self.bplcon1 >> 12) & 0x0001)
                | ((self.bplcon1 >> 12) & 0x0002)
                | ((self.bplcon1 >> 2) & 0x0004)
                | ((self.bplcon1 >> 2) & 0x0008)
                | ((self.bplcon1 >> 2) & 0x0010)
                | ((self.bplcon1 >> 2) & 0x0020)
                | ((self.bplcon1 >> 8) & 0x0040)
                | ((self.bplcon1 >> 8) & 0x0080)
        } else {
            ((self.bplcon1 >> 8) & 0x0001)
                | ((self.bplcon1 >> 8) & 0x0002)
                | ((self.bplcon1 << 2) & 0x0004)
                | ((self.bplcon1 << 2) & 0x0008)
                | ((self.bplcon1 << 2) & 0x0010)
                | ((self.bplcon1 << 2) & 0x0020)
                | ((self.bplcon1 >> 4) & 0x0040)
                | ((self.bplcon1 >> 4) & 0x0080)
        } as usize;
        let samples_per_native = self.scroll_samples_per_native();
        // The reload tap wraps within the fetched 16/32/64 native samples,
        // not that many lores pixels. In SHRES BPL32, legacy tap 8 already
        // wraps; a lores-sized mask incorrectly keeps it 32 samples late.
        let fetch_mask = 16 * self.fetch_quantum() as usize * samples_per_native - 1;
        shres_scroll & fetch_mask
    }

    /// 35 ns samples per native pixel: 4 lo-res, 2 hi-res, 1 super-hi-res.
    fn scroll_samples_per_native(&self) -> usize {
        if self.shres() {
            1
        } else if self.hires() {
            2
        } else {
            4
        }
    }

    /// The whole native pixels of a playfield's AGA scroll.
    fn aga_bplcon1_scroll_samples(&self, pf2: bool) -> usize {
        self.aga_bplcon1_scroll_35ns(pf2) / self.scroll_samples_per_native()
    }

    /// What is left of a playfield's AGA scroll below one native pixel, in
    /// 35 ns samples: BPLCON1's H1/H0 bits in lo-res, H0 in hi-res. Lisa
    /// delays the playfield by these too, so a lo-res picture moves in
    /// quarter-pixel steps. Zero off AGA and in super-hi-res.
    fn scroll_subsamples(&self, pf2: bool) -> usize {
        if !self.aga() {
            return 0;
        }
        self.aga_bplcon1_scroll_35ns(pf2) % self.scroll_samples_per_native()
    }

    /// The sub-pixel scroll of both playfields when either has one and the
    /// row has planes that use it.
    fn fine_scroll(&self, nplanes: usize) -> Option<[usize; 2]> {
        let pf1 = self.scroll_subsamples(false);
        let pf2 = if nplanes >= 2 {
            self.scroll_subsamples(true)
        } else {
            0
        };
        (pf1 != 0 || pf2 != 0).then_some([pf1, pf2])
    }

    fn scroll_for_plane(&self, plane: usize) -> usize {
        if plane & 1 != 0 {
            self.pf2_scroll()
        } else {
            self.pf1_scroll()
        }
    }

    /// One-gulp reload advance (in native px) for a playfield whose BPLCON1
    /// scroll interacts with the fetch's off-grid phase. Two cases, by
    /// FMODE: an FMODE=0 fetch placement rounds UP (data late; scroll
    /// covering the lateness catches the floor slot), a wide-FMODE fetch
    /// arrives at an off-grid phase of Denise's absolute reload grid, and
    /// taps at or past the arrival phase fold one gulp left of taps below
    /// it (see the wide branch below). Both cases sit one gulp left of the
    /// base origin. A lo-res wide-FMODE arrival more than one gulp past the
    /// grid wraps instead: the taps below its wrapped boundary return a
    /// negative advance, one gulp right of the base origin.
    ///
    /// The row's placement (`fetch_origin_native_shift`) quantizes an
    /// FMODE=0 fetch that starts off the shifter reload grid UP to the next
    /// grid slot: the data arrives too late for its own slot and waits. But
    /// the playfield's BPLCON1 delay taps the shifter S pixels late, so when
    /// the scroll covers the phase lateness (lateness <= S) the data DOES
    /// catch its own (floor) slot and the picture sits one full gulp left of
    /// the rounded-up origin. vAmiga-verified with the ddfprobe-phase/-phase2
    /// probes (lo-res, marker per (DDFSTRT, BPLCON1) band): DDFSTRT $66 with
    /// scroll 15 sits exactly 1 lo-res px left of $68 with scroll 0, while
    /// $66 with scroll 0 sits at the $68 slot, and on-grid starts never move
    /// with scroll beyond the scroll itself. Regression example: Rampage's
    /// dot-cube part pans by walking DDFSTRT $66->$68 against a BPLCON1 wrap
    /// $FF->$00; without the covered-phase advance the pan jumps 16 px a few
    /// times a second. Scroll 0 (every previously calibrated case) is
    /// unchanged: the advance only triggers when scroll covers the phase.
    fn reload_advance_for_scroll(&self, scroll: usize) -> i32 {
        let gulp = self.fetch_period() as i32;
        // The phase is the fetch RUN's, not the register's: a DDFSTRT below
        // the hardwired start on ECS/AGA runs from $18 (see
        // `ddf_run_start_hpos`).
        let start = ddf_run_start_hpos(
            self.agnus_revision,
            self.hires() || self.shres(),
            self.ddfstrt,
        ) as i32;
        let phase = start.rem_euclid(gulp);
        let native_per_cck = if self.shres() {
            8
        } else if self.hires() {
            4
        } else {
            2
        };
        if self.fetch_quantum() != 1 {
            // Wide-FMODE scroll fold. Denise's reload comparator does not
            // know where the fetch started: it matches the BPLCON1 tap
            // against a free-running per-line pixel counter, i.e. an
            // ABSOLUTE gulp grid anchored at hpos 0 (the WinUAE
            // cycle-exact `delay_cycles` model). A gulp's data becomes
            // reloadable when its fetch lands, `earliness` px past the
            // floor grid point the placement anchors to (see `align`)
            // plus the 8-cck fetch-to-comparator pipeline, and it reloads
            // on the first grid cell whose tap instant is at or past that
            // arrival. So taps at or past `earliness + pipeline` catch the
            // cell after the floor one and sit one full gulp left of taps
            // below it, which wait a cell longer. On-grid starts fold from
            // the pipeline alone (taps at or past 16 lo-res px).
            //
            // The boundary wraps at the gulp. An arrival more than one
            // gulp past the floor point (earliness > gulp - pipeline) also
            // misses the following cell for the taps below
            // `boundary - gulp`: they wait one cell more and sit one full
            // gulp RIGHT of the other taps (a negative advance). An arrival
            // exactly one gulp past leaves every tap on the following
            // cell, so that playfield has no discontinuity at all.
            //
            // Evidence, golden probes: ddfprobe-agafold (issue #248, Alien
            // Breed II AGA: lo-res BPL32, earliness 8 px -> boundary 24,
            // folded taps pair with a one-gulp pointer step;
            // FS-UAE-verified) and ddfprobe-agafold2 (issue #371, SANITY
            // Roots II AGA: lo-res BPL64, DDFSTRT $58/$38, arrival exactly
            // one gulp, taps 16..43 render linearly; its phase-28 taps all
            // sit at or past the wrapped boundary 8; FS-UAE-verified).
            // ddfprobe-agafold4 (issue #1024, Turrican 2 AGA: lo-res BPL32,
            // DDFSTRT $2C, arrival 40 px -> wrapped boundary 8) pins the
            // wrap, vAmiga-verified band by band: the game steps its
            // bitplane pointer one fetch on the tap 8 -> 6 step, and a
            // saturating boundary threw its picture 32 px left on taps
            // 0..6, showing the unfinished buffer column at the right
            // edge. A DDFSTRT below the hardwired start takes the $18
            // run's phase, so lo-res BPL64 $10..$16 never folds
            // (ddfprobe-agafold3, issue #836: Skeleton Krew CD32 scrolls
            // DDFSTRT $10 with taps 0..63; the register's phase 16 folded
            // taps >= 48 a gulp left, the camera jumping 64 px with black
            // past the fetched data; vAmiga-verified band by band).
            //
            // TODO: measure the hi-res/SHRES pipeline on FS-UAE or real
            // hardware; only lo-res is pinned, so those resolutions keep
            // the saturating boundary. The same wrap with the scaled 8-cck
            // pipeline accounts for the two ddfprobe-agaresfold bands
            // vAmiga places a gulp right (SHRES BPL64 $42, native tap 0),
            // but it would also move a hi-res wide-fetch DDFSTRT $3C
            // screen, which system software programs interchangeably with
            // $38, a full gulp right at tap 0.
            let gulp_native = gulp * native_per_cck;
            let earliness = phase * native_per_cck;
            let pipeline = 8 * native_per_cck;
            let boundary = earliness + pipeline;
            let lores = !(self.hires() || self.shres());
            if lores && boundary > gulp_native {
                return if (scroll as i32) < boundary - gulp_native {
                    -gulp_native
                } else {
                    0
                };
            }
            if scroll as i32 >= boundary {
                return gulp_native;
            }
            return 0;
        }
        if phase == 0 {
            return 0;
        }
        let lateness = phase * native_per_cck;
        if lateness <= scroll as i32 {
            gulp * native_per_cck
        } else {
            0
        }
    }

    /// The row's reload advance: the largest advance over the playfields the
    /// plane count uses. `fetch_origin_native_shift` extends the fetch span
    /// this far left (a negative advance moves it right);
    /// `sample_delay_for_plane` rebases each plane against it.
    fn row_reload_advance(&self) -> i32 {
        let mut advance = self.reload_advance_for_scroll(self.pf1_scroll());
        if self.nplanes() >= 2 {
            advance = advance.max(self.reload_advance_for_scroll(self.pf2_scroll()));
        }
        advance
    }

    /// Per-plane sample delay against the advance-extended row origin: the
    /// BPLCON1 scroll, plus the row advance not consumed by this plane's own
    /// reload advance. A plane that catches the floor reload slot keeps
    /// `scroll`; a plane that waits for the next slot is one gulp later.
    fn sample_delay_for_plane(&self, plane: usize) -> i32 {
        let scroll = self.scroll_for_plane(plane);
        scroll as i32 + self.row_reload_advance() - self.reload_advance_for_scroll(scroll)
    }

    fn playfield_priority_code(&self, playfield: u8) -> u8 {
        if playfield == 1 {
            (self.bplcon2 & 0x0007) as u8
        } else {
            ((self.bplcon2 >> 3) & 0x0007) as u8
        }
    }

    /// End-of-line modulo for a plane. FMODE BSCAN2 (bit 14, Alice only)
    /// scan-doubles bitplanes: both plane groups share one modulo, selected
    /// by the line parity relative to DIWSTRT's vertical start - the
    /// matching-parity line adds BPL1MOD, the doubled line BPL2MOD (WinUAE
    /// model). Software doubles each row by rewinding with
    /// BPL1MOD = -(row bytes) and advancing with BPL2MOD.
    fn modulo_for_plane(&self, plane: usize, vpos: i32) -> i32 {
        if self.aga() && self.fmode & 0x4000 != 0 {
            return if (i32::from(self.diwstrt >> 8) ^ vpos) & 1 != 0 {
                self.bpl2mod as i32
            } else {
                self.bpl1mod as i32
            };
        }
        if plane & 1 == 0 {
            self.bpl1mod as i32
        } else {
            self.bpl2mod as i32
        }
    }

    /// Whether this control's fetch runs past the hardwired $D8 stop: the
    /// frame's BEAMCON0 half (`harddis`) plus this control's BPLCON0.
    fn ddf_hard_stop_lifted(&self) -> bool {
        crate::chipset::agnus::ddf_hard_stop_lifted(self.agnus_revision, self.harddis, self.bplcon0)
    }

    fn words_per_row(&self, native_w: usize) -> usize {
        let fallback = native_w / 16;
        let Some((start, stop)) = self.ddf_window() else {
            return fallback;
        };
        let unit = self.fetch_unit();
        let start = crate::chipset::agnus::anchor_bitplane_fetch_start(start, unit);
        let blocks = crate::chipset::agnus::bitplane_fetch_blocks(u32::from(stop - start), unit);
        let words = blocks * (unit / self.fetch_cck_per_word()) as usize;
        words.max(1)
    }

    fn has_valid_ddf_window(&self) -> bool {
        let hires_like = self.hires() || self.shres();
        let start = effective_ddf_start_hpos_raw(self.agnus_revision, hires_like, self.ddfstrt);
        let stop = effective_ddf_stop_hpos(self.agnus_revision, hires_like, self.ddfstop);
        (start == 0 && stop == 0) || self.ddf_window().is_some()
    }

    fn ddf_window(&self) -> Option<(u16, u16)> {
        if self.captured_ddf_window {
            (self.ddfstop >= self.ddfstrt).then_some((self.ddfstrt, self.ddfstop))
        } else {
            effective_ddf_window(
                self.agnus_revision,
                self.hires() || self.shres(),
                self.ddfstrt,
                self.ddfstop,
                self.ddf_hard_stop_lifted(),
            )
        }
    }

    /// Horizontal extent, in DIWSTRT/DIWSTOP H coordinates, of the bitplane
    /// data this control actually fetches: the display-data-fetch window
    /// (DDFSTRT/DDFSTOP, rounded to completed fetch units) widened by the
    /// fetched word count at the current resolution. Calibrated so a standard DDF
    /// window ($38/$D0 lo-res, $3C/$D4 hi-res) yields exactly the standard
    /// DIW edges (`STANDARD_DIW_HSTART`..`STANDARD_DIW_HSTOP`): the picture a
    /// stock display fetches lands on the same beam positions as its DIW
    /// window, so presentation centring of a stock display is unchanged.
    ///
    /// Returns `None` when no valid DDF window is programmed, so the caller
    /// falls back to the raw DIW window.
    fn bitplane_content_window_h(&self) -> Option<(i32, i32)> {
        let hires_like = self.hires() || self.shres();
        // Reuse `words_per_row`'s own validity check (same arguments): a
        // valid window guarantees a non-fallback word count below.
        self.ddf_window()?;
        let words = self.words_per_row(0) as i32;
        if words == 0 {
            return None;
        }
        // The displayed shifter origin moves in whole fetch gulps, matching
        // the renderer's placement (see `fetch_origin_native_shift`). This is
        // separate from the DMA slot positions, which start at the
        // revision-masked DDFSTRT comparator value. Each colour clock of DDF
        // shift moves the picture two lo-res H units.
        let gulp = self.fetch_period() as i32;
        let align = |hpos: i32| -> i32 {
            let aligned = hpos.div_euclid(gulp) * gulp;
            if self.fetch_quantum() == 1 {
                aligned.max(BITPLANE_DDF_HARD_START as i32)
            } else {
                // Wide-FMODE placement stays linear in the gulp grid below
                // the hardwired start window (see `fetch_origin_native_shift`):
                // an AGA scroller fetching from DDFSTRT $18 hides its whole
                // first 64-px gulp (the scroll seam) left of the DIW edge.
                aligned
            }
        };
        let standard_ddf = if hires_like { 0x003C } else { 0x0038 };
        let aligned_start =
            align(effective_ddf_start_hpos(self.agnus_revision, hires_like, self.ddfstrt) as i32);
        let start_h = STANDARD_DIW_HSTART + (aligned_start - align(standard_ddf)) * 2;
        // Fetched H width: one word spans 16 lo-res, 8 hi-res, or 4 super-hi-res
        // H units, so the standard 20/40/80-word row is 320 H units wide.
        let h_units_per_word = if self.shres() {
            4
        } else if self.hires() {
            8
        } else {
            16
        };
        Some((start_h, start_h + words * h_units_per_word))
    }

    fn fetch_start_native_x(&self, diw_h_start: u16, pixel_repeat: usize) -> usize {
        (-self.fetch_origin_native_shift(diw_h_start, pixel_repeat)).max(0) as usize
    }

    fn native_x_offset(&self, diw_h_start: u16, pixel_repeat: usize) -> usize {
        self.fetch_origin_native_shift(diw_h_start, pixel_repeat)
            .max(0) as usize
    }

    fn holds_final_lowres_fetch_sample_at_diwstop(&self) -> bool {
        if self.hires() || self.shres() || self.fetch_quantum() != 1 {
            return false;
        }
        // DDFSTOP requests bitplane DMA shutdown; the sequencer drops BPRUN
        // at the fetch-unit boundary. A late FMODE=0 low-res row whose
        // completed fetch content ends exactly at DIWSTOP still presents the
        // final latched word for the last DIW sample, without moving the
        // row's fetch origin.
        let ddf_start = effective_ddf_start_hpos(self.agnus_revision, false, self.ddfstrt);
        if ddf_start <= 0x0038 {
            return false;
        }
        self.bitplane_content_window_h()
            .is_some_and(|(_content_start, content_stop)| content_stop == self.diw_h_stop() as i32)
    }

    fn fetch_origin_native_shift(&self, diw_h_start: u16, pixel_repeat: usize) -> i32 {
        // Native samples per DIW H unit (one lo-res pixel): 1 in lo-res,
        // 2 in hi-res, 4 in super-hi-res. The last factor comes from the
        // two native samples per framebuffer pixel in SHRES; without it a
        // non-standard DIW<->DDF relation placed SHRES content at half its
        // real offset (Linux amifb: DIW $45 with DDF $18, 60 units left of
        // standard - the picture landed 194 native px left of the window
        // and the console lost its first 24 columns; lo-res/hi-res and
        // every standard-DIW SHRES screen are unchanged, the terms below
        // are zero or scale-independent there).
        let native_per_h_unit_num = 2 * self.native_samples_per_framebuffer_pixel() as i32;
        let display_native_shift = (diw_h_start as i32 - self.fetch_reference())
            * native_per_h_unit_num
            / pixel_repeat as i32;
        let standard_ddf = if self.hires() || self.shres() {
            0x003C
        } else {
            0x0038
        };
        let ddf_native_scale = if self.shres() {
            8
        } else if self.hires() {
            4
        } else {
            2
        };
        // The displayed picture position is quantized to the fetch-period
        // grid (one FMODE gulp per plane). The DMA sequencer itself starts at
        // the revision-masked DDFSTRT comparator value, but Denise's shifter
        // reloads on its own fixed grid, so data fetched off-grid waits for
        // the NEXT reload slot: FMODE=0 placement rounds UP to the gulp grid.
        // Hardware-verified on the arosddf1 A500 ECS photo: the DDFSTRT $3C
        // lo-res picture sits at the $40 reload slot relative to the
        // copper-anchored ruler dashes (both ruler ends agree), one full
        // 8-cck unit right of a floor-aligned placement. On-grid starts
        // ($30/$38 lo-res, $3C hi-res - every previously calibrated case,
        // including the boot-screen insert-disk art) are unchanged by
        // rounding direction. With wide FMODE fetches system software
        // programs DDFSTRT $38 or $3C interchangeably (same 16-cck gulp
        // slot, BPLCON1=0), and its interleaved-bitmap modulos expect
        // exactly the visible row width in the window; the wide grids keep
        // their calibrated floor alignment. The placement grid anchor is the
        // colour-clock origin, not the hard DDF start $18.
        let align = |hpos: i32| -> i32 {
            let gulp = self.fetch_period() as i32;
            if self.fetch_quantum() == 1 {
                // FMODE=0 placement rounds UP to the gulp grid and stays
                // linear below the hardwired start window: a run armed from
                // a DDFSTRT below $18 (surviving SHW latch) places its
                // picture at the raw grid position, left of the standard
                // slots (vAmigaTS Agnus/DDF oldhwstop3/4 A500 photos).
                hpos.div_euclid(gulp) * gulp + if hpos.rem_euclid(gulp) != 0 { gulp } else { 0 }
            } else {
                // Wide-FMODE placement floors to the gulp grid and stays
                // linear below the hardwired start window, like FMODE=0: a
                // lores FMODE=3 scroller fetching 6 gulps from DDFSTRT $18
                // ($18/$B8, 48-byte interleaved rows) parks its whole first
                // 64-px gulp (the scroll-seam wrap columns) left of the DIW
                // edge on real AGA. Clamping to the hard start pushed the
                // picture 48 px right: the seam became visible and the right
                // edge was cropped.
                hpos.div_euclid(gulp) * gulp
            }
        };
        let ddf_native_shift = (align(effective_ddf_start_hpos(
            self.agnus_revision,
            self.hires() || self.shres(),
            self.ddfstrt,
        ) as i32)
            - align(standard_ddf))
            * ddf_native_scale;
        // The render loop measures output pixels from the CLAMPED display
        // window start: the framebuffer cannot show anything left of
        // DIW_HSTART_FB0, so a window programmed further left (extreme
        // left-overscan DIWSTRT) has its off-screen
        // part clipped. The fetched content's position is fixed by DDFSTRT on
        // the beam, not by the window, so the clipped-away window pixels must
        // not push the content to the right. Without this correction the
        // content shifted right by (DIW_HSTART_FB0 - diw_h_start) lores pixels
        // and lost its right edge off the framebuffer.
        let clamped_window_native =
            ((diw_hstart_fb0() - active_canvas_shift_h() - diw_h_start as i32).max(0)
                * native_per_h_unit_num)
                / pixel_repeat as i32;
        // Lo-res FMODE=0 placement is linear in DDFSTRT: moving DDFSTRT one
        // 8-cck fetch period earlier moves the picture exactly 16 lo-res
        // pixels left. Real hardware confirms this (vAmigaTS
        // Agnus/DIW/OLDDIW/diw1 A500 photos: the DDF-$30 stripe grid sits
        // exactly 16 lo-res pixels left of the standard $38 grid, and the
        // window-edge staircase steps pair on that grid). An earlier
        // "-1 sample" phase correction here compensated for the display
        // window edge sitting one lo-res pixel too far right, which made a
        // standard DIW overrun the fetched row at the right edge on
        // early-DDF screens; the picture phase itself was never non-linear.
        let origin_shift = display_native_shift - ddf_native_shift + clamped_window_native;
        // No extra clipping of early-DDF hi-res pre-fetch words happens here:
        // content fetched ahead of the window edge is exactly the positive
        // part of `origin_shift`, so the window comparator already hides it
        // (XSysInfo's hardware panel: DDFSTRT=$38, DIWSTRT=$81 -> the one
        // pre-fetch word is the 16 skipped samples). When the display window
        // itself opens left of the standard edge (ECS/AGA extreme-overscan
        // screens: DDFSTRT=$28, DIWSTRT h=$5D), those early words ARE inside
        // the window and must be shown - an unconditional snap to the early
        // fetch width shifted the whole picture left and left a blank
        // right-edge band (issue #186).
        // A playfield whose BPLCON1 scroll covers an off-grid fetch phase
        // catches the floor reload slot instead of the rounded-up one (see
        // `reload_advance_for_scroll`): extend the fetch span left by the
        // row's advance so those planes' earlier samples exist in the plan;
        // `sample_delay_for_plane` rebases every plane against this origin,
        // leaving uncovered planes (and every scroll-0 row) in place.
        origin_shift + self.row_reload_advance()
    }
}

#[derive(Clone, Copy)]
struct ControlSegment {
    x: usize,
    control: ControlState,
}

#[derive(Clone, Copy)]
struct ManualBplSegment {
    line: usize,
    hpos: u32,
    x: i32,
    planes: [u16; 8],
    palette: Palette,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DeniseBitplaneSample {
    idx: u8,
    nplanes: usize,
    active: bool,
}

const fn build_planar_byte_lanes() -> [u64; 256] {
    let mut table = [0u64; 256];
    let mut byte = 0usize;
    while byte < table.len() {
        let mut bit = 0usize;
        while bit < 8 {
            if byte & (0x80 >> bit) != 0 {
                table[byte] |= 1u64 << (bit * 8);
            }
            bit += 1;
        }
        byte += 1;
    }
    table
}

/// Each source bit becomes the low bit of its corresponding output-byte lane.
/// Multiplying by a plane mask moves those lane bits into the requested colour
/// index bit without carries between lanes.
const PLANAR_BYTE_LANES: [u64; 256] = build_planar_byte_lanes();

fn prepare_planar_row_pixels(
    plane_words: &[Vec<u16>],
    fetched_pixels: usize,
    pixels: &mut Vec<u8>,
) {
    pixels.clear();
    pixels.resize(fetched_pixels, 0);
    let full_words = fetched_pixels / 16;
    for word_idx in 0..full_words {
        let mut high_pixels = 0u64;
        let mut low_pixels = 0u64;
        for (plane, words) in plane_words.iter().enumerate().take(8) {
            let Some(&word) = words.get(word_idx) else {
                continue;
            };
            let plane_bit = u64::from(1u8 << plane);
            high_pixels |= PLANAR_BYTE_LANES[usize::from((word >> 8) as u8)] * plane_bit;
            low_pixels |= PLANAR_BYTE_LANES[usize::from(word as u8)] * plane_bit;
        }
        let pixel_base = word_idx * 16;
        pixels[pixel_base..pixel_base + 8].copy_from_slice(&high_pixels.to_le_bytes());
        pixels[pixel_base + 8..pixel_base + 16].copy_from_slice(&low_pixels.to_le_bytes());
    }

    // Production fetches are whole words. Keep the partial-word path for
    // bounded diagnostic inputs and the differential regression oracle.
    let tail_base = full_words * 16;
    if tail_base < fetched_pixels {
        let word_pixels = fetched_pixels - tail_base;
        for (plane, words) in plane_words.iter().enumerate().take(8) {
            let Some(&word) = words.get(full_words) else {
                continue;
            };
            let plane_bit = 1u8 << plane;
            for bit in 0..word_pixels {
                if word & (1 << (15 - bit)) != 0 {
                    pixels[tail_base + bit] |= plane_bit;
                }
            }
        }
    }
}

struct DenisePlannedPlayfieldLine<'a> {
    y: usize,
    x_start: usize,
    x_stop: usize,
    plane_words: &'a [Vec<u16>],
    pixels: Option<&'a [u8]>,
    fetched_pixels: usize,
    /// The row's DMA capture recorded a fetch, so the Agnus vertical flop
    /// was open on it whatever the level test makes of the row's register
    /// values (a mid-frame DIWSTRT.V == DIWSTOP.V rewrite leaves an
    /// already-open flop open until the shared comparator line).
    captured_open: bool,
}

impl<'a> DenisePlannedPlayfieldLine<'a> {
    #[cfg(test)]
    fn new(
        y: usize,
        x_start: usize,
        x_stop: usize,
        plane_words: &'a [Vec<u16>],
        fetched_pixels: usize,
    ) -> Self {
        Self {
            y,
            x_start,
            x_stop,
            plane_words,
            pixels: None,
            fetched_pixels,
            captured_open: false,
        }
    }

    fn with_prepared_pixels(
        y: usize,
        x_start: usize,
        x_stop: usize,
        plane_words: &'a [Vec<u16>],
        pixels: &'a [u8],
        fetched_pixels: usize,
        captured_open: bool,
    ) -> Self {
        debug_assert_eq!(pixels.len(), fetched_pixels);
        Self {
            y,
            x_start,
            x_stop,
            plane_words,
            pixels: Some(pixels),
            fetched_pixels,
            captured_open,
        }
    }

    #[cfg(test)]
    fn sample(&self, control: ControlState, native_x: usize) -> DeniseBitplaneSample {
        let nplanes = control.nplanes().min(self.plane_words.len());
        let delays = std::array::from_fn(|plane| control.sample_delay_for_plane(plane));
        self.sample_prepared(nplanes, &delays, native_x)
    }

    /// `sample` with the control-derived inputs hoisted out: the playfield
    /// pixel loop runs this per output pixel, so the plane count and the
    /// per-plane scroll delays are computed once per control run instead.
    ///
    /// The BPLCON1 scroll delay taps pixels the shifter loaded earlier on the
    /// same scanline, so a display window opening to the right of the fetch
    /// origin (`native_x_offset > 0`, e.g. a narrow DIWSTRT) legitimately
    /// scrolls the pre-window fetch into view -- on every line, a bitplane-DMA
    /// block's first line included (ddfprobe-blockscroll, vAmiga-verified).
    /// Only a tap reaching before the line's own fetch stream
    /// (`native_x < delay`) yields background.
    fn sample_prepared(
        &self,
        nplanes: usize,
        delays: &[i32; 8],
        native_x: usize,
    ) -> DeniseBitplaneSample {
        self.sample_prepared_with_final_fetch_hold(nplanes, delays, native_x, false)
    }

    fn sample_prepared_with_final_fetch_hold(
        &self,
        nplanes: usize,
        delays: &[i32; 8],
        native_x: usize,
        hold_final_fetch_sample: bool,
    ) -> DeniseBitplaneSample {
        if let Some(pixels) = self.pixels {
            return self.sample_pixels_with_final_fetch_hold(
                pixels,
                nplanes,
                delays,
                native_x,
                hold_final_fetch_sample,
            );
        }
        self.sample_plane_words_with_final_fetch_hold(
            nplanes,
            delays,
            native_x,
            hold_final_fetch_sample,
        )
    }

    fn sample_pixels_with_final_fetch_hold(
        &self,
        pixels: &[u8],
        nplanes: usize,
        delays: &[i32; 8],
        native_x: usize,
        hold_final_fetch_sample: bool,
    ) -> DeniseBitplaneSample {
        let available_planes = nplanes.min(self.plane_words.len()).min(8);
        debug_assert_eq!(pixels.len(), self.fetched_pixels);
        debug_assert!(
            (2..available_planes).all(|plane| delays[plane] == delays[plane & 1]),
            "all planes in a playfield must share its BPLCON1 delay"
        );

        let (pf1_active, pf1_fetch_x) = if available_planes != 0 {
            self.sample_fetch_x(delays[0], native_x, hold_final_fetch_sample)
        } else {
            (false, None)
        };
        let plane_mask = if available_planes == 8 {
            u8::MAX
        } else {
            ((1u16 << available_planes) - 1) as u8
        };
        // The usual single-playfield display programs both BPLCON1 scroll
        // nibbles alike. Every prepared pixel already contains all eight
        // interleaved plane bits, so the two playfield taps then address the
        // same byte: do not repeat the range checks and load just to mask its
        // even and odd bits back together.
        if available_planes >= 2 && delays[0] == delays[1] {
            return DeniseBitplaneSample {
                idx: pf1_fetch_x.map_or(0, |fetch_x| pixels[fetch_x] & plane_mask),
                nplanes,
                active: pf1_active,
            };
        }
        let (pf2_active, pf2_fetch_x) = if available_planes >= 2 {
            self.sample_fetch_x(delays[1], native_x, hold_final_fetch_sample)
        } else {
            (false, None)
        };

        let mut idx = 0u8;
        if let Some(fetch_x) = pf1_fetch_x {
            idx |= pixels[fetch_x] & 0x55;
        }
        if let Some(fetch_x) = pf2_fetch_x {
            idx |= pixels[fetch_x] & 0xAA;
        }
        DeniseBitplaneSample {
            idx: idx & plane_mask,
            nplanes,
            active: pf1_active || pf2_active,
        }
    }

    fn sample_fetch_x(
        &self,
        delay: i32,
        native_x: usize,
        hold_final_fetch_sample: bool,
    ) -> (bool, Option<usize>) {
        if (native_x as i32) < delay {
            return (true, None);
        }
        let fetch_x = (native_x as i32 - delay) as usize;
        if fetch_x < self.fetched_pixels {
            return (true, Some(fetch_x));
        }
        if hold_final_fetch_sample && self.fetched_pixels > 0 && fetch_x == self.fetched_pixels {
            return (true, Some(self.fetched_pixels - 1));
        }
        (false, None)
    }

    fn sample_plane_words_with_final_fetch_hold(
        &self,
        nplanes: usize,
        delays: &[i32; 8],
        native_x: usize,
        hold_final_fetch_sample: bool,
    ) -> DeniseBitplaneSample {
        let mut idx = 0u8;
        let mut active = false;
        for (plane, words) in self.plane_words.iter().enumerate().take(nplanes) {
            // A negative delay is the covered-phase reload advance (see
            // `sample_delay_for_plane`): the plane's data caught the floor
            // reload slot, one gulp left of the row's rounded-up origin.
            let delay = delays[plane];
            if (native_x as i32) < delay {
                active = true;
                continue;
            }
            let fetch_x = (native_x as i32 - delay) as usize;
            // The DMA fetch slots decide which word reaches Denise, but the
            // display shifter sees that word as a complete latched sample.
            // Do not expose the first word plane-by-plane at a late DDF edge.
            let fetch_x = if fetch_x >= self.fetched_pixels {
                // A DDFSTOP-delayed final fetch keeps the last latched sample
                // visible for the last DIW position. Apply this per plane so
                // BPLCON1-delayed planes keep their own tap positions.
                if hold_final_fetch_sample
                    && self.fetched_pixels > 0
                    && fetch_x == self.fetched_pixels
                {
                    self.fetched_pixels - 1
                } else {
                    continue;
                }
            } else {
                fetch_x
            };
            active = true;
            let word = words[fetch_x / 16];
            let bit = 15 - (fetch_x & 0x0F);
            if word & (1 << bit) != 0 {
                idx |= 1 << plane;
            }
        }
        DeniseBitplaneSample {
            idx,
            nplanes,
            active,
        }
    }
}

#[derive(Clone, Copy)]
struct DeniseManualBitplaneShifter {
    planes: [u16; 8],
    word_bits: usize,
}

impl DeniseManualBitplaneShifter {
    fn new(planes: [u16; 8], word_bits: usize) -> Self {
        Self { planes, word_bits }
    }

    fn sample(&self, control: ControlState, native_idx: usize) -> Option<DeniseBitplaneSample> {
        let nplanes = control.nplanes().min(self.planes.len());
        let mut idx = 0u8;
        let mut word_active = false;
        for plane in 0..nplanes {
            let delay = control.scroll_for_plane(plane);
            if native_idx < delay {
                word_active = true;
                continue;
            }
            let source_bit = native_idx - delay;
            if source_bit >= self.word_bits {
                continue;
            }
            word_active = true;
            let bit = 15 - source_bit;
            if self.planes[plane] & (1 << bit) != 0 {
                idx |= 1 << plane;
            }
        }
        word_active.then_some(DeniseBitplaneSample {
            idx,
            nplanes,
            active: true,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DenisePlayfieldOutput {
    /// 24-bit 0x00RRGGBB. OCS/ECS resolution keeps its exact 12-bit maths
    /// and expands by nibble duplication at this boundary; the AGA path
    /// resolves natively in 24-bit.
    color: u32,
    color_latch: u16,
    pf_mask: u8,
}

#[cfg_attr(
    not(any(test, debug_assertions, feature = "display-plan-trace")),
    allow(dead_code)
)]
#[derive(Clone, Debug, PartialEq, Eq)]
enum DisplayLinePlanEvent {
    BitplaneDmaFetch {
        hpos: u32,
        word_idx: usize,
        plane: usize,
        word: u16,
    },
    LatchedBitplaneWord {
        hpos: u32,
        word_idx: usize,
        plane: usize,
        word: u16,
    },
    BpldatWrite {
        hpos: u32,
        x: i32,
        plane: usize,
        value: u16,
    },
    ControlChange {
        hpos: u32,
        x: usize,
        control: ControlState,
    },
    PaletteChange {
        hpos: u32,
        x: usize,
        palette: Box<Palette>,
    },
    SpriteSlot {
        hpos: u32,
        sprite: usize,
        hstart: i32,
        data: u16,
        datb: u16,
        attached: bool,
    },
}

#[cfg_attr(
    not(any(test, debug_assertions, feature = "display-plan-trace")),
    allow(dead_code)
)]
impl DisplayLinePlanEvent {
    fn hpos(&self) -> u32 {
        match self {
            Self::BitplaneDmaFetch { hpos, .. }
            | Self::LatchedBitplaneWord { hpos, .. }
            | Self::BpldatWrite { hpos, .. }
            | Self::ControlChange { hpos, .. }
            | Self::PaletteChange { hpos, .. }
            | Self::SpriteSlot { hpos, .. } => *hpos,
        }
    }

    fn beam_order(&self) -> u8 {
        match self {
            Self::SpriteSlot { .. } => 0,
            Self::ControlChange { .. } => 1,
            Self::PaletteChange { .. } => 2,
            Self::BpldatWrite { .. } => 3,
            Self::BitplaneDmaFetch { .. } => 4,
            Self::LatchedBitplaneWord { .. } => 5,
        }
    }
}

// In-progress display-plan trace machinery; not every field has a consumer
// yet.
#[allow(dead_code)]
struct DisplayLinePlan<'a> {
    line: usize,
    beam_y: u32,
    x_start: usize,
    x_stop: usize,
    nplanes: usize,
    dma_planes: usize,
    words_per_row: usize,
    fetch_plans: &'a [LineFetchPlan],
    row_words: &'a [Vec<u16>; 8],
    register_events: &'a [DisplayLinePlanEvent],
    captured_sprite_lines: &'a [CapturedSpriteLine],
    fallback_control: ControlState,
}

#[cfg_attr(
    not(any(test, debug_assertions, feature = "display-plan-trace")),
    allow(dead_code)
)]
impl<'a> DisplayLinePlan<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        line: usize,
        beam_y: u32,
        x_start: usize,
        x_stop: usize,
        nplanes: usize,
        dma_planes: usize,
        words_per_row: usize,
        fetch_plans: &'a [LineFetchPlan],
        row_words: &'a [Vec<u16>; 8],
        register_events: &'a [DisplayLinePlanEvent],
        captured_sprite_lines: &'a [CapturedSpriteLine],
        fallback_control: ControlState,
    ) -> Self {
        Self {
            line,
            beam_y,
            x_start,
            x_stop,
            nplanes,
            dma_planes,
            words_per_row,
            fetch_plans,
            row_words,
            register_events,
            captured_sprite_lines,
            fallback_control,
        }
    }

    fn collect_events(&self) -> Vec<DisplayLinePlanEvent> {
        let mut events = Vec::new();
        for (word_idx, fetch_plan) in self.fetch_plans.iter().enumerate().take(self.words_per_row) {
            let mut recorded_dma_planes = [false; 6];
            for (hpos, plane) in fetch_plan.iter() {
                if plane < self.nplanes
                    && plane < self.row_words.len()
                    && word_idx < self.row_words[plane].len()
                {
                    recorded_dma_planes[plane] = true;
                    events.push(DisplayLinePlanEvent::BitplaneDmaFetch {
                        hpos,
                        word_idx,
                        plane,
                        word: self.row_words[plane][word_idx],
                    });
                }
            }
            for plane in 0..self.dma_planes.min(self.nplanes).min(self.row_words.len()) {
                if !recorded_dma_planes[plane] && word_idx < self.row_words[plane].len() {
                    events.push(DisplayLinePlanEvent::BitplaneDmaFetch {
                        hpos: fetch_plan.word_fetch_hpos.unwrap_or_else(|| {
                            bitplane_fetch_hpos_for_plane(self.fallback_control, word_idx, plane)
                        }),
                        word_idx,
                        plane,
                        word: self.row_words[plane][word_idx],
                    });
                }
            }
            let latched_hpos = fetch_plan
                .latched_plane_sample_hpos()
                .unwrap_or_else(|| bitplane_fetch_hpos(self.fallback_control, word_idx));
            for plane in self.dma_planes..self.nplanes.min(self.row_words.len()) {
                if word_idx < self.row_words[plane].len() {
                    events.push(DisplayLinePlanEvent::LatchedBitplaneWord {
                        hpos: latched_hpos,
                        word_idx,
                        plane,
                        word: self.row_words[plane][word_idx],
                    });
                }
            }
        }
        events.extend_from_slice(self.register_events);
        for line in self.captured_sprite_lines {
            if line.beam_y != self.beam_y as i32 || line.sprite >= 8 {
                continue;
            }
            events.push(DisplayLinePlanEvent::SpriteSlot {
                hpos: SPRITE_DMA_PAIR_CAPTURE_HPOS[line.sprite / 2],
                sprite: line.sprite,
                hstart: line.hstart,
                data: line.data,
                datb: line.datb,
                attached: line.attached,
            });
        }
        events.sort_by_key(|event| (event.hpos(), event.beam_order()));
        events
    }
}

#[cfg_attr(
    not(any(test, debug_assertions, feature = "display-plan-trace")),
    allow(dead_code)
)]
struct DisplayFramePlan {
    register_events_by_line: Vec<Vec<DisplayLinePlanEvent>>,
    line_events: Vec<Vec<DisplayLinePlanEvent>>,
    recorded_lines: [bool; MAX_VISIBLE_LINES],
}

#[cfg_attr(
    not(any(test, debug_assertions, feature = "display-plan-trace")),
    allow(dead_code)
)]
impl DisplayFramePlan {
    fn new() -> Self {
        Self {
            register_events_by_line: vec![Vec::new(); MAX_VISIBLE_LINES],
            line_events: vec![Vec::new(); MAX_VISIBLE_LINES],
            recorded_lines: [false; MAX_VISIBLE_LINES],
        }
    }

    fn register_events_mut(&mut self) -> &mut [Vec<DisplayLinePlanEvent>] {
        &mut self.register_events_by_line
    }

    #[allow(clippy::too_many_arguments)]
    fn record_line(
        &mut self,
        line: usize,
        beam_y: u32,
        x_start: usize,
        x_stop: usize,
        nplanes: usize,
        dma_planes: usize,
        words_per_row: usize,
        fetch_plans: &[LineFetchPlan],
        row_words: &[Vec<u16>; 8],
        captured_sprite_lines: &[CapturedSpriteLine],
        fallback_control: ControlState,
    ) {
        if line >= self.line_events.len() {
            return;
        }
        let events = {
            let plan = DisplayLinePlan::new(
                line,
                beam_y,
                x_start,
                x_stop,
                nplanes,
                dma_planes,
                words_per_row,
                fetch_plans,
                row_words,
                &self.register_events_by_line[line],
                captured_sprite_lines,
                fallback_control,
            );
            plan.collect_events()
        };
        self.line_events[line] = events;
        self.recorded_lines[line] = true;
    }

    fn finish_register_and_sprite_only_lines(
        &mut self,
        captured_sprite_lines: &[CapturedSpriteLine],
        visible_line0: i32,
    ) {
        for line in 0..self.recorded_lines.len() {
            if self.recorded_lines[line] {
                continue;
            }
            self.line_events[line].extend_from_slice(&self.register_events_by_line[line]);
            let beam_y = visible_line0 + line as i32;
            for sprite_line in captured_sprite_lines {
                if sprite_line.beam_y != beam_y || sprite_line.sprite >= 8 {
                    continue;
                }
                self.line_events[line].push(DisplayLinePlanEvent::SpriteSlot {
                    hpos: SPRITE_DMA_PAIR_CAPTURE_HPOS[sprite_line.sprite / 2],
                    sprite: sprite_line.sprite,
                    hstart: sprite_line.hstart,
                    data: sprite_line.data,
                    datb: sprite_line.datb,
                    attached: sprite_line.attached,
                });
            }
            self.line_events[line].sort_by_key(|event| (event.hpos(), event.beam_order()));
        }
    }

    fn log_summary(&self) {
        let mut lines = 0usize;
        let mut dma_fetches = 0usize;
        let mut latched_words = 0usize;
        let mut bpldat_writes = 0usize;
        let mut control_changes = 0usize;
        let mut palette_changes = 0usize;
        let mut sprite_slots = 0usize;
        for events in &self.line_events {
            if !events.is_empty() {
                lines += 1;
            }
            for event in events {
                match event {
                    DisplayLinePlanEvent::BitplaneDmaFetch { .. } => dma_fetches += 1,
                    DisplayLinePlanEvent::LatchedBitplaneWord { .. } => latched_words += 1,
                    DisplayLinePlanEvent::BpldatWrite { .. } => bpldat_writes += 1,
                    DisplayLinePlanEvent::ControlChange { .. } => control_changes += 1,
                    DisplayLinePlanEvent::PaletteChange { .. } => palette_changes += 1,
                    DisplayLinePlanEvent::SpriteSlot { .. } => sprite_slots += 1,
                }
            }
        }
        log::info!(
            "display-plan lines={} dma_fetches={} latched_words={} bpldat_writes={} control_changes={} palette_changes={} sprite_slots={}",
            lines,
            dma_fetches,
            latched_words,
            bpldat_writes,
            control_changes,
            palette_changes,
            sprite_slots
        );
    }
}

/// Snapshot of all chipset register values relevant to rendering this
/// frame. Initialized from direct register writes (Denise/Agnus state)
/// and then optionally overridden by recorded beam events.
struct RenderState {
    agnus_revision: AgnusRevision,
    denise_revision: DeniseRevision,
    harddis: bool,
    dmacon: u16,
    bplcon0: u16,
    bplcon1: u16,
    bplcon2: u16,
    bplcon3: u16,
    bplcon4: u16,
    fmode: u16,
    clxcon: u16,
    clxcon2: u16,
    bplpt: [u32; 8],
    bpldat: [u16; 8],
    sprpt: [u32; 8],
    /// CPU/Copper write-shadow sprite registers: the replay's manual-sprite
    /// model is calibrated against these (sprite DMA fetches never land
    /// here). See the matching fields on `Denise`.
    sprpos: [u16; 8],
    sprctl: [u16; 8],
    sprdata: [u16; 8],
    sprdatb: [u16; 8],
    spr_armed: [bool; 8],
    /// Hardware-true sprite registers (CPU/Copper writes AND sprite DMA
    /// fetches, last writer wins). Seeds the armed-latch redisplay in
    /// frames with sprite DMA idle.
    spr_hw_pos: [u16; 8],
    spr_hw_ctl: [u16; 8],
    spr_hw_data: [u16; 8],
    spr_hw_datb: [u16; 8],
    spr_hw_armed: [bool; 8],
    bpl1mod: i16,
    bpl2mod: i16,
    palette: Palette,
    diwstrt: u16,
    diwstop: u16,
    diwhigh: DiwHigh,
    ddfstrt: u16,
    ddfstop: u16,
}

impl RenderState {
    fn from_snapshot(snapshot: RenderRegisterSnapshot) -> Self {
        Self {
            agnus_revision: snapshot.agnus_revision,
            denise_revision: snapshot.denise_revision,
            harddis: snapshot.beamcon0_lifts_ddf_stop,
            dmacon: snapshot.dmacon,
            bplcon0: snapshot.bplcon0,
            bplcon1: snapshot.bplcon1,
            bplcon2: snapshot.bplcon2,
            bplcon3: snapshot.bplcon3,
            bplcon4: snapshot.bplcon4,
            fmode: snapshot.fmode,
            clxcon: snapshot.clxcon,
            clxcon2: snapshot.clxcon2,
            bplpt: snapshot.bplpt,
            bpldat: snapshot.bpldat,
            sprpt: snapshot.sprpt,
            sprpos: snapshot.sprpos,
            sprctl: snapshot.sprctl,
            sprdata: snapshot.sprdata,
            sprdatb: snapshot.sprdatb,
            spr_armed: snapshot.spr_armed,
            spr_hw_pos: snapshot.spr_hw_pos,
            spr_hw_ctl: snapshot.spr_hw_ctl,
            spr_hw_data: snapshot.spr_hw_data,
            spr_hw_datb: snapshot.spr_hw_datb,
            spr_hw_armed: snapshot.spr_hw_armed,
            bpl1mod: snapshot.bpl1mod,
            bpl2mod: snapshot.bpl2mod,
            palette: snapshot.palette,
            diwstrt: snapshot.diwstrt,
            diwstop: snapshot.diwstop,
            diwhigh: snapshot.diwhigh,
            ddfstrt: snapshot.ddfstrt,
            ddfstop: snapshot.ddfstop,
        }
    }

    #[cfg(test)]
    fn display_window_y(&self) -> (usize, usize) {
        if display_window_unprogrammed(self.diwstrt, self.diwstop) {
            return (0, FB_HEIGHT);
        }
        let start = self.diw_v_start() as i32;
        let mut stop = self.diw_v_stop() as i32;
        if stop <= start {
            stop += 0x100;
        }
        let top = (start - PAL_VISIBLE_LINE0).max(0) as usize;
        let bottom = (stop - PAL_VISIBLE_LINE0).max(top as i32) as usize;
        (top.min(FB_HEIGHT), bottom.min(FB_HEIGHT))
    }

    #[cfg(test)]
    fn clipped_display_rows_before_frame(&self) -> usize {
        if display_window_unprogrammed(self.diwstrt, self.diwstop) {
            return 0;
        }
        (PAL_VISIBLE_LINE0 - self.diw_v_start() as i32).max(0) as usize
    }

    #[cfg(test)]
    fn display_window_x(&self) -> (usize, usize) {
        if display_window_unprogrammed(self.diwstrt, self.diwstop) {
            return (0, FB_WIDTH);
        }
        let start = self.diw_h_start() as i32;
        let mut stop = self.diw_h_stop() as i32;
        if stop <= start {
            stop += 0x100;
        }
        let left = ((start - diw_hstart_fb0()).max(0) as usize * 2).min(FB_WIDTH);
        let mut right = ((stop - diw_hstart_fb0()).max(0) as usize * 2).min(FB_WIDTH);
        if FB_WIDTH.saturating_sub(right) <= 2 {
            right = FB_WIDTH;
        }
        if right > left {
            (left, right)
        } else {
            (left, FB_WIDTH)
        }
    }

    #[cfg(test)]
    fn clipped_display_pixels_before_frame(&self) -> usize {
        if display_window_unprogrammed(self.diwstrt, self.diwstop) {
            return 0;
        }
        ((diw_hstart_fb0() - self.diw_h_start() as i32).max(0) as usize * 2).min(FB_WIDTH)
    }

    #[cfg(test)]
    fn diw_v_start(&self) -> u16 {
        self.diwhigh.v_start(self.diwstrt)
    }

    #[cfg(test)]
    fn diw_v_stop(&self) -> u16 {
        self.diwhigh.v_stop(self.diwstop)
    }

    #[cfg(test)]
    fn diw_h_start(&self) -> u16 {
        self.diwhigh.h_start(self.diwstrt)
    }

    #[cfg(test)]
    fn diw_h_stop(&self) -> u16 {
        self.diwhigh.h_stop(self.diwstop)
    }

    #[cfg(test)]
    fn words_per_row(&self, hires: bool, native_w: usize) -> usize {
        let mut control = ControlState::from_render_state(self);
        if hires {
            control.bplcon0 |= 0x8000;
        } else {
            control.bplcon0 &= !0x8000;
        }
        control.words_per_row(native_w)
    }

    #[cfg(test)]
    fn fetch_origin_native_offset(&self, hires: bool, pixel_repeat: usize) -> usize {
        self.fetch_origin_native_shift(hires, pixel_repeat).max(0) as usize
    }

    #[cfg(test)]
    fn fetch_start_native_x(&self, hires: bool, pixel_repeat: usize) -> usize {
        (-self.fetch_origin_native_shift(hires, pixel_repeat)).max(0) as usize
    }

    #[cfg(test)]
    fn fetch_origin_native_shift(&self, hires: bool, pixel_repeat: usize) -> i32 {
        let mut control = ControlState::from_render_state(self);
        if hires {
            control.bplcon0 |= 0x8000;
        } else {
            control.bplcon0 &= !0x8000;
        }
        control.fetch_origin_native_shift(self.diw_h_start(), pixel_repeat)
    }

    #[cfg(test)]
    fn native_x_offset(&self, hires: bool, pixel_repeat: usize) -> usize {
        self.fetch_origin_native_offset(hires, pixel_repeat)
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn apply_render_events(
    state: &mut RenderState,
    events: &[BeamRegisterWrite],
    base_palettes: &mut [Palette],
    palette_segments: &mut [Vec<PaletteSegment>],
    base_controls: &mut [ControlState],
    control_segments: &mut [Vec<ControlSegment>],
    manual_bpl_segments: &mut Vec<ManualBplSegment>,
) {
    apply_render_events_with_visible_line0(
        state,
        events,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        manual_bpl_segments,
        PAL_VISIBLE_LINE0,
    );
}

// Render-event path for builds without display-plan tracing; trace-capable
// builds call the _and_collect_display_plan_events variant directly.
#[cfg_attr(
    any(test, debug_assertions, feature = "display-plan-trace"),
    allow(dead_code)
)]
fn apply_render_events_with_visible_line0(
    state: &mut RenderState,
    events: &[BeamRegisterWrite],
    base_palettes: &mut [Palette],
    palette_segments: &mut [Vec<PaletteSegment>],
    base_controls: &mut [ControlState],
    control_segments: &mut [Vec<ControlSegment>],
    manual_bpl_segments: &mut Vec<ManualBplSegment>,
    visible_line0: i32,
) {
    apply_render_events_and_collect_display_plan_events_with_visible_line0(
        state,
        events,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        manual_bpl_segments,
        visible_line0,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(test), allow(dead_code))]
fn apply_render_events_and_collect_display_plan_events(
    state: &mut RenderState,
    events: &[BeamRegisterWrite],
    base_palettes: &mut [Palette],
    palette_segments: &mut [Vec<PaletteSegment>],
    base_controls: &mut [ControlState],
    control_segments: &mut [Vec<ControlSegment>],
    manual_bpl_segments: &mut Vec<ManualBplSegment>,
    display_line_events: Option<&mut [Vec<DisplayLinePlanEvent>]>,
) {
    apply_render_events_and_collect_display_plan_events_with_visible_line0(
        state,
        events,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        manual_bpl_segments,
        PAL_VISIBLE_LINE0,
        display_line_events,
    );
}

#[allow(clippy::too_many_arguments)]
fn apply_render_events_and_collect_display_plan_events_with_visible_line0(
    state: &mut RenderState,
    events: &[BeamRegisterWrite],
    base_palettes: &mut [Palette],
    palette_segments: &mut [Vec<PaletteSegment>],
    base_controls: &mut [ControlState],
    control_segments: &mut [Vec<ControlSegment>],
    manual_bpl_segments: &mut Vec<ManualBplSegment>,
    visible_line0: i32,
    mut display_line_events: Option<&mut [Vec<DisplayLinePlanEvent>]>,
) {
    let mut palette = state.palette;
    let mut control = ControlState::from_render_state(state);
    let mut next_base_line = 0usize;
    let mut next_control_line = 0usize;
    let cpu_palette_beam_timed = cpu_palette_writes_are_beam_timed(events, visible_line0);

    if !cpu_palette_beam_timed {
        // Lisa decodes each COLORxx write against the BPLCON3 latch standing
        // at that write: BANK (bits 15-13) selects the block of 32 colour-table
        // entries and LOCT (bit 9) the nibble half. A palette load that
        // switches banks between writes therefore has to be resolved write by
        // write, so carry BPLCON3 through the recorded (beam-ordered) events
        // rather than resolving the whole frame against its opening value --
        // otherwise every bank of a CPU-loaded 256-colour table collapses onto
        // the bank that happened to be selected when the frame began. The
        // register is a single latch, so a Copper write to it moves the
        // decode for the CPU's next colour write just as the CPU's own does.
        let mut bplcon3 = state.bplcon3;
        for event in events {
            let off = event.offset & 0x01FE;
            if off == 0x106 {
                bplcon3 = event.value;
            } else if matches!(event.source, BeamWriteSource::Cpu) && matches!(off, 0x180..=0x1BE) {
                let idx = ((off - 0x180) / 2) as usize;
                if idx < 32 {
                    let value = color_register_value(event.value);
                    let (entry, loct) = palette_entry_for_write(bplcon3, control.aga(), idx);
                    palette.write_entry(usize::from(entry), loct, value);
                    state.palette.write_entry(usize::from(entry), loct, value);
                }
            }
        }
    }

    for event in events {
        let off = event.offset & 0x01FE;
        if matches!(
            event.source,
            BeamWriteSource::Cpu | BeamWriteSource::CpuCopperIrq
        ) && matches!(off, 0x180..=0x1BE)
            && (event.vpos as i32) <= visible_line0
        {
            let idx = ((off - 0x180) / 2) as usize;
            if idx < 32 {
                let value = color_register_value(event.value);
                let (entry, loct) = palette_entry_for_write(state.bplcon3, control.aga(), idx);
                palette.write_entry(usize::from(entry), loct, value);
                state.palette.write_entry(usize::from(entry), loct, value);
                // An earlier event of the same (or an earlier) beam line
                // may already have seeded row 0's base palette; this write
                // still precedes row 0's first pixel, so patch it in.
                for base in &mut base_palettes[..next_base_line] {
                    base.write_entry(usize::from(entry), loct, value);
                }
            }
            continue;
        }

        let color_wraps_to_previous_line = matches!(off, 0x180..=0x1BE)
            && color_write_wraps_to_previous_output_line(event.hpos)
            && (event.vpos as i32) > visible_line0;
        let (line, mut beam_x) = if color_wraps_to_previous_line {
            let line = (event.vpos as i32 - visible_line0 - 1) as usize;
            (
                line.min(base_palettes.len().saturating_sub(1)),
                color_write_wrapped_framebuffer_x(event.hpos, control.aga()),
            )
        } else {
            beam_to_framebuffer_pos_with_visible_line0(
                event.vpos,
                event.hpos,
                visible_line0,
                base_palettes.len(),
            )
        };
        // An event from a line above the visible area happened before the
        // first framebuffer line started: it contributes to line 0's start
        // state, not a mid-line change at its horizontal position (which
        // would, e.g., split the first display line of a screen whose
        // copper list programs the display on the line before the window
        // opens, as the boot ROM does).
        let before_visible_lines = (event.vpos as i32) < visible_line0;
        if before_visible_lines {
            beam_x = 0;
        }
        fill_base_palettes(base_palettes, &mut next_base_line, line, palette);
        fill_base_controls(base_controls, &mut next_control_line, line, control);

        if matches!(event.source, BeamWriteSource::Cpu)
            && matches!(off, 0x180..=0x1BE)
            && !cpu_palette_beam_timed
        {
            continue;
        }

        if let 0x180..=0x1BE = off {
            let idx = ((off - 0x180) / 2) as usize;
            let (entry, loct) = palette_entry_for_write(control.bplcon3, control.aga(), idx);
            if idx < 32 {
                palette.write_entry(usize::from(entry), loct, color_register_value(event.value));
            }
            let x = if color_wraps_to_previous_line {
                beam_x
            } else if before_visible_lines {
                0
            } else {
                color_write_framebuffer_x(event.hpos, control.aga())
            };
            if palette_row_diag().is_some_and(|spec| spec.contains(event.vpos)) {
                log::info!(
                    "palrow v={} h={} x={} line={} source={} color{:02} entry={} loct={} value={:#06X} bplcon3={:#06X}",
                    event.vpos,
                    event.hpos,
                    x,
                    line,
                    beam_write_source_label(event.source),
                    idx,
                    entry,
                    loct,
                    color_register_value(event.value),
                    control.bplcon3,
                );
            }
            push_palette_segment(
                palette_segments,
                line,
                x,
                entry,
                loct,
                color_register_value(event.value),
            );
            // A colour write in the horizontal-blank tail attributes to the
            // previous output row, behind an event of the same beam line
            // that already seeded the next row's base palette (line
            // attribution is not monotonic across write kinds). Patch the
            // written entry into that base so the change still reaches the
            // row it precedes.
            if color_wraps_to_previous_line && next_base_line > line + 1 {
                if let Some(base) = base_palettes.get_mut(line + 1) {
                    base.write_entry(usize::from(entry), loct, color_register_value(event.value));
                }
            }
            if let Some(events_by_line) = display_line_events.as_deref_mut() {
                if line < events_by_line.len() {
                    events_by_line[line].push(DisplayLinePlanEvent::PaletteChange {
                        hpos: event.hpos,
                        x,
                        palette: Box::new(palette),
                    });
                }
            }
        }

        let previous_control = control;
        apply_move(state, off, event.value);
        if matches!(
            off,
            0x08E
                | 0x090
                | 0x092
                | 0x094
                | 0x096
                | 0x098
                | 0x100
                | 0x102
                | 0x104
                | 0x106
                | 0x108
                | 0x10A
                | 0x10C
                | 0x10E
                | 0x1E4
                | 0x1FC
        ) {
            let next_control = ControlState::from_render_state(state);
            if off == 0x10C && previous_control.aga() && !before_visible_lines {
                // Lisa applies BPLCON4's sprite palette-base byte earlier
                // than its bitplane XOR byte. Keep BPLAM on the normal
                // control timeline while letting sprite colour lookup see the
                // new ESPRM/OSPRM byte in its earlier sprite-palette domain.
                let sprite_x = sprite_palette_control_framebuffer_x(event.hpos);
                if sprite_x < beam_x {
                    let mut sprite_control = previous_control;
                    sprite_control.bplcon4 =
                        (previous_control.bplcon4 & 0xFF00) | (next_control.bplcon4 & 0x00FF);
                    push_control_segment(
                        control_segments,
                        line,
                        sprite_x,
                        base_controls[line],
                        sprite_control,
                    );
                }
            }
            if off == 0x106
                && !before_visible_lines
                && (previous_control.bplcon3 ^ next_control.bplcon3) & BPLCON3_BRDRBLNK != 0
            {
                // BRDRBLNK switches Denise's border output between COLOR00
                // and black at the colour-output stage, where a COLORxx
                // write lands, not on the later generic register timeline:
                // a BPLCON3 MOVE that replaces one COLOR00 move of a Copper
                // ruler blanks from exactly the stripe it replaces (vAmigaTS
                // Denise/Registers/BPLCON3/brdrblnk2, A500+ and A1200
                // photos). Lisa's one-hires-pixel colour delay does not
                // apply: it is a property of the palette path. A control
                // write a few colour clocks earlier has its own segment on
                // the register timeline, to the right of this one; it keeps
                // its position and takes the new blanking bit.
                let blank_x = color_write_framebuffer_x(event.hpos, false);
                if blank_x < beam_x {
                    set_border_blank_from_x(
                        control_segments,
                        line,
                        blank_x,
                        base_controls[line],
                        next_control.bplcon3 & BPLCON3_BRDRBLNK != 0,
                    );
                }
            }
            control = next_control;
            if before_visible_lines {
                // A write above the first rendered line is folded into row
                // 0's base control rather than recorded as a segment at x 0:
                // the horizontal-window scan (and the row-0 fill above,
                // which seeded the base with the pre-write state) must see
                // it in force from the line's first comparator tick, not
                // from the framebuffer's left edge.
                if let Some(base) = base_controls.first_mut() {
                    *base = control;
                }
            } else {
                push_control_segment(control_segments, line, beam_x, base_controls[line], control);
            }
            if matches!(off, 0x102 | 0x108 | 0x10A) {
                if let Some(events_by_line) = display_line_events.as_deref_mut() {
                    if line < events_by_line.len() {
                        events_by_line[line].push(DisplayLinePlanEvent::ControlChange {
                            hpos: event.hpos,
                            x: beam_x,
                            control,
                        });
                    }
                }
            }
        }
        if let 0x110..=0x11A = off {
            if let Some(events_by_line) = display_line_events.as_deref_mut() {
                if line < events_by_line.len() {
                    events_by_line[line].push(DisplayLinePlanEvent::BpldatWrite {
                        hpos: event.hpos,
                        x: if before_visible_lines {
                            0
                        } else {
                            manual_bpl_serializer_load_x(event.hpos, &control)
                        },
                        plane: ((off - 0x110) / 2) as usize,
                        value: event.value,
                    });
                }
            }
        }
        let visible_line = event.vpos as i32 - visible_line0;
        if off == 0x110 && (0..base_palettes.len() as i32).contains(&visible_line) {
            manual_bpl_segments.push(ManualBplSegment {
                line,
                hpos: event.hpos,
                x: manual_bpl_serializer_load_x(event.hpos, &control),
                planes: state.bpldat,
                palette,
            });
        }
    }

    fill_base_palettes(
        base_palettes,
        &mut next_base_line,
        base_palettes.len().saturating_sub(1),
        palette,
    );
    fill_base_controls(
        base_controls,
        &mut next_control_line,
        base_controls.len().saturating_sub(1),
        control,
    );
}

fn cpu_palette_writes_are_beam_timed(events: &[BeamRegisterWrite], visible_line0: i32) -> bool {
    events.iter().any(|event| {
        matches!(event.source, BeamWriteSource::Cpu)
            && matches!(event.offset & 0x01FE, 0x180..=0x1BE)
            && (event.vpos as i32) > visible_line0
    })
}

#[cfg_attr(not(test), allow(dead_code))]
fn beam_to_framebuffer_pos(vpos: u32, hpos: u32) -> (usize, usize) {
    beam_to_framebuffer_pos_with_visible_line0(vpos, hpos, PAL_VISIBLE_LINE0, FB_HEIGHT)
}

fn beam_to_framebuffer_pos_with_visible_line0(
    vpos: u32,
    hpos: u32,
    visible_line0: i32,
    rows: usize,
) -> (usize, usize) {
    let line = (vpos as i32 - visible_line0).max(0) as usize;
    let x = beam_to_framebuffer_x_unclamped(hpos).clamp(0, FB_WIDTH as i32) as usize;
    (line.min(rows.saturating_sub(1)), x)
}

fn beam_to_framebuffer_x_unclamped(hpos: u32) -> i32 {
    (hpos as i32 - copper_wait_hpos_fb0()) * 4
}

/// Framebuffer x where a manual BPLxDAT write's 16-pixel batch starts: the
/// serialiser's next word-grid load slot at or after the write's bus landing
/// (see [`MANUAL_BPL_LOAD_LOOKBACK_FB`] for the model and its calibration).
/// The slot cadence follows the resolution in force at the write.
fn manual_bpl_serializer_load_x(hpos: u32, control: &ControlState) -> i32 {
    let landing_x = hpos as i32 * 4 - diw_hstart_fb0() * 2 - MANUAL_BPL_LOAD_LOOKBACK_FB;
    let word_px: i32 = if control.shres() {
        8
    } else if control.hires() {
        16
    } else {
        32
    };
    let anchor = MANUAL_BPL_LOAD_GRID_ANCHOR_FB % word_px;
    landing_x + (anchor - landing_x).rem_euclid(word_px)
}

fn color_write_framebuffer_x(hpos: u32, aga: bool) -> usize {
    let x = (hpos as i32 - color_write_hpos_fb0()) * 4 + i32::from(aga);
    x.clamp(0, FB_WIDTH as i32) as usize
}

fn color_write_wraps_to_previous_output_line(hpos: u32) -> bool {
    hpos < DENISE_HBLANK_START_HPOS
}

fn color_write_wrapped_framebuffer_x(hpos: u32, aga: bool) -> usize {
    let x =
        (hpos as i32 + COLORCLOCKS_PER_LINE as i32 - color_write_hpos_fb0()) * 4 + i32::from(aga);
    x.clamp(0, FB_WIDTH as i32) as usize
}

fn sprite_palette_control_framebuffer_x(hpos: u32) -> usize {
    ((hpos as i32 - sprite_palette_control_hpos_fb0()) * 4).clamp(0, FB_WIDTH as i32) as usize
}

fn fill_base_palettes(
    base_palettes: &mut [Palette],
    next_line: &mut usize,
    end_inclusive: usize,
    palette: Palette,
) {
    let end = end_inclusive.saturating_add(1).min(base_palettes.len());
    if end <= *next_line {
        return;
    }
    for dst in &mut base_palettes[*next_line..end] {
        *dst = palette;
    }
    *next_line = end;
}

fn push_palette_segment(
    palette_segments: &mut [Vec<PaletteSegment>],
    line: usize,
    x: usize,
    entry: u8,
    loct: bool,
    value: u16,
) {
    if line >= palette_segments.len() {
        return;
    }
    let x = x.min(FB_WIDTH);
    // A rewrite of the same entry at the same x collapses to the last value;
    // writes to other entries at the same x are kept as separate diffs.
    if let Some(last) = palette_segments[line].last_mut() {
        if last.x == x && last.entry == entry && last.loct == loct {
            last.value = value;
            return;
        }
    }
    palette_segments[line].push(PaletteSegment {
        x,
        entry,
        loct,
        value,
    });
}

fn fill_base_controls(
    base_controls: &mut [ControlState],
    next_line: &mut usize,
    end_inclusive: usize,
    control: ControlState,
) {
    let end = end_inclusive.saturating_add(1).min(base_controls.len());
    if end <= *next_line {
        return;
    }
    for dst in &mut base_controls[*next_line..end] {
        *dst = control;
    }
    *next_line = end;
}

fn push_control_segment(
    control_segments: &mut [Vec<ControlSegment>],
    line: usize,
    x: usize,
    base_control: ControlState,
    control: ControlState,
) {
    if line >= control_segments.len() {
        return;
    }
    let x = x.min(FB_WIDTH);
    if let Some(last) = control_segments[line].last_mut() {
        if last.control == control {
            return;
        }
        if last.x == x {
            last.control = control;
            return;
        }
    } else if base_control == control {
        return;
    }
    control_segments[line].push(ControlSegment { x, control });
}

/// Switch BRDRBLNK from framebuffer column `x` to the end of the line,
/// leaving every other control bit where the segments already recorded put
/// it. BRDRBLNK acts at the colour-output stage, ahead of the generic
/// register timeline, so `x` can lie left of segments an earlier write on
/// the line has recorded: those keep their columns and carry the new bit.
fn set_border_blank_from_x(
    control_segments: &mut [Vec<ControlSegment>],
    line: usize,
    x: usize,
    base_control: ControlState,
    blank: bool,
) {
    let Some(segments) = control_segments.get_mut(line) else {
        return;
    };
    let x = x.min(FB_WIDTH);
    let with_blank = |mut control: ControlState| {
        control.bplcon3 =
            (control.bplcon3 & !BPLCON3_BRDRBLNK) | if blank { BPLCON3_BRDRBLNK } else { 0 };
        control
    };
    // Segments are recorded in ascending column order.
    let at = segments.partition_point(|segment| segment.x < x);
    for segment in &mut segments[at..] {
        segment.control = with_blank(segment.control);
    }
    if segments.get(at).is_some_and(|segment| segment.x == x) {
        return;
    }
    let in_force = at
        .checked_sub(1)
        .map_or(base_control, |before| segments[before].control);
    if with_blank(in_force) != in_force {
        segments.insert(
            at,
            ControlSegment {
                x,
                control: with_blank(in_force),
            },
        );
    }
}

fn bitplane_scroll_effect_x(segment_x: usize, visible_x_stop: usize) -> usize {
    if segment_x >= visible_x_stop {
        segment_x
    } else {
        segment_x.saturating_sub(BITPLANE_CONTROL_PIPELINE_FB)
    }
}

/// Framebuffer x at which a control segment's BPLCON0 HAM select reaches
/// Denise's colour-selection stage (see [`DENISE_HAM_SELECT_PIPELINE_FB`]).
///
/// Segment positions saturate at the right edge of the framebuffer, so a write
/// recorded past the display window keeps the register-domain position: pulling
/// a saturated position back would drag an off-screen write into the last
/// columns of the visible line.
fn denise_ham_select_effect_x(segment_x: usize, visible_x_stop: usize) -> usize {
    if segment_x >= visible_x_stop {
        segment_x
    } else {
        segment_x.saturating_sub(DENISE_HAM_SELECT_PIPELINE_FB)
    }
}

fn line_control_at_x(
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    line: usize,
    x: usize,
) -> ControlState {
    let mut control = base_controls[line];
    for seg in &control_segments[line] {
        if seg.x <= x {
            control = seg.control;
        }
    }
    control
}

/// Rewrite a row's DDFSTRT/DDFSTOP so the register-derived fetch geometry
/// matches the captured sequencer run (origin colour clock + word count).
/// FMODE=0 only. A run origin below the hardware start window ($18) is kept
/// as-is: a DDFSTRT comparator match below $18 starts the run at its raw
/// position when the sequencer's SHW latch survived from the previous line,
/// and the fetched picture sits linearly left of the standard grid
/// (hardware-verified by the vAmigaTS Agnus/DDF oldhwstop3/4 A500 photos).
fn apply_captured_fetch_geometry(control: &mut ControlState, origin: u16, words: usize) {
    if control.fetch_quantum() != 1 || words == 0 {
        return;
    }
    let words_per_unit = (8 / control.fetch_cck_per_word() as usize).max(1);
    let units = words.div_ceil(words_per_unit);
    let synth_stop = origin + ((units.saturating_sub(1)) as u16) * 8;
    // Capture is positive evidence of a run even at CCK 0. Keep that fact
    // separate from the register value so fetch plans and content bounds
    // do not mistake it for an unprogrammed window.
    control.captured_ddf_window = origin == 0;
    if control.ddfstrt == origin && control.ddfstop == synth_stop {
        return;
    }
    let native_w = native_frame_width_for_control(*control);
    let current_start = effective_ddf_start_hpos(
        control.agnus_revision,
        control.hires() || control.shres(),
        control.ddfstrt,
    );
    let current_words = if control.has_valid_ddf_window() {
        control.words_per_row(native_w)
    } else {
        0
    };
    if current_start == origin && current_words == words {
        return;
    }
    control.ddfstrt = origin;
    control.ddfstop = synth_stop;
}

fn line_words_per_row(base_control: ControlState, control_segments: &[ControlSegment]) -> usize {
    let base_native_w = native_frame_width_for_control(base_control);
    let mut words = if base_control.has_valid_ddf_window() {
        base_control.words_per_row(base_native_w)
    } else {
        0
    };
    for segment in control_segments {
        let segment_native_w = native_frame_width_for_control(segment.control);
        if segment.control.has_valid_ddf_window() {
            words = words.max(segment.control.words_per_row(segment_native_w));
        }
    }
    words.max(1)
}

fn line_has_valid_ddf_window(
    base_control: ControlState,
    control_segments: &[ControlSegment],
) -> bool {
    base_control.has_valid_ddf_window()
        || control_segments
            .iter()
            .any(|segment| segment.control.has_valid_ddf_window())
}

#[allow(clippy::too_many_arguments)]
fn merge_display_window_anchor(
    anchor: &mut Option<usize>,
    control: ControlState,
    line: usize,
    visible_line0: i32,
    captured_open: bool,
    run_start: usize,
    run_stop: usize,
) {
    if run_start >= run_stop
        || !(captured_open || control.display_window_contains_line(line, visible_line0))
    {
        return;
    }
    let (window_x_start, _) = control.display_window_x();
    if window_x_start >= run_start && window_x_start <= run_stop {
        // The horizontal DIW start comparator fired while this control was
        // active, so it establishes the shifter origin: the playfield
        // painter's fetch-alignment math pairs plan.x_start with the
        // control's DIWSTRT-derived offsets.
        *anchor = Some(anchor.map_or(window_x_start, |a| a.min(window_x_start)));
    }
}

/// One row's playfield paint span, from [`line_display_window_bounds`].
struct LineDisplayWindowBounds {
    x_start: usize,
    x_stop: usize,
    /// Framebuffer pixels of fetched data restored left of the DIWSTRT
    /// anchor on a carried-open row: the horizontal DIW flip-flop was
    /// already open when the DIWSTRT comparator matched (carried in from
    /// the previous line, or held by a DIWSTOP the beam counter never
    /// reaches), so the match is a no-op and the window does not hide the
    /// data fetched left of the anchor. The painter converts this to
    /// native samples with each control run's own resolution and subtracts
    /// it from `native_x_offset`, so the picture keeps its fetch-derived
    /// beam position across the extended span whatever the run's mode.
    carried_open_ext_fb: usize,
}

fn line_display_window_bounds(
    base_control: ControlState,
    control_segments: &[ControlSegment],
    line: usize,
    visible_line0: i32,
    captured_open: bool,
    h_row: &HWindowRow,
) -> Option<LineDisplayWindowBounds> {
    // Horizontal reach from the comparator flip-flop model: a window that
    // never closes reaches the framebuffer edge; one that opened on an
    // earlier line starts at 0. Interior closed gaps are handled by the
    // per-pixel window gate and the closed-interval border mask.
    let (env_start, env_stop) = h_row.span();
    if env_start >= env_stop {
        return None;
    }
    // Vertical window: a row whose DMA capture recorded a fetch is open
    // whatever the level test says of its register values -- the capture is
    // the Agnus flop's own history, and a mid-frame rewrite to
    // DIWSTRT.V == DIWSTOP.V leaves an already-open flop open until the
    // shared comparator line, which the level test cannot see. Rows
    // without a capture fall back to the level test: open if any control
    // active on the line has it open.
    let vertical_open = captured_open
        || std::iter::once(&base_control)
            .chain(control_segments.iter().map(|seg| &seg.control))
            .any(|control| control.display_window_contains_line(line, visible_line0));
    if !vertical_open {
        return None;
    }
    // The paint start is the shifter-origin anchor of the control whose
    // DIWSTRT comparator fired, not the flip-flop's first open pixel: a
    // mid-line DIWSTRT rewrite moves where the window opens without moving
    // the fetched picture.
    let mut anchor = None;
    let mut control = base_control;
    let mut run_start = 0usize;
    for segment in control_segments {
        let run_stop = segment.x.min(FB_WIDTH);
        merge_display_window_anchor(
            &mut anchor,
            control,
            line,
            visible_line0,
            captured_open,
            run_start,
            run_stop,
        );
        control = segment.control;
        run_start = run_stop;
    }
    merge_display_window_anchor(
        &mut anchor,
        control,
        line,
        visible_line0,
        captured_open,
        run_start,
        FB_WIDTH,
    );
    let x_start_base = match (h_row.comparator_anchor, anchor) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => base_control.display_window_x().0,
    };
    // A row whose flip-flop carried in open from the previous line (its
    // first open run starts at the framebuffer edge) is not gated on the
    // left by the DIWSTRT anchor: on hardware, setting an already-set
    // flip-flop does nothing, so the playfield shows from its
    // fetch-derived origin. Chambers of Shaolin's Grandslam intro relies
    // on the never-closing form (DIWSTRT $C0 with DIWSTOP $1D8, which the
    // beam counter never reaches, leaves the flip-flop open permanently
    // and the standard DDF $38 picture shows in full left of the $C0
    // anchor); a reachable HSTOP left of HSTART produces the
    // close-then-reopen form, where the carried-in run still reveals the
    // data left of the reopen anchor. Extend the paint start over the
    // data the anchor would otherwise hide -- the flip-flop's open runs
    // still gate per-pixel visibility -- and record the extension in
    // framebuffer pixels so the painter can rescale it per control run.
    let entered_open = h_row
        .open_runs
        .first()
        .is_some_and(|&(start, _)| start == 0);
    let (x_start, carried_open_ext_fb) = match anchor {
        Some(b) if entered_open => {
            let mut control = base_control;
            for segment in control_segments {
                if segment.x <= b {
                    control = segment.control;
                }
            }
            let pixel_repeat = control.framebuffer_pixel_repeat();
            let hidden_native = control.native_x_offset(control.diw_h_start(), pixel_repeat);
            let hidden_fb =
                hidden_native * pixel_repeat / control.native_samples_per_framebuffer_pixel();
            let data_x = b.saturating_sub(hidden_fb);
            if data_x < x_start_base {
                let x_start = data_x.max(env_start);
                (x_start, b - x_start)
            } else {
                (x_start_base, 0)
            }
        }
        _ => (x_start_base, 0),
    };
    (x_start < env_stop).then_some(LineDisplayWindowBounds {
        x_start,
        x_stop: env_stop,
        carried_open_ext_fb,
    })
}

fn line_max_display_planes(
    base_control: ControlState,
    control_segments: &[ControlSegment],
) -> usize {
    control_segments
        .iter()
        .map(|segment| segment.control.nplanes())
        .fold(base_control.nplanes(), usize::max)
}

fn line_max_dma_planes(base_control: ControlState, control_segments: &[ControlSegment]) -> usize {
    control_segments
        .iter()
        .map(|segment| segment.control.dma_planes())
        .fold(base_control.dma_planes(), usize::max)
}

fn any_control_matching(
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    mut predicate: impl FnMut(ControlState) -> bool,
) -> bool {
    base_controls.iter().copied().any(&mut predicate)
        || control_segments
            .iter()
            .flat_map(|segments| segments.iter())
            .any(|segment| predicate(segment.control))
}

fn advance_bitplane_ptrs_for_rows(
    ptrs: &mut [u32; 8],
    rows: usize,
    nplanes: usize,
    words_per_row: usize,
    control: &ControlState,
    first_vpos: i32,
    addr_mask: u32,
) {
    let row_data_bytes = (words_per_row * 2) as i64;
    for row in 0..rows {
        let vpos = first_vpos + row as i32;
        for (p, ptr) in ptrs.iter_mut().enumerate().take(nplanes.min(8)) {
            let delta = row_data_bytes + control.modulo_for_plane(p, vpos) as i64;
            *ptr = ((*ptr as i64).wrapping_add(delta) as u32) & addr_mask;
        }
    }
}

fn replay_bitplane_pointer_events_through_beam(
    events: &[BeamRegisterWrite],
    next_event: &mut usize,
    vpos: u32,
    hpos: u32,
    ptrs: &mut [u32; 8],
) {
    while let Some(event) = events.get(*next_event) {
        if !beam_event_at_or_before_beam(event, vpos, hpos) {
            break;
        }
        apply_bitplane_pointer_write(ptrs, event.offset & 0x01FE, event.value);
        *next_event += 1;
    }
}

fn replay_bitplane_data_events_through_beam(
    events: &[BeamRegisterWrite],
    next_event: &mut usize,
    vpos: u32,
    hpos: u32,
    bpldat: &mut [u16; 8],
) {
    while let Some(event) = events.get(*next_event) {
        if !beam_event_at_or_before_beam(event, vpos, hpos) {
            break;
        }
        apply_bitplane_data_write(bpldat, event.offset & 0x01FE, event.value);
        *next_event += 1;
    }
}

fn beam_event_at_or_before_beam(event: &BeamRegisterWrite, vpos: u32, hpos: u32) -> bool {
    event.vpos < vpos || (event.vpos == vpos && event.hpos <= hpos)
}

fn bitplane_fetch_hpos(control: ControlState, word_idx: usize) -> u32 {
    bitplane_fetch_hpos_for_plane(control, word_idx, 0)
}

fn bitplane_fetch_framebuffer_x(hpos: u32) -> usize {
    ((hpos as i32 * 2 - diw_hstart_fb0()) * 2).clamp(0, FB_WIDTH as i32) as usize
}

fn apply_bitplane_pointer_write(ptrs: &mut [u32; 8], off: u16, val: u16) {
    if !(0x0E0..=0x0FF).contains(&off) {
        return;
    }
    let idx = ((off - 0x0E0) / 4) as usize;
    if idx >= ptrs.len() {
        return;
    }
    if off & 2 == 0 {
        let cur = ptrs[idx];
        ptrs[idx] = (cur & 0x0000_FFFF) | ((val as u32 & 0x001F) << 16);
    } else {
        let cur = ptrs[idx];
        ptrs[idx] = (cur & 0x00FF_0000) | (val as u32 & 0xFFFE);
    }
}

fn apply_bitplane_data_write(bpldat: &mut [u16; 8], off: u16, val: u16) {
    if !(0x110..=0x11E).contains(&off) {
        return;
    }
    let idx = ((off - 0x110) / 2) as usize;
    if idx < bpldat.len() {
        bpldat[idx] = val;
    }
}

fn seed_manual_bpl_segments_from_latches(
    segments: &mut [ManualBplSegment],
    frame_start_bpldat: [u16; 8],
    render_events: &[BeamRegisterWrite],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    captured_bitplane_rows: &[Option<CapturedBitplaneRow>],
    visible_line0: i32,
) {
    if segments.is_empty() {
        return;
    }

    let mut segment_indices_by_beam: HashMap<(usize, u32), Vec<usize>> = HashMap::new();
    for (idx, segment) in segments.iter().enumerate() {
        segment_indices_by_beam
            .entry((segment.line, segment.hpos))
            .or_default()
            .push(idx);
    }
    for indices in segment_indices_by_beam.values_mut() {
        indices.reverse();
    }

    let rows = base_controls.len().min(control_segments.len());
    let mut bpldat = frame_start_bpldat;
    let mut event_idx = 0usize;

    for line in 0..rows {
        let beam_y_i = visible_line0 + line as i32;
        if beam_y_i < 0 {
            continue;
        }
        let beam_y = beam_y_i as u32;
        while let Some(event) = render_events.get(event_idx) {
            if event.vpos >= beam_y {
                break;
            }
            apply_bitplane_data_write(&mut bpldat, event.offset & 0x01FE, event.value);
            event_idx += 1;
        }

        let row_control_segments = &control_segments[line];
        let words_per_row = line_words_per_row(base_controls[line], row_control_segments);
        let dma_planes = line_max_dma_planes(base_controls[line], row_control_segments);
        let mut fetches = Vec::new();
        if dma_planes != 0 && line_has_valid_ddf_window(base_controls[line], row_control_segments) {
            if let Some(captured) = captured_bitplane_rows.get(line).and_then(Option::as_ref) {
                let fetch_plans = line_fetch_plans_for_line(
                    base_controls[line],
                    row_control_segments,
                    words_per_row,
                    dma_planes,
                );
                for (word_idx, plan) in fetch_plans
                    .iter()
                    .enumerate()
                    .take(words_per_row.min(captured.words_per_row))
                {
                    for (hpos, plane) in plan.iter() {
                        if plane < dma_planes.min(8)
                            && plane < captured.nplanes
                            && word_idx < captured.planes[plane].len()
                        {
                            fetches.push((hpos, plane, word_idx));
                        }
                    }
                }
                fetches.sort_unstable();
            }
        }

        let mut fetch_idx = 0usize;
        loop {
            let next_event_hpos = render_events
                .get(event_idx)
                .and_then(|event| (event.vpos == beam_y).then_some(event.hpos));
            let next_fetch = fetches.get(fetch_idx).copied();
            match (next_event_hpos, next_fetch) {
                (Some(event_hpos), Some((fetch_hpos, plane, word_idx)))
                    if fetch_hpos < event_hpos =>
                {
                    bpldat[plane] = captured_bitplane_rows[line]
                        .as_ref()
                        .and_then(|row| row.planes[plane].get(word_idx).copied())
                        .unwrap_or(0);
                    fetch_idx += 1;
                }
                (Some(_), _) => {
                    let event = render_events[event_idx];
                    let off = event.offset & 0x01FE;
                    apply_bitplane_data_write(&mut bpldat, off, event.value);
                    if off == 0x110 {
                        if let Some(indices) = segment_indices_by_beam.get_mut(&(line, event.hpos))
                        {
                            if let Some(segment_idx) = indices.pop() {
                                segments[segment_idx].planes = bpldat;
                            }
                        }
                    }
                    event_idx += 1;
                }
                (None, Some((_fetch_hpos, plane, word_idx))) => {
                    bpldat[plane] = captured_bitplane_rows[line]
                        .as_ref()
                        .and_then(|row| row.planes[plane].get(word_idx).copied())
                        .unwrap_or(0);
                    fetch_idx += 1;
                }
                (None, None) => break,
            }
        }
    }
}

// A fallback-rendered PAL frame can read roughly 36,000 bitplane words. Keep
// enough exact dependencies for wide AGA fetches too, while bounding a
// malformed display's retained previous-frame state to about 2 MiB.
const RENDER_REUSE_MAX_RAM_READS: usize = 131_072;

#[derive(Clone, Copy)]
pub(crate) struct ChipRamReadDependency {
    addr: u32,
    vpos: u32,
    hpos: u32,
    value: u16,
}

struct TimedChipRam<'a> {
    ram: Cow<'a, [u8]>,
    writes: &'a [BeamChipRamWrite],
    next_write: usize,
    track_read_dependencies: bool,
    read_dependencies: Vec<ChipRamReadDependency>,
    read_dependencies_overflowed: bool,
}

impl<'a> TimedChipRam<'a> {
    fn new(ram: &'a [u8], writes: &'a [BeamChipRamWrite], track_read_dependencies: bool) -> Self {
        Self {
            ram: Cow::Borrowed(ram),
            writes,
            next_write: 0,
            track_read_dependencies,
            read_dependencies: Vec::new(),
            read_dependencies_overflowed: false,
        }
    }

    fn len(&self) -> usize {
        self.ram.len()
    }

    fn replay_through(&mut self, vpos: u32, hpos: u32) {
        while let Some(write) = self.writes.get(self.next_write) {
            if write.vpos > vpos || (write.vpos == vpos && write.hpos > hpos) {
                break;
            }
            let ram = self.ram.to_mut();
            let offset = write.offset as usize;
            for (idx, byte) in write.bytes().iter().copied().enumerate() {
                if let Some(dst) = ram.get_mut(offset + idx) {
                    *dst = byte;
                }
            }
            self.next_write += 1;
        }
    }

    fn read_word_wrapping(&mut self, addr: u32, vpos: u32, hpos: u32) -> u16 {
        self.replay_through(vpos, hpos);
        let value = read_chip_word_wrapping(&self.ram, addr);
        if self.track_read_dependencies && self.read_dependencies.len() < RENDER_REUSE_MAX_RAM_READS
        {
            self.read_dependencies.push(ChipRamReadDependency {
                addr,
                vpos,
                hpos,
                value,
            });
        } else if self.track_read_dependencies {
            self.read_dependencies_overflowed = true;
        }
        value
    }

    fn into_read_dependencies(self) -> Option<Vec<ChipRamReadDependency>> {
        (self.track_read_dependencies && !self.read_dependencies_overflowed)
            .then_some(self.read_dependencies)
    }
}

/// A DIWSTRT, DIWSTOP or DIWHIGH write. Writing DIWSTRT/DIWSTOP re-arms the
/// OCS-implicit high bits: an ECS DIWHIGH value only applies until the next
/// DIWSTRT/DIWSTOP write (the Agnus side clears its diwhigh_written flag
/// here for the same reason). Without this, a stale DIWHIGH (e.g. $00FF,
/// pushing V-start off-screen) keeps the display window empty even after
/// the window is reprogrammed.
fn apply_diw_write(
    diwstrt: &mut u16,
    diwstop: &mut u16,
    diwhigh: &mut DiwHigh,
    off: u16,
    val: u16,
) {
    match off {
        0x08E => {
            *diwstrt = val;
            *diwhigh = DiwHigh::ocs_implicit();
        }
        0x090 => {
            *diwstop = val;
            *diwhigh = DiwHigh::ocs_implicit();
        }
        0x1E4 => *diwhigh = DiwHigh::ecs_explicit(val),
        _ => {}
    }
}

fn apply_move(state: &mut RenderState, off: u16, val: u16) {
    match off {
        0x100 => state.bplcon0 = val,
        0x102 => state.bplcon1 = val,
        0x104 => state.bplcon2 = val,
        0x106 => state.bplcon3 = val,
        0x10C => state.bplcon4 = val,
        0x1FC => state.fmode = val & 0xC00F,
        0x108 => state.bpl1mod = (val & 0xFFFE) as i16,
        0x10A => state.bpl2mod = (val & 0xFFFE) as i16,
        0x098 => {
            state.clxcon = val;
            // AGA: a CLXCON write resets CLXCON2.
            state.clxcon2 = 0;
        }
        0x10E => state.clxcon2 = val & 0x0FFF,
        0x08E | 0x090 | 0x1E4 => apply_diw_write(
            &mut state.diwstrt,
            &mut state.diwstop,
            &mut state.diwhigh,
            off,
            val,
        ),
        0x092 => state.ddfstrt = val,
        0x094 => state.ddfstop = val,
        0x096 => {
            let bits = val & 0x07FF;
            if val & 0x8000 != 0 {
                state.dmacon |= bits;
            } else {
                state.dmacon &= !bits;
            }
        }
        0x110..=0x11E => {
            let idx = ((off - 0x110) / 2) as usize;
            if idx < 8 {
                state.bpldat[idx] = val;
            }
        }
        0x120..=0x13F => {
            let idx = ((off - 0x120) / 4) as usize;
            if idx < 8 {
                if off & 2 == 0 {
                    let cur = state.sprpt[idx];
                    state.sprpt[idx] = (cur & 0x0000_FFFF) | ((val as u32 & 0x001F) << 16);
                } else {
                    let cur = state.sprpt[idx];
                    state.sprpt[idx] = (cur & 0x00FF_0000) | (val as u32 & 0xFFFE);
                }
            }
        }
        0x140..=0x17F => {
            let idx = ((off - 0x140) / 8) as usize;
            let reg = (off - 0x140) & 0x0006;
            if idx < 8 {
                match reg {
                    0x0 => {
                        state.sprpos[idx] = val;
                        state.spr_hw_pos[idx] = val;
                    }
                    0x2 => {
                        state.sprctl[idx] = val;
                        state.spr_armed[idx] = false;
                        state.spr_hw_ctl[idx] = val;
                        state.spr_hw_armed[idx] = false;
                    }
                    0x4 => {
                        state.sprdata[idx] = val;
                        state.spr_armed[idx] = true;
                        state.spr_hw_data[idx] = val;
                        state.spr_hw_armed[idx] = true;
                    }
                    0x6 => {
                        state.sprdatb[idx] = val;
                        state.spr_hw_datb[idx] = val;
                    }
                    _ => {}
                }
            }
        }
        0x0E0..=0x0FF => {
            let idx = ((off - 0x0E0) / 4) as usize;
            if idx < 8 {
                if off & 2 == 0 {
                    let cur = state.bplpt[idx];
                    state.bplpt[idx] = (cur & 0x0000_FFFF) | ((val as u32 & 0x001F) << 16);
                } else {
                    let cur = state.bplpt[idx];
                    state.bplpt[idx] = (cur & 0x00FF_0000) | (val as u32 & 0xFFFE);
                }
            }
        }
        0x180..=0x1BE => {
            let idx = ((off - 0x180) / 2) as usize;
            if idx < 32 {
                let aga = matches!(state.agnus_revision, AgnusRevision::AgaAlice);
                let (entry, loct) = palette_entry_for_write(state.bplcon3, aga, idx);
                state
                    .palette
                    .write_entry(usize::from(entry), loct, color_register_value(val));
            }
        }
        _ => {}
    }
}

fn projected_primary_bitplane_pointer(mut ptr: u32, events: &[BeamRegisterWrite]) -> u32 {
    for event in events {
        match event.offset & 0x01FE {
            0x0E0 => {
                ptr = (ptr & 0x0000_FFFF) | ((event.value as u32 & 0x001F) << 16);
            }
            0x0E2 => {
                ptr = (ptr & 0x00FF_0000) | (event.value as u32 & 0xFFFE);
            }
            _ => {}
        }
    }
    ptr
}

fn primary_bitplane_buffer_carries_forward(
    completed_bpl0: u32,
    completed_events: &[BeamRegisterWrite],
    current_bpl0: u32,
    current_events: &[BeamRegisterWrite],
) -> bool {
    let completed = projected_primary_bitplane_pointer(completed_bpl0, completed_events);
    let current = projected_primary_bitplane_pointer(current_bpl0, current_events);
    completed != 0 && completed == current
}

fn is_cpu_copper_irq_palette_event(event: &BeamRegisterWrite) -> bool {
    matches!(event.offset & 0x01FE, 0x180..=0x1BE)
        && matches!(event.source, BeamWriteSource::CpuCopperIrq)
}

fn has_non_irq_beam_palette_events(events: &[BeamRegisterWrite], visible_line0: i32) -> bool {
    events.iter().any(|event| {
        if !matches!(event.offset & 0x01FE, 0x180..=0x1BE) {
            return false;
        }
        match event.source {
            BeamWriteSource::Copper => true,
            BeamWriteSource::Cpu => (event.vpos as i32) > visible_line0,
            BeamWriteSource::CpuCopperIrq => false,
        }
    })
}

#[cfg_attr(not(test), allow(dead_code))]
fn should_replay_bottom_palette_events(
    frame_events: &[BeamRegisterWrite],
    frame_cpu_copper_palette_events: &[BeamRegisterWrite],
    bottom_palette_replay_events: &[BeamRegisterWrite],
    beam_bottom_palette_valid: bool,
) -> bool {
    should_replay_bottom_palette_events_with_visible_line0(
        frame_events,
        frame_cpu_copper_palette_events,
        bottom_palette_replay_events,
        beam_bottom_palette_valid,
        PAL_VISIBLE_LINE0,
    )
}

fn should_replay_bottom_palette_events_with_visible_line0(
    frame_events: &[BeamRegisterWrite],
    frame_cpu_copper_palette_events: &[BeamRegisterWrite],
    bottom_palette_replay_events: &[BeamRegisterWrite],
    beam_bottom_palette_valid: bool,
    visible_line0: i32,
) -> bool {
    if bottom_palette_replay_events.is_empty() || !beam_bottom_palette_valid {
        return false;
    }
    if palette_event_sequences_equivalent(
        bottom_palette_replay_events,
        frame_cpu_copper_palette_events,
    ) {
        return true;
    }
    frame_cpu_copper_palette_events.is_empty()
        && !has_non_irq_beam_palette_events(frame_events, visible_line0)
}

/// Decide whether the copper-interrupt-positioned bottom-palette replay events
/// must be injected into this frame's render events.
///
/// They are needed only in the carry-forward case: the bottom palette was
/// established by a copper interrupt in an earlier frame, and this frame carries
/// no raw CpuCopperIrq palette writes of its own to position from. When the
/// frame does contain those raw writes (the same-frame case), they already carry
/// beam-accurate positions from the cycle-stepped CPU. Injecting the replay
/// events as well would apply each write a second time at the copper interrupt's
/// trigger beam position, which precedes the 68000 interrupt latency before the
/// handler's MOVE executes. That double-application recolors the scanline on
/// which the copper raised the interrupt, one line ahead of where the palette
/// truly changes.
fn should_inject_bottom_palette_replay_events_with_visible_line0(
    frame_events: &[BeamRegisterWrite],
    frame_cpu_copper_palette_events: &[BeamRegisterWrite],
    bottom_palette_replay_events: &[BeamRegisterWrite],
    beam_bottom_palette_valid: bool,
    visible_line0: i32,
) -> bool {
    frame_cpu_copper_palette_events.is_empty()
        && should_replay_bottom_palette_events_with_visible_line0(
            frame_events,
            frame_cpu_copper_palette_events,
            bottom_palette_replay_events,
            beam_bottom_palette_valid,
            visible_line0,
        )
}

#[cfg(test)]
fn should_inject_bottom_palette_replay_events(
    frame_events: &[BeamRegisterWrite],
    frame_cpu_copper_palette_events: &[BeamRegisterWrite],
    bottom_palette_replay_events: &[BeamRegisterWrite],
    beam_bottom_palette_valid: bool,
) -> bool {
    should_inject_bottom_palette_replay_events_with_visible_line0(
        frame_events,
        frame_cpu_copper_palette_events,
        bottom_palette_replay_events,
        beam_bottom_palette_valid,
        PAL_VISIBLE_LINE0,
    )
}

fn append_bottom_palette_replay_events(
    out: &mut Vec<BeamRegisterWrite>,
    events: &[BeamRegisterWrite],
    bottom_palette: Palette,
) {
    for event in events {
        let off = event.offset & 0x01FE;
        let idx = ((off - 0x180) / 2) as usize;
        if idx < bottom_palette.len() {
            let mut replay = *event;
            replay.value = bottom_palette[idx];
            out.push(replay);
        }
    }
}

fn palette_event_sequences_equivalent(a: &[BeamRegisterWrite], b: &[BeamRegisterWrite]) -> bool {
    !a.is_empty()
        && a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            (a.offset & 0x01FE) == (b.offset & 0x01FE)
                && color_register_value(a.value) == color_register_value(b.value)
        })
}

/// Everything `render_from_input` needs to paint a completed frame, owned so
/// it can outlive the `Bus` borrow (and, with the render-thread pipeline, be
/// moved to a worker). It is a snapshot of the just-finished frame: the bus
/// already double-buffers chip RAM and the beam-event/capture logs at the
/// end-of-frame swap, so rendering is a pure function of this bundle.
pub struct RenderInput {
    geometry: FrameGeometry,
    /// Glass window for programmable scans
    /// ([`crate::bus::Bus::frame_presentation_h_window`]).
    presentation_h_window: Option<(i32, u32)>,
    /// Vertical counterpart
    /// ([`crate::bus::Bus::frame_presentation_v_window`]).
    presentation_v_window: Option<(i32, u32)>,
    visible_start_vpos: u32,
    palette_split: (Palette, Palette, bool),
    render_base: RenderRegisterSnapshot,
    frame_render_events: Vec<BeamRegisterWrite>,
    current_render_base: RenderRegisterSnapshot,
    current_render_events: Vec<BeamRegisterWrite>,
    bottom_palette_events: Vec<BeamRegisterWrite>,
    top_palette_end: Palette,
    chip_ram: std::sync::Arc<Vec<u8>>,
    chip_ram_writes: Vec<BeamChipRamWrite>,
    captured_bitplane_rows: std::sync::Arc<Vec<Option<CapturedBitplaneRow>>>,
    captured_sprite_lines: Vec<CapturedSpriteLine>,
    held_sprites: [Option<HeldSpriteLine>; 8],
    sprite_display_enable_x_by_y: Vec<Option<usize>>,
    sprite_dma_observed: bool,
    // Agnus-derived blanking windows, sampled once per frame from the live
    // latches (the helpers below take these instead of borrowing the Bus).
    frame_lines: u32,
    programmable_vertical_blank: Option<(u32, u32)>,
    programmable_horizontal_blank: Option<(u32, u32)>,
    // Scalars only the COPPERLINE_DBG_* side-channels read.
    emulated_seconds: f64,
    emulated_frames: u64,
    /// Debugger layer-isolation masks (bit n = plane n / sprite n drawn),
    /// snapshotted with the frame so the render stays a pure function of
    /// its input. Applied to colour resolution only, never collisions.
    debug_plane_mask: u8,
    debug_sprite_mask: u8,
    /// Horizontal canvas origin shift in colour clocks (see
    /// `ACTIVE_CANVAS_ORIGIN_CCK`); 0 for the display.
    canvas_origin_cck: i32,
    /// CD32 FMV signal behind Denise/Lisa's genlock-transparent pixels.
    #[cfg(feature = "cd32-fmv")]
    fmv: Option<crate::cd32_fmv::FmvPresentation>,
}

/// Exact, compact ownership of every frame-snapshot field that can affect
/// [`render_from_input`].
///
/// The frame capture owns large `Arc` buffers that must be released after the
/// worker finishes. Keeping an old `RenderInput` alive just to compare the
/// next frame would pin those buffers and force another chip-RAM-sized
/// allocation every frame, so this key deep-copies only the captured display
/// data. Emulated time/frame counters are deliberately absent: they feed
/// diagnostics, not pixels, and repeated-frame reuse is disabled while any
/// per-frame render diagnostic is active.
#[doc(hidden)]
struct RenderContentPrefix {
    geometry: FrameGeometry,
    presentation_h_window: Option<(i32, u32)>,
    presentation_v_window: Option<(i32, u32)>,
    visible_start_vpos: u32,
    palette_split: (Palette, Palette, bool),
    render_base: RenderRegisterSnapshot,
    frame_render_events: Vec<BeamRegisterWrite>,
    current_render_base: RenderRegisterSnapshot,
    current_render_events: Vec<BeamRegisterWrite>,
    bottom_palette_events: Vec<BeamRegisterWrite>,
    top_palette_end: Palette,
    chip_ram_len: usize,
    sprite_dma_observed: bool,
    frame_lines: u32,
    programmable_vertical_blank: Option<(u32, u32)>,
    programmable_horizontal_blank: Option<(u32, u32)>,
    debug_plane_mask: u8,
    debug_sprite_mask: u8,
    canvas_origin_cck: i32,
    #[cfg(feature = "cd32-fmv")]
    fmv: Option<crate::cd32_fmv::FmvPresentation>,
}

impl RenderContentPrefix {
    fn from_input(input: &RenderInput) -> Self {
        Self {
            geometry: input.geometry,
            presentation_h_window: input.presentation_h_window,
            presentation_v_window: input.presentation_v_window,
            visible_start_vpos: input.visible_start_vpos,
            palette_split: input.palette_split,
            render_base: input.render_base,
            frame_render_events: input.frame_render_events.clone(),
            current_render_base: input.current_render_base,
            current_render_events: input.current_render_events.clone(),
            bottom_palette_events: input.bottom_palette_events.clone(),
            top_palette_end: input.top_palette_end,
            chip_ram_len: input.chip_ram.len(),
            sprite_dma_observed: input.sprite_dma_observed,
            frame_lines: input.frame_lines,
            programmable_vertical_blank: input.programmable_vertical_blank,
            programmable_horizontal_blank: input.programmable_horizontal_blank,
            debug_plane_mask: input.debug_plane_mask,
            debug_sprite_mask: input.debug_sprite_mask,
            canvas_origin_cck: input.canvas_origin_cck,
            #[cfg(feature = "cd32-fmv")]
            fmv: input.fmv.clone(),
        }
    }

    fn first_mismatch(&self, input: &RenderInput) -> Option<&'static str> {
        macro_rules! different {
            ($field:ident) => {
                if self.$field != input.$field {
                    return Some(stringify!($field));
                }
            };
        }
        different!(geometry);
        different!(presentation_h_window);
        different!(presentation_v_window);
        different!(visible_start_vpos);
        different!(palette_split);
        different!(render_base);
        different!(frame_render_events);
        different!(current_render_base);
        different!(current_render_events);
        different!(bottom_palette_events);
        different!(top_palette_end);
        if self.chip_ram_len != input.chip_ram.len() {
            return Some("chip_ram_len");
        }
        different!(sprite_dma_observed);
        different!(frame_lines);
        different!(programmable_vertical_blank);
        different!(programmable_horizontal_blank);
        different!(debug_plane_mask);
        different!(debug_sprite_mask);
        different!(canvas_origin_cck);
        #[cfg(feature = "cd32-fmv")]
        different!(fmv);
        None
    }
}

#[doc(hidden)]
pub struct RenderContentKey {
    captured_bitplane_rows: Vec<Option<CapturedBitplaneRow>>,
    captured_sprite_lines: Vec<CapturedSpriteLine>,
    held_sprites: [Option<HeldSpriteLine>; 8],
    sprite_display_enable_x_by_y: Vec<Option<usize>>,
    chip_ram_reads: Vec<ChipRamReadDependency>,
}

impl RenderContentKey {
    fn from_input(input: &RenderInput, chip_ram_reads: Vec<ChipRamReadDependency>) -> Self {
        Self {
            captured_bitplane_rows: input.captured_bitplane_rows.as_ref().clone(),
            captured_sprite_lines: input.captured_sprite_lines.clone(),
            held_sprites: input.held_sprites,
            sprite_display_enable_x_by_y: input.sprite_display_enable_x_by_y.clone(),
            chip_ram_reads,
        }
    }

    fn first_mismatch(&self, input: &RenderInput) -> Option<&'static str> {
        macro_rules! different {
            ($field:ident) => {
                if self.$field != input.$field {
                    return Some(stringify!($field));
                }
            };
        }
        if self.captured_bitplane_rows.as_slice() != input.captured_bitplane_rows.as_slice() {
            return Some("captured_bitplane_rows");
        }
        different!(captured_sprite_lines);
        different!(held_sprites);
        different!(sprite_display_enable_x_by_y);
        let mut ram = TimedChipRam::new(input.chip_ram.as_slice(), &input.chip_ram_writes, false);
        for dependency in &self.chip_ram_reads {
            if ram.read_word_wrapping(dependency.addr, dependency.vpos, dependency.hpos)
                != dependency.value
            {
                return Some("chip_ram_read");
            }
        }
        None
    }
}

/// Previous-frame detector for exact render reuse. Live chip-RAM fetches are
/// retained as timed address/value dependencies and replayed against the next
/// snapshot. Interlaced output carries field history, phosphor is handled by
/// the presentation caller, and diagnostics can be time-dependent, so those
/// cases never enter this cache.
#[derive(Default)]
#[doc(hidden)]
pub struct RepeatedFrameDetector {
    key: Option<RenderContentKey>,
    previous_prefix: Option<RenderContentPrefix>,
    clxdat: u16,
}

impl RepeatedFrameDetector {
    fn eligible(input: &RenderInput) -> bool {
        input.render_base.bplcon0 & 0x0004 == 0 && !per_frame_render_diagnostics_active()
    }

    pub fn can_reuse(&self, input: &RenderInput) -> bool {
        if !Self::eligible(input) {
            return false;
        }
        let Some(key) = self.key.as_ref() else {
            return false;
        };
        self.previous_prefix
            .as_ref()
            .is_some_and(|prefix| prefix.first_mismatch(input).is_none())
            && key.first_mismatch(input).is_none()
    }

    pub fn should_track_read_dependencies(&self, input: &RenderInput) -> bool {
        Self::eligible(input)
            && self
                .previous_prefix
                .as_ref()
                .is_some_and(|prefix| prefix.first_mismatch(input).is_none())
    }

    pub fn note_rendered(&mut self, input: &RenderInput, result: &mut RenderResult) {
        self.clxdat = result.clxdat;
        let eligible = Self::eligible(input);
        let prefix_repeated = self.should_track_read_dependencies(input);
        let prefix = eligible.then(|| RenderContentPrefix::from_input(input));
        self.key = if prefix_repeated {
            result
                .chip_ram_reads
                .take()
                .map(|reads| RenderContentKey::from_input(input, reads))
        } else {
            None
        };
        self.previous_prefix = prefix;
    }

    pub fn reused_clxdat(&self) -> u16 {
        self.clxdat
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.previous_prefix = None;
        self.clxdat = 0;
    }
}

fn per_frame_render_diagnostics_active() -> bool {
    static ACTIVE: OnceLock<bool> = OnceLock::new();
    *ACTIVE.get_or_init(|| {
        [
            "COPPERLINE_DBG_FRAMESTATE",
            "COPPERLINE_DBG_EXPORT_PLANES",
            "COPPERLINE_TRACE_DISPLAY_PLAN",
            "COPPERLINE_DIAG_PALETTE_ROW",
            "COPPERLINE_DIAG_MANUAL_SPRITES",
            "COPPERLINE_DIAG_SPRITE_PIXELS",
            "COPPERLINE_DIAG_HAM_PIXELS",
            "COPPERLINE_DIAG_MANUAL_BPL_PIXELS",
            "COPPERLINE_DIAG_FRAME_PIXELS",
        ]
        .iter()
        .any(|name| crate::envcfg::var_os(name).is_some())
    })
}

impl RenderInput {
    /// Snapshot the just-finished frame from the bus into an owned bundle.
    pub fn from_bus(bus: &Bus) -> Self {
        Self {
            geometry: bus.frame_geometry(),
            presentation_h_window: bus.frame_presentation_h_window(),
            presentation_v_window: bus.frame_presentation_v_window(),
            visible_start_vpos: bus.frame_visible_start_vpos(),
            palette_split: bus.frame_palette_split(),
            render_base: bus.frame_render_base(),
            frame_render_events: bus.frame_render_events().to_vec(),
            current_render_base: bus.current_render_base(),
            current_render_events: bus.current_render_events().to_vec(),
            bottom_palette_events: bus.frame_bottom_palette_events().to_vec(),
            top_palette_end: bus.frame_top_palette_end(),
            chip_ram: bus.frame_chip_ram_shared(),
            chip_ram_writes: bus.frame_chip_ram_writes().to_vec(),
            captured_bitplane_rows: bus.frame_captured_bitplane_rows_shared(),
            captured_sprite_lines: bus.frame_captured_sprite_lines().to_vec(),
            held_sprites: bus.frame_held_sprites(),
            sprite_display_enable_x_by_y: bus.frame_sprite_display_enable_x_by_y().to_vec(),
            sprite_dma_observed: bus.frame_sprite_dma_observed(),
            frame_lines: bus.frame_lines(),
            programmable_vertical_blank: bus.agnus.programmable_vertical_blank(),
            programmable_horizontal_blank: bus.display_horizontal_blank(),
            emulated_seconds: bus.emulated_seconds(),
            emulated_frames: bus.emulated_frames(),
            debug_plane_mask: bus.ui_layer_masks().planes,
            debug_sprite_mask: bus.ui_layer_masks().sprites,
            canvas_origin_cck: 0,
            #[cfg(feature = "cd32-fmv")]
            fmv: bus.fmv_presentation(),
        }
    }

    /// Snapshot the frame the beam is in now (see
    /// [`Bus::in_progress_render_parts`]). Rows above the beam render exactly
    /// as the completed frame later will; rows at or below it are partial.
    ///
    /// With `first_vpos`, the snapshot starts at that beam line instead of
    /// the frame's first captured line: row 0 is `first_vpos`, and the
    /// register writes above it fold into row 0's start state the way
    /// lines above a frame's visible start always do. A render of one line
    /// then costs one row, not a frame.
    ///
    /// With `first_vpos`, the render starts at that line and stops there:
    /// writes from later lines are left out, so a line the beam has passed
    /// shows what it showed then. When the line is not the capture's first,
    /// the render starts one line earlier (a lead row, for the caller to
    /// drop): the painter folds every write on its first row into that
    /// row's starting palette, so the lead row keeps the requested line's
    /// own writes at their beam positions, as on any other row.
    pub(crate) fn from_bus_in_progress(bus: &Bus, first_vpos: Option<u32>) -> Self {
        let parts = bus.in_progress_render_parts();
        let start = first_vpos.map(|v| {
            if v > parts.visible_start_vpos {
                v - 1
            } else {
                v
            }
        });
        let skip = start
            .map(|v| v.saturating_sub(parts.visible_start_vpos) as usize)
            .unwrap_or(0)
            .min(parts.geometry.visible_lines);
        let frame_render_events = match first_vpos {
            Some(last) => parts
                .render_events
                .iter()
                .filter(|e| e.vpos <= last)
                .copied()
                .collect(),
            None => parts.render_events.to_vec(),
        };
        let mut geometry = parts.geometry;
        geometry.visible_start_vpos += skip as u32;
        geometry.visible_lines -= skip;
        Self {
            geometry,
            presentation_h_window: parts.presentation_h_window,
            presentation_v_window: parts.presentation_v_window,
            visible_start_vpos: parts.visible_start_vpos + skip as u32,
            palette_split: parts.palette_split,
            render_base: parts.render_base,
            frame_render_events,
            // Nothing of the following frame exists yet.
            current_render_base: parts.render_base,
            current_render_events: Vec::new(),
            bottom_palette_events: parts.bottom_palette_events.to_vec(),
            top_palette_end: parts.top_palette_end,
            chip_ram: std::sync::Arc::new(parts.chip_ram.to_vec()),
            chip_ram_writes: parts.chip_ram_writes.to_vec(),
            captured_bitplane_rows: std::sync::Arc::new(
                parts.captured_bitplane_rows[skip.min(parts.captured_bitplane_rows.len())..]
                    .to_vec(),
            ),
            captured_sprite_lines: parts.captured_sprite_lines.to_vec(),
            held_sprites: parts.held_sprites,
            sprite_display_enable_x_by_y: parts.sprite_display_enable_x_by_y
                [skip.min(parts.sprite_display_enable_x_by_y.len())..]
                .to_vec(),
            sprite_dma_observed: parts.sprite_dma_observed,
            frame_lines: parts.frame_lines,
            programmable_vertical_blank: bus.agnus.programmable_vertical_blank(),
            programmable_horizontal_blank: bus.display_horizontal_blank(),
            emulated_seconds: bus.emulated_seconds(),
            emulated_frames: bus.emulated_frames(),
            // A peripheral sees the real picture, never debugger masking.
            debug_plane_mask: 0xFF,
            debug_sprite_mask: 0xFF,
            canvas_origin_cck: 0,
            #[cfg(feature = "cd32-fmv")]
            fmv: None,
        }
    }

    /// Move the canvas origin: framebuffer column 0 then sits `cck` colour
    /// clocks later on the line than the display's (negative: earlier).
    pub(crate) fn set_canvas_origin_cck(&mut self, cck: i32) {
        self.canvas_origin_cck = cck;
    }

    /// Let go of the frame's shared buffers (the chip-RAM snapshot and
    /// the captured bitplane rows) once the bundle has been rendered, so
    /// the capture side can take the allocations back at the next frame
    /// wrap instead of starting afresh. The bundle is not renderable until
    /// refilled.
    pub fn release_shared_buffers(&mut self) {
        self.chip_ram = std::sync::Arc::new(Vec::new());
        self.captured_bitplane_rows = std::sync::Arc::new(Vec::new());
    }

    /// Re-snapshot the just-finished frame into this bundle, reusing the
    /// vector allocations left over from a previous frame (the chip-RAM
    /// copy alone is up to 2 MiB per frame). Field-for-field this must
    /// mirror [`RenderInput::from_bus`].
    pub fn refill_from_bus(&mut self, bus: &Bus) {
        fn copy_into<T: Clone>(dst: &mut Vec<T>, src: &[T]) {
            dst.clear();
            dst.extend_from_slice(src);
        }
        self.geometry = bus.frame_geometry();
        self.presentation_h_window = bus.frame_presentation_h_window();
        self.presentation_v_window = bus.frame_presentation_v_window();
        self.visible_start_vpos = bus.frame_visible_start_vpos();
        self.palette_split = bus.frame_palette_split();
        self.render_base = bus.frame_render_base();
        copy_into(&mut self.frame_render_events, bus.frame_render_events());
        self.current_render_base = bus.current_render_base();
        copy_into(&mut self.current_render_events, bus.current_render_events());
        copy_into(
            &mut self.bottom_palette_events,
            bus.frame_bottom_palette_events(),
        );
        self.top_palette_end = bus.frame_top_palette_end();
        self.chip_ram = bus.frame_chip_ram_shared();
        copy_into(&mut self.chip_ram_writes, bus.frame_chip_ram_writes());
        self.captured_bitplane_rows = bus.frame_captured_bitplane_rows_shared();
        copy_into(
            &mut self.captured_sprite_lines,
            bus.frame_captured_sprite_lines(),
        );
        self.held_sprites = bus.frame_held_sprites();
        copy_into(
            &mut self.sprite_display_enable_x_by_y,
            bus.frame_sprite_display_enable_x_by_y(),
        );
        self.sprite_dma_observed = bus.frame_sprite_dma_observed();
        self.frame_lines = bus.frame_lines();
        self.programmable_vertical_blank = bus.agnus.programmable_vertical_blank();
        self.programmable_horizontal_blank = bus.display_horizontal_blank();
        self.emulated_seconds = bus.emulated_seconds();
        self.emulated_frames = bus.emulated_frames();
        self.debug_plane_mask = bus.ui_layer_masks().planes;
        self.debug_sprite_mask = bus.ui_layer_masks().sprites;
        self.canvas_origin_cck = 0;
        #[cfg(feature = "cd32-fmv")]
        {
            self.fmv = bus.fmv_presentation();
        }
    }

    /// [`Self::refill_from_bus`] for a snapshot retained past the next frame
    /// wrap: the chip-RAM and captured-row snapshots are copied into this
    /// bundle's own buffers (reused from its previous refill) instead of
    /// sharing the capture side's, which reclaims those buffers at the wrap
    /// only while nothing else holds them.
    pub(crate) fn refill_detached_from_bus(&mut self, bus: &Bus) {
        let mut chip_ram = std::mem::take(&mut self.chip_ram);
        let mut rows = std::mem::take(&mut self.captured_bitplane_rows);
        self.refill_from_bus(bus);
        let owned_ram = std::sync::Arc::make_mut(&mut chip_ram);
        owned_ram.clear();
        owned_ram.extend_from_slice(&self.chip_ram);
        self.chip_ram = chip_ram;
        std::sync::Arc::make_mut(&mut rows).clone_from(&self.captured_bitplane_rows);
        self.captured_bitplane_rows = rows;
        // Taken at the wrap, the bus's in-progress events are the whole next
        // frame; a render of this field when it was current saw none of them.
        self.current_render_events.clear();
    }

    /// Show every bitplane and sprite, whatever the debugger's layer
    /// toggles say: those hide layers on the host's display, and a
    /// video-slot card sees Denise's output, not the display.
    pub(crate) fn show_all_layers(&mut self) {
        self.debug_plane_mask = 0xFF;
        self.debug_sprite_mask = 0xFF;
    }

    /// The layer-isolation masks, `(planes, sprites)`.
    #[cfg(test)]
    pub(crate) fn debug_masks(&self) -> (u8, u8) {
        (self.debug_plane_mask, self.debug_sprite_mask)
    }

    /// Override the layer-isolation masks on an existing snapshot (tests
    /// exercise masking without touching the process-global knobs).
    #[cfg(test)]
    pub(crate) fn with_debug_masks(mut self, plane_mask: u8, sprite_mask: u8) -> Self {
        self.debug_plane_mask = plane_mask;
        self.debug_sprite_mask = sprite_mask;
        self
    }

    pub fn geometry(&self) -> FrameGeometry {
        self.geometry
    }

    pub fn presentation_h_window(&self) -> Option<(i32, u32)> {
        self.presentation_h_window
    }

    pub fn presentation_v_window(&self) -> Option<(i32, u32)> {
        self.presentation_v_window
    }

    pub fn visible_start_vpos(&self) -> u32 {
        self.visible_start_vpos
    }

    pub fn render_base(&self) -> RenderRegisterSnapshot {
        self.render_base
    }

    pub fn emulated_frames(&self) -> u64 {
        self.emulated_frames
    }

    /// Output canvas supersample factor for this frame (see
    /// [`canvas_scale_for`]): callers size the render buffer as
    /// `FB_WIDTH * canvas_scale()` pixels per row.
    pub fn canvas_scale(&self) -> usize {
        canvas_scale_for(
            self.geometry.programmable,
            self.render_base.bplcon0,
            &self.frame_render_events,
        )
    }

    /// Finest programmed playfield/sprite pitch for an unfiltered capture.
    pub(crate) fn native_canvas_scale(&self) -> usize {
        // Only Lisa has the SPRES field and emits 35 ns sprite samples
        // (sprite_pixel_repeat_subpixels).
        let sprite_shres = self.render_base.agnus_revision == AgnusRevision::AgaAlice
            && (self.render_base.bplcon3 & BPLCON3_SPRES_MASK == BPLCON3_SPRES_SHRES
                || self.frame_render_events.iter().any(|event| {
                    event.offset & 0x01FE == 0x106
                        && event.value & BPLCON3_SPRES_MASK == BPLCON3_SPRES_SHRES
                }));
        if canvas_scale_for(true, self.render_base.bplcon0, &self.frame_render_events) == 2
            || sprite_shres
        {
            2
        } else {
            1
        }
    }

    pub(crate) fn native_horizontal_repeat(&self) -> usize {
        let hires = self.render_base.bplcon0 & 0x8000 != 0
            || matches!(
                self.render_base.bplcon3 & BPLCON3_SPRES_MASK,
                BPLCON3_SPRES_HIRES | BPLCON3_SPRES_SHRES
            )
            || self
                .frame_render_events
                .iter()
                .any(|event| match event.offset & 0x01FE {
                    0x100 => event.value & 0x8000 != 0,
                    0x106 => matches!(
                        event.value & BPLCON3_SPRES_MASK,
                        BPLCON3_SPRES_HIRES | BPLCON3_SPRES_SHRES
                    ),
                    _ => false,
                });
        if self.native_canvas_scale() == 2 || hires {
            1
        } else {
            2
        }
    }

    /// Drop large shared frame snapshots once a render has completed while
    /// keeping this bundle's reusable event/sprite allocations. Releasing the
    /// RAM reference before the next beam-frame wrap lets the capture side
    /// reclaim its Vec instead of allocating another chip-RAM-sized buffer.
    pub(crate) fn release_shared_frame_data(&mut self) {
        static EMPTY_CHIP_RAM: OnceLock<std::sync::Arc<Vec<u8>>> = OnceLock::new();
        static EMPTY_BITPLANE_ROWS: OnceLock<std::sync::Arc<Vec<Option<CapturedBitplaneRow>>>> =
            OnceLock::new();

        self.chip_ram =
            std::sync::Arc::clone(EMPTY_CHIP_RAM.get_or_init(|| std::sync::Arc::new(Vec::new())));
        self.captured_bitplane_rows = std::sync::Arc::clone(
            EMPTY_BITPLANE_ROWS.get_or_init(|| std::sync::Arc::new(Vec::new())),
        );
    }
}

/// The display-window envelope the frame's playfield painted, in field
/// canvas coordinates: `x0..x1` framebuffer pixels, `y0..y1` rendered
/// field rows (both half-open). The hardware-derived source for the
/// presentation-side autocrop -- rows and spans come from the same
/// per-line display-window bounds the painter runs, so mid-frame DIW
/// rewrites and carried-open flops are already folded in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentRect {
    pub x0: usize,
    pub x1: usize,
    pub y0: usize,
    pub y1: usize,
}

/// Outputs of `render_from_input`. Render timing is always recorded back on
/// the main thread. `clxdat` is applied only by the synchronous wrapper; the
/// threaded path completes CPU-visible Denise collision state at frame end
/// before the worker can lag behind.
pub struct RenderResult {
    pub timing: VideoRenderFrameTiming,
    pub clxdat: u16,
    pub(crate) chip_ram_reads: Option<Vec<ChipRamReadDependency>>,
    /// Playfield content envelope of this field, or `None` for a
    /// border-only frame (see [`ContentRect`]).
    pub content_rect: Option<ContentRect>,
    /// Final output-stage provenance at the presented pixel pitch. Present
    /// only for [`render_display_diagnostics`], so ordinary rendering pays
    /// neither the allocation nor the per-pixel bookkeeping cost.
    pub pixel_sources: Option<Vec<u8>>,
}

/// Values in [`RenderResult::pixel_sources`]. Sprite sources are the base
/// plus the hardware sprite number (0..7).
pub const PIXEL_SOURCE_OUTSIDE_DIW: u8 = 0;
pub const PIXEL_SOURCE_BACKGROUND: u8 = 1;
pub const PIXEL_SOURCE_PLAYFIELD1: u8 = 2;
pub const PIXEL_SOURCE_PLAYFIELD2: u8 = 3;
pub const PIXEL_SOURCE_SPRITE0: u8 = 4;

/// Large renderer work buffers retained per host thread. The browser calls
/// the synchronous renderer on every presented frame; rebuilding the
/// row-palette/control grids and the two full collision canvases otherwise
/// allocates several megabytes per second even though their dimensions are
/// almost always unchanged.
#[derive(Default)]
struct RenderScratch {
    base_palettes: Vec<Palette>,
    palette_segments: Vec<Vec<PaletteSegment>>,
    base_controls: Vec<ControlState>,
    control_segments: Vec<Vec<ControlSegment>>,
    manual_bpl_segments: Vec<ManualBplSegment>,
    frame_cpu_copper_palette_events: Vec<BeamRegisterWrite>,
    current_cpu_copper_palette_events: Vec<BeamRegisterWrite>,
    merged_render_events: Vec<BeamRegisterWrite>,
    playfield_mask: Vec<u8>,
    sprite_subpixels: SpriteSubpixelState,
    collision_pixels: Vec<CollisionPixel>,
    sprite_group_mask: Vec<u8>,
    sprite_lines: [Vec<SpriteLine>; 8],
    attached_sprite_beams: [Vec<i32>; 4],
    dma_output_start_x_by_line: Vec<Option<usize>>,
    dma_display_gate_x_by_line: Vec<Option<usize>>,
    display_gate_x_by_line: Vec<Option<usize>>,
    h_window_rows: Vec<HWindowRow>,
    ham_select_pixels: Vec<u8>,
}

/// The two 35 ns halves underlying every classic 70 ns framebuffer column.
///
/// The main framebuffer intentionally stays at its established 70 ns pitch
/// on standard scans, but Lisa sprite priority and composition still happen
/// independently in each half. Keeping the pre-downsampled playfield masks
/// and RGBA values here lets sprites replace one half without losing the
/// other half to an already-blended framebuffer pixel.
#[derive(Default)]
struct SpriteSubpixelState {
    playfield_masks: Vec<[u8; 2]>,
    pixels: Vec<[u32; 2]>,
    sources: Vec<[u8; 2]>,
}

impl SpriteSubpixelState {
    fn prepare(&mut self, fb: &[u32], logical_len: usize, canvas_scale: usize) {
        self.playfield_masks.resize(logical_len, [0; 2]);
        self.playfield_masks.fill([0; 2]);
        self.pixels.resize(logical_len, [0; 2]);
        for (idx, pair) in self.pixels.iter_mut().enumerate() {
            let out = idx * canvas_scale;
            *pair = if canvas_scale == 2 {
                [fb[out], fb[out + 1]]
            } else {
                [fb[out]; 2]
            };
        }
        if render_diagnostics_active() {
            self.sources
                .resize(logical_len, [PIXEL_SOURCE_OUTSIDE_DIW; 2]);
            self.sources.fill([PIXEL_SOURCE_OUTSIDE_DIW; 2]);
        } else {
            self.sources.clear();
        }
    }

    fn from_collapsed(fb: &[u32], playfield_mask: &[u8]) -> Self {
        let canvas_scale = active_canvas_scale();
        Self {
            playfield_masks: playfield_mask.iter().map(|&mask| [mask; 2]).collect(),
            pixels: (0..playfield_mask.len())
                .map(|idx| {
                    let out = idx * canvas_scale;
                    if canvas_scale == 2 {
                        [fb[out], fb[out + 1]]
                    } else {
                        [fb[out]; 2]
                    }
                })
                .collect(),
            sources: Vec::new(),
        }
    }

    #[inline]
    fn set_source(&mut self, index: usize, pair: [u8; 2]) {
        if let Some(source) = self.sources.get_mut(index) {
            *source = pair;
        }
    }
}

/// Paint the just-finished frame through the synchronous compatibility path.
/// The render itself is a pure function of the owned snapshot
/// (`render_from_input`); this wrapper owns the remaining bus coupling.
/// Returns the frame's playfield content envelope (see [`ContentRect`]);
/// callers with no use for it just drop the value.
pub fn render(bus: &mut Bus, fb: &mut [u32]) -> Option<ContentRect> {
    // This path re-snapshots the bus every frame; keep one RenderInput per
    // thread so its buffers are reused instead of reallocated each time.
    thread_local! {
        static RENDER_INPUT_SCRATCH: std::cell::RefCell<Option<RenderInput>> =
            const { std::cell::RefCell::new(None) };
    }
    RENDER_INPUT_SCRATCH.with(|scratch| {
        let mut scratch = scratch.borrow_mut();
        match scratch.as_mut() {
            Some(input) => input.refill_from_bus(bus),
            None => *scratch = Some(RenderInput::from_bus(bus)),
        }
        let result = {
            let input = scratch.as_ref().expect("scratch render input present");
            render_from_input(input, fb)
        };
        bus.denise.or_clxdat(result.clxdat);
        bus.record_video_render_frame(result.timing);
        scratch
            .as_mut()
            .expect("scratch render input present")
            .release_shared_frame_data();
        result.content_rect
    })
}

/// What [`render_reusing_previous`] did with the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReuseRender {
    /// `fb` already held the identical progressive frame; nothing was
    /// rendered.
    Reused,
    /// The frame was rendered, with its playfield content envelope (see
    /// [`ContentRect`]), as [`render`] reports it.
    Rendered(Option<ContentRect>),
}

/// Synchronous render wrapper with exact previous-frame reuse. Reports
/// [`ReuseRender::Reused`] when `fb` already contains the identical
/// progressive frame and no render was needed, and the fresh render's
/// content envelope otherwise. This is primarily the frontend-free
/// benchmark companion to the threaded window cache; [`render`] preserves
/// its always-render contract.
#[doc(hidden)]
pub fn render_reusing_previous(
    bus: &mut Bus,
    fb: &mut [u32],
    detector: &mut RepeatedFrameDetector,
) -> ReuseRender {
    thread_local! {
        static REUSED_RENDER_INPUT_SCRATCH: std::cell::RefCell<Option<RenderInput>> =
            const { std::cell::RefCell::new(None) };
    }
    REUSED_RENDER_INPUT_SCRATCH.with(|scratch| {
        let mut scratch = scratch.borrow_mut();
        match scratch.as_mut() {
            Some(input) => input.refill_from_bus(bus),
            None => *scratch = Some(RenderInput::from_bus(bus)),
        }
        let input = scratch.as_ref().expect("scratch render input present");
        if detector.can_reuse(input) {
            bus.denise.or_clxdat(detector.reused_clxdat());
            scratch
                .as_mut()
                .expect("scratch render input present")
                .release_shared_frame_data();
            return ReuseRender::Reused;
        }
        let mut result = if detector.should_track_read_dependencies(input) {
            render_from_input_tracking_reuse(input, fb)
        } else {
            render_from_input(input, fb)
        };
        detector.note_rendered(input, &mut result);
        bus.denise.or_clxdat(result.clxdat);
        bus.record_video_render_frame(result.timing);
        scratch
            .as_mut()
            .expect("scratch render input present")
            .release_shared_frame_data();
        ReuseRender::Rendered(result.content_rect)
    })
}

/// Render the just-finished frame without the bus feedback of [`render`]:
/// the collision bits and timing stats are dropped, so a debug-driven
/// re-render of the same frame (a layer-isolation toggle while paused)
/// cannot perturb the machine.
pub fn render_display_only(bus: &Bus, fb: &mut [u32]) {
    let _ = render_display_only_with_content(bus, fb);
}

/// Presentation-only render with its active content envelope for browser cropping.
pub fn render_display_only_with_content(bus: &Bus, fb: &mut [u32]) -> Option<ContentRect> {
    thread_local! {
        static RENDER_INPUT_SCRATCH: std::cell::RefCell<Option<RenderInput>> =
            const { std::cell::RefCell::new(None) };
    }
    RENDER_INPUT_SCRATCH.with(|scratch| {
        let mut scratch = scratch.borrow_mut();
        match scratch.as_mut() {
            Some(input) => input.refill_from_bus(bus),
            None => *scratch = Some(RenderInput::from_bus(bus)),
        }
        let content = {
            let input = scratch.as_ref().expect("scratch render input present");
            render_from_input(input, fb).content_rect
        };
        scratch
            .as_mut()
            .expect("scratch render input present")
            .release_shared_frame_data();
        content
    })
}

/// Geometry of a [`render_wide`] canvas.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WideRender {
    /// Rows painted.
    pub rows: usize,
    /// Row stride in pixels.
    pub stride: usize,
    /// Beam line of row 0.
    pub visible_start_vpos: u32,
    /// Horizontal supersample factor (see [`canvas_scale_for`]).
    pub canvas_scale: usize,
    pub interlaced: bool,
}

/// Framebuffer width in colour clocks: the span one render covers.
const FB_CCK: usize = FB_WIDTH / 4;

/// Paint a field across a canvas wider than the framebuffer: colour clocks
/// `first_cck..first_cck + span_cck`, four hi-res pixels each (times the
/// canvas scale), stitched from as many origin-shifted renders of the same
/// field as it takes (`RenderInput::set_canvas_origin_cck`). At most
/// `rows_limit` rows are painted, from the top. Side-effect free like
/// [`render_display_only`]. This is the video-slot tap's view of Denise's
/// output (`crate::videoslot`); the display never paints through it.
pub(crate) fn render_wide(
    input: &mut RenderInput,
    first_cck: i32,
    span_cck: usize,
    rows_limit: usize,
    out: &mut Vec<u32>,
    scratch: &mut Vec<u32>,
) -> WideRender {
    let scale = canvas_scale_for(
        input.geometry.programmable,
        input.render_base.bplcon0,
        &input.frame_render_events,
    );
    let rows = input.geometry.visible_lines.min(rows_limit);
    let stride = span_cck * 4 * scale;
    let fb_w = FB_WIDTH * scale;
    out.clear();
    out.resize(stride * rows, 0);
    if rows == 0 {
        // A line below the capture's last row (a card read during the
        // bottom of the field): there is no picture, and the painter
        // expects at least one row for the line's register writes.
        return WideRender {
            rows,
            stride,
            visible_start_vpos: input.visible_start_vpos,
            canvas_scale: scale,
            interlaced: input.geometry.lace,
        };
    }
    if scratch.len() < fb_w * rows {
        scratch.resize(fb_w * rows, 0);
    }
    let mut pass_cck = 0usize;
    while pass_cck < span_cck {
        input.set_canvas_origin_cck(first_cck + pass_cck as i32 - COPPER_WAIT_HPOS_FB0);
        let _ = render_from_input(input, &mut scratch[..fb_w * rows]);
        let x0 = pass_cck * 4 * scale;
        let take = fb_w.min(stride - x0);
        for y in 0..rows {
            out[y * stride + x0..y * stride + x0 + take]
                .copy_from_slice(&scratch[y * fb_w..y * fb_w + take]);
        }
        pass_cck += FB_CCK;
    }
    input.set_canvas_origin_cck(0);
    WideRender {
        rows,
        stride,
        visible_start_vpos: input.visible_start_vpos,
        canvas_scale: scale,
        interlaced: input.geometry.lace,
    }
}

/// Side-effect-free display render with final Denise/Lisa output provenance.
/// The normal render path remains unchanged; this diagnostic switch is
/// thread-local and is consumed by the same painter used for screenshots.
pub fn render_display_diagnostics(bus: &Bus, fb: &mut [u32]) -> Vec<u8> {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE_RENDER_DIAGNOSTICS.with(|active| active.set(false));
        }
    }
    ACTIVE_RENDER_DIAGNOSTICS.with(|active| active.set(true));
    let _reset = Reset;
    let input = RenderInput::from_bus(bus);
    render_from_input(&input, fb)
        .pixel_sources
        .unwrap_or_default()
}

thread_local! {
    /// The running render's debug layer masks (plane, sprite), captured
    /// from the [`RenderInput`] at [`render_from_input`]'s entry so the
    /// pixel paths need no extra threading and a concurrent render on
    /// another thread (the worker, a parallel test) sees only its own.
    static ACTIVE_DEBUG_MASKS: std::cell::Cell<(u8, u8)> =
        const { std::cell::Cell::new((0xFF, 0xFF)) };
}

thread_local! {
    static ACTIVE_RENDER_DIAGNOSTICS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[inline]
fn render_diagnostics_active() -> bool {
    ACTIVE_RENDER_DIAGNOSTICS.with(std::cell::Cell::get)
}

#[inline]
fn pixel_source_for_playfield(mask: u8) -> u8 {
    match mask {
        1 => PIXEL_SOURCE_PLAYFIELD1,
        2 => PIXEL_SOURCE_PLAYFIELD2,
        _ => PIXEL_SOURCE_BACKGROUND,
    }
}

thread_local! {
    /// The running render's comparator-origin shift in DIW H units,
    /// captured from the [`RenderInput`] at [`render_from_input`]'s entry
    /// like the debug masks. Standard scans use 0 and keep every
    /// calibrated mapping bit-identical. On a programmable (VARBEAMEN)
    /// scan Denise's horizontal counter restarts at 0 with the line
    /// instead of free-running at the standard phase, so every
    /// comparator-anchored position (the DIW window and sprite HSTART
    /// matches) sits H_COUNTER_LINE_ORIGIN units later on the canvas;
    /// beam-anchored positions (fetch slots, register-write landings) do
    /// not move. Calibrated on two independent guests: Linux/m68k amifb
    /// programs DIW $45 against HSYNC $0C..$1A, which only leaves the
    /// documented back porch under a zero line-start counter (under the
    /// standard phase the window would open inside the sync pulse and
    /// the console's first column falls off the canvas), and the KS3.1
    /// DblPAL screen's DIW $5B places its picture flush with the same
    /// zero origin.
    static ACTIVE_CANVAS_SHIFT_H: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

pub(super) fn active_canvas_shift_h() -> i32 {
    ACTIVE_CANVAS_SHIFT_H.with(|shift| shift.get())
}

thread_local! {
    /// The running render's output supersample factor, captured from the
    /// [`RenderInput`] at [`render_from_input`]'s entry like the debug
    /// masks. 1 paints the classic hi-res-pitch (70 ns per pixel) canvas.
    /// 2 paints a double-width canvas whose columns are 35 ns apart, so a
    /// super-hi-res playfield emits each of its two per-column samples as
    /// its own pixel instead of blending the pair. Every logical
    /// coordinate in the replay (comparators, fetch origins, sprite
    /// positions, collision buffers) stays in the hi-res-pitch domain;
    /// only the framebuffer writes fan out.
    static ACTIVE_CANVAS_SCALE: std::cell::Cell<usize> = const { std::cell::Cell::new(1) };
}

pub(super) fn active_canvas_scale() -> usize {
    ACTIVE_CANVAS_SCALE.with(|scale| scale.get())
}

thread_local! {
    /// The running render's horizontal canvas origin shift in colour
    /// clocks, captured from the [`RenderInput`] at [`render_from_input`]'s
    /// entry like the masks above. Positive moves framebuffer column 0
    /// later on the line. Every display render uses 0, which leaves the
    /// calibrated beam-to-column anchors ([`DIW_HSTART_FB0`],
    /// [`COPPER_WAIT_HPOS_FB0`]) the exact constants they are; only the
    /// video-slot tap renders a field with the origin moved, so a card in
    /// the slot can see the parts of the line the display framebuffer
    /// does not capture (`crate::videoslot`). Both anchors move together,
    /// so comparator-anchored and beam-anchored positions keep their
    /// calibrated relation and the picture simply slides on the canvas.
    static ACTIVE_CANVAS_ORIGIN_CCK: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

pub(super) fn active_canvas_origin_cck() -> i32 {
    ACTIVE_CANVAS_ORIGIN_CCK.with(|shift| shift.get())
}

/// [`DIW_HSTART_FB0`] for the running render: the lo-res comparator
/// position at framebuffer column 0.
pub(super) fn diw_hstart_fb0() -> i32 {
    DIW_HSTART_FB0 + 2 * active_canvas_origin_cck()
}

/// [`COPPER_WAIT_HPOS_FB0`] for the running render: the beam colour clock
/// at framebuffer column 0.
pub(super) fn copper_wait_hpos_fb0() -> i32 {
    COPPER_WAIT_HPOS_FB0 + active_canvas_origin_cck()
}

/// [`COLOR_WRITE_HPOS_FB0`] for the running render.
fn color_write_hpos_fb0() -> i32 {
    COLOR_WRITE_HPOS_FB0 + active_canvas_origin_cck()
}

/// [`SPRITE_PALETTE_CONTROL_HPOS_FB0`] for the running render.
fn sprite_palette_control_hpos_fb0() -> i32 {
    SPRITE_PALETTE_CONTROL_HPOS_FB0 + active_canvas_origin_cck()
}

/// The canvas supersample factor for a frame: 2 (35 ns pixel pitch) when a
/// programmable scan drives super-hi-res at any point in the frame, else 1
/// (the classic 70 ns pitch). Standard 15 kHz scans always use 1, keeping
/// every calibrated presentation byte-identical; their SHRES screens keep
/// the blended hi-res-pitch canvas for now.
pub fn canvas_scale_for(
    programmable: bool,
    base_bplcon0: u16,
    render_events: &[BeamRegisterWrite],
) -> usize {
    if !programmable {
        return 1;
    }
    let shres = base_bplcon0 & BPLCON0_SHRES != 0
        || render_events
            .iter()
            .any(|event| event.offset & 0x01FE == 0x100 && event.value & BPLCON0_SHRES != 0);
    if shres {
        2
    } else {
        1
    }
}

fn active_debug_plane_mask() -> u8 {
    ACTIVE_DEBUG_MASKS.with(|masks| masks.get().0)
}

pub(super) fn active_debug_sprite_mask() -> u8 {
    ACTIVE_DEBUG_MASKS.with(|masks| masks.get().1)
}

/// Where the hardware painted sprite `sprite`'s top-left pixel on the
/// last completed frame, in the same presented-pixel coordinates
/// `capture.screenshot` writes out, or `None` when that sprite drew
/// nothing.
///
/// This observes the sprite the way a person looking at the screen does:
/// it reads the captured sprite-DMA lines, so it follows a pointer whose
/// position the guest updates by rewriting SPR0POS through the DMA list,
/// not just one written straight to the register. It reuses the
/// renderer's own comparator mapping, so a caller cannot drift out of
/// step with where the pixels actually land.
pub fn sprite_framebuffer_origin(bus: &Bus, sprite: usize) -> Option<(i32, i32)> {
    let base = bus.frame_render_base();
    let geometry = bus.frame_geometry();
    let timeline = crate::bus::SpriteDmaMatchTimeline::new(base.fmode, bus.frame_render_events());
    let (top, hstart) = bus
        .frame_captured_sprite_lines()
        .iter()
        .filter(|line| line.sprite == sprite)
        .filter_map(|line| {
            timeline
                .match_hstarts(line)
                .into_iter()
                .flatten()
                .find(|&hstart| timeline.armed_at(line, hstart))
                .map(|hstart| (line, hstart))
        })
        .min_by_key(|(line, hstart)| (line.beam_y, *hstart))?;
    // The comparator origin shift render_from_input installs for the
    // running scan; see ACTIVE_CANVAS_SHIFT_H.
    let shift = if geometry.programmable {
        H_COUNTER_LINE_ORIGIN
    } else {
        0
    };
    let x = (hstart + crate::bus::SPRITE_OUTPUT_DELAY_LORES - DIW_HSTART_FB0 + shift) * 2
        + i32::from(
            top.hsub_70ns
                && (matches!(base.agnus_revision, AgnusRevision::AgaAlice)
                    || base.bplcon0 & BPLCON0_SHRES != 0),
        );
    // Logical sprite coordinates live in the hi-res pitch domain; the
    // presented canvas may be double-width for a 35 ns super-hi-res scan.
    let scale = bus.frame_canvas_scale() as i32;
    Some((x * scale, top.beam_y - geometry.visible_start_vpos as i32))
}

/// The beam position (`vpos`, `hpos` in colour clocks) at which the
/// display paints presented pixel (`x`, `y`) -- the inverse of the
/// column map [`sprite_framebuffer_origin`] reports the pointer through,
/// in the same coordinates. This is what a light pen held over that
/// pixel sees: the row is the beam line, and the column maps back
/// through the comparator origin to Denise's lo-res pixel counter, two
/// of which make one Agnus colour clock. `None` when the pixel is off
/// the scan (a pen aimed at the bezel sees no beam).
///
/// The pipeline delay between a fetch position and the pixel leaving
/// Denise is not subtracted: real pens read a few clocks late for the
/// same reason, and light-pen software calibrates the offset away.
pub fn framebuffer_beam_position(bus: &Bus, x: i32, y: i32) -> Option<(u32, u32)> {
    let geometry = bus.frame_geometry();
    let scale = bus.frame_canvas_scale() as i32;
    let shift = if geometry.programmable {
        H_COUNTER_LINE_ORIGIN
    } else {
        0
    };
    if x < 0 || y < 0 {
        return None;
    }
    let lores = x / (2 * scale.max(1)) + DIW_HSTART_FB0 - shift;
    let hpos = lores / 2;
    let vpos = geometry.visible_start_vpos as i32 + y;
    let frame_lines = bus.frame_lines() as i32;
    if hpos < 0 || hpos >= geometry.line_cck as i32 || vpos < 0 || vpos >= frame_lines {
        return None;
    }
    Some((vpos as u32, hpos as u32))
}

pub fn render_from_input(input: &RenderInput, fb: &mut [u32]) -> RenderResult {
    render_from_input_impl(input, fb, false, false)
}

/// Side-effect-free screenshot render at the finest canvas pitch, including
/// standard-scan SHRES pixels that the normal presentation blends in pairs.
pub(crate) fn render_native_from_input(input: &RenderInput, fb: &mut [u32]) -> RenderResult {
    render_from_input_impl(input, fb, false, true)
}

#[doc(hidden)]
pub fn render_from_input_tracking_reuse(input: &RenderInput, fb: &mut [u32]) -> RenderResult {
    render_from_input_impl(input, fb, true, false)
}

fn render_from_input_impl(
    input: &RenderInput,
    fb: &mut [u32],
    track_read_dependencies: bool,
    native_canvas: bool,
) -> RenderResult {
    thread_local! {
        static RENDER_SCRATCH: std::cell::RefCell<RenderScratch> =
            std::cell::RefCell::new(RenderScratch::default());
    }
    RENDER_SCRATCH.with(|scratch| {
        let mut scratch = scratch.borrow_mut();
        render_from_input_with_scratch(
            input,
            fb,
            track_read_dependencies,
            native_canvas,
            &mut scratch,
        )
    })
}

fn render_from_input_with_scratch(
    input: &RenderInput,
    fb: &mut [u32],
    track_read_dependencies: bool,
    native_canvas: bool,
    scratch: &mut RenderScratch,
) -> RenderResult {
    let render_started = render_timing_start();
    ACTIVE_DEBUG_MASKS.with(|masks| masks.set((input.debug_plane_mask, input.debug_sprite_mask)));
    ACTIVE_CANVAS_ORIGIN_CCK.with(|shift| shift.set(input.canvas_origin_cck));
    ACTIVE_CANVAS_SHIFT_H.with(|shift| {
        shift.set(if input.geometry.programmable {
            H_COUNTER_LINE_ORIGIN
        } else {
            0
        })
    });
    let canvas_scale = if native_canvas {
        input.native_canvas_scale()
    } else {
        input.canvas_scale()
    };
    ACTIVE_CANVAS_SCALE.with(|scale| scale.set(canvas_scale));
    let out_w = FB_WIDTH * canvas_scale;
    let mut render_timing = VideoRenderFrameTiming::default();
    let mut state = RenderState::from_snapshot(input.render_base);
    let geometry = input.geometry;
    // Rows rendered this frame: the frame geometry's scan height, bounded
    // by the caller's buffer (legacy fixed-size callers keep the classic
    // field height).
    let rows = geometry.visible_lines.min(fb.len() / out_w);
    debug_assert!(fb.len() >= out_w * rows);
    let visible_line0 = input.visible_start_vpos as i32;
    let (beam_top_palette, beam_bottom_palette, beam_bottom_palette_valid) = input.palette_split;
    let frame_render_events = input.frame_render_events.as_slice();
    let current_render_base = input.current_render_base;
    let current_render_events = input.current_render_events.as_slice();
    let primary_buffer_carries_forward = primary_bitplane_buffer_carries_forward(
        state.bplpt[0],
        frame_render_events,
        current_render_base.bplpt[0],
        current_render_events,
    );
    let mut frame_cpu_copper_palette_events =
        std::mem::take(&mut scratch.frame_cpu_copper_palette_events);
    frame_cpu_copper_palette_events.clear();
    frame_cpu_copper_palette_events.extend(
        frame_render_events
            .iter()
            .copied()
            .filter(is_cpu_copper_irq_palette_event),
    );
    let mut current_cpu_copper_palette_events =
        std::mem::take(&mut scratch.current_cpu_copper_palette_events);
    current_cpu_copper_palette_events.clear();
    let bottom_palette_replay_events = input.bottom_palette_events.as_slice();
    let mut merged_render_events = std::mem::take(&mut scratch.merged_render_events);
    merged_render_events.clear();
    let render_events = if should_inject_bottom_palette_replay_events_with_visible_line0(
        frame_render_events,
        &frame_cpu_copper_palette_events,
        bottom_palette_replay_events,
        beam_bottom_palette_valid,
        visible_line0,
    ) {
        // Carry-forward case: the bottom palette was established by a copper
        // interrupt in an earlier frame, so this frame contains no raw
        // CpuCopperIrq palette writes of its own. Replay the bottom-palette
        // writes at the copper interrupt beam position to reconstruct the
        // palette for this frame.
        merged_render_events.extend_from_slice(frame_render_events);
        append_bottom_palette_replay_events(
            &mut merged_render_events,
            bottom_palette_replay_events,
            beam_bottom_palette,
        );
        merged_render_events.sort_by_key(|event| (event.vpos, event.hpos));
        merged_render_events.as_slice()
    } else if should_replay_bottom_palette_events_with_visible_line0(
        frame_render_events,
        &frame_cpu_copper_palette_events,
        bottom_palette_replay_events,
        beam_bottom_palette_valid,
        visible_line0,
    ) {
        // Same-frame case: this frame already contains the raw CpuCopperIrq
        // palette writes that produced the bottom palette, and those raw writes
        // now carry beam-accurate positions because the CPU is cycle-stepped.
        // Re-injecting the replay events would apply each write a second time at
        // the copper interrupt's trigger position, which precedes the 68000
        // interrupt latency before the handler's MOVE executes, recoloring the
        // scanline on which the copper raised the interrupt one line ahead of
        // where the palette truly changes. Use the raw beam-accurate writes.
        frame_render_events
    } else if frame_cpu_copper_palette_events.is_empty() && primary_buffer_carries_forward {
        current_cpu_copper_palette_events.extend(
            current_render_events
                .iter()
                .copied()
                .filter(is_cpu_copper_irq_palette_event),
        );
        if !current_cpu_copper_palette_events.is_empty() {
            merged_render_events.extend_from_slice(frame_render_events);
            merged_render_events.extend_from_slice(&current_cpu_copper_palette_events);
            merged_render_events.sort_by_key(|event| (event.vpos, event.hpos));
            merged_render_events.as_slice()
        } else {
            frame_render_events
        }
    } else {
        frame_render_events
    };
    if beam_bottom_palette_valid {
        state.palette = if primary_buffer_carries_forward {
            input.top_palette_end
        } else {
            beam_top_palette
        };
    }
    let frame_start_bplpt = state.bplpt;
    let frame_start_bpldat = state.bpldat;
    let frame_start_control = ControlState::from_render_state(&state);
    maybe_log_frame_state(
        input.emulated_seconds,
        input.emulated_frames,
        input.geometry,
        &input.captured_sprite_lines,
        input.sprite_dma_observed,
        &frame_start_control,
        &state,
        &frame_start_bplpt,
        visible_line0,
    );
    let event_started = render_timing_start();
    // Seed replay spans from beam-timed SPRx writes or DMA-established held
    // sprites. SPRxDATA latches remain armed across the frame boundary; when
    // captured DMA is the primary source they do not emit by themselves (a
    // later SPRxPOS write on a DMA-loaded line reuses the captured line data),
    // but with sprite DMA idle Denise's own rules apply unmodified: an armed
    // sprite keeps serializing on every line of every following frame until a
    // SPRxCTL write disarms it. Software that arms a sprite once and then
    // leaves it alone for a whole scene (a static masking bar) relies on the
    // latch emitting in frames with no sprite register writes at all.
    let mut manual_sprite_lines = manual_sprite_lines_from_events_with_visible_line0(
        &state,
        render_events,
        &input.held_sprites,
        visible_line0,
        rows,
        !input.sprite_dma_observed,
        input.sprite_dma_observed,
    );
    // A SPRxCTL write between a fetch slot and that channel's HSTART disarms
    // Denise before the serializer ever loads the fetched words, so those
    // captured lines are not displayed at all.
    let sprite_timeline = crate::bus::SpriteDmaMatchTimeline::new(state.fmode, render_events);
    let armed_captured_sprite_lines = retain_armed_captured_sprite_lines_with_timeline(
        &input.captured_sprite_lines,
        &sprite_timeline,
    );
    if input.sprite_dma_observed {
        let dma_seeded_lines = manual_sprite_lines_from_captured_dma_reuse(
            &state,
            render_events,
            &armed_captured_sprite_lines,
            visible_line0,
            rows,
        );
        merge_dma_seeded_manual_sprite_lines(&mut manual_sprite_lines, dma_seeded_lines);
    }
    maybe_log_manual_sprite_intervals(
        input.emulated_seconds,
        input.emulated_frames,
        &state,
        render_events,
        &input.held_sprites,
        &manual_sprite_lines,
    );
    let mut base_palettes = std::mem::take(&mut scratch.base_palettes);
    base_palettes.resize(rows, state.palette);
    base_palettes.fill(state.palette);
    let mut palette_segments = std::mem::take(&mut scratch.palette_segments);
    palette_segments.resize_with(rows, Vec::new);
    palette_segments.truncate(rows);
    for segments in &mut palette_segments {
        segments.clear();
    }
    let mut base_controls = std::mem::take(&mut scratch.base_controls);
    base_controls.resize(rows, frame_start_control);
    base_controls.fill(frame_start_control);
    let mut control_segments = std::mem::take(&mut scratch.control_segments);
    control_segments.resize_with(rows, Vec::new);
    control_segments.truncate(rows);
    for segments in &mut control_segments {
        segments.clear();
    }
    let mut manual_bpl_segments = std::mem::take(&mut scratch.manual_bpl_segments);
    manual_bpl_segments.clear();
    #[cfg(any(test, debug_assertions, feature = "display-plan-trace"))]
    let mut display_frame_plan =
        crate::envcfg::var_os("COPPERLINE_TRACE_DISPLAY_PLAN").map(|_| DisplayFramePlan::new());
    #[cfg(any(test, debug_assertions, feature = "display-plan-trace"))]
    let display_line_events = display_frame_plan
        .as_mut()
        .map(DisplayFramePlan::register_events_mut);
    #[cfg(any(test, debug_assertions, feature = "display-plan-trace"))]
    apply_render_events_and_collect_display_plan_events_with_visible_line0(
        &mut state,
        render_events,
        &mut base_palettes,
        &mut palette_segments,
        &mut base_controls,
        &mut control_segments,
        &mut manual_bpl_segments,
        visible_line0,
        display_line_events,
    );
    #[cfg(not(any(test, debug_assertions, feature = "display-plan-trace")))]
    apply_render_events_with_visible_line0(
        &mut state,
        render_events,
        &mut base_palettes,
        &mut palette_segments,
        &mut base_controls,
        &mut control_segments,
        &mut manual_bpl_segments,
        visible_line0,
    );
    render_timing.event_nanos = render_timing_elapsed(event_started);
    render_timing.events = render_events.len() as u64;
    render_timing.control_segments = control_segments
        .iter()
        .map(|segments| segments.len() as u64)
        .sum();
    let frame_ram = input.chip_ram.as_slice();
    let mut ram = TimedChipRam::new(
        frame_ram,
        input.chip_ram_writes.as_slice(),
        track_read_dependencies,
    );
    let captured_bitplane_rows = input.captured_bitplane_rows.as_slice();
    // Rows whose DMA capture recorded a fetch run diverging from the
    // register-derived DDF window (the sequencer's missed-stop drains and
    // late starts) carry the run origin and true word count. Synthesize the
    // row's DDFSTRT/DDFSTOP from them so every register-derived fetch and
    // paint derivation (word plans, words-per-row, picture origin) agrees
    // with what the DMA actually did.
    for y in 0..base_controls.len() {
        if let Some(row) = captured_bitplane_rows.get(y).and_then(Option::as_ref) {
            if let Some(origin) = row.fetch_origin_cck {
                apply_captured_fetch_geometry(&mut base_controls[y], origin, row.words_per_row);
                // The row's control segments (mid-row register writes) must
                // agree as well: the sequencer already folded those writes
                // into the captured run, and a segment still carrying the
                // raw DDFSTRT/DDFSTOP values would re-derive a different
                // word count or picture origin for the same row (the
                // oldhwstop band-entry rows, where the copper rewrite lands
                // at the start of the next line's segment list).
                for segment in &mut control_segments[y] {
                    apply_captured_fetch_geometry(&mut segment.control, origin, row.words_per_row);
                }
            }
        }
    }
    let has_captured_bitplane_rows = captured_bitplane_rows.iter().any(Option::is_some);
    // Rows where the DMA capture recorded a fetch: the Agnus vertical flop
    // was open there, whatever the level test makes of the row's register
    // values. These rows override the register-derived vertical window
    // gate everywhere the renderer consults it -- a mid-frame rewrite to
    // DIWSTRT.V == DIWSTOP.V leaves an already-open flop open until the
    // shared comparator line, and only the capture carries that history
    // (timing-test/vdiwprobe-tieopen pins the render).
    let captured_open_rows: Vec<bool> = (0..rows)
        .map(|y| {
            captured_bitplane_rows
                .get(y)
                .and_then(Option::as_ref)
                .is_some()
        })
        .collect();
    let captured_sprite_lines = armed_captured_sprite_lines.as_ref();
    let sprite_display_enable_x_by_y = input.sprite_display_enable_x_by_y.as_slice();
    let sprite_dma_observed = input.sprite_dma_observed;
    render_timing.sprite_lines = captured_sprite_lines.len() as u64
        + manual_sprite_lines
            .iter()
            .map(|lines| lines.len() as u64)
            .sum::<u64>();

    let ram_mask = (ram.len() - 1) as u32;

    let mut ptrs: [u32; 8] = frame_start_bplpt;
    let mut next_bitplane_pointer_event = 0usize;
    let mut bpldat = frame_start_bpldat;
    let mut next_bitplane_data_event = 0usize;
    let collision_len = FB_WIDTH * rows;
    let mut playfield_mask = std::mem::take(&mut scratch.playfield_mask);
    playfield_mask.resize(collision_len, 0);
    playfield_mask.fill(0);
    let mut collision_pixels = std::mem::take(&mut scratch.collision_pixels);
    collision_pixels.resize(collision_len, CollisionPixel::default());
    collision_pixels.fill(CollisionPixel::default());
    let mut collision_lookup = CollisionLookup::new();
    let mut clxdat = 0u16;
    let mut dma_output_start_x_by_line = std::mem::take(&mut scratch.dma_output_start_x_by_line);
    dma_output_start_x_by_line.resize(rows, None);
    dma_output_start_x_by_line.fill(None);
    let mut dma_display_gate_x_by_line = std::mem::take(&mut scratch.dma_display_gate_x_by_line);
    dma_display_gate_x_by_line.resize(rows, None);
    dma_display_gate_x_by_line.fill(None);

    let background_started = render_timing_start();
    let mut h_window_rows = std::mem::take(&mut scratch.h_window_rows);
    compute_h_window_rows_into(
        &mut h_window_rows,
        &base_controls,
        &control_segments,
        visible_line0,
        Some(PreVisibleWindow {
            start: frame_start_control,
            events: render_events,
        }),
    );
    fill_background_with_visible_line0(
        fb,
        &base_palettes,
        &palette_segments,
        &base_controls,
        &control_segments,
        &h_window_rows,
        visible_line0,
    );
    let mut sprite_subpixels = std::mem::take(&mut scratch.sprite_subpixels);
    sprite_subpixels.prepare(fb, collision_len, canvas_scale);
    render_timing.background_nanos = render_timing_elapsed(background_started);

    let any_bitplane_control = any_control_matching(&base_controls, &control_segments, |control| {
        control.nplanes() != 0
    });
    let any_bitplane_dma_control =
        any_control_matching(&base_controls, &control_segments, |control| {
            control.bitplane_dma_enabled() && control.nplanes() != 0
        });

    let playfield_started = render_timing_start();
    let mut content_rect: Option<ContentRect> = None;
    if (has_captured_bitplane_rows || state.bplpt[0] != 0)
        && any_bitplane_control
        && (has_captured_bitplane_rows || any_bitplane_dma_control)
    {
        let frame_start_x = frame_start_control.display_window_x().0;
        let clipped_rows = frame_start_control.clipped_display_rows_before_frame(visible_line0);
        if clipped_rows != 0 {
            let control = line_control_at_x(&base_controls, &control_segments, 0, frame_start_x);
            replay_bitplane_pointer_events_through_beam(
                render_events,
                &mut next_bitplane_pointer_event,
                visible_line0 as u32,
                bitplane_fetch_hpos(control, 0),
                &mut ptrs,
            );
            // Bitplane DMA only fetched on the clipped lines where it was
            // enabled at the time: replay this frame's BPLCON0/DMACON writes
            // across the span instead of sampling the canvas-row-0 control
            // (mirrors the capture side's advance_display_dma_for_clipped_rows;
            // the CDTV boot screen opens DIW at line 5 but raises BPLCON0 to
            // 6 planes only at line 24).
            let mut line_control = control;
            line_control.bplcon0 = frame_start_control.bplcon0;
            line_control.dmacon = frame_start_control.dmacon;
            let fetch_gate_hpos = u32::from(BITPLANE_DDF_HARD_START);
            let first_line = visible_line0 - clipped_rows as i32;
            let mut event_idx = 0usize;
            for vpos in first_line..visible_line0 {
                while event_idx < render_events.len()
                    && ((render_events[event_idx].vpos as i32) < vpos
                        || (render_events[event_idx].vpos as i32 == vpos
                            && render_events[event_idx].hpos < fetch_gate_hpos))
                {
                    let event = render_events[event_idx];
                    match event.offset {
                        0x096 => {
                            if event.value & 0x8000 != 0 {
                                line_control.dmacon |= event.value & 0x7FFF;
                            } else {
                                line_control.dmacon &= !event.value;
                            }
                        }
                        0x100 => line_control.bplcon0 = event.value,
                        _ => {}
                    }
                    event_idx += 1;
                }
                if !line_control.bitplane_dma_enabled() {
                    continue;
                }
                let nplanes = line_control.dma_planes();
                if nplanes == 0 {
                    continue;
                }
                let native_w = native_frame_width_for_control(line_control);
                let words_per_row = line_control.words_per_row(native_w);
                advance_bitplane_ptrs_for_rows(
                    &mut ptrs,
                    1,
                    nplanes,
                    words_per_row,
                    &line_control,
                    vpos,
                    ram_mask,
                );
            }
        }
        let mut row_words: [Vec<u16>; 8] = std::array::from_fn(|_| Vec::new());
        let mut row_pixels = Vec::new();
        // COPPERLINE_DBG_EXPORT_PLANES exports each bitplane and a composite
        // color-index image for every rendered frame in the requested
        // emulated-seconds window. It uses the exact per-line plane words the
        // renderer fetches, so it is a ground-truth view of each plane.
        const EXPORT_W: usize = 64 * 16;
        let mut export_planes: Option<Box<[Vec<u8>; 8]>> = None;
        let mut export_index: Option<Vec<u8>> = None;
        if crate::envcfg::flag("COPPERLINE_DBG_EXPORT_PLANES") {
            let after = env_f64("COPPERLINE_DBG_AFTER").unwrap_or(0.0);
            let until = env_f64("COPPERLINE_DBG_UNTIL").unwrap_or(f64::INFINITY);
            let secs = input.emulated_seconds;
            if secs >= after && secs < until {
                export_planes = Some(Box::new(std::array::from_fn(|_| {
                    vec![0u8; EXPORT_W * rows]
                })));
                export_index = Some(vec![0u8; EXPORT_W * rows]);
            }
        }
        let mut indexed_output_cache = IndexedOutputCache::default();
        for y in 0..rows {
            let row_control_segments = &control_segments[y];
            let row_captured_open = captured_open_rows[y];
            let Some(LineDisplayWindowBounds {
                x_start,
                x_stop,
                carried_open_ext_fb,
            }) = line_display_window_bounds(
                base_controls[y],
                row_control_segments,
                y,
                visible_line0,
                row_captured_open,
                &h_window_rows[y],
            )
            else {
                continue;
            };
            render_timing.playfield_pixels = render_timing
                .playfield_pixels
                .saturating_add((x_stop - x_start) as u64);
            let mut palette = base_palettes[y];
            let segments = &palette_segments[y];
            let mut segment_idx = 0usize;
            let control = line_control_at_x(&base_controls, &control_segments, y, x_start);
            let mut control_segment_idx = 0usize;
            let mut pixel_control = base_controls[y];
            let nplanes = line_max_display_planes(control, row_control_segments);
            if nplanes == 0 {
                continue;
            }
            let dma_planes = line_max_dma_planes(control, row_control_segments);
            if !line_has_valid_ddf_window(control, row_control_segments) {
                continue;
            }
            // This row paints playfield: fold its display-window span into
            // the frame's content envelope. Purely an accumulation for the
            // presentation-side autocrop; the paint below is untouched.
            // Only rows that carry fetched bitplane data count: the
            // display window is routinely left open past the last fetched
            // line (a 200-line game inside the Kickstart 256-line window),
            // and those rows show border or repeated data, not picture --
            // the crop should tighten to the picture the way the eye
            // does. A frame with no captures at all (the RAM re-fetch
            // compatibility path) counts every window row instead.
            let row_has_fetched_data = !has_captured_bitplane_rows
                || captured_bitplane_rows
                    .get(y)
                    .and_then(Option::as_ref)
                    .is_some();
            if row_has_fetched_data {
                content_rect = Some(match content_rect {
                    None => ContentRect {
                        x0: x_start,
                        x1: x_stop,
                        y0: y,
                        y1: y + 1,
                    },
                    Some(rect) => ContentRect {
                        x0: rect.x0.min(x_start),
                        x1: rect.x1.max(x_stop),
                        y0: rect.y0.min(y),
                        y1: rect.y1.max(y + 1),
                    },
                });
            }
            // A captured sequencer run with a comparator-anchored origin is
            // the authority for the row's word count: mid-row DDF rewrites
            // logged as control segments describe windows the sequencer
            // never ran (the oldhwstop band-entry rows), and the register-
            // derived maximum would otherwise disagree with the captured
            // planes and push the row onto the fallback re-fetch path. A
            // wide-FMODE row has no run origin, but its capture is sized to
            // the run the bus fetched (a DDFSTOP rewritten after the run
            // stopped describes a window that never ran), so it is the
            // authority too.
            let words_per_row = captured_bitplane_rows
                .get(y)
                .and_then(Option::as_ref)
                .filter(|row| {
                    (row.fetch_origin_cck.is_some() || base_controls[y].fetch_quantum() != 1)
                        && row.words_per_row != 0
                })
                .map(|row| row.words_per_row)
                .unwrap_or_else(|| line_words_per_row(base_controls[y], row_control_segments));
            let beam_y = visible_line0 as u32 + y as u32;
            replay_bitplane_pointer_events_through_beam(
                render_events,
                &mut next_bitplane_pointer_event,
                beam_y,
                bitplane_fetch_hpos(control, 0),
                &mut ptrs,
            );
            let fetched_pixels = words_per_row * 16;
            while segment_idx < segments.len() && segments[segment_idx].x <= x_start {
                segments[segment_idx].apply(&mut palette);
                segment_idx += 1;
            }
            while control_segment_idx < row_control_segments.len()
                && row_control_segments[control_segment_idx].x <= x_start
            {
                pixel_control = row_control_segments[control_segment_idx].control;
                control_segment_idx += 1;
            }
            let captured_row = captured_bitplane_rows
                .get(y)
                .and_then(Option::as_ref)
                .filter(|row| {
                    row.nplanes >= nplanes
                        && row.words_per_row == words_per_row
                        && row.planes[..nplanes]
                            .iter()
                            .all(|plane| plane.len() >= words_per_row)
                });
            if captured_row.is_none() && !control.bitplane_dma_enabled() {
                continue;
            }
            // The DMA capture is the authority for whether the bitplane
            // sequencer ran on a line. A line with no captured fetch at all
            // fetched nothing - e.g. BPLCON0 raised mid-line only after the
            // line's DDFSTRT comparator had already passed (the Rampage
            // bottom-scroller band entry), where Agnus starts no run until
            // the next line. Synthesizing a picture from the register-derived
            // window would paint a phantom row that hardware never fetched.
            // (A captured row that merely disagrees with the register-derived
            // geometry still takes the re-fetch path below; frames rendered
            // without any capture - COPPERLINE_RENDER_LIVE_CHIP_RAM - keep
            // the synthesized path.)
            if has_captured_bitplane_rows
                && captured_bitplane_rows
                    .get(y)
                    .and_then(Option::as_ref)
                    .is_none()
            {
                continue;
            }
            // A DDFSTRT comparator below the hardwired start window ($18)
            // only arms a run when the sequencer's SHW latch survived from
            // the previous line (OCS clears it when a fetch run completes,
            // so such runs happen on alternating lines at most). The DMA
            // capture records which lines actually ran; a line without a
            // captured fetch fetched nothing, so the register-derived
            // window must not synthesize a picture for it (vAmigaTS
            // Agnus/DDF oldhwstop3/4: the black no-run lines between the
            // early-origin runs).
            if captured_row.is_none()
                && control.fetch_quantum() == 1
                && (1..BITPLANE_DDF_HARD_START).contains(&effective_ddf_start_hpos_raw(
                    control.agnus_revision,
                    control.hires() || control.shres(),
                    control.ddfstrt,
                ))
            {
                continue;
            }
            // Denise's playfield output arms on BPL1DAT loads. A mode whose
            // fetch table carries no plane streams at all (overprogrammed
            // hi-res/SHRES BPU) never loads BPL1DAT, so nothing displays -
            // the non-DMA planes' latches are not painted on their own
            // (hardware-verified: the invplanes1 A500 photo shows black for
            // hi-res BPU=7 despite armed BPL5DAT/BPL6DAT latches). Manual
            // BPL1DAT writes still display through the manual-BPL replay.
            if captured_row.is_none() && dma_planes == 0 {
                continue;
            }
            for (plane, words) in row_words.iter_mut().enumerate() {
                words.clear();
                if plane < nplanes {
                    words.resize(words_per_row, 0);
                }
            }
            if let Some(captured) = captured_row {
                for p in 0..nplanes {
                    row_words[p].copy_from_slice(&captured.planes[p][..words_per_row]);
                    if p < dma_planes {
                        ptrs[p] = ptrs[p].wrapping_add((words_per_row * 2) as u32);
                    }
                }
                if nplanes > dma_planes {
                    let line_fetch_plans = line_fetch_plans_for_line(
                        base_controls[y],
                        row_control_segments,
                        words_per_row,
                        dma_planes.min(nplanes),
                    );
                    for word_idx in 0..words_per_row {
                        let fetch_hpos = line_fetch_plans[word_idx]
                            .latched_plane_sample_hpos()
                            .unwrap_or_else(|| bitplane_fetch_hpos(control, word_idx));
                        replay_bitplane_data_events_through_beam(
                            render_events,
                            &mut next_bitplane_data_event,
                            beam_y,
                            fetch_hpos,
                            &mut bpldat,
                        );
                        for p in dma_planes..nplanes {
                            row_words[p][word_idx] = bpldat[p];
                        }
                    }
                    #[cfg(any(test, debug_assertions, feature = "display-plan-trace"))]
                    if let Some(display_frame_plan) = display_frame_plan.as_mut() {
                        display_frame_plan.record_line(
                            y,
                            beam_y,
                            x_start,
                            x_stop,
                            nplanes,
                            dma_planes,
                            words_per_row,
                            &line_fetch_plans,
                            &row_words,
                            captured_sprite_lines,
                            control,
                        );
                    }
                } else {
                    #[cfg(any(test, debug_assertions, feature = "display-plan-trace"))]
                    if let Some(display_frame_plan) = display_frame_plan.as_mut() {
                        let line_fetch_plans = line_fetch_plans_for_line(
                            base_controls[y],
                            row_control_segments,
                            words_per_row,
                            dma_planes.min(nplanes),
                        );
                        display_frame_plan.record_line(
                            y,
                            beam_y,
                            x_start,
                            x_stop,
                            nplanes,
                            dma_planes,
                            words_per_row,
                            &line_fetch_plans,
                            &row_words,
                            captured_sprite_lines,
                            control,
                        );
                    }
                }
            } else {
                let line_fetch_plans = line_fetch_plans_for_line(
                    base_controls[y],
                    row_control_segments,
                    words_per_row,
                    dma_planes.min(nplanes),
                );
                for word_idx in 0..words_per_row {
                    let fetch_plan = &line_fetch_plans[word_idx];
                    let fetch_hpos = fetch_plan.latched_plane_sample_hpos();
                    if nplanes > dma_planes {
                        if let Some(fetch_hpos) = fetch_hpos {
                            replay_bitplane_data_events_through_beam(
                                render_events,
                                &mut next_bitplane_data_event,
                                beam_y,
                                fetch_hpos,
                                &mut bpldat,
                            );
                        }
                    }
                    if fetch_hpos.is_some() {
                        for p in dma_planes..nplanes {
                            row_words[p][word_idx] = bpldat[p];
                        }
                    }
                    for (fetch_hpos, p) in fetch_plan.iter() {
                        replay_bitplane_pointer_events_through_beam(
                            render_events,
                            &mut next_bitplane_pointer_event,
                            beam_y,
                            fetch_hpos,
                            &mut ptrs,
                        );
                        row_words[p][word_idx] =
                            ram.read_word_wrapping(ptrs[p], beam_y, fetch_hpos);
                        ptrs[p] = ptrs[p].wrapping_add(2);
                    }
                }
                #[cfg(any(test, debug_assertions, feature = "display-plan-trace"))]
                if let Some(display_frame_plan) = display_frame_plan.as_mut() {
                    display_frame_plan.record_line(
                        y,
                        beam_y,
                        x_start,
                        x_stop,
                        nplanes,
                        dma_planes,
                        words_per_row,
                        &line_fetch_plans,
                        &row_words,
                        captured_sprite_lines,
                        control,
                    );
                }
            }
            if let (Some(planes), Some(index)) = (export_planes.as_mut(), export_index.as_mut()) {
                for word_i in 0..words_per_row.min(EXPORT_W / 16) {
                    for bit in 0..16 {
                        let col = word_i * 16 + bit;
                        let mask = 1u16 << (15 - bit);
                        let mut idx = 0u8;
                        for p in 0..nplanes.min(8) {
                            if row_words[p][word_i] & mask != 0 {
                                planes[p][y * EXPORT_W + col] = 255;
                                idx |= 1 << p;
                            }
                        }
                        index[y * EXPORT_W + col] = idx;
                    }
                }
            }
            let dma_output_start_x = bitplane_dma_output_start_x(
                base_controls[y],
                row_control_segments,
                x_start,
                words_per_row,
                dma_planes.min(nplanes),
            );
            prepare_planar_row_pixels(&row_words[..nplanes], fetched_pixels, &mut row_pixels);
            let line_plan = DenisePlannedPlayfieldLine::with_prepared_pixels(
                y,
                x_start,
                x_stop,
                &row_words[..nplanes],
                &row_pixels,
                fetched_pixels,
                row_captured_open,
            );
            let bpl_output_start_x = dma_output_start_x.unwrap_or(0);
            dma_output_start_x_by_line[y] = dma_output_start_x;
            let bpl1dat_fetch_hpos = bpl1dat_first_fetch_hpos(
                pixel_control,
                line_fetch_plan_for_word(base_controls[y], row_control_segments, 0, 1)
                    .word_fetch_hpos,
            );
            dma_display_gate_x_by_line[y] = Some(dma_display_gate_x(
                dma_painted_start_x(pixel_control, x_start, bpl_output_start_x),
                bpl1dat_fetch_hpos,
            ));
            render_planned_playfield_line_with_subpixels(
                &line_plan,
                fb,
                &mut playfield_mask,
                &mut sprite_subpixels,
                &mut collision_pixels,
                &mut collision_lookup,
                &mut indexed_output_cache,
                &mut clxdat,
                palette,
                segments,
                segment_idx,
                pixel_control,
                row_control_segments,
                control_segment_idx,
                base_controls[y].bplcon1,
                base_controls[y].bplcon0,
                bpl_output_start_x,
                carried_open_ext_fb,
                &h_window_rows[y],
                visible_line0,
                input.emulated_seconds,
                input.emulated_frames,
            );
            for p in 0..dma_planes {
                let m = control.modulo_for_plane(p, beam_y as i32);
                ptrs[p] = ((ptrs[p] as i64).wrapping_add(m as i64) as u32) & ram_mask;
            }
        }
        if let (Some(planes), Some(index)) = (export_planes.as_ref(), export_index.as_ref()) {
            let frame = input.emulated_frames;
            let dir = crate::envcfg::var("COPPERLINE_DBG_EXPORT_PLANES_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            match std::fs::create_dir_all(&dir) {
                Ok(()) => {
                    let write_pgm = |name: &str, data: &[u8]| {
                        let mut buf = format!("P5\n{EXPORT_W} {rows}\n255\n").into_bytes();
                        buf.extend_from_slice(data);
                        let path = dir.join(format!("{name}_{frame}.pgm"));
                        if let Err(err) = std::fs::write(&path, buf) {
                            log::warn!("writing plane export {}: {err}", path.display());
                        }
                    };
                    for (p, plane) in planes.iter().enumerate() {
                        write_pgm(&format!("plane{p}"), plane);
                    }
                    // Composite: scale color index to full range for visibility.
                    let scaled: Vec<u8> = index.iter().map(|&i| i.wrapping_mul(8)).collect();
                    write_pgm("composite", &scaled);
                    log::info!(
                        "exported planes for frame {frame} (secs={:.4}) to {}",
                        input.emulated_seconds,
                        dir.display(),
                    );
                }
                Err(err) => log::warn!("creating plane export dir {}: {err}", dir.display()),
            }
        }
    }
    render_timing.playfield_nanos = render_timing_elapsed(playfield_started);
    maybe_log_frame_pixel_samples(
        "after-playfield",
        input.emulated_seconds,
        input.emulated_frames,
        fb,
        visible_line0,
    );

    let manual_bpl_started = render_timing_start();
    seed_manual_bpl_segments_from_latches(
        &mut manual_bpl_segments,
        frame_start_bpldat,
        render_events,
        &base_controls,
        &control_segments,
        captured_bitplane_rows,
        visible_line0,
    );
    render_timing.manual_bpl_segments = manual_bpl_segments.len() as u64;
    let mut ham_select_pixels = std::mem::take(&mut scratch.ham_select_pixels);
    render_manual_bpl_segments_with_visible_line0_and_scratch(
        &manual_bpl_segments,
        fb,
        &mut playfield_mask,
        &mut sprite_subpixels,
        &mut collision_pixels,
        &mut clxdat,
        &base_palettes,
        &palette_segments,
        &base_controls,
        &control_segments,
        &dma_output_start_x_by_line,
        &captured_open_rows,
        &mut ham_select_pixels,
        visible_line0,
        input.emulated_seconds,
        input.emulated_frames,
    );
    render_timing.manual_bpl_nanos = render_timing_elapsed(manual_bpl_started);
    maybe_log_frame_pixel_samples(
        "after-manual-bpl",
        input.emulated_seconds,
        input.emulated_frames,
        fb,
        visible_line0,
    );
    // Denise's display gate is the DIW flip-flop AND the line's first
    // BPL1DAT load. The playfield paint above already starts at the first
    // fetched word; what is left between an open DIW edge and that load (or
    // across a whole line with no load at all) is still border, which
    // BRDRBLNK blanks. Sprites are clipped by the same gate below.
    let mut display_gate_x_by_line = std::mem::take(&mut scratch.display_gate_x_by_line);
    display_gate_x_by_line_into(
        &mut display_gate_x_by_line,
        &dma_display_gate_x_by_line,
        &manual_bpl_segments,
        sprite_display_enable_x_by_y,
        rows,
    );
    enforce_display_gate_border(
        fb,
        &mut sprite_subpixels,
        &base_palettes,
        &palette_segments,
        &base_controls,
        &control_segments,
        &h_window_rows,
        &display_gate_x_by_line,
        visible_line0,
        rows,
    );
    let sprite_display_gate = SpriteDisplayGate {
        display_enable_x_by_y: &display_gate_x_by_line,
        h_window_rows: &h_window_rows,
    };
    let sprite_started = render_timing_start();
    let mut sprite_group_mask = std::mem::take(&mut scratch.sprite_group_mask);
    let mut sprite_lines = std::mem::take(&mut scratch.sprite_lines);
    let mut attached_sprite_beams = std::mem::take(&mut scratch.attached_sprite_beams);
    clxdat |= render_sprites_with_manual_lines_and_writes_reusing_mask(
        &state,
        frame_ram,
        fb,
        SpriteClip {
            x_start: 0,
            x_stop: FB_WIDTH,
            y_start: 0,
            y_stop: rows,
        },
        &base_palettes,
        &palette_segments,
        &base_controls,
        &control_segments,
        sprite_display_gate,
        &playfield_mask,
        &mut sprite_subpixels,
        &mut collision_pixels,
        &mut sprite_group_mask,
        &mut sprite_lines,
        &mut attached_sprite_beams,
        captured_sprite_lines,
        sprite_dma_observed,
        Some(&manual_sprite_lines),
        visible_line0,
        &sprite_timeline,
    );
    render_timing.sprite_nanos = render_timing_elapsed(sprite_started);
    maybe_log_frame_pixel_samples(
        "after-sprites",
        input.emulated_seconds,
        input.emulated_frames,
        fb,
        visible_line0,
    );
    maybe_log_sprite_pixel_samples(
        input.emulated_seconds,
        input.emulated_frames,
        &state,
        fb,
        captured_sprite_lines,
        input.sprite_dma_observed,
        &manual_sprite_lines,
        &base_palettes,
        &palette_segments,
        &base_controls,
        &control_segments,
        sprite_display_gate,
        &playfield_mask,
        visible_line0,
    );
    #[cfg(any(test, debug_assertions, feature = "display-plan-trace"))]
    if let Some(display_frame_plan) = display_frame_plan.as_mut() {
        display_frame_plan
            .finish_register_and_sprite_only_lines(captured_sprite_lines, visible_line0);
        display_frame_plan.log_summary();
    }
    // Final authority for the horizontal window: repaint composited
    // content in the flip-flop's closed intervals with the border pixel.
    // The span-based clip paths above only handle a single open span per
    // row; a mid-line close/reopen (or a window that never closes and
    // carries into the next line) produces multiple runs that only this
    // comparator-model mask captures. BRDSPRT (ECS/AGA border sprites)
    // segments keep their composited pixels.
    enforce_h_window_closed_intervals(
        fb,
        &base_palettes,
        &palette_segments,
        &base_controls,
        &control_segments,
        &h_window_rows,
        &captured_open_rows,
        visible_line0,
        rows,
    );
    #[cfg(feature = "cd32-fmv")]
    if let Some(fmv) = input.fmv.as_ref().filter(|fmv| fmv.enabled) {
        compose_cd32_fmv(fmv, fb, rows, canvas_scale);
    }
    apply_programmable_blanking(
        input.programmable_vertical_blank,
        input.programmable_horizontal_blank,
        fb,
        visible_line0,
        rows,
    );
    blank_rows_past_frame_end(input.frame_lines, fb, visible_line0, rows);
    let content_rect = content_rect.and_then(|rect| {
        trim_content_rect_to_blanking(
            rect,
            input.programmable_vertical_blank,
            input.programmable_horizontal_blank,
            input.frame_lines,
            visible_line0,
        )
    });
    maybe_log_frame_pixel_samples(
        "final",
        input.emulated_seconds,
        input.emulated_frames,
        fb,
        visible_line0,
    );
    render_timing.total_nanos = render_timing_elapsed(render_started);
    let chip_ram_reads = ram.into_read_dependencies();
    let pixel_sources = (!sprite_subpixels.sources.is_empty()).then(|| {
        let mut sources = Vec::with_capacity(rows * out_w);
        for pair in sprite_subpixels.sources.iter().take(rows * FB_WIDTH) {
            if canvas_scale == 2 {
                sources.extend_from_slice(pair);
            } else {
                sources.push(pair[0]);
            }
        }
        sources
    });
    scratch.base_palettes = base_palettes;
    scratch.palette_segments = palette_segments;
    scratch.base_controls = base_controls;
    scratch.control_segments = control_segments;
    scratch.manual_bpl_segments = manual_bpl_segments;
    scratch.frame_cpu_copper_palette_events = frame_cpu_copper_palette_events;
    scratch.current_cpu_copper_palette_events = current_cpu_copper_palette_events;
    scratch.merged_render_events = merged_render_events;
    scratch.playfield_mask = playfield_mask;
    scratch.sprite_subpixels = sprite_subpixels;
    scratch.collision_pixels = collision_pixels;
    scratch.sprite_group_mask = sprite_group_mask;
    scratch.sprite_lines = sprite_lines;
    scratch.attached_sprite_beams = attached_sprite_beams;
    scratch.dma_output_start_x_by_line = dma_output_start_x_by_line;
    scratch.dma_display_gate_x_by_line = dma_display_gate_x_by_line;
    scratch.display_gate_x_by_line = display_gate_x_by_line;
    scratch.h_window_rows = h_window_rows;
    scratch.ham_select_pixels = ham_select_pixels;
    // COPPERLINE_DIAG_AUTOCROP: log the per-frame content envelope the
    // autocrop presentation feeds on, in field canvas coordinates (x at
    // the hi-res pitch, y in rendered rows). The tool for judging what a
    // title's crop will be from a headless run; `programmable` says which
    // window model the presentation will carry it through (a multisync
    // scan's glass window, else the standard centring).
    if crate::envcfg::flag("COPPERLINE_DIAG_AUTOCROP") {
        log::info!(
            "[DIAG_AUTOCROP] secs={:.3} programmable={} content_rect={:?}",
            input.emulated_seconds,
            geometry.programmable,
            content_rect
        );
    }
    RenderResult {
        timing: render_timing,
        clxdat,
        chip_ram_reads,
        content_rect,
        pixel_sources,
    }
}

/// Key the FMV module's signal into the native output. The production module
/// software does not program Denise/Lisa's digital genlock controls; the
/// cartridge instead keys low-level RGB from the analogue output path. Keep
/// explicit chipset transparency too, for software that does use those bits.
/// MPEG-1 VCD video is 352 pixels wide. The module's video DAC stretches that
/// active line to 704 display pixels within the TV capture aperture. Mapping
/// it across Copperline's entire deep-overscan framebuffer makes the later TV
/// sampler crop only the MPEG picture's left edge, visibly pushing any encoded
/// matte to the right. Its field-height rows already match PAL's 288-line MPEG
/// frame one-for-one.
#[cfg(feature = "cd32-fmv")]
fn compose_cd32_fmv(
    presentation: &crate::cd32_fmv::FmvPresentation,
    fb: &mut [u32],
    rows: usize,
    canvas_scale: usize,
) {
    let out_w = FB_WIDTH * canvas_scale;
    let border = {
        let r = ((presentation.border >> 16) & 0xFF) as u8;
        let g = ((presentation.border >> 8) & 0xFF) as u8;
        let b = (presentation.border & 0xFF) as u8;
        u32::from_le_bytes([r, g, b, 0xFF])
    };
    let frame = (!presentation.blank)
        .then_some(presentation.frame.as_ref())
        .flatten();
    let (target_w, target_h, x0, y0) = frame.map_or((0, 0, 0, 0), |frame| {
        let x = crate::video::present_common::TV_CAPTURED_SOURCE_X * canvas_scale;
        let width = (crate::video::present_common::TV_CAPTURED_WIDTH * canvas_scale)
            .min(out_w.saturating_sub(x));
        let height = (frame.height as usize).min(rows);
        (width, height, x, (rows - height) / 2)
    });
    for y in 0..rows {
        for x in 0..out_w {
            let pixel = &mut fb[y * out_w + x];
            let [r, g, b, alpha] = pixel.to_le_bytes();
            let dark_key = r.max(g).max(b) < 0x20;
            if alpha != 0 && !dark_key {
                continue;
            }
            *pixel = if let Some(frame) = frame {
                if x >= x0 && x < x0 + target_w && y >= y0 && y < y0 + target_h {
                    let sx =
                        ((x - x0) * frame.width as usize / target_w).min(frame.width as usize - 1);
                    let sy = (y - y0).min(frame.height as usize - 1);
                    frame.pixels[sy * frame.width as usize + sx]
                } else {
                    border
                }
            } else {
                border
            };
        }
    }
}

/// Canvas rows whose beam line is at or past the frame wrap do not exist on
/// the scan: the fixed 285-row canvas is taller than a standard PAL/NTSC
/// field actually scans (lines 44..311 on PAL), and a deep-overscan display
/// window otherwise lets the playfield replay keep walking bitplane memory
/// for lines the beam never produced. Regression example: the CDTV
/// extended-ROM boot screen opens DIW to vstop $140 and relies on the frame
/// ending at line 311, which left rows for lines 312..328 showing garbage
/// fetched past the image. Hardware is in vertical blank there; force black.
fn blank_rows_past_frame_end(frame_lines: u32, fb: &mut [u32], visible_line0: i32, rows: usize) {
    const BLANK_RGBA: u32 = 0xFF00_0000;
    let out_w = FB_WIDTH * active_canvas_scale();
    let frame_lines = frame_lines as i32;
    let first_blank_row = (frame_lines - visible_line0).clamp(0, rows as i32) as usize;
    fb[first_blank_row * out_w..rows * out_w].fill(BLANK_RGBA);
}

/// Whether beam position `pos` lies inside a programmable blank window:
/// blank asserts at the STRT match and clears at the STOP match, so a
/// window with STRT >= STOP wraps through the frame/line origin.
fn blank_window_contains(pos: u32, strt: u32, stop: u32) -> bool {
    if strt < stop {
        pos >= strt && pos < stop
    } else {
        pos >= strt || pos < stop
    }
}

/// Beam position of a physical output sample in 35 ns (super-hires) ticks.
fn blank_sample_position(x: usize, scale: usize) -> u32 {
    (diw_hstart_fb0() * 4 + (x * (2 / scale)) as i32).max(0) as u32
}

/// Trim the content envelope to what the blanking left showing: rows the
/// programmable vertical blank or the frame end blacked, and columns the
/// programmable horizontal blank blacked, are border to the eye whatever
/// the display window said of them (a programmable scan's VBSTRT/VBSTOP
/// routinely cross a window Kickstart leaves open past the picture).
/// Edges only: a blank cutting through the middle of a picture is not a
/// shape one crop can follow, and the pixels are already black there.
fn trim_content_rect_to_blanking(
    rect: ContentRect,
    programmable_vertical_blank: Option<(u32, u32)>,
    programmable_horizontal_blank: Option<(u32, u32)>,
    frame_lines: u32,
    visible_line0: i32,
) -> Option<ContentRect> {
    let row_blanked = |y: usize| {
        let vpos = visible_line0 + y as i32;
        vpos >= frame_lines as i32
            || programmable_vertical_blank
                .is_some_and(|(strt, stop)| blank_window_contains(vpos.max(0) as u32, strt, stop))
    };
    let column_blanked = |x: usize| {
        programmable_horizontal_blank.is_some_and(|(strt, stop)| {
            let scale = active_canvas_scale();
            (x * scale..(x + 1) * scale).all(|sample| {
                blank_window_contains(blank_sample_position(sample, scale), strt, stop)
            })
        })
    };
    let ContentRect {
        mut x0,
        mut x1,
        mut y0,
        mut y1,
    } = rect;
    while y0 < y1 && row_blanked(y0) {
        y0 += 1;
    }
    while y1 > y0 && row_blanked(y1 - 1) {
        y1 -= 1;
    }
    while x0 < x1 && column_blanked(x0) {
        x0 += 1;
    }
    while x1 > x0 && column_blanked(x1 - 1) {
        x1 -= 1;
    }
    (x1 > x0 && y1 > y0).then_some(ContentRect { x0, x1, y0, y1 })
}

/// ECS programmable blanking (plan 1.2): force the composite blank windows
/// to black on the finished frame. Vertical blanking follows VBSTRT/VBSTOP
/// under BEAMCON0.VARVBEN; horizontal blanking follows HBSTRT/HBSTOP under
/// BEAMCON0.BLANKEN on ECS and the Lisa fine comparators on AGA.
/// The windows are read from the chipset latches rather
/// than the beam-ordered replay log: software that runs a programmable scan
/// sets them once at mode switch, so per-frame sampling is sufficient.
///
/// Comparator semantics: blank asserts at the STRT match and clears at the
/// STOP match, so a window with STRT >= STOP wraps through the frame/line
/// origin. The fixed 716x285 canvas shows beam lines visible_line0.. only;
/// blanking outside the canvas is invisible by construction.
fn apply_programmable_blanking(
    programmable_vertical_blank: Option<(u32, u32)>,
    programmable_horizontal_blank: Option<(u32, u32)>,
    fb: &mut [u32],
    visible_line0: i32,
    rows: usize,
) {
    const BLANK_RGBA: u32 = 0xFF00_0000;
    let in_window = blank_window_contains;

    let canvas_scale = active_canvas_scale();
    let out_w = FB_WIDTH * canvas_scale;
    if let Some((strt, stop)) = programmable_vertical_blank {
        for y in 0..rows {
            let vpos = (visible_line0 + y as i32).max(0) as u32;
            if in_window(vpos, strt, stop) {
                fb[y * out_w..(y + 1) * out_w].fill(BLANK_RGBA);
            }
        }
    }

    if let Some((strt, stop)) = programmable_horizontal_blank {
        // A wrapping interval can cut both ends of a row. Find each span
        // once, then paint it on all rows at the actual output pitch.
        let mut x = 0;
        while x < out_w {
            let start = x;
            while x < out_w && in_window(blank_sample_position(x, canvas_scale), strt, stop) {
                x += 1;
            }
            if x > start {
                for row in fb.chunks_exact_mut(out_w) {
                    row[start..x].fill(BLANK_RGBA);
                }
            } else {
                x += 1;
            }
        }
    }
}

/// Bounds of the fast interior of one control run, if it has one:
/// `(x_lo, x_hi, f0, planes_mask)` with `x_lo`/`x_hi` on the output pixel
/// grid and `f0` the prepared-pixel index of `x_lo`'s sample. The interior
/// is where the per-pixel loop's every decision is provably constant, so
/// eligibility mirrors that loop's branches one for one; anything outside -
/// scroll lead-in, the DDFSTOP hold pixel one past the fetch span, window
/// edges - is left to the per-pixel code.
#[allow(clippy::too_many_arguments)]
fn fast_playfield_run_interior(
    plan: &DenisePlannedPlayfieldLine<'_>,
    x: usize,
    run_stop: usize,
    bpl_output_start_x: usize,
    pixel_repeat: usize,
    native_per_pixel: usize,
    pixel_fetch_start_native_x: usize,
    native_x_offset: usize,
    delays: &[i32; 8],
    nplanes: usize,
    ham_mode: bool,
    shres: bool,
    canvas_scale: usize,
    have_indexed_outputs: bool,
    ham_diag_active: bool,
    window_open: bool,
    line_visible: bool,
    control: ControlState,
) -> Option<(usize, usize, usize, u8)> {
    // Below this many samples the setup outweighs the tight loop.
    const MIN_FAST_SAMPLES: i64 = 16;

    let available_planes = nplanes.min(8);
    // genlock_transparent is constant false when the ZD clock overrides it
    // or no keying mode is enabled at all; only then can the alpha be
    // folded into the run.
    let genlock_inert = control.zd_clock_enabled()
        || (!control.color_key_enabled() && !control.bitplane_key_enabled());
    if ham_mode
        || shres
        || !have_indexed_outputs
        || ham_diag_active
        || !window_open
        || !line_visible
        || !genlock_inert
        || canvas_scale != 1
        || native_per_pixel != 1
        || plan.pixels.is_none()
        || available_planes < 2
        || delays[0] != delays[1]
        || active_debug_plane_mask() != u8::MAX
    {
        return None;
    }
    let planes_mask = if available_planes == 8 {
        u8::MAX
    } else {
        ((1u16 << available_planes) - 1) as u8
    };
    let delay = i64::from(delays[0]);
    let pr = pixel_repeat as i64;
    let x_start = plan.x_start as i64;
    let pfsn = pixel_fetch_start_native_x as i64;
    let nxo = native_x_offset as i64;

    // q is the sample index on the output grid: x_k = x_start + q * repeat,
    // native_x = q - pfsn + nxo, fetch_x = native_x - delay. The loop below
    // steps x from x_start in whole repeats, so every x it visits has an
    // exact q.
    let q_of_x_ceil = |v: i64| -> i64 { (v - x_start + pr - 1).div_euclid(pr) };
    let q_lo = q_of_x_ceil(x as i64)
        .max(q_of_x_ceil(bpl_output_start_x as i64))
        .max(pfsn)
        .max(delay + pfsn - nxo);

    // Exclusive: the last sample must keep every repeated pixel inside the
    // display span, stay inside the run, and fetch strictly inside the
    // prepared span (the DDFSTOP hold pixel sits one past it).
    let q_hi = ((run_stop as i64 - 1 - x_start).div_euclid(pr))
        .min((plan.x_stop as i64 - pr - x_start).div_euclid(pr))
        .min(plan.fetched_pixels as i64 - 1 + delay + pfsn - nxo)
        + 1;

    if q_hi - q_lo < MIN_FAST_SAMPLES {
        return None;
    }
    let f0 = q_lo - pfsn + nxo - delay;
    debug_assert!(f0 >= 0);
    let x_lo = x_start + q_lo * pr;
    let x_hi = x_start + q_hi * pr;
    Some((x_lo as usize, x_hi as usize, f0 as usize, planes_mask))
}

/// Write one framebuffer pixel whose two 35 ns halves were resolved
/// separately: the halves stay apart for sprite composition and blend into
/// one pixel on the standard canvas, as a super-hi-res pair does.
fn write_playfield_half_pair(
    samples: [DeniseBitplaneSample; 2],
    outputs: [DenisePlayfieldOutput; 2],
    control: ControlState,
    collision_table: &[CollisionPixel; 256],
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    clxdat: &mut u16,
    fb_idx: usize,
    out_base: usize,
    canvas_scale: usize,
) {
    let composite = shres_composite_sample(samples[0], samples[1]);
    let collision = collision_table[composite.idx as usize];
    let pf_mask = collision.playfield_mask();
    *clxdat |= collision.clxdat_bits();
    if pf_mask != 0 {
        playfield_mask[fb_idx] = pf_mask;
    }
    collision_pixels[fb_idx] = collision;
    sprite_subpixels.playfield_masks[fb_idx] = [
        collision_table[samples[0].idx as usize].playfield_mask(),
        collision_table[samples[1].idx as usize].playfield_mask(),
    ];
    let pair: [u32; 2] = std::array::from_fn(|half| {
        let transparent =
            control.genlock_transparent(outputs[half].color_latch, Some(samples[half]), false);
        rgb24_to_rgba8_alpha(outputs[half].color, !transparent)
    });
    sprite_subpixels.pixels[fb_idx] = pair;
    sprite_subpixels.set_source(
        fb_idx,
        [
            pixel_source_for_playfield(outputs[0].pf_mask),
            pixel_source_for_playfield(outputs[1].pf_mask),
        ],
    );
    if canvas_scale == 2 {
        fb[out_base..out_base + 2].copy_from_slice(&pair);
    } else {
        fb[out_base] = rgba8_blend_halves(pair[0], pair[1]);
    }
}

/// The interior itself: one prepared byte, two table loads, and the stores
/// per sample. Mirrors the per-pixel loop's visible-sample body exactly for
/// the constant case the eligibility check proved: opaque alpha (genlock
/// inert), unconditional collision store, playfield mask store only when a
/// playfield is present, and the indexed resolver's held-colour seeding
/// (the last colour of the run, exactly as the per-pixel calls would leave
/// it).
#[allow(clippy::too_many_arguments)]
fn render_fast_playfield_run(
    idx_bytes: &[u8],
    planes_mask: u8,
    outputs: &[DenisePlayfieldOutput; 256],
    collision_table: &[CollisionPixel; 256],
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    clxdat: &mut u16,
    ham_color: &mut u32,
    y: usize,
    x_lo: usize,
    pixel_repeat: usize,
    out_w: usize,
    canvas_scale: usize,
) {
    debug_assert_eq!(canvas_scale, 1);
    let row_fb = y * FB_WIDTH;
    let row_out = y * out_w;
    let mut clx = *clxdat;
    let mut last_color = *ham_color;
    for (i, &byte) in idx_bytes.iter().enumerate() {
        let idx = usize::from(byte & planes_mask);
        let output = outputs[idx];
        let collision = collision_table[idx];
        clx |= collision.clxdat_bits();
        last_color = output.color;
        let pixel = rgb24_to_rgba8_alpha(output.color, true);
        let x = x_lo + i * pixel_repeat;
        let fb_idx = row_fb + x;
        let out_base = row_out + x;
        let pf = collision.playfield_mask();
        let source = pixel_source_for_playfield(output.pf_mask);
        for dx in 0..pixel_repeat {
            collision_pixels[fb_idx + dx] = collision;
            if pf != 0 {
                playfield_mask[fb_idx + dx] = pf;
            }
            fb[out_base + dx] = pixel;
            sprite_subpixels.playfield_masks[fb_idx + dx] = [pf; 2];
            sprite_subpixels.pixels[fb_idx + dx] = [pixel; 2];
            sprite_subpixels.set_source(fb_idx + dx, [source; 2]);
        }
    }
    *clxdat = clx;
    *ham_color = last_color;
}

#[cfg(test)]
fn render_planned_playfield_line(
    plan: &DenisePlannedPlayfieldLine<'_>,
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    collision_pixels: &mut [CollisionPixel],
    collision_lookup: &mut CollisionLookup,
    indexed_output_cache: &mut IndexedOutputCache,
    clxdat: &mut u16,
    palette: Palette,
    palette_segments: &[PaletteSegment],
    segment_idx: usize,
    pixel_control: ControlState,
    control_segments: &[ControlSegment],
    control_segment_idx: usize,
    base_scroll_bplcon1: u16,
    base_ham_bplcon0: u16,
    bpl_output_start_x: usize,
    carried_open_ext_fb: usize,
    h_row: &HWindowRow,
    visible_line0: i32,
    emulated_seconds: f64,
    emulated_frames: u64,
) {
    let mut sprite_subpixels = SpriteSubpixelState::from_collapsed(fb, playfield_mask);
    render_planned_playfield_line_with_subpixels(
        plan,
        fb,
        playfield_mask,
        &mut sprite_subpixels,
        collision_pixels,
        collision_lookup,
        indexed_output_cache,
        clxdat,
        palette,
        palette_segments,
        segment_idx,
        pixel_control,
        control_segments,
        control_segment_idx,
        base_scroll_bplcon1,
        base_ham_bplcon0,
        bpl_output_start_x,
        carried_open_ext_fb,
        h_row,
        visible_line0,
        emulated_seconds,
        emulated_frames,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_planned_playfield_line_with_subpixels(
    plan: &DenisePlannedPlayfieldLine<'_>,
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    collision_lookup: &mut CollisionLookup,
    indexed_output_cache: &mut IndexedOutputCache,
    clxdat: &mut u16,
    palette: Palette,
    palette_segments: &[PaletteSegment],
    segment_idx: usize,
    pixel_control: ControlState,
    control_segments: &[ControlSegment],
    control_segment_idx: usize,
    base_scroll_bplcon1: u16,
    base_ham_bplcon0: u16,
    bpl_output_start_x: usize,
    carried_open_ext_fb: usize,
    h_row: &HWindowRow,
    visible_line0: i32,
    emulated_seconds: f64,
    emulated_frames: u64,
) {
    render_planned_playfield_line_impl(
        true,
        plan,
        fb,
        playfield_mask,
        sprite_subpixels,
        collision_pixels,
        collision_lookup,
        indexed_output_cache,
        clxdat,
        palette,
        palette_segments,
        segment_idx,
        pixel_control,
        control_segments,
        control_segment_idx,
        base_scroll_bplcon1,
        base_ham_bplcon0,
        bpl_output_start_x,
        carried_open_ext_fb,
        h_row,
        visible_line0,
        emulated_seconds,
        emulated_frames,
    );
}

/// Scalar-only variant: the oracle the differential regression test holds
/// the fast interior path against, pixel for pixel.
#[cfg(test)]
fn render_planned_playfield_line_scalar(
    plan: &DenisePlannedPlayfieldLine<'_>,
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    collision_pixels: &mut [CollisionPixel],
    collision_lookup: &mut CollisionLookup,
    indexed_output_cache: &mut IndexedOutputCache,
    clxdat: &mut u16,
    palette: Palette,
    palette_segments: &[PaletteSegment],
    segment_idx: usize,
    pixel_control: ControlState,
    control_segments: &[ControlSegment],
    control_segment_idx: usize,
    base_scroll_bplcon1: u16,
    base_ham_bplcon0: u16,
    bpl_output_start_x: usize,
    carried_open_ext_fb: usize,
    h_row: &HWindowRow,
    visible_line0: i32,
    emulated_seconds: f64,
    emulated_frames: u64,
) {
    let mut sprite_subpixels = SpriteSubpixelState::from_collapsed(fb, playfield_mask);
    render_planned_playfield_line_impl(
        false,
        plan,
        fb,
        playfield_mask,
        &mut sprite_subpixels,
        collision_pixels,
        collision_lookup,
        indexed_output_cache,
        clxdat,
        palette,
        palette_segments,
        segment_idx,
        pixel_control,
        control_segments,
        control_segment_idx,
        base_scroll_bplcon1,
        base_ham_bplcon0,
        bpl_output_start_x,
        carried_open_ext_fb,
        h_row,
        visible_line0,
        emulated_seconds,
        emulated_frames,
    );
}

fn render_planned_playfield_line_impl(
    fast_runs: bool,
    plan: &DenisePlannedPlayfieldLine<'_>,
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    collision_lookup: &mut CollisionLookup,
    indexed_output_cache: &mut IndexedOutputCache,
    clxdat: &mut u16,
    mut palette: Palette,
    palette_segments: &[PaletteSegment],
    mut segment_idx: usize,
    mut pixel_control: ControlState,
    control_segments: &[ControlSegment],
    mut control_segment_idx: usize,
    base_scroll_bplcon1: u16,
    base_ham_bplcon0: u16,
    bpl_output_start_x: usize,
    carried_open_ext_fb: usize,
    h_row: &HWindowRow,
    visible_line0: i32,
    emulated_seconds: f64,
    emulated_frames: u64,
) {
    let mut ham_color = palette.rgb24(0) & 0x00ff_ffff;
    let mut next_ham_native_x = 0usize;
    // The last native sample the sub-pixel scroll path resolved in HAM, kept
    // so the two 35 ns halves that share it advance the hold colour once.
    let mut fine_ham_last: Option<(usize, DenisePlayfieldOutput)> = None;
    let mut x = plan.x_start;
    let beam_y = visible_line0 + plan.y as i32;
    let ham_diag = ham_pixel_diag_spec().filter(|spec| {
        spec.beam_y == beam_y && emulated_seconds >= spec.after && emulated_seconds < spec.until
    });
    // The bitplane scroll (BPLCON1) feeds the bitplane shifter, so a scroll
    // write normally applies on the bitplane coordinate
    // ([`BITPLANE_CONTROL_PIPELINE_FB`] left of the copper-x where the write was
    // recorded). Once the normal output position is at or past the DIW right
    // edge, the current scanline has no visible bitplane samples left to retap;
    // keep that write in the normal register domain so it seeds following
    // scanlines without disturbing the current HAM tail.
    let mut scroll_bplcon1 = base_scroll_bplcon1;
    let mut scroll_segment_idx = 0usize;
    // The HAM select rides Denise's colour-selection stage, ahead of the
    // generic register domain the rest of the control state is sampled in
    // ([`DENISE_HAM_SELECT_PIPELINE_FB`]).
    let mut ham_bplcon0 = base_ham_bplcon0;
    let mut ham_segment_idx = 0usize;
    // The loop runs in segment-bounded chunks: control, scroll, and palette
    // segments apply at pixel boundaries (x stepping by pixel_repeat), so
    // between two boundaries every control-derived value is constant and is
    // hoisted out of the per-pixel work. The per-pixel decisions are
    // unchanged from the previous pixel-at-a-time loop.
    while x < plan.x_stop {
        while control_segment_idx < control_segments.len()
            && control_segments[control_segment_idx].x <= x
        {
            pixel_control = control_segments[control_segment_idx].control;
            control_segment_idx += 1;
        }
        let scroll_visible_x_stop = pixel_control.display_window_x().1;
        while scroll_segment_idx < control_segments.len()
            && bitplane_scroll_effect_x(
                control_segments[scroll_segment_idx].x,
                scroll_visible_x_stop,
            ) <= x
        {
            scroll_bplcon1 = control_segments[scroll_segment_idx].control.bplcon1;
            scroll_segment_idx += 1;
        }
        while ham_segment_idx < control_segments.len()
            && denise_ham_select_effect_x(
                control_segments[ham_segment_idx].x,
                scroll_visible_x_stop,
            ) <= x
        {
            ham_bplcon0 = control_segments[ham_segment_idx].control.bplcon0;
            ham_segment_idx += 1;
        }
        let mut sample_control = pixel_control;
        sample_control.bplcon1 = scroll_bplcon1;
        // Everything Denise resolves at colour-selection time (HAM, and with
        // it the EHB fallback the same bit selects) reads the HAM-domain
        // BPLCON0; the plane count and resolution stay in the register domain,
        // where they gate the fetch/serialiser side.
        let mut output_control = pixel_control;
        output_control.bplcon0 =
            (pixel_control.bplcon0 & !BPLCON0_HAM) | (ham_bplcon0 & BPLCON0_HAM);
        while segment_idx < palette_segments.len() && palette_segments[segment_idx].x <= x {
            palette_segments[segment_idx].apply(&mut palette);
            segment_idx += 1;
        }

        // First x at which a pending segment could take effect. Segments
        // land on the pixel boundary at-or-after their x, exactly as the
        // per-pixel loop applied them.
        let mut run_stop = plan.x_stop;
        if control_segment_idx < control_segments.len() {
            run_stop = run_stop.min(control_segments[control_segment_idx].x);
        }
        if scroll_segment_idx < control_segments.len() {
            run_stop = run_stop.min(bitplane_scroll_effect_x(
                control_segments[scroll_segment_idx].x,
                scroll_visible_x_stop,
            ));
        }
        if ham_segment_idx < control_segments.len() {
            run_stop = run_stop.min(denise_ham_select_effect_x(
                control_segments[ham_segment_idx].x,
                scroll_visible_x_stop,
            ));
        }
        if segment_idx < palette_segments.len() {
            run_stop = run_stop.min(palette_segments[segment_idx].x);
        }
        // The horizontal window flip-flop state is constant between its
        // boundaries; fold them into the chunking so `window_open` can be
        // hoisted out of the pixel loop.
        let window_open = h_row.open_at(x);
        run_stop = run_stop.min(h_row.next_boundary_after(x));
        // Lisa's fine DIWHIGH bits can put a window edge inside a native
        // pixel. On such a row the pixel shows on exactly the columns the
        // window has open, so openness is asked per column, not per run.
        let fine_window = h_row.fine_edges;

        let pixel_repeat = pixel_control.framebuffer_pixel_repeat();
        let native_per_pixel = pixel_control.native_samples_per_framebuffer_pixel();
        let pixel_diw_h_start = pixel_control.diw_h_start();
        let pixel_fetch_start_native_x =
            pixel_control.fetch_start_native_x(pixel_diw_h_start, pixel_repeat);
        // On a carried-open row the paint span was extended left over the
        // data the DIWSTRT anchor would hide (`LineDisplayWindowBounds`);
        // drop the same span from the window's hidden-sample offset so the
        // fetched picture keeps its beam position across the extension. The
        // extension is carried in framebuffer pixels and converted with
        // this run's own resolution, so a mid-line mode change keeps each
        // run's sample mapping consistent.
        let native_x_offset = pixel_control
            .native_x_offset(pixel_diw_h_start, pixel_repeat)
            .saturating_sub(carried_open_ext_fb / pixel_repeat * native_per_pixel);
        let shres = pixel_control.shres();
        let ecs_shres_pairs = output_control.ecs_denise_shres_pairs_pixels();
        let canvas_scale = active_canvas_scale();
        let out_w = FB_WIDTH * canvas_scale;
        let line_visible =
            plan.captured_open || pixel_control.display_window_contains_line(plan.y, visible_line0);
        let background_rgb24 = palette.rgb24(0) & 0x00ff_ffff;
        let nplanes = sample_control.nplanes().min(plan.plane_words.len());
        let delays = std::array::from_fn(|plane| sample_control.sample_delay_for_plane(plane));
        // AGA sub-pixel scroll: BPLCON1's bits below one native pixel delay
        // a lo-res or hi-res playfield by 35 ns samples. Such a run is
        // resolved one framebuffer pixel at a time, two 35 ns samples each,
        // the way a super-hi-res run is.
        let fine_scroll = if shres {
            None
        } else {
            sample_control.fine_scroll(nplanes)
        };
        let fine_samples_per_native = sample_control.scroll_samples_per_native() as i64;
        let hold_final_fetch_sample = pixel_control.holds_final_lowres_fetch_sample_at_diwstop();
        let ham_mode = output_control.ham();
        let indexed_outputs = if ham_mode {
            None
        } else {
            Some(indexed_output_cache.outputs(output_control, &palette))
        };
        let collision_dual = pixel_control.dual_playfield();
        let collision_table =
            collision_lookup.table(pixel_control.clxcon, pixel_control.clxcon2, collision_dual);

        // The interior of a run where every per-pixel decision is constant:
        // single-tap sampling (all planes share one BPLCON1 delay), indexed
        // (non-HAM) colour resolution, classic canvas, genlock inert, no
        // debug plane isolation, the whole pixel inside the open window and
        // the fetch span. There the sampler collapses to
        // `pixels[fetch_x] & mask` and the loop body to two table loads and
        // the stores, which is where the render spends its time on real
        // content. All edges - scroll lead-in, the DDFSTOP hold pixel,
        // window, segment and fetch-span boundaries - keep the per-pixel
        // loop below, which runs before and after the interior unchanged.
        let fast_interior = if fast_runs && fine_scroll.is_none() && !fine_window {
            fast_playfield_run_interior(
                plan,
                x,
                run_stop,
                bpl_output_start_x,
                pixel_repeat,
                native_per_pixel,
                pixel_fetch_start_native_x,
                native_x_offset,
                &delays,
                nplanes,
                ham_mode,
                shres,
                canvas_scale,
                indexed_outputs.is_some(),
                ham_diag.is_some(),
                window_open,
                line_visible,
                pixel_control,
            )
        } else {
            None
        };

        loop {
            if let Some((fast_x_lo, fast_x_hi, fast_f0, fast_mask)) = fast_interior {
                if x == fast_x_lo {
                    let outputs = indexed_outputs.expect("fast interior requires indexed outputs");
                    render_fast_playfield_run(
                        &plan.pixels.expect("fast interior requires prepared pixels")
                            [fast_f0..fast_f0 + (fast_x_hi - fast_x_lo) / pixel_repeat],
                        fast_mask,
                        outputs,
                        collision_table,
                        fb,
                        playfield_mask,
                        sprite_subpixels,
                        collision_pixels,
                        clxdat,
                        &mut ham_color,
                        plan.y,
                        fast_x_lo,
                        pixel_repeat,
                        out_w,
                        canvas_scale,
                    );
                    let samples = (fast_x_hi - fast_x_lo) / pixel_repeat;
                    let native_after = (fast_f0 + samples) as i32 + delays[0];
                    next_ham_native_x = next_ham_native_x.max(native_after.max(0) as usize);
                    x = fast_x_hi;
                    if x >= run_stop {
                        break;
                    }
                    continue;
                }
            }
            if let Some(fine) = fine_scroll {
                let column_open = if fine_window {
                    h_row.open_at(x)
                } else {
                    window_open
                };
                let visible =
                    line_visible && column_open && x < plan.x_stop && x >= bpl_output_start_x;
                let plane_mask = active_debug_plane_mask();
                let position = 2 * (x - plan.x_start) as i64;
                let mut halves: [Option<(DeniseBitplaneSample, DenisePlayfieldOutput)>; 2] =
                    [None; 2];
                let mut last_native_x = None;
                for (half, slot) in halves.iter_mut().enumerate() {
                    // Native sample each playfield shows in this 35 ns
                    // half, relative to the first fetched sample.
                    let relative = |subsamples: usize| {
                        (position + half as i64 - subsamples as i64)
                            .div_euclid(fine_samples_per_native)
                            - pixel_fetch_start_native_x as i64
                    };
                    let pf1 = relative(fine[0]);
                    let pf2 = if nplanes >= 2 && !ham_mode {
                        relative(fine[1])
                    } else {
                        pf1
                    };
                    let latest = pf1.max(pf2);
                    if latest < 0 {
                        continue;
                    }
                    let native_x = latest as usize + native_x_offset;
                    last_native_x = Some(native_x);
                    if ham_mode {
                        // The hold colour advances once per native sample,
                        // in order; both planes' groups follow PF1 here.
                        let output = match fine_ham_last {
                            Some((resolved, output)) if resolved == native_x => output,
                            _ if native_x >= next_ham_native_x => {
                                let preroll_stop = native_x.min(plan.fetched_pixels);
                                while next_ham_native_x < preroll_stop {
                                    let skipped =
                                        plan.sample_prepared(nplanes, &delays, next_ham_native_x);
                                    denise_playfield_output(
                                        output_control,
                                        &palette,
                                        skipped.idx & plane_mask,
                                        &mut ham_color,
                                    );
                                    next_ham_native_x += 1;
                                }
                                let sample = plan.sample_prepared_with_final_fetch_hold(
                                    nplanes,
                                    &delays,
                                    native_x,
                                    hold_final_fetch_sample,
                                );
                                let output = denise_playfield_output(
                                    output_control,
                                    &palette,
                                    sample.idx & plane_mask,
                                    &mut ham_color,
                                );
                                next_ham_native_x = native_x + 1;
                                fine_ham_last = Some((native_x, output));
                                output
                            }
                            _ => {
                                let sample = plan.sample_prepared(nplanes, &delays, native_x);
                                let mut scratch = ham_color;
                                denise_playfield_output(
                                    output_control,
                                    &palette,
                                    sample.idx & plane_mask,
                                    &mut scratch,
                                )
                            }
                        };
                        let sample = plan.sample_prepared_with_final_fetch_hold(
                            nplanes,
                            &delays,
                            native_x,
                            hold_final_fetch_sample,
                        );
                        *slot = Some((sample, output));
                        continue;
                    }
                    if !visible {
                        continue;
                    }
                    // A playfield one native sample behind the other taps
                    // its planes one sample later.
                    let mut fine_delays = delays;
                    for (plane, delay) in fine_delays.iter_mut().enumerate() {
                        let own = if plane & 1 == 0 { pf1 } else { pf2 };
                        *delay += (latest - own) as i32;
                    }
                    let sample = plan.sample_prepared_with_final_fetch_hold(
                        nplanes,
                        &fine_delays,
                        native_x,
                        hold_final_fetch_sample,
                    );
                    let output = match indexed_outputs {
                        Some(outputs) => {
                            cached_indexed_output(outputs, sample.idx & plane_mask, &mut ham_color)
                        }
                        None => denise_playfield_output(
                            output_control,
                            &palette,
                            sample.idx & plane_mask,
                            &mut ham_color,
                        ),
                    };
                    *slot = Some((sample, output));
                }
                if !ham_mode {
                    if !visible {
                        ham_color = background_rgb24;
                    }
                    if let Some(native_x) = last_native_x {
                        next_ham_native_x = next_ham_native_x.max(native_x + 1);
                    }
                }
                if visible && (halves[0].is_some() || halves[1].is_some()) {
                    // A half ahead of the first fetched sample shows the
                    // background, as the pixels left of it do.
                    let blank = || {
                        let mut scratch = background_rgb24;
                        (
                            DeniseBitplaneSample {
                                idx: 0,
                                nplanes,
                                active: false,
                            },
                            denise_playfield_output(output_control, &palette, 0, &mut scratch),
                        )
                    };
                    let (left, left_out) = halves[0].unwrap_or_else(blank);
                    let (right, right_out) = halves[1].unwrap_or_else(blank);
                    write_playfield_half_pair(
                        [left, right],
                        [left_out, right_out],
                        pixel_control,
                        collision_table,
                        fb,
                        playfield_mask,
                        sprite_subpixels,
                        collision_pixels,
                        clxdat,
                        plan.y * FB_WIDTH + x,
                        plan.y * out_w + x * canvas_scale,
                        canvas_scale,
                    );
                }
                x += 1;
                // Runs hand over on native pixel boundaries, as the stepped
                // loop below leaves them.
                if x >= run_stop && (x - plan.x_start).is_multiple_of(pixel_repeat) {
                    break;
                }
                continue;
            }
            let output_native_x = ((x - plan.x_start) / pixel_repeat) * native_per_pixel;
            let Some(relative_native_x) = output_native_x.checked_sub(pixel_fetch_start_native_x)
            else {
                x += pixel_repeat;
                if x >= run_stop {
                    break;
                }
                continue;
            };
            let native_x = relative_native_x + native_x_offset;
            let column_open = |pixel_x: usize| {
                if fine_window {
                    h_row.open_at(pixel_x)
                } else {
                    window_open
                }
            };
            let visible_sample = line_visible
                && (0..pixel_repeat).any(|dx| {
                    let pixel_x = x + dx;
                    column_open(pixel_x) && pixel_x < plan.x_stop && pixel_x >= bpl_output_start_x
                });
            // Debugger layer isolation masks the colour-resolution index
            // only; `sample.idx` stays true for collisions and priority.
            let plane_mask = active_debug_plane_mask();
            if ham_mode {
                // Denise's HAM accumulator advances on every shifted sample;
                // DIW only gates which colour reaches the output. Fetched
                // samples ahead of the window (an early DDFSTRT) must feed the
                // hold colour the first visible pixel modifies.
                let preroll_stop = native_x.min(plan.fetched_pixels);
                while next_ham_native_x < preroll_stop {
                    let skipped = plan.sample_prepared(nplanes, &delays, next_ham_native_x);
                    denise_playfield_output(
                        output_control,
                        &palette,
                        skipped.idx & plane_mask,
                        &mut ham_color,
                    );
                    next_ham_native_x += 1;
                }
            }
            if !visible_sample {
                if ham_mode {
                    let sample = plan.sample_prepared(nplanes, &delays, native_x);
                    denise_playfield_output(
                        output_control,
                        &palette,
                        sample.idx & plane_mask,
                        &mut ham_color,
                    );
                    next_ham_native_x = next_ham_native_x.max(native_x + 1);
                } else if !shres {
                    ham_color = background_rgb24;
                    next_ham_native_x = next_ham_native_x.max(native_x + 1);
                }
                x += pixel_repeat;
                if x >= run_stop {
                    break;
                }
                continue;
            }
            let (sample, output, shres_pair, shres_sample_pair) = if shres {
                let left = plan.sample_prepared(nplanes, &delays, native_x);
                let right = plan.sample_prepared(nplanes, &delays, native_x + 1);
                let (left_out, right_out) = if ecs_shres_pairs {
                    // The fetched data starts on a native multiple of 4 and
                    // ECS scrolls in whole lo-res pixels (4 samples), so
                    // this grid is the data's lo-res pixel grid.
                    let base = native_x & !3;
                    let group = std::array::from_fn(|i| {
                        plan.sample_prepared(nplanes, &delays, base + i).idx & plane_mask
                    });
                    ecs_denise_shres_pair_outputs(
                        &palette,
                        group,
                        [left.idx & plane_mask, right.idx & plane_mask],
                    )
                } else if let Some(outputs) = indexed_outputs {
                    let left_out =
                        cached_indexed_output(outputs, left.idx & plane_mask, &mut ham_color);
                    let right_out =
                        cached_indexed_output(outputs, right.idx & plane_mask, &mut ham_color);
                    (left_out, right_out)
                } else {
                    denise_shres_playfield_output_pair(
                        output_control,
                        &palette,
                        left.idx & plane_mask,
                        right.idx & plane_mask,
                        &mut ham_color,
                    )
                };
                (
                    shres_composite_sample(left, right),
                    blend_shres_outputs(left_out, right_out),
                    Some((left_out, right_out)),
                    Some((left, right)),
                )
            } else {
                let sample = plan.sample_prepared_with_final_fetch_hold(
                    nplanes,
                    &delays,
                    native_x,
                    hold_final_fetch_sample,
                );
                let ham_before = ham_color;
                let output = if let Some(outputs) = indexed_outputs {
                    cached_indexed_output(outputs, sample.idx & plane_mask, &mut ham_color)
                } else {
                    denise_playfield_output(
                        output_control,
                        &palette,
                        sample.idx & plane_mask,
                        &mut ham_color,
                    )
                };
                if let Some(spec) = ham_diag {
                    if x >= spec.x_start
                        && x < spec.x_stop
                        && (x - spec.x_start).is_multiple_of(spec.step)
                    {
                        log::info!(
                            "ham-pixel secs={emulated_seconds:.4} frame={emulated_frames} y={beam_y} x={x} native={native_x} rel={} idx={:#04X} active={} ham={} before={:#08X} after={:#08X} color={:#08X} latch={:#06X} nplanes={} fetched={} delays={:?} bplcon0={:#06X} bplcon1={:#06X} diw={:#06X}/{:#06X} ddf={:#06X}/{:#06X} win={}..{}",
                            relative_native_x,
                            sample.idx,
                            u8::from(sample.active),
                            u8::from(ham_mode),
                            ham_before & 0x00FF_FFFF,
                            ham_color & 0x00FF_FFFF,
                            output.color & 0x00FF_FFFF,
                            output.color_latch,
                            nplanes,
                            plan.fetched_pixels,
                            delays,
                            output_control.bplcon0,
                            sample_control.bplcon1,
                            pixel_control.diwstrt,
                            pixel_control.diwstop,
                            pixel_control.ddfstrt,
                            pixel_control.ddfstop,
                            plan.x_start,
                            plan.x_stop,
                        );
                    }
                }
                (sample, output, None, None)
            };
            if ham_mode || !shres {
                // The SHRES pair path consumes native_per_pixel samples and
                // advances the hold colour for each; tracking fewer would
                // make the next preroll re-process the pair's right half.
                // Reachable with ham_mode only through the colour/pixel
                // domain split on a mid-line HAM-to-SHRES BPLCON0 write --
                // steady-state SHRES decodes HAM off.
                next_ham_native_x = next_ham_native_x.max(native_x + native_per_pixel);
            }
            // Collision classification is identical for every framebuffer
            // pixel of this native sample, so look it up once. CLXDAT only
            // accumulates set bits, so ORing it here (rather than once per
            // written pixel) is equivalent: a visible sample writes at least
            // one in-window pixel.
            let collision = collision_table[sample.idx as usize];
            let pf_mask = collision.playfield_mask();
            *clxdat |= collision.clxdat_bits();
            for dx in 0..pixel_repeat {
                let pixel_x = x + dx;
                if pixel_x >= plan.x_stop || !column_open(pixel_x) {
                    continue;
                }
                let fb_idx = plan.y * FB_WIDTH + pixel_x;
                if pf_mask != 0 {
                    playfield_mask[fb_idx] = pf_mask;
                }
                collision_pixels[fb_idx] = collision;
                let out_base = plan.y * out_w + pixel_x * canvas_scale;
                if let (Some((left_out, right_out)), Some((left_sample, right_sample))) =
                    (shres_pair, shres_sample_pair)
                {
                    let left_collision = collision_table[left_sample.idx as usize];
                    let right_collision = collision_table[right_sample.idx as usize];
                    sprite_subpixels.playfield_masks[fb_idx] = [
                        left_collision.playfield_mask(),
                        right_collision.playfield_mask(),
                    ];
                    let left_transparent = pixel_control.genlock_transparent(
                        left_out.color_latch,
                        Some(left_sample),
                        false,
                    );
                    let right_transparent = pixel_control.genlock_transparent(
                        right_out.color_latch,
                        Some(right_sample),
                        false,
                    );
                    let pair = [
                        rgb24_to_rgba8_alpha(left_out.color, !left_transparent),
                        rgb24_to_rgba8_alpha(right_out.color, !right_transparent),
                    ];
                    sprite_subpixels.pixels[fb_idx] = pair;
                    sprite_subpixels.set_source(
                        fb_idx,
                        [
                            pixel_source_for_playfield(left_out.pf_mask),
                            pixel_source_for_playfield(right_out.pf_mask),
                        ],
                    );
                    if canvas_scale == 2 {
                        // 35 ns canvas: each half of the SHRES pair is its
                        // own output pixel.
                        fb[out_base..out_base + 2].copy_from_slice(&pair);
                    } else {
                        fb[out_base] = rgba8_blend_halves(pair[0], pair[1]);
                    }
                    continue;
                }
                let transparent =
                    pixel_control.genlock_transparent(output.color_latch, Some(sample), false);
                let pixel = rgb24_to_rgba8_alpha(output.color, !transparent);
                sprite_subpixels.playfield_masks[fb_idx] = [pf_mask; 2];
                sprite_subpixels.pixels[fb_idx] = [pixel; 2];
                sprite_subpixels
                    .set_source(fb_idx, [pixel_source_for_playfield(output.pf_mask); 2]);
                if canvas_scale == 1 {
                    fb[out_base] = pixel;
                } else {
                    fb[out_base..out_base + canvas_scale].fill(pixel);
                }
            }
            x += pixel_repeat;
            if x >= run_stop {
                break;
            }
        }
    }
}

#[cfg(test)]
#[cfg(test)]
fn sprite_pointer_refreshes_from_mask(mask: [bool; 8]) -> [SpritePointerRefresh; 8] {
    std::array::from_fn(|idx| SpritePointerRefresh {
        refreshed: mask[idx],
        ptr: 0,
        beam: None,
    })
}

#[cfg(test)]
fn left_edge_blank_pixels(control: ControlState) -> usize {
    let delay = control.pf1_scroll();
    if control.hires() || control.shres() {
        delay
    } else {
        delay * 2
    }
}

#[derive(Clone, Copy, Default)]
#[repr(transparent)]
struct CollisionPixel(u8);

impl CollisionPixel {
    const PF1: u8 = 1 << 0;
    const PF2: u8 = 1 << 1;
    const PF1_MATCH: u8 = 1 << 2;
    const PF2_MATCH: u8 = 1 << 3;

    fn new(pf1: bool, pf2: bool, pf1_match: bool, pf2_match: bool) -> Self {
        Self(
            u8::from(pf1) * Self::PF1
                + u8::from(pf2) * Self::PF2
                + u8::from(pf1_match) * Self::PF1_MATCH
                + u8::from(pf2_match) * Self::PF2_MATCH,
        )
    }

    fn playfield_mask(self) -> u8 {
        self.0 & (Self::PF1 | Self::PF2)
    }

    fn pf1_match(self) -> bool {
        self.0 & Self::PF1_MATCH != 0
    }

    fn pf2_match(self) -> bool {
        self.0 & Self::PF2_MATCH != 0
    }

    fn clxdat_bits(self) -> u16 {
        u16::from(
            self.0 & (Self::PF1_MATCH | Self::PF2_MATCH) == (Self::PF1_MATCH | Self::PF2_MATCH),
        )
    }
}

/// Frame-local collision truth table. CLXCON normally remains unchanged for
/// the whole display, so retaining the table across scanlines replaces tens
/// of thousands of repeated per-plane comparisons with byte lookups. A
/// mid-frame CLXCON change updates the key and rebuilds before its first
/// affected sample.
struct CollisionLookup {
    key: Option<(u16, u16, bool)>,
    table: [CollisionPixel; 256],
}

impl CollisionLookup {
    fn new() -> Self {
        Self {
            key: None,
            table: [CollisionPixel::default(); 256],
        }
    }

    fn table(&mut self, clxcon: u16, clxcon2: u16, dual_playfield: bool) -> &[CollisionPixel; 256] {
        let key = (clxcon, clxcon2, dual_playfield);
        if self.key != Some(key) {
            self.table = std::array::from_fn(|idx| {
                collision_pixel(idx as u8, clxcon, clxcon2, dual_playfield)
            });
            self.key = Some(key);
        }
        &self.table
    }
}

fn collision_pixel(idx: u8, clxcon: u16, clxcon2: u16, dual_playfield: bool) -> CollisionPixel {
    let even_match = clxcon_planes_match(idx, clxcon, clxcon2, 1);
    let odd_match_raw = clxcon_planes_match(idx, clxcon, clxcon2, 0);
    let odd_match = odd_match_raw && (dual_playfield || even_match);
    CollisionPixel::new(
        dual_playfield && idx & 0b010101 != 0,
        if dual_playfield {
            idx & 0b101010 != 0
        } else {
            idx != 0
        },
        odd_match,
        even_match,
    )
}

fn clxcon_planes_match(idx: u8, clxcon: u16, clxcon2: u16, first_plane: usize) -> bool {
    let mut matches = true;
    // Every CLXCON/CLXCON2-enabled plane participates in the match, not just
    // the planes the display currently fetches: a plane enabled beyond the BPU
    // count reads as 0 and still gates the match (vAmiga checkS2PCollisions
    // compares `(dBuffer & enbp) == (mvbp & enbp)` over all six/eight planes).
    // Regression: Denise/Sprites/collision/sprcoll* set CLXCON with match bits
    // for absent planes over a low-plane-count playfield.
    for plane in (first_plane..8).step_by(2) {
        // Planes 1-6 take their enable/match bits from CLXCON; the AGA
        // planes 7-8 from CLXCON2 (ENBP7/ENBP8 in bits 6-7, MVBP7/MVBP8 in
        // bits 0-1).
        let (enabled, desired) = if plane < 6 {
            (clxcon & (1 << (6 + plane)) != 0, clxcon & (1 << plane) != 0)
        } else {
            (
                clxcon2 & (1 << plane) != 0,
                clxcon2 & (1 << (plane - 6)) != 0,
            )
        };
        if !enabled {
            continue;
        }
        let actual = idx & (1 << plane) != 0;
        matches &= desired == actual;
    }
    matches
}

fn record_generated_playfield_collision_pixel(
    playfield_mask: &mut [u8],
    collision_pixels: &mut [CollisionPixel],
    clxdat: &mut u16,
    fb_idx: usize,
    sample: DeniseBitplaneSample,
    control: ControlState,
) {
    let collision = collision_pixel(
        sample.idx,
        control.clxcon,
        control.clxcon2,
        control.dual_playfield(),
    );
    let pf_mask = collision.playfield_mask();
    if pf_mask != 0 {
        playfield_mask[fb_idx] = pf_mask;
    }
    collision_pixels[fb_idx] = collision;
    *clxdat |= collision.clxdat_bits();
}

#[cfg_attr(not(test), allow(dead_code))]
fn render_manual_bpl_segments(
    segments: &[ManualBplSegment],
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    collision_pixels: &mut [CollisionPixel],
    clxdat: &mut u16,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
) {
    let dma_output_start_x_by_line = vec![None; base_controls.len()];
    render_manual_bpl_segments_with_visible_line0(
        segments,
        fb,
        playfield_mask,
        collision_pixels,
        clxdat,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        &dma_output_start_x_by_line,
        PAL_VISIBLE_LINE0,
        0.0,
        0,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_manual_bpl_segments_with_visible_line0(
    segments: &[ManualBplSegment],
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    collision_pixels: &mut [CollisionPixel],
    clxdat: &mut u16,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    dma_output_start_x_by_line: &[Option<usize>],
    visible_line0: i32,
    emulated_seconds: f64,
    emulated_frames: u64,
) {
    let mut ham_select_pixels = Vec::new();
    let mut sprite_subpixels = SpriteSubpixelState::from_collapsed(fb, playfield_mask);
    render_manual_bpl_segments_with_visible_line0_and_scratch(
        segments,
        fb,
        playfield_mask,
        &mut sprite_subpixels,
        collision_pixels,
        clxdat,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        dma_output_start_x_by_line,
        &[],
        &mut ham_select_pixels,
        visible_line0,
        emulated_seconds,
        emulated_frames,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_manual_bpl_segments_with_visible_line0_and_scratch(
    segments: &[ManualBplSegment],
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    clxdat: &mut u16,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    dma_output_start_x_by_line: &[Option<usize>],
    captured_open_rows: &[bool],
    ham_select_pixels: &mut Vec<u8>,
    visible_line0: i32,
    emulated_seconds: f64,
    emulated_frames: u64,
) {
    if segments.is_empty() {
        return;
    }
    ham_select_pixels.resize(fb.len(), 0);
    ham_select_pixels.fill(0);
    for seg in segments {
        if seg.line >= base_controls.len() {
            continue;
        }
        let mut ham_color = manual_bpl_ham_seed_color(
            seg,
            fb,
            base_palettes,
            palette_segments,
            base_controls,
            control_segments,
        );
        let mut ham_select = manual_bpl_ham_seed_select(seg, ham_select_pixels);
        let beam_y = visible_line0 + seg.line as i32;
        let diag = manual_bpl_pixel_diag_spec().filter(|spec| {
            spec.beam_y == beam_y && emulated_seconds >= spec.after && emulated_seconds < spec.until
        });
        draw_manual_bpl_word(
            seg,
            fb,
            playfield_mask,
            sprite_subpixels,
            collision_pixels,
            clxdat,
            base_palettes,
            palette_segments,
            base_controls,
            control_segments,
            dma_output_start_x_by_line,
            captured_open_rows.get(seg.line).copied().unwrap_or(false),
            &mut ham_color,
            &mut ham_select,
            ham_select_pixels,
            visible_line0,
            emulated_seconds,
            emulated_frames,
            diag,
        );
    }
}

fn manual_bpl_ham_seed_color(
    seg: &ManualBplSegment,
    fb: &[u32],
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
) -> u32 {
    if seg.line >= base_controls.len() {
        return seg.palette.rgb24(0) & 0x00ff_ffff;
    }
    let sample_x = seg.x.clamp(0, FB_WIDTH.saturating_sub(1) as i32) as usize;
    let control = control_at_x(
        base_controls[seg.line],
        &control_segments[seg.line],
        sample_x,
    );
    if !control.ham() {
        return seg.palette.rgb24(0) & 0x00ff_ffff;
    }
    if seg.x <= 0 {
        return palette_at_x(base_palettes[seg.line], &palette_segments[seg.line], 0).rgb24(0)
            & 0x00ff_ffff;
    }
    let previous_x = (seg.x - 1).min(FB_WIDTH.saturating_sub(1) as i32) as usize;
    let out_w = FB_WIDTH * active_canvas_scale();
    rgba8_to_rgb24(fb[seg.line * out_w + previous_x * active_canvas_scale()])
}

fn manual_bpl_ham_seed_select(seg: &ManualBplSegment, ham_select_pixels: &[u8]) -> u8 {
    if (seg.line + 1) * FB_WIDTH > ham_select_pixels.len() || seg.x <= 0 {
        return 0;
    }
    let previous_x = (seg.x - 1).min(FB_WIDTH.saturating_sub(1) as i32) as usize;
    ham_select_pixels[seg.line * FB_WIDTH + previous_x]
}

fn draw_manual_bpl_word(
    seg: &ManualBplSegment,
    fb: &mut [u32],
    playfield_mask: &mut [u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    clxdat: &mut u16,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    dma_output_start_x_by_line: &[Option<usize>],
    captured_open: bool,
    ham_color: &mut u32,
    ham_select: &mut u8,
    ham_select_pixels: &mut [u8],
    visible_line0: i32,
    emulated_seconds: f64,
    emulated_frames: u64,
    diag: Option<PixelDiagSpec>,
) {
    const MANUAL_BPL_WORD_BITS: usize = 16;
    const MAX_BPLCON1_DELAY: usize = 15;
    const MAX_MANUAL_BPL_NATIVE_SAMPLES: usize = MANUAL_BPL_WORD_BITS + MAX_BPLCON1_DELAY;

    let shifter = DeniseManualBitplaneShifter::new(seg.planes, MANUAL_BPL_WORD_BITS);
    let dma_clip_x = manual_bpl_dma_clip_x(
        seg,
        base_controls[seg.line],
        &control_segments[seg.line],
        dma_output_start_x_by_line.get(seg.line).copied().flatten(),
    );
    let mut x_cursor = seg.x;
    let mut native_idx = 0usize;
    while native_idx < MAX_MANUAL_BPL_NATIVE_SAMPLES {
        let source_sample_x = x_cursor.clamp(0, FB_WIDTH.saturating_sub(1) as i32) as usize;
        let source_control = control_at_x(
            base_controls[seg.line],
            &control_segments[seg.line],
            source_sample_x,
        );
        let pixel_repeat = source_control.framebuffer_pixel_repeat();
        let native_step = source_control.native_samples_per_framebuffer_pixel();
        let Some(left_sample) = shifter.sample(source_control, native_idx) else {
            x_cursor += pixel_repeat as i32;
            native_idx += native_step;
            continue;
        };
        let right_sample = source_control.shres().then(|| {
            shifter
                .sample(source_control, native_idx + 1)
                .unwrap_or_default()
        });
        let sample = right_sample
            .map(|right| shres_composite_sample(left_sample, right))
            .unwrap_or(left_sample);
        let source_palette = palette_at_x(
            base_palettes[seg.line],
            &palette_segments[seg.line],
            source_sample_x,
        );
        let visible_sample = (0..pixel_repeat).any(|dx| {
            let x = x_cursor + dx as i32;
            if !(0..FB_WIDTH as i32).contains(&x) {
                return false;
            }
            let x = x as usize;
            if dma_clip_x.is_some_and(|dma_x| x >= dma_x) {
                return false;
            }
            let pixel_control =
                control_at_x(base_controls[seg.line], &control_segments[seg.line], x);
            let (window_x_start, window_x_stop) = pixel_control.display_window_x();
            (captured_open || pixel_control.display_window_contains_line(seg.line, visible_line0))
                && x >= window_x_start
                && x < window_x_stop
        });
        if !visible_sample {
            if !source_control.shres() {
                *ham_color = source_palette.rgb24(0) & 0x00ff_ffff;
                *ham_select = 0;
            }
            x_cursor += pixel_repeat as i32;
            native_idx += native_step;
            continue;
        }
        let ham_before = *ham_color;
        // Debugger layer isolation masks the colour-resolution index only;
        // `sample.idx` stays true for the collision recording below.
        let plane_mask = active_debug_plane_mask();
        let masked_idx = sample.idx & plane_mask;
        let output_idx = if source_control.hold_and_modify() {
            *ham_select
        } else {
            masked_idx
        };
        let (source_output, manual_shres_pair) = if source_control.shres() {
            let right_sample = right_sample.expect("SHRES right sample");
            let (left_out, right_out) = if source_control.ecs_denise_shres_pairs_pixels() {
                // A manual word starts on a lo-res pixel of its own grid.
                let base = native_idx & !3;
                let group = std::array::from_fn(|i| {
                    shifter
                        .sample(source_control, base + i)
                        .unwrap_or_default()
                        .idx
                        & plane_mask
                });
                ecs_denise_shres_pair_outputs(
                    &source_palette,
                    group,
                    [left_sample.idx & plane_mask, right_sample.idx & plane_mask],
                )
            } else {
                denise_shres_playfield_output_pair(
                    source_control,
                    &source_palette,
                    left_sample.idx & plane_mask,
                    right_sample.idx & plane_mask,
                    ham_color,
                )
            };
            (
                blend_shres_outputs(left_out, right_out),
                Some((left_out, right_out)),
            )
        } else {
            let output =
                denise_playfield_output(source_control, &source_palette, output_idx, ham_color);
            *ham_select = masked_idx;
            (output, None)
        };
        let canvas_scale = active_canvas_scale();
        let out_w = FB_WIDTH * canvas_scale;
        for dx in 0..pixel_repeat {
            let x = x_cursor + dx as i32;
            if !(0..FB_WIDTH as i32).contains(&x) {
                continue;
            }
            let x = x as usize;
            if dma_clip_x.is_some_and(|dma_x| x >= dma_x) {
                continue;
            }
            let pixel_control =
                control_at_x(base_controls[seg.line], &control_segments[seg.line], x);
            let (window_x_start, window_x_stop) = pixel_control.display_window_x();
            if !(captured_open
                || pixel_control.display_window_contains_line(seg.line, visible_line0))
                || x < window_x_start
                || x >= window_x_stop
            {
                continue;
            }
            let fb_idx = seg.line * FB_WIDTH + x;
            let pixel_palette =
                palette_at_x(base_palettes[seg.line], &palette_segments[seg.line], x);
            record_generated_playfield_collision_pixel(
                playfield_mask,
                collision_pixels,
                clxdat,
                fb_idx,
                sample,
                pixel_control,
            );
            if let Some(right_sample) = right_sample {
                let left_collision = collision_pixel(
                    left_sample.idx,
                    pixel_control.clxcon,
                    pixel_control.clxcon2,
                    pixel_control.dual_playfield(),
                );
                let right_collision = collision_pixel(
                    right_sample.idx,
                    pixel_control.clxcon,
                    pixel_control.clxcon2,
                    pixel_control.dual_playfield(),
                );
                sprite_subpixels.playfield_masks[fb_idx] = [
                    left_collision.playfield_mask(),
                    right_collision.playfield_mask(),
                ];
            } else {
                sprite_subpixels.playfield_masks[fb_idx] = [playfield_mask[fb_idx]; 2];
            }
            if !source_control.shres() {
                ham_select_pixels[fb_idx] = masked_idx;
            }
            if let Some(spec) = diag {
                if x >= spec.x_start
                    && x < spec.x_stop
                    && (x - spec.x_start).is_multiple_of(spec.step)
                {
                    let beam_y = visible_line0 + seg.line as i32;
                    log::info!(
                        "manual-bpl-pixel secs={emulated_seconds:.4} frame={emulated_frames} y={beam_y} x={x} seg_x={} native={} idx={:#04X} output_idx={:#04X} ham_before={:#08X} ham_after={:#08X} color={:#08X} latch={:#06X} bplcon0={:#06X} bplcon1={:#06X} win={:?}",
                        seg.x,
                        native_idx,
                        sample.idx,
                        output_idx,
                        ham_before & 0x00FF_FFFF,
                        *ham_color & 0x00FF_FFFF,
                        source_output.color & 0x00FF_FFFF,
                        source_output.color_latch,
                        source_control.bplcon0,
                        source_control.bplcon1,
                        source_control.display_window_x(),
                    );
                }
            }
            let (pixel_color, pixel_color_latch) =
                if source_control.shres() || source_control.hold_and_modify() {
                    (source_output.color, source_output.color_latch)
                } else if source_control.aga() {
                    // Re-resolve against the palette at this x so mid-line
                    // palette diffs land, mirroring the pre-AGA arms below.
                    let mut pixel_ham = *ham_color;
                    let output = denise_aga_playfield_output(
                        source_control,
                        &pixel_palette,
                        masked_idx,
                        &mut pixel_ham,
                    );
                    (output.color, output.color_latch)
                } else if masked_idx == 0 {
                    (
                        rgb12_to_rgb24(color_rgb12(pixel_palette[0])),
                        pixel_palette[0],
                    )
                } else if source_control.dual_playfield() {
                    let (_, color_idx) = dual_playfield_pixel(masked_idx, source_control);
                    let color_latch = pixel_palette.get(color_idx).copied().unwrap_or(0);
                    (rgb12_to_rgb24(color_rgb12(color_latch)), color_latch)
                } else {
                    (
                        rgb12_to_rgb24(palette_index_to_rgb12(
                            &pixel_palette,
                            masked_idx,
                            source_control.extra_half_brite(),
                        )),
                        pixel_palette[(masked_idx as usize) & 0x1F],
                    )
                };
            *ham_color = pixel_color;
            let out_base = seg.line * out_w + x * canvas_scale;
            if let (Some((left_out, right_out)), Some(right_sample)) =
                (manual_shres_pair, right_sample)
            {
                let left_transparent = pixel_control.genlock_transparent(
                    left_out.color_latch,
                    Some(left_sample),
                    false,
                );
                let right_transparent = pixel_control.genlock_transparent(
                    right_out.color_latch,
                    Some(right_sample),
                    false,
                );
                let pair = [
                    rgb24_to_rgba8_alpha(left_out.color, !left_transparent),
                    rgb24_to_rgba8_alpha(right_out.color, !right_transparent),
                ];
                sprite_subpixels.pixels[fb_idx] = pair;
                sprite_subpixels.set_source(
                    fb_idx,
                    [
                        pixel_source_for_playfield(left_out.pf_mask),
                        pixel_source_for_playfield(right_out.pf_mask),
                    ],
                );
                if canvas_scale == 2 {
                    fb[out_base..out_base + 2].copy_from_slice(&pair);
                } else {
                    fb[out_base] = rgba8_blend_halves(pair[0], pair[1]);
                }
                continue;
            }
            let transparent =
                pixel_control.genlock_transparent(pixel_color_latch, Some(sample), false);
            let pixel = rgb24_to_rgba8_alpha(pixel_color, !transparent);
            sprite_subpixels.pixels[fb_idx] = [pixel; 2];
            sprite_subpixels.set_source(
                fb_idx,
                [pixel_source_for_playfield(source_output.pf_mask); 2],
            );
            fb[out_base..out_base + canvas_scale].fill(pixel);
        }
        x_cursor += pixel_repeat as i32;
        native_idx += native_step;
    }
}

fn read_chip_word_wrapping(ram: &[u8], addr: u32) -> u16 {
    let mask = ram.len() - 1;
    let a = addr as usize & mask;
    u16::from_be_bytes([ram[a], ram[(a + 1) & mask]])
}

fn ddf_register_mask(revision: AgnusRevision) -> u16 {
    if matches!(revision, AgnusRevision::Ocs) {
        0x00FC
    } else {
        0x00FE
    }
}

fn effective_ddf_start_hpos_raw(revision: AgnusRevision, hires: bool, raw: u16) -> u16 {
    let _ = hires;
    raw & ddf_register_mask(revision)
}

fn effective_ddf_stop_hpos(revision: AgnusRevision, hires: bool, raw: u16) -> u16 {
    let _ = hires;
    raw & ddf_register_mask(revision)
}

fn effective_ddf_start_hpos(revision: AgnusRevision, hires: bool, raw: u16) -> u16 {
    let start = effective_ddf_start_hpos_raw(revision, hires, raw);
    // A DDFSTRT below the hardwired start window ($18) is NOT clamped: the
    // comparator match position anchors the fetch grid at its raw value
    // whenever the sequencer arms a run at all (the SHW latch can survive
    // from the previous line), so word counts and picture placement stay
    // linear in the raw register (vAmigaTS Agnus/DDF oldhwstop3/4 photos).
    start.min(BITPLANE_DDF_HARD_STOP)
}

/// Colour clock at which the bitplane fetch run armed by `raw` DDFSTRT
/// begins. An ECS Agnus or AGA Alice comparator match below the hardwired
/// start window ($18) only latches BPHSTART: the run starts when SHW rises
/// at $18, and SHW drops at every line end there, so such a run sits on the
/// $18 unit phase on every line, not on the register's (vAmiga's ECS
/// sequencer path, which AGA takes; `chipset::ddf_sequencer` walks the same).
/// OCS keeps the raw comparator anchor: its surviving SHW latch arms the run
/// at the match itself (see `effective_ddf_start_hpos`).
fn ddf_run_start_hpos(revision: AgnusRevision, hires: bool, raw: u16) -> u16 {
    let start = effective_ddf_start_hpos(revision, hires, raw);
    if matches!(revision, AgnusRevision::Ocs) {
        start
    } else {
        start.max(BITPLANE_DDF_HARD_START)
    }
}

fn effective_ddf_window(
    revision: AgnusRevision,
    hires: bool,
    ddfstrt: u16,
    ddfstop: u16,
    harddis: bool,
) -> Option<(u16, u16)> {
    let (hard_start, hard_stop) = ddf_hard_bounds(harddis);
    let start = effective_ddf_start_hpos_raw(revision, hires, ddfstrt);
    let mut stop = effective_ddf_stop_hpos(revision, hires, ddfstop);
    if start == 0 || start > hard_stop {
        return None;
    }
    // A DDFSTOP match before the start finds no run to stop; the run DDFSTRT
    // starts ends at the hardwired stop (see
    // `agnus::effective_bitplane_ddf_window`, including its two-run TODO).
    if stop < start || (matches!(revision, AgnusRevision::Ocs) && stop == start) {
        stop = hard_stop;
    }
    // OCS keeps a DDFSTRT below $18 at its raw fetch-grid position (see
    // `effective_ddf_start_hpos`). On an ECS Agnus or AGA Alice such a match
    // only latches BPHSTART and the run starts at SHW ($18, see
    // `ddf_run_start_hpos`), so its words count from there, as the bus
    // fetches them.
    let start = if matches!(revision, AgnusRevision::Ocs) {
        start
    } else {
        start.max(hard_start)
    };
    let stop = stop.min(hard_stop);
    (stop >= start).then_some((start, stop))
}

mod diag;
mod fetch;
mod output;
mod sprite;

use diag::*;
use fetch::*;
use output::*;
use sprite::*;

#[cfg(test)]
mod tests;
