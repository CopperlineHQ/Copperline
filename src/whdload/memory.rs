// SPDX-License-Identifier: GPL-3.0-or-later

//! WHDLoad packages on a host with no directories to stage them in: a
//! browser page.
//!
//! The package, the support archives and the Kickstart images come as bytes.
//! What goes on the two volumes is decided by the code [`super::prepare`]
//! uses; here they become the two disks of the A1200's IDE port, as the
//! libretro core has them, rather than mounted directories.
//!
//! The guest's writes stay with the disks. A frontend keeps the game's saves
//! by exporting the overlay of the game disk
//! ([`HardDriveImage::session_overlay`]) under [`Game::id`] and putting it
//! back over the same package later. That works only as long as the package
//! builds into the very same disk, so the layout of the volume (the builder
//! in [`crate::dirfs`], and the constants below) is part of the save format:
//! changing it loses people's saves. A test pins it.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};

use super::{
    add_kickstart, boot_volume, choose_kickstarts, choose_slave, parse_slave, sort_slaves,
    KickImage, MissingKickstart, SlaveInfo, SupportArchives, BOOT_PRIORITY, BOOT_VOLUME,
    FAST_RAM_BYTES, GAME_VOLUME, MACHINE_KICKSTART,
};
use crate::archive::Limits;
use crate::ata::IdeDrive;
use crate::config::{Config, BOOT_PRI_NEVER};
use crate::dirfs::{build_image_from_entries, is_volume_name, VolumeEntry};
use crate::diskimage::FileSystem;
use crate::emulator::Emulator;
use crate::harddrive::HardDriveImage;

/// The most a volume, and so a package's contents, may take up in memory.
const VOLUME_LIMIT: u64 = 128 * 1024 * 1024;
/// Room for a game to write new files in, such as a save disk or two.
const GAME_FREE_BYTES: u64 = 4 * 1024 * 1024;

/// WHDLoad keeps what a game writes in memory until the player quits the
/// game. Nobody does before closing a page, so have it write at once.
const WHDLOAD_ARGS: &str = "NoWriteCache";

/// The date on everything: a package must build into the same disk whenever
/// it is opened.
fn volume_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(946_684_800) // 1 January 2000
}

/// The Kickstart images a page has been given.
#[derive(Default)]
pub struct Kickstarts(Vec<KickImage>);

impl Kickstarts {
    /// Add the image in a ROM file, decrypting it with the contents of
    /// `rom.key` if it is a Cloanto one. False when there is none in it.
    pub fn add(&mut self, name: &str, data: Vec<u8>, key: Option<&[u8]>) -> bool {
        match KickImage::decode(PathBuf::from(name), data, key) {
            Some(image) => {
                add_kickstart(&mut self.0, image);
                true
            }
            None => false,
        }
    }
}

/// An opened package: its slave, and the disk with its files.
pub struct Game {
    slave_rel: PathBuf,
    slave: SlaveInfo,
    disk: HardDriveImage,
}

/// The two disks of a game that is ready to start.
pub struct Volumes {
    boot: HardDriveImage,
    game: HardDriveImage,
    /// The A1200's own Kickstart, if it was among the images. The machine
    /// boots best from it, and otherwise from AROS.
    pub machine_rom: Option<Vec<u8>>,
}

