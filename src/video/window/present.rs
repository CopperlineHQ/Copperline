// SPDX-License-Identifier: GPL-3.0-or-later

//! Presentation path: render-worker output to presentation buffer, GPU
//! texture scaling, present-frame copies (window and TV aperture), the
//! TV overscan mask, recentring, and PNG capture. Split out of
//! `window.rs` for size; same module family, full access to the
//! parent's private items.

use super::*;
use crate::config::{Tint, TvCentre};
use pixels::raw_window_handle::{HasWindowHandle, RawWindowHandle};

// The pure post-render helpers live in `video/present_common.rs` so headless
// consumers can present frames without the winit frontend; re-exported here so
// the rest of the window module family keeps its unqualified names.
pub(super) use crate::video::present_common::*;

#[derive(Clone, Copy, PartialEq, Eq)]
struct RepeatedPresentationSettings {
    h_shift: usize,
    overscan: Overscan,
    deinterlace: bool,
    native_rows: Option<usize>,
}

#[derive(Clone, Copy)]
struct RepeatedPresentationMetadata {
    present_rows: usize,
    present_width: usize,
    tv_aperture: TvApertureFrame,
    programmable: bool,
    content_rect: Option<bitplane::ContentRect>,
    placement: FieldPlacement,
    horizontal_repeat: usize,
    native: Option<NativeGlassFrame>,
}

/// Exact previous-frame detector owned by the render worker. The bitplane
/// detector compares every pixel-affecting captured input; this wrapper also
/// covers the frontend presentation settings and retains the dimensions that
/// accompany a reused buffer.
#[derive(Default)]
pub(super) struct RepeatedPresentationCache {
    detector: bitplane::RepeatedFrameDetector,
    settings: Option<RepeatedPresentationSettings>,
    metadata: Option<RepeatedPresentationMetadata>,
}

impl RepeatedPresentationCache {
    fn can_reuse(
        &self,
        input: &bitplane::RenderInput,
        settings: RepeatedPresentationSettings,
        phosphor: f32,
    ) -> Option<RepeatedPresentationMetadata> {
        // Phosphor deliberately changes the presented pixels on every field
        // while its trail converges. Interlace is rejected by the bitplane
        // detector because the deinterlacer's opposite field is history.
        (phosphor == 0.0 && self.settings == Some(settings) && self.detector.can_reuse(input))
            .then_some(self.metadata)
            .flatten()
    }

    fn note_rendered(
        &mut self,
        input: &bitplane::RenderInput,
        result: &mut bitplane::RenderResult,
        settings: RepeatedPresentationSettings,
        phosphor: f32,
        metadata: RepeatedPresentationMetadata,
    ) {
        if phosphor == 0.0 {
            self.detector.note_rendered(input, result);
            self.settings = Some(settings);
            self.metadata = Some(metadata);
        } else {
            self.clear();
        }
    }

    fn should_track_read_dependencies(
        &self,
        input: &bitplane::RenderInput,
        settings: RepeatedPresentationSettings,
        phosphor: f32,
    ) -> bool {
        phosphor == 0.0
            && self.settings == Some(settings)
            && self.detector.should_track_read_dependencies(input)
    }

    pub(super) fn clear(&mut self) {
        self.detector.clear();
        self.settings = None;
        self.metadata = None;
    }
}

pub(super) fn render_job_to_presentation(
    job: RenderJob,
    fb: &mut [u32],
    deinterlacer: &mut Deinterlacer,
    native_glass: &mut NativeGlassBuilder,
    repeated_frame_cache: &mut RepeatedPresentationCache,
) -> RenderWorkerResult {
    let RenderJob {
        generation,
        input,
        h_shift,
        overscan,
        deinterlace,
        phosphor,
        native_rows,
        mut presentation_fb,
        mut native_fb,
    } = job;
    deinterlacer.set_deinterlace(deinterlace);
    deinterlacer.set_phosphor(phosphor);
    let settings = RepeatedPresentationSettings {
        h_shift,
        overscan,
        deinterlace,
        native_rows,
    };
    if let Some(metadata) = repeated_frame_cache.can_reuse(&input, settings, phosphor) {
        return RenderWorkerResult {
            generation,
            emulated_frame: input.emulated_frames(),
            timing: VideoRenderFrameTiming::default(),
            reused_previous: true,
            presentation_fb,
            present_rows: metadata.present_rows,
            present_width: metadata.present_width,
            tv_aperture: metadata.tv_aperture,
            programmable: metadata.programmable,
            content_rect: metadata.content_rect,
            placement: metadata.placement,
            horizontal_repeat: metadata.horizontal_repeat,
            native_fb,
            native: metadata.native,
            input,
        };
    }

    let mut render_result =
        if repeated_frame_cache.should_track_read_dependencies(&input, settings, phosphor) {
            bitplane::render_from_input_tracking_reuse(&input, fb)
        } else {
            bitplane::render_from_input(&input, fb)
        };
    let geometry = input.geometry();
    let canvas_scale = input.canvas_scale();
    let canvas_width = FB_WIDTH * canvas_scale;
    let visible_start_vpos = input.visible_start_vpos();
    let base = input.render_base();
    // The native glass reads the field before the post-process pass
    // resamples it in place.
    let native = native_glass.build(
        fb,
        FieldPlacement::for_field(
            geometry,
            canvas_scale,
            fb.len() / canvas_width,
            input.presentation_h_window(),
            input.presentation_v_window(),
            visible_start_vpos,
            h_shift,
        ),
        NativeGlassRequest {
            canvas_rows: native_rows,
            lace: base.bplcon0 & 0x0004 != 0,
            long_field: base.long_field,
            deinterlace,
            phosphor,
        },
        render_result.content_rect,
        &mut native_fb,
    );
    let placement = post_process_rendered_field(
        fb,
        geometry,
        canvas_scale,
        input.presentation_h_window(),
        input.presentation_v_window(),
        visible_start_vpos,
        h_shift,
        overscan,
    );
    let (present_rows, present_width) = deinterlacer.present_field_into(
        fb,
        placement.rows,
        canvas_width,
        base.bplcon0 & 0x0004 != 0,
        base.long_field,
        !geometry.programmable,
        &mut presentation_fb,
    );
    let content_rect = render_result
        .content_rect
        .and_then(|rect| placement.content_rect(rect, present_rows));
    let metadata = RepeatedPresentationMetadata {
        present_rows,
        present_width,
        tv_aperture: standard_tv_aperture_frame(geometry, present_rows, &base),
        programmable: geometry.programmable,
        content_rect,
        placement,
        horizontal_repeat: if overscan == Overscan::Smart && !geometry.programmable {
            content_horizontal_repeat(&presentation_fb, present_width, present_rows, content_rect)
        } else {
            1
        },
        native,
    };
    repeated_frame_cache.note_rendered(&input, &mut render_result, settings, phosphor, metadata);
    RenderWorkerResult {
        generation,
        emulated_frame: input.emulated_frames(),
        timing: render_result.timing,
        reused_previous: false,
        presentation_fb,
        present_rows,
        present_width,
        tv_aperture: metadata.tv_aperture,
        programmable: metadata.programmable,
        content_rect,
        placement,
        horizontal_repeat: metadata.horizontal_repeat,
        native_fb,
        native,
        input,
    }
}

/// A frame's native glass (`FieldPlacement::native_glass`) as the window
/// presents it: the buffer's dimensions, the placement that built it, and
/// the content envelope followed onto it. The pixels travel beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NativeGlassFrame {
    pub(super) rows: usize,
    pub(super) width: usize,
    pub(super) placement: FieldPlacement,
    pub(super) content_rect: Option<bitplane::ContentRect>,
}

impl NativeGlassFrame {
    /// The glass's rect on the window canvas, `(x, y, w, h)` in canvas
    /// pixels: hi-res columns, and the buffer's rows one to one (the
    /// buffer is the canvas's height).
    pub(super) fn canvas_glass_rect(&self) -> Option<(usize, usize, usize, usize)> {
        let pitch = self.placement.canvas_scale();
        let (x, y, w, h) = self.placement.native_glass_rect(self.rows)?;
        Some((x / pitch, y, w / pitch, h))
    }

    /// The shape the integer window draws this glass's pixels at: one
    /// that has the glass fill the picture shape the pixel aspect gives
    /// the resampled canvas (4:3 for the tv aspect, the square canvas's
    /// own shape for the square one).
    pub(super) fn par(&self) -> (u32, u32) {
        let target_rows = crate::video::capture_height();
        self.placement
            .native_glass_par(self.rows, (FB_WIDTH, target_rows))
            .unwrap_or((1, 1))
    }
}

/// How a frame's native glass is asked for: the window canvas's rows
/// (`None` when the window draws no native glass) and the field's scan
/// and deinterlacer settings.
#[derive(Clone, Copy)]
pub(super) struct NativeGlassRequest {
    pub(super) canvas_rows: Option<usize>,
    pub(super) lace: bool,
    pub(super) long_field: bool,
    pub(super) deinterlace: bool,
    pub(super) phosphor: f32,
}

/// Builds a programmable field's native glass for the integer window,
/// beside the resampled presentation buffer that captures keep using: the
/// placed field and the deinterlacer that presents it. That deinterlacer
/// is the glass's own, since it weaves the field's native columns, and
/// its history drops whenever a frame goes without a native glass.
#[derive(Default)]
pub(super) struct NativeGlassBuilder {
    field: Vec<u32>,
    deinterlacer: Option<Deinterlacer>,
}

impl NativeGlassBuilder {
    /// Present the native glass of the field in `fb` (before the
    /// post-process pass resamples it), whose placement the post-process
    /// pass would take is `placement`, into `out`. `None` -- and `out`
    /// untouched -- when no native glass is asked for, the scan is
    /// standard, or the glass does not fit the canvas.
    pub(super) fn build(
        &mut self,
        fb: &[u32],
        placement: FieldPlacement,
        request: NativeGlassRequest,
        content: Option<bitplane::ContentRect>,
        out: &mut Vec<u32>,
    ) -> Option<NativeGlassFrame> {
        let Some(native) = request
            .canvas_rows
            .and_then(|rows| placement.native_glass(rows, request.lace))
        else {
            self.reset();
            return None;
        };
        place_native_glass(fb, &native, &mut self.field);
        let deinterlacer = self.deinterlacer.get_or_insert_with(|| {
            Deinterlacer::with_settings(request.deinterlace, request.phosphor)
        });
        deinterlacer.set_deinterlace(request.deinterlace);
        deinterlacer.set_phosphor(request.phosphor);
        let (rows, width) = deinterlacer.present_field_into(
            &self.field,
            native.rows,
            FB_WIDTH * native.canvas_scale(),
            request.lace,
            request.long_field,
            false,
            out,
        );
        Some(NativeGlassFrame {
            rows,
            width,
            placement: native,
            content_rect: content.and_then(|rect| native.content_rect(rect, rows)),
        })
    }

    /// Drop the deinterlacer's history: the next native glass starts a
    /// fresh stream.
    pub(super) fn reset(&mut self) {
        if let Some(deinterlacer) = self.deinterlacer.as_mut() {
            deinterlacer.reset_history();
        }
    }
}

