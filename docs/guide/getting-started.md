# Getting started

Copperline runs as a native desktop application on macOS, Linux, and Windows,
or directly in your browser at [copperline.dev/try](https://copperline.dev/try/).
It ships with an open-source [AROS Kickstart replacement](https://github.com/CopperlineHQ/AROS_ROM),
so it boots out of the box with no extra files required.

## System requirements

- **Operating systems:** macOS 14.2 (Sonoma) or newer, Linux (with a Vulkan
  driver; see [](#vulkan-is-required-on-linux)), or Windows (x64 or ARM64).
- **Graphics backend:** Metal on macOS, Direct3D 12 or Vulkan on Windows, and
  Vulkan on Linux.
- **Boot ROM:** Boots the bundled AROS ROM by default. Also supports official
  Kickstart ROMs (1.x through 3.2, plus CDTV and CD32 extended ROMs) and
  [DiagROM](https://www.diagrom.com/) as 512 KiB or 256 KiB single-file images
  (see [ROM formats](configuration.md#top-level)).
- **Source builds only:** Rust 1.95+ (stable); Linux needs ALSA/udev headers
  (`alsa-lib-devel systemd-devel gcc` on Fedora, or `libasound2-dev
  libudev-dev pkg-config gcc` on Debian/Ubuntu); Windows ARM64 needs LLVM
  `clang` on `PATH` for Internet netplay's crypto backend.

## Installing Copperline

### macOS (Homebrew or DMG)

Install via Homebrew (the repository doubles as a tap):

```sh
brew tap copperlinehq/copperline https://github.com/CopperlineHQ/Copperline
brew trust copperlinehq/copperline
brew install copperline
```

Homebrew 7 and later require `brew trust` before loading third-party taps; on
older Homebrew releases, omit that line. To build the latest development commit
instead, run `brew install --HEAD copperline`.

Pre-built disk images (`Copperline-X.Y.Z-macos-universal.dmg`) are also on the
[releases page](https://github.com/CopperlineHQ/Copperline/releases). Mount the
DMG and copy `Copperline.app` to `/Applications`. If macOS quarantine blocks
first launch, right-click the app and choose **Open**, or run:

```sh
xattr -dr com.apple.quarantine /Applications/Copperline.app
```

### Linux (AppImage)

Download the AppImage from the
[releases page](https://github.com/CopperlineHQ/Copperline/releases):

```sh
chmod +x Copperline-*.AppImage
./Copperline-*.AppImage
```

(vulkan-is-required-on-linux)=
#### Vulkan is required on Linux

On Linux, window presentation uses Vulkan via `wgpu`. Modern GPUs provide
hardware Vulkan through Mesa; in virtual machines or older hardware, install
the Mesa software Vulkan driver (lavapipe):

- **Arch Linux:** `sudo pacman -S vulkan-swrast`
- **Debian / Ubuntu:** `sudo apt install mesa-vulkan-drivers`
- **Fedora:** `sudo dnf install mesa-vulkan-drivers`

### Windows

Download `Copperline-X.Y.Z-win-x64-setup.exe` or
`Copperline-X.Y.Z-win-arm64-setup.exe` from the
[releases page](https://github.com/CopperlineHQ/Copperline/releases):

- **Install for me only** (recommended, no admin rights): installs into
  `%LOCALAPPDATA%\Programs\Copperline`.
- **Install for all users** (admin rights): installs into
  `C:\Program Files\Copperline`.

Pass `/CURRENTUSER` or `/ALLUSERS` for unattended installs. Upgrading runs a
newer installer in place; uninstalling via **Settings -> Apps** preserves your
settings, saves, and media under `%USERPROFILE%\Documents\Copperline` (see
[Where files go](ui.md#where-files-go)).

For Windows code signing and SmartScreen details, see the
[code signing policy](https://copperline.dev/code-signing/) (if SmartScreen
prompts on a new release, choose **More info**, then **Run anyway**).

Portable ZIPs (`Copperline-X.Y.Z-win-x64.zip` / `win-arm64.zip`) are also
available: extract the whole archive and run `copperline.exe`, keeping the
bundled ROMs and assets alongside it. Neither package needs the Visual C++
Redistributable.

**Console behaviour:** `copperline.exe` behaves as a normal CLI tool when
started from PowerShell or Command Prompt (waiting for exit and printing
`--help`/logs there). Started from Explorer or the Start menu, it closes the
transient console window and leaves only the emulator window.

## First boot and 60-second quick start

Launch Copperline from your desktop icon or terminal:

```sh
copperline
```

*(If you built from source instead of installing a package, run
`./target/release/copperline`.)*

With no arguments and no `copperline.toml` beside the executable or in the
current directory, Copperline opens the
[machine configuration screen](launcher.md) pre-set to a standard expanded
Amiga 500 (Rev 6A: 1 MiB total RAM—512 KiB chip + 512 KiB slow—with ECS 8372A
Agnus, OCS 8362 Denise, and the bundled AROS boot ROM).

**Fastest ways to boot a game or Workbench:**

1. **Drag and drop:** Click **Run** (or boot into Kickstart/AROS), then drop
   an `.adf`, `.ipf`, `.dms`, `.zip`, or WHDLoad `.lha` file onto the window
   and choose **Insert and reset**.
2. **From the command line:**

   ```sh
   copperline game.adf                                     # A500 + AROS + DF0
   copperline disk1.adf disk2.adf                          # DF0 swap playlist
   copperline --model A1200 --fast 8M KICK31.ROM game.adf  # A1200 + Kickstart 3.1
   copperline game.lha                                     # Direct WHDLoad boot
   ```

3. **Essential first-minute controls:**
   - **Keyboard joystick:** Copperline starts in `gamepad` mode so typing
     works normally. Press `Cmd+J` (macOS) /
     `Alt+J` (Linux/Windows) to switch to **keyboard**
     joystick mode (arrows + Ctrl/Alt for fire).
   - **Mouse capture:** Click the display or press `Cmd+G`
     / `Alt+G` to grab and release the mouse pointer.
   - **Menu:** Click the menu button on the status bar or press
     `F12` (or **Select/Back** on a gamepad).
   - **Quit:** `Cmd+Q` / `Alt+Q`.

With no bootable media inserted, the bundled AROS ROM displays a
high-resolution dusk/night city skyline behind a floppy disk and CD taking
turns sliding into a drive beneath the Copperline logo (with the ROM version
printed underneath). With an official Kickstart 1.3 ROM, you see the classic
Workbench hand screen:

```{figure} ../images/kick13-insert-disk.png
:alt: Kickstart 1.3 insert-disk screen
:width: 75%

Kickstart 1.3 waiting for a boot floppy.
```

Clicking **Save default** in the launcher writes `default.toml` to your
configurations folder so future runs start with those settings (and **Run on
startup** / `[emulation] auto_launch` boots straight into it). Putting a
`copperline.toml` beside the Copperline executable (or beside `Copperline.app`
on macOS) also boots straight into that machine from any working directory.
Pass `--factory` to ignore saved defaults and any config beside the executable
for one run.

(opening-files)=
## Opening files and desktop integration

Copperline classifies positional file arguments the same way as window drops:

| File type | Startup action |
|---|---|
| ADF, ADZ, DMS, IPF, SCP, `.gz`, floppy ZIP | First image in DF0; further images form its swap playlist |
| `.lha`, `.lzh`, ZIP containing a WHDLoad slave, `.slave`/`.slav`, extracted game folder | Direct [WHDLoad](whdload.md) boot |
| `.cue`, `.iso`, `.nrg`, CD CHD | Disc in the selected CD32/CDTV machine's built-in drive |
| `.toml` | Configuration file (equivalent to `--config FILE`) |
| `.rom` or unrecognized filename | ROM override (`.bin` and extensionless ROM paths supported) |

- One ROM and one `.toml` may accompany floppy or CD media; CLI machine flags
  override the configuration regardless of argument order.
- A missing DF0 or native CD drive is reported as an error (CD32/CDTV need
  `--floppy-drives 1` for floppies). Hard-disk images and SCSI/ATAPI CD drives
  are attached via a configuration file or the launcher.
- Multiple configs, ROMs, WHDLoad games, or CDs are errors. Positional disks
  cannot combine with `--run`, WHDLoad, `--load-state`, or `--load-uss`. Use
  `--` before filenames starting with `--`.

**Desktop "Open with" registration:**

- **Windows:** The installer registers **Open with** entries automatically
  (preserving your defaults for generic archives/ISOs); portable ZIPs do not
  modify file associations.
- **macOS:** `Copperline.app` advertises supported Amiga formats in Finder;
  opening another file starts a separate session.
- **Linux AppImage:** Run `copperline-desktop-setup` from the companion tools
  archive (requires Python 3, `shared-mime-info`, `desktop-file-utils`, and
  `xdg-utils`):

  ```sh
  ./copperline-desktop-setup install /absolute/path/to/Copperline.AppImage
  ./copperline-desktop-setup uninstall
  ```

  The helper skips ZIP and TOML registration so the desktop won't pick
  Copperline as the default for unrelated files. You can still open supported
  ZIP archives and TOML configurations from the launcher or command line.

  Re-run `install` after updating, moving or renaming the AppImage to refresh
  the desktop entries. On Wayland, name any custom desktop entry
  `dev.copperline.Copperline.desktop` so all Copperline windows share the
  taskbar icon.

(command-line-tools)=
## Companion command-line tools

Every release package ships two companion utilities alongside `copperline`:
`copperline-ctl` (the [control protocol](../debugger/control.md) client, plus
`--mcp` and `--dap` servers) and `copperline-import-uae` (the
[UAE configuration converter](import-uae.md)):

| Package | Where the tools live |
|---|---|
| Homebrew | On `PATH`, beside `copperline` |
| macOS DMG | `Copperline.app/Contents/MacOS/` (add to `PATH` or configure in VS Code) |
| Windows installer / ZIP | Beside `copperline.exe` (`%LOCALAPPDATA%\Programs\Copperline`, `C:\Program Files\Copperline`, or the extracted ZIP folder) |
| Linux AppImage | Separate `Copperline-X.Y.Z-<arch>-tools.tar.gz` release asset (set `COPPERLINE_BIN` to the AppImage path) |

Source builds also produce `flyerclip` and `flyer-convert`
([Video Toaster & Flyer](toaster.md)) and `copperline-net-helper`
([Bridged networking on Linux](networking.md#bridge-setup-by-operating-system)).

## Starter configuration and troubleshooting

To configure machines via TOML instead of the launcher, see the starter
recipes in [Configuration](configuration.md#quick-start-recipes) (or copy
`copperline.example.toml` from a source checkout / GitHub).

For common first-hour snags, config errors, save-state compatibility, and
known hardware limits, see [Troubleshooting and known limits](troubleshooting.md).

## Logging and crash reports

Logs write to stderr at `info` level; set `RUST_LOG=debug` or `RUST_LOG=trace`
for more detail. If Copperline panics, it writes the panic message and
backtrace to `copperline-crash.txt` (beside the executable if writable, else
the current working directory, else the system temp directory) and prints the
chosen path to stderr. Please attach that file to bug reports.

## Building from source

```sh
cargo build --release
```

```{warning}
Always use the binary in `target/release/` for emulation. `--release` is a
Cargo flag, not a Copperline flag—unoptimized debug builds are far too slow
for real-time emulation.
```

(profile-guided-builds)=
### Profile-guided builds (PGO)

Official Linux, macOS, and Windows releases are built with profile-guided
optimization, cutting host CPU cost by ~20–25% with zero change to emulated
behaviour (see [PGO benchmarks](../internals/jit-performance.md#profile-guided-release-builds)):

```sh
rustup component add llvm-tools
tools/pgo-build.sh
```

Output lands in `target/<host-triple>/release/`. Expect ~3× the build time of
a plain release build and ~15 GB peak link RAM (`PGO_LINK_JOBS=1` lowers peak
memory to ~8 GB).

(cargo-features)=
### Cargo features

A default build enables every feature below except the last three. To trim
optional subsystems, build with `--no-default-features --features "..."`
listing the features you want to keep.

| Feature | Default | What it adds |
|---|---|---|
| `frontend` | yes | Desktop window, launcher, inspectors, host audio, gamepads, and file dialogs (required by `copperline`) |
| `midi` | yes | Host MIDI (`[serial] mode = "midi"` via CoreMIDI, ALSA, WinMM) |
| `mt32` | yes | Built-in [Roland MT-32](mt32.md) synthesizer |
| `coppersynth` | yes | Built-in [Coppersynth](coppersynth.md) General MIDI synthesizer |
| `host-serial` | yes | Real host serial ports (`[serial] mode = "device"`) |
| `fluxbridge` | yes | [Physical floppy drives](fluxbridge.md) via Greaseweazle |
| `net-nat` | yes | Userspace NAT networking |
| `net-bridge` | yes | Bridged Layer-2 Ethernet + `copperline-net-helper` |
| `netplay-internet` | yes | Internet [netplay](netplay.md) with NAT traversal and relay fallback |
| `wasm-boards` | yes | WebAssembly [Zorro board plugins](../zorro.md) |
| `cpu-jit` | yes | Native 68020+ JIT code generation (`[cpu] jit`) |
| `control` | yes | [Control protocol](../debugger/control.md) server (`--control`, `--control-gui`) |
| `ctl-bin` | yes | `copperline-ctl` (CLI/REPL/MCP/DAP) and `flyerclip` |
| `converter-bin` | yes | Standalone `flyer-convert` GUI tool |
| `gdb` | yes | [GDB remote stub](../debugger/gdb.md) |
| `dap` | yes | [Debug Adapter Protocol](../debugger/dap.md) adapter and debug-info reader |
| `import-uae-bin` | yes | [`copperline-import-uae`](import-uae.md) converter |
| `game-library` | yes | Launcher [WHDLoad](whdload.md) Library page and OpenRetro sync |
| `update-check` | yes | About panel's [Check for updates](ui.md#and-last) button (contacts GitHub only when clicked) |
| `mhi` | yes | [MHI MPEG audio decoder](expansion.md) board |
| `cd-mp3` | yes | MP3 audio tracks in CD cue sheets |
| `cd32-fmv` | yes | CD32 Full Motion Video module |
| `profile-stats` | yes | Detailed host-cost counters for native diagnostics |
| `bench-bin` | no | Headless `copperline-bench` benchmark binary ([native](headless.md#benchmarking-cpu-performance) and [WASI](../internals/testing.md)) |
| `display-plan-trace` | no | `COPPERLINE_TRACE_DISPLAY_PLAN` in release builds (always on in debug/test) |
| `internal-diagnostics` | no | Timing/rendering override env vars (`COPPERLINE_NO_BUS_ARB`, etc.) for local investigation |

### Running tests

```sh
cargo test                          # Unit tests (no external assets)
cargo test --profile ci --locked    # Optimized CI suite (probe goldens & save-state checks)
cargo test --release -- --ignored   # Asset-backed integration tests (see tests/README.md)
```

For golden timing-probe updates (`COPPERLINE_BLESS_GOLDEN`), `vAmigaTS`
compatibility sweeps, and contributor smoke tests, see
[Testing and diagnostics](../internals/testing.md).
