// SPDX-License-Identifier: GPL-3.0-or-later

//! WHDLoad packages in a page.
//!
//! The page opens a package with [`WebWhdGame`], gives it the support
//! archives and whatever Kickstart images the visitor has, and builds a
//! machine around it with [`WebEmu::with_whdload`]: an A1200 with 8 MiB of
//! fast RAM and the game on two disks of its IDE port. The disks are in
//! memory and part of the machine's save states. What the game writes to
//! its own disk comes out of [`WebEmu::whdload_saves`], for the page to keep
//! from one visit to the next. See `copperline::whdload::memory`.

use super::{js_err, WebEmu};
use copperline::whdload::memory::{configure, game_disk, Game, Kickstarts};
use copperline::whdload::SupportArchives;
use wasm_bindgen::prelude::*;

/// An opened WHDLoad package.
#[wasm_bindgen]
pub struct WebWhdGame {
    game: Game,
    kickstarts: Kickstarts,
    support: Option<SupportArchives>,
}

#[wasm_bindgen]
impl WebWhdGame {
    /// Open an `.lha` or `.zip` package. Throws when it is neither, is
    /// damaged, or has no `.slave` in it.
    #[wasm_bindgen(constructor)]
    pub fn new(package: Vec<u8>) -> Result<WebWhdGame, JsValue> {
        Ok(WebWhdGame {
            game: Game::open(package).map_err(js_err)?,
            kickstarts: Kickstarts::default(),
            support: None,
        })
    }

    /// What identifies the package, whatever its file is called: the key to
    /// keep its saves under.
    pub fn id(&self) -> String {
        self.game.id()
    }

    /// The game's name as its slave gives it, if it does.
    pub fn title(&self) -> Option<String> {
        self.game.slave().name.clone()
    }

    /// Supply `WHDLoad_usr.lha` and, for the relocation tables of the
    /// Kickstart images, `skick346.lha`.
    pub fn set_support(&mut self, whdload: Vec<u8>, skick: Option<Vec<u8>>) {
        self.support = Some(SupportArchives { whdload, skick });
    }

    /// Add a Kickstart image the game may load, or its machine boot from,
    /// decrypted with `key` (a `rom.key`) if need be. Images are told apart
    /// by content, so the name is only for the log. Returns false when the
    /// file has no Kickstart in it.
    pub fn add_kickstart(&mut self, name: &str, rom: Vec<u8>, key: Option<Vec<u8>>) -> bool {
        self.kickstarts.add(name, rom, key.as_deref())
    }

    /// Whether a file is a Kickstart image, decrypted with `key` if need be.
    pub fn is_kickstart(rom: Vec<u8>, key: Option<Vec<u8>>) -> bool {
        Kickstarts::default().add("", rom, key.as_deref())
    }

    /// The images the game needs one of and has not been given, or undefined
    /// when it can start.
    pub fn missing_kickstart(&self) -> Option<String> {
        self.game
            .check_kickstarts(&self.kickstarts)
            .err()
            .map(|missing| missing.to_string())
    }
}

#[wasm_bindgen]
impl WebEmu {
    /// Build a machine with `game` in it: `new WebEmu("A1200", ...)` with
    /// more memory and the game's disks. If the A1200's own Kickstart 3.1
    /// is among the game's images it is fitted, and `whdload_has_rom`
    /// says so; otherwise the page supplies a ROM with `load_rom`.
    pub fn with_whdload(
        game: &WebWhdGame,
        video: Option<String>,
        floppy_drives: Option<f64>,
    ) -> Result<WebEmu, JsValue> {
        let mut config = Self::configuration(Some(WHDLOAD_MODEL), video, floppy_drives)?;
        configure(&mut config);
        let mut web = Self::build(config)?;
        web.fit_game(game).map_err(js_err)?;
        Ok(web)
    }

    /// The [`WebWhdGame::id`] of the game in this machine, or undefined. It
    /// follows `load_state`, like `machine_model`.
    pub fn whdload_id(&mut self) -> Option<String> {
        game_disk(&mut self.emu).map(|(id, _)| id)
    }