/// Map a presentation-buffer content envelope (`src_rows` x `src_width`
/// pixels: the woven field of a standard scan, a programmable scan's
/// glass) into canvas coordinates -- the space of the texture's display
/// region -- by inverting the same row and column mapping
/// `copy_window_present_frame` used for this frame's branch. Returns
/// `(x, y, w, h)` in canvas pixels, or `None` when no canvas pixel shows
/// content (crop everything away and there is nothing to present).
///
/// The inversion scans the canvas axes against the copy's forward maps
/// rather than deriving closed forms: a few hundred iterations, run only
/// when autocrop is presenting, and immune to drifting out of agreement
/// with the copy it mirrors.
/// The presentation-buffer pixel logical canvas pixel (`x`, `y`) shows:
/// the display copy's forward maps ([`canvas_content_rect`] scans the
/// same ones) evaluated for one point. `None` for a canvas pixel that
/// shows no buffer pixel -- the tv canvas's side pads and bezel bands, or
/// a source row the centre nudge pushes off the buffer.
pub(super) fn canvas_source_point(
    x: usize,
    y: usize,
    src_rows: usize,
    src_width: usize,
    overscan: Overscan,
    tv_centre: TvCentre,
    tv_aperture_rows: Option<usize>,
    canvas_rows: usize,
) -> Option<(usize, usize)> {
    if x >= FB_WIDTH || y >= canvas_rows || src_rows == 0 || src_width == 0 {
        return None;
    }
    match tv_aperture_rows {
        Some(aperture_rows) if overscan.is_tv() => {
            let (x_off, y_off) = tv_centre_source_offset(tv_centre);
            let src_y = tv_aperture_source_row(y, canvas_rows, 1, aperture_rows)
                .map(|crop_y| (TV_PRESENT_SOURCE_Y + crop_y) as i32 + y_off)?;
            let square = canvas_rows == crate::video::PRESENT_HEIGHT_SQUARE;
            let src_x = if square {
                (TV_LIVE_PAD_X..TV_LIVE_PAD_X + TV_CAPTURED_WIDTH)
                    .contains(&x)
                    .then(|| TV_CAPTURED_SOURCE_X as i32 + x_off + (x - TV_LIVE_PAD_X) as i32)?
            } else {
                let s = (TV_CAPTURED_SOURCE_X as i64 + x_off as i64) * 256
                    + ((2 * x as i64 + 1) * (TV_CAPTURED_WIDTH as i64) * 256)
                        / (2 * FB_WIDTH as i64)
                    - 128;
                (s >> 8) as i32
            };
            ((0..src_width as i32).contains(&src_x) && (0..src_rows as i32).contains(&src_y))
                .then_some((src_x as usize, src_y as usize))
        }
        _ => {
            let src_y = screenshot::scaled_source_row(y, src_rows, canvas_rows);
            let src_x = (x * src_width / FB_WIDTH).min(src_width - 1);
            Some((src_x, src_y))
        }
    }
}

pub(super) fn canvas_content_rect(
    content: bitplane::ContentRect,
    src_rows: usize,
    src_width: usize,
    overscan: Overscan,
    tv_centre: TvCentre,
    tv_aperture_rows: Option<usize>,
    canvas_rows: usize,
) -> Option<(usize, usize, usize, usize)> {
    let (mut y_min, mut y_max) = (None, None);
    let (mut x_min, mut x_max) = (None, None);
    match tv_aperture_rows {
        Some(aperture_rows) if overscan.is_tv() => {
            let (x_off, y_off) = tv_centre_source_offset(tv_centre);
            for y in 0..canvas_rows {
                let src = tv_aperture_source_row(y, canvas_rows, 1, aperture_rows)
                    .map(|crop_y| (TV_PRESENT_SOURCE_Y + crop_y) as i32 + y_off)
                    .filter(|src| (content.y0 as i32..content.y1 as i32).contains(src));
                if src.is_some() {
                    y_min.get_or_insert(y);
                    y_max = Some(y);
                }
            }
            let square = canvas_rows == crate::video::PRESENT_HEIGHT_SQUARE;
            for x in 0..FB_WIDTH {
                let src = if square {
                    (TV_LIVE_PAD_X..TV_LIVE_PAD_X + TV_CAPTURED_WIDTH)
                        .contains(&x)
                        .then(|| TV_CAPTURED_SOURCE_X as i32 + x_off + (x - TV_LIVE_PAD_X) as i32)
                } else {
                    // The glass resample's source centre for this canvas
                    // column (`tv_glass_sample`'s 8.8 sample point).
                    let s = (TV_CAPTURED_SOURCE_X as i64 + x_off as i64) * 256
                        + ((2 * x as i64 + 1) * (TV_CAPTURED_WIDTH as i64) * 256)
                            / (2 * FB_WIDTH as i64)
                        - 128;
                    Some((s >> 8) as i32)
                };
                if src.is_some_and(|src| (content.x0 as i32..content.x1 as i32).contains(&src)) {
                    x_min.get_or_insert(x);
                    x_max = Some(x);
                }
            }
        }
        _ => {
            for y in 0..canvas_rows {
                let src = screenshot::scaled_source_row(y, src_rows, canvas_rows);
                if (content.y0..content.y1).contains(&src) {
                    y_min.get_or_insert(y);
                    y_max = Some(y);
                }
            }
            // The plain copy keeps the classic canvas's columns as they
            // are and folds a wider (35 ns) canvas onto them by nearest
            // sample: canvas column x reads source column
            // x * src_width / FB_WIDTH, so a content column lands on the
            // canvas column that far back. Inclusive at both ends -- the
            // crop must never cut a content column, whichever of a
            // group's sources the texture scale in force samples.
            let src_width = src_width.max(1);
            let canvas_x = |x: usize| (x * FB_WIDTH / src_width).min(FB_WIDTH - 1);
            x_min = Some(canvas_x(content.x0));
            x_max = Some(canvas_x(content.x1.saturating_sub(1)));
        }
    }
    let (x0, x1, y0, y1) = (x_min?, x_max?, y_min?, y_max?);
    Some((x0, y0, x1 + 1 - x0, y1 + 1 - y0))
}

pub(super) fn presentation_pixels_equal(
    current: &[u32],
    current_rows: usize,
    current_width: usize,
    next: &[u32],
    next_rows: usize,
    next_width: usize,
) -> bool {
    if current_rows != next_rows || current_width != next_width {
        return false;
    }
    let Some(active) = next_rows.checked_mul(next_width) else {
        return false;
    };
    match (current.get(..active), next.get(..active)) {
        (Some(current), Some(next)) => current == next,
        _ => false,
    }
}

