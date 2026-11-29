// SPDX-License-Identifier: GPL-3.0-or-later

//! Command-line argument parsing for the Copperline binary: the flag
//! grammar, `--script` file expansion, and the parsed `CliArgs` shape.

use std::path::PathBuf;

use anyhow::{anyhow, bail, Result};

mod tokens;
use tokens::Arguments;

use copperline::config::ConfigOverrides;
use copperline::expect::{ExpectShotSpec, Tolerance};
use copperline::video::window::{
    parse_amiga_key, DiskChange, DiskChangeSpec, FrameDumpSpec, KeyPressSpec, DEFAULT_KEY_HOLD_MS,
};
use copperline::video::HOST_SHORTCUT_MODIFIER_LABEL;

#[derive(Debug)]
pub struct CliArgs {
    pub netplay: Option<copperline::netplay::ConnectionOptions>,
    pub netplay_invitation_out: Option<PathBuf>,
    pub netplay_spectator_invitation_out: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub rom_path: Option<PathBuf>,
    /// Positional floppy images: first in DF0, the rest in its swap playlist.
    pub boot_floppies: Vec<PathBuf>,
    /// Positional CD image for the configured CD32/CDTV drive.
    pub boot_cd: Option<PathBuf>,
    /// `--whdload GAME`: stage a WHDLoad package (.lha archive or
    /// directory) and boot straight into it (src/whdload.rs).
    pub whdload: Option<PathBuf>,
    /// `--run PROG`: warp launch -- stage a minimal boot volume around an
    /// ordinary Amiga executable on the host and boot straight into it
    /// (src/runprog.rs).
    pub run: Option<PathBuf>,
    /// `--run-args STRING`: extra guest command-line arguments appended to
    /// the `--run` program's invocation.
    pub run_args: Option<String>,
    /// `--run-stack BYTES`: issue `Stack BYTES` before the run program.
    pub run_stack: Option<u32>,
    /// `--run-detach`: start the run program asynchronously and close its CLI.
    pub run_detach: bool,
    /// `--exit-on-return`: end the session when the `--run` program
    /// returns and exit with its AmigaDOS return code (clamped to 0-255),
    /// or with status 4 if the run ends before it returns.
    pub exit_on_return: bool,
    /// `--coverage FILE`: count every instruction the `--run` program
    /// retires from its `LoadSeg()` on and write lcov line/function
    /// coverage to FILE when it exits or the run ends
    /// (src/profile/lcov.rs).
    pub coverage: Option<PathBuf>,
    /// `--coverage-source-map FROM=TO`: prefix rewrites applied to the
    /// source paths the coverage file names. Repeatable.
    pub coverage_source_map: Vec<(String, String)>,
    /// `--warp-boot`: warp boot -- run unpaced from power-on until the
    /// boot storage has been idle for `[emulation] warp_boot_idle`
    /// emulated seconds, then resume real-time pacing (src/warpboot.rs).
    pub warp_boot: bool,
    /// `--warp-until SECS`: warp boot until an absolute emulated
    /// timestamp instead of the storage-idle heuristic.
    pub warp_until: Option<f64>,
    /// `--screenshot-after SECS PATH`: save the framebuffer after SECS
    /// emulated seconds. Repeatable, like the scheduled-input flags: every
    /// occurrence is captured, and the run ends once the last one has
    /// fired.
    pub screenshot_after: Vec<(f32, PathBuf)>,
    /// Save screenshots and expectations as cropped original field pixels.
    pub native_screenshots: bool,
    /// `--expect-screenshot SECS PATH [TOLERANCE]`: capture the frame at
    /// SECS exactly as `--screenshot-after` would and compare it with the
    /// PNG at PATH (src/expect.rs). Repeatable; a failed comparison makes
    /// the process exit with status 3 once the run finishes.
    pub expect_screenshot: Vec<ExpectShotSpec>,
    /// `--save-state-after SECS PATH`: write a save state of the whole
    /// machine after SECS emulated seconds, then keep running (combine
    /// with --screenshot-after/--dump-frames to bound the run).
    /// Repeatable, like `--screenshot-after`.
    pub save_state_after: Vec<(f32, PathBuf)>,
    /// `--gif-after SECS PATH`: write an animated clip of the presented
    /// frames from SECS emulated seconds for `--gif-seconds` (default
    /// `[recording] clip_seconds`), an APNG when PATH ends in `.png` or
    /// `.apng` and a GIF otherwise. Repeatable; the run ends once every
    /// clip is complete.
    pub gif_after: Vec<(f32, PathBuf)>,
    /// `--gif-seconds N`: how many emulated seconds each `--gif-after`
    /// clip covers.
    pub gif_seconds: Option<f32>,
    /// `--load-state PATH`: restore a save state before entering the
    /// event loop, resuming from its emulated timeline.
    pub load_state: Option<PathBuf>,
    pub load_uss: Option<PathBuf>,
    /// `--benchmark-until SECS`: run frames directly, without opening a
    /// window, until the absolute emulated-time target is reached.
    pub benchmark_until: Option<f32>,
    /// `--gdb ADDR`: run a headless GDB remote-protocol server on ADDR,
    /// `:PORT`, or `PORT`, pausing at reset until the debugger resumes.
    /// Held as the listen address so the struct has one shape whether or
    /// not the `gdb` feature is compiled in; rejected at validation when
    /// it is not, like the control flags.
    pub gdb: Option<String>,
    /// `--gdb-gui ADDR`: attach a GDB remote-protocol server to the
    /// normal windowed session instead of owning the machine, the way
    /// `--control-gui` attaches the control server.
    pub gdb_gui: Option<String>,
    pub gdb_dialect: Option<String>,
    /// Explicit opt-in for unauthenticated GDB listeners outside loopback.
    pub allow_remote_debugging: bool,
    /// `--control ADDR`: run the headless Copperline Control Protocol
    /// server (JSON-RPC over loopback TCP), pausing at reset until a
    /// client resumes. `--control-token`/`--control-info` refine it.
    /// Kept as the raw listen address so the CLI parses without the
    /// `control` feature; a build without it rejects the flags in
    /// validation, and `main` assembles the server config at dispatch.
    pub control: Option<String>,
    /// `--control-gui ADDR`: attach a control server to the normal
    /// windowed session instead of owning the machine.
    pub control_gui: Option<String>,
    /// `--control-token TOKEN` / `--control-info PATH` for either mode.
    pub control_token: Option<String>,
    pub control_info: Option<PathBuf>,
    /// `--terminal`: show and drive the session in the controlling terminal
    /// (Kitty graphics and keyboard protocols) instead of a window, with
    /// `--terminal-fps` / `--terminal-log` refining it.
    pub terminal: bool,
    pub terminal_options: copperline::terminal::Options,
    /// Dump consecutive rendered frames after an emulated-time delay. This
    /// is intended for debugging flicker and frame-to-frame palette
    /// changes that a single screenshot cannot show.
    pub frame_dump: Option<FrameDumpSpec>,
    /// `--waveform PATH` (+ `--wave-trigger/--wave-duration/--wave-signals`):
    /// arm a trigger-based VCD logic-analyser capture of internal chipset
    /// signals for GTKWave (see docs/debugger/waveform.md).
    pub waveform: Option<copperline::waveform::WaveOptions>,
    /// Scripted key presses to inject after the window opens. Useful
    /// for headless testing of menus and modifier chords. `--type-after
    /// SECS TEXT` expands into these too, one press/release per typed
    /// key (src/typing.rs), so typed text rides the same scheduler.
    pub press_after: Vec<KeyPressSpec>,
    /// `--click-after SECS BUTTON DURATION_MS [PORT]`: at SECS seconds
    /// after the window opens, press the named mouse button
    /// (left/right/middle), hold for DURATION_MS, then release. The
    /// optional trailing PORT (1 or 2) names the controller port,
    /// defaulting to 1; the tuple carries it 0-based. Useful for headless
    /// testing of the mouse-button-driven wait prompts.
    pub click_after: Vec<(f32, MouseButtonKind, u32, u8)>,
    /// `--joy-after SECS BUTTON DURATION_MS [PORT]`: at SECS emulated
    /// seconds, press a joystick / CD32-pad control (up/down/left/right/
    /// red|fire/blue/green/yellow/play/rwd/ffw), hold for DURATION_MS,
    /// then release. PORT defaults to 2 (carried 0-based). Useful for
    /// headless testing of joystick-driven titles, especially CD32 games
    /// whose pad otherwise needs a calibrated physical gamepad.
    pub joy_after: Vec<(f32, JoyButtonKind, u32, u8)>,
    /// `--mouse-after SECS DX DY [PORT]`: at SECS emulated seconds, apply
    /// a relative mouse motion of (DX, DY) counter steps. PORT defaults
    /// to 1 (carried 0-based). Emitted by the input recorder one event
    /// per frame of recorded movement.
    pub mouse_after: Vec<(f32, i32, i32, u8)>,
    /// `--mouse-to-after SECS X Y [PORT]`: at SECS emulated seconds,
    /// servo the guest pointer to pixel (X, Y) of a `--screenshot-after`
    /// capture by watching sprite 0 and correcting relative motion until
    /// it lands. PORT defaults to 1 (carried 0-based). See
    /// `src/pointer.rs` for why absolute pointer positioning has to be
    /// closed-loop.
    pub mouse_to_after: Vec<(f32, i32, i32, u8)>,
    /// `--pot-after SECS X Y [PORT]`: at SECS emulated seconds, set an
    /// analogue controller's stick/paddle position (each axis 0-255, the
    /// count POTxDAT latches). PORT defaults to 2 (carried 0-based).
    pub pot_after: Vec<(f32, u8, u8, u8)>,
    /// `--pen-after SECS X Y [PORT]`: at SECS emulated seconds, hold the
    /// light pen over pixel (X, Y) of a `--screenshot-after` capture --
    /// the `--mouse-to-after` coordinates -- or lift it off the glass with
    /// a negative coordinate. PORT (carried 0-based) names the port the pen must be
    /// in; `None` means whichever port has the pen.
    pub pen_after: Vec<(f32, i32, i32, Option<u8>)>,
    /// `--record-input PATH`: record every input event that reaches the
    /// emulated machine for the whole run and write the scripted-input
    /// file to PATH on exit (the windowed toggle is the host shortcut
    /// modifier plus Shift+R).
    pub record_input: Option<PathBuf>,
    /// Scripted floppy media changes: inserts of explicit paths, deferring
    /// a disk image already configured in the TOML, and ejects
    /// (`--eject-disk-after`).
    pub disk_change_after: Vec<CliDiskChange>,
    /// Scripted CD swaps: (SECS, image path) pairs from --insert-cd-after,
    /// landing in whichever CD drive the machine has (CDTV, CD32, or a
    /// SCSI CD-ROM unit).
    pub cd_insert_after: Vec<(f32, PathBuf)>,
    /// `--freeze-after SECS`: press the freezer cartridge's button at SECS
    /// emulated seconds (`[cartridge] model`), one-shot each.
    pub freeze_after: Vec<f32>,
    /// Real-time stereo audio output through cpal. Enabled by default;
    /// `--noaudio` disables it, and `--audio-wav` selects WAV output.
    pub audio_live: bool,
    /// Whether `--audio` was passed explicitly. When set, live audio is forced
    /// on regardless of `[audio] output_enabled`; otherwise that config key (the
    /// GUI "Disabled" option) can turn default-on audio off.
    pub audio_live_forced: bool,
    /// `--audio-wav PATH`: dump the mixed stereo output to a WAV file
    /// (32-bit float, 44100 Hz). No live output. Useful for headless
    /// verification of the audio path.
    pub audio_wav: Option<PathBuf>,
    /// `--audio-stems DIR`: write per-granularity stem WAVs (selected by
    /// `--audio-stems-mode`) into DIR instead of a single mixed file. No
    /// live output; mutually exclusive with `--audio-wav`/`--audio`.
    pub audio_stems: Option<PathBuf>,
    /// `--audio-stems-mode LIST`: comma-separated granularities to write
    /// under `--audio-stems` (`master`, `source`, `channel`, combinable).
    pub audio_stems_mode: Option<Vec<copperline::audio::mux::StemGranularity>>,
    /// `--profile-live-audio SECS`: run a no-window Paula-to-cpal
    /// profile workload for SECS seconds. Use COPPERLINE_AUDIO_PROFILE=1
    /// to emit the live-audio counters while it runs.
    pub live_audio_profile_secs: Option<f32>,
    /// `--calibrate-gamepad`: run the interactive gamepad calibration and
    /// exit, without starting the emulator.
    pub calibrate_gamepad: bool,
    /// `--list-midi`: print the host MIDI endpoints and exit.
    pub list_midi: bool,
    /// `--list-serial-ports`: print the host serial ports and exit.
    pub list_serial_ports: bool,
    /// `--list-audio-devices`: print the host audio output devices and exit.
    pub list_audio_devices: bool,
    /// --list-monitors: print host displays and exit before loading assets.
    pub list_monitors: bool,
    /// `--list-net-interfaces`: print adapters usable for bridging and exit.
    pub list_net_interfaces: bool,
    pub list_disks: bool,
    /// `--list-cd-drives`: print the host's CD/DVD drives and exit.
    pub list_cd_drives: bool,
    /// The privileged half of the host-disk opener, and everything the
    /// unprivileged half wrote for it. What the words mean is private to those
    /// two halves and differs by host -- Windows names a process and a file to
    /// answer in, Linux a socket to answer down -- so they are kept as written
    /// and handed to the backend to read. Set only by this same program, which
    /// is why it is absent from `--help`.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub host_disk_broker: Option<Vec<String>>,
    /// Linux companion helper setup action: install, uninstall, or status.
    pub net_helper_action: Option<String>,
    /// `--sampler-list-audio-inputs`: print the host audio input devices (for
    /// `--sampler-audio-input`) and exit.
    pub list_sampler_inputs: bool,
    /// `--list-drive-profiles`: print the built-in hard-drive profiles (for
    /// `timing` / `--hd-timing`) and exit.
    pub list_drive_profiles: bool,
    /// Command-line machine overrides (`--model`, `--chipset`, `--cpu`,
    /// `--fpu`/`--no-fpu`, `--cpu-clock`, `--chip`, `--fast`, `--slow`,
    /// `--ram-init`, `--floppy-drives`).
    /// Applied on top of the config file (or the built-in defaults) before
    /// validation.
    pub overrides: ConfigOverrides,
    /// `--factory`: start from Copperline's own defaults, ignoring a
    /// configuration saved with Save default and an installation's
    /// `copperline.toml` beside the executable. An explicit `--config` (or
    /// `./copperline.toml`) still wins -- this says "not a default this run
    /// did not name", not "no configuration".
    pub factory: bool,
}