impl Game {
    /// Open an `.lha` or `.zip` package.
    pub fn open(package: Vec<u8>) -> Result<Self> {
        let limits = Limits {
            member_bytes: VOLUME_LIMIT,
            total_bytes: VOLUME_LIMIT,
            ..Limits::default()
        };
        let mut entries = crate::package::read_entries(package, limits)?;
        drop_unusable_wrappers(&mut entries);
        let mut slaves: Vec<PathBuf> = entries
            .iter()
            .filter(|(path, data)| {
                data.is_some()
                    && path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("slave"))
                    && !crate::package::is_rubbish(path)
            })
            .map(|(path, _)| path.clone())
            .collect();
        sort_slaves(&mut slaves);
        let slave_rel =
            choose_slave(slaves).context("no .slave file in it; not a WHDLoad package?")?;
        let slave = entries
            .iter()
            .find(|(path, _)| *path == slave_rel)
            .and_then(|(_, data)| data.as_deref())
            .context("the slave is missing")
            .and_then(parse_slave)
            .with_context(|| format!("parsing slave {}", slave_rel.display()))?;
        // The volume leaves out what it has no name for. That may be a
        // manual, but without the slave there is nothing to start.
        if let Some(name) = slave_rel.iter().find(|name| !is_volume_name(name)) {
            bail!(
                "{} is in it, but an Amiga disk cannot have the name {name:?} (30 characters at \
                 most, all of them Latin-1); rename it and pack the game again",
                slave_rel.display()
            );
        }
        let entries = entries
            .into_iter()
            .map(|(path, data)| VolumeEntry { path, data })
            .collect();
        let disk = disk(entries, GAME_VOLUME, "DH1", BOOT_PRI_NEVER, GAME_FREE_BYTES)?;
        Ok(Self {
            slave_rel,
            slave,
            disk,
        })
    }

    pub fn slave(&self) -> &SlaveInfo {
        &self.slave
    }

    /// The slave that will be started, as a path in the package.
    pub fn slave_path(&self) -> &Path {
        &self.slave_rel
    }

    /// What identifies the package's contents, to keep its saves under.
    pub fn id(&self) -> String {
        disk_id(&self.disk).unwrap_or_default()
    }

    /// Whether `kickstarts` has an image the slave can use, if it needs one.
    pub fn check_kickstarts(
        &self,
        kickstarts: &Kickstarts,
    ) -> std::result::Result<(), MissingKickstart> {
        choose_kickstarts(&self.slave, &kickstarts.0).map(|_| ())
    }

    /// Build the boot volume. The disks are as they were in the package:
    /// saves are the caller's to put back.
    pub fn volumes(&self, support: &SupportArchives, kickstarts: &Kickstarts) -> Result<Volumes> {
        let kicks = choose_kickstarts(&self.slave, &kickstarts.0)
            .map_err(|missing| anyhow::anyhow!("it needs a Kickstart image: {missing}"))?;
        let files = boot_volume(&self.slave_rel, Some(WHDLOAD_ARGS), support, &kicks)?;
        Ok(Volumes {
            boot: disk(files, BOOT_VOLUME, "DH0", BOOT_PRIORITY, 0)?,
            game: self.disk.session_copy()?,
            machine_rom: kicks.get(MACHINE_KICKSTART).map(|image| image.data.clone()),
        })
    }
}

impl Volumes {
    /// Fit both disks to the IDE port of a machine [`configure`] described,
    /// before it has run.
    pub fn attach(self, emu: &mut Emulator) -> Result<()> {
        let gayle = emu.bus_mut().gayle.as_mut();
        let gayle = gayle.context("this machine has no IDE port")?;
        gayle.attach_drive(0, IdeDrive::from_disk(self.boot));
        gayle.attach_drive(GAME_SLOT, IdeDrive::from_disk(self.game));
        Ok(())
    }
}

/// Take a package out of the folder all of it is in while the volume has no
/// name for that folder. A ZIP made on another system may wrap the game in
/// one with a longer name than AmigaDOS allows; nothing in the game goes by
/// it.
fn drop_unusable_wrappers(entries: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
    loop {
        let Some(wrapper) = entries.first().and_then(|(path, _)| path.iter().next()) else {
            return;
        };
        let wraps_all = entries.iter().all(|(path, data)| {
            let mut names = path.iter();
            names.next() == Some(wrapper) && (data.is_none() || names.next().is_some())
        });
        if !wraps_all || is_volume_name(wrapper) {
            return;
        }
        for (path, _) in entries.iter_mut() {
            *path = path.iter().skip(1).collect();
        }
        entries.retain(|(path, _)| !path.as_os_str().is_empty());
    }
}

/// The game volume's place on the IDE port.
const GAME_SLOT: usize = 1;

/// Give an A1200's configuration the memory a package runs in.
pub fn configure(config: &mut Config) {
    config.fast_ram_bytes = FAST_RAM_BYTES as usize;
}