pub(super) fn log_frame_dump_metadata(index: u32, emu: &Emulator) {
    let bus = emu.bus();
    let base = bus.frame_render_base();
    let events = bus.frame_render_events();
    let captured_rows = bus
        .frame_captured_bitplane_rows()
        .iter()
        .filter(|row| row.is_some())
        .count();
    let mut cpu_colors = 0usize;
    let mut copper_colors = 0usize;
    let mut control_events = 0usize;
    for event in events {
        let off = event.offset & 0x01FE;
        if matches!(off, 0x180..=0x1BE) {
            match event.source {
                BeamWriteSource::Cpu => cpu_colors += 1,
                BeamWriteSource::Copper => copper_colors += 1,
            }
        }
        if matches!(off, 0x100 | 0x102 | 0x104) {
            control_events += 1;
        }
    }
    info!(
        "frame-meta idx={} emu_frame={} emu_secs={:.3} pc={:#08X} beam=({}, {}) dmacon={:#06X} bplcon0={:#06X} bplcon1={:#06X} bplcon2={:#06X} bplpt={:06X?} sprpt={:06X?} sprctl={:04X?} bplmod=({},{}) ddf=({:#05X},{:#05X}) diw=({:#06X},{:#06X}) base_pal={:03X?} events={} cpu_colors={} copper_colors={} controls={} captured_rows={}",
        index,
        bus.emulated_frames(),
        bus.emulated_seconds(),
        emu.machine.pc(),
        bus.agnus.vpos,
        bus.agnus.hpos,
        base.dmacon,
        base.bplcon0,
        base.bplcon1,
        base.bplcon2,
        base.bplpt,
        base.sprpt,
        base.sprctl,
        base.bpl1mod,
        base.bpl2mod,
        base.ddfstrt,
        base.ddfstop,
        base.diwstrt,
        base.diwstop,
        &base.palette.hi_words()[..16],
        events.len(),
        cpu_colors,
        copper_colors,
        control_events,
        captured_rows
    );
    if crate::envcfg::flag("COPPERLINE_DUMP_RENDER_META_VERBOSE") {
        let render_events: Vec<_> = events
            .iter()
            .map(|event| {
                (
                    event.vpos,
                    event.hpos,
                    event.offset & 0x01FE,
                    event.value,
                    event.source,
                )
            })
            .collect();
        info!(
            "frame-meta-events idx={} events={:03X?}",
            index, render_events
        );
        let color_events: Vec<_> = events
            .iter()
            .filter_map(|event| {
                let off = event.offset & 0x01FE;
                matches!(off, 0x180..=0x1BE).then_some((
                    event.vpos,
                    event.hpos,
                    off,
                    event.value & 0x0FFF,
                    event.source,
                ))
            })
            .collect();
        info!(
            "frame-meta-colors idx={} events={:03X?}",
            index, color_events
        );
        let setup_events: Vec<_> = events
            .iter()
            .filter_map(|event| {
                let off = event.offset & 0x01FE;
                matches!(
                    off,
                    0x08E | 0x090 | 0x092 | 0x094 | 0x100..=0x10A | 0x0E0..=0x0F7
                )
                .then_some((
                    event.vpos,
                    event.hpos,
                    off,
                    event.value,
                    event.source,
                ))
            })
            .collect();
        info!(
            "frame-meta-setup idx={} events={:03X?}",
            index, setup_events
        );
        let mut nonzero_ranges: [(Option<usize>, Option<usize>); 6] =
            std::array::from_fn(|_| (None, None));
        let mut row_shape_ranges: Vec<(usize, usize, usize, usize)> = Vec::new();
        for (y, row) in bus.frame_captured_bitplane_rows().iter().enumerate() {
            let Some(row) = row else {
                continue;
            };
            match row_shape_ranges.last_mut() {
                Some((_, end, nplanes, words_per_row))
                    if *end + 1 == y
                        && *nplanes == row.nplanes
                        && *words_per_row == row.words_per_row =>
                {
                    *end = y;
                }
                _ => row_shape_ranges.push((y, y, row.nplanes, row.words_per_row)),
            }
            for (plane, range) in nonzero_ranges.iter_mut().enumerate() {
                if row.planes[plane].iter().any(|word| *word != 0) {
                    if range.0.is_none() {
                        range.0 = Some(y);
                    }
                    range.1 = Some(y);
                }
            }
        }
        info!(
            "frame-meta-bitplanes idx={} nonzero_ranges={:?} row_shape_ranges={:?}",
            index, nonzero_ranges, row_shape_ranges
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::video) struct Rect {
    pub(in crate::video) x: usize,
    pub(in crate::video) y: usize,
    pub(in crate::video) w: usize,
    pub(in crate::video) h: usize,
}

/// Integer supersample factor for the backing texture at a given host DPI
/// scale factor. The texture is rendered at this multiple of the logical
/// FB_WIDTH x window-height size so a 2x display stays crisp.
pub(super) fn texture_scale_for_factor(scale_factor: f64) -> usize {
    (scale_factor.round() as usize).clamp(1, MAX_TEXTURE_SCALE)
}

/// The presentation plan for the emulator window: the supersample factor
/// its backing texture is rendered at, and the whole-canvas-pixel
/// multiple integer scaling draws it at (`None` for the smooth fit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PresentPlan {
    /// Supersample factor of the backing texture.
    pub(super) texture_scale: usize,
    /// Whole number of physical surface pixels per canvas pixel, or
    /// `None` for the smooth aspect fit.
    pub(super) multiple: Option<usize>,
}

impl PresentPlan {
    /// How the scaler pass resamples the texture for this plan.
    pub(super) fn filter(&self) -> scaler::ScaleFilter {
        match self.multiple {
            Some(_) => scaler::ScaleFilter::Nearest,
            None => scaler::ScaleFilter::SharpBilinear,
        }
    }
}

/// The presentation plan for a window, with the canvas size (in canvas
/// pixels) passed in: the pure form of [`plan_present_scaling`].
///
/// Smooth scaling supersamples by the rounded host DPI factor and fits
/// with the sharp-bilinear filter. Integer scaling instead takes the fit
/// in whole *canvas* pixels against the physical surface: the multiple
/// is the largest whole number of physical pixels per canvas pixel that
/// fits, and the scaler pass draws the picture at exactly that multiple.
/// Deriving the multiple from the fit rather than the DPI is what makes
/// every whole multiple reachable -- a Retina laptop tall enough for a
/// 3x picture but not a 4x one gets its 3x. The texture factor follows
/// the multiple up to `MAX_INTEGER_TEXTURE_SCALE`, which bounds the
/// texture and the per-frame present copy on very large displays; a
/// multiple past the cap is still drawn in full, because point-sampling
/// the replicated display region is exact whether or not the texture
/// factor divides the multiple (see `scaler`).
///
/// A surface smaller than the canvas has no whole multiple to offer
/// (drawing at 1x would crop), so it falls back to the smooth plan --
/// shrinking the picture beats cropping it.
pub(super) fn plan_present_scaling_for(
    integer_requested: bool,
    scale_factor: f64,
    surface: (u32, u32),
    canvas: (u32, u32),
) -> PresentPlan {
    if integer_requested && canvas.0 > 0 && canvas.1 > 0 {
        let fit = (surface.0 / canvas.0).min(surface.1 / canvas.1) as usize;
        if fit >= 1 {
            return PresentPlan {
                texture_scale: fit.min(MAX_INTEGER_TEXTURE_SCALE),
                multiple: Some(fit),
            };
        }
    }
    PresentPlan {
        texture_scale: texture_scale_for_factor(scale_factor),
        multiple: None,
    }
}

/// [`plan_present_scaling_for`] against the live canvas: `FB_WIDTH` by the
/// window height for the active pixel aspect and status-bar state.
pub(super) fn plan_present_scaling(
    integer_requested: bool,
    scale_factor: f64,
    surface: (u32, u32),
) -> PresentPlan {
    let plan = plan_present_scaling_for(
        integer_requested,
        scale_factor,
        surface,
        (FB_WIDTH as u32, window_present_height() as u32),
    );
    align_texture_scale(
        cap_texture_scale(plan, crate::video::hidpi_texture()),
        native_glass_pitch(),
    )
}

/// Native columns per canvas column of the glass the integer window
/// draws natively (`App::wanted_native_glass_pitch`): 2 for a 35 ns
/// canvas, 1 when it draws none. Main thread only, like the display
/// modes; the atomic only satisfies `static` safety.
static NATIVE_GLASS_PITCH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

pub(super) fn native_glass_pitch() -> usize {
    NATIVE_GLASS_PITCH.load(std::sync::atomic::Ordering::Relaxed)
}

pub(super) fn set_native_glass_pitch(pitch: usize) {
    NATIVE_GLASS_PITCH.store(pitch.max(1), std::sync::atomic::Ordering::Relaxed);
}

/// Keep the texture factor a whole multiple of `pitch`, the native
/// columns per canvas column of a natively drawn glass: the present copy
/// then gives every native column a whole number of texels, which a
/// nearest draw at a whole number of surface pixels per native column
/// reproduces exactly. A 35 ns glass at an odd factor would fold its
/// columns unevenly (or drop every other one at 1x), so its factor rounds
/// up to the next even one -- past `hidpi_texture`'s cap too, since that
/// canvas's own resolution is two texels per hi-res column.
pub(super) fn align_texture_scale(plan: PresentPlan, pitch: usize) -> PresentPlan {
    PresentPlan {
        texture_scale: plan.texture_scale.next_multiple_of(pitch.max(1)),
        ..plan
    }
}

/// Apply `[display] hidpi_texture`: off keeps the backing texture at
/// canvas resolution whatever the density or integer multiple asked for.
/// The multiple itself stands -- the scaler pass draws the 1x texture at
/// the same whole-number blocks, point-sampled, so integer scaling looks
/// the same; only the smooth fit's row selection coarsens.
pub(super) fn cap_texture_scale(plan: PresentPlan, hidpi: bool) -> PresentPlan {
    if hidpi {
        plan
    } else {
        PresentPlan {
            texture_scale: 1,
            ..plan
        }
    }
}

/// The emulator window's presentation layout: what part of the canvas
/// the display draw shows, where it and the chrome band land on the
/// surface, and how they are filtered. One function feeds the scaler
/// pass, the cursor mapping and the overlay anchors, so all three agree
/// by construction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PresentLayout {
    /// The canvas sub-rect the display draw samples, in logical canvas
    /// pixels `(x, y, w, h)`. The whole window canvas -- chrome included
    /// -- in the classic layout; the display region's sub-rect (an
    /// autocrop content rect, the TV aperture under per-axis integer
    /// scaling, or the full display rows for native RTG) in a sub-rect layout.
    pub(super) src_canvas: (usize, usize, usize, usize),
    /// Where that lands on the surface, physical pixels.
    pub(super) display_dst: (u32, u32, u32, u32),
    pub(super) filter: scaler::ScaleFilter,
    /// The chrome band's destination when the layout splits it from the
    /// display (a sub-rect layout: autocrop, per-axis integer scaling, RTG):
    /// the texture rows below `present_height` drawn across the surface
    /// bottom.
    pub(super) chrome_dst: Option<(u32, u32, u32, u32)>,
    /// The whole-number factors of the display draw, as surface pixels
    /// `(per canvas column, per field line)` -- a uniform multiple `m`
    /// is `(m, 2 * m)` -- or `None` when fitting smoothly or drawing the
    /// RTG board's native pixels rather than canvas pixels.
    pub(super) factors: Option<(usize, usize)>,
}

/// The sub-rect of the display region the display draw shows, and the
/// shape its canvas pixels are drawn at. `App::display_canvas_src`
/// derives it per frame; `None` there means the classic whole-canvas
/// letterbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DisplaySrc {
    /// The canvas sub-rect `(x, y, w, h)`, in logical canvas pixels of
    /// the display region.
    pub(super) rect: (usize, usize, usize, usize),
    /// The pixel aspect the rect's canvas pixels are drawn at, as the
    /// `(width, height)` of one canvas pixel in surface units: `(1, 1)`
    /// when the canvas already has the picture's shape (the tv canvas,
    /// or the square canvas under the square aspect), the glass ratio
    /// ([`glass_par`]) for the square canvas under the tv aspect, and a
    /// native pixel's shape for a natively placed glass (`native_pitch`).
    pub(super) par: (u32, u32),
    pub(super) horizontal_repeat: usize,
    /// Native columns per canvas column when the rect shows a
    /// programmable scan's natively placed glass (`NativeGlassFrame`),
    /// whose canvas rows are each a line of their own: the fit is then
    /// taken in native pixels (`native_glass_fit`), and `par` is a native
    /// pixel's shape. `None` for any other source.
    pub(super) native_pitch: Option<usize>,
}

/// The shape of one square-canvas pixel on the 4:3 glass, as a ratio
/// `(width, height)`: the tv aspect's own model, read back. The tv
/// canvas fits the TV aperture -- `TV_CAPTURED_WIDTH` columns by
/// `tv_aperture_rows` woven rows -- onto the `FB_WIDTH` x
/// `PRESENT_HEIGHT_TV` glass (`tv_glass_sample`, `tv_aperture_source_row`),
/// so each captured column widens by FB_WIDTH / TV_CAPTURED_WIDTH and
/// each woven row by PRESENT_HEIGHT_TV / rows; the full-overscan canvas
/// puts the whole `present_rows`-row field on the same glass. PAL lands
/// at 1.078 (a shade over the textbook 16:15), NTSC at 0.854 (6:7, a
/// shade over the textbook 5:6): the aperture keeps a little less of the
/// line than of the field, so both come out a few per cent wider than
/// the window-fills-the-glass figures.
pub(super) fn glass_par(
    overscan: Overscan,
    tv_aperture_rows: Option<usize>,
    present_rows: usize,
) -> (u32, u32) {
    match tv_aperture_rows {
        Some(rows) if overscan.is_tv() => (
            (FB_WIDTH * rows) as u32,
            (crate::video::PRESENT_HEIGHT_TV * TV_CAPTURED_WIDTH) as u32,
        ),
        _ => (
            present_rows.max(1) as u32,
            crate::video::PRESENT_HEIGHT_TV as u32,
        ),
    }
}

/// The TV aperture's rect on the square canvas: the captured aperture's
/// columns between the black side pads, its rows between the bezel
/// bands `tv_aperture_source_row` centres a shorter aperture with. This
/// is the picture the tv canvas fills its whole glass with, so it is
/// what the per-axis draw shows when nothing tighter (an autocrop
/// content rect) is asked for.
pub(super) fn aperture_canvas_rect(tv_aperture_rows: usize) -> (usize, usize, usize, usize) {
    let rows = tv_aperture_rows.min(crate::video::PRESENT_HEIGHT_SQUARE);
    (
        TV_LIVE_PAD_X,
        (crate::video::PRESENT_HEIGHT_SQUARE - rows) / 2,
        TV_CAPTURED_WIDTH,
        rows,
    )
}

/// The layout for the current frame. `src` is the sub-rect of the
/// display region to show (an autocrop content rect, the TV aperture
/// under per-axis integer scaling) with the pixel shape to draw it at,
/// or `None` for the classic whole-canvas letterbox (both modes off or
/// suspended). An integer-scaled RTG frame fits its own native dimensions
/// instead of inheriting the chipset canvas's integer fit.
pub(super) fn main_present_layout(
    r: &Render,
    src: Option<DisplaySrc>,
    rtg: Option<(u32, u32)>,
) -> PresentLayout {
    if let Some(viewport) = r.debug_viewport {
        return debug_present_layout(viewport, integer_scaling_requested(), src, rtg);
    }
    let surface = (r.surface_size.0.max(1), r.surface_size.1.max(1));
    surface_present_layout(
        surface,
        r.window.scale_factor(),
        integer_scaling_requested(),
        src,
        rtg,
    )
}

