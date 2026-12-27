# Configuration reference

Copperline is configured by a TOML file: the file passed with `--config`,
else `./copperline.toml` if present, else a `copperline.toml` beside the
Copperline executable, else the configuration saved with the configuration
screen's **Save default** button (see [the launcher](launcher.md)). Every field is optional;
missing fields use the defaults documented here.
`copperline.example.toml` in the repository root is a commented companion to
this reference.

A `copperline.toml` in the working directory or beside the executable
describes a machine to run: like `--config`, it skips the configuration
screen, and the machine starts running at once (unless the file sets
`[emulation] power_on = false`). The copy beside the executable works
whatever directory Copperline is started from, so an installation can
carry its own default machine. For a downloaded `.AppImage`, put it beside
the `.AppImage` file. On macOS, put it beside `Copperline.app`; a copy
inside the bundle's `Contents/MacOS` folder also works, but the one beside
the bundle wins. macOS runs a downloaded app that has not been moved out of
its download folder from a temporary private copy, which cannot see the
files beside it. Move `Copperline.app` with the Finder (to Applications,
say) before relying on a file beside it. Relative paths inside it work as
in any configuration file: a media path such as `rom = "KICK31.ROM"` that
is not in the working directory is looked for in the matching media folder
(see [Relative media paths](#relative-media-paths)), so a ROM kept in
`~/Documents/Copperline/roms` is found whatever directory Copperline was
started from.

`--factory` ignores the saved default and a `copperline.toml` beside the
executable, and starts from Copperline's own settings. It also leaves the
CDTV's default bookmark RAM file alone (see `[cd]` below). `--config` and
`./copperline.toml` always win over it anyway. With neither default
present, the flag changes nothing.

Settings changed from the menu during a session that started without
`--config`, a `copperline.toml` or `--factory` are written into the saved
default as they change (only the changed keys; see
[Settings the menu remembers](ui.md#menu-settings-persist)).

If the saved default cannot be read or parsed, Copperline logs a warning and
continues with built-in settings and any command-line overrides. It leaves
the saved file untouched. A saved default that parses but no longer
validates -- a disk image that moved, a drive not yet mounted -- opens the
configuration screen on the built-in settings with the reason on its status
line, so it can be fixed before **Save default** replaces it. Errors in
`--config` or a `copperline.toml` still report the requested configuration
problem.

Configuration parsing rejects unknown keys, invalid CPU or chipset names,
and out-of-range sizes. Media are opened during startup; depending on the
device, an unavailable image either stops startup or leaves the unit absent
with a warning in the log.

For older key spellings and `unknown field` errors, see
[configuration compatibility](troubleshooting.md#configuration-will-not-load)
and the [changelog](../changelog.md). Match the manual version to the executable
before copying a configuration.

(quick-start-recipes)=
## Quick-start recipes

Every field in `copperline.toml` is optional; omit anything you want to leave at
its profile default. Copy any of these starter blocks into a `.toml` file and
run `copperline mymachine.toml`.

**Stock Amiga 500 with floppy:**

```toml
rom = "KICK13.ROM"

[machine]
profile = "A500"

[floppy.df0]
path = "Game.adf"
```

**Amiga 1200 + 8 MiB Fast RAM + Workbench HDF + CRT monitor look:**

```toml
rom = "KICK31.ROM"

[machine]
profile = "A1200"

[memory]
fast = "8M"

[ide]
master = "Workbench31.hdf"

[display]
bezel = "1084"
shader = "crt"
```

**Amiga 4000 + RTG graphics + zero-setup internet + host folder:**

```toml
rom = "KICK31-A4000.ROM"

[machine]
profile = "A4000"

[memory]
fast = "8M"
z3 = "64M"

[cpu]
jit = true

[rtg]
card = "z3660"

[hostsocket]
net = "nat"

[[filesys]]
path = "/path/to/shared-folder"
volume = "Work"
```

**CD32 with FMV module and a disc image:**

```toml
rom = "KICK31-CD32.ROM"
extended_rom = "CD32-EXT.ROM"
fmv = true

[machine]
profile = "CD32"

[cd]
image = "Game.cue"
```

## Paths on Windows

This applies to every path field below (`rom`, disk images, hard-drive
files, the SCSI ROMs, and so on). In a TOML double-quoted string the
backslash is an escape character, so a Windows path written the obvious way
(`rom = "C:\Kickstarts\KICK31.ROM"`) is rejected: `\K` is not a valid escape.
Use any one of:

```toml
rom = 'C:\Kickstarts\KICK31.ROM'    # single quotes: a literal string, no escaping
rom = "C:\\Kickstarts\\KICK31.ROM"  # double quotes: backslashes doubled
rom = "C:/Kickstarts/KICK31.ROM"    # forward slashes also work on Windows
```

Single-quoted literal strings are the least error-prone. macOS and Linux paths
use forward slashes and need none of this. TOML paths do not expand `~` or
shell variables; use an absolute path or a relative one (see below).

(relative-media-paths)=
## Relative media paths

A relative path is looked for in the working directory first. A ROM, disk
or CD path that is not there is then looked for in the matching media
folder from [`[paths]`](#paths-config). By default these are
under the host data directory, so `rom = "KICK31.ROM"` finds
`~/Documents/Copperline/roms/KICK31.ROM` and `[copperhf] unit0 =
"Workbench.hdf"` finds `~/Documents/Copperline/harddrives/Workbench.hdf`,
whichever directory Copperline was started from. That matters for a copy
started from the Dock, the Start menu or a desktop launcher, whose working
directory is rarely one you chose.

| Paths | Media folder |
|---|---|
| `rom`, `extended_rom`, `fmv_rom`, `[scsi] rom`/`rom_odd`, `[lide] rom`/`rom_bank2`, `[sf2000sd] rom`, `[cartridge] rom` | `roms` |
| `[serial] mt32_control_rom`, `mt32_pcm_rom` | `roms/mt32`, then `roms` |
| `[floppy.dfN]` images | `floppies` |
| `[ide]`, `[scsi]`, `[lide]`, `[copperhf]` and `[sf2000sd]` drives | `harddrives`, then `cds` |
| `[[filesys]]` folders, a `[pcmcia]` CF card | `harddrives` |
| `[cd] image` | `cds` |

A path with folders in it is looked up the same way
(`rom = "kickstarts/KICK31.ROM"` finds `roms/kickstarts/KICK31.ROM`). A
media folder that does not exist is skipped; none is created. A path found
in neither place is reported as written. Absolute paths are always used
as they are, and every other relative path in a configuration (bezel
stickers, shaders, printer output, battery-RAM files and so on) is still
relative to the working directory. Paths given to scheduled input such as
`--insert-disk-after` are also used as written.

## Command-line overrides

Long options taking a value accept either `--flag VALUE` or `--flag=VALUE`,
including `--config=machine.toml` and `--script=input.clscript`. For an option
with several arguments, the inline value is its first argument:
`--screenshot-after=10 out.png` or `--window-position=-40 75`. Values keep
any further `=` characters. Switches such as `--factory` and `--noaudio`
take no value; `--noaudio=false` is an error.

`--help` (or `-h`) and `--version` (or `-V`) print to stdout and exit
successfully; `-c` is short for `--config`. Invalid
arguments print to stderr and exit with status 1. A mistyped long option
suggests a close, unambiguous match when one is available.

The most common machine knobs can be set on the command line without writing
a config file. These flags layer on top of the config file (or, when there is
none, the built-in defaults) and are validated by exactly the same parsers and
range checks as the equivalent TOML fields:

| Flag | Overrides | Accepts |
|---|---|---|
| `--model NAME` | `[machine] profile` | `A1000`, `A500`, `A500OCS`, `A500+` (`A500Plus`), `A2000`, `A600`, `A1200`, `A3000`, `A4000`, `CDTV`, `CD32` |
| `--chipset NAME` | `[chipset] revision` | `OCS`, `ECS`, `AGA` |
| `--video STANDARD` | `[chipset] video` | `PAL`, `NTSC` |
| `--cpu MODEL` | `[cpu] model` | `68000`, `68010`, `68EC020`, `68020`, `68EC030`, `68030`, `68EC040`, `68040`, `68EC060`, `68060` |
| `--cpu-clock MHZ` | `[cpu] clock_mhz` | a number of MHz |
| `--fpu` / `--no-fpu` | `[cpu] fpu` | fit / omit a 68881/68882 |
| `--jit` / `--no-jit` | `[cpu] jit` | experimental fast batch/trace-JIT CPU execution (68020+; not cycle-exact) |
| `--cpu-speed MODE` | `[cpu] speed` | `fixed` (default) or `fastest`: the JIT clock adapts to the host while paced (needs `--jit`; not reproducible) |
| `--clipboard` / `--no-clipboard` | `[clipboard] share` | share the host clipboard with the guest's `clipboard.device`; fits an extra autoconfig board, so it is opt-in (default: off) |
| `--cartridge MODEL` | `[cartridge] model` | `none` (default), `hrtmon` or `demon2` |
| `--cartridge-rom PATH` | `[cartridge] rom` | EPROM image for DeMoN II, or a replacement HRTMon image |
| `--chip SIZE` | `[memory] chip` | `512K`, `1M`, `2M`, ... |
| `--fast SIZE` | `[memory] fast` | `0`, `1M`, `4M`, `8M`, ... |
| `--slow SIZE` | `[memory] slow` | `0`, up to `512K` |
| `--ram-init MODE` | `[memory] init` | `zero` (default), `random[:SEED]`, `pattern:WORD`, or `0xWORD` |
| `--motherboard SIZE` | `[memory] motherboard` | Ramsey RAM (A3000/A4000): `0`, `1M`..`4M`, `8M`, `12M`, `16M`; A4000 up to `64M` |
| `--accelerator SIZE` | `[memory] accelerator` | CPU-slot RAM at `$08000000` (32-bit CPUs): `0` to `128M` |
| `--floppy-drives COUNT` | `[floppy] drives` | `0` to `4` wired drives (`DF0:` plus external drives) |
| `--floppy-speed PERCENT` | `[floppy] speed` | `100` (real), `200`, `400`, `800`, or `0` (turbo) |
| `--hd-timing TIMING` | `[ide]`, `[scsi]`, `[lide]` `timing` | `instant` (default), `period`, or a drive profile id (see [Drive timing](#drive-timing)) |
| `--floppy-bridge DFN NAME` | `[floppy.dfN] bridge` | drive a physical floppy drive: `greaseweazle`, or `off` |
| `--floppy-bridge-port DFN PORT` | `[floppy.dfN] bridge_port` | that interface's serial port (default: auto-detect) |
| `--floppy-bridge-cable DFN SEL` | `[floppy.dfN] bridge_cable` | drive select: `a`/`b` (IBM PC cable) or `0`-`3` (Shugart) |
| `--floppy-bridge-mode DFN MODE` | `[floppy.dfN] bridge_mode` | how tracks are captured: `normal`, `compatible`, `stalling` |
| `--floppy-bridge-density DFN D` | `[floppy.dfN] bridge_density` | force a density: `auto`, `dd`, `hd` |
| `--floppy-replay-speed DFN SPEED` | `[floppy.dfN] replay_speed` | replay already-captured tracks at `fast` (the default, double speed) or `normal` (the platter's own) |
| `--floppy-bridge-writable DFN` | `[floppy.dfN] write_protected = false` | allow writing to the real disk |
| `--joystick MODE` | `[input] joystick` | `gamepad` (default), `keyboard` |
| `--mouse-sensitivity N` | `[input] mouse_sensitivity` | `0`-`100` host mouse speed (`50` default = neutral multiplier) |
| `--mouse-capture MODE` | `[input] mouse_capture` | when the host mouse is grabbed: `click` (default), `auto`, `manual` |
| `--port1 DEVICE` | `[input] port1` | `mouse` (default), `gamepad-mouse`, `joystick`, `cd32`, `analogue`, `lightpen`, `none` |
| `--port2 DEVICE` | `[input] port2` | the same devices except `gamepad-mouse`; default `joystick` (`cd32` on the CD32 profile) |
| `--port3 DEVICE` / `--port4 DEVICE` | `[input] port3` / `port4` | `joystick` or `none` in the parallel-port four-player adapter's sockets (a joystick implies `--parallel joystick-adapter`) |
| `--autofire HZ` | `[input] autofire_hz` | `0` (off, the default) to `30` |
| `--run-ahead FRAMES` | `[emulation] run_ahead_frames` | run-ahead latency reduction: `0` (off) to `4` |
| `--warp-boot` | `[emulation] warp_boot` | warp the boot until the boot storage goes idle |
| `--warp-until SECS` | `[emulation] warp_until` | warp the boot until an absolute emulated time |
| `--whdload GAME` | `[whdload] game` | boot a WHDLoad package: an `.lha`/`.zip` archive or a directory holding a `.slave` ([WHDLoad](whdload.md)) |
| `--coverage FILE` | (none; needs `--run`) | write lcov line/function coverage of the `--run` program to FILE when it exits or the run ends ([coverage](../debugger/profiling.md#guest-coverage)) |
| `--coverage-source-map FROM=TO` | (none; needs `--coverage`) | rewrite a source path prefix in the coverage file; repeatable |
| `--full-screen` / `--windowed` | `[display] full_screen` | open fullscreen or windowed at start (default windowed) |
| `--maximized` | `[display] maximized` | open a maximized window with borders and the desktop taskbar visible |
| `--monitor SELECTOR` | `[display] monitor` | host display: `auto`, `primary`, a one-based number, or an exact name |
| `--window-position X Y` | `[display] position = [X, Y]` | window top-left in logical pixels relative to the selected monitor |
| `--list-monitors` | -- | list host display numbers, names, resolutions and scale factors, then exit |
| `--window-scale SCALE` | `[display] window_scale` | initial window width and height multiplier, 0.5-4.0 (default 1) |
| `--show-status-bar` / `--hide-status-bar` | `[display] status_bar` | status bar at start (default shown) |
| `--perf-overlay` | `[display] perf_overlay` | show performance overlay at start |
| `--menu-scale SIZE` | `[display] menu_scale` | size of the pop-up menu: `1x` (default) or `2x` |
| `--rtc-time TIME` | `[machine] rtc_time` | seed battery clock with Unix seconds or `"YYYY-MM-DD HH:MM[:SS]"` |
| `--rtc-frozen` | `[machine] rtc_frozen` | stop seeded clock at `--rtc-time` exactly |
| `--audio` / `--noaudio` | `[audio] output_enabled` | enable (default) or disable real-time audio |
| `--audio-device NAME` | `[audio] output_device` | host audio output device (substring match) |
| `--audio-channel-mode MODE` | `[audio] channel_mode` | `stereo` (default) or `mono` |
| `--audio-stereo-separation PCT` | `[audio] stereo_separation` | stereo width `0`-`100` (`100` default, `0` = mono) |
| `--audio-filter MODE` | `[audio] audio_filter` | Paula filter: `auto` (default), `on`, `off` |
| `--serial MODE` | `[serial] mode` | `off`, `stdout`, `midi`, `tcp`, `tcp-connect`, `pty`, `modem`, `device` |
| `--serial-connect HOST:PORT` | `[serial] connect` | remote to dial (implies `--serial tcp-connect`) |
| `--serial-device PATH` | `[serial] device` | host serial port (`/dev/tty...`, `COM3`; implies `--serial device`) |
| `--serial-session FILE` | `[serial] session` | replay a scripted modem session (implies `--serial modem`) |
| `--parallel DEVICE` | `[parallel] device` | `none`, `printer`, `sampler`, `joystick-adapter` (alias `multitap`) |
| `--a2065-net BACKEND` | `[a2065] net` | `none`, `loopback`, `nat`, `bridge` |
| `--a2065-interface NAME` | `[a2065] interface` | bridge adapter name (implies `--a2065-net bridge`) |
| `--hostsocket-net BACKEND` | `[hostsocket] net` | `none`, `loopback`, `nat`, `bridge`, `host` |
| `--hostsocket-interface NAME` | `[hostsocket] interface` | bridge adapter name (implies `--hostsocket-net bridge`) |
| `--host-disk DEVICE [ATTACH]` | `[[host_disk]]` | give the machine a host disk read-write; `ATTACH` takes the `attach` values (default `ide-master`) |
| `--host-disk-read-only DEVICE [ATTACH]` | `[[host_disk]]` | the same, read-only |
| `--type-after SECS TEXT` | (none) | type TEXT on the US Amiga keyboard from SECS ([Headless](headless.md#typing-text)) |
| `--expect-screenshot SECS PATH [TOLERANCE]` | (none) | compare the frame at SECS with a PNG; exit status 3 on mismatch ([Headless](headless.md#screenshot-expectations)) |
| `--exit-on-return` | (none) | with `--run`: exit with the program's AmigaDOS return code ([Run](run.md#exit-on-return)) |
| `--pcmcia-cf PATH` | `[pcmcia] card = "cf"`, `path` | a CompactFlash card over a hard-disk image in the A600/A1200 slot |
| `--pcmcia-sram SIZE` | `[pcmcia] card = "sram"`, `size` | a session-only SRAM card in the slot, `64K` to `4M` |
| `--gif-after SECS PATH` | (none) | write an animated clip of the display from SECS emulated seconds, then exit: an APNG when PATH ends in `.png` or `.apng`, a GIF otherwise (see [](headless.md#capturing-gif-clips)) |
| `--gif-seconds N` | (none) | length of each `--gif-after` clip in emulated seconds; defaults to `[recording] clip_seconds` |
| `--terminal` | (none) | show and drive the machine in a Kitty-protocol terminal instead of a window, also over SSH ([Terminal display](terminal.md)) |
| `--terminal-fps N` | (none; needs `--terminal`) | send at most N frames a second to the terminal |
| `--terminal-log PATH` | (none; needs `--terminal`) | log file while `--terminal` owns the terminal (default `copperline-terminal-PID.log` in the temporary directory) |

For example, to boot a stock A1200 profile but with 8 MB of fast RAM and a
faster CPU, with no config file at all:

```sh
copperline --model A1200 --fast 8M --cpu-clock 28 KICK31.ROM
```

A `--model` profile supplies the chipset, CPU, and memory defaults of a real
machine; the other flags then override individual values on top of it, just as
explicit `[cpu]`/`[chipset]`/`[memory]` sections override a `[machine]`
profile in a config file.

The serial and parallel ports have further per-run flags -- `--midi-in`,
`--midi-out`, `--mt32-control-rom`, `--mt32-pcm-rom`, `--mt32-panel`,
`--sampler-audio-input`, and `--sampler-input-gain` -- described with their
`[serial]` and `[parallel]` keys below. Non-configuration setup, listing, headless, debugger, and session flags
(such as `--run`, `--factory`, `--list-*`, `--screenshot-after`,
`--calibrate-gamepad`, `--install-net-helper`, `--gdb`, `--control`, and
`--netplay-*`) are covered in `copperline --help` and their dedicated guide
chapters.

## Top level

```toml
rom = "KICK13.ROM"            # Kickstart image, 512 KiB (or a 256 KiB 1.x part)
extended_rom = "cd32ext.rom"  # optional: CDTV (256K at $F00000) or
                              # CD32 (512K at $E00000) extended ROM
# fmv = true                  # CD32: fit the FMV module (bundled open ROM)
# fmv_rom = "another.rom"     # CD32: fit the FMV module with this ROM
# identify = false            # drop the Copperline identification board
                              # from the Zorro chain (default: present)
```

`identify` controls a small, inert Zorro autoconfig board Copperline puts on
the expansion chain (manufacturer 5192 / product 2) so guest software such
as [identify.library](https://github.com/shred/identify) can detect that it
is running under the emulator. It is on by default and does not change the
machine's usable memory; set `identify = false` for a chain with no
emulator-identifying board. See [](../zorro) for details.

A positional ROM argument on the command line overrides `rom`. Positional media
and `.toml` configurations are also accepted; see
[Opening files](getting-started.md#opening-files). Omit `rom`
entirely (and pass no ROM argument) to boot the bundled AROS open-source
Kickstart replacement, Copperline's default boot ROM; its main and
extended halves are found as described under
[Where bundled files are found](#bundled-assets). The menu's
**Load Kickstart ROM...** item fits a different ROM at runtime and
hard-resets the machine. Machine profiles that need an extended ROM (CDTV,
CD32) will tell you if it is missing.

The Kickstart and extended-ROM keys accept images in either byte order.
Besides plain CPU-order dumps, Copperline recognizes the byte-swapped images
prepared for EPROM programmers from their header and restores them on load,
so either file boots identically. (The single-chip `.bin` ROM files in
Hyperion's Kickstart 3.1.4/3.2 releases, such as
`kick.a500a600a2000.46.143.bin`, are of this kind: every 16-bit word has its
bytes exchanged.) A 256 KiB Kickstart 1.x part is mirrored across the
512 KiB ROM window, as it decodes on real hardware. The split `hi`/`lo` chip
pairs for the 32-bit machines are not accepted; use the matching single-file
image instead.

`fmv = true` fits the CD32 Full Motion Video module with Copperline's bundled
open-source 256 KiB replacement ROM, and `fmv_rom = "path"` fits it with a
custom image (such as the Commodore v40.30 ROM) instead; both are valid only
with the `CD32` machine profile. The cartridge slot is empty by default: a
stock CD32 has no module, and fitting one changes the guest's memory layout
and boot timing enough to alter titles that never used it (`fmv_rom = ""`, the
older spelling of an empty slot, is still accepted). The module autoconfigures
ahead of the standard Zorro chain, driving the CL450 video and L64111 MPEG
Layer II audio decoders through guest code. The launcher's **ROM** tab exposes
this setting as **FMV module ROM**.

The open ROM includes a clean-room `cd32mpeg.device` and `videocd.library`
compatible with CD32 Kickstart 3.1. The library identifies inserted Video CDs
and parses their metadata. Under CD32 Kickstart, the bundled version 41
`cdstrap` autoboots Video CDs into a track menu: Up/Down navigates, Red plays,
and Blue stops or exits. Standard CD32 game discs pass through to the default
boot sequence. The bundled AROS ROM has its own MPEG device and CDXL playback
support but bypasses cartridge diagnostics, so the cartridge's library and
player currently work only under Kickstart. Neither path needs proprietary
Commodore code or CL450 microcode: Copperline models the CL450 command
interface at the host level.

Copperline also names the ROM it is given. A ROM file's name is whatever its
dumper called it, so the image is identified by checksum against a table of
the released Amiga boot ROMs -- every Kickstart from 1.0 to 3.2.3, the CD32
Kickstart and extended ROM, the CDTV/A570 extended ROMs and the A1000
bootstrap -- and the version is reported as, for example,
`Kickstart 3.1 (40.68) A1200`. Identification survives the same forms the
loader accepts (byte-swapped dumps, a 256 KiB part stored doubled), and an
Amiga Forever image still in its `AMIROMTYPE1` container is reported as
encrypted rather than unknown. The identification appears in the start-up
`config:` log line, in the About window's `ROM:` line, in the OSD when a ROM
is fitted from the menu, and under each path row of the machine-configuration
screen's ROM tab. The bundled AROS ROM reports itself as `bundled AROS`; any
other image the table does not carry -- DiagROM, a ROM you built yourself --
goes unnamed and boots as usual.

(bundled-assets)=
### Where bundled files are found

Copperline ships the open files it fits by default -- the AROS boot ROM, the
open CD32 FMV, A2091, A4091, and lide boot ROMs, and the HRTMon cartridge
image -- together with the WHDLoad support archives (release builds include
them; otherwise fetch them once with `tools/fetch-whdload.sh` or
**Download** on the launcher's WHDLoad page). Each set lives in its own
subdirectory, looked for in this order:

1. the directory named by the set's environment variable (below);
2. `<sub>/` beside the executable;
3. `Contents/Resources/<sub>/` in a macOS `.app` bundle;
4. `../share/copperline/<sub>/` relative to the executable (a Homebrew or
   Unix install);
5. `assets/<sub>/` in the source tree, for a development build.

The WHDLoad archives are also looked for in `whdload/support/` under the
host data directory (where the launcher downloads them), ahead of the source
tree.

| Files | `<sub>` | Override |
|---|---|---|
| AROS boot ROM (`aros-amiga-m68k-rom.bin`, `aros-amiga-m68k-ext.bin`) | `aros` | `COPPERLINE_AROS_DIR` |
| CD32 FMV module ROM (`copperline-fmv.rom`) | `fmv` | `COPPERLINE_FMV_DIR` |
| HRTMon cartridge image (`hrtmon.rom`) | `hrtmon` | `COPPERLINE_HRTMON_DIR` |
| A2091 boot ROM (`copperline-a2091.rom`) | `a2091` | `COPPERLINE_A2091_DIR` |
| A4091 boot ROM (`a4091_cdfs.rom`) | `a4091` | `COPPERLINE_A4091_DIR` |
| lide boot ROMs (`lide.rom`, `lide-atbus.rom`, `cdfs.rom`) | `lide` | `COPPERLINE_LIDE_DIR` |
| WHDLoad support archives (`WHDLoad_usr.lha`, `skick346.lha`) | `whdboot` | `COPPERLINE_WHDBOOT_DIR` |

A key that names its own file (`rom`, `fmv_rom`, `[scsi] rom`, `[lide] rom`,
`[cartridge] rom`, `[whdload] whd_package` / `skick_package`) is used
instead of the search.

(paths-config)=
## `[paths]` -- where files go

```toml
[paths]
# base = "/somewhere/else"   # move the whole tree; the rest are under it
# states = "states"          # save states, incl. the quick-save slots
# screenshots = "screenshots"
# recordings = "recordings"  # video captures, GIF clips and recorded input scripts
# nvram = "nvram"            # battery-backed RAMs, incl. CD32 game saves
# traces = "traces"          # debugger traces and waveform captures
# configs = "configs"        # configurations saved from the launcher
# roms = "roms"              # the rest are media folders (see below):
# mt32_roms = "roms/mt32"    # MT-32 control and PCM ROMs (default: mt32 inside roms)
# floppies = "floppies"
# harddrives = "harddrives"
# cds = "cds"
```

`[paths]` sets where Copperline writes its output files, where file
dialogs open when their field is empty (until a dialog for that kind of
file has been used in the session -- from then on it opens where the last
one was answered), and where a relative media path is
looked for when the working directory does not have it (see
[Relative media paths](#relative-media-paths)). Every key is optional and falls back
to the default directory structure under the host data directory
(`~/Documents/Copperline` on macOS and Linux,
`%USERPROFILE%\Documents\Copperline` on Windows, or the application folder
in a [portable installation](ui.md#where-files-go)).

Relative paths are resolved against `base` (which itself defaults to the host
data directory), while absolute paths are used directly. Output folders are
created automatically on first write. Media folders are not created
automatically and are only used when they exist.

These name folders on the machine that runs the configuration, so a config
copied to another machine may name folders that are not there. At startup
each entry set here is checked and one that cannot be found is ignored with
a warning in the log, falling back to its default -- the check waits no
more than a moment, so a dead network mount delays starting rather than
preventing it. Explicit output paths on the command line
(`--screenshot-after`, `--save-state-after`, and so on) are used exactly as
written and never consult this section.

## `[machine]` -- machine profiles

```toml
[machine]
profile = "A1200" # A1000, A500, A500OCS, A500Plus (A500+), A2000, A600, A1200, A3000, A4000, CDTV, CD32
rtc = true        # add a battery RTC (default: only A500+/A2000/CDTV/A3000/A4000 ship with one)
# rtc_chip = "RP5C01"              # MSM6242 (default) or RP5C01 (A3000/A4000 default)
# rtc_time = "2005-03-18 01:58:29" # seed the clock; it then ticks in emulated time
# rtc_frozen = true                # stop the seeded clock at rtc_time exactly
# battmem = "battmem.nvram"        # RP5C01 battery-RAM backing file (default when fitted: in the [paths] nvram folder)
# mem_controller = "ramsey-07"     # none, ramsey-04 (A3000), ramsey-07 (A4000)
# rom_scsi_device_disable = true   # skip the ROM's scsi.device (default: when its bus has no drives)
```

A machine profile bundles the chipset, CPU, memory, gate array, and
peripheral defaults of a real machine. The key is `profile` (the deprecated
`model` alias still parses) so that it never collides with `[cpu] model`.
Explicit `[cpu]`, `[chipset]`, and `[memory]` sections override individual
profile defaults. Without a
`[machine]` section you get the A500 Rev 6A default (the same as the `A500`
profile: ECS 8372A Agnus, OCS 8362 Denise, 68000, 512K chip RAM, 512K
trapdoor slow RAM) -- the most common and most-targeted Amiga. An explicit
`[chipset] revision` overrides the per-machine chips, so `revision = "OCS"`
gives a plain 8371/8362 OCS machine.

| Profile | Chipset | CPU | Chip RAM | Slow RAM | Extras |
|---|---|---|---|---|---|
| `A1000` | OCS (8361/8367 Agnus, OCS Denise) | 68000 @ 7.09 MHz | 256K | 0 | WCS, boot ROM + Kickstart disk |
| `A500` | Rev 6A: ECS 8372A Agnus, OCS 8362 Denise | 68000 @ 7.09 MHz | 512K (up to 1M) | 512K | -- |
| `A500OCS` | OCS (8371 Fat Agnus, OCS Denise) | 68000 @ 7.09 MHz | 512K | 512K | early A500 (Rev 3/5) |
| `A500Plus` | ECS (8375 Agnus, ECS Denise) | 68000 @ 7.09 MHz | 1M | 0 | RTC |
| `A2000` | Rev 6.x: ECS 8372A Agnus, OCS 8362 Denise | 68000 @ 7.09 MHz | 1M | 0 | RTC, Zorro II slots |
| `A600` | ECS (8375 Agnus, ECS Denise) | 68000 @ 7.09 MHz | 1M | 0 | Gayle IDE |
| `A1200` | AGA (Alice/Lisa) | 68EC020 @ 14.18 MHz | 2M | 0 | Gayle IDE |
| `A3000` | ECS | 68030 @ 25 MHz | 2M | 0 | Ramsey-04 with 4M motherboard RAM, RP5C01 RTC, SCSI, Z3660 RTG |
| `A4000` | AGA (Alice/Lisa) | 68040 @ 25 MHz | 2M | 0 | Ramsey-07 with 4M motherboard RAM, RP5C01 RTC, IDE, Z3660 RTG |
| `CDTV` | ECS | 68000 @ 7.09 MHz | 1M | 0 | DMAC CD controller, RTC, 256K extended ROM, no floppy drive |
| `CD32` | AGA (Alice/Lisa) | 68EC020 @ 14.18 MHz | 2M | 0 | Akiko, CD32 pad, NVRAM, 512K extended ROM, no floppy drive |

`rtc` exists because most Amigas shipped without a battery-backed clock. The
`A500Plus` (an OKI RTC soldered to the Rev 8A
board), `A2000`, `CDTV`, `A3000`, and `A4000` fit one by default; the base
A500/A500OCS, A600, A1200, A1000, and CD32 have none. Set `rtc = true` to add
one -- for an A600HD or a clock-equipped A1200, say -- so the Workbench clock
keeps time.

`rtc_chip` names the part in that socket, because Commodore used two with
different register protocols: the OKI **MSM6242** on the small boxes, the
A2000, the CDTV, and the aftermarket clock expansions, and the Ricoh
**RP5C01** on the
A3000/A4000 motherboards (the Ricoh also carries 26 nibbles of battery RAM,
which AmigaOS uses via `battmem.resource` on those machines). The default
follows the profile -- `RP5C01` on `A3000`/`A4000`, `MSM6242` everywhere else
-- and setting the key implies `rtc = true`. AmigaOS probes for either part,
so the choice is mostly invisible to it, but Linux/m68k does not probe: it
drives the chip the machine model dictates, so an A3000/A4000 booting Linux
needs the RP5C01 answering for its clock to work.

`battmem` persists the RP5C01's battery-backed registers -- the 26 RAM
nibbles behind `battmem.resource` plus the alarm and 12/24 settings --
across runs, the way the real board's battery does. This is where
`scsi.device` keeps its per-unit SCSI host settings (an A3000's or A4091's
synchronous-transfer, disconnect, and last-drive options, including
remembering attached CD-ROM drives), so without it those revert every run.
The file uses the same `.nvram` layout as WinUAE and Amiberry, so backing
files interchange between emulators; only the battery payload loads back --
the time-of-save digits in the file never override the (host- or
`rtc_time`-driven) clock. Whenever an RP5C01 is fitted it defaults to
`battmem.nvram` in the `[paths]` nvram folder (a `battmem.nvram` already in
the working directory from an earlier Copperline keeps being used from
there); point it elsewhere with a path, or set `battmem = ""` to keep the
battery registers session-only. A persisted file carries guest-visible
state from one run into the next by design, so delete or disable it where
byte-for-byte reproducible headless runs matter.

`rtc_time` seeds the clock instead of letting it mirror the host's: the value
is either an integer (Unix seconds, UTC) or a string
`"YYYY-MM-DD HH:MM[:SS]"` giving exactly the wall-clock time the guest reads
at power-on. A seeded clock ticks with *emulated* time, so the time the guest
sees is deterministic and reproducible byte-for-byte across runs -- the way
to test time-dependent guest software (TOTP/RFC 6238 vectors, timestamped
logs, date rollovers) or just to boot into a fixed date. Setting a time
implies `rtc = true`; combining it with an explicit `rtc = false` is an
error. `rtc_frozen = true` additionally stops the tick so every read returns
`rtc_time` exactly. Both are also available as `--rtc-time` / `--rtc-frozen`
CLI flags, and a control-protocol session can inspect and move the clock live
with `rtc.get` / `rtc.set` (see [the control protocol](../debugger/control.md)).

Two guest-side notes: Kickstart 2.0+ loads the system time from the battery
clock automatically at boot, while Kickstart 1.3 only does so when the
startup-sequence runs `SetClock LOAD`; and the chip holds only two year
digits. The MSM6242 counts them as years since 1900, the form AROS writes
and Kickstart 1.3's `SetClock` reads, using its four-bit ten-years digit to
hold 2000-2059 as 100-159. That form ends at 2059: from 2060 the chip holds
the year within its century (60 for 2060), as the RP5C01 always does, and a
clock running past the end of 2059 carries into that form. AROS reads digits
below 78 as 20xx, so it reads either chip correctly up to 2077. Whichever
chip is fitted, Kickstart (1.3 and 3.1 alike) reads the right date only up
to 19 January 2046, where its signed 32-bit count of seconds since 1978
overflows and `Date` fails. A host-initiated reset or power
cycle restarts the emulated timeline and therefore restarts a seeded clock
from `rtc_time`; a guest-initiated reboot (the 68000 `RESET` instruction)
leaves it ticking, like real battery-backed hardware.

The guest can set the clock: the chip's counters are read/write, so
`SetClock SAVE` (or the Time preferences editor, or another OS's `hwclock`)
takes effect and the clock counts on from the written time. That time
belongs to the running machine: it counts on through a guest reboot and a
keyboard reset, and travels in save states, but the host clock is never
changed, and the next power cycle starts again from the host time or from
`rtc_time`.

The `A3000` and `A4000` profiles are the big-box machines. They carry a
Ramsey memory controller (`mem_controller`), whose two registers answer at
`$DE0003` and `$DE0043`, and Gary rather than Gayle -- so no PCMCIA slot and
no Gayle IDE.

- The **A3000** has its motherboard SCSI: a Super DMAC at `$DD0000` driving a
  WD33C93, which Kickstart's own `scsi.device` initializes at boot. Attach
  drives to it with `[scsi] controller = "a3000"` (the default controller on
  an A3000; see the `[scsi]` section below).
- The **A4000** has its motherboard IDE interface at `$DD2020`; attach drives
  with `[ide]`, exactly as on a Gayle machine.

`rom_scsi_device_disable` skips Kickstart's built-in disk driver. It defaults
on when the machine's own controller -- the IDE port of an A600, A1200, or
A4000, or the A3000's SCSI -- has no drives configured: with nothing to boot,
the driver only costs startup time probing an empty bus. Configuring a drive
turns the driver back on automatically (it is the boot path for those
drives), and setting the flag explicitly wins in either direction. The ROM
file itself is never modified.

Both profiles fit their stock 4M of Ramsey-controlled motherboard fast RAM.
In precise mode, guest changes to Ramsey page and burst mode affect the speed
of accesses to this memory. For the register details see [Fat Gary and Ramsey](../internals/peripherals.md).

`[memory] motherboard` resizes it up to 16M, and on the A4000 up to 64M
via the motherboard RAM expansion space (see the `[memory]` section).
`[memory] accelerator` adds CPU-slot RAM at `$08000000` on any 32-bit
machine.

`mem_controller` is normally left to the profile. It is a separate key
because Ramsey's registers collide with nothing else, so it can be fitted to
a wedge machine to exercise diagnostic tools that expect one.

The `A1000` profile models the original Amiga, which has no Kickstart ROM.
Its `rom` is instead the 64K bootstrap ROM ("Amiga ROM Bootstrap"); on
power-up the bootstrap loads Kickstart from the Kickstart disk in DF0 into
256K of writable control store (WCS) at `$FC0000`, write-protects it, and runs
it, as the real machine does. So an A1000 config names the bootstrap ROM as
`rom` and puts the Kickstart disk in `[floppy.df0]`; leave it in and the
machine boots to Kickstart (which then asks for a Workbench disk). See the
ready-made `a1000.example.toml`.

The `A500` profile models the common Rev 6A board: the ECS "Fatter" 8372A
Agnus (a 1 MiB chip-RAM reach and the software-selectable PAL/NTSC switch via
`BEAMCON0`) paired with the original OCS 8362 Denise. It is therefore an
Agnus-only ECS upgrade, not a full-ECS machine -- the OCS Denise means no
superhires or `BRDRBLNK`, as on the real board. Chip RAM defaults to
the stock 512K but accepts up to 1M (`[memory] chip = "1M"`); more than 1M is
rejected because the 8372A cannot address it. Booting with no `[machine]`
section uses the same Rev 6A defaults; select `A500OCS` or set
`[chipset] revision = "OCS"` for the older 8371/8362 machine.

Copperline fits the DIP Buster to the A2000, Super Buster revision 7 to
the A3000, and revision 11 to the A4000. To model an upgraded A3000 or
an early A4000, set the physical revision in the machine configuration.

```toml
[machine]
profile = "A3000"
buster_revision = 11
```

| Revision | Expansion hardware |
|---|---|
| A2000 DIP | Five Zorro II request inputs, fixed slot priority and 16-bit transfers |
| 7 | Zorro II DMA and Zorro III slave cards, including Zorro III RAM |
| 9 | Zorro III masters, burst reads and vectored interrupts, with a registration race at the start of a slave cycle |
| 11 | Zorro III masters, burst reads and vectored interrupts, with one active Zorro III registration at a time |

For an A4091 on an A3000, select revision 11. The motherboard SCSI
controller uses the local DMA input and works with the stock revision 7.
A WebAssembly card with the `dma` capability uses the same revision rules
as a physical card of its configured Zorro generation. The configuration
loader rejects Zorro III cards on the A2000 and Zorro III bus masters on
revision 7. The A2000 has five Zorro connectors and the desktop A3000
and A4000 have four. Chained functions share their card's connector.
Built-in fast and Z3 RAM, ID, services, CopperHF, MHI and HostSocket
leave those connectors available, as do the Z3660 RTG and SF2000 SD
functions on their accelerator boards.
See [expansion bus timing](../internals/timing.md#buster-and-super-buster).

The `A2000` profile models the B2000 Rev 6.x motherboard, the revision most
A2000s are: the same chip pair as the A500 Rev 6A (the 8372A Agnus with the
OCS 8362 Denise), a 68000 at 7.09 MHz, the board's 1 MiB of soldered RAM all
addressed as chip RAM, nothing at `$C00000`, and the battery-backed OKI
MSM6242 clock on the motherboard. Its Gary is the A500's part, so the
motherboard address decode is the A500's. The board's five Zorro II slots are
the autoconfig chain every profile has: `[memory] fast`, `[scsi]` (an A2091
makes it an A2000HD), `[[zorro]]` and the other Zorro II boards configure on
it with no further setup. Buster grants a requesting A2091 the bus in physical
slot order. Chained functions share one connector. The following settings
select other motherboard revisions on the same profile.

| Board | Settings on top of `profile = "A2000"` |
|---|---|
| Rev 4.x (8371 Fat Agnus, 512K chip plus 512K at `$C00000`) | `[chipset] revision = "OCS"`, `[memory] chip = "512K"`, `slow = "512K"` |
| Rev 6.x (the default) | none |
| Late Rev 6 with the ECS Denise | `[chipset] revision = "ECS"` (or `denise = "ECS"`) |
| With an accelerator in the CPU slot | `[cpu] model`, plus `[memory] accelerator` for its RAM |

`revision = "OCS"` on its own is refused, because the 8371 cannot address
the Rev 6.x board's megabyte as chip RAM. The original German A2000-A (an
A1000-derived design without Gary) is not modelled. The profile boots the
bundled AROS ROM like every other, and Commodore's A500/A2000 Kickstarts
(1.2, 1.3, 2.0x and 3.1) as the `A500` profile does.

## `[emulation]`

```toml
[emulation]
power_on = true            # false = start powered off at the test screen
auto_launch = false        # true = the launcher runs this file at once
pacing_budget = "cycles"   # "cycles" (hardware-accurate) or "instructions"
realtime_priority = false  # true = raise the pacer/audio thread priority
warp_speed = "max"         # turbo limit: "2x", "4x", "8x", "16x", or "max"
warp_input_yield = true    # warp drops to real time while you hold keys/buttons
warp_boot = false          # warp the boot until storage goes idle
warp_boot_idle = 10        # ...for this many emulated seconds
# warp_until = 12.0        # or warp until an absolute emulated time
uaelib = true              # uaelib trap and WinUAE memory-write debug output
uaelib_files = false       # opt-in file helpers, below the --run directory
rewind = false             # true = record rewind history from power-on
rewind_budget_mb = 256     # host memory the rewind history may hold
rewind_interval_frames = 25 # emulated frames per rewind step
run_ahead_frames = 0       # run-ahead input-latency reduction, 0..4 (0 = off)
```

The deterministic cycle-driven core is the only emulation timing. It is
paced to wall-clock for the interactive window and runs unthrottled for
headless captures; the emulated result is identical. (An older `speed` key
here is accepted but ignored -- "real" was the only timing model, so it
carried no information.)

- `power_on = false` starts the machine powered off showing a test screen
  until you click the status-bar power button -- useful for arming video
  capture first. The power button cold-boots (reinitializing RAM according to
  `[memory] init`).
- `auto_launch = true` makes the launcher run this configuration as soon as
  it opens it, including when it is loaded from the launcher. Set in the
  saved default configuration, it makes Copperline boot straight into the
  machine without showing the configuration screen. The launcher's
  **A/V & Emu -> Emulation -> Run on startup** row controls this setting.
  Command-line launches are unaffected.
- `pacing_budget` selects how real-time pacing budgets CPU work per frame:
  `"cycles"` (default) charges each instruction its actual 68000 cycle cost
  plus chip-bus waits, matching real hardware speed; `"instructions"` uses a
  flat `COPPERLINE_REAL_CPU_CPI` (default 4.0) cycles/instruction quota,
  which is cheaper but runs the CPU faster than hardware.
  `COPPERLINE_REAL_PACING_BUDGET` overrides this for one run. See
  [](../internals/timing) for the full rationale.
- `realtime_priority = true` asks the OS to schedule Copperline's two
  latency-critical threads -- the wall-clock pacer and the audio callback --
  above normal, which reduces frame stutter and audio glitches when the host
  is busy. It is best effort and off by default, and never fails the run:
  - **macOS** -- the pacer thread joins the `USER_INTERACTIVE` QoS class. The
    audio callback is left alone because Core Audio already runs it on a
    real-time thread (overriding that would only demote it).
  - **Windows** -- both threads are raised via `SetThreadPriority`; no
    privilege required.
  - **Linux/other Unix** -- raising priority needs privilege (an `rtprio`
    rlimit, `CAP_SYS_NICE`, or root). Without it the request is logged and
    declined, and the thread keeps normal scheduling.

  `COPPERLINE_REALTIME_PRIORITY` overrides this for one run; set it to
  `0`/`false`/`off` to force it off, or to any other value (or leave it empty)
  to force it on.
- `warp_speed` sets the default speed of Warp Speed (turbo) mode. With VSync
  enabled (the default), emulating one frame per presented frame would pin
  warp to the host monitor's refresh rate. This option is an output frame
  skip -- `"2x"`, `"4x"`, `"8x"`, `"16x"`, or `"max"` (default) -- so warp
  retires that many emulated frames per presented frame, making warp roughly
  the limit times the refresh rate (host CPU permitting). `"max"` runs flat
  out and still presents at vsync when enabled. With VSync off, presentation
  frequency depends on host throughput. Adjust it live from the **Warp Limit**
  menu item or `Cmd+Shift+W` / `Alt+Shift+W` (see [The window and its
  controls](ui.md)).
- `warp_input_yield = true` (default) makes warp drop to real-time speed while
  you hold a host key or a button on the guest's mouse, and for 0.75 s after
  you let go. Under warp a short key press or click would otherwise last
  seconds of emulated time: keys repeat, and the two clicks of a double-click
  land too far apart to count. Scheduled and control-protocol input never
  slows warp. Set it to `false` to keep warp at full speed while you use the
  mouse and keyboard. The **Warp Settings -> Yield to Input** menu item and
  the launcher's **Warp yields to input** row (*A/V & Emu*, *Emulation*) change
  it too.
- `warp_boot = true` accelerates boot sequences: from power-on, the machine
  runs unthrottled in warp mode (with audio muted) until storage activity
  (floppy and hard disk) remains idle for `warp_boot_idle` emulated seconds
  (default 10), at which point normal real-time execution and audio resume.
  Large setups such as AmigaVision or a full Workbench installation then
  reach their menus quickly. Set `warp_boot_idle` high enough to bridge
  expected pauses in disk access during boot (such as when SetPatch builds
  MMU tables across large memory configurations). CD audio playback does not
  count as storage activity, so a background CD-DA track cannot hold the
  warp phase open. If storage never becomes idle, warp boot times out after
  600 emulated seconds.
  `warp_until = SECS` is the deterministic alternative: it warps until a
  fixed emulated timestamp. `warp_boot` and `warp_until` are mutually
  exclusive and cannot be combined with `--run` (which manages its own warp
  phase); `--warp-boot` and `--warp-until` set them from the command line.
  Toggling warp manually (`Cmd+W` / `Alt+W`) or sending
  `warp.set {"on": false}` over the control protocol ends the warp phase
  at once. Headless captures ignore these settings, since they run
  unthrottled anyway. The launcher's **Warp boot** and **Warp boot idle**
  rows (*A/V & Emu*, *Emulation*) configure storage-idle mode, while a loaded
  `warp_until` setting appears as its own *Until Ns* option.
- `uaelib = true` (default) enables the WinUAE-compatible service trap at
  `$F0FF60`. Guest programs can use this interface to toggle warp mode (via
  `warpmode()` in the vscode-amiga-debug template), emit debug log messages,
  and register bitmaps, palettes, and copper lists with the debugger (see
  [](run)). It also enables the [memory-write debug ports](run.md#winuae-debug-port)
  at `$BFFF00` / `$BFFF04`. Setting this to `false` disables the ports and
  leaves `$F0FF60` unmapped. On CDTV configurations, the extended ROM occupies
  `$F00000` and covers the trap; the debug ports remain available.
- `uaelib_files = true` lets the uaelib `debug_load` / `debug_save` calls
  read and write files below the `--run` program's directory. It is off by
  default because guest programs may be untrusted; absolute paths,
  parent-directory traversal, and transfers over 16 MiB are always refused.
- `rewind = true` records rewind history from power-on, so `Cmd+Z` / `Alt+Z`
  and the **Rewind** menu item can step the whole machine backward through
  it. It rides the same deterministic snapshot ring as the debugger's reverse
  controls (see [](../debugger/reverse)) and is off by default because it is
  not free: `rewind_budget_mb` (default 256) of host memory holds the
  snapshots, and the whole machine is serialized once every
  `rewind_interval_frames` (default 25, half a second of PAL). One rewind
  step goes back exactly one interval; oldest snapshots are evicted first, so
  how much emulated time the budget buys scales with the machine's RAM size.
  Turning the menu item off releases the retained snapshots. The same
  determinism preconditions as reverse debugging apply -- a real-time clock
  and host disk writes are not rolled back.
- `run_ahead_frames` reduces input latency in compatible windowed sessions.
  A frame here is one whole video field (1/50 s on PAL, 1/60 s on NTSC).
  Each refresh commits one field, snapshots the machine, executes the
  requested number of future fields, presents the last future image, and
  restores the snapshot, so every refresh shows a new field exactly that
  many fields ahead of the committed machine. Audio, serial output, and
  control events come only from the committed field; speculative output is
  discarded. The committed machine timeline is therefore unchanged. This
  costs one whole-machine snapshot per refresh and roughly
  `(run_ahead_frames + 1)`x realtime host performance, so start at 1 and
  raise it only while the performance overlay shows comfortable headroom.
  Large values also skip visible intermediate animation.

  Run-ahead stays inactive when a speculative field could observe or change
  host state that the snapshot cannot restore. This includes warp and
  headless capture, `[cpu] speed = "fastest"`, RTG output, rewind/reverse
  debugging, debugger stops, injected faults,
  validation/SMC/heatmap/frame-analyzer observers, instruction or waveform
  traces, a connected control client, video recording, loaded save states,
  live serial or parallel devices, a video-slot card (Video Toaster),
  writable or physical floppy media, mounted
  CDs, hard-drive, PCMCIA, physical host-disk, and host-directory storage,
  host networking or plugin boards, MHI decoding, and a live or persistent
  RTC/NVRAM. Offline WAV and stem capture are supported:
  speculative audio is discarded at the mixer before any sink receives it.
  The **Run Ahead** item under Emulation Settings adjusts the level live and
  reports the current blocking reason.
  `--run-ahead FRAMES` overrides the config for one run.

## `[cpu]`

```toml
[cpu]
model = "68000"     # 68000, 68010, 68EC020, 68020, 68EC030, 68030,
                    # 68EC040, 68040, 68EC060, 68060
clock_mhz = 14.0    # optional; defaults to the model's stock speed
# icache = false    # instruction-cache model (on by default on all 020+ models)
# dcache = false    # data-cache model (on by default: 030/040/060)
# fpu = true        # fit a 68881/68882 (needs the 68020+ coprocessor
#                   # interface, so not valid on a 68000/68010/68EC040/
#                   # 68EC060). The full 68040's and 68060's on-die FPUs
#                   # are on by default.
# unimplemented = "trap"  # 68040 and 68060 only: "trap" (faithful; the OS
#                   # needs 68040.library / 68060.library) or "native"
#                   # (execute the instructions left to software directly)
# jit = true        # experimental: fast batch/trace-JIT CPU execution
#                   # (68020+; not cycle-exact)
# speed = "fastest" # with jit: adapt the JIT clock to the host while the
#                   # window paces to real time, like WinUAE's "fastest
#                   # possible" (not reproducible; default "fixed")
```

- `model`: the 68010 models the vector base register, the format-stacking
  exception model, and DBcc loop mode; the 68EC020 is a 68020 instruction
  set with a 24-bit external address bus. The 68EC030, 68EC040 and 68EC060
  are their full parts without the paged MMU (the CPU in, for example, the
  A4000/030 and many budget accelerator boards): MMU register writes are
  taken without trapping wherever the silicon takes them, but no address is
  ever translated. They keep their caches, stock clock and 32-bit bus. The 68EC030's access control unit
  takes the 68030's MMU instructions without trapping: `PMOVE` reaches its
  AC0/AC1 and ACUSR registers, `PTEST` reports an AC0/AC1 match in ACUSR,
  and `PFLUSH`/`PLOAD` do nothing. It can still take a 68881/68882; the
  68EC040 and 68EC060 have no FPU at all, so `fpu = true` is rejected for
  them. The FPU-less parts that keep the MMU (68LC040, 68LC060) are the
  68040 and 68060 with `fpu = false`.
- `clock_mhz` defaults to the model's stock speed (68000/68010 ~7.09, 020 ~14,
  030/040 ~25, 060 50) and is modelled as a whole multiple of the colour clock
  (3.546895 MHz), rounded to the nearest one. Fast RAM and ROM run at the CPU
  clock; chip and slow RAM stay chip-bus bound, so overclocking speeds up
  only what a real accelerator would speed up. The `A1200` and `CD32`
  profiles keep their authentic 14.18 MHz while `[cpu] model` is unset.
- `icache`/`dcache` model the on-chip caches and default **on** for the
  silicon that has them (instruction cache on the 020/68EC020/030/040/060,
  data cache on the 030/040/060), matching real hardware where AmigaOS
  enables them via CACR. The cache is sized to the CPU: 256 bytes on the
  020/030, 4 KB on the 040, 8 KB on the 060. This is not cosmetic: code
  that loops out of chip RAM otherwise contends with bitplane DMA on every
  instruction fetch and can run at roughly half speed, which is why an AGA
  demo's music or animation may pace correctly only with the cache
  modelled. The data cache covers expansion RAM/ROM only, since chip and
  slow RAM are DMA-visible and cache-inhibited as on real Amigas. Set
  either key to `false` to opt out.
- `unimplemented` (68040 and 68060 only) picks what happens on the
  instructions those chips leave to software. The 68060 dropped MOVEP,
  CHK2/CMP2, CAS2, misaligned CAS, 64-bit MUL/DIV, and most of the FPU
  beyond basic arithmetic (transcendentals, FMOVECR, packed decimal) from
  silicon. `"trap"` (the default) is
  what the chip does -- they raise the unimplemented-instruction exceptions
  and the OS-side `68060.library` emulates them, as on a real CyberStorm or
  Blizzard board, so software using them needs that library installed.
  `"native"` executes them directly for systems without it. Kickstart 3.1
  itself boots under `"trap"`. On a 68040 with its FPU the same key covers
  what that FPU leaves to Motorola's floating-point software package: the
  transcendental instructions, FMOD/FREM/FSCALE, FGETEXP/FGETMAN,
  FINT/FINTRZ, FMOVECR, packed decimal, and any denormalized or
  unnormalized operand of the instructions it does have. Under `"trap"`
  they take the Line-F and unsupported-data-type exceptions and
  `68040.library` (loaded by SetPatch from `LIBS:`) emulates them from the
  FPU state frames, as on an A4000/040 or A3640; without the library the
  first such instruction ends in the OS's exception handler, exactly as
  on the real machine. `"native"` computes them in the emulator instead.
  Kickstart 3.1 and the bundled AROS ROM boot under either setting; the
  68EC040 and a 68040 with `fpu = false` have no FPU and are unaffected.
  The 68060's FPU is not 68040-compatible
  (its FPU state frames are a different size from the ones Kickstart
  builds), so, as a real 060 board's boot ROM does, Copperline disables
  it (PCR.DFP) on every reset and `68060.library` enables it once it has
  adapted the OS. Without the library the system runs with no FPU under
  either setting. `fpu = false` on the 68060 models the LC060 (the
  68EC060 is FPU-less too): its PCR identifies the FPU-less part ($0431)
  and keeps PCR.DFP set even when software clears it, so FP instructions
  always take the FPU-disabled exception. The 68060's
  superscalar dual-issue and branch cache are modelled and activate when
  system software enables them (PCR.ESS and CACR.EBC, which `68060.library`
  does at boot); until then the chip runs scalar, as on real silicon.
- `jit` (experimental, also `--jit`/`--no-jit`) runs the CPU through the
  m68k core's batch/trace-JIT path instead of the cycle-exact
  per-instruction model: hot code compiles to native traces, and fast RAM
  and ROM are read and written directly, with no bus cost. The machine
  behaves like an ideal accelerator running at `clock_mhz`: one
  instruction per CPU clock with zero-wait fast RAM and ROM, so a 50 MHz
  68040 delivers on the order of 50 MIPS (raise `clock_mhz` for more).
  On A2000, A3000 and A4000 profiles, Zorro RAM and board ROM use the
  Buster bus path so each transfer observes the card width and wait states.
  Motherboard RAM, accelerator RAM and Kickstart retain their direct JIT
  windows while the bus is idle. A pending DMA grant or locked CPU operand
  suspends those windows. Other profiles also accelerate plain board ROMs.
  The CPU runs ahead of the chipset in batches that end at the next
  hardware event or chip-bus access, and interrupts are recognized only
  there, so chip-level races and cycle-counted effects no longer line up;
  leave it off for anything timing-sensitive (games, demos). Chip and
  slow RAM still arbitrate onto the shared chip bus in order, and the
  on-chip cache models stay active (as on a real accelerator, they are
  what lets chip-RAM-resident code run at CPU speed), so displays, blits,
  and device I/O work normally.
  Requires a 68020 or later: the 68000/68010 share one bus with the chipset
  and their floating-bus and prefetch semantics need the precise core, so
  `jit = true` on those models logs a note and stays precise (the
  launcher greys the toggle).
- `speed` (also `--cpu-speed`) picks how fast the JIT runs. `"fixed"` (the
  default) runs it at `clock_mhz`, deterministically. `"fastest"` is the
  equivalent of WinUAE's *Fastest possible* CPU setting: while the window
  paces the machine to real time, the chipset, audio and emulated time
  stay in real time, so the pointer and sound stay smooth, and the CPU
  gets the host time that is left. It uses that time in two ways:
  - The JIT's clock adapts. It starts at `clock_mhz`, which is also its
    floor (it never runs slower), and rises while the host has headroom
    and the CPU is actually busy; a CPU waiting in STOP, or one stalled on
    the chip bus, keeps its clock. When the host gets loaded, for example
    by another program, the clock backs off toward `clock_mhz` again.
  - Before each frame is presented, the remaining host time runs extra
    CPU-only bursts. Code working in fast RAM and ROM runs there without
    advancing the chipset; a chip RAM or device access keeps its normal
    timing, and a short limit stops a polling loop from running the
    chipset through the whole interval.

  A chipset-heavy configuration can still run slower than real time on a
  slow host. The performance overlay (`cpu N MHz`) and the control
  protocol's `status` reply (`jit_mhz`) show the measured throughput as an
  equivalent clock, bursts included, and the launcher's CPU page has a
  matching **JIT speed** row, greyed until the JIT is on.

  The mode is deliberately not reproducible: how many instructions run per
  frame depends on the host and on what else it is doing, so two runs
  differ. Copperline logs this once at start. In detail:
  - It needs `jit = true` on a 68020 or later; any other combination is
    rejected with an error.
  - Runs without a wall clock -- `--screenshot-after`, `--dump-frames`,
    `--gif-after`, `--expect-screenshot`, `--exit-on-return`,
    `--benchmark-until`, headless `--control` and `--gdb` sessions -- have
    nothing to keep up with, so they stay at `clock_mhz` and match
    `speed = "fixed"` exactly. They remain deterministic; raise `clock_mhz`
    for a faster fixed CPU there. (`COPPERLINE_HEADLESS_PACED=1` paces such
    a run like the window, and the clock then adapts as it would there; see
    [Headless operation](headless.md).)
  - Warp Speed runs the CPU at the last measured throughput as a fixed
    clock (never below `clock_mhz`); adaptation and the bursts resume when
    warp ends.
  - Netplay refuses it, and run-ahead stays inactive under it: both depend
    on re-running or comparing frames that must come out identical.
  - Save states do not store the adapted clock. A session whose clock has
    not adapted yet (any unpaced run) takes the loaded state's CPU clock
    exactly, as `speed = "fixed"` does; one that has adapted keeps the
    clock it reached (never below the state's `clock_mhz`). A resumed
    windowed run is not byte-identical to the original.
  - `--record-input`/`--script` replays, `--expect-screenshot` comparisons
    and reverse debugging are exact only in unpaced runs, where the clock is
    fixed.
  - Any debugger hook that forces the precise core (breakpoints, traces,
    `COPPERLINE_DBG_*`) suspends adaptation and the bursts, just as it
    suspends the JIT.

## `[memory]`

```toml
[memory]
chip = "512K"        # OCS max 512K; ECS/AGA max 2M
fast = "0"           # Zorro II fast RAM at $200000: 64K..8M board sizes
slow = "512K"        # A500 trapdoor RAM at $C00000: 0 or up to 512K
init = "zero"        # or "random[:SEED]" / "pattern:0x5555" for read testing
motherboard = "0"    # Ramsey motherboard RAM (A3000/A4000): up to 16M (A4000: 64M)
accelerator = "0"    # CPU-slot RAM at $08000000 (32-bit CPUs): up to 128M
z3   = "0"           # Zorro III RAM (needs a 32-bit CPU): 64K..1G, power of two
```

Sizes take a `K`, `M`, or (for Zorro III) `G` suffix -- `KB`/`KiB` and so
on work too -- or a plain byte count, and must be multiples of 4 KiB.

On a machine with the ECS 8372A Agnus (the `A500` and `A2000` profiles)
and 512K of chip RAM, `slow` RAM is the Agnus's second DRAM bank, as on
the real boards: the CPU sees it at `$C00000`, and the custom chips reach
it by DMA at `$080000`-`$0FFFFF`. A program whose blitter, bitplane or
audio pointers stray above 512K therefore behaves as on that hardware
([Chipset](../internals/chipset.md)).

`init` controls cold power-on contents for writable system RAM. The default,
`"zero"`, preserves Copperline's normal compatibility behaviour. `"random"`
fills chip, slow, motherboard, accelerator, A1000 WCS, and RAM-backed Zorro
boards with deterministic pseudo-random bytes, which helps expose guest code
that reads memory before initializing it. The fixed default seed is identical
across hosts and repeated cold resets; `"random:SEED"` selects another decimal
or `0x` hexadecimal 64-bit seed for test matrices. `"pattern:WORD"` instead
repeats one decimal or `0x` hexadecimal 16-bit word in big-endian Amiga byte
order; for convenience a bare value such as `"0x5555"` means the same thing as
`"pattern:0x5555"`. The Machine Configuration screen exposes these as
**Power-on fill** and **Fill pattern** on its Memory page. Warm keyboard resets
still preserve RAM, and save-state restores reproduce the saved bytes exactly.

For a one-off developer run:

```sh
./target/release/copperline --ram-init random --config game.toml --noaudio \
  --screenshot-after 20 /tmp/game-random-ram.png
```

- **Chip RAM** is range-checked against the chipset: 512K on OCS, 2M on
  ECS/AGA (also bounded by the selected Agnus revision's address reach).
- **Fast RAM** is exposed as a Zorro II autoconfig board at `$200000`, so
  it must be a legal Zorro II board size: 64K, 128K, 256K, 512K, 1M, 2M,
  4M, or 8M. On the A600/A1200 more than 4M reaches the PCMCIA slot's
  common-memory window at `$600000` and disables the slot (see
  [`[pcmcia]`](#pcmcia-config)).
- **Slow RAM** ($C00000 "ranger" RAM) is arbitrated on the chip bus through
  Agnus exactly like chip RAM -- it is slow in the authentic way.
- **Motherboard RAM** is the 32-bit local memory Ramsey drives on the
  A3000/A4000: it ends at `$08000000` and grows downward (16M reaches
  `$07000000`), and Kickstart sizes it with its own probe -- no autoconfig
  involved. It needs a Ramsey (`[machine] mem_controller`, fitted by the
  A3000/A4000 profiles, which also fit their stock 4M of this RAM by
  default) and a 32-bit CPU, and must fill whole Ramsey banks: 1M-4M in
  1M steps, or 8M, 12M, 16M. On the A4000 (Ramsey-07), sizes beyond 16M
  keep growing downward into the `$04000000`-`$06FFFFFF` motherboard RAM
  expansion space, in 4M steps up to 64M (which reaches `$04000000`).
  Set `motherboard = "0"` to remove it.
- **Accelerator RAM** is CPU-slot local memory: it starts at `$08000000`
  and grows upward through the coprocessor-slot expansion space, up to
  128M (ending at `$10000000`, where Zorro III space begins). This is the
  RAM an accelerator/CPU board carries, so it needs a 32-bit CPU but no
  particular machine profile; any whole number of megabytes fits.
  Kickstart sizes it with its own probe, like the motherboard bank.
- **Z3 RAM** requires a 68020/68030/68040/68060 (a 24-bit bus cannot reach it);
  Kickstart assigns its base address, usually `$40000000`.

Additional expansion boards can be described with `[[zorro]]` metadata
files; see [](../zorro).

## `[chipset]`

```toml
[chipset]
revision = "OCS"   # OCS, ECS, or AGA preset
video = "PAL"      # PAL or NTSC
# agnus = "8372A"  # optional fine-grained override
# denise = "OCS"   # optional fine-grained override
# genlock = true   # an external genlock supplies sync (default false)
```

`revision` is a preset; `agnus` and `denise` allow the mixed configurations
real machines shipped with (a late A500 with an ECS Agnus but OCS Denise,
for example):

- `agnus`: `OCS`/`8370`/`8371` (OCS), `8372`/`8372A` (ECS, 1M chip),
  `8375`/`8372B` (ECS, 2M chip), `8374`/`ALICE` (AGA).
- `denise`: `OCS`/`8362`, `ECS`/`8373`, `LISA`/`4203`.

The ECS preset picks an 8372A for up to 1M chip RAM and an 8375 above; the
`A500Plus` and `A600` profiles always use the 8375, as the real boards did,
and the `A500` and `A2000` profiles the 8372A with the OCS Denise until a
`revision` says otherwise.
The AGA preset resolves to Alice and Lisa: 8 bitplanes, the 256-entry
25-bit palette with BPLCON3 BANK/LOCT banking, HAM8, FMODE wide bitplane and
sprite fetch (DMA and manual sprites), SSCAN2/BSCAN2 scan doubling, 35 ns
BPLCON3 SPRES output, BPLCON4, and CLXCON2. Remaining gaps are recorded in
[](../internals/chipset).

`genlock = true` fits an external genlock supplying sync. Setting
`BPLCON0.ERSY` then slaves the beam to that sync instead of stopping it, so
the beam counters (`VPOSR`/`VHPOSR`) keep moving; the external sync runs at
the machine's own timing. Without a genlock, ERSY freezes the counters, as on
a real Amiga with nothing in the genlock socket. Software written for a
genlock or a video-slot card that supplies sync (the NewTek Video Toaster)
runs with ERSY set and waits on the beam, so it needs this. Kickstart's
genlock probe also finds the genlock, so the OS hides the programmable 31 kHz
modes that a genlock cannot follow. A [video-slot card](../internals/video)
that supplies its own sync sets this for as long as it is fitted.

## `[video_slot]` -- Video Toaster 4000 and Video Flyer

```toml
[video_slot]
card = "toaster"          # "none" (default) or "toaster"
media = "Amiga Toaster Files"
# monitors = true         # Preview and Program studio monitor windows
# preview_overlay = false # draw switcher UI over Preview
# volume = "ToasterFiles" # mount media folder inside the Amiga
# flyer = false           # fit Video Flyer Zorro II card (needs card = "toaster")
# converter = true        # auto-launch flyer-convert beside Copperline
```

See [Video Toaster 4000 and Video Flyer](toaster.md) for input/output folders,
monitor front-panel controls, Program recording, ARexx/MCP control links,
Flyer SCSI drives, `flyerclip`, and `flyer-convert`.

## `[display]` -- framing, shaders, bezels, and window placement

```toml
[display]
overscan = "tv"          # "tv" (default), "smart", or "full"
tv_h_centre = 0          # -16..16 lo-res px; tv_v_centre = -8..8 scan lines
pixel_aspect = "tv"      # "tv" (4:3 CRT) or "square"
scaling = "smooth"       # "smooth" or "integer"
autocrop = false         # crop window to active display window
deinterlace = true       # motion-adaptive weaving
phosphor = 0.0           # CRT persistence 0.0-0.95
shader = "none"          # "none", "scanlines", "mask", "crt", "tv", or path.wgsl
shader_strength = 1.0    # 0.0-1.0
bezel = "off"            # "off", "1084", or "classic"
# bezel_stickers = "stickers"
perf_overlay = false
tint = "none"            # "none", "bw", "green", "amber", or "sepia"
menu_scale = "1x"        # "1x" or "2x"
full_screen = false      # or maximized = false
monitor = "auto"         # auto | primary | 1-based index | exact name
# position = [100, 80]
window_scale = 1.0       # 0.5-4.0
# title = "{app} {version} · {machine} · {rom}"
status_bar = true
track_display = "track"  # "track" or "cylinder"
vsync = true
hidpi_texture = true
```

See [Display, shaders, and bezels](display.md) for framing, integer scaling,
autocrop, CRT shader presets, monitor bezels/stickers, window placement, and
[Custom WGSL shaders](display.md#custom-wgsl-shaders).

## `[audio]`

```toml
[audio]
floppy_sounds = true        # drive sounds on/off: synthesized, or the set below
floppy_sounds_volume = 100  # 0-100, relative to Paula's output
# floppy_sounds_set = "A500"  # a WinUAE/FS-UAE sample set instead of synthesis; see below
# output_device = "..."     # host output device (substring); omit = system default
# output_enabled = true     # false = no sound (GUI "Disabled"); --audio/--noaudio still win
channel_mode = "stereo"     # "stereo" (default) or "mono"
stereo_separation = 100     # 0-100; 100 = hardware panning, 0 = mono
audio_filter = "auto"       # Paula filter: "auto" (guest-driven), "on", or "off"
# stem_granularity = "master,source"  # default --audio-stems-mode; see below
# live_lead_ms = 150        # sound kept ahead of the output device, 50-1000; see below
```

The drive sounds are generated from scratch: motor hum with spin-up/down
over a rumble that repeats with each platter revolution, and head-step
clacks (an isolated step -- the empty-drive poll, or the track-to-track
advance while loading -- lands with its rebound clatter, and fast
multi-track seeks blur into the characteristic buzz). Reading adds no
noise of its own; the loading sound is the step rhythm over the spinning
motor, as on the real mechanism. The synthesis targets were measured
from recordings of real Amiga drive mechanisms, but no sample data is
used. Only step pulses that actually fire the stepper are audible: like
a real 3.5" mechanism, an outward pulse with the head at track 0 is
gated by the /TRK0 sensor, so NoClick-style patches silence the
empty-drive poll just as they do on real hardware.

`floppy_sounds` is the switch for all drive sounds: with it `false` the
drives are silent whatever `floppy_sounds_set` names. While it is on,
`floppy_sounds_set` replaces the synthesis with a recorded sample set -- the
drive sound packs WinUAE and FS-UAE use (FS-UAE's `floppy_drive_N_sounds`).
Leaving the key out, or setting it to `""` or `"synthesized"`, keeps the
synthesized sounds. A set is up to five WAV files sharing a name:

| File | Plays |
|---|---|
| `drive_click_NAME.wav` | each head step |
| `drive_spin_NAME.wav` | looped while the motor runs with a disk in |
| `drive_spinnd_NAME.wav` | looped while the motor runs with no disk |
| `drive_startup_NAME.wav` | when the motor starts from a standstill |
| `drive_snatch_NAME.wav` | on the first spin-up after a disk goes in, in place of the start-up sound |

Copperline ships no sets. Put a set's files in the `Floppy Sounds` folder of
Copperline's host-data directory (`Documents/Copperline/Floppy Sounds`, or
beside the executable in a portable install) and name the set:
`floppy_sounds_set = "A500"`. Any other value with a path separator is a path,
either to one of the set's files (`".../floppysounds/drive_click_A500.wav"`)
or to its folder joined with the name (`".../floppysounds/A500"`), so a set
can stay where WinUAE or FS-UAE keeps it. File names match case-insensitively
and the `.wav` may be left off, as in WinUAE. Any of the five files may be
missing; that sound is just silent. The launcher's Audio category has a
*Floppy sound set* row that steps through **Synthesized** and every set in
the folder.

A set plays the way WinUAE plays it, so it sounds the same as there. A click
file may hold several clicks, each starting at a peak above 0x6FF0; the
first is the click for stepping onto cylinder 0, the next for cylinder 1, and
so on, the last standing in for any cylinder past the count. The motor and
click sounds of a drive are averaged together, as are several drives
sounding at once, and 16-bit full scale is mixed at the same level as CD
audio; `floppy_sounds_volume` still scales the result. The files are read
when the machine starts. A set that is missing or unreadable logs a warning
and leaves the synthesized sounds in place, rather than failing the
configuration. Which set is playing is a host preference, not machine state:
save states, input replays and netplay are unaffected by it, and two netplay
peers may use different sets.

`output_device` picks the host output by a case-insensitive substring of the
names `--list-audio-devices` prints (`--audio-device` overrides it); an omitted
or unmatched name uses the system default. `channel_mode = "mono"` averages the
left and right output into both channels, and `stereo_separation` narrows the
Amiga's hardware left/right panning between full (100) and mono (0) -- so it is
ignored when `channel_mode` is mono. `output_enabled = false` runs with no sound
at all (the launcher and runtime-menu "Disabled" option); the `--audio` and
`--noaudio` CLI flags still override it. These are host-output settings that do
not change the emulated audio and are not stored in save states. The matching
CLI flags are `--audio-device`, `--audio-channel-mode`, and
`--audio-stereo-separation`; `--list-audio-devices` prints the device names.

`audio_filter` (also accepted as `filter`) controls Paula's analogue
low-pass filter, the one a post-A1000 Amiga switches with the same CIA-A
line that drives the power LED. `"auto"` (the default) lets the guest engage
or bypass it as the software asks, matching real hardware; `"on"` and
`"off"` force it either way as a listener override. Unlike the host-output
settings above it is part of the emulated audio path, so it also affects WAV
capture. It can also be set with `--audio-filter`, the menu's *Audio
Settings -> Audio Filter*, and Cmd/Alt+A, which cycles it. The status-bar PWR
LED is lit whenever the machine is powered and follows the guest's /LED line
itself -- full brightness while engaged, dimmed like an A500 rev 6+ board
while released -- so this override changes what you hear, never the LED.

On Linux with PipeWire/PulseAudio, individual sinks are not ALSA devices, so
only the `default`/`pipewire` route is offered; pick the output in the desktop
sound settings (or route Copperline in `pavucontrol`) and it follows. macOS and
Windows select each device directly.

`stem_granularity` sets the default granularity list for `--audio-stems`
(headless-only; see [](headless.md)), so `--audio-stems-mode` need not be
repeated on every invocation; the CLI flag still wins when both are given.
It has no effect without `--audio-stems DIR` on the command line.

(audio-live-lead)=
### Live output lead

`live_lead_ms` is how much sound the live output keeps queued ahead of the
host's audio device, 50 to 1000 milliseconds (default 150). The real-time
pacer runs the machine that far ahead of the wall clock, playback starts
once that much is queued, and the sound stops when the queue runs dry
until it holds that much again, so the lead is how long the machine may
run slower than real time before the sound breaks up. A backlog past twice
the lead (the machine catching up after a stall) is trimmed back to it,
and the pacer's own catch-up limit grows with the lead. The picture is
shown as the machine makes it, so it runs ahead of the sound by the lead,
which is why the default is short: for a machine that runs near the
host's limit (a Video Toaster with its Flyer playing a project, a
transition under way) `400` keeps the sound continuous through a second
or two of lost ground, at the cost of the sound trailing the picture by
that much. Headless runs and `--audio-wav` captures are not affected.

(recording-config)=
## `[recording]`

```toml
[recording]
clip_seconds = 10      # emulated seconds kept for Save Clip; 0 = off
clip_fps = 0           # clip frame rate; 0 = 25 on PAL, 30 on NTSC
clip_format = "gif"    # what Save Clip writes: "gif" or "apng"
video_format = "avi"   # what Record Video writes: "avi" or "mp4"
# ffmpeg = "/opt/ffmpeg/bin/ffmpeg"   # the ffmpeg MP4 recordings are made with
```

The window keeps a rolling ring of the last `clip_seconds` (up to 120) of
the presented picture for [Save Clip](ui.md#saving-a-gif-clip);
`0` switches the ring and the menu item off. `clip_fps` (1 to 60) is the
rate every clip is written at, the interactive one and headless
`--gif-after` captures alike; the default `0` picks half the field rate,
25 fps on PAL and 30 on NTSC. A GIF frame changes at most 50 times a
second (browsers hold a shorter frame for a tenth of a second), so a
faster rate, or more than about 45 fps on NTSC, drops frames from a
GIF clip instead of playing slowly; an APNG keeps every frame up to
60 fps. `clip_format` is what Save Clip writes:
`"gif"` (the default) or `"apng"`, a lossless animated PNG; the Recording
menu's **Clip Format** sets it too, and keeps the choice for the next
launch. A headless `--gif-after` clip takes its format from its file's
extension instead (`.png` or `.apng` for an APNG). Clips land in the
`[paths] recordings` folder.

`video_format` is what [Record Video](ui.md#recording-video) writes:
`"avi"` (the default), the recorder's lossless ZMBV and PCM AVI, or
`"mp4"`, H.264 and AAC made from that AVI by ffmpeg once the recording
stops (see [MP4 recordings](ui.md#recording-mp4)). The Recording menu's
**Video Format** sets it too, and keeps the choice for the next launch.
`ffmpeg` names the ffmpeg to make MP4s with, for one Copperline would not
find by itself; left out (the default), it looks beside Copperline, on the
`PATH` and in the usual package-manager folders. The `COPPERLINE_FFMPEG`
environment variable outranks it for one run.

The configuration screen's **A/V & Emu -> Recording** page edits every key
in this section (see [the configuration screen](launcher.md#machine-configuration-screen)), and
writes it out with the rest of the configuration.

The camera button and `Cmd+S` / `Alt+S` save the displayed picture with its
current effects. Native screenshots use `Cmd+Option+S` on macOS or
`Ctrl+Alt+S` on Linux/Windows; `--native-screenshots` selects native scheduled
captures. The retired `native_screenshot_button` key is accepted and ignored
when reading older configs, and omitted when saving them.

## `[input]` -- controllers, mouse capture, and key remapping

```toml
[input]
port1 = "mouse"              # mouse | gamepad-mouse | joystick | cd32 | analogue | lightpen | none
port2 = "joystick"           # same except gamepad-mouse; "cd32" on CD32
# port3 = "joystick"         # parallel-port 4-player multitap: joystick | none
# port4 = "joystick"
joystick = "gamepad"         # "gamepad" (default) or "keyboard"
mouse_sensitivity = 50       # 0-100 (50 = neutral default)
mouse_capture = "click"      # click | auto | manual
middle_click_release = false # middle click releases capture
autofire_hz = 0              # 0 (off) to 30 Hz
```

See [Input, controllers, and key mapping](input.md) for device wiring,
four-player multitap setup, mouse capture/sensitivity, keyboard-joystick
controls, gamepad calibration, and host key remapping (`keymap.toml`).

## `[serial]` -- serial port and MIDI

```toml
[serial]
mode = "stdout"          # off, stdout, midi, tcp, tcp-connect, pty, modem, or device
# midi_out = "FluidSynth"  # midi mode: host destination, "mt32", or "coppersynth"
# midi_in = "Keystation"   # midi mode: host source, or "mt32"
# listen = "127.0.0.1:1234"  # tcp mode: bind address; modem mode: incoming-call address
# connect = "bbs.example.com:1337"  # tcp-connect mode: remote to dial
# device = "/dev/tty.usbserial-1420"  # device mode: the host serial port (COM3 on Windows)
# telnet = true            # modem mode: start with AT*T1 telnet NVT translation on (unset: the
#                          # stored AT&W profile decides; off without one)
# session = "bbs-demo.session"  # modem mode: replay a scripted session instead of TCP
# mt32_control_rom, mt32_pcm_rom, mt32_panel, mt32_lcd    # the emulated MT-32 (see below)
# coppersynth_soundfont, coppersynth_mt32_mode, coppersynth_panel  # Coppersynth (see below)

# [serial.phonebook]       # modem mode: numbers ATD can dial (see below)
# "5551234" = "bbs.example.com:23"
```

The Amiga serial port doubles as the MIDI port. `mode` selects where
Paula's serial in/out is connected:

- `stdout` (the default) -- serial output prints to the host terminal,
  matching the historical behaviour (DiagROM and similar tools log here).
- `off` -- serial output is discarded and there is no serial input.
- `midi` -- serial in/out is bridged to host MIDI endpoints. Needs a build
  with the `midi` feature (the default); `midi_out`/`midi_in` name the
  endpoints by case-insensitive substring (a USB interface or a virtual
  port). `--list-midi` prints the host endpoints. Either may instead be
  `"mt32"`, which is Copperline's own emulated MT-32 rather than anything
  on the host, and brings its own `mt32_*` keys with it; see
  [the MT-32 chapter](mt32.md). `midi_out` may also be `"coppersynth"` --
  Coppersynth, the built-in General MIDI synthesizer, which needs no
  ROMs at all and brings its own `coppersynth_*` keys with it; see
  [the Coppersynth chapter](coppersynth.md).
- `tcp` -- serial in/out is bridged to a host TCP port, like UAE's `TCP:`
  device. `listen` sets the bind address (default `127.0.0.1:1234`);
  connect with e.g. `nc`, `socat`, or a raw-mode telnet client.
- `tcp-connect` -- the outbound counterpart of `tcp`: at startup the
  serial port dials the remote named by `connect` (required, `host:port`)
  and the session talks to that service. Point a guest terminal program
  at a telnet BBS, a `tcpser` modem bridge, or any TCP byte service. The
  connection is made once; if the remote hangs up, output drops like an
  unplugged cable until the next run. The wire carries raw bytes: for
  telnet servers that insist on option negotiation, put a
  telnet-aware relay in between, or pick a BBS/port that accepts raw
  connections (most do).
- `pty` -- serial in/out is bridged to a host pseudo-terminal (Unix only).
  The slave path (`/dev/pts/N`) is logged at startup; attach a terminal
  with e.g. `minicom -D`, `screen`, or `cu -l`.
- `modem` -- a Hayes/AT-command modem personality (see
  [the modem chapter](modem.md) for a BBS quick-start and the full command
  set): the guest dials out with `ATD host:port` rather than the port being
  wired to a peer at startup, so (unlike `tcp-connect`) there is no `connect`
  address in the config; carrier presence drives /CD. `listen` here means
  something different from `tcp` mode's bind address: it is the address the
  modem answers incoming calls on, and an incoming connection produces
  `RING` on the guest's serial port rather than being bridged straight
  through -- the guest (or its S0 register, if auto-answer is configured)
  has to `ATA` to pick up, as a real modem waits for the terminal program
  to answer. `telnet = true` switches on `AT*T1`, the WiModem-style telnet
  NVT translation layer, at power-on, and `telnet = false` switches it off.
  With the key left out the setting comes from the profile a previous
  session stored with `AT&W`, and is off when there is none. Either way the
  guest can still toggle it with `AT*T1`/`AT*T0`. Turn it on when the far end is
  a real telnet server (a BBS) rather than a raw TCP byte service, so IAC
  option negotiation and CR handling are answered instead of leaking into
  the data stream.
  `[serial.phonebook]` maps a dialable number to a `host:port` (or a bare
  host, which dials the modem's default port), so an `ATD<number>` from a
  terminal program's dialling directory resolves to a real address without
  the guest ever typing one:
  ```toml
  [serial.phonebook]
  "5551234" = "bbs.example.com:23"
  "5555678" = "bbs2.example.com"
  ```
  The phonebook is config-file-only; there is no launcher row for it.

  The command set is the Hayes base plus the WiModem232 `AT*` extensions
  most Amiga BBS/terminal guides are written against: `AT*B<baud>` (stored
  for CONNECT text only -- pacing always follows the guest's own SERPER
  rate), `AT*T0`/`AT*T1` (this session's telnet translation), `AT*L<port>`/
  `AT*P<port>` (listen/default outgoing port), `AT*N`/`AT*NS<n>,<pass>`
  (a stubbed network scan/join, so a guide's Wi-Fi setup steps do not error
  out), and `AT*REBOOT` (resets the state machine, like `ATZ`). `S9`
  (tenths of a second) is the WiModem connect-delay register: CONNECT
  fires immediately but remote output is withheld for `S9` of *host* time
  first, the pause older terminal software expects before BBS output
  starts. `AT&W` persists the active settings to a sidecar file beside the
  machine's other batteries; `ATZ` reloads it (an explicit `[serial]
  telnet` always wins over what was stored); `AT&F` is a hardcoded factory
  reset that ignores both.

  `session = "path"` replays a scripted dial-out session from a file
  instead of dialling out over TCP. That makes a modem-using headless run
  or test case deterministic; live network traffic, like MIDI, is
  otherwise outside Copperline's replay guarantees. See
  [the modem chapter](modem.md#scripted-sessions) for the
  file format; `session` cannot be combined with `listen` (the scripted
  transport plays back outbound calls only, with no inbound side).
- `device` -- serial in/out is wired to a real serial port on the host,
  named by `device`: a USB serial adapter's path (`/dev/tty.usbserial-1420`
  on macOS, `/dev/ttyUSB0` or `/dev/ttyACM0` on Linux) or a COM name
  (`COM3`) on Windows. `--list-serial-ports` prints the host's ports. With
  a null-modem cable to a real Amiga or PC this is the wiring Amiga
  Explorer, a term program's ZMODEM transfer, or a serial link between two
  machines expects, handshake included: the guest's `/DTR` and `/RTS`
  drive the host port's DTR and RTS pins, and the host port's CTS, DSR and
  DCD come back on CIA-B, so `serial.device`'s 7-wire handshake works
  against the far end's real lines (the Amiga has no input for RI; it is
  logged on the host side when it changes). The host port follows the
  guest's line settings: the rate `SERPER` works out to is mapped to the
  nearest standard rate (Paula's divisor never lands exactly on one, so
  19172 bps becomes 19200 and 114416 becomes 115200; a rate more than 3%
  from any standard rate -- 110, 300, 600, 1200, 2400, 4800, 9600, 14400,
  19200, 28800, 31250, 38400, 57600, 76800, 115200, 230400, 460800,
  921600 -- is passed through as-is for the driver to accept or refuse),
  and the stop-bit count follows the words the guest writes (one or two).
  Host UARTs carry eight data bits: a 9-bit word goes out without its
  ninth bit, and 7-bit-plus-parity framings, which `serial.device` builds
  in software, cross the wire unchanged. Host bytes still arrive at the
  emulated rate -- Paula clocks them in at `SERPER`'s bit period, not
  instantly. A port that cannot be opened (missing, in use by another
  program, permission denied -- on Linux, the `dialout` or `uucp` group)
  is a startup error that names the ports the host does have; an adapter
  pulled mid-run degrades to an unplugged cable (every handshake input
  high, output dropped) and is reopened, with the guest's settings, when
  it comes back. The wire is the host's clock, not the emulated one: like
  the network backends, this mode is outside the byte-identical replay
  guarantees, and a save state does not carry the port (it is reopened,
  and the restored machine's DTR/RTS and rate are pushed onto it, on
  load). Needs a build with the `host-serial` feature (the default).

Every mode also drives the port's RS-232 handshake inputs, which the guest
reads on CIA-B port A (`/DSR`, `/CTS`, `/CD`) and `serial.device` reports
through `SDCMD_QUERY` and honours in 7-wire mode. `off` (and `midi`, whose
interface only uses the data lines) is an unplugged cable: every input
floats high, so a guest waiting for CTS or carrier waits forever, as on a
real machine with nothing attached. `stdout` is a ready device with no
call behind it: DSR and CTS asserted, no carrier. `tcp` and `tcp-connect`
behave as a modem: DSR and CTS asserted from startup, and carrier only
while a client is connected (or the dial-out is up) -- so a guest BBS sees
the caller hang up as carrier loss, and a terminal program sees the remote
drop the same way. `pty` reports a host terminal with the port open (all
three asserted), since a null-modem cable crosses its DTR and RTS to
these inputs and the terminal's side cannot be observed from here.
`device` reports the real lines: whatever the far end of the host port's
cable is driving on CTS, DSR and DCD, sampled continuously. The
guest's own `/DTR` and `/RTS` outputs are the CIA's pins as written, and
under `device` they drive the host port's pins too.

With an `AUX:` shell on the Amiga side, `tcp`/`pty` give a remote AmigaDOS
console. `--serial MODE` overrides the mode per run.
`--serial-connect HOST:PORT` sets the dial-out target (implying
`mode = "tcp-connect"`), `--serial-session FILE` replays a scripted modem
session (implying `mode = "modem"`), `--serial-device PATH` names the host
port (implying `mode = "device"`), and `--midi-out NAME` /
`--midi-in NAME` imply `mode = "midi"`.

The launcher's **I/O Ports** tab (Serial Port page) sets all of this
interactively. **Device / Mode** picks the mode, and each mode brings its
own rows: **Connect** under `tcp-connect` for the remote to dial and
**Listen** under `tcp` for the local bind address, each a pair of boxes for
host and port; under `device` (shown as **Host port**), a **Port** picker
that steps through the serial ports the host has right now (re-read on
every step, so a just-plugged adapter appears; a saved path the host does
not list is kept and marked). A box left empty shows its greyed default
(host `127.0.0.1` on Listen, port `1234`), and an emptied box reverts to it;
an IPv6 literal is typed bare or in brackets, and the saved key spells it
bracketed (`[::1]:1337`). Emptying both boxes unsets the key. Under `modem`
the page shows the same **Listen** box (the incoming-call address above)
plus a **Telnet** toggle; the phonebook has no row. The in-window
**MIDI In** / **MIDI Out** menu items select the MIDI endpoints.

The browser build has its own serial transport (the page bridges the port
to a WebSocket); see [the browser chapter](browser.md).

(parallel-port)=
## `[parallel]` -- Centronics parallel port

```toml
[parallel]
device = "printer"           # none | printer | sampler | joystick-adapter
output = "printer.raw"       # printer capture path
# device = "sampler"
# sampler_input = "MacBook Air Microphone"  # host input; omit for the default
# sampler_gain = 6.0                          # preamp gain in dB (0 = unity)
# device = "joystick-adapter"                 # four-player ports 3 and 4
```

`device` chooses the peripheral on the parallel port (one at a time). Without
this section the connector is electrically disconnected: CIA-A still produces
its hardware `PC` strobe on port-B accesses (`$BFE101`), but no peripheral
acknowledges it and port-B reads see the CIA's own pins. The equivalent per-run
flags are `--parallel DEVICE`, `--sampler-audio-input NAME`, and
`--sampler-input-gain X`; `--sampler-list-audio-inputs` prints the input-device
names and exits.

`"printer"` attaches a raw Centronics sink at `output` (a bare `output` with no
`device` still selects the printer, for compatibility). The file is created at
startup, replacing any existing file; each strobed byte is written verbatim and
returns the printer `/ACK` falling edge through CIA-A `FLAG`, including the
normal CIA interrupt delay. The printer also drives the Centronics status
lines on CIA-B port A -- SEL high, BUSY and POUT low -- so the guest's
`parallel.device` sees a ready online printer and starts sending. (Without an
attached device those lines float high, and printing waits forever for a
printer to appear, as on a real machine.) The byte stream is intentionally
not decoded, since the guest may emit any printer language; pass it to a
converter or spooler afterwards.

`"sampler"` attaches an 8-bit audio sampler (digitizer) on the data lines -- the
emulated equivalent of a classic parallel-port sampler cartridge, driving
software such as AudioMaster, ProTracker, OctaMED, and TurboSound. It captures
from a host input device (cpal, like live audio output, so it needs a build with
the `frontend` feature) and presents each read of the data lines as an 8-bit
offset-binary sample in emulated time, mono (host left/right are summed).
`sampler_input` names the host device (case-insensitive substring, as
`--sampler-list-audio-inputs` prints; omitted uses the system default);
`sampler_gain` is the preamp gain in decibels (0 dB = unity) applied before the
ADC, within the sampler's range of -24 to +24 dB (a value outside it is a
configuration error). The input device and gain can also be changed live
from the runtime menu, and the gain with `Cmd/Alt+Shift +/-`. On macOS the CLI
binary needs microphone permission to capture a real input; routing audio in
through a loopback device such as BlackHole needs none.

`"joystick-adapter"` (also accepted as `"multitap"`) is the classic passive
four-player adapter (Kick Off 2, Sensible Soccer, Dyna Blaster, Gauntlet II,
Super Skidmarks and others read it): two switch joysticks wired straight to
the connector, with no active parts. Port 3's directions short the data pins
`D0`-`D3` (CIA-A port B bits 0-3, up/down/left/right) to ground and port 4's
short `D4`-`D7`; port 3's fire shorts the Centronics `SEL` line (CIA-B
`PA2`) and port 4's fire shorts `BUSY` (CIA-B `PA0`), all active low, with a
second button on either stick on the spare `POUT` line (`PA1`). The
assignment matches WinUAE's parallel joystick model. The switches only pull
down pins the guest has programmed as inputs (the games clear `DDRB`), so a
port a printer driver is driving as outputs is left alone.
`[input] port3`/`port4` (or `--port3`/`--port4`) say which sockets hold a
joystick; naming a joystick there fits the adapter by itself, and an adapter
named here fills every socket left unset. Up to four host gamepads and the
two keyboard mappings reach the sockets through the usual routing (see
[Controller ports](input.md#controller-ports)), and `--joy-after ... 3` /
`--joy-after ... 4`, `--script`, and the control protocol's `input.joy`
drive them directly.

## Choosing a storage option

| Backend | Config section | Best for |
|---|---|---|
| **Floppy drives** | `[floppy]` / `[floppy.df0]`..`df3` | ADF/ADZ/DMS/IPF/SCP disk images and [physical drives via FluxBridge](fluxbridge.md) |
| **Host folders** | `[[filesys]]` | Easiest way to share files live with the host (no disk image needed; Kickstart 1.3+) |
| **Virtual hardfile (`copperhf`)** | `[copperhf]` | Fastest hard-disk images (HDF/HDZ/CHD/VHD) with built-in autoboot ROM on any model |
| **Motherboard IDE** | `[ide]` | Authentic A600, A1200, and A4000 IDE hard disks and ATAPI CD-ROMs |
| **Zorro SCSI** | `[scsi]` | Authentic A2091, A3000 onboard, and A4091 SCSI hard disks and CD-ROMs |
| **Zorro IDE (`lide`)** | `[lide]` | Adding fast autobooting IDE/ATAPI to an A500, A2000, or big-box Amiga |
| **PCMCIA / SF2000 SD** | `[pcmcia]` / `[sf2000sd]` | A600/A1200 CF/SRAM cards and SF2000 SD card controllers |
| **Physical disks & tape** | `[[host_disk]]` / `[[tape]]` | [Real host hard disks/CF cards](host-disks.md) and file-backed SCSI tape drives |

## `[floppy]` and `[floppy.df0]` .. `[floppy.df3]`

```toml
[floppy]
drives = 2                 # DF0 and DF1 connected; 0 disconnects every drive
speed = 100                # 100/200/400/800 percent, or 0 for turbo

[floppy.df0]
path = "demo.adf"            # single image, or:
# paths = ["disk1.adf", "disk2.adf"]   # swap playlist (shortcut cycles)
write_protected = true       # default true
# enabled = true             # implied by path/paths
```

`drives` controls how many mechanisms are wired, from zero to four. DF0 is
the internal drive on models that have one; DF1-DF3 are external drives that
answer the standard Amiga external-drive ID protocol when connected. The CDTV
and CD32 profiles default to zero, matching the physical machines; every other
profile defaults to DF0 only. With `drives` unset, a configured disk image
also connects its drive, so existing configs that name `[floppy.df0]` ..
`[floppy.df3]` keep working; with `drives` set, media in a drive it leaves
disconnected is an error.

`speed` accelerates the emulated drives beyond the authentic data rate.
`100` (the default) is real speed. `200`, `400`, and `800` clock the whole
data path -- platter rotation, the MFM read shifter, sync detection,
DSKBYTR, and DMA pacing -- at that multiple, so everything software can
observe stays bit-identical to real speed, only compressed in time. `0`
selects turbo: a started disk DMA transfer completes almost instantly
(deferred by two scanlines, matching other emulators' turbo modes, so
loaders that clear stale interrupt flags right after starting a transfer
still see the completion). Drive mechanics are never accelerated: motor
spin-up, head stepping, and post-seek settle always run at real time.
Faster-than-real speeds are a compatibility trade-off, as in other
emulators: the operating system and most loaders tolerate them, but
software that times its own loading against the beam, CIA timers, or music
playback can break. The menu's *Emulation Settings -> Floppy Speed* changes
the setting live without restarting the machine. It applies to image-backed
bays only; a physical drive has its own `replay_speed`.

Supported image formats: standard ADF (901120-byte DD or 1802240-byte
HD), gzip-compressed images (ADZ), single file ZIP archives, DMS
archives, UAE extended ADF, and read-only IPF and SCP images. DMS,
gzip, ZIP, IPF, and SCP images are always write-protected. Set
`write_protected = false` on a plain or UAE extended ADF to allow
write-through updates to the image file. Right-clicking the numbered
disk button in the [status bar](ui.md#status-bar) changes protection for
the mounted image only.

A DMS archive is unpacked cylinder by cylinder into the original disk image,
so archives that repeat a cylinder (an advertising boot block ahead of
the real one) or omit the cylinders that read back blank load normally.

The emulated drives take both densities. Density follows the inserted
image, the way a high-density mechanism senses an HD disk: an HD image
(a 1,802,240-byte ADF, a high-density DMS archive, or a UAE extended
ADF whose AmigaDOS tracks hold 22 sectors) runs at HD geometry -- 22
sectors per track at half rotation speed, with the drive-ID poll
answering as a high-density drive -- and a DD image runs as it always
has. Nothing to configure: the same drive reads DD disks after an HD
one is ejected. The guest needs an HD-aware `trackdisk.device`
(Kickstart 1.x has none). IPF images of HD disks (signal type 2, the
1 us cells an HD disk shows a 300 RPM capture drive) are still
rejected.

IPF (the SPS/CAPS preservation format) is decoded by Copperline itself rather
than through the closed-source `capsimg` library, so every build reads IPF on
every platform with nothing to install. Because an IPF preserves the encoded
track -- sync marks, gaps, and sector headers, not just sector contents -- it
carries the custom trackloaders and copy protections that an ADF cannot
express. Each track is decoded to the revolution of MFM the head would pass
over and read back through the same path as a flux capture. Tracks recorded
with a variable cell *rate* keep it: the decoder models the Copylock,
Speedlock, and Brierley density profiles, so the sectors a protection times
pass the head with the same longer or shorter cells the original disk was
mastered with. A density model the decoder does not know is decoded with
uniform 2 us cells, which is logged at load time, so a protection that
measures cell timing on that track may fail. Weak ("flakey") spans are decoded
into eight deterministic revolutions with different noise in those spans;
the stable cells, index position, track length and density stay fixed. The
drive cycles through those revolutions, including across save/restore and
netplay transfer. This is a repeating approximation of weak media, not an
analogue noise or drive-PLL model.
The browser frontend shares this decoder, so it reads IPF too.

A `paths` playlist lets multi-disk software that only uses DF0: run
without a second drive. The first entry is the boot disk, and the disk-swap
shortcut (`Cmd+D` on macOS, `Alt+D` on Linux/Windows) or the status-bar
swap button cycles to the next image, wrapping around. If a bay has both
`path` and `paths`, `path` is the first entry and `paths` follows it.

When you replace a mounted floppy image, Copperline shows the new filename
immediately. The Amiga sees an empty drive for two emulated seconds before
the new disk goes in. This gives software that checks the drive periodically
time to notice the removal. Eject cancels a pending swap. Inserting a disk
into an empty drive takes effect immediately.

### A real drive on a bay

A bay can be given a physical 3.5" drive instead of an image, over a
Greaseweazle:

```toml
[floppy.df0]
bridge = "greaseweazle"      # or "off"
write_protected = true       # emulator-level protection, on top of the tab
# bridge_port = "/dev/ttyACM0"   # omit to auto-detect the interface
# bridge_cable = "a"             # a/b (IBM PC) or 0..3 (Shugart)
# bridge_density = "auto"        # auto/dd/hd
# bridge_mode = "normal"         # normal/compatible/stalling
# replay_speed = "fast"          # or "normal"; fast is the default
```

A bay takes either a bridge or an image, never both: the disk in the drive
is its media, and naming a `path` alongside is an error. `bridge = "off"`
returns the bay to images and keeps the other bridge settings for later.
`replay_speed` also accepts its older name, `bridge_speed`, and the
percentages `100` (normal) and `200` (fast).

Nothing needs installing -- the pure-Rust FluxBridge library is built into
Copperline -- but a physical drive changes how the machine runs in several
ways: writes need both the disk's tab and `write_protected = false`, the
status bar's eject and swap do nothing for that bay, and a machine with a
physical drive is paced to wall-clock time and is not reproducible.
[](fluxbridge.md) covers the whole feature: what each option does, which mode
suits which disks, and what to expect of it.

## `[ide]` -- IDE hard disks

```toml
[machine]
profile = "A600"             # IDE needs a machine with an IDE port
                             # (A600 or A1200 Gayle, or the A4000)

[ide]
master = "AmigaSYS.hdf"      # raw flat HDF, read/write
# slave = "scratch.hdz"      # gzip-compressed hardfile, writes not kept
# timing = "period"          # period drive mechanics (see Drive timing)
# spin_up = true             # also model power-on spin-up
```

Images are opened read/write. Both kinds of HDF work directly:

- a full disk image with its own Rigid Disk Block (RDSK/PART chain), and
- a bare partition hardfile (boot block starts with `DOS\x..`), which is
  wrapped in a synthesized RDB on the fly: one extra cylinder of
  16-surface x 32-sector geometry holding an RDSK and a bootable `DH0`
  PART block, with the image's own dostype. The image must be a multiple
  of 256 KiB so the partition is an exact cylinder count. Writes to the
  partition go back to the image file; writes to the synthesized RDB area
  (re-partitioning) live only for the session.

An IDE drive reports the geometry its disk was partitioned with: the heads
and sectors per track the Rigid Disk Block records for the physical drive
(for example 16 x 63 for an image prepared in another emulator or on a
real drive). Every block the partition table describes is then reachable
by cylinder/head/sector addressing, which is all a Kickstart 2.x/3.x
`scsi.device` uses. A disk with no RDSK block, or one whose recorded
geometry an ATA drive cannot present (more than 16 heads, or describing
more sectors than the image holds), gets 16 heads x 32 sectors per track.

A **gzip-compressed hardfile** attaches too -- the `.hdz` convention, or a
plainly gzipped `.hdf`. Like the floppy formats it is recognized by content
and not by name, so the extension is free. Deflate cannot be read a sector
at a time, so the image is unpacked into memory when the drive opens: the
guest sees an ordinary writable disk of either kind above, but the writes
live only in that unpacked copy -- nothing goes back to the compressed
file, and changes are lost at exit. An image that unpacks to more than
1 GiB is refused rather than held in host RAM; decompress that one to a
plain hardfile and attach it instead.

A **CHD hard-disk image** attaches too: MAME's compressed CHD container as
`chdman createhd -i disk.hdf -o disk.chd` writes it (v5, LZMA/Deflate-
compressed hunks, `GDDD` geometry metadata; `chdman` ships in MAME's tools,
`brew install rom-tools` on macOS). It is recognized by content like the
gzip form, and both kinds of hardfile convert -- an RDB image stays an RDB
image, a bare partition hardfile still gets its synthesized RDB. Sectors
are decompressed on demand, so nothing is held in memory and the image can
be as large as any HDF. The CHD itself is never written: the guest's
writes go to a copy-on-write **overlay** beside the image, `disk.chd.wov`,
created the first time the disk attaches and read back every time after,
so changes persist across sessions while the CHD stays pristine (delete
the `.wov` to return to the pristine image; `chdman extracthd` gives back
the original HDF, without the overlay's writes). A converted disk can be
slightly larger than its hardfile, since chdman pads the last cylinder of
its own geometry with zero sectors. Where the overlay cannot be created
(a read-only directory, say) the disk attaches **write-protected** with a
warning, which the guest sees as a write-protected volume: a cleanly
unmounted volume still boots, but anything that writes (icon positions,
WHDLoad saves, a volume needing validation) gets the write-protect error.
A delta CHD (one made against a parent image) is refused; flatten it with
chdman first.

A **VHD** attaches too: the Microsoft Virtual Hard Disk container WinUAE
creates hardfiles in (and Windows Disk Management, Virtual PC, VirtualBox
and `qemu-img` write). It is recognized by content, like the forms above,
and both kinds of hardfile work inside it. A **fixed** VHD is a raw image
with a 512-byte footer on the end; the footer is not part of the disk the
guest sees. A **dynamic** VHD only holds the parts of the disk that have
been written: the rest reads as zeros, and the file grows a block (2 MiB,
usually) at a time as the guest writes somewhere new. Either way the
guest's writes go back into the `.vhd`, as they do for an HDF, so the
image stays usable in WinUAE. A differencing VHD (one holding only the
changes to a parent image) is refused; merge it into its parent first.

A path may also name a **host directory**: its tree is built into an
in-memory volume at startup (volume name = directory name, files and
subdirectories included; entries whose names cannot exist on an Amiga
volume are skipped with a warning). The guest sees an ordinary bootable
disk and may write to it, but the volume lives only in memory -- nothing
is written back to the host directory, and changes are lost at exit. The
stock A1200/A600 Kickstart `scsi.device` only probes the IDE master; a
slave drive needs a guest OS or driver that supports two units (Kickstart
3.1.4, for example).

Files and subdirectories keep their host modification times, but the
volume's own dates (creation and last change) are fixed at 1 January
1978, the AmigaDOS epoch, rather than taken from the host clock when the
volume is built. On a machine with no battery clock fitted the OS sets its
system time from the boot volume's date, so booting from a directory
starts the guest clock at 1 January 1978, as a clockless Amiga does from
undated media, and a headless run boots to the same moment every time --
the same as a [`[[filesys]]` mount](#filesys-mounts). Fit a clock
(`[machine] rtc = true`) for the guest to read the host's time instead, or
seed one with `rtc_time` for a fixed date.

To override the volume name (instead of inheriting the directory name),
the boot priority, or the filesystem, give the drive as a table with
`path` plus `name`, `bootpri`, and/or `filesystem`:

```toml
[ide]
master = { path = "/host/Games", name = "Games" }
slave = { path = "wb.hdf", bootpri = 6 }
# slave = "scratch.hdf"        # the bare-string form still works
```

The name sets the volume label of a directory mount; AmigaDOS volume
names hold up to 30 characters and cannot contain `:` or `/`. It has no
effect on a raw HDF, which carries its own label inside the image.

`filesystem` (`"ffs"`, the default, or `"ofs"`) picks the filesystem a
directory mount's in-memory volume is built with; it only applies to a
directory (an HDF/gzip image already carries its own filesystem inside
it, and Copperline refuses the key on one at config-parse time). FFS is
the default because it is the more modern, more capacious choice, but
Kickstart 1.3's ROM has no FFS handler built in -- real 1.3 hardware needs
`L:FastFileSystem` loaded from disk, or an RDB `FileSystemHeader` chain,
neither of which Copperline can bundle (it is Commodore-copyrighted). OFS
(`DOS\x00`) is built into every Kickstart ROM from 1.2 onward, so a
directory mount meant to work under 1.3 with no guest-side setup should
set `filesystem = "ofs"`:

```toml
[ide]
master = { path = "/host/Games", filesystem = "ofs" }
```

`bootpri` (-128..127, default 0) is the `de_BootPri` written into the
**synthesized** RDB's partition, which is what the ROM's strap ranks boot
candidates by. Kickstart enters DF0: at priority 5, so the default 0 loses
the tie to a bootable floppy; raise it to 6 to boot the hard disk ahead of
one, or lower it to sort two hardfiles against each other. The sentinel
-128 also clears the partition's `PBFB_BOOTABLE` flag, so the volume
mounts but is never offered for boot. It has **no effect on an image that
carries its own RDB** -- those priorities live inside the image, where
HDToolBox put them -- and Copperline logs a warning if you set it on one.

The configuration screen edits `bootpri` on the *Storage* tab's **Boot
Priority** sub-page, one row per drive (see [the launcher](launcher.md)): a Priority number
and a Bootable box, where a cleared box is the -128 sentinel. A drive left at 0 with
no cascade default writes no `bootpri` key.

The drive responds to ATA IDENTIFY with the Gayle byte order real hardware
uses, so both Kickstart 3.1 variants boot from it. An HDD activity LED
appears in the status bar on IDE machines. On the `A4000` profile the same
`[ide]` section attaches drives to the motherboard IDE interface at
`$DD2020` (no Gayle involved; Kickstart's `scsi.device` drives it the same
way).

`timing` and `spin_up` give the drives the seek, rotation and transfer
times of a real drive of the period instead of completing every transfer at
once; see [Drive timing](#drive-timing).

A path ending in `.cue`, `.iso`, `.nrg`, or a `.chd` holding a CD (chdman's
`createcd`; one holding a hard disk, `createhd`, attaches as the hard disk
described above -- the CHD's own metadata decides, not its name) attaches an
**ATAPI CD-ROM drive** at that slot instead of a hard disk, through the
PACKET (0xA0) command -- the same read-only SCSI-2 command engine `[scsi]`
CD-ROM units use (see below), reached over the ATA task file instead of a
WD33C93 SCSI bus. It mounts and swaps discs, plays CD audio, and answers
`scsi.device` filesystems the same way a `[scsi]` CD-ROM unit does.

(pcmcia-config)=
## `[pcmcia]` -- the A600/A1200 credit-card slot

```toml
[machine]
profile = "A1200"            # only the Gayle machines have the slot

[pcmcia]
card = "cf"                  # "none" (default), "cf", or "sram"
path = "card.hdf"            # cf: the card's image; sram: optional backing file
# size = "2M"                # sram only: 64K..4M
# read_only = false          # sram only: the card's write-protect switch
```

The A600 and A1200 carry a PCMCIA slot wired through Gayle. Copperline
fits one of two card types:

- **`card = "cf"`** -- a CompactFlash card, which is a PCMCIA ATA device.
  `path` is any image the `[ide]` drive backend accepts (an RDB HDF, a bare
  partition hardfile, a `.hdz`, a hard-disk `.chd`, a `.vhd`, or a host
  directory). The card presents the
  CF register layout: memory-mapped at power-on, then contiguous I/O or
  PC-style primary/secondary I/O once a driver writes the card's
  Configuration Option Register -- the layouts the Aminet CF drivers
  (`compactflash.device`, `cfd.device`, and the `scsi.device` PCMCIA
  patches) use. Kickstart's `card.resource` sees the card but does not
  mount it: install one of those drivers. To put a real card from a reader
  in the slot instead, use `[[host_disk]]` with `attach = "pcmcia"` (see
  [](host-disks.md)); the slot holds one card, so the two cannot be
  combined.
- **`card = "sram"`** -- a static-RAM memory card of `size` bytes (a
  multiple of 64K up to 1M, or of 128K up to 4M, so its CIS can state the
  size). With a `path`, the file seeds the card and is written back as the
  guest changes it (about once a second, on eject, and at exit); without
  one the card starts blank and lives for the session (and inside save
  states). `read_only = true` sets the card's write-protect switch. The
  card's CIS is what Kickstart 2.05/3.x `card.resource` reads: a card
  present at boot is added to the system as credit-card RAM, and one
  inserted later can be used through `carddisk.device` (`CC0:`).

Command-line equivalents: `--pcmcia-cf PATH` and `--pcmcia-sram SIZE`.

**Interaction with Zorro II fast RAM.** The slot's common-memory window
is `$600000`-`$9FFFFF`, inside Zorro II expansion space, and `[memory]
fast` autoconfigures upward from `$200000`. With more than 4M of fast RAM
the RAM board covers the window and, as on a real A1200 with an 8M Zorro
II expansion, Gayle's PCMCIA decode gives way: the slot is disabled, reads
as empty, and Copperline warns at start-up that the configured card will
not be seen. Keep `fast = "4M"` or less to use the slot (accelerator,
motherboard, and Zorro III RAM do not overlap it). The two can never
claim the same addresses: autoconfigured RAM always answers first.

At run time the window's **PCMCIA Card** menu (offered only on a machine
with the slot) inserts a CF image or ejects the card, and the control
protocol's `pcmcia.insert` / `pcmcia.eject` do the same headlessly; both
raise Gayle's card-detect interrupt as a physical insertion does.

## `[scsi]` -- SCSI controllers

```toml
[scsi]
# controller = "a2091"       # a2091 (default), a4091, or a3000
# rom = "a2091-v7.0.rom"     # optional replacement; A2091/A4091 default to bundled open ROMs
# rom_odd = "a2091-odd.rom"  # a2091 only: split even/odd EPROM dumps
unit0 = "workbench.hdf"      # SCSI IDs 0-6
unit1 = "data.hdf"
unit2 = "game.cue"           # .cue/.iso/.nrg/.chd attaches a CD-ROM drive
# unit3..unit6 = ...
# timing = "period"          # period drive mechanics (see Drive timing)
# spin_up = true             # also model power-on spin-up
```

The `[scsi]` section attaches a SCSI host adapter with up to **seven
drives**. `timing` and `spin_up` give the hard disks on any of the three
controllers the seek, rotation and transfer times of a real drive of the
period; see [Drive timing](#drive-timing). `controller` picks which one:

- `"a2091"` (the default on machines without onboard SCSI): a Commodore
  A2091 (Commodore DMAC + WD33C93A) as a Zorro II autoconfig board. It
  works on **any machine model** (the board needs no Gayle) and has no
  dependence on the Kickstart IDE driver -- the board's own boot ROM
  carries `scsi.device` and autoboots on Kickstart 1.3 and newer. Omit
  `rom` to use Copperline's bundled clean-room open ROM, which uses PIO for
  control commands and 24-bit DMAC transfers with safe bounce buffers for
  inaccessible or unaligned memory. Bounce buffers prefer DMA-capable
  24-bit Fast RAM, including controller RAM, and fall back to Chip RAM.
  Bounced disk reads use two buffers to overlap DMA with copying; scarce
  memory automatically selects smaller or single-buffer transfers. This
  also sidesteps the stock
  A600/A1200 `scsi.device` only probing the IDE master. `[ide]` remains
  available, and both can be used at once.
- `"a4091"`: a Commodore A4091 (NCR 53C710 SCSI-2) as a Zorro III
  autoconfig board, for machines with a 32-bit CPU. `rom` is a raw A4091
  EPROM image (single ROM, so `rom_odd` does not apply); omit it to use the
  bundled open-source ROM from the [A4091 software
  project](https://github.com/A4091/a4091-software). The ROM only autoboots
  under AmigaOS -- Linux and NetBSD drive the board without it.
- `"a3000"` (the default on the `A3000` profile): the A3000's motherboard
  SCSI -- the Super DMAC at `$DD0000` driving a WD33C93. It is silicon, not
  a card, so it needs no boot ROM: Kickstart's own `scsi.device` drives it
  and autoboots from an RDB drive. It is only valid on a machine with the
  Super DMAC (the A3000).

For the A2091, omit `rom` to use the bundled `copperline-a2091.rom` (see
[Where bundled files are found](#bundled-assets)), or point it at another
16K/32K/64K A590/A2091 boot ROM image. Dumps split into even/odd EPROM
halves can be given as `rom` (even, U13) plus `rom_odd` (odd, U12). The ROM
is required on the
Zorro boards because the autoboot DiagArea and the scsi.device driver
itself live in it; the autoconfig identity comes from the board (the
A2091 is Commodore product 3, with its DiagArea vector at `$2000`). The
replacement ROM sources and EPROM-pair build outputs live in `a2091-rom/`.

Each `unitN` accepts everything `[ide]` paths do: RDB images, bare
partition hardfiles (a synthesized RDB advertises a bootable `DHn`
partition, named after the SCSI ID), gzip-compressed hardfiles (`.hdz`),
CHD hard-disk images (`.chd`, writes kept in the `.chd.wov` overlay),
fixed and dynamic VHDs (`.vhd`), and host directories built into in-memory
FFS/OFS volumes -- including the
`{ path = "...", name = "...", bootpri = N, filesystem = "..." }` table
form that overrides a directory mount's volume name, filesystem, and the
synthesized partition's boot priority. The HDD activity LED covers SCSI
traffic too.

A SCSI ID can also hold a tape drive; those are configured with
[`[[tape]]`](#tape-drives) entries rather than a `unitN` path.

A `unitN` path ending in `.cue`, `.iso`, `.nrg`, or a `.chd` holding a CD
(a hard-disk CHD attaches as a hard disk; the metadata decides) attaches a
**SCSI CD-ROM drive** at that ID instead of a hard disk: a read-only removable
SCSI-2 target (INQUIRY device type 5) serving 2048-byte blocks, with the
full READ TOC / READ CD / mode-page surface CD filesystems expect.
Cue sheets, NRG, and CHD images may mix data and audio tracks (a cue sheet's
audio tracks may be `WAVE` or `MP3` files, as described under `[cd]`
below); a bare `.iso` is a single data track. The drive answers on the host
adapter's `scsi.device` like any other unit, so mount it the way you would
on real hardware: a
`DOSDrivers` mount entry (or MountList) pointing `CDFileSystem` --
CacheCDFS, AsimCDFS, and AmiCDROM work the same way -- at the controller's
`scsi.device` and the drive's unit number.

CD audio plays: the PLAY AUDIO command group streams the disc's audio
tracks into the machine's audio output at 75 sectors per second of
emulated time (as if the drive's analogue output were cabled to the
machine), the sub-channel reports the live playback position, and the
debugger's Audio tab shows the stream on its CD-DA row with the play
state, track, and position. Discs swap at runtime like CDTV/CD32 media:
the status bar's CD load/eject buttons, the menu's **CD Drive** category (a
disc in a host drive), dropping a `.cue`/`.iso`/`.nrg`/`.chd`
on the window, the scheduled `--insert-cd-after SECS PATH` flag, or the
control protocol's `media.cd.insert` all eject the current disc, run the
tray for a second of emulated time, and mount the new one with a
medium-change unit attention for the guest's filesystem to notice.

## `[copperhf]` -- Copperline's virtual hardfile controller

```toml
[copperhf]
unit0 = "workbench.hdf"     # units 0-6
unit1 = "data.hdf"
# unit2..unit6 = ...
```

`[copperhf]` fits `copperhf.device`, Copperline's own virtual hardfile
controller: an emulator-only board with no real-hardware counterpart, the
Copperline equivalent of WinUAE's `uaehf.device`. It exists to move data at
zero emulated cost. Rather than modelling a real chip's register timing and
DMA behaviour as `[ide]`, `[scsi]`, and `[lide]` do, it has a purpose-built
register protocol, and there is no host adapter to choose.

It takes up to **seven units** (0-6), each in the same bare-path/table drive
form as `[ide]`/`[scsi]`/`[lide]`: RDB images, bare partition hardfiles (the
synthesized RDB names the bootable partition `DH0`..`DH6` after the unit
number), gzip-compressed hardfiles (`.hdz`), CHD hard-disk images (`.chd`,
writes kept in the `.chd.wov` overlay), VHDs (`.vhd`), and host directories built into
in-memory FFS/OFS volumes, including the
`{ path = "...", name = "...", bootpri = N, filesystem = "..." }` table form
described under `[ide]`. The images go through the same shared hardfile
layer as the other three controllers, so a unit here behaves like the
equivalent `[scsi]` unit in everything but the register protocol. A
write-protected image (a CHD whose overlay could not be created) reports as
such through `TD_PROTSTATUS`, and its writes fail with `TDERR_WriteProt`.

**Hard disks only**: unlike `[ide]`/`[scsi]`/`[lide]`, a `unitN` path ending
in `.cue`, `.iso`, `.nrg`, or a `.chd` holding a CD is rejected at
config-parse time rather than attaching a CD-ROM drive -- `copperhf.device`
has no ATAPI/SCSI-CDROM command set behind it. Attach CD images to `[scsi]`
or `[ide]`/`[lide]` instead. A `.chd` holding a hard disk is fine.

The guest sees `copperhf.device` with unit numbers 0-6, matching the
`unitN` keys. The board carries a boot ROM (a DiagArea plus a working
`copperhf.device` exec-device stub and partition mounter). A program that
knows the device's name can `OpenDevice("copperhf.device", unit, ...)` and
drive it directly, and at boot the mounter walks each unit's RDSK/PART
chain (synthesizing one from a bare partition hardfile, as the other
controllers do) and mounts and offers its bootable partitions like any
other controller's. See [](../internals/copperhf) for the board, the
register protocol, and the boot ROM's current behaviour in full.

## `[lide]` -- a lide.device-compatible Zorro II IDE board

```toml
[lide]
# board = "ripple"        # ripple (default), ride, or atbus2008
# rom = "lide.rom"         # omit for the bundled default; "" for hardware-only mode
# rom_bank2 = "cdfs.rom"   # omit for the bundled default (ripple/ride only)
drive0 = "workbench.hdf"   # channel 0 master
drive1 = "data.hdf"        # channel 0 slave
# drive2, drive3           # channel 1 master/slave (ripple only)
# timing = "period"        # period drive mechanics (see Drive timing)
# spin_up = true           # also model power-on spin-up
```

`[lide]` fits a Zorro II IDE board compatible with LIV2's open-source
[lide.device](https://github.com/LIV2/lide.device), giving autobooting IDE
storage under any Kickstart including 1.3. Unlike `[ide]`, which needs a
Gayle or A4000 IDE port, `[lide]` works on **any machine model**, as
`[scsi]`'s Zorro boards do. A `.cue`/`.iso`/`.nrg` (or CD-holding `.chd`)
drive entry attaches an ATAPI CD-ROM drive, as it does on `[ide]`.

`board` picks the AutoConfig identity: `"ripple"` (the default), LIV2's
open-hardware Zorro II card with two ATA channels (four drives); `"ride"`,
LIV2's expansion-port board, which shares RIPPLE's ROM image and register
layout but has one channel (two drives); or `"atbus2008"`, the AT-Bus 2008
and its clone family (Dicke Olga, the TK accelerator boards' IDE,
CDTV-RAM-IDE, Zorro-LAN-IDE), one register model covering the whole family,
one channel, no ROM banking. None of the three wire an interrupt line --
`lide.device` is a purely polling driver.

`drive0`..`drive3` take the same bare-path/table form as `[ide]`/`[scsi]`
(RDB images, bare partition hardfiles, `.hdz`, `.chd`, `.vhd`, host directories, and the
`{ path = "...", name = "...", bootpri = N, filesystem = "..." }` table), one
key per slot in (channel, master/slave) order: `drive0` and `drive1` are
channel 0's master and slave, `drive2` and `drive3` are channel 1's
(`"ripple"` only -- `"ride"` and `"atbus2008"` have one channel). Each is
independent, so any slot can be filled or left empty on its own, the same way
`[ide]`'s `master`/`slave` and `[scsi]`'s `unit0`..`unit6` are:

```toml
[lide]
board = "ripple"
rom = "lide.rom"
drive1 = "ch0-slave.hdf"   # channel 0 slave, with no master fitted
```

An older `drives = [...]` array is still read, so configs written before the
named keys existed keep working. It is positional, so it cannot leave a slot
empty ahead of a filled one (a channel 0 slave with no master, say), which
is why the named keys replaced it. A named key wins over the same slot in
the array, and saving from the launcher rewrites a config to the named
form.

A fitted board (an explicit `board`, or a drive image) with no `rom`
defaults to a Copperline-bundled ROM from
[lide.device's GitHub releases page](https://github.com/LIV2/lide.device/releases):
`"ripple"`/`"ride"` get the CIDER/RIPPLE/RIDE build (`lide.rom`),
`"atbus2008"` gets its own `lide-atbus.rom` -- the two are different linker
layouts, not interchangeable, so which board is fitted picks which bundled
file resolves. Set `rom = ""` to opt back out into **hardware-only mode**:
no DiagArea, no autoboot, but drives still work once a disk-loaded
`lide.device` finds them -- the same setup lide's own CI uses to test
in-development driver builds without flashing anything. `rom_bank2` (a
second flash bank, such as LIV2's `cdfs.rom` CD filesystem) defaults the
same way alongside a fitted `rom`, except on `"atbus2008"`, which has no ROM
banking and is never offered one; `rom_bank2 = ""` opts out on its own
without touching `rom`. Either key can instead name a release download of
your own, which always wins over the bundled default. The bundled files are
found as described under [Where bundled files are found](#bundled-assets).

`timing` and `spin_up` time the board's hard disks like real drives of the
period, as on `[ide]`; see [Drive timing](#drive-timing).

(drive-timing)=
## Drive timing -- period hard-drive mechanics

```toml
[machine]
profile = "A1200"

[ide]
timing = "period"          # "instant" (the default), "period", or a profile id
# spin_up = true           # also model the drive spinning up at power-on
master = "System.hdf"
slave = { path = "Work.hdf", timing = "seagate-st9080a" }   # this drive only
```

By default a hard drive completes every transfer within the access that
starts it, which is far faster than any real drive of the period. `timing`
gives a drive the mechanism of a real one instead, modelled from its
manufacturer's datasheet:

- the drive's command overhead;
- a seek curve through the datasheet's track-to-track, average and
  full-stroke times;
- the rotational wait for the first sector, from the platter's position at
  that moment;
- the media rate of each recording zone, with the track and cylinder skew
  that hide head switches on sequential transfers;
- the drive's buffer, read-ahead and (where the drive had it) write cache.

The guest sees what a real drive shows: on IDE, BSY while it seeks and
reads and each block of data and its interrupt when the drive has it; on
SCSI, the command still in progress until the drive has data, the data
phase at the drive's buffer and SCSI-bus pace, and status once a write is
on the media (or in a write cache); and an activity LED that stays lit
through the seek. Loading, booting and benchmarks then run
at the speed of the machine with that drive fitted.

`timing` takes:

- `"instant"`: the default, and the behaviour of every earlier version.
- `"period"`: the drive the machine shipped with on that interface
  (table below).
- A profile id from the table of built-in drives below.

Set on the section (`[ide]`, `[scsi]` on any of its three controllers,
`[lide]`), it covers every hard disk there; set in a drive's own table, it
covers just that drive. A `[[host_disk]]` on
one of the section's slots takes the section's `timing`. `--hd-timing
TIMING` sets the section `timing` from the command line.

`spin_up = true` also models the drive coming up to speed at power-on: an
IDE drive stays busy for its spin-up time (seconds), and a SCSI drive
answers NOT READY, "becoming ready", until it is up, so Kickstart's probe
waits for it just as it did on the real machine -- including Kickstart 3.0's
habit of giving up on a slow IDE drive. It is off by default because it adds
those seconds to every boot.

A timed drive also does what its power management did. On IDE, SEEK and the
power commands work (IDLE and STANDBY, immediate or with a standby timer,
and CHECK POWER MODE), so spin-down tools work: a stopped drive pays its
standby-to-ready time on the next access. An untimed drive still rejects
them, as before. On SCSI, START STOP UNIT spins a timed drive down and up.
The Seagate 2.5" drives also park their heads after 5 seconds without a
command, so the next access seeks in from the edge.

The configuration screen sets the timing of every section at once on its
*A/V & Emu -> Emulation* page (see [the launcher](launcher.md)).

Commodore never documented which drives it fitted, so `period` follows
owner reports and reviews:

| Machine / interface | `period` is | Fitted to |
|---|---|---|
| A600 (`[ide]`) | `conner-cp2024` | the 20 MB A600HD |
| A1200 (`[ide]`) | `conner-cp2064` | the A1200HD's Conner "60 meg" |
| A4000 (`[ide]`) | `seagate-st3144a` | the early A4000/040's 120 MB drive |
| A3000 (`[scsi]`, `controller = "a3000"`) | `quantum-lps-52s` | the A3000's 52 MB Quantum |
| A2091 in an A2000 or another big-box machine (`[scsi]`) | `quantum-lps-52s` | the A2000HD's 52 MB Quantum |
| A2091 on an A500, A500OCS, A500+, A1000 or CDTV (`[scsi]`) | `seagate-st125n` | the A590 side-car's 20 MB Seagate |
| A4091 (`[scsi]`, `controller = "a4091"`) | `seagate-st31200n` | a 1 GB SCSI-2 drive, the class the A4000T shipped with |
| any machine (`[lide]`) | `wd-ac2120` | a period 3.5" IDE drive |

Built-in drives (`copperline --list-drive-profiles` prints this table):

| id | Drive | rpm | Seek ms (avg) | Media rate | Buffer |
|---|---|---|---|---|---|
| `conner-cp2024` | Conner CP2024, 21 MB 2.5" ATA, 1990 | 3433 | 23 | 937 KB/s | 8 KB |
| `conner-cp2044` | Conner CP2044, 43 MB 2.5" ATA, 1990 | 3486 | 19 | 1130 KB/s | 32 KB |
| `conner-cp2064` | Conner CP2064, 64 MB 2.5" ATA, 1990 | 3486 | 19 | 1130 KB/s | 32 KB |
| `conner-cp2084` | Conner CP2084, 85 MB 2.5" ATA, 1991 | 3486 | 19 | 1130 KB/s | 32 KB |
| `seagate-st9080a` | Seagate ST9080A, 64 MB 2.5" ATA, 1992 | 3449 | 16 | 1.21-1.59 MB/s | 32 KB |
| `seagate-st9145a` | Seagate ST9145A, 128 MB 2.5" ATA, 1992 | 3449 | 16 | 1.21-1.59 MB/s | 64 KB |
| `seagate-st9235a` | Seagate ST9235A, 210 MB 2.5" ATA, 1992 | 3449 | 16 | 1.21-1.59 MB/s | 64 KB |
| `seagate-st9655ag` | Seagate ST9655AG, 524 MB 2.5" ATA, 1994 | 3980 | 16 | 2.1-2.8 MB/s | 120 KB, write cache |
| `ibm-dpra-21215` | IBM DPRA-21215, 1.2 GB 2.5" ATA, 1995 | 4900 | 12 | 3.6-5.7 MB/s | 64 KB |
| `seagate-st3144a` | Seagate ST3144A, 130 MB 3.5" ATA, 1991 | 3211 | 16 | 0.88-1.18 MB/s | 32 KB |
| `conner-cp30084` | Conner CP30084, 84 MB 3.5" ATA, 1991 | 3400 | 19 | 1131 KB/s | 64 KB |
| `conner-cp30104` | Conner CP30104, 120 MB 3.5" ATA, 1991 | 3400 | 19 | 1131 KB/s | 64 KB |
| `wd-ac2120` | WD Caviar AC2120, 120 MB 3.5" ATA, 1992 | 3605 | 15 | 1.23-1.48 MB/s | 32 KB |
| `quantum-fireball-1080at` | Quantum Fireball 1080AT, 1.08 GB 3.5" ATA, 1995 | 5400 | 12 | 4.1-8.2 MB/s | 128 KB |
| `seagate-st125n` | Seagate ST125N, 21 MB 3.5" SCSI, 1987 | 3600 | 38 | 799 KB/s | 1 KB (no read-ahead) |
| `seagate-st157n` | Seagate ST157N, 49 MB 3.5" SCSI, 1987 | 3600 | 38 | 799 KB/s | 1 KB (no read-ahead) |
| `quantum-prodrive-40s` | Quantum ProDrive 40S, 42 MB 3.5" SCSI, 1988 | 3662 | 19 | 0.87-1.09 MB/s | 64 KB |
| `quantum-prodrive-80s` | Quantum ProDrive 80S, 84 MB 3.5" SCSI, 1988 | 3662 | 19 | 0.87-1.09 MB/s | 64 KB |
| `quantum-lps-52s` | Quantum ProDrive LPS 52S, 52 MB 3.5" SCSI, 1990 | 3660 | 17 | 1.03-1.59 MB/s | 64 KB |
| `quantum-lps-105s` | Quantum ProDrive LPS 105S, 105 MB 3.5" SCSI, 1990 | 3660 | 17 | 1.03-1.59 MB/s | 64 KB |
| `seagate-st31200n` | Seagate Hawk 1LP ST31200N, 1.05 GB 3.5" SCSI, 1995 | 5411 | 9.3 | 2.9-5.0 MB/s | 240 KB (usable) |
| `quantum-fireball-1080s` | Quantum Fireball 1080S, 1.08 GB 3.5" SCSI, 1995 | 5400 | 12 | 4.1-8.2 MB/s | 128 KB |

Any profile works on any interface. A profile describes the mechanism, not
the capacity: an image smaller than the drive sits on its outer cylinders,
as a partition at the start of the real disk would, and a larger one is
spread across its full stroke with more sectors to each cylinder. Either
way it spins, seeks and transfers like the drive it names.

A drive that is not built in can be described with `[[drive_profile]]`,
from scratch or as changes to a built-in one, and named in `timing` like
any other:

```toml
[[drive_profile]]
id = "quantum-gls-170"        # what timing = "..." names
label = "Quantum GoDrive GLS 170"
rpm = 3600
heads = 4
zones = [                     # outermost first; or cylinders = N and
    { cylinders = 700, sectors_per_track = 70 },  # sectors_per_track = N
    { cylinders = 695, sectors_per_track = 50 },  # for an unzoned drive
]
seek_ms = [5, 17, 30]         # track-to-track, average, full stroke
buffer_kib = 96
# write_seek_ms, head_switch_ms (3), skew = [track, cylinder], overhead_ms (1),
# prefetch_sectors, read_ahead (true), partial_hits (true), write_cache
# (false), spin_up_s (10), standby_spin_up_s, idle_park_s, scsi_kb_per_s

[[drive_profile]]
id = "quick-conner"
base = "conner-cp2064"        # every figure from the built-in...
seek_ms = [4, 15, 30]         # ...except these
```

A table without `base` must give `rpm`, `heads` and `seek_ms`, plus its
geometry as `zones` or as `cylinders` and `sectors_per_track`. `id` cannot be
`instant`, `off`, `none` or `period`, which `timing` already uses. A profile
the model cannot use is rejected with the configuration: `rpm` must be 1 to
20000, `heads` 1 to 64, each zone's `sectors_per_track` 1 to 1024 with at
least two cylinders in all, `buffer_kib` at least 1, and the three seek times
must rise (track-to-track < average < full stroke). Millisecond figures may
not exceed 600000 and second figures 600.

`HDD-TIMING-PLAN.md` in the source tree records each profile's sources and
the figures that had to be estimated.

The model runs in emulated time, so a timed machine is as reproducible as
any other: headless runs repeat byte for byte, a save state resumes
exactly (and carries the drive model it was saved with), and netplay peers
share the host's drive models. Only spinning hard disks are timed:
`[copperhf]`, `[sf2000sd]`, `[[filesys]]` folders, a `[pcmcia]` card and
CD-ROM drives keep their own behaviour, and `timing` on a `[copperhf]` or
`[sf2000sd]` unit is an error.

## `[sf2000sd]` -- the SF2000 accelerator's Zorro II SD card controller

```toml
[sf2000sd]
card = "workbench.hdf"
# rom = "sf2000sd.rom"   # omit for hardware-only mode (no autoboot)
```

`[sf2000sd]` fits the SF2000 accelerator's built-in Zorro II SD card
controller: a 64K I/O window over an SPI-mode SD card that autoconfigures on
the chain like `[lide]`'s boards. `card` takes the same bare-path/table
drive form as `[copperhf]`'s units (RDB images, bare partition hardfiles,
`.hdz`, hard-disk `.chd`, `.vhd`, host directories, and the
`{ path = "...", name = "...", bootpri = N, filesystem = "..." }` table) --
**hard disks only**: unlike `[lide]`, a CD image path is rejected, since the
controller speaks the SD card command set, not ATAPI/SCSI-CDROM.

Unlike `[lide]`'s `rom`, there is no Copperline-bundled default: the boot
ROM is the SF2000 firmware author's own, not Copperline's to ship. `rom`
absent (or `""`) is **hardware-only mode** -- registers are live from
power-on, no autoboot, but the card still works once a disk-loaded driver
finds it. Point `rom` at a dump of your own board's flash to get autoboot.

The full SD-over-SPI command set, multi-block transfers included, is
implemented and has been checked against a real Amiga driver's source. The
launcher's Storage page has a card slot and a boot-ROM picker for the
board, like every other controller. `[[host_disk]]` passthrough of a real
host SD reader is not supported yet. See [](../internals/peripherals) for
the register protocol and its current limits.

## `[[host_disk]]` -- a real disk of the host's

Give the machine a real disk of this computer's instead of an image -- a card
in a reader, a USB drive, a drive on a SATA port. The medium is used exactly
as it is, with its own RDB, partitions, and filesystem.

```toml
[[host_disk]]
device = "sdb"                 # the name `--list-disks` prints
fingerprint = "v1-..."         # opaque identity written by the launcher
attach = "ide-master"          # ide-master (default), ide-slave, lide0-master,
                                # lide0-slave, lide1-master, lide1-slave, scsi0..scsi6,
                                # or pcmcia (a CF card in the A600/A1200 slot)
read_only = true               # the default; false explicitly allows writes
```

`device` is the host's current enumeration name -- `sdb` on Linux, `disk4` on
macOS, `PhysicalDrive1` on Windows -- and `copperline --list-disks` prints it.
Those names can change between boots. A launcher-saved `fingerprint` is
authoritative: it lets Copperline follow the same hardware to a changed name,
but only when exactly one attached disk matches; a missing or ambiguous
match is refused. Keep this opaque value as written. Older and hand-written entries
without it retain exact `device` lookup. To record one, select and mount the
disk afresh in the launcher, then save or launch; a plain open-and-save keeps
the field absent. An unambiguous fingerprint is sufficient for read-only use.
Persisted writable use additionally requires a fixed, non-removable disk with
a credible serial/WWN: removable media is considered weak even when a USB
bridge reports its own serial, and must be freshly selected for each writable
session, as must a fixed disk without a credible serial/WWN.

Absent `read_only` means read-only, including for older configurations that
previously relied on the writable default. Set it to `false` explicitly to
allow guest writes. The command-line equivalents make the access choice for
the current run: `--host-disk DEVICE [ATTACH]` is read-write, while
`--host-disk-read-only` is protected. An unresolved disk leaves that drive
slot empty and the machine starts anyway.

The disk this computer is running from is never offered and never opened,
whatever is written here, and no RDB is synthesized over a disk that has
none. Opening a real disk asks for permission the first time, and the host's
volumes on it are unmounted while the machine has it. Attach read-only the
first time: [](host-disks.md) covers the whole of it.

(tape-drives)=

## `[[tape]]` -- SCSI tape drives

```toml
[scsi]
controller = "a2091"

[[tape]]
unit = 4                  # SCSI ID 0-6 on the [scsi] controller
path = "backups"          # a directory, or a single file
# kind = "file"           # "directory" or "file"; default: what path is
# capacity = "150M"       # how much data the tape holds; default: no end
# write_protect = true    # the cartridge's write-protect tab
```

Each `[[tape]]` entry puts a **SCSI tape drive** on the `[scsi]` controller
at SCSI ID `unit`: a SCSI-2 sequential-access device (INQUIRY device type
1) with a cartridge in it. It needs a SCSI controller, so the machine must
have one: a `[[tape]]` entry by itself fits the default controller with its
bundled ROM, exactly as a `[scsi] unitN` would (an A2091 on most machines,
the motherboard controller on an A3000), and a `[scsi]` section chooses
another. A SCSI ID holds one device: a `[[tape]]` on an ID that a
`[scsi] unitN` or a `[[host_disk]]` already uses is an error. The guest
reaches the drive through the controller's `scsi.device` and the unit
number, with whatever tape software it would use on real hardware.

`path` is the cartridge, used as written (relative paths are relative to
the directory Copperline is started from), and what it is on the host
decides what kind. A path with nothing at it yet is made a directory;
`kind = "file"` asks for a blank single-file tape instead, and a `kind`
that contradicts what is at the path is an error when the machine starts:

- **A directory** is a tape with one host file per tape file, in name
  order. Put `tar` archives in it and the guest finds them as tape files 0,
  1, 2... separated by filemarks; what the guest writes appears as new
  files named `00000.tape`, `00001.tape`... When a file already in the
  directory would sort after such a name, the new files are named
  `~00001.tape`, `~00002.tape`... instead, so that they still come last. A
  directory holds up to 10000 tape files; past that the tape is full.
  Hidden files (a leading `.`) and subdirectories are not part of the tape;
  a symbolic link to a file is a tape file like any other, and the guest's
  writes go through it. The directory is read when the machine starts and
  again at every LOAD, so files added from the host show up after the guest
  unloads and reloads the tape.
- **A file** is a tape holding exactly one tape file: the host file
  itself. The file is a tape file whenever it exists, even empty, and a
  blank tape when it does not; writing creates it and a long erase from the
  beginning of the tape removes it. There is no room on it for a second
  tape file, so data written after the first filemark fails as the end of
  the tape would (VOLUME OVERFLOW, with the end-of-medium bit). Further
  filemarks are accepted, so software that closes a backup with two of them
  finishes cleanly.

`capacity` gives the tape an end: a size such as `"150M"` or `"2G"`,
counting the data in all its tape files. Near the end (the last 1/32nd of
the tape, at most 1 MiB) a write is still carried out but reports
end-of-medium, which is the early warning backup software uses to close the
tape; at the end, a write stops with VOLUME OVERFLOW and the number of
blocks it could not place. Without `capacity` the tape has no end and a
guest can write until the host disk is full.

Either way the host files hold nothing but the data: a tape file the guest
writes with `tar` is a `tar` archive on the host, and the other way round.

That also means the cartridge does not record how the data was blocked.
The drive's block length decides: with a fixed block length (512 bytes at
power-on, changed with MODE SELECT) a tape file is read as blocks of that
length, and a last block that is shorter is reported as an incorrect-length
block; in variable-block mode (block length 0) each read takes as many
bytes as it asks for, up to the end of the tape file. Every tape file ends
in a filemark, whether or not the guest wrote one after its data, and
writing anywhere on the tape discards everything from there to the end, as
on a real tape.

A save state holds the drive -- where the head is, the block length, which
cartridge -- but not the cartridge's contents, which stay in the host files
whatever state is loaded. Loading a state reads the cartridge again as it is
now; if it no longer matches what the state was saved with (a tape file
missing, added, or shorter than the head position), Copperline logs a
warning and puts the head at the nearest position the tape still has. A
state whose cartridge path this session has not opened is reported like any
other state that reaches for a new host file.

`write_protect = true` slides the cartridge's write-protect tab: writes,
filemarks and erases fail with a DATA PROTECT error and MODE SENSE reports
the tape as protected.

The drive implements TEST UNIT READY, REWIND, REQUEST SENSE, READ BLOCK
LIMITS, READ(6), WRITE(6), WRITE FILEMARKS, SPACE (blocks, filemarks and
end-of-data, in both directions), INQUIRY, MODE SENSE(6) and MODE SELECT(6)
(the block descriptor and the device configuration page), RESERVE/RELEASE,
ERASE, LOAD/UNLOAD, SEND DIAGNOSTIC and PREVENT/ALLOW MEDIUM REMOVAL.
Setmarks, partitions, READ POSITION and LOCATE are not implemented. The
transport takes no emulated time: there is no tape-motion model, so a
rewind or a space across the whole tape completes at once.

Netplay sessions have no tape drives: a cartridge is a writable host file,
which two machines cannot share.

(filesys-mounts)=

## `[[filesys]]` -- host directories as live volumes

```toml
[[filesys]]
path = "/data/amiga/Workbench"
volume = "Workbench"   # optional, defaults to the directory name
bootpri = 6            # optional boot priority; default -128 = never boot

[[filesys]]
path = "/data/amiga/downloads"
readonly = true        # optional, export the directory write-protected
```

Each `[[filesys]]` entry exports a host directory to the guest as an
AmigaDOS volume on its own `HOSTFS<n>:` device, served live by the
emulator: no disk image is built, and guest reads always see the current
host contents. This differs from giving `[ide]`/`[scsi]` a directory
path, which snapshots the tree into an in-memory FFS or OFS volume at
startup (see `filesystem` above). Up to 8 mounts are allowed; the
launcher's Host Folder page edits the first four.

The volumes are read-write by default: the guest creates, writes, renames,
and deletes the host's files directly, and changes land in the directory
as you would expect. Set `readonly = true` to export a directory
write-protected instead -- the guest sees a read-only disk and every write
fails with the same "disk is write-protected" error a physical
write-protected disk gives, which is worth setting on anything you would
rather the Amiga could not damage. The launcher's Host Folder sub-page (under
the Storage tab) offers the same choice as its **Access** row.

Amiga file attributes a host filesystem cannot hold -- protection bits
such as script/pure/archive, file comments, and exact datestamps -- are
kept in UAE-style `.uaem` sidecar files, read when present and written
back when the guest changes them; the sidecars stay hidden from guest
listings, and the delete-protection bit is honoured. Host filenames are
mapped between UTF-8 and the guest's Latin-1 (names with no Latin-1
spelling are hidden, since the guest could neither display nor reopen
them). Host symlinks inside the mount are followed, wherever they point:
the guest has no way to create one, so a symlink is treated as the host
user deliberately grafting a directory into the mount, the same trust
model as the UAE family.

A name the guest creates has to be one ordinary file name to the host as
well. Names containing `:`, `/`, `\` or a NUL, the names `.` and `..`, and
names ending in `.uaem` are refused, so a created file, directory or rename
target always lands inside the mount. On a Windows host the DOS device
names (`CON`, `PRN`, `AUX`, `NUL`, `COM0`-`COM9`, `LPT0`-`LPT9`, with or
without an extension) and names ending in a dot or a space are refused too,
because Windows would open a device or a differently named file instead.

A file named `copperline.toml` (in any letter case, in any directory of the
mount) is read-only to the guest: it cannot be created, written, truncated or
renamed onto. A Copperline run started from a directory that holds one loads
it as its configuration without being asked, so a guest that could write one
would choose the host directories and devices of that later machine.

A mount keeps at most 96 files open at once; a further `Open()` fails with
"not enough memory" until one is closed. The volume's root directory cannot
be deleted, and a `Read()` or `Write()` with a negative length fails.

`volume` sets the AmigaDOS volume name (up to 30 characters, no `:` or
`/`). `bootpri` enters the volume in the boot-device vote (-128..127;
the default -128 means mounted but never booted from): hard-disk boot
partitions typically sit at priority 0 and DF0: at 5, so a bootable
Workbench directory with `bootpri = 6` boots ahead of both.

To the guest each volume is an FFS hard disk (disk type `DOS\1`, as the
UAE family reports its directory volumes), with the host disk's size and
free space. Some software checks the type before it will use a volume:
the Video Toaster's file browser (its load and save requesters) lists
only volumes of a DOS type it knows, and C:Info calls any other an
unreadable disk.

Kickstart 1.3 and newer get the full feature set, booting included: a
`bootpri` above the competition boots the machine from the host
directory as `SYS:` under 1.3 exactly as under 3.1 (the service speaks
both the V36 boot-node protocol and V34's own autoboot and handler
startup conventions). Kickstart 1.2 and older lack the expansion-ROM
hook entirely and never see the mounts.

File and directory dates are the host files' own timestamps, but the
volume itself has no creation date on the host, so every mount reports a
fixed one: 1 January 1978, the AmigaDOS epoch. That matters on a machine
with no battery clock fitted (the A500 and A1200 profiles, among others),
whose OS sets its system time from the boot volume's date: booting from a
host directory starts the guest clock at 1 January 1978, as a clockless
Amiga does from undated media, and a headless run boots to the same
moment every time. Fit a clock (`[machine] rtc = true`) for the guest to
read the host's time instead, or seed one with `rtc_time` for a fixed
date.

(clipboard)=

## `[clipboard]` -- host clipboard sharing

```toml
[clipboard]
share = true    # default: false -- sharing is opt-in
```

Text copied in the guest -- anything an application posts to
`clipboard.device` unit 0 as an IFF `FTXT` clip -- lands on the host
clipboard, and text on the host clipboard is available to paste in the
guest, the way WinUAE shares its clipboard. The guest side is a small
resident bridge in the Copperline services board's ROM (the same board
that serves `[[filesys]]` mounts), so it needs no guest configuration and
no software installed: under Kickstart 2.0 and later it hooks
`clipboard.device` for change notifications; under Kickstart 1.3, whose
`clipboard.device` has no hooks, it re-reads the clip every two seconds and
pushes it only when its ID is new. The device is disk-based on 1.3 and 3.1
(`DEVS:clipboard.device`), so the bridge waits for the boot volume to
provide it, backing off and giving up
quietly on a system without one -- a game booting from its own bootblock
never sees any of this. The bridge's DOS device, `HOSTCLIP:`, is not a
filesystem and refuses everything but its own startup.

Host text reaches the guest as Latin-1 with LF line ends (characters the
Amiga cannot show become `?`, CRLF folds to LF); guest text reaches the
host as UTF-8 with the platform's line ends. Only text is shared; a
picture on either clipboard is left alone. The host clipboard is read a
few times a second while the emulator window has the focus, and only
when its text changed. Up to 1 MiB of text crosses in either direction.
A host with no clipboard to read -- a Wayland compositor that offers no
data-control protocol, with no X11 display behind it -- is reported once
in the log and then left alone rather than reopened on every poll; the
guest side of the bridge still runs, so `clipboard.get`/`clipboard.set`
over the control protocol keep working.

`share` is **off by default**, windowed and headless alike, and the bridge
is fitted only where it is asked for: `share = true` or `--clipboard`. The
bridge is a unit of the Copperline services board, so sharing puts an
autoconfig board on the Zorro chain that the machine you configured does
not otherwise have. Kickstart binds the board at boot, and every Exec
allocation after it lands somewhere else. That is a different machine, and
some software can tell: a program that points `COP1LC` at a buffer before
it has written the list there has the Copper read whatever the buffer
holds, and where the buffer sits decides what that is. Lotus Esprit Turbo
Challenge hangs on one layout where the data decodes as a `MOVE` to
`INTENA` that clears the master interrupt enable. A host convenience should
not change the guest's memory map unless asked to.

Headless, `share = true` is still safe for determinism: the bridge is then
reachable only through the control protocol's `clipboard.get`/`clipboard.set`
(see [Control](../debugger/control.md)), never through the host clipboard
itself, since the host clipboard is live host state a replay cannot
reproduce (see [Determinism and the host boundary](../internals/architecture.md#determinism-and-the-host-boundary)).
That is also how a recording made in a windowed session with sharing on
replays headless on the same machine: pass `--clipboard`. Netplay peers
never share, on either side of the session and even with an explicit
`--clipboard`: every peer must build the same machine, and the bridge is
part of the services board's layout, so a session where one side fitted it
could not agree on a machine at all. *Input Settings -> Share Clipboard*
toggles the host side at runtime; it is greyed out when the machine was
started without the bridge, which is part of the board's boot and cannot be
added later.

## `[whdload]` -- direct WHDLoad boot

```toml
[whdload]
game = "Turrican.lha"       # .lha, .zip, or a folder with a .slave
# library = "..."           # unpacked games and saves; default:
#                           # <host data dir>/whdload/save
# kickstarts = "..."        # directory scanned for Kickstart images; default:
#                           # rom's dir, then <save-data>/Kickstarts, then beside support archives
# args = "ButtonWait"       # extra WHDLoad command-line options
# machine_type = "auto"     # or "copperline" to boot on this machine
# whd_package = "..."       # your own WHDLoad_usr.lha
# skick_package = "..."     # your own skick*.lha

# Launcher only.
# enabled = true            # false removes the WHDLoad page entirely
# games = "..."             # the folder the Library page lists
# library_db = "..."        # default: <host data dir>/whdload/support/launcher.db
# library_cache = "..."     # default: <host data dir>/whdload/support/cache
```

`[whdload]` boots straight into a WHDLoad-installed game. The package is
unpacked into the game library (once -- saves the game writes persist
there), a minimal boot volume is synthesized around the real WHDLoad
program, raw Kickstart images from `kickstarts` are identified by content
and staged into `Devs:Kickstarts/`, and the machine is derived from the
slave header (an A1200 with 8 MiB fast RAM) unless `[machine]`, `rom`, or
`[memory]` say otherwise; `machine_type = "copperline"` boots on the
machine the rest of the configuration describes instead. `--whdload GAME`
is the command-line equivalent and overrides `game`. [](whdload.md) covers
the whole feature, including what the support archives are and how
Kickstart identification works.

The developer-oriented counterpart is `--run PROG`: it stages the same kind
of boot volume around an ordinary Amiga executable and warp-boots into
it. It is command-line only by design (no config section) and is covered in
[](run.md).

(cd-config)=
## `[cd]` -- CDTV and CD32

```toml
[machine]
profile = "CD32"

[cd]
image = "disc.cue"        # cue sheet, bare .iso, Nero .nrg, or CHD .chd
insert_delay = 0.0        # emulated seconds after power-on to insert
# nvram = "cd32-nvram.bin" # CD32 save-game EEPROM backing file
                          # (on a CDTV: the bookmark RAM, "cdtv-bookmark.bin")
```

`image` takes a cue sheet, a bare `.iso` (single data track), a Nero
`.nrg`, or a `.chd` -- MAME's compressed CHD CD format (v5, as chdman's
`createcd` writes: LZMA/Deflate/FLAC-compressed hunks with data and audio
tracks). It also takes one of the host's CD or DVD drives, named as the host
names it (`D:`, `/dev/sr0`, `/dev/disk4`), to play the real disc in it; see
[Host CD and DVD drives](host-cd.md). The same goes for a CD slot on
`[scsi]`, `[ide]` or `[lide]`, and for `--insert-cd-after`.
The disc mounts on the machine's CD controller: Akiko on CD32, the DMAC on
CDTV.

NRG supports both the older `NERO`/32-bit and newer `NER5`/64-bit footer
formats, with DAO (`CUES`/`DAOI`, `CUEX`/`DAOX`) or TAO (`ETNF`/`ETN2`)
track layouts. MODE1/2048, MODE1/2352, MODE2/2336, MODE2/2352, and CD-DA
tracks are supported; multi-session discs and images with stored subchannel
bytes are rejected explicitly.

Subcode: every image delivers its Q-channel position to the machine. The
R-W channels, which carry CD+G graphics, exist only in images that stored
them, and Copperline reads three forms: a CloneCD-style `.sub` file with the
same name as the image file (`game.bin` + `game.sub`, or `game.img` +
`game.sub` next to the cue sheet that names it; 96 bytes per sector), a cue
sheet track of type `CDG` (2448-byte sectors: the audio followed by its
subcode), and a CHD created with raw subcode (`SUBTYPE:RW_RAW` in its track
metadata). The
`.sub` file must match a single-file image sector for sector; one that does
not is reported in the log and ignored, and a save state made with a `.sub`
file still loads after the file has gone, with the regenerated subcode. None
of the three forms has been checked against a real CD+G disc yet. Both the CD32 and the CDTV receive
the data while the disc plays.

CDXL video discs need no special setting: mount the image on a `CD32`
profile and launch it as on the console. For a bare ISO, Copperline promotes
each cooked 2048-byte sector to a complete raw Mode 1 frame (including EDC
and P/Q parity) when an Akiko client requests raw sectors. CD32 discs that
use a CDTV trademark boot record for backward-compatible startup are accepted
by the same path.

CD32 FMV-enhanced titles use the same Akiko media path once the module is
fitted: top-level `fmv = true` fits the bundled open module, and naming
`fmv_rom` fits another image. Under CD32 Kickstart, raw Video CD movie discs
auto-launch the open cartridge's track player; use Up/Down, Red, and Blue
to select, play, and stop. The bundled AROS ROM deliberately skips the
cartridge diagnostic and so does not install that player.

A cue sheet's `FILE` lines may be `BINARY` (raw sector images, single- or
multi-file) or, for audio tracks, `WAVE` and `MP3` -- the packaged form a
disc's audio tracks often come in, one file per track:

```text
FILE "game.bin" BINARY
  TRACK 01 MODE1/2352
    INDEX 01 00:00:00
FILE "game (Track 02).mp3" MP3
  TRACK 02 AUDIO
    PREGAP 00:02:00
    INDEX 01 00:00:00
FILE "game (Track 03).wav" WAVE
  TRACK 03 AUDIO
    PREGAP 00:02:00
    INDEX 01 00:00:00
```

Audio files are decoded to CD-DA as the drive reads them, not up front,
so a disc with an hour of MP3 audio loads as fast as a BIN/CUE and never
holds its decoded audio in memory. Any WAV PCM layout is accepted
(8/16/24/32-bit or float, mono or stereo, any rate); MP3 covers
MPEG-1/2/2.5 Layer III at the standard bitrates, constant or variable
(free-format streams are not read), with ID3 tags skipped and a LAME tag's
encoder delay trimmed so the track is sample-exact against the WAV it was
encoded from. Sources not at 44.1 kHz are resampled. `PREGAP`/`POSTGAP`
lines add the gap sectors such files cannot hold (they read as silence, and
the TOC points past them), as does an `INDEX 00` inside a file. Data tracks
must be in `BINARY` files; `MOTOROLA` and `AIFF` files are not supported.
MP3 decoding is the default-on `cd-mp3` Cargo feature; a build without it
loads WAVE tracks and rejects MP3 ones with a message saying so.

`insert_delay` inserts the disc that many emulated seconds after power-on,
with the proper media-change notification; some CDTV discs only boot when
inserted after the boot screen appears. CD32 NVRAM persists to
`cd32-nvram.bin` in the `[paths]` nvram folder unless overridden with
`[cd] nvram`; a `cd32-nvram.bin` already in the working directory from an
earlier Copperline keeps being used from there.

On a CDTV the same key names the backing file of the battery-backed
bookmark RAM, the 16 KiB of memory at `$DC8000` where `bookmark.device`
keeps title saves, high scores and the player's preferences. It defaults to
`cdtv-bookmark.bin` in the `[paths]` nvram folder (a `cdtv-bookmark.bin` in
the working directory is used from there instead), and `nvram = ""` keeps
the bookmark RAM session-only, as on a player with a flat battery. A run
started with `--factory` has no default file either, so it neither picks up
an earlier session's saves nor leaves any; a file named with `[cd] nvram`
is used whatever the flags. The file is a raw image of the memory. A
shorter file fills the start of the RAM; a file longer than 16 KiB is not
a bookmark image, so Copperline reports it, leaves it untouched and keeps
the RAM session-only for that run. A change reaches the file a quarter of
an emulated second after the guest makes it, on a reset, and when Copperline
closes; each save writes a new file beside the old one and renames it into
place, so an interrupted save leaves the previous one intact. Loading a save state restores the bookmark RAM the state holds and
writes that to the session's file, so the file always matches the machine;
keep a copy of the file if a state from before a save is about to be loaded
over it. Netplay sessions never use a backing file.

## `[[zorro]]` -- expansion boards

```toml
[[zorro]]
metadata = "boards/megaram.toml"

[[zorro]]
metadata = "boards/myboard.toml"
# config = { mode = "fast" }  # WASM plugin boards: setting overrides
```

Each entry adds a Zorro board described by a TOML metadata file, configured
in file order after the built-in `[memory]` fast/z3 boards. For a WASM
plugin board, the optional `config` table overrides individual settings
that the plugin's manifest declares (layered over the manifest's `[config]`
defaults; the launcher's Zorro tab edits the same values). See
[](../zorro) for the metadata format, the plugin ABI, and how autoconfig
assigns addresses.

## `[a2065]` and `[hostsocket]` -- networking

```toml
[hostsocket]
net = "nat"   # "nat", "host", "bridge", "loopback", or "none"

# Or, for a real guest TCP/IP stack (AmiTCP / Miami / Roadshow):
[a2065]
net = "nat"   # "nat", "bridge", "loopback", or "none"
# interface = "en0"  # required for "bridge"
```

See [Networking](networking.md) for choosing between HostSocket, A2065, and
Hayes modem, backend options (`nat`, `host`, `bridge`, `loopback`), DNS
resolution, and Windows/macOS/Linux bridge setup (`--install-net-helper`).

## `[rtg]`, `[toccata]`, `[mhi]`, `[zz9k]`, and `[cartridge]` -- expansion cards

```toml
[rtg]
card = "picasso2"    # "picasso2", "picasso2plus", "graffityz2", "graffityz3", "z3660", "none"
vram = "2M"          # "1M" or "2M" (Picasso II / Graffity)

[toccata]
enabled = true       # MacroSystem Toccata 16-bit sound board (AHI)

[mhi]
enabled = true       # Virtual MPEG audio decoder board (AmigaAMP)

[zz9k]
enabled = true       # ZZ9000 SDK crypto accelerator

[cartridge]
model = "hrtmon"     # "none" (default), "hrtmon", or "demon2"
# rom = "/roms/ar5-demon2.rom"
```

Note that `A3000` and `A4000` profiles fit `[rtg] card = "z3660"` by default.
See [Expansion cards](expansion.md) for Picasso96/AHI/MHI guest setup, ZZ9000
options, and HRTMon / DeMoN II freezer usage.

## `[debug]` -- diagnostics

```toml
[debug]
log_unmapped = "DD0000-DEFFFF"
validate_chipset = true
detect_smc = true
```

`log_unmapped` logs every CPU read and write inside the given range that no
device decodes. Reads report the floating bus value they returned, writes
report the value that went nowhere. The value is a hex `START-END` range whose
end is included (a leading `0x` is allowed), or `all` for the whole address
space.

This is how you find the registers a guest expects and Copperline does not
implement yet. A missing register is usually invisible: a read floats, a write
is dropped, and the guest misbehaves or hangs with no diagnostic. Pointing
this at the window a driver probes shows the access pattern directly -- an IDE
presence probe, say, appears as a write of `$A0` to the device/head register
followed by a long run of status reads that never come back ready.

A booting Kickstart probes enough empty address space that `all` produces on
the order of a million lines per boot, so prefer a range once you know roughly
where to look.

`validate_chipset` arms the custom-register access validator: a running
report of software using the chipset in ways the hardware quietly ignores.
It flags writes to registers the fitted Agnus/Denise does not have, bits a
register does not define, writes to read-only registers and reads of
write-only ones, byte or odd-address access to word registers, access
through an address mirror, and DMA pointers aimed past the chip RAM Agnus
can address. It also covers the engines behind those registers, where
misuse hangs rather than glitches: a blit started while the previous one
is still running (there is no register-file interlock, so the running
blit is drained and the replacement starts from whatever pointer state it
left) or with its DMA switched off (BBUSY is set and the blit stays
pending until BLTEN and DMAEN are enabled), disk DMA armed against a
drive that could not serve it at that moment -- no media, or the motor
still off, the class behind the classic loader dead-spins -- and a
keyboard handshake pulse too narrow to count as one while the MCU was
waiting for it, which costs a key and stalls input until the keyboard
resynchronizes after 143 ms. Each finding names the PC (or Copper
address) that made the access and the beam position, is deduplicated by
(kind, register, writer) with a repeat count, and is logged the first time
it is seen. It also arms
a per-register last-writer table, which answers "what set BPLCON3, and
from where?" without a bisect. Read both over the control protocol with
`chipset.report` and `custom.writer` (see
[the control protocol](../debugger/control.md)), which can also arm and
disarm the validator live. Off by default; an unarmed machine pays nothing
for it.

`detect_smc` reports writes that land on memory the CPU has already
executed. Self-modification is legitimate on a 68000 -- decrunchers,
trackers and Copper-list patchers all do it -- but it is also where a
prefetch-related bug hides, since the CPU has already fetched the word
ahead of the one it is executing, and neither a patch applied too late
nor one applied to the wrong address leaves a trace at the moment it
happens. Each report names the written address, the instruction that
wrote it, and the distance between them, calling out a patch close enough
to sit inside the prefetch. An address counts as code once an instruction
there has retired, so an instruction patching its own extension words on
its only execution is not reported; every repeating pattern is caught on
the pass after the first. Read it with `smc.report` over the control
protocol, which can also arm and disarm the detector live. Off by
default; it costs a 1 MiB execution map while armed.

## Rollback netplay

Rollback netplay has no configuration keys; it is set up per run.
`--netplay-host PATH` and `--netplay-join CODE` start an Internet session,
and `--netplay-bind`, `--netplay-peer`, `--netplay-player`, and
`--netplay-session` start a direct one. `--netplay-players` gives the host
three or four controller ports, the last two through the
[four-player adapter](#parallel-port), and `--netplay-delay` and
`--netplay-rollback` set the input delay and prediction limit. The
configuration screen also has a **Netplay** page; its connection details are
kept for the app session and are not written to machine configuration files.
See [Rollback netplay](netplay.md) for commands, controls, spectators, and
supported machine configurations.
