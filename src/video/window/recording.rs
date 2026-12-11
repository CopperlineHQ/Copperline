// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{recorder::VideoRecorder, screenshot, video::FB_WIDTH};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::thread::{Builder, JoinHandle};

pub(super) enum Picture {
    Chipset {
        pixels: Vec<u32>,
        width: usize,
        rows: usize,
    },
    Rtg {
        pixels: Arc<Vec<u32>>,
        dims: (u32, u32),
    },
}

impl Picture {
    /// Draw this picture onto a recording's `canvas` in `out`. A chipset
    /// picture is first framed as the chipset capture (`FB_WIDTH` x
    /// `chipset_rows`); an RTG board's frame keeps its native pixels.
    /// Either is copied one to one when that is the canvas's size, and is
    /// otherwise fitted onto it whole by [`fit_onto`].
    fn render(
        &self,
        chipset_rows: usize,
        canvas: (usize, usize),
        scratch: &mut [Vec<u32>; 2],
        out: &mut Vec<u32>,
    ) {
        let [narrow, framed] = scratch;
        let (src, width, rows) = match self {
            Self::Chipset {
                pixels,
                width,
                rows,
            } => {
                let src = if *width == FB_WIDTH {
                    pixels.as_slice()
                } else {
                    screenshot::downsample_x_into(pixels, *width, *rows, FB_WIDTH, narrow);
                    narrow.as_slice()
                };
                if canvas == (FB_WIDTH, chipset_rows) {
                    screenshot::scale_y_into(src, FB_WIDTH, *rows, chipset_rows, out);
                    return;
                }
                screenshot::scale_y_into(src, FB_WIDTH, *rows, chipset_rows, framed);
                (framed.as_slice(), FB_WIDTH, chipset_rows)
            }
            Self::Rtg {
                pixels,
                dims: (width, rows),
            } => {
                let (width, rows) = (*width as usize, *rows as usize);
                (&pixels[..width * rows], width, rows)
            }
        };
        if (width, rows) == canvas {
            out.clear();
            out.extend_from_slice(src);
        } else {
            fit_onto(src, width, rows, canvas, out);
        }
    }
}

/// The frame size a recording keeps throughout when it starts on an RTG
/// screen: the board's resolution, one file pixel per board pixel, since
/// any resample of a desktop's 1-pixel text strokes duplicates some rows
/// and columns and drops others. `None` records the chipset canvas.
fn rtg_canvas(rtg: Option<(u32, u32)>) -> Option<(usize, usize)> {
    rtg.filter(|&(width, rows)| width > 0 && rows > 0)
        .map(|(width, rows)| (width as usize, rows as usize))
}

/// Fit a `width` x `rows` picture whole onto `canvas` in `out`: one scale
/// on both axes, nearest-neighbour at each output pixel's source-span
/// centre, centred on black. Only a picture whose shape differs from the
/// canvas comes here (a mode change after the recording started).
fn fit_onto(src: &[u32], width: usize, rows: usize, canvas: (usize, usize), out: &mut Vec<u32>) {
    let (canvas_w, canvas_h) = canvas;
    out.clear();
    out.resize(canvas_w * canvas_h, 0xFF00_0000);
    if width == 0 || rows == 0 || canvas_w == 0 || canvas_h == 0 {
        return;
    }
    // Fill the canvas along the axis the picture reaches first.
    let (fit_w, fit_h) = if width * canvas_h >= rows * canvas_w {
        let h = (rows * canvas_w + width / 2) / width;
        (canvas_w, h.clamp(1, canvas_h))
    } else {
        let w = (width * canvas_h + rows / 2) / rows;
        (w.clamp(1, canvas_w), canvas_h)
    };
    let (x0, y0) = ((canvas_w - fit_w) / 2, (canvas_h - fit_h) / 2);
    for y in 0..fit_h {
        let sy = screenshot::scaled_source_row(y, rows, fit_h);
        let row = &src[sy * width..(sy + 1) * width];
        let dst = &mut out[(y0 + y) * canvas_w + x0..][..fit_w];
        for (x, px) in dst.iter_mut().enumerate() {
            *px = row[((2 * x + 1) * width / (2 * fit_w)).min(width - 1)];
        }
    }
}

struct Frame {
    // Repeated presentation generations share the encoder's scaled picture.
    picture: Option<Picture>,
    audio: Vec<(f32, f32)>,
}

pub(super) struct Recording {
    path: PathBuf,
    sender: SyncSender<Frame>,
    writer: JoinHandle<Result<VideoRecorder>>,
    generation: Option<u64>,
    last_emulated_frame: Option<u64>,
    /// Whether the canvas is an RTG board's native frame.
    native: bool,
    pub(super) failed: bool,
}

impl Recording {
    /// Start recording to `path`. `chipset_rows` is the chipset capture's
    /// height; `rtg` the native size of the RTG frame on show, if one is.
    pub(super) fn create(
        path: &Path,
        chipset_rows: usize,
        rtg: Option<(u32, u32)>,
    ) -> Result<(Self, Option<PathBuf>)> {
        Self::create_with_encoder(path, chipset_rows, rtg, VideoRecorder::push_frame)
    }