/// Main-window layout without a host window, shared by rendering and input
/// and directly testable at physical surface sizes and DPI factors.
pub(super) fn surface_present_layout(
    surface: (u32, u32),
    scale_factor: f64,
    integer: bool,
    src: Option<DisplaySrc>,
    rtg: Option<(u32, u32)>,
) -> PresentLayout {
    let plan = plan_present_scaling(integer, scale_factor, surface);
    // The letterbox of the window's own canvas, which a smooth fit of the
    // tv aspect gives the glass's height rather than the texture's rows
    // (`window_canvas_height`).
    let window_rows = window_canvas_height();
    let classic = scaler::clip_rect_for(
        surface,
        (FB_WIDTH as u32, window_rows as u32),
        plan.multiple,
    );
    let src = src.filter(|src| src.rect.2 > 0 && src.rect.3 > 0);
    let rtg = rtg.filter(|&(w, h)| integer && w > 0 && h > 0);
    if src.is_none() && rtg.is_none() && window_rows == window_present_height() {
        return PresentLayout {
            src_canvas: (0, 0, FB_WIDTH, window_present_height()),
            display_dst: classic,
            filter: plan.filter(),
            chrome_dst: None,
            factors: plan.multiple.map(|m| (m, 2 * m)),
        };
    }
    // The chrome band keeps exactly the size and position the classic
    // letterbox gives it -- only bottom-anchored -- so toggling autocrop
    // resizes the picture, never the bar, and the band can never eat
    // more height than the crop gains (a surface-width bar on a 5K
    // fullscreen would be over 300 rows tall).
    let chrome_rows = window_present_height() - present_height();
    let chrome_dst = (chrome_rows > 0 && classic.3 > 0).then(|| {
        let h = ((u64::from(classic.3) * chrome_rows as u64 / window_rows.max(1) as u64) as u32)
            .clamp(1, surface.1);
        (classic.0, surface.1 - h, classic.2, h)
    });
    if let Some(native) = rtg {
        return integer_rtg_present_layout((0, 0, surface.0, surface.1), native, chrome_dst);
    }
    // With no sub-rect to show, the window's display rows differ from the
    // texture's (a smooth RTG frame under the tv aspect): the whole
    // display region is drawn at their shape.
    let src = src.unwrap_or_else(whole_display_src);
    if !integer && !crate::video::autocrop() && fills_window_glass(src) {
        // Without autocrop a smooth draw shows the whole glass -- the
        // square canvas under the tv aspect, its aperture or the whole
        // display region -- which is the classic letterbox's picture, so
        // it keeps that letterbox as the single draw it stands in for
        // did: the picture over the chrome, centred together, the bar
        // under the picture in a window taller than the glass. Autocrop
        // docks the band to the bottom instead, its menu-widened view
        // included, so opening a menu never moves the bar.
        let chrome_h = chrome_dst.map_or(0, |(_, _, _, h)| h);
        let picture_h = classic.3.saturating_sub(chrome_h).max(1);
        return PresentLayout {
            src_canvas: src.rect,
            display_dst: (classic.0, classic.1, classic.2, picture_h),
            filter: plan.filter(),
            chrome_dst: chrome_dst.map(|(x, _, w, h)| (x, classic.1 + picture_h, w, h)),
            factors: None,
        };
    }
    // The *requested* setting, not the classic plan's resolved multiple:
    // a surface too small for the whole canvas can still hold a whole
    // multiple of the crop (a 700-wide window around a 640-wide game),
    // and display_src_layout takes its own fit against the rect.
    display_src_layout(surface, integer, src, chrome_dst)
}

/// Whether `src` drawn at its pixel shape has the window's own picture
/// shape, `FB_WIDTH` by `video::display_height` rows: what the classic
/// letterbox gives the display region. Exact arithmetic: the glass draw's
/// shapes (`glass_par`) are built to land on it exactly, and an autocrop
/// rect generally does not.
fn fills_window_glass(src: DisplaySrc) -> bool {
    let (_, _, w, h) = src.rect;
    w as u64 * u64::from(src.par.0) * crate::video::display_height() as u64
        == h as u64 * u64::from(src.par.1) * FB_WIDTH as u64
}

/// The whole display region drawn at the shape the window gives it: its
/// rows squeezed onto the window's display rows
/// (`video::display_height`), unit columns.
pub(super) fn whole_display_src() -> DisplaySrc {
    DisplaySrc {
        rect: (0, 0, FB_WIDTH, present_height()),
        par: (
            present_height() as u32,
            crate::video::display_height() as u32,
        ),
        horizontal_repeat: 1,
        native_pitch: None,
    }
}

/// Fit native RTG pixels against the available host display area, independently
/// of the chipset canvas. Chrome keeps its classic size in a separate bottom
/// band, as it does for autocrop. This is the native board and guest-input
/// layout; host menus and panels have an independent uniform canvas fit.
pub(super) fn integer_rtg_present_layout(
    viewport: (u32, u32, u32, u32),
    native: (u32, u32),
    chrome_dst: Option<(u32, u32, u32, u32)>,
) -> PresentLayout {
    let (x, y, w, h) = viewport;
    let avail = (
        w.max(1),
        h.saturating_sub(chrome_dst.map_or(0, |c| c.3)).max(1),
    );
    let multiple = (avail.0 / native.0).min(avail.1 / native.1) as usize;
    let (dx, dy, dw, dh) = scaler::clip_rect_for(avail, native, (multiple > 0).then_some(multiple));
    PresentLayout {
        src_canvas: (0, 0, FB_WIDTH, present_height()),
        display_dst: (x + dx, y + dy, dw, dh),
        filter: if multiple > 0 {
            scaler::ScaleFilter::Nearest
        } else {
            scaler::ScaleFilter::SharpBilinear
        },
        chrome_dst,
        factors: None,
    }
}

/// The debug display uses the same scaler and input transform, within its
/// egui pane. The source contains only the picture; host chrome is outside it.
pub(super) fn debug_present_layout(
    viewport: (u32, u32, u32, u32),
    integer: bool,
    src: Option<DisplaySrc>,
    rtg: Option<(u32, u32)>,
) -> PresentLayout {
    if let Some(native) = rtg.filter(|&(w, h)| integer && w > 0 && h > 0) {
        return integer_rtg_present_layout(viewport, native, None);
    }
    let (x, y, width, height) = viewport;
    let src = src
        .filter(|src| src.rect.2 > 0 && src.rect.3 > 0)
        .unwrap_or_else(whole_display_src);
    let mut layout = display_src_layout((width.max(1), height.max(1)), integer, src, None);
    layout.display_dst.0 += x;
    layout.display_dst.1 += y;
    layout
}

/// The sub-rect layout, pure of the live globals: `src` (canvas pixels
/// of the display region, and the shape to draw them at) placed on
/// `surface`, above the already-sized `chrome_dst` band (panels and
/// status bar; `None` when there is no chrome to show).
///
/// Integer scaling re-fits against the rect -- a display using fewer
/// lines earns a larger whole multiple, which is the point of autocrop
/// -- as a uniform multiple when the canvas already has the picture's
/// shape, and as the per-axis fit ([`per_axis_fit`]) when the shape is
/// the glass's: the square canvas under the tv aspect. Either falls
/// back to the smooth fit of the rect at its shape when not even 1x
/// fits, exactly as the classic layout falls back.
pub(super) fn display_src_layout(
    surface: (u32, u32),
    integer: bool,
    src: DisplaySrc,
    chrome_dst: Option<(u32, u32, u32, u32)>,
) -> PresentLayout {
    let avail_h = surface.1 - chrome_dst.map_or(0, |(_, _, _, h)| h.min(surface.1));
    let avail = (surface.0, avail_h.max(1));
    let SubRectFit {
        factors,
        dst: display_dst,
    } = match src.native_pitch {
        Some(pitch) => native_glass_fit(avail, integer, src.rect, src.par, pitch),
        None => sub_rect_fit_native(avail, integer, src.rect, src.par, src.horizontal_repeat),
    };
    PresentLayout {
        src_canvas: src.rect,
        display_dst,
        filter: if factors.is_some() {
            scaler::ScaleFilter::Nearest
        } else {
            scaler::ScaleFilter::SharpBilinear
        },
        chrome_dst,
        factors,
    }
}

impl PresentLayout {
    /// Visible picture in physical surface pixels, excluding the chrome.
    pub(super) fn picture_rect(&self) -> (u32, u32, u32, u32) {
        let (x, y, w, h) = self.display_dst;
        let picture_rows = self
            .src_canvas
            .3
            .min(present_height().saturating_sub(self.src_canvas.1));
        let picture_h =
            (u64::from(h) * picture_rows as u64 / self.src_canvas.3.max(1) as u64) as u32;
        (x, y, w, picture_h)
    }

    /// The viewport the RTG board pass draws over: [`Self::picture_rect`]
    /// with the display's height kept fractional. Integer RTG layouts sample
    /// only the display rows; classic layouts also include chrome below them.
    pub(super) fn rtg_viewport(&self) -> (f32, f32, f32, f32) {
        let (x, y, w, h) = self.display_dst;
        let picture_rows = self
            .src_canvas
            .3
            .min(present_height().saturating_sub(self.src_canvas.1));
        (
            x as f32,
            y as f32,
            w as f32,
            h as f32 * picture_rows as f32 / self.src_canvas.3.max(1) as f32,
        )
    }

    /// Where the RTG pass draws a `native`-sized board picture under
    /// integer scaling, as `[x, y, w, h]` fractions of the display
    /// region. The viewport is the display region, so the same fractions
    /// place the picture on the canvas.
    pub(super) fn rtg_integer_picture(&self, native: (u32, u32)) -> [f32; 4] {
        let (_, _, w, h) = self.rtg_viewport();
        rtg_texture::picture_rect((w, h), native, true)
    }

    /// The scaler-pass draws this layout amounts to. The classic layout
    /// is one whole-texture draw; a sub-rect layout samples the rect's
    /// uv sub-rect and adds the chrome band below it.
    pub(super) fn draws(&self) -> Vec<scaler::ScalerDraw> {
        let canvas_h = window_present_height() as f32;
        let (sx, sy, sw, sh) = self.src_canvas;
        let mut draws = vec![scaler::ScalerDraw {
            src: [
                sx as f32 / FB_WIDTH as f32,
                sy as f32 / canvas_h,
                sw as f32 / FB_WIDTH as f32,
                sh as f32 / canvas_h,
            ],
            dst: self.display_dst,
            filter: self.filter,
            picture: None,
        }];
        if let Some(chrome_dst) = self.chrome_dst {
            let chrome_rows = (window_present_height() - present_height()) as f32;
            draws.push(scaler::ScalerDraw {
                src: [
                    0.0,
                    present_height() as f32 / canvas_h,
                    1.0,
                    chrome_rows / canvas_h,
                ],
                dst: chrome_dst,
                filter: scaler::ScaleFilter::SharpBilinear,
                picture: None,
            });
        }
        draws
    }

    /// Invert logical display magnification for captured host motion. Native
    /// RTG pixels, rather than the UI canvas, define the board's mouse grid.
    /// Keep fractions until sensitivity and the shared accumulator are applied.
    pub(super) fn mouse_delta(
        &self,
        dx: f64,
        dy: f64,
        scale_factor: f64,
        rtg_native: Option<(u32, u32)>,
    ) -> Option<(f64, f64)> {
        let (sw, sh, w, h) = if let Some((sw, sh)) = rtg_native {
            // A classic smooth layout includes chrome in display_dst; the
            // board is drawn only in the viewport's picture rows.
            let (_, _, w, h) = self.rtg_viewport();
            (f64::from(sw), f64::from(sh), f64::from(w), f64::from(h))
        } else {
            (
                self.src_canvas.2 as f64,
                self.src_canvas.3 as f64,
                f64::from(self.display_dst.2),
                f64::from(self.display_dst.3),
            )
        };
        if sw <= 0.0 || sh <= 0.0 || w <= 0.0 || h <= 0.0 {
            return None;
        }
        // macOS points and Wayland surface-local units need this conversion
        // to physical pixels. For Windows/X11 raw counts it makes the chosen
        // sensitivity independent of monitor DPI at a fixed logical size.
        Some((dx * scale_factor * sw / w, dy * scale_factor * sh / h))
    }

    /// Invert the layout for a host cursor position: surface physical
    /// pixels to logical canvas pixels, or `None` outside both rects.
    pub(super) fn cursor_position(
        &self,
        position: winit::dpi::PhysicalPosition<f64>,
    ) -> Option<(i32, i32)> {
        let (sx, sy, sw, sh) = self.src_canvas;
        if let Some((x, y)) = cursor_position_in_texture(
            (position.x, position.y),
            self.display_dst,
            (sw as u32, sh as u32),
        ) {
            return Some(((sx + x) as i32, (sy + y) as i32));
        }
        let chrome_dst = self.chrome_dst?;
        let chrome_rows = window_present_height() - present_height();
        let (x, y) = cursor_position_in_texture(
            (position.x, position.y),
            chrome_dst,
            (FB_WIDTH as u32, chrome_rows as u32),
        )?;
        Some((x as i32, (present_height() + y) as i32))
    }
}

