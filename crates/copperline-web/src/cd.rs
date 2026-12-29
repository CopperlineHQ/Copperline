// SPDX-License-Identifier: GPL-3.0-or-later

//! The CD32's drive in a page: discs whose image files stay on the
//! visitor's disk and are read a block at a time as the drive gets to them.
//!
//! A page can read any part of a file the visitor picked
//! (`file.slice(a, b).arrayBuffer()`) without loading the rest, but only
//! asynchronously, while the core reads sectors in the middle of a frame.
//! [`WebCd`] is the meeting point: the page adds the image's files, then
//! after every `run` (and between tries of [`WebEmu::insert_cd`]) fetches
//! what [`WebCd::take_requests`] lists and hands it to [`WebCd::supply`].
//! `run` steps no frame the drive could reach a missing sector in, so a slow
//! fetch pauses the guest instead of failing its read. See
//! `copperline::cdrom::media`.

use super::{js_err, WebEmu};
use copperline::cdrom::media::PagedMedia;
use copperline::cdrom::CdImage;
use std::path::Path;
use wasm_bindgen::prelude::*;

/// The files of one disc image, held by the page.
#[wasm_bindgen]
#[derive(Default)]
pub struct WebCd {
    media: PagedMedia,
}

#[wasm_bindgen]
impl WebCd {
    #[wasm_bindgen(constructor)]
    pub fn new() -> WebCd {
        Self::default()
    }

    /// Add a file of the image, `size` bytes long, and return the number
    /// requests name it by. A cue sheet finds the files it lists by name,
    /// whatever directory or letter case it gives them in; when two files
    /// share one, `name` needs the directories that tell them apart.
    pub fn add_file(&self, name: &str, size: f64) -> u32 {
        self.media.add_file(name, size as u64)
    }

    /// The parts of the files wanted since the last call, as [file, offset,
    /// length] triples in one flat array. Each is asked for once.
    pub fn take_requests(&self) -> Vec<f64> {
        self.media
            .take_requests()
            .into_iter()
            .flat_map(|r| [f64::from(r.file), r.offset as f64, r.len as f64])
            .collect()
    }

    /// Hand over the bytes of a request. They are kept in a cache of
    /// bounded size, whatever the size of the disc.
    pub fn supply(&self, file: u32, offset: f64, bytes: &[u8]) -> Result<(), JsValue> {
        self.media
            .supply(file, offset as u64, bytes)
            .map_err(|e| js_err(e.into()))
    }

    /// Whether anything asked for has not been supplied yet.
    pub fn is_waiting(&self) -> bool {
        self.media.is_waiting()
    }
}