use copperline::video::window::{JoyButtonKind, MouseButtonKind};

#[derive(Debug, Clone, PartialEq)]
pub enum CliDiskChange {
    Explicit(DiskChangeSpec),
    Configured { secs: f32, drive_idx: usize },
}

/// Scripted-input directives accepted inside a `--script` file. These are
/// the flag names (without the leading dashes) whose effects accumulate;
/// anything else in a script is an error so a typo cannot silently change
/// emulator configuration.
const SCRIPT_DIRECTIVES: [&str; 17] = [
    "press-after",
    "key-after",
    "type",
    "type-after",
    "expect-screenshot",
    "hold-key-after",
    "click-after",
    "joy-after",
    "mouse-after",
    "mouse-to-after",
    "pot-after",
    "pen-after",
    "insert-disk-after",
    "defer-disk-insert",
    "eject-disk-after",
    "insert-cd-after",
    "freeze-after",
];

/// Split one script line into tokens: whitespace-separated, with
/// double-quoted tokens allowed to carry spaces (for disk-image paths).
fn tokenize_script_line(line: &str) -> Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut tok = String::new();
            loop {
                match chars.next() {
                    Some('"') => break,
                    Some(c) => tok.push(c),
                    None => return Err(anyhow!("unterminated quote in script line {line:?}")),
                }
            }
            tokens.push(tok);
        } else {
            let mut tok = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                tok.push(c);
                chars.next();
            }
            tokens.push(tok);
        }
    }
    Ok(tokens)
}

/// Expand one script when the parser reaches its option. Values belonging
/// to other options (for example `--run-args --script`) stay literal.
fn expand_script_file(path: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let text = std::fs::read_to_string(path).map_err(|e| anyhow!("reading script {path}: {e}"))?;
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tokens = tokenize_script_line(line)?;
        let Some((directive, rest)) = tokens.split_first() else {
            continue;
        };
        if !SCRIPT_DIRECTIVES.contains(&directive.as_str()) {
            return Err(anyhow!(
                "{path}:{}: {directive:?} is not a scripted-input directive \
                 (allowed: {})",
                lineno + 1,
                SCRIPT_DIRECTIVES.join(", ")
            ));
        }
        let flag = if directive == "type" {
            "type-after"
        } else {
            directive.as_str()
        };
        out.push(format!("--{flag}"));
        out.extend(rest.iter().cloned());
    }
    Ok(out)
}

/// Parse the next CLI argument as `T`: the common shape behind most of
/// this parser's `--flag VALUE` options, which otherwise each repeat the
/// same "missing argument" / "not a valid value" error-handling pair.
/// `missing` names what the whole flag needs when no argument follows;
/// `invalid` explains what shape this particular value must have.
fn next_arg<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = String>,
    missing: &str,
    invalid: &str,
) -> Result<T> {
    args.next()
        .ok_or_else(|| anyhow!("{missing}"))?
        .parse()
        .map_err(|_| anyhow!("{invalid}"))
}

/// Consume the optional trailing PORT token (exactly "1" or "2") a
/// scripted-input flag accepts after its fixed arguments, returning the
/// 0-based port index; anything else leaves the token for the main loop
/// and yields the flag's traditional default port. (A positional ROM/disk
/// path literally named "1" or "2" therefore cannot directly follow one
/// of these flags; name it "./1" instead.)
fn take_port_token(args: &mut Arguments, default_port: u8) -> u8 {
    take_port_token_upto(args, 2).unwrap_or(default_port - 1)
}

/// Consume an optional trailing PORT token naming one of the first
/// `max_port` ports (1-based on the command line, returned 0-based), or
/// leave the argument stream alone when the next token is not one. The
/// game ports are 1 and 2; the parallel-port adapter's sockets are 3 and 4,
/// which only the joystick directive can address.
fn take_port_token_upto(args: &mut Arguments, max_port: u8) -> Option<u8> {
    let port = match args.peek().map(String::as_str) {
        Some("1") => 0,
        Some("2") => 1,
        Some("3") if max_port >= 3 => 2,
        Some("4") if max_port >= 4 => 3,
        _ => return None,
    };
    args.next();
    Some(port)
}

fn unknown_option(option: &str) -> anyhow::Error {
    // Help is the public, feature-filtered option list. Keeping suggestions
    // tied to it avoids advertising internal broker flags or disabled code.
    let help = help_text();
    let options = help
        .split_once("Options:\n")
        .expect("help option section")
        .1;
    let mut candidates: Vec<_> = options
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|word| word.starts_with("--") && word.len() > 2)
        .collect();
    candidates.sort_unstable();
    candidates.dedup();
    let suggestion = if option.is_ascii() && (5..=64).contains(&option.len()) {
        let mut scored: Vec<_> = candidates
            .into_iter()
            .map(|candidate| (option_distance(option, candidate), candidate))
            .filter(|(distance, _)| *distance <= 2)
            .collect();
        scored.sort_unstable();
        match scored.as_slice() {
            [(distance, candidate), rest @ ..]
                if rest.first().is_none_or(|next| next.0 > *distance) =>
            {
                Some(*candidate)
            }
            _ => None,
        }
    } else {
        None
    };
    match suggestion {
        Some(candidate) => {
            anyhow!("unknown option {option:?}; did you mean {candidate:?}? (see --help)")
        }
        None => anyhow!("unknown option {option:?} (see --help)"),
    }
}

/// Edit distance including adjacent transpositions, a common flag typo.
fn option_distance(a: &str, b: &str) -> usize {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, value) in rows[0].iter_mut().enumerate() {
        *value = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            rows[i][j] = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                rows[i][j] = rows[i][j].min(rows[i - 2][j - 2] + 1);
            }
        }
    }
    rows[a.len()][b.len()]
}