    fn create_with_encoder(
        path: &Path,
        chipset_rows: usize,
        rtg: Option<(u32, u32)>,
        mut encode: impl FnMut(&mut VideoRecorder, &[u32]) -> Result<()> + Send + 'static,
    ) -> Result<(Self, Option<PathBuf>)> {
        let native = rtg_canvas(rtg);
        let canvas = native.unwrap_or((FB_WIDTH, chipset_rows));
        let (mut recorder, mp4) = VideoRecorder::create_auto(path, canvas.0, canvas.1)?;
        let capture = recorder.path().to_owned();
        let (sender, receiver) = sync_channel::<Frame>(2);
        let writer = Builder::new()
            .name("copperline-recorder".into())
            .spawn(move || {
                let mut scratch = [Vec::new(), Vec::new()];
                let mut scaled = Vec::new();
                for frame in receiver {
                    if let Some(picture) = frame.picture {
                        picture.render(chipset_rows, canvas, &mut scratch, &mut scaled);
                    }
                    recorder.push_audio(&frame.audio);
                    encode(&mut recorder, &scaled)?;
                }
                Ok(recorder)
            })
            .inspect_err(|_| VideoRecorder::discard_claim(&capture))
            .with_context(|| format!("starting recorder for {}", capture.display()))?;
        Ok((
            Self {
                path: capture,
                sender,
                writer,
                generation: None,
                last_emulated_frame: None,
                native: native.is_some(),
                failed: false,
            },
            mp4,
        ))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Whether this recording's frames are an RTG board's native pixels
    /// (it started on an RTG screen) rather than the chipset canvas.
    pub(super) fn native(&self) -> bool {
        self.native
    }

    pub(super) fn begin_frame(&mut self, frame: u64) -> bool {
        self.last_emulated_frame.replace(frame) != Some(frame)
    }

    pub(super) fn submit(
        &mut self,
        generation: u64,
        audio: Vec<(f32, f32)>,
        picture: impl FnOnce() -> Picture,
    ) {
        if self.failed {
            return;
        }
        let picture = (self.generation != Some(generation)).then(picture);
        self.generation = Some(generation);
        self.failed |= self.sender.send(Frame { picture, audio }).is_err();
    }

    pub(super) fn finish(self, tail: &[(f32, f32)]) -> Result<f64> {
        drop(self.sender);
        let mut rec = self
            .writer
            .join()
            .ok()
            .context("recording worker panicked")??;
        rec.push_audio(tail);
        rec.finish()?;
        anyhow::ensure!(
            !self.failed,
            "recording interrupted before all frames were written"
        );
        Ok(rec.recorded_seconds())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_reports_encoder_failure_after_one_good_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interrupted.avi");
        let mut app = super::super::tests::test_app();
        let mut calls = 0;
        app.recorder = Some(
            Recording::create_with_encoder(&path, 2, None, move |avi, pixels| {
                calls += 1;
                // Exercise the real ZMBV frame-size error on the second frame.
                avi.push_frame(if calls == 2 { &[] } else { pixels })
            })
            .unwrap()
            .0,
        );

        // Sending past the bounded queue guarantees the producer observes
        // the writer's exit regardless of when the worker was scheduled.
        for _ in 0..5 {
            app.record_presented_picture(vec![(0.25, -0.25)]);
        }
        assert!(app.recorder.as_ref().unwrap().failed);
        app.stop_failed_recording();
        assert!(app.recorder.is_none());
        assert_eq!(
            app.osd.as_ref().unwrap().text,
            "Recording save failed (see log)"
        );
        let data = std::fs::read(path).unwrap();
        assert_eq!(u32::from_le_bytes(data[48..52].try_into().unwrap()), 1);
    }

    const BLACK: u32 = 0xFF00_0000;

    fn rtg(width: u32, rows: u32) -> Picture {
        Picture::Rtg {
            pixels: Arc::new((1..=width * rows).collect()),
            dims: (width, rows),
        }
    }

    fn render(picture: &Picture, chipset_rows: usize, canvas: (usize, usize)) -> Vec<u32> {
        let mut out = Vec::new();
        picture.render(chipset_rows, canvas, &mut Default::default(), &mut out);
        assert_eq!(out.len(), canvas.0 * canvas.1);
        out
    }

    #[test]
    fn rtg_recording_keeps_the_boards_native_pixels() {
        // 640x480 on the chipset canvas would repeat every ninth row and
        // column of the board's frame; its own canvas keeps each one once.
        let canvas = rtg_canvas(Some((640, 480))).unwrap();
        assert_eq!(canvas, (640, 480));
        let picture = rtg(640, 480);
        let Picture::Rtg { pixels, .. } = &picture else {
            unreachable!()
        };
        assert_eq!(&render(&picture, 537, canvas), pixels.as_slice());
        assert_eq!(rtg_canvas(None), None);
        assert_eq!(rtg_canvas(Some((0, 480))), None);
    }

    #[test]
    fn a_mode_change_mid_recording_is_fitted_whole_onto_the_canvas() {
        // Wider than the canvas: full width, centred between black rows,
        // each source pixel doubled.
        let out = render(&rtg(2, 1), 4, (4, 4));
        #[rustfmt::skip]
        assert_eq!(out, [
            BLACK, BLACK, BLACK, BLACK,
            1, 1, 2, 2,
            1, 1, 2, 2,
            BLACK, BLACK, BLACK, BLACK,
        ]);
        // Narrower: full height, centred between black columns.
        let out = render(&rtg(1, 2), 4, (4, 2));
        assert_eq!(out, [BLACK, 1, BLACK, BLACK, BLACK, 2, BLACK, BLACK]);

        // A chipset picture on an RTG canvas is framed as the chipset
        // capture first (FB_WIDTH x chipset_rows), then fitted: a 4:3
        // capture fills a 4:3 board canvas.
        let chipset = Picture::Chipset {
            pixels: vec![7; FB_WIDTH * 2],
            width: FB_WIDTH,
            rows: 2,
        };
        assert!(render(&chipset, 537, (640, 480)).iter().all(|&p| p == 7));
        // ... and keeps the chipset canvas unchanged when it is the canvas.
        assert_eq!(render(&chipset, 3, (FB_WIDTH, 3)), vec![7; FB_WIDTH * 3]);
    }
}
