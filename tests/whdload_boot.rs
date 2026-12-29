// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end WHDLoad boot regression: stage the committed `TestGame.lha`
//! fixture (tests/assets/whdload/) with the real WHDLoad support archives,
//! boot it in the built emulator, and assert the slave painted its teal
//! frame -- proving archive extraction, slave parsing, Kickstart
//! identification, boot-volume staging, the hostfs boot, and WHDLoad itself
//! handing control to the slave.
//!
//! The in-memory variant that the browser version uses is booted in this
//! process instead, on AROS too, and has its saves checked.
//!
//! Ignored under a plain `cargo test`; it skips cleanly (passing) when the
//! support archives (`tools/fetch-whdload.sh`) or, on the desktop's path, a
//! local Kickstart 3.1 (40.068 A1200) image are absent. See tests/README.md for the asset
//! contract.

use std::path::{Path, PathBuf};
use std::process::Command;

use copperline::config::{machine_profile_defaults, parse_machine_model};
use copperline::emulator::{build_machine, Emulator};
use copperline::whdload::memory::{configure, game_disk, Game, Kickstarts};
use copperline::whdload::{self, Options, SupportArchives, WhdbootAssets};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Local ROM assets: `COPPERLINE_TEST_ASSETS`, else `test-assets/`, else the
/// repo root (tests/README.md).
fn asset_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("COPPERLINE_TEST_ASSETS") {
        return PathBuf::from(dir);
    }
    let dir = repo_root().join("test-assets");
    if dir.is_dir() {
        return dir;
    }
    repo_root()
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "copperline-whdload-test-{}-{nanos}-{tag}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Escape a path for inclusion in a double-quoted TOML string.
fn toml_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

#[test]
#[ignore]
fn whdload_boots_the_test_slave_from_an_lha_package() {
    let whdboot_dir = repo_root().join("assets").join("whdboot");
    let whdload_archive = whdboot_dir.join(whdload::WHDLOAD_USR_ARCHIVE);
    if !whdload_archive.is_file() {
        eprintln!(
            "skipping whdload boot; {} not present (run tools/fetch-whdload.sh)",
            whdload_archive.display()
        );
        return;
    }
    let skick = whdboot_dir.join(whdload::SKICK_ARCHIVE);

    let temp = temp_dir("boot");
    let library = temp.join("library");
    let game = repo_root()
        .join("tests")
        .join("assets")
        .join("whdload")
        .join("TestGame.lha");

    // Stage once through the library to decide whether the local collection
    // holds a machine Kickstart; the spawned emulator then restages into the
    // same library (reusing the extraction, as a second launch would).
    let opts = Options {
        library: Some(library.clone()),
        kickstart_dirs: vec![asset_dir()],
        extra_args: None,
        assets: Some(WhdbootAssets {
            whdload_archive: whdload_archive.clone(),
            skick_archive: skick.is_file().then_some(skick),
        }),
    };
    let prepared = whdload::prepare(&game, &opts).expect("staging the fixture package");
    if prepared.machine_rom.is_none() {
        eprintln!(
            "skipping whdload boot; no Kickstart 3.1 (40.068 A1200) image found in {}",
            asset_dir().display()
        );
        return;
    }

    let config = temp.join("whdload.toml");
    std::fs::write(
        &config,
        format!(
            "[whdload]\ngame = \"{}\"\nlibrary = \"{}\"\nkickstarts = \"{}\"\n",
            toml_path(&game),
            toml_path(&library),
            toml_path(&asset_dir()),
        ),
    )
    .unwrap();

    let shot = temp.join("boot.png");
    let output = Command::new(env!("CARGO_BIN_EXE_copperline"))
        .env("COPPERLINE_WHDBOOT_DIR", &whdboot_dir)
        .args([
            "--config",
            config.to_str().unwrap(),
            "--noaudio",
            "--screenshot-after",
            "25",
            shot.to_str().unwrap(),
        ])
        .output()
        .expect("running the emulator");
    assert!(
        output.status.success(),
        "emulator failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The slave writes COLOR00 = $0B4 with all DMA off, so the whole frame
    // is that colour ($0B4 expands to 00/BB/44).
    let decoder = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(&shot).expect("screenshot written"),
    ));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().expect("png dimensions")];
    let info = reader.next_frame(&mut buf).unwrap();
    let rgba = &buf[..info.buffer_size()];
    let total = (info.width * info.height) as usize;
    let teal = rgba
        .chunks_exact(4)
        .filter(|px| px[0] == 0x00 && px[1] == 0xBB && px[2] == 0x44)
        .count();
    assert!(
        teal * 10 >= total * 9,
        "expected a solid $0B4 frame, got {teal}/{total} matching pixels"
    );

    std::fs::remove_dir_all(&temp).ok();
}