impl WebCd {
    /// Run something that opens disc images on this set. `None` when it
    /// stopped for want of blocks, which are now requests.
    fn attempt<T>(
        &self,
        operation: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<Option<T>> {
        match self.media.scope(operation) {
            Ok(value) => Ok(Some(value)),
            Err(_) if self.media.is_waiting() => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[wasm_bindgen]
impl WebEmu {
    /// Put the disc image `name` (one of the files added to `disc`: a cue
    /// sheet, ISO, NRG or CHD) in the CD drive. Returns false when parts of
    /// the files are needed first: serve `disc`'s requests and call again.
    /// Throws when it is not a disc image this build reads, or the machine
    /// has no CD drive.
    ///
    /// On a machine that has not run yet the disc is in the drive at power
    /// on; on a running one it goes in through the tray, with the
    /// media-change notification the guest expects.
    pub fn insert_cd(&mut self, disc: &WebCd, name: &str) -> Result<bool, JsValue> {
        self.require_local_session()?;
        self.insert_cd_inner(disc, name).map_err(js_err)
    }

    /// Take the disc out of the CD drive.
    pub fn eject_cd(&mut self) -> Result<(), JsValue> {
        self.require_local_session()?;
        self.emu.bus_mut().cd_eject_disc();
        Ok(())
    }

    /// File name of the disc in the CD drive, or undefined when it is empty
    /// or the machine has none.
    pub fn cd_name(&self) -> Option<String> {
        self.emu.bus().media_names().cd
    }

    /// Whether the drive has every sector the next frame may reach. While
    /// false, `run` steps nothing.
    pub fn cd_ready(&self) -> bool {
        self.emu.bus().cd_media_ready()
    }

    /// The CD32's 1 KiB of save memory (its EEPROM), or undefined on other
    /// machines. Games keep their saves here, and it lives only as long as
    /// this instance: a page that means to keep them stores it and gives it
    /// back through `load_cd32_nvram`.
    pub fn cd32_nvram(&self) -> Option<Vec<u8>> {
        self.emu
            .bus()
            .akiko
            .as_ref()
            .map(|akiko| akiko.nvram_bytes().to_vec())
    }

    /// Fill the CD32's save memory. Call before the first `run`: the guest
    /// may have read it already on a machine that has started.
    pub fn load_cd32_nvram(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        self.require_local_session()?;
        let akiko = self.emu.bus_mut().akiko.as_mut();
        akiko
            .ok_or_else(|| JsValue::from_str("Only the CD32 has save memory"))?
            .load_nvram_bytes(bytes)
            .map_err(js_err)
    }

    /// `load_state` for a state saved with a CD in the drive. The state
    /// names the disc but does not hold it, so it resumes from `disc`,
    /// which must have the same image files. Returns false, leaving the
    /// machine as it was, when parts of them are needed first: serve
    /// `disc`'s requests and call again.
    pub fn load_state_with_cd(&mut self, blob: &[u8], disc: &WebCd) -> Result<bool, JsValue> {
        self.require_local_session()?;
        self.load_state_with_cd_inner(blob, disc).map_err(js_err)
    }
}

impl WebEmu {
    fn insert_cd_inner(&mut self, disc: &WebCd, name: &str) -> anyhow::Result<bool> {
        if self.emu.bus().akiko.is_none() {
            anyhow::bail!("This machine has no CD drive; pick the CD32");
        }
        let path = Path::new(name);
        let Some(image) = disc.attempt(|| CdImage::load(path))? else {
            return Ok(false);
        };
        log::info!("cd: {name}: {}", image.describe());
        self.netplay_eligible = false;
        let bus = self.emu.bus_mut();
        if bus.emulated_cck() == 0 {
            if let Some(akiko) = bus.akiko.as_mut() {
                akiko.insert_disc(image);
            }
        } else {
            bus.cd_insert_disc(image, path);
        }
        Ok(true)
    }

    fn load_state_with_cd_inner(&mut self, blob: &[u8], disc: &WebCd) -> anyhow::Result<bool> {
        Ok(disc.attempt(|| self.restore_state(blob))?.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISO_SECTOR: usize = 2048;

    /// A page with one image file, serving whatever is asked for.
    struct Page {
        disc: WebCd,
        bytes: Vec<u8>,
        fetched: usize,
    }

    impl Page {
        fn new(name: &str, bytes: Vec<u8>) -> Self {
            let disc = WebCd::new();
            assert_eq!(disc.add_file(name, bytes.len() as f64), 0);
            Self {
                disc,
                bytes,
                fetched: 0,
            }
        }

        fn serve(&mut self) {
            for request in self.disc.take_requests().chunks_exact(3) {
                let (offset, len) = (request[1] as usize, request[2] as usize);
                self.disc
                    .media
                    .supply(0, offset as u64, &self.bytes[offset..offset + len])
                    .unwrap();
                self.fetched += len;
            }
        }
    }

    fn cd32() -> WebEmu {
        WebEmu::new(Some("CD32".into()), None, None).unwrap()
    }

    #[test]
    fn a_disc_goes_in_and_out_of_the_cd32_and_nowhere_else() {
        let page = Page::new("game.iso", vec![0; 64 * ISO_SECTOR]);
        let mut web = cd32();
        assert_eq!(web.cd_name(), None);
        assert!(web.insert_cd_inner(&page.disc, "game.iso").unwrap());
        assert_eq!(web.cd_name().as_deref(), Some("game.iso"));
        web.eject_cd().unwrap();
        assert_eq!(web.cd_name(), None);
        assert!(web.insert_cd_inner(&page.disc, "other.iso").is_err());

        let mut a1200 = WebEmu::new(Some("A1200".into()), None, None).unwrap();
        let refused = a1200.insert_cd_inner(&page.disc, "game.iso").unwrap_err();
        assert!(refused.to_string().contains("no CD drive"));
        assert_eq!(a1200.cd32_nvram(), None);
    }

    #[test]
    fn a_disc_inserted_at_a_reset_replaces_one_still_in_the_tray() {
        let first = Page::new("first.iso", vec![0; 64 * ISO_SECTOR]);
        let second = Page::new("second.iso", vec![0; 64 * ISO_SECTOR]);
        let mut web = cd32();
        web.emu.step_frame().unwrap();
        assert!(web.insert_cd_inner(&first.disc, "first.iso").unwrap());
        web.reset().unwrap();
        assert!(web.insert_cd_inner(&second.disc, "second.iso").unwrap());
        assert_eq!(web.cd_name().as_deref(), Some("second.iso"));
        while web.emulated_seconds() < 1.5 {
            web.emu.step_frame().unwrap();
        }
        assert_eq!(web.cd_name().as_deref(), Some("second.iso"));
    }

    #[test]
    fn an_image_with_headers_is_inserted_once_they_have_been_fetched() {
        let cue = b"FILE \"game.bin\" BINARY\n  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n";
        let mut page = Page::new("game.cue", cue.to_vec());
        page.disc.add_file("game.bin", (300 * ISO_SECTOR) as f64);
        let mut web = cd32();
        assert!(!web.insert_cd_inner(&page.disc, "game.cue").unwrap());
        assert!(page.disc.is_waiting());
        page.serve();
        assert!(web.insert_cd_inner(&page.disc, "game.cue").unwrap());
        assert_eq!(page.fetched, cue.len());
    }

    #[test]
    fn a_state_resumes_from_the_same_disc_and_not_without_it() {
        let page = Page::new("game.iso", vec![7; 64 * ISO_SECTOR]);
        let mut web = cd32();
        assert!(web.insert_cd_inner(&page.disc, "game.iso").unwrap());
        web.load_cd32_nvram(&[0x5A; 1024]).unwrap();
        let state = web.save_state().unwrap();

        let mut resumed = cd32();
        let missing = resumed.restore_state(&state).unwrap_err();
        assert!(format!("{missing:#}").contains("game.iso"), "{missing:#}");
        assert!(resumed
            .load_state_with_cd_inner(&state, &page.disc)
            .unwrap());
        assert_eq!(resumed.cd_name().as_deref(), Some("game.iso"));
        assert_eq!(resumed.cd32_nvram(), Some(vec![0x5A; 1024]));
    }
}