/// Whether the emulator window presents at whole-number scale
/// (`[display] scaling = "integer"`, or the menu's Scaling item). Only the
/// machine's own display follows it; the tool windows are always fitted.
pub(super) fn integer_scaling_requested() -> bool {
    crate::video::display_scaling() == crate::config::DisplayScaling::Integer
}

/// Whether the emulator window draws the square canvas at the glass's
/// pixel shape (`glass_par`): the tv aspect, under either scaling. A
/// drawn bezel keeps the tv canvas and suspends the draw, like the other
/// sub-rect conditions `App::display_canvas_src` checks per frame.
pub(super) fn glass_draw_requested() -> bool {
    crate::video::pixel_aspect() == crate::config::PixelAspect::Tv
}

/// Whether the emulator window draws with a whole-number factor per axis:
/// the glass draw under integer scaling (`per_axis_fit`).
pub(super) fn per_axis_scaling_requested() -> bool {
    integer_scaling_requested() && glass_draw_requested()
}

/// Re-plan the emulator window's presentation for the given surface size
/// (physical pixels), its live canvas and the scaling setting: when the
/// planned supersample factor or the canvas underneath it changed, resize
/// the backing texture to match. The destination rect and filter are not
/// stored anywhere -- the redraw recomputes them from the same plan.
///
/// On `Ok` the texture and `r.texture_scale` agree with the plan; on `Err`
/// both keep their old extent, like `resize_buffer`. The scaler pass draws
/// the planned rect either way: its point sampling does not need the
/// texture factor to match the multiple.
pub(super) fn sync_main_present_scaling(
    r: &mut Render,
    surface: (u32, u32),
) -> std::result::Result<(), pixels::TextureError> {
    let plan = plan_present_scaling(
        integer_scaling_requested(),
        r.window.scale_factor(),
        (surface.0.max(1), surface.1.max(1)),
    );
    let scale = plan.texture_scale;
    let want = (texture_width(scale) as u32, texture_height(scale) as u32);
    if let Some(gpu) = r.gpu_mut() {
        let have = gpu.pixels.context().texture_extent;
        if (have.width, have.height) != want {
            gpu.pixels.resize_buffer(want.0, want.1)?;
        }
    }
    r.texture_scale = scale;
    Ok(())
}

/// The size a redraw has to apply to the presentation surface before it draws,
/// or `None` when the surface already matches the host window and the frame can
/// go out as it stands.
///
/// A resize that has not reached the app as a Resized event yet leaves `pixels`
/// configured for the old size, and it rebuilds the swapchain from that stored
/// size alone, in a retry loop with no bound -- see `App::resync_surface_size`
/// for what that costs. A 0x0 window is reported like any other mismatch, so
/// the caller's minimized guard gets to see it.
pub(super) fn surface_resize_for_draw(
    configured: (u32, u32),
    inner: PhysicalSize<u32>,
) -> Option<PhysicalSize<u32>> {
    ((inner.width, inner.height) != configured).then_some(inner)
}

/// Whether the present worker may acquire the surface for a job planned at
/// `planned` (`PresentJob::surface`), given the host window's live size, or
/// None where the worker cannot ask (`worker_live_size`).
///
/// The main thread re-syncs the surface before it plans a frame
/// (`App::resync_surface_size`), but the worker acquires later, and on
/// Windows the main thread pumps the modal size-move loop while the user
/// drags: the window changes size under frames still queued. A Vulkan driver
/// then reports the swapchain out of date, and `pixels` reconfigures from its
/// stale size -- the same churn as issue #362, now on a thread the Resized
/// event cannot reach, while the main thread waits in `PresentWorker::reclaim`
/// to resize. The frame was drawn for the old geometry anyway, so it is
/// dropped instead: the Resized behind the change reclaims the GPU side and
/// reconfigures it on the main thread, and the next frame is planned for the
/// new size.
pub(super) fn worker_surface_current(planned: (u32, u32), live: Option<PhysicalSize<u32>>) -> bool {
    live.is_none_or(|live| surface_resize_for_draw(planned, live).is_none())
}

/// Whether a present failed only because the surface was out of date: a
/// resize landed between the size check and the acquire. `pixels` now gives
/// up after one reconfigure (parasyte/pixels#462) rather than rebuilding the
/// swapchain at its stale size forever; the frame is dropped, and the Resized
/// event behind it reconfigures from the live size. Routine during a drag, so
/// it is no error.
pub(super) fn present_raced_a_resize(e: &pixels::Error) -> bool {
    matches!(
        e,
        pixels::Error::GetSurface(pixels::GetSurfaceError::Outdated)
    )
}

/// Log a failed present at the level it deserves (`present_raced_a_resize`).
pub(super) fn log_present_error(e: &pixels::Error) {
    if present_raced_a_resize(e) {
        log::debug!("present dropped a frame for an out-of-date surface: {e}");
    } else {
        error!("pixels.render: {e}");
    }
}

pub(super) fn window_present_mode(vsync: bool) -> pixels::wgpu::PresentMode {
    // pixels' enable_vsync(true) selects AutoVsync, which prefers
    // FifoRelaxed where supported (including Vulkan on X11). That permits tearing
    // whenever a frame arrives after vblank, including normal PAL output on
    // a faster host display. FIFO keeps every swap on a vblank instead.
    if vsync {
        pixels::wgpu::PresentMode::Fifo
    } else {
        pixels::wgpu::PresentMode::AutoNoVsync
    }
}

pub(super) fn build_pixels_for_window(
    window: Arc<Window>,
    texture_scale: usize,
    vsync: bool,
) -> std::result::Result<Pixels<'static>, pixels::Error> {
    let inner = window.inner_size();
    let surface = (inner.width.max(1), inner.height.max(1));
    let texture = (
        texture_width(texture_scale) as u32,
        texture_height(texture_scale) as u32,
    );
    let build = |backends| {
        let surface_texture = SurfaceTexture::new(surface.0, surface.1, Arc::clone(&window));
        let builder = PixelsBuilder::new(texture.0, texture.1, surface_texture)
            .present_mode(window_present_mode(vsync));
        let builder = if let Some(backends) = backends {
            builder.wgpu_backend(backends)
        } else {
            builder
        };
        builder.build()
    };
    let backends = cfg!(target_os = "linux")
        .then(|| pixels::wgpu::Backends::from_env().unwrap_or(pixels::wgpu::Backends::VULKAN));
    let pixels = build(backends)?;
    // Match wgpu's environment lookup, including case-insensitive variable
    // names on Windows. This runs only while creating the window.
    let automatic_fallback = cfg!(target_os = "windows")
        && std::env::var_os("WGPU_BACKEND").is_none()
        && std::env::var_os("WGPU_ADAPTER_NAME").is_none();
    let mut pixels = super::adapter::prefer_hardware_renderer(
        pixels,
        automatic_fallback,
        |pixels| pixels.adapter().get_info(),
        |backend| build(Some(backend.into())),
    )?;
    let adapter = pixels.adapter().get_info();
    let window_system = match window.window_handle().map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Wayland(_)) => "Wayland",
        Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => "X11",
        Ok(RawWindowHandle::AppKit(_)) => "AppKit",
        Ok(RawWindowHandle::Win32(_)) => "Win32",
        _ => "other",
    };
    info!(
        "window presentation: mode={:?}, supported={:?}, window_system={}, backend={:?}, adapter={:?}, device_type={:?}, driver={:?}, driver_info={:?}",
        pixels.present_mode(),
        pixels.context().surface_capabilities.present_modes,
        window_system,
        adapter.backend,
        adapter.name,
        adapter.device_type,
        adapter.driver,
        adapter.driver_info,
    );
    // The tool windows draw through the built-in Fill renderer (the
    // emulator window's own scaler pass ignores the mode). The scaling
    // matrix and clip rect stay the builder's defaults until a resize
    // recomputes them; re-apply the surface size so the cursor mapping
    // and the render scissor agree with the mode from the first frame,
    // not the first resize.
    pixels.set_scaling_mode(ScalingMode::Fill);
    pixels.resize_surface(surface.0, surface.1)?;
    Ok(pixels)
}

pub(in crate::video) fn texture_width(scale: usize) -> usize {
    FB_WIDTH * scale
}

pub(in crate::video) fn texture_height(scale: usize) -> usize {
    window_present_height() * scale
}

pub(in crate::video) fn scale_rect(rect: Rect, scale: usize) -> Rect {
    Rect {
        x: rect.x * scale,
        y: rect.y * scale,
        w: rect.w * scale,
        h: rect.h * scale,
    }
}

/// The emulator window's cursor mapping: host surface position to logical
/// canvas position, or None outside the presented picture. The emulator
/// window is drawn by the scaler pass, not the built-in renderer, so the
/// rects inverted here are the same [`PresentLayout`] rects the pass
/// draws into, and the mapping lands directly in logical canvas pixels.
/// `src` must be the same sub-rect the redraw presents
/// (`App::display_canvas_src`), so clicks land where the picture is.
pub(super) fn main_cursor_position(
    r: &Render,
    src: Option<DisplaySrc>,
    rtg: Option<(u32, u32)>,
    ui_active: bool,
    position: winit::dpi::PhysicalPosition<f64>,
) -> Option<(i32, i32)> {
    if ui_active {
        main_ui_present_layout(r, src, rtg).cursor_position(position)
    } else {
        main_present_layout(r, src, rtg).cursor_position(position)
    }
}

/// Where a file drag's pointer falls on the main window's canvas, for the
/// drop overlay, which is drawn with the UI layout.
pub(super) fn main_drop_position(
    r: &Render,
    src: Option<DisplaySrc>,
    rtg: Option<(u32, u32)>,
    position: winit::dpi::PhysicalPosition<f64>,
) -> Option<(i32, i32)> {
    drop_position_on_layout(
        &main_ui_present_layout(r, src, rtg),
        r.debug_viewport,
        position,
    )
}

/// [`main_drop_position`] against a computed layout. Unlike a click, a drag
/// over the letterbox round the picture still lands somewhere: the pointer
/// is pulled in sideways onto the canvas, then (if it is above or below
/// it) up or down onto the display, so it picks the zone it is level with.
/// In the debugger layout only the display's own pane (`pane`) is pulled
/// in: a drag over the debugger's panels is over none of the zones.
pub(super) fn drop_position_on_layout(
    layout: &PresentLayout,
    pane: Option<(u32, u32, u32, u32)>,
    position: winit::dpi::PhysicalPosition<f64>,
) -> Option<(i32, i32)> {
    if let Some((px, py, pw, ph)) = pane {
        let inside = |from: u32, len: u32, at: f64| {
            at >= f64::from(from) && at < f64::from(from) + f64::from(len)
        };
        if !inside(px, pw, position.x) || !inside(py, ph, position.y) {
            return None;
        }
    }
    let (x, y, w, h) = layout.display_dst;
    if w == 0 || h == 0 {
        return None;
    }
    let inside =
        |from: u32, len: u32, at: f64| at.clamp(f64::from(from), f64::from(from + len) - 1.0);
    let level = winit::dpi::PhysicalPosition::new(inside(x, w, position.x), position.y);
    layout
        .cursor_position(position)
        .or_else(|| layout.cursor_position(level))
        .or_else(|| {
            layout.cursor_position(winit::dpi::PhysicalPosition::new(
                level.x,
                inside(y, h, position.y),
            ))
        })
}

/// Physical area above chrome, including the board and the independent UI fit.
pub(super) fn rtg_ui_viewport(r: &Render, board: &PresentLayout) -> (u32, u32, u32, u32) {
    let (x, y, w, h) =
        r.debug_viewport
            .unwrap_or((0, 0, r.surface_size.0.max(1), r.surface_size.1.max(1)));
    (
        x,
        y,
        w,
        h.saturating_sub(board.chrome_dst.map_or(0, |c| c.3)).max(1),
    )
}