/// The disk a running machine has its game on, and the package's
/// [`Game::id`]: also in a machine that came out of a save state.
pub fn game_disk(emu: &mut Emulator) -> Option<(String, &mut HardDriveImage)> {
    let gayle = emu.bus_mut().gayle.as_mut()?;
    let disk = gayle.hard_disk_mut(GAME_SLOT)?;
    Some((disk_id(disk)?, disk))
}

fn disk_id(disk: &HardDriveImage) -> Option<String> {
    let id = disk.session_id()?;
    Some(id.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn disk(
    entries: Vec<VolumeEntry>,
    volume: &str,
    device: &str,
    boot_pri: i8,
    free: u64,
) -> Result<HardDriveImage> {
    let filesystem = FileSystem::FFS;
    let time = volume_time();
    let image = build_image_from_entries(entries, volume, filesystem, free, VOLUME_LIMIT, time)?;
    HardDriveImage::from_memory(volume, image, device, "ide", boot_pri)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lha::tests::build_lha;
    use crate::whdload::tests::build_slave;

    const TEST_GAME: &[u8] = include_bytes!("../../tests/assets/whdload/TestGame.lha");

    fn support() -> SupportArchives {
        SupportArchives {
            whdload: build_lha(&[("WHDLoad/C/WHDLoad", b"whdload".as_slice())]),
            skick: Some(build_lha(&[(
                "Kickstarts/kick34005.A500.RTB",
                b"table".as_slice(),
            )])),
        }
    }

    /// A directory with the same contents gives the desktop its volume; the
    /// two must not differ in what they hold.
    #[test]
    fn a_volume_from_memory_is_the_one_a_directory_makes() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("Game/data/B", b"second".to_vec()),
            ("Game/data/a", vec![7; 100_000]),
            ("Game/Test.Slave", b"slave".to_vec()),
            ("readme", Vec::new()),
        ];
        let mut entries = vec![VolumeEntry {
            path: PathBuf::from("Game/saves"),
            data: None,
        }];
        std::fs::create_dir_all(dir.path().join("Game/saves")).unwrap();
        std::fs::create_dir_all(dir.path().join("Game/data")).unwrap();
        for (path, data) in files {
            std::fs::write(dir.path().join(path), &data).unwrap();
            entries.push(VolumeEntry {
                path: PathBuf::from(path),
                data: Some(data),
            });
        }
        let (fs, limit, time) = (FileSystem::FFS, VOLUME_LIMIT, volume_time());
        let host = crate::dirfs::build_image_at(dir.path(), "V", fs, limit, time).unwrap();
        let memory = build_image_from_entries(entries.clone(), "V", fs, 0, limit, time).unwrap();
        assert!(host == memory);
        entries.reverse();
        let reversed = build_image_from_entries(entries, "V", fs, 0, limit, time).unwrap();
        assert!(host == reversed, "the order of the archive must not matter");
    }

    #[test]
    fn names_amigados_cannot_tell_apart_are_one_entry() {
        let entry = |path: &str, data: &[u8]| VolumeEntry {
            path: PathBuf::from(path),
            data: Some(data.to_vec()),
        };
        let build = |entries| {
            build_image_from_entries(
                entries,
                "V",
                FileSystem::FFS,
                0,
                VOLUME_LIMIT,
                volume_time(),
            )
        };
        let merged = build(vec![entry("Data/one", b"old"), entry("data/ONE", b"new")]).unwrap();
        let single = build(vec![entry("Data/one", b"new")]).unwrap();
        assert!(merged == single);
        assert!(build(vec![entry("a", b""), entry("a/b", b"")]).is_err());
    }

    /// If this fails, saves people have in their browsers no longer fit the
    /// disks this build makes of their games. Do not just update the value.
    #[test]
    fn the_game_disk_saves_are_kept_against_does_not_change() {
        let game = Game::open(TEST_GAME.to_vec()).unwrap();
        assert_eq!(
            game.id(),
            "0c5483740d7ca2052c027acd4f60831405b2d55599b84343de31a859cec5e691"
        );
    }

    #[test]
    fn a_game_asks_for_the_kickstart_it_lacks_and_takes_it_byte_swapped() {
        let mut kick = vec![0x5A; 0x40000];
        kick[..4].copy_from_slice(&[0x11, 0x11, 0x4E, 0xF9]);
        let crc = crate::lha::crc16(&kick);
        let slave = build_slave(16, 0, 0x80000, 0, Some(("34005.A500", 0x40000, crc)));
        let package = build_lha(&[("Game/Test.Slave", slave.as_slice())]);
        let game = Game::open(package).unwrap();
        assert_eq!(game.slave_path(), Path::new("Game/Test.Slave"));

        let mut kickstarts = Kickstarts::default();
        assert!(!kickstarts.add("junk.rom", vec![0; 0x40000], None));
        let missing = game.check_kickstarts(&kickstarts).unwrap_err().to_string();
        assert!(missing.contains("34005.A500 (256 KiB"), "{missing}");
        assert!(game.volumes(&support(), &kickstarts).is_err());

        kick.chunks_exact_mut(2).for_each(|pair| pair.swap(0, 1));
        assert!(kickstarts.add("swapped.rom", kick, None));
        game.check_kickstarts(&kickstarts).unwrap();
        let volumes = game.volumes(&support(), &kickstarts).unwrap();
        assert!(volumes.machine_rom.is_none());
    }

    #[test]
    fn a_zip_of_a_package_is_a_package_too() {
        use std::io::Write;
        let slave = build_slave(16, 0, 0x80000, 0, None);
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in [
            ("__MACOSX/._Test.Slave", b"stub".as_slice()),
            ("Game/Test.Slave", slave.as_slice()),
            ("Game/disk.1", b"data".as_slice()),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        let zip = zip.finish().unwrap().into_inner();
        let lha = build_lha(&[
            ("Game/disk.1", b"data".as_slice()),
            ("Game/Test.Slave", slave.as_slice()),
        ]);
        assert_eq!(Game::open(zip).unwrap().id(), Game::open(lha).unwrap().id());
    }

    /// What the volume has no name for is left out, which must never be the
    /// game: a folder around all of it goes, and any other name is reported.
    #[test]
    fn a_slave_always_gets_onto_the_volume_or_the_package_is_refused() {
        let slave = build_slave(16, 0, 0x80000, 0, None);
        let long = "A Game With a Long Title (1992)(Publisher)";
        let package = |folder: &str| {
            build_lha(&[
                (format!("{folder}Test.Slave").as_str(), slave.as_slice()),
                (format!("{folder}data/disk.1").as_str(), b"data".as_slice()),
            ])
        };
        let bare = Game::open(package("")).unwrap();
        for folder in [format!("{long}/"), format!("{long}/{long} v1.2/")] {
            let game = Game::open(package(&folder)).unwrap();
            assert_eq!(game.slave_path(), Path::new("Test.Slave"));
            assert_eq!(game.id(), bare.id());
        }
        // A name that fits stays, for the game may go by it.
        let game = Game::open(package(&format!("{long}/Game/"))).unwrap();
        assert_eq!(game.slave_path(), Path::new("Game/Test.Slave"));
        assert_eq!(game.id(), Game::open(package("Game/")).unwrap().id());

        for path in [
            format!("Game/{long}/Test.Slave"),
            format!("Game/{long}.Slave"),
        ] {
            let package = build_lha(&[
                (path.as_str(), slave.as_slice()),
                ("Game/disk.1", b"data".as_slice()),
            ]);
            let error = format!("{:#}", Game::open(package).err().unwrap());
            assert!(
                error.contains(long) && error.contains("rename it"),
                "{error}"
            );
        }
    }

    #[test]
    fn something_else_is_refused() {
        let text = build_lha(&[("readme", b"text".as_slice())]);
        let refused = |bytes: Vec<u8>| format!("{:#}", Game::open(bytes).err().unwrap());
        assert!(refused(text).contains("no .slave file"));
        assert!(refused(vec![0; 1000]).contains("LHA archive"));
        assert!(refused(b"PK\x03\x04 cut short".to_vec()).contains("ZIP archive"));
    }
}
