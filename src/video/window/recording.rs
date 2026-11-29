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
    fn scale(&self, height: usize, narrow: &mut Vec<u32>, scaled: &mut Vec<u32>) {
        let (src, rows) = match self {
            Self::Chipset {
                pixels,
                width,
                rows,
            } if *width == FB_WIDTH => (pixels.as_slice(), *rows),
            Self::Chipset {
                pixels,
                width,
                rows,
            } => {
                screenshot::downsample_x_into(pixels, *width, *rows, FB_WIDTH, narrow);
                (narrow.as_slice(), *rows)
            }
            Self::Rtg {
                pixels,
                dims: (width, rows),
            } => {
                super::scale_rtg_capture(pixels, *width, *rows, narrow);
                (narrow.as_slice(), *rows as usize)
            }
        };
        screenshot::scale_y_into(src, FB_WIDTH, rows, height, scaled);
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
    pub(super) failed: bool,
}

impl Recording {
    pub(super) fn create(path: &Path, height: usize) -> Result<Self> {
        let mut recorder = VideoRecorder::create(path, FB_WIDTH, height)?;
        let (sender, receiver) = sync_channel::<Frame>(2);
        let writer = Builder::new()
            .name("copperline-recorder".into())
            .spawn(move || {
                let mut narrow = Vec::new();
                let mut scaled = Vec::new();
                for frame in receiver {
                    if let Some(picture) = frame.picture {
                        picture.scale(height, &mut narrow, &mut scaled);
                    }
                    recorder.push_audio(&frame.audio);
                    recorder.push_frame(&scaled)?;
                }
                Ok(recorder)
            })?;
        Ok(Self {
            path: path.to_owned(),
            sender,
            writer,
            generation: None,
            last_emulated_frame: None,
            failed: false,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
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