pub fn parse_args_from<I>(args: I) -> Result<CliArgs>
where
    I: IntoIterator<Item = String>,
{
    let mut netplay_host = None::<PathBuf>;
    let mut netplay_join = None::<String>;
    let mut netplay_relay = None::<String>;
    let mut netplay_relay_only = false;
    let mut netplay_bind = None;
    let mut netplay_peers: Vec<std::net::SocketAddr> = Vec::new();
    let mut netplay_player = None;
    let mut netplay_players: Option<u8> = None;
    let mut netplay_session = None;
    let mut netplay_delay = None;
    let mut netplay_rollback = None;
    let mut netplay_spectators: Option<u8> = None;
    let mut netplay_spectator_invite = None::<PathBuf>;
    let mut netplay_watch = None::<String>;
    let mut config_path: Option<PathBuf> = None;
    let mut rom_path: Option<PathBuf> = None;
    let mut positional = Vec::new();
    let mut boot_floppies = Vec::new();
    let mut boot_cd = None;
    let mut whdload: Option<PathBuf> = None;
    let mut run: Option<PathBuf> = None;
    let mut warp_boot = false;
    let mut warp_until: Option<f64> = None;
    let mut run_args: Option<String> = None;
    let mut run_stack: Option<u32> = None;
    let mut run_detach = false;
    let mut exit_on_return = false;
    let mut coverage: Option<PathBuf> = None;
    let mut coverage_source_map: Vec<(String, String)> = Vec::new();
    let mut screenshot_after: Vec<(f32, PathBuf)> = Vec::new();
    let mut native_screenshots = false;
    let mut expect_screenshot: Vec<ExpectShotSpec> = Vec::new();
    let mut save_state_after: Vec<(f32, PathBuf)> = Vec::new();
    let mut gif_after: Vec<(f32, PathBuf)> = Vec::new();
    let mut gif_seconds: Option<f32> = None;
    let mut load_state: Option<PathBuf> = None;
    let mut load_uss = None;
    let mut benchmark_until: Option<f32> = None;
    let mut gdb: Option<String> = None;
    let mut gdb_gui: Option<String> = None;
    let mut gdb_dialect = None;
    let mut allow_remote_debugging = false;
    let mut control_listen: Option<String> = None;
    let mut control_gui_listen: Option<String> = None;
    let mut control_token: Option<String> = None;
    let mut control_info: Option<PathBuf> = None;
    let mut terminal = false;
    let mut terminal_options = copperline::terminal::Options::default();
    let mut dump_dir: Option<PathBuf> = None;
    let mut dump_start_secs: f32 = 0.0;
    let mut dump_count: Option<u32> = None;
    let mut press_after: Vec<KeyPressSpec> = Vec::new();
    let mut click_after: Vec<(f32, MouseButtonKind, u32, u8)> = Vec::new();
    let mut joy_after: Vec<(f32, JoyButtonKind, u32, u8)> = Vec::new();
    let mut mouse_after: Vec<(f32, i32, i32, u8)> = Vec::new();
    let mut mouse_to_after: Vec<(f32, i32, i32, u8)> = Vec::new();
    let mut pot_after: Vec<(f32, u8, u8, u8)> = Vec::new();
    let mut pen_after: Vec<(f32, i32, i32, Option<u8>)> = Vec::new();
    let mut record_input: Option<PathBuf> = None;
    let mut wave_path: Option<PathBuf> = None;
    let mut wave_trigger: Option<copperline::waveform::Trigger> = None;
    let mut wave_duration: Option<copperline::waveform::WaveDuration> = None;
    let mut wave_signals: Option<copperline::waveform::SignalSet> = None;
    let mut disk_change_after: Vec<CliDiskChange> = Vec::new();
    let mut cd_insert_after: Vec<(f32, PathBuf)> = Vec::new();
    let mut freeze_after: Vec<f32> = Vec::new();
    let mut factory = false;
    let mut audio_live = true;
    let mut explicit_audio_live = false;
    let mut explicit_noaudio = false;
    let mut audio_wav: Option<PathBuf> = None;
    let mut audio_stems: Option<PathBuf> = None;
    let mut audio_stems_mode: Option<Vec<copperline::audio::mux::StemGranularity>> = None;
    let mut live_audio_profile_secs: Option<f32> = None;
    let mut calibrate_gamepad = false;
    let mut list_midi = false;
    let mut list_serial_ports = false;
    let mut list_audio_devices = false;
    let mut list_monitors = false;
    let mut list_net_interfaces = false;
    let mut list_disks = false;
    let mut list_cd_drives = false;
    // Only the hosts with a privileged half of their own ever fill this in;
    // macOS has `authopen` and needs none.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(unused_mut))]
    let mut host_disk_broker: Option<Vec<String>> = None;
    let mut net_helper_action: Option<String> = None;
    let mut list_sampler_inputs = false;
    let mut list_drive_profiles = false;
    let mut overrides = ConfigOverrides::default();
    let mut args = Arguments::new(args);
    while let Some(a) = args.next_option()? {
        match a.as_str() {
            "--script" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow!("--script requires a path"))?;
                args.prepend(expand_script_file(&path)?);
            }
            "--calibrate-gamepad" => {
                calibrate_gamepad = true;
            }
            "--list-serial-ports" => {
                list_serial_ports = true;
            }
            "--list-midi" => {
                list_midi = true;
            }
            "--list-monitors" => list_monitors = true,
            "--list-audio-devices" => {
                list_audio_devices = true;
            }
            "--list-net-interfaces" => {
                list_net_interfaces = true;
            }
            "--list-disks" => {
                list_disks = true;
            }
            "--list-cd-drives" => {
                list_cd_drives = true;
            }
            "--list-drive-profiles" => {
                list_drive_profiles = true;
            }
            // Copperline talking to itself across a privilege boundary, not an
            // interface: the unprivileged half writes this command line, so
            // everything after the flag belongs to the backend that will read
            // it, and opening those disks is the whole of what this process
            // does -- nothing else can follow.
            #[cfg(any(windows, target_os = "linux"))]
            copperline::blockdev::BROKER_FLAG => {
                let rest: Vec<String> = args.by_ref().collect();
                if rest.is_empty() {
                    return Err(anyhow!(
                        "{} is used by Copperline itself",
                        copperline::blockdev::BROKER_FLAG
                    ));
                }
                host_disk_broker = Some(rest);
            }
            "--pcmcia-cf" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow!("--pcmcia-cf requires PATH (a hard-disk image)"))?;
                overrides.pcmcia_cf = Some(path);
            }
            "--pcmcia-sram" => {
                let size = args
                    .next()
                    .ok_or_else(|| anyhow!("--pcmcia-sram requires SIZE (64K..4M)"))?;
                overrides.pcmcia_sram = Some(size);
            }
            "--host-disk" | "--host-disk-read-only" => {
                let read_only = a == "--host-disk-read-only";
                let usage = format!("{a} requires DEVICE (and optionally an attachment point)");
                let device = args.next().ok_or_else(|| anyhow!(usage))?;
                // The attachment point is optional and only ever one of a
                // known set, so a following token that is not one is the next
                // flag rather than a mistake.
                let takes_attach = args.peek().is_some_and(|next| {
                    copperline::config::HostDiskAttach::all()
                        .iter()
                        .any(|a| a.token().eq_ignore_ascii_case(next))
                });
                let attach = takes_attach.then(|| args.next().expect("peeked"));
                overrides.host_disks.push(copperline::config::HostDiskArg {
                    device,
                    attach,
                    read_only,
                });
            }
            "--install-net-helper" => {
                if net_helper_action.is_some() {
                    return Err(anyhow!("only one network-helper action may be requested"));
                }
                net_helper_action = Some("install".to_string());
            }
            "--uninstall-net-helper" => {
                if net_helper_action.is_some() {
                    return Err(anyhow!("only one network-helper action may be requested"));
                }
                net_helper_action = Some("uninstall".to_string());
            }
            "--net-helper-status" => {
                if net_helper_action.is_some() {
                    return Err(anyhow!("only one network-helper action may be requested"));
                }
                net_helper_action = Some("status".to_string());
            }
            "--sampler-list-audio-inputs" => {
                list_sampler_inputs = true;
            }
            "--config" | "-c" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--config requires a path"))?;
                config_path = Some(PathBuf::from(v));
            }
            "--whdload" => {
                let v = args.next().ok_or_else(|| {
                    anyhow!("--whdload requires a game package (.lha/.zip archive or directory)")
                })?;
                whdload = Some(PathBuf::from(v));
            }
            "--run" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--run requires the path to an Amiga executable"))?;
                run = Some(PathBuf::from(v));
            }
            "--run-args" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--run-args requires an argument string"))?;
                run_args = Some(v);
            }
            "--run-stack" => {
                let bytes: u64 = next_arg(
                    &mut args,
                    "--run-stack requires BYTES",
                    "--run-stack BYTES must be an integer",
                )?;
                run_stack = Some(
                    copperline::runprog::validate_stack_size(bytes)
                        .map_err(|e| anyhow!("--run-stack: {e}"))?,
                );
            }
            "--run-detach" => run_detach = true,
            "--exit-on-return" => exit_on_return = true,
            "--coverage" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--coverage requires the lcov output path"))?;
                coverage = Some(PathBuf::from(v));
            }
            "--coverage-source-map" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--coverage-source-map requires FROM=TO"))?;
                let (from, to) = v
                    .split_once('=')
                    .ok_or_else(|| anyhow!("--coverage-source-map requires FROM=TO"))?;
                coverage_source_map.push((from.to_string(), to.to_string()));
            }
            "--warp-boot" => {
                warp_boot = true;
            }
            "--warp-until" => {
                let secs: f64 = next_arg(
                    &mut args,
                    "--warp-until requires SECS",
                    "--warp-until SECS must be a number",
                )?;
                if secs <= 0.0 || !secs.is_finite() {
                    bail!("--warp-until SECS must be a positive number of emulated seconds");
                }
                warp_until = Some(secs);
            }
            "--model" => {
                overrides.model = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--model requires a name (A500/A600/A1200/...)"))?,
                );
            }
            "--chipset" => {
                overrides.chipset = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--chipset requires OCS/ECS/AGA"))?,
                );
            }
            "--video" => {
                overrides.video = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--video requires PAL or NTSC"))?,
                );
            }
            "--cpu" => {
                overrides.cpu = Some(args.next().ok_or_else(|| {
                    anyhow!(
                        "--cpu requires a model (68000/68010/68EC020/68020/68EC030/68030/\
                         68EC040/68040/68EC060/68060)"
                    )
                })?);
            }
            "--fpu" => {
                overrides.fpu = Some(true);
            }
            "--no-fpu" => {
                overrides.fpu = Some(false);
            }
            "--full-screen" => {
                overrides.full_screen = Some(true);
                overrides.maximized = Some(false);
            }
            "--windowed" => {
                overrides.full_screen = Some(false);
                overrides.maximized = Some(false);
            }
            "--monitor" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--monitor requires a selector"))?;
                if value.starts_with("--") {
                    bail!("--monitor requires a selector before {value}");
                }
                let monitor: copperline::config::HostMonitor = value.parse()?;
                overrides.monitor = Some(monitor.to_string());
            }
            "--window-position" => {
                let mut coordinate = |axis| -> Result<i32> {
                    let value = args
                        .next()
                        .ok_or_else(|| anyhow!("--window-position requires X and Y coordinates"))?;
                    value.parse::<i32>().map_err(|_| {
                        anyhow!("--window-position {axis} must be a signed integer, got {value:?}")
                    })
                };
                overrides.window_position = Some([coordinate("X")?, coordinate("Y")?]);
            }
            "--maximized" => {
                overrides.full_screen = Some(false);
                overrides.maximized = Some(true);
            }
            "--window-scale" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--window-scale requires a multiplier (0.5 to 4.0)"))?;
                let scale: f64 = value
                    .parse()
                    .map_err(|_| anyhow!("--window-scale requires a multiplier (0.5 to 4.0)"))?;
                if !(0.5..=4.0).contains(&scale) {
                    bail!("--window-scale must be between 0.5 and 4.0, got {value}");
                }
                overrides.window_scale = Some(scale);
            }
            "--show-status-bar" => {
                overrides.status_bar = Some(true);
            }
            "--mt32-control-rom" => {
                overrides.mt32_control_rom = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--mt32-control-rom requires a path"))?,
                );
            }
            "--mt32-pcm-rom" => {
                overrides.mt32_pcm_rom = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--mt32-pcm-rom requires a path"))?,
                );
            }
            "--mt32-panel" => {
                overrides.mt32_panel = Some(true);
            }
            "--menu-scale" => {
                overrides.menu_scale = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--menu-scale requires 1x or 2x"))?,
                );
            }
            "--hide-status-bar" => {
                overrides.status_bar = Some(false);
            }
            "--perf-overlay" => {
                overrides.perf_overlay = Some(true);
            }
            "--cpu-clock" => {
                let mhz: f64 = next_arg(
                    &mut args,
                    "--cpu-clock requires MHZ",
                    "--cpu-clock MHZ must be a number",
                )?;
                overrides.cpu_clock_mhz = Some(mhz);
            }
            "--jit" => {
                overrides.cpu_jit = Some(true);
            }
            "--cpu-speed" => {
                let speed = args
                    .next()
                    .ok_or_else(|| anyhow!("--cpu-speed requires fixed or fastest"))?;
                // Validate here for an immediate, flag-named error; the
                // config validation repeats the check on the merged view.
                crate::config::parse_cpu_speed(&speed).map_err(|e| anyhow!("--cpu-speed: {e}"))?;
                overrides.cpu_speed = Some(speed);
            }
            "--no-jit" => {
                overrides.cpu_jit = Some(false);
            }
            "--clipboard" => {
                overrides.clipboard = Some(true);
            }
            "--no-clipboard" => {
                overrides.clipboard = Some(false);
            }
            "--chip" => {
                overrides.chip = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--chip requires a size (e.g. 512K, 1M, 2M)"))?,
                );
            }
            "--fast" => {
                overrides.fast = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--fast requires a size (e.g. 0, 4M, 8M)"))?,
                );
            }
            "--slow" => {
                overrides.slow = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--slow requires a size (e.g. 0, 512K)"))?,
                );
            }
            "--ram-init" => {
                overrides.ram_init = Some(args.next().ok_or_else(|| {
                    anyhow!("--ram-init requires zero, random[:SEED], pattern:WORD, or 0xWORD")
                })?);
            }
            "--motherboard" => {
                overrides.motherboard =
                    Some(args.next().ok_or_else(|| {
                        anyhow!("--motherboard requires a size (e.g. 0, 4M, 16M)")
                    })?);
            }
            "--accelerator" => {
                overrides.accelerator =
                    Some(args.next().ok_or_else(|| {
                        anyhow!("--accelerator requires a size (e.g. 0, 32M, 128M)")
                    })?);
            }
            "--floppy-drives" | "--fdd-drives" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--floppy-drives requires COUNT (0-4)"))?;
                overrides.floppy_drives = Some(parse_floppy_drive_count(&value)?);
            }
            "--hd-timing" => {
                let value = args.next().ok_or_else(|| {
                    anyhow!("--hd-timing requires instant, period, or a drive profile id")
                })?;
                copperline::config::DriveTiming::parse(&value)
                    .map_err(|e| anyhow!("--hd-timing: {e}"))?;
                overrides.hd_timing = Some(value);
            }
            // Absent from a build without the feature, so an unknown-argument
            // error names it rather than the flag quietly doing nothing.
            #[cfg(feature = "fluxbridge")]
            "--floppy-bridge" => {
                // The names this build accepts come from the library's driver
                // table, so the usage line cannot advertise a driver that is
                // not compiled in.
                let usage = format!(
                    "--floppy-bridge requires DFN INTERFACE ({})",
                    copperline::config::supported_bridge_drivers().join(", ")
                );
                let drive_s = args.next().ok_or_else(|| anyhow!(usage.clone()))?;
                let idx = parse_floppy_drive_idx(&drive_s, "--floppy-bridge")?;
                let interface = args.next().ok_or_else(|| anyhow!(usage))?;
                overrides.floppy_bridge[idx] = Some(interface);
            }
            #[cfg(feature = "fluxbridge")]
            "--floppy-bridge-port" => {
                const USAGE: &str = "--floppy-bridge-port requires DFN PORT";
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let idx = parse_floppy_drive_idx(&drive_s, "--floppy-bridge-port")?;
                overrides.floppy_bridge_port[idx] =
                    Some(args.next().ok_or_else(|| anyhow!(USAGE))?);
            }
            #[cfg(feature = "fluxbridge")]
            "--floppy-bridge-cable" => {
                const USAGE: &str = "--floppy-bridge-cable requires DFN CABLE \
                                     (a or b for a PC cable, 0-3 for Shugart)";
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let idx = parse_floppy_drive_idx(&drive_s, "--floppy-bridge-cable")?;
                overrides.floppy_bridge_cable[idx] =
                    Some(args.next().ok_or_else(|| anyhow!(USAGE))?);
            }
            #[cfg(feature = "fluxbridge")]
            "--floppy-bridge-mode" => {
                const USAGE: &str = "--floppy-bridge-mode requires DFN MODE \
                                     (normal, compatible, or stalling)";
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let idx = parse_floppy_drive_idx(&drive_s, "--floppy-bridge-mode")?;
                overrides.floppy_bridge_mode[idx] =
                    Some(args.next().ok_or_else(|| anyhow!(USAGE))?);
            }
            #[cfg(feature = "fluxbridge")]
            "--floppy-bridge-density" => {
                const USAGE: &str = "--floppy-bridge-density requires DFN DENSITY \
                                     (auto, dd, or hd)";
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let idx = parse_floppy_drive_idx(&drive_s, "--floppy-bridge-density")?;
                overrides.floppy_bridge_density[idx] =
                    Some(args.next().ok_or_else(|| anyhow!(USAGE))?);
            }
            #[cfg(feature = "fluxbridge")]
            "--floppy-replay-speed" | "--floppy-bridge-speed" => {
                const USAGE: &str = "--floppy-replay-speed requires DFN SPEED (normal, or fast)";
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let percent_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let idx = parse_floppy_drive_idx(&drive_s, "--floppy-replay-speed")?;
                overrides.floppy_bridge_speed[idx] = Some(parse_floppy_bridge_speed(&percent_s)?);
            }
            #[cfg(feature = "fluxbridge")]
            "--floppy-bridge-writable" => {
                const USAGE: &str = "--floppy-bridge-writable requires DFN";
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let idx = parse_floppy_drive_idx(&drive_s, "--floppy-bridge-writable")?;
                overrides.floppy_bridge_writable[idx] = true;
            }
            "--floppy-speed" | "--fdd-speed" => {
                let value = args.next().ok_or_else(|| {
                    anyhow!("--floppy-speed requires PERCENT (100, 200, 400, 800, or 0 for turbo)")
                })?;
                overrides.floppy_speed = Some(parse_floppy_speed(&value)?);
            }
            "--rtc-time" => {
                overrides.rtc_time = Some(args.next().ok_or_else(|| {
                    anyhow!("--rtc-time requires Unix seconds or \"YYYY-MM-DD HH:MM[:SS]\"")
                })?);
            }
            "--rtc-frozen" => {
                overrides.rtc_frozen = Some(true);
            }
            "--joystick" => {
                overrides.joystick = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--joystick requires a mode (gamepad/keyboard)"))?,
                );
            }
            "--port1" => {
                overrides.port1 = Some(args.next().ok_or_else(|| {
                    anyhow!(
                        "--port1 requires a device \
                         (mouse/gamepad-mouse/joystick/cd32/analogue/lightpen/none)"
                    )
                })?);
            }
            "--port2" => {
                overrides.port2 = Some(args.next().ok_or_else(|| {
                    anyhow!(
                        "--port2 requires a device (mouse/joystick/cd32/analogue/lightpen/none)"
                    )
                })?);
            }
            "--port3" => {
                overrides.port3 = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--port3 requires a device (joystick/none)"))?,
                );
            }
            "--port4" => {
                overrides.port4 = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--port4 requires a device (joystick/none)"))?,
                );
            }
            "--autofire" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--autofire requires a rate in Hz (0 = off)"))?;
                overrides.autofire_hz = Some(
                    value
                        .parse::<u8>()
                        .map_err(|_| anyhow!("--autofire rate must be a whole number of Hz"))?,
                );
            }
            "--netplay-host" => {
                netplay_host = Some(
                    args.next()
                        .ok_or_else(|| {
                            anyhow!("--netplay-host requires an invitation output path")
                        })?
                        .into(),
                );
            }
            "--netplay-join" => {
                netplay_join = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--netplay-join requires an invitation code"))?,
                );
            }
            "--netplay-relay" => {
                netplay_relay =
                    Some(args.next().ok_or_else(|| {
                        anyhow!("--netplay-relay requires an HTTPS iroh relay URL")
                    })?);
            }
            "--netplay-relay-only" => netplay_relay_only = true,
            "--netplay-bind" => {
                netplay_bind = Some(next_arg(
                    &mut args,
                    "--netplay-bind requires IP:PORT",
                    "invalid netplay bind address",
                )?)
            }
            "--netplay-peer" => netplay_peers.push(next_arg(
                &mut args,
                "--netplay-peer requires IP:PORT",
                "invalid netplay peer address",
            )?),
            "--netplay-player" => {
                netplay_player = Some(next_arg::<u8>(
                    &mut args,
                    "--netplay-player requires 1..4",
                    "invalid netplay player",
                )?)
            }
            "--netplay-players" => {
                netplay_players = Some(next_arg::<u8>(
                    &mut args,
                    "--netplay-players requires 2..4",
                    "invalid netplay player count",
                )?)
            }
            "--netplay-delay" => {
                netplay_delay = Some(next_arg::<u8>(
                    &mut args,
                    "--netplay-delay requires 0..6 frames",
                    "invalid netplay delay",
                )?)
            }
            "--netplay-rollback" => {
                netplay_rollback = Some(next_arg::<u8>(
                    &mut args,
                    "--netplay-rollback requires 1..12 frames",
                    "invalid netplay rollback window",
                )?)
            }
            "--netplay-session" => {
                netplay_session =
                    Some(args.next().ok_or_else(|| {
                        anyhow!("--netplay-session requires 32 hexadecimal digits")
                    })?)
            }
            "--netplay-spectators" => {
                netplay_spectators = Some(next_arg::<u8>(
                    &mut args,
                    "--netplay-spectators requires a count, 1..8",
                    "invalid netplay spectator count",
                )?)
            }
            "--netplay-spectator-invite" => {
                netplay_spectator_invite = Some(
                    args.next()
                        .ok_or_else(|| {
                            anyhow!("--netplay-spectator-invite requires an output path")
                        })?
                        .into(),
                );
            }
            "--netplay-watch" => {
                let usage =
                    "--netplay-watch requires a spectator invitation code or the host's IP:PORT";
                netplay_watch = Some(args.next().ok_or_else(|| anyhow!(usage))?);
            }
            "--run-ahead" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--run-ahead requires a frame count (0 = off)"))?;
                overrides.run_ahead_frames =
                    Some(value.parse::<u8>().map_err(|_| {
                        anyhow!("--run-ahead must be a whole number of frames (0..4)")
                    })?);
            }
            "--serial" => {
                overrides.serial = Some(args.next().ok_or_else(|| {
                    anyhow!(
                        "--serial requires a mode \
                         (off/stdout/midi/tcp/tcp-connect/pty/modem/device)"
                    )
                })?);
            }
            "--serial-device" => {
                overrides.serial_device = Some(args.next().ok_or_else(|| {
                    anyhow!("--serial-device requires a host serial port (/dev/tty... or COMn)")
                })?);
            }
            "--serial-connect" => {
                overrides.serial_connect =
                    Some(args.next().ok_or_else(|| {
                        anyhow!("--serial-connect requires an address (host:port)")
                    })?);
            }
            "--serial-session" => {
                overrides.serial_session =
                    Some(args.next().ok_or_else(|| {
                        anyhow!("--serial-session requires a scripted session file")
                    })?);
            }
            "--a2065-net" => {
                overrides.a2065_net = Some(args.next().ok_or_else(|| {
                    anyhow!("--a2065-net requires a backend (none/loopback/nat/bridge)")
                })?);
            }
            "--a2065-interface" => {
                overrides.a2065_interface = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--a2065-interface requires an adapter name"))?,
                );
            }
            "--hostsocket-net" => {
                overrides.hostsocket_net = Some(args.next().ok_or_else(|| {
                    anyhow!("--hostsocket-net requires a backend (none/loopback/nat/bridge/host)")
                })?);
            }
            "--hostsocket-interface" => {
                overrides.hostsocket_interface =
                    Some(args.next().ok_or_else(|| {
                        anyhow!("--hostsocket-interface requires an adapter name")
                    })?);
            }
            "--midi-out" => {
                overrides.midi_out = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--midi-out requires a device name"))?,
                );
            }
            "--midi-in" => {
                overrides.midi_in = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--midi-in requires a device name"))?,
                );
            }
            "--parallel" => {
                overrides.parallel = Some(args.next().ok_or_else(|| {
                    anyhow!("--parallel requires a device (none/printer/sampler/joystick-adapter)")
                })?);
            }
            "--sampler-audio-input" => {
                overrides.sampler_input = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--sampler-audio-input requires a device name"))?,
                );
            }
            "--sampler-input-gain" => {
                let gain: f32 = next_arg(
                    &mut args,
                    "--sampler-input-gain requires a value in dB (e.g. 0, 6, -6)",
                    "--sampler-input-gain must be a number",
                )?;
                overrides.sampler_gain = Some(gain);
            }
            "--audio-device" => {
                overrides.audio_device = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--audio-device requires a device name"))?,
                );
            }
            "--audio-channel-mode" => {
                overrides.audio_channel_mode = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--audio-channel-mode requires stereo or mono"))?,
                );
            }
            "--audio-filter" => {
                overrides.audio_filter = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--audio-filter requires auto, on, or off"))?,
                );
            }
            "--audio-stereo-separation" => {
                let v = args.next().ok_or_else(|| {
                    anyhow!("--audio-stereo-separation requires a percent (0-100)")
                })?;
                overrides.audio_stereo_separation =
                    Some(v.parse::<u16>().map_err(|_| {
                        anyhow!("--audio-stereo-separation must be a number 0-100")
                    })?);
            }
            "--mouse-sensitivity" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--mouse-sensitivity requires a value (0-100)"))?;
                overrides.mouse_sensitivity = Some(
                    v.parse::<u16>()
                        .map_err(|_| anyhow!("--mouse-sensitivity must be a number 0-100"))?,
                );
            }
            "--mouse-capture" => {
                let v = args.next().ok_or_else(|| {
                    anyhow!("--mouse-capture requires a mode (click, auto, or manual)")
                })?;
                overrides.mouse_capture = Some(v);
            }
            "--click-after" => {
                const USAGE: &str = "--click-after requires SECS BUTTON DURATION_MS";
                let secs: f32 = next_arg(&mut args, USAGE, "--click-after SECS must be a number")?;
                let button_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let button = match button_s.as_str() {
                    "left" | "lmb" | "l" => MouseButtonKind::Left,
                    "right" | "rmb" | "r" => MouseButtonKind::Right,
                    "middle" | "mmb" | "m" => MouseButtonKind::Middle,
                    _ => return Err(anyhow!("--click-after BUTTON must be left/right/middle")),
                };
                let dur_ms: u32 = next_arg(
                    &mut args,
                    USAGE,
                    "--click-after DURATION_MS must be a number",
                )?;
                let port = take_port_token(&mut args, 1);
                click_after.push((secs, button, dur_ms, port));
            }
            "--joy-after" => {
                const USAGE: &str = "--joy-after requires SECS BUTTON DURATION_MS";
                let secs: f32 = next_arg(&mut args, USAGE, "--joy-after SECS must be a number")?;
                let button_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let button = JoyButtonKind::parse(&button_s).ok_or_else(|| {
                    anyhow!(
                        "--joy-after BUTTON must be up/down/left/right/red/blue/green/yellow/play/rwd/ffw"
                    )
                })?;
                let dur_ms: u32 =
                    next_arg(&mut args, USAGE, "--joy-after DURATION_MS must be a number")?;
                let port = take_port_token_upto(&mut args, 4).unwrap_or(1);
                joy_after.push((secs, button, dur_ms, port));
            }
            "--pen-after" => {
                const USAGE: &str = "--pen-after requires SECS X Y";
                let secs: f32 = next_arg(&mut args, USAGE, "--pen-after SECS must be a number")?;
                let x: i32 = next_arg(&mut args, USAGE, "--pen-after X must be an integer")?;
                let y: i32 = next_arg(&mut args, USAGE, "--pen-after Y must be an integer")?;
                let port = take_port_token_upto(&mut args, 2);
                pen_after.push((secs, x, y, port));
            }
            "--mouse-to-after" => {
                const USAGE: &str = "--mouse-to-after requires SECS X Y";
                let secs: f32 =
                    next_arg(&mut args, USAGE, "--mouse-to-after SECS must be a number")?;
                let x: i32 = next_arg(&mut args, USAGE, "--mouse-to-after X must be an integer")?;
                let y: i32 = next_arg(&mut args, USAGE, "--mouse-to-after Y must be an integer")?;
                let port = take_port_token(&mut args, 1);
                mouse_to_after.push((secs, x, y, port));
            }
            "--mouse-after" => {
                const USAGE: &str = "--mouse-after requires SECS DX DY";
                let secs: f32 = next_arg(&mut args, USAGE, "--mouse-after SECS must be a number")?;
                let dx: i32 = next_arg(&mut args, USAGE, "--mouse-after DX must be an integer")?;
                let dy: i32 = next_arg(&mut args, USAGE, "--mouse-after DY must be an integer")?;
                let port = take_port_token(&mut args, 1);
                mouse_after.push((secs, dx, dy, port));
            }
            "--pot-after" => {
                const USAGE: &str = "--pot-after requires SECS X Y";
                let secs: f32 = next_arg(&mut args, USAGE, "--pot-after SECS must be a number")?;
                let x: u8 = next_arg(&mut args, USAGE, "--pot-after X must be a number 0-255")?;
                let y: u8 = next_arg(&mut args, USAGE, "--pot-after Y must be a number 0-255")?;
                let port = take_port_token(&mut args, 2);
                pot_after.push((secs, x, y, port));
            }
            "--record-input" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--record-input requires a path"))?;
                record_input = Some(PathBuf::from(v));
            }
            "--insert-disk-after" => {
                const USAGE: &str = "--insert-disk-after requires SECS DFN PATH";
                let secs: f32 = next_arg(
                    &mut args,
                    USAGE,
                    "--insert-disk-after SECS must be a number",
                )?;
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let drive_idx = parse_floppy_drive_idx(&drive_s, "--insert-disk-after")?;
                let path = args.next().ok_or_else(|| anyhow!(USAGE))?;
                disk_change_after.push(CliDiskChange::Explicit(DiskChangeSpec {
                    secs,
                    drive_idx,
                    change: DiskChange::Insert {
                        path: PathBuf::from(path),
                        write_protected: true,
                    },
                }));
            }
            "--defer-disk-insert" => {
                const USAGE: &str = "--defer-disk-insert requires SECS DFN";
                let secs: f32 = next_arg(
                    &mut args,
                    USAGE,
                    "--defer-disk-insert SECS must be a number",
                )?;
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let drive_idx = parse_floppy_drive_idx(&drive_s, "--defer-disk-insert")?;
                disk_change_after.push(CliDiskChange::Configured { secs, drive_idx });
            }
            "--eject-disk-after" => {
                const USAGE: &str = "--eject-disk-after requires SECS DFN";
                let secs: f32 =
                    next_arg(&mut args, USAGE, "--eject-disk-after SECS must be a number")?;
                let drive_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let drive_idx = parse_floppy_drive_idx(&drive_s, "--eject-disk-after")?;
                disk_change_after.push(CliDiskChange::Explicit(DiskChangeSpec {
                    secs,
                    drive_idx,
                    change: DiskChange::Eject,
                }));
            }
            "--insert-cd-after" => {
                const USAGE: &str = "--insert-cd-after requires SECS PATH";
                let secs: f32 =
                    next_arg(&mut args, USAGE, "--insert-cd-after SECS must be a number")?;
                let path = args.next().ok_or_else(|| anyhow!(USAGE))?;
                cd_insert_after.push((secs, PathBuf::from(path)));
            }
            "--freeze-after" => {
                let secs: f32 = next_arg(
                    &mut args,
                    "--freeze-after requires SECS",
                    "--freeze-after SECS must be a number",
                )?;
                freeze_after.push(secs);
            }
            "--cartridge-rom" => {
                overrides.cartridge_rom = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--cartridge-rom requires an image path"))?,
                );
            }
            "--cartridge" => {
                overrides.cartridge =
                    Some(args.next().ok_or_else(|| {
                        anyhow!("--cartridge requires a model (none/hrtmon/demon2)")
                    })?);
            }
            "--press-after" => {
                const USAGE: &str = "--press-after requires SECS KEY";
                let secs: f32 = next_arg(&mut args, USAGE, "--press-after SECS must be a number")?;
                let key_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let rawkey = parse_amiga_key(&key_s)
                    .ok_or_else(|| anyhow!("--press-after KEY: unknown key {:?}", key_s))?;
                press_after.push(KeyPressSpec {
                    secs,
                    rawkey,
                    hold_ms: DEFAULT_KEY_HOLD_MS,
                });
            }
            "--type-after" => {
                const USAGE: &str = "--type-after requires SECS TEXT";
                let secs: f32 = next_arg(&mut args, USAGE, "--type-after SECS must be a number")?;
                let text = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let (keys, untypable) =
                    copperline::typing::keystrokes_for_text(&copperline::typing::unescape(&text));
                if !untypable.is_empty() {
                    return Err(anyhow!(
                        "--type-after TEXT: no key on the Amiga keyboard for {:?}",
                        untypable.into_iter().collect::<String>()
                    ));
                }
                press_after.extend(keys.into_iter().map(|k| KeyPressSpec {
                    secs: secs + k.offset_ms as f32 / 1000.0,
                    rawkey: k.rawkey,
                    hold_ms: k.hold_ms,
                }));
            }
            "--key-after" | "--hold-key-after" => {
                const USAGE: &str = "--key-after requires SECS KEY DURATION_MS";
                let secs: f32 = next_arg(&mut args, USAGE, "--key-after SECS must be a number")?;
                let key_s = args.next().ok_or_else(|| anyhow!(USAGE))?;
                let rawkey = parse_amiga_key(&key_s)
                    .ok_or_else(|| anyhow!("--key-after KEY: unknown key {:?}", key_s))?;
                let hold_ms: u32 =
                    next_arg(&mut args, USAGE, "--key-after DURATION_MS must be a number")?;
                press_after.push(KeyPressSpec {
                    secs,
                    rawkey,
                    hold_ms,
                });
            }
            "--native-screenshots" => native_screenshots = true,
            "--screenshot-after" => {
                const USAGE: &str = "--screenshot-after requires SECS PATH";
                let secs: f32 =
                    next_arg(&mut args, USAGE, "--screenshot-after SECS must be a number")?;
                let path = args.next().ok_or_else(|| anyhow!(USAGE))?;
                screenshot_after.push((secs, PathBuf::from(path)));
            }
            "--expect-screenshot" => {
                const USAGE: &str = "--expect-screenshot requires SECS PATH [TOLERANCE]";
                let secs: f32 = next_arg(
                    &mut args,
                    USAGE,
                    "--expect-screenshot SECS must be a number",
                )?;
                let path = args.next().ok_or_else(|| anyhow!(USAGE))?;
                // The tolerance is optional and numeric; anything else is
                // the next flag or a positional path and stays put. A number
                // that is no tolerance is a mistake, though, not a ROM path.
                let tolerance = match args.peek() {
                    Some(token) => match Tolerance::parse(token) {
                        Some(tolerance) => {
                            args.next();
                            tolerance
                        }
                        None if token.starts_with(|c: char| c.is_ascii_digit() || c == '.')
                            && token.parse::<f64>().is_ok() =>
                        {
                            bail!(
                                "--expect-screenshot TOLERANCE must be a fraction from 0 to 1 \
                                 or a whole number of pixels, got {token}"
                            );
                        }
                        None => Tolerance::Exact,
                    },
                    None => Tolerance::Exact,
                };
                expect_screenshot.push(ExpectShotSpec {
                    secs,
                    path: PathBuf::from(path),
                    tolerance,
                });
            }
            "--save-state-after" => {
                const USAGE: &str = "--save-state-after requires SECS PATH";
                let secs: f32 =
                    next_arg(&mut args, USAGE, "--save-state-after SECS must be a number")?;
                let path = args.next().ok_or_else(|| anyhow!(USAGE))?;
                save_state_after.push((secs, PathBuf::from(path)));
            }
            "--gif-after" => {
                const USAGE: &str = "--gif-after requires SECS PATH";
                let secs: f32 = next_arg(&mut args, USAGE, "--gif-after SECS must be a number")?;
                let path = args.next().ok_or_else(|| anyhow!(USAGE))?;
                gif_after.push((secs, PathBuf::from(path)));
            }
            "--gif-seconds" => {
                const USAGE: &str = "--gif-seconds requires a number of emulated seconds";
                let secs: f32 = next_arg(&mut args, USAGE, "--gif-seconds N must be a number")?;
                if !(secs > 0.0 && secs <= copperline::gifclip::MAX_CLIP_SECONDS as f32) {
                    return Err(anyhow!(
                        "--gif-seconds must be between 0 and {} seconds, got {secs}",
                        copperline::gifclip::MAX_CLIP_SECONDS
                    ));
                }
                gif_seconds = Some(secs);
            }
            "--load-uss" => {
                load_uss = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| anyhow!("--load-uss requires a path"))?,
                ));
            }
            "--load-state" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--load-state requires a path"))?;
                load_state = Some(PathBuf::from(v));
            }
            "--benchmark-until" | "--bench-until" => {
                let secs: f32 = next_arg(
                    &mut args,
                    "--benchmark-until requires SECS",
                    "--benchmark-until SECS must be a number",
                )?;
                if secs <= 0.0 {
                    return Err(anyhow!("--benchmark-until SECS must be greater than zero"));
                }
                benchmark_until = Some(secs);
            }
            "--gdb" | "--gdb-listen" => {
                let listen = args
                    .next()
                    .ok_or_else(|| anyhow!("--gdb requires ADDR, :PORT, or PORT"))?;
                gdb = Some(listen);
            }
            "--allow-remote-debugging" => allow_remote_debugging = true,
            "--gdb-dialect" => {
                let dialect = args
                    .next()
                    .ok_or_else(|| anyhow!("--gdb-dialect requires standard or bartman"))?;
                if !matches!(dialect.as_str(), "standard" | "bartman") {
                    return Err(anyhow!("--gdb-dialect requires standard or bartman"));
                }
                gdb_dialect = Some(dialect);
            }
            "--gdb-gui" => {
                let listen = args
                    .next()
                    .ok_or_else(|| anyhow!("--gdb-gui requires ADDR, :PORT, or PORT"))?;
                gdb_gui = Some(listen);
            }
            "--control" => {
                let listen = args
                    .next()
                    .ok_or_else(|| anyhow!("--control requires ADDR, :PORT, or PORT"))?;
                control_listen = Some(listen);
            }
            "--control-gui" => {
                let listen = args
                    .next()
                    .ok_or_else(|| anyhow!("--control-gui requires ADDR, :PORT, or PORT"))?;
                control_gui_listen = Some(listen);
            }
            "--control-token" => {
                let token = args
                    .next()
                    .ok_or_else(|| anyhow!("--control-token requires a token string"))?;
                control_token = Some(token);
            }
            "--control-info" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow!("--control-info requires a file path"))?;
                control_info = Some(PathBuf::from(path));
            }
            "--terminal" => terminal = true,
            "--terminal-fps" => {
                let fps: f32 = next_arg(
                    &mut args,
                    "--terminal-fps requires N",
                    "--terminal-fps N must be a number",
                )?;
                if !(fps > 0.0 && fps.is_finite()) {
                    return Err(anyhow!("--terminal-fps N must be greater than zero"));
                }
                terminal_options.max_fps = Some(fps);
            }
            "--terminal-log" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow!("--terminal-log requires a file path"))?;
                terminal_options.log_path = Some(PathBuf::from(path));
            }
            "--dump-frames" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow!("--dump-frames requires a directory"))?;
                dump_dir = Some(PathBuf::from(path));
            }
            "--waveform" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow!("--waveform requires a VCD output path"))?;
                wave_path = Some(PathBuf::from(path));
            }
            "--wave-trigger" => {
                const USAGE: &str =
                    "--wave-trigger SPEC: now, pc=ADDR, beam=VPOS[:HPOS], reg=OFF, or time=SECS";
                let spec = args.next().ok_or_else(|| anyhow!(USAGE))?;
                wave_trigger = Some(
                    copperline::waveform::parse_trigger(&spec)
                        .ok_or_else(|| anyhow!("bad trigger {spec:?}; {USAGE}"))?,
                );
            }
            "--wave-duration" => {
                const USAGE: &str =
                    "--wave-duration SPEC: Ncck (bare N is cck), Nf/Nframes, Nms, or Ns";
                let spec = args.next().ok_or_else(|| anyhow!(USAGE))?;
                wave_duration = Some(
                    copperline::waveform::parse_duration(&spec)
                        .ok_or_else(|| anyhow!("bad duration {spec:?}; {USAGE}"))?,
                );
            }
            "--wave-signals" => {
                const USAGE: &str = "--wave-signals LIST: comma list of \
                     beam, bus, cpu, copper, blitter, regs, irq, audio, or all";
                let spec = args.next().ok_or_else(|| anyhow!(USAGE))?;
                wave_signals = Some(
                    copperline::waveform::parse_signals(&spec)
                        .ok_or_else(|| anyhow!("bad signal list {spec:?}; {USAGE}"))?,
                );
            }
            "--dump-start" => {
                dump_start_secs = next_arg(
                    &mut args,
                    "--dump-start requires SECS",
                    "--dump-start SECS must be a number",
                )?;
            }
            "--dump-count" => {
                let count: u32 = next_arg(
                    &mut args,
                    "--dump-count requires COUNT",
                    "--dump-count COUNT must be a positive integer",
                )?;
                if count == 0 {
                    return Err(anyhow!("--dump-count COUNT must be greater than zero"));
                }
                dump_count = Some(count);
            }
            "--audio" => {
                audio_live = true;
                explicit_audio_live = true;
            }
            "--factory" => factory = true,
            "--noaudio" | "--no-audio" => {
                audio_live = false;
                explicit_noaudio = true;
            }
            "--audio-wav" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--audio-wav requires a path"))?;
                audio_wav = Some(PathBuf::from(v));
                audio_live = false;
            }
            "--audio-stems" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow!("--audio-stems requires a directory"))?;
                audio_stems = Some(PathBuf::from(v));
                audio_live = false;
            }
            "--audio-stems-mode" => {
                let v = args.next().ok_or_else(|| {
                    anyhow!("--audio-stems-mode requires a list, e.g. \"master,source\"")
                })?;
                audio_stems_mode = Some(
                    copperline::audio::mux::StemGranularity::parse_list(&v)
                        .map_err(|e| anyhow!("--audio-stems-mode: {e}"))?,
                );
            }
            "--profile-live-audio" => {
                let secs: f32 = next_arg(
                    &mut args,
                    "--profile-live-audio requires SECS",
                    "--profile-live-audio SECS must be a number",
                )?;
                if secs <= 0.0 {
                    return Err(anyhow!(
                        "--profile-live-audio SECS must be greater than zero"
                    ));
                }
                live_audio_profile_secs = Some(secs);
                audio_live = true;
                explicit_audio_live = true;
            }
            "--help" | "-h" => {
                args.finish_option(&a)?;
                println!("{}", help_text());
                std::process::exit(0);
            }
            "--version" | "-V" => {
                args.finish_option(&a)?;
                println!("copperline {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--" => {
                args.finish_option(&a)?;
                positional.extend(args.by_ref().map(PathBuf::from));
                break;
            }
            other if other.starts_with("--") => {
                return Err(unknown_option(other));
            }
            _ => positional.push(PathBuf::from(&a)),
        }
        args.finish_option(&a)?;
    }
    // Classify after parsing options, so conflicts do not depend on order.
    for path in positional {
        use copperline::media::{classify, whdload_game_path, MediaKind};
        match classify(&path) {
            MediaKind::Rom | MediaKind::Unknown => {
                if rom_path.replace(path).is_some() {
                    bail!("more than one ROM path given");
                }
            }
            MediaKind::Config => {
                if config_path.replace(path).is_some() {
                    bail!("more than one configuration given (including --config)");
                }
            }
            MediaKind::Floppy => boot_floppies.push(path),
            MediaKind::Cd => {
                if boot_cd.replace(path).is_some() {
                    bail!("more than one positional CD image given");
                }
            }
            MediaKind::WhdloadGame => {
                if whdload.replace(whdload_game_path(path)).is_some() {
                    bail!("more than one WHDLoad game given (including --whdload)");
                }
            }
            MediaKind::HardDisk => bail!(
                "hard-disk image {} needs a controller and boot settings; use --config FILE \
                 with the image configured under [ide], [scsi], [lide] or [copperhf]",
                path.display()
            ),
        }
    }
    if (!boot_floppies.is_empty() || boot_cd.is_some()) && (whdload.is_some() || run.is_some()) {
        bail!("positional disk images cannot combine with --run or a WHDLoad game");
    }
    if (!boot_floppies.is_empty() || boot_cd.is_some())
        && (load_state.is_some() || load_uss.is_some())
    {
        bail!("positional disk images cannot combine with --load-state or --load-uss");
    }
    if explicit_audio_live && audio_wav.is_some() {
        return Err(anyhow!("--audio and --audio-wav are mutually exclusive"));
    }
    if audio_stems.is_some() && audio_wav.is_some() {
        return Err(anyhow!(
            "--audio-stems and --audio-wav are mutually exclusive"
        ));
    }
    if explicit_audio_live && audio_stems.is_some() {
        return Err(anyhow!("--audio and --audio-stems are mutually exclusive"));
    }
    if audio_stems.is_none() && audio_stems_mode.is_some() {
        return Err(anyhow!("--audio-stems-mode requires --audio-stems DIR"));
    }
    if live_audio_profile_secs.is_some() && explicit_noaudio {
        return Err(anyhow!(
            "--profile-live-audio and --noaudio are mutually exclusive"
        ));
    }
    if (benchmark_until.is_some() || gdb.is_some()) && !explicit_audio_live && audio_wav.is_none() {
        audio_live = false;
    }
    let frame_dump = match (dump_dir, dump_count) {
        (Some(dir), Some(count)) => Some(FrameDumpSpec {
            dir,
            start_secs: dump_start_secs,
            count,
        }),
        (Some(_), None) => return Err(anyhow!("--dump-frames requires --dump-count COUNT")),
        (None, Some(_)) => return Err(anyhow!("--dump-count requires --dump-frames DIR")),
        (None, None) => {
            if dump_start_secs != 0.0 {
                return Err(anyhow!("--dump-start requires --dump-frames DIR"));
            }
            None
        }
    };
    if gif_seconds.is_some() && gif_after.is_empty() {
        return Err(anyhow!("--gif-seconds requires --gif-after SECS PATH"));
    }
    let waveform = match wave_path {
        Some(path) => {
            let mut opts = copperline::waveform::WaveOptions::new(path);
            if let Some(trigger) = wave_trigger {
                opts.trigger = trigger;
            }
            if let Some(duration) = wave_duration {
                opts.duration = duration;
            }
            if let Some(signals) = wave_signals {
                opts.signals = signals;
            }
            Some(opts)
        }
        None => {
            if wave_trigger.is_some() || wave_duration.is_some() || wave_signals.is_some() {
                return Err(anyhow!(
                    "--wave-trigger/--wave-duration/--wave-signals require --waveform PATH"
                ));
            }
            None
        }
    };
    if control_listen.is_some() && control_gui_listen.is_some() {
        return Err(anyhow!("--control and --control-gui cannot be combined"));
    }
    if control_listen.is_none()
        && control_gui_listen.is_none()
        && (control_token.is_some() || control_info.is_some())
    {
        return Err(anyhow!(
            "--control-token/--control-info require --control or --control-gui"
        ));
    }
    if overrides.a2065_interface.is_some()
        && overrides
            .a2065_net
            .as_deref()
            .is_some_and(|net| !matches!(net.to_ascii_lowercase().as_str(), "bridge" | "bridged"))
    {
        return Err(anyhow!(
            "--a2065-interface conflicts with an explicit non-bridge --a2065-net"
        ));
    }
    if overrides.hostsocket_interface.is_some()
        && overrides
            .hostsocket_net
            .as_deref()
            .is_some_and(|net| !matches!(net.to_ascii_lowercase().as_str(), "bridge" | "bridged"))
    {
        return Err(anyhow!(
            "--hostsocket-interface conflicts with an explicit non-bridge --hostsocket-net"
        ));
    }
    // A spectator code addresses the Internet transport; anything else given
    // to --netplay-watch is the direct UDP host address.
    let watch_code = netplay_watch
        .as_deref()
        .filter(|value| copperline::netplay::is_spectator_code(value))
        .map(str::to_string);
    let internet_requested = netplay_host.is_some()
        || netplay_join.is_some()
        || netplay_relay.is_some()
        || netplay_relay_only
        || watch_code.is_some();
    let netplay = if internet_requested
        || netplay_bind.is_some()
        || !netplay_peers.is_empty()
        || netplay_player.is_some()
        || netplay_players.is_some()
        || netplay_session.is_some()
        || netplay_delay.is_some()
        || netplay_rollback.is_some()
        || netplay_watch.is_some()
        || netplay_spectators.is_some()
        || netplay_spectator_invite.is_some()
    {
        use copperline::netplay::{ConnectionOptions, Role, MAX_PLAYERS};
        let spectators = netplay_spectators.unwrap_or(0);
        if netplay_spectators.is_some() && !(1..=8).contains(&spectators) {
            bail!("--netplay-spectators must be 1..8");
        }
        let players = netplay_players.unwrap_or(2);
        if !(2..=MAX_PLAYERS as u8).contains(&players) {
            bail!("--netplay-players must be 2..{MAX_PLAYERS}");
        }
        let options = if internet_requested {
            if netplay_bind.is_some()
                || !netplay_peers.is_empty()
                || netplay_player.is_some()
                || netplay_session.is_some()
                || (netplay_watch.is_some() && watch_code.is_none())
            {
                bail!("Internet netplay cannot be combined with direct IP/session/player flags");
            }
            #[cfg(not(feature = "netplay-internet"))]
            bail!("This build does not include Internet netplay");
            #[cfg(feature = "netplay-internet")]
            {
                use copperline::netplay::internet;
                match (&netplay_host, &netplay_join, &watch_code) {
                    (Some(_), None, None) => {
                        if spectators > 0 && netplay_spectator_invite.is_none() {
                            bail!("Internet spectators need --netplay-spectator-invite PATH to write their code");
                        }
                        ConnectionOptions::Internet(Box::new(internet::Options::host(
                            netplay_delay.unwrap_or(2),
                            netplay_rollback.unwrap_or(8),
                            players,
                            netplay_relay.as_deref().unwrap_or(""),
                            netplay_relay_only,
                            spectators,
                        )?))
                    }
                    (None, Some(code), None) => {
                        if netplay_delay.is_some()
                            || netplay_rollback.is_some()
                            || netplay_relay.is_some()
                        {
                            bail!("The Internet invitation supplies the host's timing and relay settings");
                        }
                        if netplay_spectators.is_some() || netplay_players.is_some() {
                            bail!("Only the host sets the player count and admits spectators");
                        }
                        ConnectionOptions::Internet(Box::new(internet::Options::join(
                            code,
                            netplay_relay_only,
                        )?))
                    }
                    (None, None, Some(code)) => {
                        if netplay_delay.is_some()
                            || netplay_rollback.is_some()
                            || netplay_relay.is_some()
                            || netplay_spectators.is_some()
                            || netplay_players.is_some()
                        {
                            bail!("A spectator follows the host's settings; only --netplay-relay-only applies");
                        }
                        ConnectionOptions::WatchInternet(Box::new(
                            internet::SpectatorOptions::watch(code, netplay_relay_only)?,
                        ))
                    }
                    _ => bail!(
                        "Choose --netplay-host PATH, --netplay-join CODE or --netplay-watch CODE"
                    ),
                }
            }
        } else if let Some(host) = netplay_watch {
            let usage = "spectating requires --netplay-watch IP:PORT and --netplay-session HEX";
            if netplay_player.is_some()
                || !netplay_peers.is_empty()
                || netplay_delay.is_some()
                || netplay_rollback.is_some()
                || netplay_spectators.is_some()
                || netplay_players.is_some()
            {
                bail!("A spectator takes no player, peer, timing or spectator flags");
            }
            let host: std::net::SocketAddr = host.parse().map_err(|_| {
                anyhow!("--netplay-watch needs a spectator invitation code or IP:PORT")
            })?;
            let code: String = netplay_session.ok_or_else(|| anyhow!(usage))?;
            let options = copperline::netplay::WatchOptions {
                bind: netplay_bind.unwrap_or(if host.is_ipv6() {
                    "[::]:0".parse().unwrap()
                } else {
                    "0.0.0.0:0".parse().unwrap()
                }),
                host,
                session: copperline::netplay::parse_session_id(&code)?,
            };
            options.validate()?;
            ConnectionOptions::Watch(options)
        } else {
            let usage = "netplay requires --netplay-bind IP:PORT, --netplay-player 1..4, --netplay-session HEX, and --netplay-peer IP:PORT for each peer";
            let player = netplay_player.ok_or_else(|| anyhow!(usage))?;
            if !(1..=MAX_PLAYERS as u8).contains(&player) {
                bail!("--netplay-player must be 1..{MAX_PLAYERS}");
            }
            if player != 1 && (netplay_spectators.is_some() || netplay_players.is_some()) {
                bail!("Only player 1 sets the player count and admits spectators");
            }
            // The host states how many ports are in play; a guest only needs
            // room for the one it asked for, and is told the real count when
            // it joins.
            let players = if player == 1 {
                players
            } else {
                players.max(player)
            };
            // A guest names its host; a host may name each guest it will
            // accept, or leave the list empty to admit any peer that
            // presents the session ID.
            if player == 1 {
                if netplay_peers.len() >= usize::from(players) {
                    bail!("--netplay-peer takes at most one address per guest");
                }
            } else if netplay_peers.len() != 1 {
                bail!("a netplay guest needs one --netplay-peer IP:PORT for the host");
            }
            let code: String = netplay_session.ok_or_else(|| anyhow!(usage))?;
            let session = copperline::netplay::parse_session_id(&code)?;
            let options = copperline::netplay::Options {
                bind: netplay_bind.ok_or_else(|| anyhow!(usage))?,
                peers: netplay_peers,
                player: usize::from(player - 1),
                players: usize::from(players),
                session,
                input_delay: netplay_delay.unwrap_or(2),
                rollback_frames: netplay_rollback.unwrap_or(8),
                spectators,
            };
            options.validate()?;
            ConnectionOptions::Direct(options)
        };
        let role = options.role();
        if netplay_spectator_invite.is_some() && !options.hosts_internet() {
            bail!("--netplay-spectator-invite applies to an Internet netplay host");
        }
        let local_port = options.settings().map(|settings| settings.player);
        if load_state.is_some()
            || load_uss.is_some()
            || benchmark_until.is_some()
            || gdb.is_some()
            || gdb_gui.is_some()
            || control_listen.is_some()
            || control_gui_listen.is_some()
            || waveform.is_some()
            || record_input.is_some()
            || audio_wav.is_some()
            || audio_stems.is_some()
            || warp_boot
            || warp_until.is_some()
            || !save_state_after.is_empty()
            || !gif_after.is_empty()
            || !cd_insert_after.is_empty()
            || !freeze_after.is_empty()
            || !click_after.is_empty()
            || !mouse_after.is_empty()
            || !mouse_to_after.is_empty()
            || !pot_after.is_empty()
            || !pen_after.is_empty()
            || (role != Role::Host && !disk_change_after.is_empty())
            || joy_after
                .iter()
                .any(|j| Some(usize::from(j.3)) != local_port)
        {
            bail!("netplay supports cold boot, host floppy changes, local-port --joy-after and keyboard input; state loads, guest media changes, scripted mouse/analogue/light-pen input, debugging, warp and recording are unavailable");
        }
        if role == Role::Spectator && !press_after.is_empty() {
            bail!("a spectator sends no input: scripted keys, controllers and media changes are unavailable");
        }
        Some(options)
    } else {
        None
    };
    Ok(CliArgs {
        netplay,
        netplay_invitation_out: netplay_host,
        netplay_spectator_invitation_out: netplay_spectator_invite,
        config_path,
        rom_path,
        boot_floppies,
        boot_cd,
        whdload,
        run,
        warp_boot,
        warp_until,
        run_args,
        run_stack,
        run_detach,
        exit_on_return,
        coverage,
        coverage_source_map,
        screenshot_after,
        native_screenshots,
        expect_screenshot,
        save_state_after,
        gif_after,
        gif_seconds,
        load_state,
        load_uss,
        benchmark_until,
        gdb,
        gdb_gui,
        gdb_dialect,
        allow_remote_debugging,
        control: control_listen,
        control_gui: control_gui_listen,
        control_token,
        control_info,
        terminal,
        terminal_options,
        frame_dump,
        waveform,
        press_after,
        click_after,
        joy_after,
        mouse_after,
        mouse_to_after,
        pot_after,
        pen_after,
        record_input,
        disk_change_after,
        cd_insert_after,
        freeze_after,
        audio_live,
        audio_live_forced: explicit_audio_live,
        audio_wav,
        audio_stems,
        audio_stems_mode,
        live_audio_profile_secs,
        calibrate_gamepad,
        list_midi,
        list_serial_ports,
        list_audio_devices,
        list_monitors,
        list_net_interfaces,
        list_disks,
        list_cd_drives,
        host_disk_broker,
        net_helper_action,
        list_sampler_inputs,
        list_drive_profiles,
        overrides,
        factory,
    })
}

