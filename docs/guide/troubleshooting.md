# Troubleshooting and known limits

## Common first-hour questions

| Symptom | Fix |
|---|---|
| **Keyboard arrows don't move my character in a game** | Copperline starts in `gamepad` mode so typing works in Workbench/Shell. Press `Cmd+J` (macOS) / `Alt+J` (Linux/Windows) or click the gamepad icon on the status bar to switch to **keyboard** joystick mode (see [Input](input.md)). |
| **Mouse cursor is trapped or first click didn't register** | Press `Cmd+G` / `Alt+G` to capture or release the mouse. The initial click that grabs focus is intentionally consumed so it never double-clicks a gadget; set `[input] mouse_capture = "auto"` or `"manual"` to change this. |
| **A commercial game won't boot on the bundled AROS ROM** | The bundled AROS ROM is open-source and boots many titles, but some games require an official Kickstart 1.3 (A500) or 3.1 (A1200/CD32) ROM. Select your ROM in the launcher's **ROM** tab or set `rom = "KICK13.ROM"`. |
| **PAL scrolling judders slightly on my 60 Hz monitor** | Amiga PAL runs at ~50 Hz; VSync does not change a fixed 60 Hz or 120 Hz panel's refresh rate. Enable a variable-refresh-rate (VRR) display if available, or try toggling **Video Settings -> VSync**. |
| **WHDLoad reports a missing Kickstart image or CRC mismatch** | WHDLoad needs matching Kickstart images (`kick34005.A500`, `kick40068.A1200`, etc.) in its Kickstarts folder alongside its `.RTB` relocation tables. See [WHDLoad](whdload.md). |
| **macOS says the app is damaged / Windows SmartScreen warns** | On macOS, right-click `Copperline.app` and pick **Open** (or run `xattr -dr com.apple.quarantine /Applications/Copperline.app`). On Windows, click **More info -> Run anyway**. See [Getting started](getting-started.md). |
| **Floppy or CD fails to boot on a CD32 / CDTV profile** | CD32 and CDTV profiles have zero floppy drives enabled by default (pass `--floppy-drives 1` for floppies). Check resolved paths and machine profile. |

## Match the manual to the build

Check **About** before copying configuration from a manual. Its version string
matches the manual's label: the package version at an exact Git tag, or a
string such as `1.5.0+g12345678` for an untagged source build. The command
`copperline --version` prints only the package version, so it cannot
distinguish source revisions.