pub(super) fn main_ui_present_layout(
    r: &Render,
    src: Option<DisplaySrc>,
    rtg: Option<(u32, u32)>,
) -> PresentLayout {
    let board = main_present_layout(r, src, rtg);
    if rtg.is_some() && integer_scaling_requested() {
        ui_canvas_layout(
            rtg_ui_viewport(r, &board),
            true,
            board.chrome_dst,
            (FB_WIDTH, present_height()),
        )
    } else {
        board
    }
}

/// Host glyphs keep their canvas aspect and largest whole pixel multiple,
/// independently of the board mode. The viewport already excludes chrome.
pub(super) fn ui_canvas_layout(
    viewport: (u32, u32, u32, u32),
    integer: bool,
    chrome: Option<(u32, u32, u32, u32)>,
    canvas: (usize, usize),
) -> PresentLayout {
    let mut layout = display_src_layout(
        (viewport.2, viewport.3),
        integer,
        DisplaySrc {
            rect: (0, 0, canvas.0, canvas.1),
            par: (1, 1),
            horizontal_repeat: 1,
            native_pitch: None,
        },
        None,
    );
    layout.display_dst.0 += viewport.0;
    layout.display_dst.1 += viewport.1;
    layout.chrome_dst = chrome;
    layout
}

/// Corner sprites retain the UI's uniform glyph scale, but follow the board's
/// corners even when those lie outside the host menu/panel canvas.
pub(super) fn rtg_corner_dst(
    ui: &PresentLayout,
    board: &PresentLayout,
    rect: Rect,
    scale: usize,
    bottom_left: bool,
) -> [f32; 4] {
    let k = ui.display_dst.2 as f32 / ui.src_canvas.2 as f32;
    let s = scale as f32;
    let (x, y, w, h) = board.rtg_viewport();
    let (dx, dy) = if bottom_left {
        (
            x + rect.x as f32 / s * k,
            y + h - (present_height() as f32 - rect.y as f32 / s) * k,
        )
    } else {
        (
            x + w - (FB_WIDTH as f32 - rect.x as f32 / s) * k,
            y + rect.y as f32 / s * k,
        )
    };
    [dx, dy, rect.w as f32 / s * k, rect.h as f32 / s * k]
}

/// Map a position and clip rect in surface physical pixels to texture pixels.
pub(super) fn cursor_position_in_texture(
    position: (f64, f64),
    clip: (u32, u32, u32, u32),
    texture: (u32, u32),
) -> Option<(usize, usize)> {
    let (clip_x, clip_y, clip_w, clip_h) = clip;
    if clip_w == 0 || clip_h == 0 {
        return None;
    }
    let x = (position.0 - f64::from(clip_x)) * f64::from(texture.0) / f64::from(clip_w);
    let y = (position.1 - f64::from(clip_y)) * f64::from(texture.1) / f64::from(clip_h);
    if x < 0.0 || x >= f64::from(texture.0) || y < 0.0 || y >= f64::from(texture.1) {
        return None;
    }
    Some((x as usize, y as usize))
}

pub(super) fn cursor_in_status_bar(pos: (i32, i32)) -> bool {
    pos.1 >= present_height() as i32 && pos.1 < window_present_height() as i32
}

pub(super) fn cursor_in_display(pos: (i32, i32)) -> bool {
    pos.0 >= 0 && pos.0 < FB_WIDTH as i32 && pos.1 >= 0 && pos.1 < present_height() as i32
}

pub(super) fn volume_percent_from_pos(pos: (i32, i32)) -> u8 {
    let track = volume_slider_track_rect();
    let x = pos.0.clamp(track.x as i32, (track.x + track.w - 1) as i32) as usize;
    let range = track.w.saturating_sub(1).max(1);
    (((x - track.x) * 100 + range / 2) / range) as u8
}

pub(super) fn volume_scroll_steps(delta: MouseScrollDelta) -> Option<i16> {
    let amount = match delta {
        MouseScrollDelta::LineDelta(_, y) => f64::from(y),
        MouseScrollDelta::PixelDelta(pos) => pos.y,
    };
    if amount > 0.0 {
        Some(1)
    } else if amount < 0.0 {
        Some(-1)
    } else {
        None
    }
}

pub(super) fn owner_name_from_code(code: u8) -> &'static str {
    match code {
        b'R' => "refresh",
        b'B' => "bitplane",
        b'S' => "sprite",
        b'D' => "disk",
        b'A' => "audio",
        b'C' => "copper",
        b'L' => "blitter",
        b'P' => "cpu",
        _ => "idle",
    }
}

pub(super) fn copy_present_frame(
    src_fb: &[u32],
    src_rows: usize,
    src_width: usize,
    frame: &mut [u8],
    texture_scale: usize,
    display_rows: usize,
) {
    debug_assert!(src_fb.len() >= src_rows * src_width);
    let dst_stride_px = texture_width(texture_scale);
    let dst_stride = dst_stride_px * 4;
    let out_rows = display_rows * texture_scale;
    assert!(frame.len() >= dst_stride * out_rows);
    // The 570 woven scanlines map onto the 537-row 4:3 presentation (times
    // the HiDPI texture scale). Select whole source rows instead of blending
    // adjacent Amiga scanlines; normal presentation should not synthesize
    // intermediate colours from line-to-line dithering.
    // Texture rows outnumber source rows on a HiDPI texture, so runs of
    // them show one source row: a run's later rows copy the row just built.
    let mut built: Option<(usize, usize)> = None;
    for y in 0..out_rows {
        let src_y = screenshot::scaled_source_row(y, src_rows, out_rows);
        let dst_off = y * dst_stride;
        if let Some((built_y, built_off)) = built {
            if built_y == src_y {
                frame.copy_within(built_off..built_off + dst_stride, dst_off);
                continue;
            }
        }
        built = Some((src_y, dst_off));
        let row = &src_fb[src_y * src_width..(src_y + 1) * src_width];

        if src_width == dst_stride_px {
            // A 35 ns canvas whose width matches the HiDPI texture row
            // (the common Retina case): every canvas pixel is one texture
            // pixel, no resampling.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    row.as_ptr() as *const u8,
                    frame.as_mut_ptr().add(dst_off),
                    src_width * 4,
                );
            }
            continue;
        }
        if src_width != FB_WIDTH {
            // Generic canvas-to-texture width map (nearest sample).
            let dst = &mut frame[dst_off..dst_off + dst_stride];
            for x in 0..dst_stride_px {
                let src_x = x * src_width / dst_stride_px;
                dst[x * 4..x * 4 + 4].copy_from_slice(&row[src_x].to_le_bytes());
            }
            continue;
        }
        match texture_scale {
            1 => unsafe {
                std::ptr::copy_nonoverlapping(
                    row.as_ptr() as *const u8,
                    frame.as_mut_ptr().add(dst_off),
                    FB_WIDTH * 4,
                );
            },
            2 => {
                for (x, &pixel) in row.iter().enumerate() {
                    let pair = pixel as u64 | ((pixel as u64) << 32);
                    unsafe {
                        (frame.as_mut_ptr().add(dst_off + x * 8) as *mut u64).write_unaligned(pair);
                    }
                }
            }
            _ => {
                let dst = &mut frame[dst_off..dst_off + dst_stride];
                for x in 0..FB_WIDTH * texture_scale {
                    dst[x * 4..x * 4 + 4].copy_from_slice(&row[x / texture_scale].to_le_bytes());
                }
            }
        }
    }
}

/// The map the scaler's picture draw reproduces on the GPU in place of
/// [`copy_window_present_frame`]: the same choice between the TV glass,
/// the square canvas and the full-overscan copy, from the same inputs.
/// `src_rows`/`src_width` describe the presentation buffer; the output
/// is `present_height()` rows at `texture_scale`, like the CPU copy's.
pub(super) fn picture_map(
    src_rows: usize,
    src_width: usize,
    texture_scale: usize,
    overscan: Overscan,
    tv_centre: TvCentre,
    tv_aperture_rows: Option<usize>,
    tube_glass: bool,
) -> scaler::PictureMap {
    let present_rows = present_height();
    let out_rows = present_rows * texture_scale;
    let (x_offset, y_offset) = tv_centre_source_offset(tv_centre);
    let mut map = scaler::PictureMap {
        columns: scaler::PictureColumns::Full,
        scale: texture_scale as i32,
        out_rows: out_rows as i32,
        src_rows: src_rows as i32,
        src_width: src_width as i32,
        pad_rows: 0,
        content_rows: out_rows as i32,
        aperture_rows: 0,
        source_y: 0,
        y_offset: 0,
        x_offset: 0,
        glass_source_x: TV_CAPTURED_SOURCE_X as i32,
        glass_width: TV_CAPTURED_WIDTH as i32,
        pad_x: TV_LIVE_PAD_X as i32,
        fb_width: FB_WIDTH as i32,
    };
    if let Some(aperture_rows) =
        tv_aperture_rows.filter(|_| overscan.is_tv() && src_width == FB_WIDTH)
    {
        let (source_y, aperture_rows) = if tube_glass {
            (0, tube_aperture_rows(aperture_rows))
        } else {
            (TV_PRESENT_SOURCE_Y, aperture_rows)
        };
        let square = present_rows == crate::video::PRESENT_HEIGHT_SQUARE;
        let pad_rows = if square {
            present_rows.saturating_sub(aperture_rows) / 2 * texture_scale
        } else {
            0
        };
        map.columns = if square {
            scaler::PictureColumns::Square
        } else {
            scaler::PictureColumns::Glass
        };
        map.pad_rows = pad_rows as i32;
        map.content_rows = (out_rows - 2 * pad_rows) as i32;
        map.aperture_rows = aperture_rows as i32;
        map.source_y = source_y as i32;
        map.y_offset = y_offset;
        map.x_offset = x_offset;
    }
    map
}

pub(super) fn copy_window_present_frame(
    src_fb: &[u32],
    src_rows: usize,
    src_width: usize,
    frame: &mut [u8],
    texture_scale: usize,
    overscan: Overscan,
    tv_centre: TvCentre,
    tv_aperture_rows: Option<usize>,
    tube_glass: bool,
    display_rows: usize,
) {
    // The TV aperture is a standard-scan crop; standard scans always render
    // the classic canvas width. With a monitor bezel drawn the crop widens
    // to the tube aperture: the whole rendered field of the same standard,
    // which the bezel shaders underscan inside the tube face.
    match tv_aperture_rows {
        Some(aperture_rows) if overscan.is_tv() && src_width == FB_WIDTH => {
            let (source_y, aperture_rows) = if tube_glass {
                (0, tube_aperture_rows(aperture_rows))
            } else {
                (TV_PRESENT_SOURCE_Y, aperture_rows)
            };
            copy_tv_aperture_to_window(
                src_fb,
                src_rows,
                frame,
                texture_scale,
                aperture_rows,
                display_rows,
                source_y,
                tv_centre_source_offset(tv_centre),
            )
        }
        _ => copy_present_frame(
            src_fb,
            src_rows,
            src_width,
            frame,
            texture_scale,
            display_rows,
        ),
    }
}