fn help_text() -> String {
    let shortcut = HOST_SHORTCUT_MODIFIER_LABEL;
    // The MIDI endpoint options only do anything in a `midi`-feature build, so
    // list them only there. `--serial` itself is always shown: off/stdout work
    // in every build, and it names midi as a mode. The MT-32 and Coppersynth
    // ride with them when their features are in, both reached through
    // `--midi-out`.
    #[cfg(all(feature = "midi", feature = "mt32", feature = "coppersynth"))]
    let midi = "--midi-out NAME                host MIDI destination, or mt32/coppersynth (implies --serial midi)\n  \
                --midi-in NAME                 host MIDI source, or mt32 (implies --serial midi)\n  \
                --list-midi                    list host MIDI endpoints and exit\n  \
                --mt32-control-rom PATH        control ROM for the emulated MT-32 (with\n  \
                \x20                            --mt32-pcm-rom, makes \"mt32\" selectable as the\n  \
                \x20                            MIDI output)\n  \
                --mt32-pcm-rom PATH            PCM ROM for the emulated MT-32\n  \
                --mt32-panel                   show the MT-32's front panel under the display\n  ";
    #[cfg(all(feature = "midi", feature = "mt32", not(feature = "coppersynth")))]
    let midi = "--midi-out NAME                host MIDI destination, or mt32 (implies --serial midi)\n  \
                --midi-in NAME                 host MIDI source, or mt32 (implies --serial midi)\n  \
                --list-midi                    list host MIDI endpoints and exit\n  \
                --mt32-control-rom PATH        control ROM for the emulated MT-32 (with\n  \
                \x20                            --mt32-pcm-rom, makes \"mt32\" selectable as the\n  \
                \x20                            MIDI output)\n  \
                --mt32-pcm-rom PATH            PCM ROM for the emulated MT-32\n  \
                --mt32-panel                   show the MT-32's front panel under the display\n  ";
    #[cfg(all(feature = "midi", not(feature = "mt32"), feature = "coppersynth"))]
    let midi =
        "--midi-out NAME                host MIDI destination, or coppersynth (implies --serial midi)\n  \
                --midi-in NAME                 host MIDI source (implies --serial midi)\n  \
                --list-midi                    list host MIDI endpoints and exit\n  ";
    #[cfg(all(feature = "midi", not(feature = "mt32"), not(feature = "coppersynth")))]
    let midi = "--midi-out NAME                host MIDI destination (implies --serial midi)\n  \
                --midi-in NAME                 host MIDI source (implies --serial midi)\n  \
                --list-midi                    list host MIDI endpoints and exit\n  ";
    #[cfg(not(feature = "midi"))]
    let midi = "";
    // A build without the feature cannot attach a physical drive at all, so
    // the flags are not listed and not accepted.
    #[cfg(feature = "fluxbridge")]
    let floppy_bridge = {
        let floppy_bridge_names = copperline::config::supported_bridge_drivers().join(", ");
        format!(
            "--floppy-bridge DFN NAME       drive a physical floppy drive on DFN over NAME:\n  \
         \x20                            {floppy_bridge_names}\n  \
         --floppy-bridge-port DFN PORT  serial port of that interface (default: auto-detect)\n  \
         --floppy-bridge-cable DFN SEL  drive select on the cable: a/b (IBM PC) or 0-3 (Shugart)\n  \
         --floppy-bridge-mode DFN MODE  how tracks are captured: normal, compatible, stalling\n  \
         --floppy-bridge-density DFN D  force a density: auto, dd, or hd\n  \
         --floppy-replay-speed DFN SPEED  replay captured tracks at fast (default) or normal\n  \
         --floppy-bridge-writable DFN   let the guest write to the physical disk (which is\n  \
         \x20                            write-protected unless asked otherwise)\n  "
        )
    };
    #[cfg(not(feature = "fluxbridge"))]
    let floppy_bridge = String::new();
    format!(
        "copperline - Amiga emulator\n\
         \n\
         Usage: copperline [OPTIONS] [ROM] [MEDIA ...]\n\
         \n\
         Long options with a value also accept --flag=VALUE. For options\n\
         with several values, = supplies the first; the rest follow separately.\n\
         \n\
         Options:\n  \
         -c, --config FILE              load configuration from FILE (default: ./copperline.toml,\n  \
         \x20                            then copperline.toml beside the executable, then the\n  \
         \x20                            configuration saved with Save default)\n  \
         --factory                      ignore the saved default and a copperline.toml beside the\n  \
         \x20                            executable, and start from Copperline's own settings\n  \
         [MEDIA ...]                   floppy images boot in DF0 (multiple files form a swap playlist);\n  \
         \x20                            .lha/.lzh and WHDLoad ZIPs boot as games; .toml loads a config;\n  \
         \x20                            CD images need a CD32/CDTV machine; ROM paths remain accepted\n  \
         --whdload GAME                 boot a WHDLoad game package: an .lha/.lzh or .zip\n  \
         \x20                            archive, or a directory holding a .slave\n  \
         \x20                            (see docs/guide/whdload.md)\n  \
         --run PROG                     warp launch: boot straight into an Amiga executable on\n  \
         \x20                            the host, unthrottled until the OS loads it\n  \
         \x20                            (see docs/guide/run.md)\n  \
         --run-args STRING              extra guest command-line arguments for --run\n  \
         --run-stack BYTES              issue AmigaDOS Stack BYTES before --run\n  \
         --run-detach                   start --run asynchronously and close the boot CLI\n  \
         --exit-on-return               exit when the --run program returns, with its AmigaDOS\n  \
         \x20                            return code (0-255) as the status; 4 if the run ends\n  \
         \x20                            before it returns\n  \
         --coverage FILE                write lcov line/function coverage of the --run program\n  \
         \x20                            to FILE when it exits or the run ends (headless unless\n  \
         \x20                            --control-gui/--gdb-gui; see docs/debugger/profiling.md)\n  \
         --coverage-source-map FROM=TO  rewrite a source path prefix in the coverage file\n  \
         --warp-boot                    warp the boot: unthrottled until the boot storage has\n  \
         \x20                            been idle for [emulation] warp_boot_idle seconds\n  \
         --warp-until SECS              warp the boot until an absolute emulated time\n  \
         --model NAME                   machine profile: A1000, A500, A500OCS, A500Plus, A2000,\n  \
         \x20                              A600, A1200, A3000, A4000, CDTV, CD32\n  \
         --chipset NAME                 chipset preset: OCS, ECS, or AGA\n  \
         --video STANDARD               video timing: PAL or NTSC\n  \
         --cpu MODEL                    CPU: 68000, 68010, 68EC020, 68020, 68030, 68040, or\n  \
         \x20                              68060; 68EC030/68EC040/68EC060 drop the MMU (and\n  \
         \x20                              the 040/060 FPU)\n  \
         --cpu-clock MHZ                CPU clock in MHz (default: the model's stock speed)\n  \
         --fpu / --no-fpu               fit / omit a 68881/68882 (68040/68060 on-die)\n  \
         --jit / --no-jit               fast batch/trace-JIT CPU execution (not cycle-exact,\n  \
         \x20                            like an accelerator card; default: off)\n  \
         --cpu-speed fixed|fastest      JIT CPU speed: fixed runs at --cpu-clock; fastest\n  \
         \x20                            adapts the clock to the host while paced (needs\n  \
         \x20                            --jit; not reproducible; default: fixed)\n  \
         --clipboard / --no-clipboard   share the host clipboard with the guest's\n  \
         \x20                            clipboard.device; fits an extra autoconfig board,\n  \
         \x20                            so it is off unless asked for (default: off)\n  \
         --cartridge MODEL              freezer cartridge: none, hrtmon or demon2\n  \
         --cartridge-rom PATH           cartridge image (required for DeMoN II)\n  \
         --chip SIZE                    chip RAM size, e.g. 512K, 1M, 2M\n  \
         --fast SIZE                    Zorro II fast RAM size, e.g. 0, 1M, 4M, 8M\n  \
         --slow SIZE                    trapdoor slow RAM at $C00000, e.g. 0, 512K\n  \
         --ram-init MODE                cold-start RAM contents: zero (default), random[:SEED],\n  \
         \x20                            pattern:WORD, or 0xWORD (uninitialised-read testing)\n  \
         --motherboard SIZE             Ramsey motherboard fast RAM (A3000/A4000), e.g. 0, 4M,\n  \
         \x20                            16M; the A4000 extends to 64M\n  \
         --accelerator SIZE             CPU-slot accelerator fast RAM at $08000000 (32-bit\n  \
         \x20                            CPUs), e.g. 0, 32M, 128M\n  \
         --floppy-drives COUNT          wired floppy drives, 0-4 (DF0 plus externals)\n  \
         --floppy-speed PERCENT         drive speed: 100, 200, 400, 800, or 0 (turbo)\n  \
         --hd-timing TIMING             hard-drive mechanics on [ide]/[scsi]/[lide]: instant\n  \
         \x20                            (default), period (the drive the machine shipped\n  \
         \x20                            with), or a profile id (--list-drive-profiles)\n  \
         {floppy_bridge}--host-disk DEVICE [ATTACH]    give the machine one of the host's own disks\n  \
         \x20                            (--list-disks names them); ATTACH is ide-master\n  \
         \x20                            (default), ide-slave, lide0-master..lide1-slave\n  \
         \x20                            (a [lide] board), scsi0..scsi6, or pcmcia\n  \
         --host-disk-read-only DEVICE [ATTACH]\n  \
         \x20                            the same, but the guest cannot write to the disk\n  \
         --pcmcia-cf PATH               a CompactFlash card in the A600/A1200 PCMCIA slot,\n  \
         \x20                            over a hard-disk image ([pcmcia] card = \"cf\")\n  \
         --pcmcia-sram SIZE             an SRAM card in the PCMCIA slot, 64K..4M, session-only\n  \
         \x20                            ([pcmcia] card = \"sram\")\n  \
         --rtc-time TIME                seed the battery clock (implies fitting one) with\n  \
         \x20                            Unix seconds or \"YYYY-MM-DD HH:MM[:SS]\"; it then\n  \
         \x20                            ticks in emulated time, so runs are deterministic\n  \
         --rtc-frozen                   stop the seeded clock at --rtc-time exactly\n  \
         --joystick MODE                initial joystick input: gamepad or keyboard\n  \
         \x20                            (gamepad lets the keyboard pass through to the Amiga)\n  \
         --mouse-sensitivity N          host mouse sensitivity 0-100 (50 default = neutral)\n  \
         --mouse-capture MODE           when to grab the host mouse: click (default), auto, manual\n  \
         --port1 DEVICE                 controller in port 1: mouse (default),\n  \
         \x20                            gamepad-mouse, joystick, cd32, analogue, lightpen,\n  \
         \x20                            or none\n  \
         --port2 DEVICE                 controller in port 2 (default: joystick;\n  \
         \x20                            cd32 on the CD32 profile)\n  \
         --port3 DEVICE                 joystick or none in the parallel-port four-player\n  \
         \x20                            adapter's first socket (implies --parallel\n  \
         \x20                            joystick-adapter)\n  \
         --port4 DEVICE                 joystick or none in the adapter's second socket\n  \
         --autofire HZ                  pulse a held fire button at HZ (0 = off, the default)\n  \
         --netplay-host PATH            host Internet netplay; write invitation to PATH\n  \
         --netplay-join CODE            join a desktop Internet invitation\n  \
         --netplay-relay URL            host using a custom HTTPS iroh relay\n  \
         --netplay-relay-only           force Internet traffic through the relay\n  \
         --netplay-bind IP:PORT         local UDP endpoint for rollback netplay\n  \
         --netplay-peer IP:PORT         the host's UDP endpoint; a host repeats it once\n  \
         \x20                            per guest, or omits it to admit any peer\n  \
         --netplay-player 1..4          controller port owned by this player\n  \
         --netplay-players N            host: controller ports in play, 2..4 (ports 3 and 4\n  \
         \x20                            are the parallel-port adapter's sockets)\n  \
         --netplay-session HEX          shared 32-digit hexadecimal session ID\n  \
         --netplay-delay FRAMES         local input delay, 0..6 (default 2)\n  \
         --netplay-rollback FRAMES      prediction limit, 1..12 (default 8)\n  \
         --netplay-spectators N         host: admit up to N spectators, 1..8\n  \
         --netplay-spectator-invite PATH\n  \
         \x20                            Internet host: write the spectator code to PATH\n  \
         --netplay-watch CODE|IP:PORT   spectate: a CLNS1. spectator code, or the direct\n  \
         \x20                            IP host with --netplay-session\n  \
         --run-ahead FRAMES             run-ahead input-latency reduction, 0..4 frames\n  \
         \x20                            (0 = off, the default; windowed sessions only)\n  \
         \x20                            (--model/--cpu/etc. override the config file or defaults)\n  \
         --screenshot-after SECS PATH   save a PNG to PATH after SECS emulated seconds, then exit\n  \
         --native-screenshots           screenshots/expectations use cropped 1:1 field pixels\n  \
         --expect-screenshot SECS PATH [TOLERANCE]\n  \
         \x20                            capture the frame at SECS like --screenshot-after and\n  \
         \x20                            compare it with the PNG at PATH; TOLERANCE is a fraction\n  \
         \x20                            (0.001) or a pixel count (250) of allowed differences,\n  \
         \x20                            default exact; a mismatch writes <stem>.actual.png and\n  \
         \x20                            <stem>.diff.png and exits with status 3 at the end\n  \
         --save-state-after SECS PATH   write a save state to PATH after SECS emulated seconds,\n  \
         \x20                            then keep running\n  \
         --gif-after SECS PATH          write an animated clip of the display starting at SECS\n  \
         \x20                            emulated seconds to PATH, then exit: an APNG when PATH\n  \
         \x20                            ends in .png or .apng, a GIF otherwise\n  \
         --gif-seconds N                emulated seconds each --gif-after clip covers\n  \
         \x20                            (default: [recording] clip_seconds, 10)\n  \
         --load-uss PATH                import a WinUAE state; requires its matching Kickstart\n  \
         --load-state PATH              restore a save state before starting, resuming from\n  \
         \x20                            its emulated timeline\n  \
         --benchmark-until SECS         run frames with no window until absolute emulated\n  \
         \x20                            time SECS, report counters, then exit\n  \
         --gdb ADDR                     run a headless GDB remote server on ADDR,\n  \
         \x20                            :PORT, or PORT; port-only forms bind 127.0.0.1\n  \
         --gdb-dialect DIALECT         standard (default) or bartman\n  \
         --gdb-gui ADDR                 attach the GDB remote server to the normal window\n  \
         --allow-remote-debugging       allow unauthenticated GDB outside loopback\n  \
         --control ADDR                 run the headless JSON-RPC control server on ADDR\n  \
         \x20                            (port 0 picks a free port; see docs/debugger/control.md)\n  \
         --control-gui ADDR             attach the control server to the normal window\n  \
         --control-token TOKEN          pin the control auth token (default: generated;\n  \
         \x20                            visible in ps -- prefer --control-info)\n  \
         --control-info PATH            write the control endpoint and token to PATH as JSON\n  \
         --terminal                     show and drive the machine in this terminal instead of\n  \
         \x20                            a window (kitty, Ghostty, WezTerm; works over SSH;\n  \
         \x20                            F12 is the host key; see docs/guide/terminal.md)\n  \
         --terminal-fps N               send at most N frames a second to the terminal\n  \
         --terminal-log PATH            log file while --terminal owns the terminal\n  \
         \x20                            (default: copperline-terminal-PID.log in the temp dir)\n  \
         --dump-frames DIR              dump consecutive PNG frames into DIR, then exit\n  \
         --dump-start SECS              start frame dumping after SECS seconds (default: 0)\n  \
         --dump-count COUNT             number of frames to dump with --dump-frames\n  \
         --waveform PATH                arm a VCD logic-analyser capture of chipset signals\n  \
         \x20                            for GTKWave (see docs/debugger/waveform.md)\n  \
         --wave-trigger SPEC            capture trigger: now (default), pc=ADDR,\n  \
         \x20                            beam=VPOS[:HPOS], reg=OFF, or time=SECS\n  \
         --wave-duration SPEC           capture length: Ncck (bare N is cck), Nf,\n  \
         \x20                            Nms, or Ns (default: 1 frame)\n  \
         --wave-signals LIST            comma list of beam, bus, cpu, copper, blitter,\n  \
         \x20                            regs, irq, audio (default: all)\n  \
         --press-after SECS KEY         press/release Amiga KEY after SECS; KEY may be\n  \
         \x20                            decimal, 0x.., or a name like ctrl/lalt/lami/f1\n  \
         --key-after SECS KEY MS        press KEY after SECS, hold for MS milliseconds,\n  \
         \x20                            then release; may be passed multiple times\n  \
         --type-after SECS TEXT         type TEXT on the US Amiga keyboard from SECS, one key\n  \
         \x20                            every 100 ms; \\n Return, \\t Tab, \\e Esc, \\b Backspace\n  \
         --click-after SECS BTN MS [PORT]\n  \
         \x20                            press mouse BTN (left/right/middle) at SECS,\n  \
         \x20                            release MS ms later, on PORT (default 1)\n  \
         --joy-after SECS BTN MS [PORT] press joystick/CD32-pad BTN (up/down/left/right/\n  \
         \x20                            red|fire/blue/green/yellow/play/rwd/ffw) at SECS,\n  \
         \x20                            release MS ms later, on PORT 1-4 (default 2;\n  \
         \x20                            3 and 4 are the parallel-port adapter's sockets)\n  \
         --pen-after SECS X Y [PORT]    hold the light pen over screen pixel (X, Y) from\n  \
         \x20                            SECS (the --mouse-to-after coordinates; -1 -1\n  \
         \x20                            lifts it off), on PORT (default: the pen's port)\n  \
         --mouse-after SECS DX DY [PORT]\n  \
         \x20                            apply a relative mouse motion at SECS on PORT\n  \
         \x20                            (default 1)\n  \
         --mouse-to-after SECS X Y [PORT]\n  \
         \x20                            from SECS, move the pointer to screen pixel\n  \
         \x20                            (X, Y) by watching sprite 0, on PORT (default 1)\n  \
         --pot-after SECS X Y [PORT]    set an analogue controller position (0-255 per\n  \
         \x20                            axis) at SECS on PORT (default 2)\n  \
         --record-input PATH            record all machine-bound input for the whole run\n  \
         \x20                            and write the script to PATH on exit\n  \
         --script FILE                  run scripted-input directives from FILE (the flag\n  \
         \x20                            syntax without the dashes; # comments allowed);\n  \
         \x20                            {shortcut}+Shift+R records a live session into this format\n  \
         --insert-disk-after SECS DFN PATH\n  \
         \x20                            insert PATH into DFN after SECS seconds\n  \
         --defer-disk-insert SECS DFN   start with configured DFN empty, then insert\n  \
         \x20                            its configured disk image after SECS seconds\n  \
         --eject-disk-after SECS DFN    eject the disk in DFN after SECS seconds, leaving\n  \
         \x20                            the drive empty (as the status-bar eject button)\n  \
         --insert-cd-after SECS PATH    swap the CD image (cue/iso/nrg/chd) in the machine's CD\n  \
         \x20                            drive (CDTV, CD32, or a SCSI CD-ROM unit) after\n  \
         \x20                            SECS seconds\n  \
         --freeze-after SECS            press the fitted freezer cartridge's button\n  \
         \x20                            after SECS seconds\n  \
         --audio                        enable real-time stereo audio output via cpal (default)\n  \
         --noaudio                      disable real-time audio output\n  \
         --audio-device NAME            host audio output device (substring match)\n  \
         --audio-channel-mode MODE      output channels: stereo (default) or mono\n  \
         --audio-filter MODE            Paula filter: auto (default), on, or off\n  \
         --audio-stereo-separation PCT  stereo width 0-100 (100 default, 0 = mono)\n  \
         --list-audio-devices           list host audio output devices and exit\n  \
         --list-net-interfaces          list adapters usable for bridged Ethernet and exit\n  \
         --list-disks                   list the host disks that can be given to a machine,\n  \
         \x20                            and exit\n  \
         --list-cd-drives               list the host CD/DVD drives, named as a CD image\n  \
         \x20                            ([cd] image, a CD slot, --insert-cd-after), and exit\n  \
         --list-drive-profiles          list the built-in hard-drive profiles (for timing /\n  \
         \x20                            --hd-timing) and exit\n  \
         --install-net-helper           install Linux bridge helper (CAP_NET_RAW only)\n  \
         --uninstall-net-helper         remove the Linux bridge helper\n  \
         --net-helper-status            report Linux bridge-helper status\n  \
         --audio-wav PATH               dump mixed stereo audio to a 32-bit float WAV file\n  \
         \x20                            instead of live output\n  \
         --audio-stems DIR              write per-granularity stem WAVs into DIR instead of\n  \
         \x20                            live output (needs --audio-stems-mode or a\n  \
         \x20                            [audio] stem_granularity default)\n  \
         --audio-stems-mode LIST        comma-separated stem granularities to write:\n  \
         \x20                            \"master\", \"source\", \"channel\" (combinable)\n  \
         --profile-live-audio SECS      run a no-window Paula-to-cpal profile workload;\n  \
         \x20                            combine with COPPERLINE_AUDIO_PROFILE=1 for counters\n  \
         --full-screen / --windowed     open borderless fullscreen / windowed at start\n  \
         --maximized                   open a bordered, maximized window with taskbar visible\n  \
         --monitor SELECTOR            host monitor: auto, primary, 1-based number, or name\n  \
         --window-position X Y         window top-left, logical pixels from host monitor\n  \
         --list-monitors               list host monitors and exit\n  \
         --window-scale SCALE          initial window size multiplier: 0.5-4.0 (default: 1)\n  \
         --show-status-bar / --hide-status-bar  status bar at start (default: shown)\n  \
         --perf-overlay                 show the performance overlay at start\n  \
         \x20                            (Cmd/Alt+P toggles it live)\n  \
         --menu-scale SIZE              size of the pop-up menu: 1x (default) or 2x\n  \
         --serial MODE                  Paula serial port: off, stdout, midi, tcp,\n  \
         \x20                            tcp-connect, pty, modem, or device\n  \
         --serial-connect HOST:PORT     dial a remote TCP service (a telnet BBS) with the\n  \
         \x20                            serial port (implies --serial tcp-connect)\n  \
         --serial-device PATH           wire the serial port to a real host serial port\n  \
         \x20                            (/dev/tty.usbserial-XXXX, /dev/ttyUSB0, COM3;\n  \
         \x20                            implies --serial device)\n  \
         --list-serial-ports            list host serial ports and exit\n  \
         --serial-session FILE          modem mode: replay a scripted session from FILE\n  \
         \x20                            instead of dialing out over TCP (implies\n  \
         \x20                            --serial modem); see docs/guide/modem.md\n  \
         --a2065-net BACKEND            fit an A2065 Ethernet board: none, loopback, nat,\n  \
         \x20                            or bridge (direct attachment to a host adapter)\n  \
         --a2065-interface NAME         bridge adapter; implies --a2065-net bridge\n  \
         --hostsocket-net BACKEND       fit the HostSocket bsdsocket.library board: none,\n  \
         \x20                            loopback, nat, bridge, or host (direct passthrough\n  \
         \x20                            to real host OS sockets, bypassing the emulated\n  \
         \x20                            stack entirely)\n  \
         --hostsocket-interface NAME    bridge adapter; implies --hostsocket-net bridge\n  \
         --parallel DEVICE              parallel port: none, printer, sampler, or\n  \
         \x20                            joystick-adapter (four-player ports 3 and 4)\n  \
         --sampler-audio-input NAME     sampler host capture device (implies --parallel sampler)\n  \
         --sampler-input-gain DB        sampler input gain in dB (implies --parallel sampler)\n  \
         --sampler-list-audio-inputs    list host audio input devices and exit\n  \
         {midi}--calibrate-gamepad            interactively bind a USB gamepad to the port-2\n  \
         \x20                            joystick, save the calibration, then exit\n  \
         -h, --help                     show this help and exit\n  \
         -V, --version                  print the version and exit\n\
         \n\
         Window keys:\n  \
         {shortcut}+S save a screenshot to the screenshots folder ([paths] screenshots)\n  \
         \x20      as copperline-screenshot-<YYYYMMDDHHMMSS>.png, in local time\n  \
         {shortcut}+D swap to the next disk in a drive's configured playlist\n  \
         {shortcut}+G capture/release host mouse; clicking the display also captures\n  \
         {shortcut}+Q quit\n\
         \n\
         Status bar: every connected floppy drive gets load (multi-select to\n\
         queue a swap playlist), swap, and eject buttons; CDTV/CD32 machines\n\
         add CD load and eject; plus screenshot, volume, pause, power, reboot.\n\
         \n\
         If ROM is given on the command line it overrides the rom path from\n\
         the config. If no config file exists, built-in defaults are used:\n  \
         CPU: 68000   chip RAM: 512K   slow RAM: 512K   fast RAM: 0   chipset: ECS\n  \
         ROM: bundled AROS"
    )
}