/// The support archives, unless they were not fetched.
fn support_archives() -> Option<SupportArchives> {
    let whdboot_dir = repo_root().join("assets").join("whdboot");
    let Ok(whdload) = std::fs::read(whdboot_dir.join(whdload::WHDLOAD_USR_ARCHIVE)) else {
        eprintln!("skipping whdload boot; no support archives (run tools/fetch-whdload.sh)");
        return None;
    };
    let skick = std::fs::read(whdboot_dir.join(whdload::SKICK_ARCHIVE)).ok();
    Some(SupportArchives { whdload, skick })
}

/// The machine the browser version runs a game on, without the game.
fn browser_machine(rom: Vec<u8>, ext: Option<Vec<u8>>) -> Emulator {
    let mut cfg = machine_profile_defaults(parse_machine_model("A1200").unwrap());
    configure(&mut cfg);
    let sink = Box::new(copperline::audio::NullSink);
    let mut emu = build_machine(&cfg, sink, false, true).unwrap();
    emu.reload_rom(rom, ext).unwrap();
    emu
}

fn aros() -> (Vec<u8>, Option<Vec<u8>>) {
    let part = |name: &str| std::fs::read(repo_root().join("assets/aros").join(name)).unwrap();
    (
        part("aros-amiga-m68k-rom.bin"),
        Some(part("aros-amiga-m68k-ext.bin")),
    )
}

fn run_to(emu: &mut Emulator, seconds: f64) {
    while emu.bus().emulated_seconds() < seconds {
        emu.step_frame().unwrap();
    }
}

/// Boot the fixture the way the browser version does, with no file but the
/// ROMs and archives read here: both volumes in memory on the IDE port.
#[test]
#[ignore]
fn whdload_boots_the_test_slave_from_memory() {
    let Some(support) = support_archives() else {
        return;
    };
    let mut kickstarts = Kickstarts::default();
    for entry in std::fs::read_dir(asset_dir()).unwrap().flatten() {
        let len = entry.metadata().map_or(0, |meta| meta.len());
        if matches!(len, 0x4_0000 | 0x8_0000) {
            let data = std::fs::read(entry.path()).unwrap();
            kickstarts.add(&entry.file_name().to_string_lossy(), data, None);
        }
    }
    let open = || Game::open(include_bytes!("assets/whdload/TestGame.lha").to_vec()).unwrap();

    // On AROS, which needs none of the visitor's ROMs, and on the A1200's
    // own Kickstart if there is one.
    let mut roms = vec![("AROS", aros())];
    match open().volumes(&support, &kickstarts).unwrap().machine_rom {
        Some(rom) => roms.push(("Kickstart 3.1", (rom, None))),
        None => eprintln!("no Kickstart 3.1 (40.068 A1200) image found; testing AROS alone"),
    }
    for (name, (rom, ext)) in roms {
        let mut emu = browser_machine(rom.clone(), ext.clone());
        let game = open();
        let volumes = game.volumes(&support, &kickstarts).unwrap();
        volumes.attach(&mut emu).unwrap();
        // Part way through the boot, with the disks in use.
        run_to(&mut emu, 3.0);
        let state = emu.save_state_bytes().unwrap();
        run_to(&mut emu, 30.0);
        // The slave writes COLOR00 = $0B4 with all DMA off.
        assert_eq!(emu.bus().denise.palette[0], 0x0B4, "{name}");
        let id = game.id();
        assert_eq!(game_disk(&mut emu).unwrap().0, id);

        // The state is whole: it resumes in a machine built with no game,
        // after every other copy of its disks has gone.
        drop((emu, game));
        let mut resumed = browser_machine(rom, ext);
        resumed.load_state_bytes(&state).unwrap();
        assert_eq!(game_disk(&mut resumed).unwrap().0, id);
        run_to(&mut resumed, 30.0);
        assert_eq!(resumed.bus().denise.palette[0], 0x0B4, "{name}, resumed");
    }
}

/// What a game writes is on its disk while it still runs, not only once it
/// is quit, and the next machine has it when its saves are put back.
#[test]
#[ignore]
fn a_whdload_games_saves_reach_the_next_machine() {
    let Some(support) = support_archives() else {
        return;
    };
    let game = Game::open(include_bytes!("assets/whdload/SaveGame.lha").to_vec()).unwrap();
    let mut saves: Option<Vec<u8>> = None;
    for count in 1..=3 {
        let (rom, ext) = aros();
        let mut emu = browser_machine(rom, ext);
        let volumes = game.volumes(&support, &Kickstarts::default()).unwrap();
        volumes.attach(&mut emu).unwrap();
        if let Some(saves) = &saves {
            let (_, disk) = game_disk(&mut emu).unwrap();
            disk.restore_session_overlay(saves).unwrap();
        }
        run_to(&mut emu, 30.0);
        assert_eq!(emu.bus().denise.palette[0], 0x222 * count);
        let (_, disk) = game_disk(&mut emu).unwrap();
        saves = Some(disk.session_overlay().unwrap());
    }
}