    /// Everything the game has written to its disk, or undefined when there
    /// is no game in the machine. It holds only the changes, so a page can
    /// call this every few seconds; one that finds it the same twice running
    /// did not catch the guest in the middle of writing a file.
    pub fn whdload_saves(&mut self) -> Result<Option<Vec<u8>>, JsValue> {
        match game_disk(&mut self.emu) {
            Some((_, disk)) => disk.session_overlay().map(Some).map_err(js_err),
            None => Ok(None),
        }
    }

    /// Put back what `whdload_saves` returned for the same game. Call
    /// before the first `run`: the guest reads the disk as it starts.
    pub fn load_whdload_saves(&mut self, saves: &[u8]) -> Result<(), JsValue> {
        self.require_local_session()?;
        let (_, disk) = game_disk(&mut self.emu)
            .ok_or_else(|| JsValue::from_str("There is no WHDLoad game in this machine"))?;
        disk.restore_session_overlay(saves).map_err(js_err)
    }

    /// Whether `with_whdload` fitted a Kickstart of the game's images.
    pub fn whdload_has_rom(&self) -> bool {
        self.whdload_has_rom
    }
}

/// The machine packages run on: a 68020 and AGA satisfy any slave.
const WHDLOAD_MODEL: &str = "A1200";

impl WebEmu {
    fn fit_game(&mut self, game: &WebWhdGame) -> anyhow::Result<()> {
        let support = game.support.as_ref();
        let support =
            support.ok_or_else(|| anyhow::anyhow!("the WHDLoad support archives are missing"))?;
        let mut volumes = game.game.volumes(support, &game.kickstarts)?;
        let rom = volumes.machine_rom.take();
        volumes.attach(&mut self.emu)?;
        self.netplay_eligible = false;
        self.whdload_has_rom = rom.is_some();
        if let Some(rom) = rom {
            self.emu.reload_rom(rom, None)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGE: &[u8] = include_bytes!("../../../tests/assets/whdload/TestGame.lha");

    /// The disks need WHDLoad's own archive, so a stand-in: a stored `.lha`
    /// is any archive that has the one member in it.
    fn support() -> Vec<u8> {
        let (name, data) = (b"WHDLoad/C/WHDLoad", b"not a program");
        let crc = copperline::lha::crc16(data);
        let mut header = vec![0, 0];
        header.extend(b"-lh0-");
        header.extend((data.len() as u32).to_le_bytes());
        header.extend((data.len() as u32).to_le_bytes());
        header.extend([0, 0, 0, 0, 0x20, 0, name.len() as u8]);
        header.extend(name);
        header.extend(crc.to_le_bytes());
        header[0] = (header.len() - 2) as u8;
        header[1] = header[2..]
            .iter()
            .fold(0, |sum: u8, b| sum.wrapping_add(*b));
        header.extend(data);
        header.push(0);
        header
    }

    #[test]
    fn a_games_saves_go_to_the_next_machine_and_into_states() {
        let mut game = WebWhdGame::new(PACKAGE.to_vec()).unwrap();
        assert_eq!(game.missing_kickstart(), None);
        game.set_support(support(), None);
        let mut web = WebEmu::with_whdload(&game, None, Some(2.0)).unwrap();
        assert_eq!(web.whdload_id(), Some(game.id()));
        assert_eq!(web.machine_model().as_deref(), Some("A1200"));
        assert!(!web.whdload_has_rom());

        let untouched = web.whdload_saves().unwrap().unwrap();
        let (_, disk) = game_disk(&mut web.emu).unwrap();
        disk.write_sectors(1000, &[0xA5; 512]).unwrap(); // in the volume
        let saves = web.whdload_saves().unwrap().unwrap();
        assert_ne!(saves, untouched);

        let mut next = WebEmu::with_whdload(&game, None, Some(2.0)).unwrap();
        assert_eq!(next.whdload_saves().unwrap().unwrap(), untouched);
        next.load_whdload_saves(&saves).unwrap();
        assert_eq!(next.whdload_saves().unwrap().unwrap(), saves);

        // A state brings the game and its saves to a machine without one.
        let state = next.save_state().unwrap();
        let mut plain = WebEmu::new(None, None, None).unwrap();
        assert_eq!(plain.whdload_id(), None);
        assert!(plain.whdload_saves().unwrap().is_none());
        plain.load_state(&state).unwrap();
        assert_eq!(plain.whdload_id(), Some(game.id()));
        assert_eq!(plain.whdload_saves().unwrap().unwrap(), saves);
    }
}