/// The whole canvas pixels of the display region that lie inside
/// `picture` (`[x, y, w, h]` fractions of the region, as
/// [`PresentLayout::rtg_integer_picture`] gives them), `(x, y, w, h)`:
/// what the corner overlays anchor to while an RTG picture sits inside
/// the display. Rounded in, so nothing anchored to an edge spills into
/// the margin beside the picture.
pub(super) fn picture_canvas_rect(picture: [f32; 4]) -> (usize, usize, usize, usize) {
    let span = |start: f32, len: f32, extent: usize| {
        let extent = extent as f32;
        // A hair of slack, so an edge that falls on a whole pixel in exact
        // arithmetic is not pushed a pixel in by f32 rounding.
        let lo = (start * extent - 1e-3).ceil().clamp(0.0, extent) as usize;
        let hi = ((start + len) * extent + 1e-3).floor().clamp(0.0, extent) as usize;
        (lo, hi.saturating_sub(lo))
    };
    let (x, w) = span(picture[0], picture[2], FB_WIDTH);
    let (y, h) = span(picture[1], picture[3], present_height());
    (x, y, w, h)
}

/// The live-window TV copy presents the captured aperture
/// (`TV_CAPTURED_*`): the standard window plus the symmetric overscan
/// margin the framebuffer actually captures, ending exactly on the
/// framebuffer's edges. On the 4:3 canvas -- the glass itself -- the
/// aperture's columns resample onto the full texture width
/// (`tv_glass_sample`), the way a real set's raster fills its glass:
/// every glass pixel derives from real captured pixels and nothing is
/// padded black. The square-pixel canvas keeps unit columns instead, so
/// there the aperture sits centred between off-capture black side pads,
/// the horizontal counterpart of its vertical bands; the pads stay black
/// rather than replicating the edge columns, which carry picture when a
/// display fetches or parks sprites in the deepest overscan (the Gen-X
/// logo slide-in streaks).
///
/// `source_y` is the woven row the crop starts at: `TV_PRESENT_SOURCE_Y`
/// for the TV aperture, 0 for the tube aperture (whose row count spans
/// the whole rendered field). `source_offset` slides the whole crop
/// window across the capture (the H/V-centre controls,
/// `tv_centre_source_offset`); glass pushed past the captured raster is
/// unscanned and stays black.
#[allow(clippy::too_many_arguments)]
pub(super) fn copy_tv_aperture_to_window(
    src_fb: &[u32],
    src_rows: usize,
    frame: &mut [u8],
    texture_scale: usize,
    aperture_rows: usize,
    present_rows: usize,
    source_y: usize,
    source_offset: (i32, i32),
) {
    debug_assert!(src_fb.len() >= src_rows * FB_WIDTH);
    let (source_x_offset, source_y_offset) = source_offset;
    let dst_stride = texture_width(texture_scale) * 4;
    let out_rows = present_rows * texture_scale;
    debug_assert!(frame.len() >= dst_stride * out_rows);
    let black_px = rgba(0, 0, 0);
    let black = black_px.to_le_bytes();
    let square = present_rows == crate::video::PRESENT_HEIGHT_SQUARE;
    // Which captured columns each glass column samples is the same on
    // every row, so resolve the map once per frame. None is unscanned
    // glass; a zero weight is a unit column, sampled without blending.
    let columns: Vec<Option<(usize, usize, u32)>> = (0..FB_WIDTH)
        .map(|out_x| {
            if square {
                (TV_LIVE_PAD_X..TV_LIVE_PAD_X + TV_CAPTURED_WIDTH)
                    .contains(&out_x)
                    .then(|| {
                        TV_CAPTURED_SOURCE_X as i32
                            + source_x_offset
                            + (out_x - TV_LIVE_PAD_X) as i32
                    })
                    .filter(|src_x| (0..FB_WIDTH as i32).contains(src_x))
                    .map(|src_x| (src_x as usize, src_x as usize, 0))
            } else {
                tv_glass_column(out_x, source_x_offset)
            }
        })
        .collect();
    // The texture rows outnumber the aperture's, so runs of them show
    // one source row: a run's later rows copy the row just built.
    let mut built: Option<(usize, usize)> = None;
    for y in 0..out_rows {
        let dst_off = y * dst_stride;
        let src_y = tv_aperture_source_row(y, present_rows, texture_scale, aperture_rows)
            .map(|crop_y| (source_y + crop_y).min(src_rows - 1) as i32 + source_y_offset)
            .filter(|src_y| (0..src_rows as i32).contains(src_y));
        let Some(src_y) = src_y else {
            let dst = &mut frame[dst_off..dst_off + dst_stride];
            for px in dst.chunks_exact_mut(4) {
                px.copy_from_slice(&black);
            }
            built = None;
            continue;
        };
        let src_y = src_y as usize;
        if let Some((built_y, built_off)) = built {
            if built_y == src_y {
                frame.copy_within(built_off..built_off + dst_stride, dst_off);
                continue;
            }
        }
        let row = &src_fb[src_y * FB_WIDTH..(src_y + 1) * FB_WIDTH];
        match texture_scale {
            1 => {
                let dst = &mut frame[dst_off..dst_off + dst_stride];
                for (x, &column) in columns.iter().enumerate() {
                    let pixel = sample_column(row, column);
                    dst[x * 4..x * 4 + 4].copy_from_slice(&pixel.to_le_bytes());
                }
            }
            2 => {
                for (x, &column) in columns.iter().enumerate() {
                    let pixel = sample_column(row, column);
                    let pair = pixel as u64 | ((pixel as u64) << 32);
                    unsafe {
                        (frame.as_mut_ptr().add(dst_off + x * 8) as *mut u64).write_unaligned(pair);
                    }
                }
            }
            _ => {
                let dst = &mut frame[dst_off..dst_off + dst_stride];
                for x in 0..FB_WIDTH * texture_scale {
                    let pixel = sample_column(row, columns[x / texture_scale]);
                    dst[x * 4..x * 4 + 4].copy_from_slice(&pixel.to_le_bytes());
                }
            }
        }
        built = Some((src_y, dst_off));
    }
}

/// Map an output texture row to a row of the `aperture_rows`-line TV
/// aperture crop, or None for rows that fall on the black bezel of the
/// square-pixel presentation. The square canvas (570 rows) maps woven rows
/// 1:1, so an aperture shorter than it is centred between black bands --
/// the vertical counterpart of the black TV_LIVE_PAD_X side pads. The 4:3
/// canvas (537 rows) is the glass itself, which both standards' apertures
/// fill: all aperture rows rescale onto the whole output (540 onto 537 for
/// a 50 Hz scan, 428 for a 60 Hz one).
pub(super) fn tv_aperture_source_row(
    y: usize,
    present_rows: usize,
    texture_scale: usize,
    aperture_rows: usize,
) -> Option<usize> {
    let out_rows = present_rows * texture_scale;
    let pad_rows = if present_rows == crate::video::PRESENT_HEIGHT_SQUARE {
        present_rows.saturating_sub(aperture_rows) / 2 * texture_scale
    } else {
        0
    };
    let content_rows = out_rows - 2 * pad_rows;
    if y < pad_rows || y >= pad_rows + content_rows {
        return None;
    }
    Some(screenshot::scaled_source_row(
        y - pad_rows,
        aperture_rows,
        content_rows,
    ))
}

/// Paint a TV-style test pattern into the presentation framebuffer,
/// shown while the machine is powered off. SMPTE-style colour bars over
/// a grayscale step wedge: instantly readable as "no signal", and handy
/// for setting up video capture levels before the machine boots.
///
/// The layout is calibrated to the TV glass -- the captured aperture the
/// presentation shows -- so the bars, wedge and logo sit centred on
/// screen; the outermost bars and steps extend to the capture edges the
/// way a signal generator fills the active line around its calibrated
/// area, so the full-overscan view shows the same card with slightly
/// wider outer bars.
pub(super) fn paint_test_screen(fb: &mut [u32]) {
    debug_assert!(fb.len() >= FB_PIXELS);
    const BARS: [u32; 7] = [
        rgba(192, 192, 192), // grey
        rgba(192, 192, 0),   // yellow
        rgba(0, 192, 192),   // cyan
        rgba(0, 192, 0),     // green
        rgba(192, 0, 192),   // magenta
        rgba(192, 0, 0),     // red
        rgba(0, 0, 192),     // blue
    ];
    const STEPS: usize = 8;
    // The glass box in field coordinates: the captured aperture's
    // columns, and its woven row window halved back to field rows.
    let x0 = TV_CAPTURED_SOURCE_X;
    let glass_w = TV_CAPTURED_WIDTH;
    let glass_top = TV_PRESENT_SOURCE_Y / 2;
    let glass_h = TV_PAL_PRESENT_HEIGHT / 2;
    let bars_h = glass_top + glass_h * 4 / 5;
    for y in 0..FB_HEIGHT {
        let row = &mut fb[y * FB_WIDTH..(y + 1) * FB_WIDTH];
        if y < bars_h {
            for (x, px) in row.iter_mut().enumerate() {
                let xa = x.clamp(x0, x0 + glass_w - 1) - x0;
                *px = BARS[xa * BARS.len() / glass_w];
            }
        } else {
            for (x, px) in row.iter_mut().enumerate() {
                let xa = x.clamp(x0, x0 + glass_w - 1) - x0;
                let level = (xa * STEPS / glass_w) as u32 * 255 / (STEPS as u32 - 1);
                *px = rgba(level, level, level);
            }
        }
    }
    draw_test_screen_logo(fb, glass_top, bars_h);
}

pub(super) fn draw_test_screen_logo(fb: &mut [u32], glass_top: usize, bars_h: usize) {
    let Some(image) = copperline_logo_image() else {
        return;
    };
    // Centred on the glass, not the capture: the aperture the
    // presentation shows starts TV_CAPTURED_SOURCE_X columns in and
    // TV_PRESENT_SOURCE_Y woven rows down.
    let x = TV_CAPTURED_SOURCE_X + TV_CAPTURED_WIDTH.saturating_sub(image.width) / 2;
    let y = glass_top + (bars_h - glass_top).saturating_sub(image.height) / 2;
    alpha_blit_rgba(fb, FB_WIDTH, FB_HEIGHT, x, y, image);
}

pub(super) fn alpha_blit_rgba(
    dst: &mut [u32],
    dst_w: usize,
    dst_h: usize,
    x0: usize,
    y0: usize,
    src: &EmbeddedRgbaImage,
) {
    for sy in 0..src.height {
        let dy = y0 + sy;
        if dy >= dst_h {
            break;
        }
        for sx in 0..src.width {
            let dx = x0 + sx;
            if dx >= dst_w {
                break;
            }
            let src_off = (sy * src.width + sx) * 4;
            let sr = src.rgba[src_off] as u32;
            let sg = src.rgba[src_off + 1] as u32;
            let sb = src.rgba[src_off + 2] as u32;
            let sa = src.rgba[src_off + 3] as u32;
            if sa == 0 {
                continue;
            }
            let dst_px = &mut dst[dy * dst_w + dx];
            *dst_px = if sa == 0xFF {
                rgba(sr, sg, sb)
            } else {
                blend_rgba_over_opaque(*dst_px, sr, sg, sb, sa)
            };
        }
    }
}

// --- screen tint ---------------------------------------------------------
//
// The [display] tint knob: a monochrome-monitor look over the window's
// picture, matching the web front-end's screen filter. Presentation only,
// like the CRT shader pass: it runs on the composited window frame after
// the display copy. Interactive output screenshots include the tint;
// scheduled screenshots, frame dumps, recordings and headless runs stay
// untinted. The status bar and UI overlays (drawn after it) stay in colour.
//
// Every tint is a luma ramp: the pixel collapses to its luminance, which
// indexes a 256-entry table of pre-tinted colours. The ramps reproduce the
// web frontend's CSS filter chains (Filter Effects Module Level 1
// colour matrices, results clamped to [0, 1] between stages), evaluated on
// the grey axis once at build time, so the desktop and browser tints match
// on grey input (the browser's sepia chain has no leading grayscale, so
// saturated pixels can differ slightly there).