The online manual at [copperline.dev/docs](https://copperline.dev/docs/) tracks
the latest published release, and its persistent sidebar footer keeps the exact
version visible. For an older installed release, download the matching
`Copperline-VERSION-manual.pdf` from that version's
[GitHub release](https://github.com/CopperlineHQ/Copperline/releases). For a
source build, build the manual from the same checkout.

## Configuration will not load

An `unknown field` error names a key your executable does not accept. Check
spelling, TOML table placement (commenting out a `[table]` header does *not*
comment out keys underneath it!), and manual version.

### Retired and renamed configuration spellings

| Older setting | Current setting or action | Compatibility |
|---|---|---|
| `[machine] model` | `[machine] profile` | Alias accepted (`[cpu] model` selects the CPU) |
| `[audio] filter` | `[audio] audio_filter` | Alias accepted |
| `[floppy.dfN] bridge_speed` | `[floppy.dfN] replay_speed` | Alias accepted (`normal`/`fast` or `100`/`200`) |
| `--floppy-bridge-speed DFN SPEED` | `--floppy-replay-speed DFN SPEED` | Alias accepted |
| `[lide] drives` | `[lide] drive0`..`drive3` | Old array accepted; named slots override it |
| `[floppy.dfN] bridge_auto_cache` | Remove the key | Rejected (FluxBridge no longer sweeps disks in background) |
| `[emulation] speed` | Remove the key | Accepted with warning and ignored |
| `[recording] native_screenshot_button` | Remove the key | Accepted and ignored (use `Cmd+Option+S` / `Ctrl+Alt+S`) |

Replace an alias rather than writing both spellings together (two spellings
fail as duplicate fields). For CPU speed, see [`[cpu]`](configuration.md#id-cpu);
for running faster than wall-clock, see [Warp settings](ui.md#warp-settings).

- **Windows backslash error (`invalid escape sequence`):** Use TOML literal
  single quotes (`rom = 'C:\Kickstarts\KICK31.ROM'`) or forward slashes. See
  [Paths on Windows](configuration.md#paths-on-windows).
- **Unexpected machine boots:** Check precedence: explicit `--config`,
  `./copperline.toml`, `copperline.toml` beside the executable, then the
  launcher's saved default. `--factory` bypasses the last two (not `--config`
  or `./copperline.toml`).

## Isolate a boot, display, or audio problem

Capture the bundled AROS boot headlessly from a directory without a
`copperline.toml` to test the emulated core independently of GPU or audio
drivers:

```sh
copperline --factory --model A500 --noaudio --screenshot-after 10 boot.png
```

Then repeat with your explicit `--config` and media.

### Graphics, Vulkan, Wayland, and Windows backend issues

- **No window / no Vulkan adapter on Linux:** Install a hardware Vulkan driver
  or Mesa lavapipe ([Linux Vulkan setup](getting-started.md#vulkan-is-required-on-linux)).
  A headless capture succeeds even without a GPU backend.
- **Selecting a GPU backend or adapter (`WGPU_BACKEND` / `WGPU_ADAPTER_NAME`):**
  Copperline uses `wgpu` (Metal on macOS, Direct3D 12/Vulkan/OpenGL on Windows,
  Vulkan on Linux). On Windows, if Copperline 1.3.0 hits a blank window with a
  `VIEW_FORMATS` error on OpenGL fallback, upgrade to 1.4.0+ or force D3D12
  for one PowerShell session:

  ```powershell
  $env:WGPU_BACKEND = 'dx12'
  .\copperline.exe
  ```

  You can also match a specific adapter substring with `WGPU_ADAPTER_NAME`
  (for example on dual-GPU laptops). Note that forcing D3D12 without a hardware
  GPU may select Microsoft's software renderer.
- **Wayland pacing and presentation diagnostics (Linux):** On Wayland,
  Copperline paces window redraws to compositor frame callbacks rather than
  submitting frames unchecked. Set `COPPERLINE_PRESENT_PROFILE=1` to log
  per-second presentation counters (watch `submitted=false` if frames are
  skipped while the compositor holds a callback).
- **Audio crackles or emulation falls behind:** Confirm you are running a
  `--release` build, disable warp, and test with the default fixed CPU clock
  and JIT disabled. Press `Cmd+P` /
  `Alt+P` to open the
  [performance overlay](ui.md#performance-overlay), which separates emulation
  cost from GPU presentation.

(a-save-state-will-not-load)=
## Save-state compatibility

Save states use a **container version** plus independent **subsystem chunk
versions** (distinct from Copperline's release number).

```{warning}
Save states are **not disk backups** and carry trusted host bindings: hard-disk
and CD images reopen by path (later writes to a host disk or mounted folder are
not undone), and loading a state opens the host paths it recorded regardless of
your current config. Only load states from sources you would trust with a
configuration file.
```

### Release compatibility matrix

| Saved in | Loads in current build? | Notes / backward compatibility |
|---|---|---|
| **0.19 and earlier** (flat containers 1–80) | No | Refused; boot afresh and save a new state |
| **1.0.x** (container 81/82) | Yes (migrated) | Upgraded through CIA/ZORR/FLOP migrations; resulting states will not load in 1.0.x |
| **1.1.0** | Yes (migrated) | 1.1.0 cannot load 1.2.0+ states (newer states omit removed `external_id_mode`/wall-clock fields). States using `[copperhf]` from 1.1.0 may hang due to 1.2.0 `copperhf.device` ROM changes—boot afresh |
| **1.2.0** | Yes (migrated) | 1.2.0 cannot load 1.3.0+ states (`ZORR` bumped to v2). Pre-1.3.0 states lack built-in firmware hashes and log a warning |
| **1.3.0** | Yes (migrated) | 1.3.0 cannot load 1.4.0+ states (`CIAA`/`CIAB` bumped to v3, `FLOP` to v2). Resumes under 1.4.0+ hardware models |
| **1.4.0** | Yes | Container and all chunk versions match 1.5.0 (bidirectional load); resumes under the loading build's hardware models and keeps the ROM it was saved with |
| **1.5.0** | Yes | Plain `--release` and PGO release builds write identical states |

- **Built-in board firmware check (1.3.0+):** States record the identity of
  built-in board firmware (`copperhf.device` ROM, bundled `[hostsocket]` and
  `[zz9k]` WASM modules). If a build's firmware differs, load fails cleanly
  with an error naming the board rather than resuming into a hang.
- **Expansion boards & feature flags:** The loading build must include every
  expansion board present in the state. Run `copperline-ctl state-info
  FILE.clstate` to inspect metadata without starting the emulator. See
  [Save-state versioning](../internals/savestate.md#versioning).

## Known emulation limits

| Hardware or mode | Technical limit | What this means in practice |
|---|---|---|
| **68020/030/040/060 timing** | 68020 has no instruction overlap; 030/040/060 omit some pipeline details ([CPU timing](../internals/cpu.md#id-68020-timing)) | Software runs accurately, but accelerator cycle counts are approximate rather than cycle-exact |
| **JIT & `speed = "fastest"`** | JIT batches blocks; `fastest` adapts clock to spare host time ([JIT mode](../internals/cpu.md#the-batch-jit-execution-mode)) | Disable JIT and use fixed clock when diagnosing demo/chipset timing bugs |
| **External 68851 MMU (68020)** | Not modelled (on-chip 68030/040/060 MMUs are supported; EC variants omit them) | Use 68030/040/060 if your OS/software needs an MMU |
| **A2024 / UHRES dual-scan** | Not emulated ([Chipset gaps](../internals/chipset.md#known-aga-ecs-gaps-and-non-goals)) | A2024 monitor modes will not display |
| **External genlock** | Generic physical genlock I/O and ZD key output beyond register storage are not emulated | `[chipset] genlock`, [Video Toaster 4000](toaster.md), and CD32 FMV internal compositing are separate supported features |
| **AGA display fetch** | Sub-unit DDF stop effects beyond whole fetch-unit completion are not modelled | Affects only rare extreme AGA fetch-edge tests |
| **CD+G graphics** | Requires raw R-W subcode (`.sub` sidecar, `CDG` cue track, or CHD raw subcode); CHD cooked subcode is not read ([CD config](configuration.md#cd-config)) | Karaoke/CD+G titles need images that preserve raw subcode |
| **Toccata recording** | Capture FIFO is a stub (returns 0, no capture IRQ; [Toccata](../internals/toccata.md#out-of-scope)) | 16-bit playback works; recording audio into Toccata does not |
| **Video Flyer** | Recording into Flyer, SMPTE time code, and TBC module are not emulated ([Video Toaster & Flyer](toaster.md)) | Clip playback, editing/Process Clip, and `flyerclip`/`flyer-convert` work |
| **SCSI tape** | Setmarks, partitions, `READ POSITION`, `LOCATE`, and mechanical tape-motion timing are omitted ([Tape drives](configuration.md#tape-drives)) | Sequential backup/restore works; advanced tape positioning commands do not |

Browser and libretro builds have additional host limits; see
[Browser](browser.md) and [Libretro](libretro.md).

## Reporting a reproducible problem

Include:
1. Copperline version (and Git revision from **About** for source builds) and host OS.
2. Machine profile, config file, exact command, and minimal timed input script (if any).
3. First emulated timestamp where behaviour differs, plus a screenshot and stderr log (`copperline-crash.txt` on panics).
4. ROM/media checksums and descriptions (**never attach copyrighted ROMs or disk images**).
5. Whether it reproduces with JIT disabled and whether it occurs headlessly, in the window, or both.