fn parse_floppy_drive_idx(s: &str, option: &str) -> Result<usize> {
    let drive = s.trim().to_ascii_lowercase();
    let drive = drive.strip_suffix(':').unwrap_or(&drive);
    let number = drive.strip_prefix("df").unwrap_or(drive);
    let idx: usize = number
        .parse()
        .map_err(|_| anyhow!("{option} drive must be df0, df1, df2, or df3"))?;
    if idx >= 4 {
        return Err(anyhow!("{option} drive must be df0, df1, df2, or df3"));
    }
    Ok(idx)
}

fn parse_floppy_speed(s: &str) -> Result<u16> {
    const MSG: &str = "--floppy-speed PERCENT must be 100, 200, 400, 800, or 0 (turbo)";
    let speed: u16 = s.trim().parse().map_err(|_| anyhow!(MSG))?;
    if speed != copperline::floppy::SPEED_TURBO
        && !copperline::floppy::SUPPORTED_SPEED_PERCENTS.contains(&speed)
    {
        return Err(anyhow!(MSG));
    }
    Ok(speed)
}

#[cfg(feature = "fluxbridge")]
fn parse_floppy_bridge_speed(s: &str) -> Result<u16> {
    const MSG: &str = "--floppy-replay-speed SPEED must be \"normal\" (real speed) or \
                       \"fast\" (double); a track's first read always streams at the \
                       platter's own pace";
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" | "100" => Ok(100),
        "fast" | "200" => Ok(200),
        _ => Err(anyhow!(MSG)),
    }
}

fn parse_floppy_drive_count(s: &str) -> Result<u8> {
    let count: u8 = s
        .parse()
        .map_err(|_| anyhow!("--floppy-drives COUNT must be an integer from 0 to 4"))?;
    if count > 4 {
        return Err(anyhow!(
            "--floppy-drives COUNT must be an integer from 0 to 4"
        ));
    }
    Ok(count)
}