/// Rec. 709-style luma weights in 8.8 fixed point, summing to exactly 256
/// so a grey pixel maps to its own level and the b/w ramp is an identity.
const LUMA_R: u32 = 54;
const LUMA_G: u32 = 183;
const LUMA_B: u32 = 19;

fn clamp01(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| v.clamp(0.0, 1.0))
}

fn mat_mul(m: [[f32; 3]; 3], c: [f32; 3]) -> [f32; 3] {
    clamp01([
        m[0][0] * c[0] + m[0][1] * c[1] + m[0][2] * c[2],
        m[1][0] * c[0] + m[1][1] * c[1] + m[1][2] * c[2],
        m[2][0] * c[0] + m[2][1] * c[1] + m[2][2] * c[2],
    ])
}

/// CSS `sepia(1)`.
fn sepia(c: [f32; 3]) -> [f32; 3] {
    mat_mul(
        [
            [0.393, 0.769, 0.189],
            [0.349, 0.686, 0.168],
            [0.272, 0.534, 0.131],
        ],
        c,
    )
}

/// CSS `saturate(s)`.
fn saturate(c: [f32; 3], s: f32) -> [f32; 3] {
    mat_mul(
        [
            [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
            [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
            [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
        ],
        c,
    )
}

/// CSS `hue-rotate(deg)`.
fn hue_rotate(c: [f32; 3], degrees: f32) -> [f32; 3] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    mat_mul(
        [
            [
                0.213 + cos * 0.787 - sin * 0.213,
                0.715 - cos * 0.715 - sin * 0.715,
                0.072 - cos * 0.072 + sin * 0.928,
            ],
            [
                0.213 - cos * 0.213 + sin * 0.143,
                0.715 + cos * 0.285 + sin * 0.140,
                0.072 - cos * 0.072 - sin * 0.283,
            ],
            [
                0.213 - cos * 0.213 - sin * 0.787,
                0.715 - cos * 0.715 + sin * 0.715,
                0.072 + cos * 0.928 + sin * 0.072,
            ],
        ],
        c,
    )
}

/// CSS `brightness(b)`.
fn brightness(c: [f32; 3], b: f32) -> [f32; 3] {
    clamp01(c.map(|v| v * b))
}

/// The tinted colour one grey level maps to: the web frontend's CSS
/// filter chain for the tint, evaluated on grey. For most tints the
/// chain's leading `grayscale(1)` is the luma collapse the per-pixel
/// step performs; the sepia chain has no grayscale term, so the browser
/// feeds it colour where this path feeds it luma.
fn tint_ramp(tint: Tint, level: f32) -> [f32; 3] {
    let grey = [level, level, level];
    match tint {
        Tint::None | Tint::Bw => grey,
        Tint::Green => brightness(hue_rotate(saturate(sepia(grey), 4.0), 80.0), 0.92),
        Tint::Amber => hue_rotate(saturate(sepia(grey), 4.0), -8.0),
        Tint::Sepia => sepia(grey),
    }
}

/// Build the luma-indexed colour table for a tint, or `None` for
/// [`Tint::None`] so the untinted path costs nothing per frame.
pub(super) fn tint_lut(tint: Tint) -> Option<Arc<[u32; 256]>> {
    if tint == Tint::None {
        return None;
    }
    let mut lut = [0u32; 256];
    for (level, out) in lut.iter_mut().enumerate() {
        let [r, g, b] = tint_ramp(tint, level as f32 / 255.0);
        *out = rgba(
            (r * 255.0 + 0.5) as u32,
            (g * 255.0 + 0.5) as u32,
            (b * 255.0 + 0.5) as u32,
        );
    }
    Some(Arc::new(lut))
}

/// Tint a run of RGBA pixels in place through a [`tint_lut`] table.
pub(super) fn tint_rows_in_place(px: &mut [u8], lut: &[u32; 256]) {
    for p in px.chunks_exact_mut(4) {
        let luma =
            (LUMA_R * u32::from(p[0]) + LUMA_G * u32::from(p[1]) + LUMA_B * u32::from(p[2])) >> 8;
        let tinted = lut[luma as usize].to_le_bytes();
        p[0] = tinted[0];
        p[1] = tinted[1];
        p[2] = tinted[2];
    }
}

/// Tint the display region of the composited window frame in place. Runs
/// between the display copy and the status-bar/UI drawing, so only the
/// emulated picture is tinted.
pub(super) fn tint_display_rows(frame: &mut [u8], texture_scale: usize, lut: &[u32; 256]) {
    let rows = present_height() * texture_scale;
    let stride = texture_width(texture_scale) * 4;
    tint_rows_in_place(&mut frame[..rows * stride], lut);
}

pub(super) fn blend_rgba_over_opaque(dst: u32, sr: u32, sg: u32, sb: u32, sa: u32) -> u32 {
    let [dr, dg, db, _] = dst.to_le_bytes();
    let inv = 0xFF - sa;
    let r = (sr * sa + u32::from(dr) * inv + 127) / 0xFF;
    let g = (sg * sa + u32::from(dg) * inv + 127) / 0xFF;
    let b = (sb * sa + u32::from(db) * inv + 127) / 0xFF;
    rgba(r, g, b)
}

/// Whether frames present from the present worker's thread
/// (`COPPERLINE_THREADED_PRESENT`, default on).
pub(super) fn threaded_present_enabled() -> bool {
    match crate::envcfg::var("COPPERLINE_THREADED_PRESENT") {
        Some(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "off" | "no"
        ),
        None => true,
    }
}

pub(super) fn threaded_render_enabled() -> bool {
    match crate::envcfg::var("COPPERLINE_THREADED_RENDER") {
        Some(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "off" | "no"
        ),
        None => true,
    }
}

pub(super) fn status_with_latched_fdd_track(
    status: FrontPanelStatus,
    last_fdd_track: &mut Option<u8>,
) -> FrontPanelStatus {
    let fdd_track = match status.fdd_track {
        Some(track) => {
            *last_fdd_track = Some(track);
            Some(track)
        }
        None => *last_fdd_track,
    };
    FrontPanelStatus {
        fdd_track,
        ..status
    }
}

pub(super) fn take_integral_mouse_delta(value: &mut f64) -> i32 {
    let whole = value.trunc();
    if whole > i32::MAX as f64 {
        *value = 0.0;
        i32::MAX
    } else if whole < i32::MIN as f64 {
        *value = 0.0;
        i32::MIN
    } else {
        *value -= whole;
        whole as i32
    }
}

/// A frame as a screenshot would save it: the pixels in the framebuffer's
/// RGBA8 format and the saved image's dimensions. Borrowed when the
/// presentation buffer is saved as is, owned when it was resampled.
pub(super) struct PresentImage<'a> {
    pub pixels: std::borrow::Cow<'a, [u32]>,
    pub width: u32,
    pub height: u32,
}

/// Save the CPU presentation frame for a scheduled capture:
/// [`render_present_frame`] encoded as a PNG.
pub(super) fn save_present_frame(
    path: &std::path::Path,
    present_fb: &[u32],
    src_rows: usize,
    src_width: usize,
    overscan: Overscan,
    tv_centre: TvCentre,
    tv_aperture_rows: Option<usize>,
) -> anyhow::Result<()> {
    let image = render_present_frame(
        present_fb,
        src_rows,
        src_width,
        overscan,
        tv_centre,
        tv_aperture_rows,
    );
    screenshot::save(path, &image.pixels, image.width, image.height)
}

/// The CPU presentation frame before PNG encoding: the shared path behind
/// `--screenshot-after` and `--expect-screenshot`, so an expectation
/// compares against what a scheduled screenshot of the same frame holds.
pub(super) fn render_present_frame(
    present_fb: &[u32],
    src_rows: usize,
    src_width: usize,
    overscan: Overscan,
    tv_centre: TvCentre,
    tv_aperture_rows: Option<usize>,
) -> PresentImage<'_> {
    use std::borrow::Cow;
    if crate::envcfg::flag("COPPERLINE_SHOT_RAW") {
        return PresentImage {
            pixels: Cow::Borrowed(&present_fb[..src_rows * src_width]),
            width: src_width as u32,
            height: src_rows as u32,
        };
    }
    let mut picture = Vec::new();
    let (width, height) = present_capture_frame(
        present_fb,
        src_rows,
        src_width,
        overscan,
        tv_centre,
        tv_aperture_rows,
        &mut picture,
    );
    PresentImage {
        pixels: Cow::Owned(picture),
        width: width as u32,
        height: height as u32,
    }
}

#[inline]
fn sample_column(row: &[u32], column: Option<(usize, usize, u32)>) -> u32 {
    match column {
        Some((i, _, 0)) => row[i],
        Some((i, j, weight)) => crate::video::blend_rgba(row[i], row[j], weight),
        None => rgba(0, 0, 0),
    }
}

/// The picture a capture shows -- the presentation buffer through the
/// same crop, aperture and aspect geometry as the live window -- built
/// into `out` (cleared and resized). Returns its width and height. Shared
/// by scheduled screenshots, frame dumps and GIF clips so they show one shape.
pub(super) fn present_capture_frame(
    present_fb: &[u32],
    src_rows: usize,
    src_width: usize,
    overscan: Overscan,
    tv_centre: TvCentre,
    tv_aperture_rows: Option<usize>,
    out: &mut Vec<u32>,
) -> (usize, usize) {
    if let Some(aperture_rows) = tv_aperture_rows {
        if overscan.is_tv() && src_width == FB_WIDTH {
            // Both standards' apertures fill the same 4:3 glass, so the
            // saved picture keeps one shape: the captured aperture's
            // columns resample onto the glass width, exactly like the
            // live window (`tv_glass_sample`), and a 60 Hz crop's rows
            // scale onto the 50 Hz aperture's native row count. The
            // H/V-centre nudge follows the knob into captures too; glass
            // it exposes past the captured raster saves black, exactly
            // as the window shows it.
            let (source_x_offset, source_y_offset) = tv_centre_source_offset(tv_centre);
            let black = rgba(0, 0, 0);
            out.clear();
            out.resize(FB_WIDTH * TV_GLASS_PRESENT_ROWS, 0);
            let columns: Vec<_> = (0..FB_WIDTH)
                .map(|x| tv_glass_column(x, source_x_offset))
                .collect();
            for out_y in 0..TV_GLASS_PRESENT_ROWS {
                let crop_y =
                    screenshot::scaled_source_row(out_y, aperture_rows, TV_GLASS_PRESENT_ROWS);
                let src_y = (TV_PRESENT_SOURCE_Y + crop_y).min(src_rows.saturating_sub(1)) as i32
                    + source_y_offset;
                let dst = &mut out[out_y * FB_WIDTH..(out_y + 1) * FB_WIDTH];
                if !(0..src_rows as i32).contains(&src_y) {
                    dst.fill(black);
                    continue;
                }
                let src_y = src_y as usize;
                let row = &present_fb[src_y * FB_WIDTH..(src_y + 1) * FB_WIDTH];
                for (px, &column) in dst.iter_mut().zip(&columns) {
                    *px = sample_column(row, column);
                }
            }
            return (FB_WIDTH, TV_GLASS_PRESENT_ROWS);
        }
    }

    // A double-width (35 ns) canvas saves at double height too, keeping the
    // 4:3 glass shape at the higher resolution. The capture canvas, not
    // the window's: a saved picture keeps the aspect's shape whatever
    // the window is drawing.
    let out_rows = crate::video::capture_height() * src_width / FB_WIDTH;
    screenshot::scale_y_into(
        &present_fb[..src_rows * src_width],
        src_width,
        src_rows,
        out_rows,
        out,
    );
    (src_width, out_rows)
}
