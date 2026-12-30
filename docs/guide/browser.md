# Browser build and WebAssembly integration

Copperline compiles to WebAssembly with a canvas and Web Audio frontend. A hosted
instance is available at [copperline.dev/try](https://copperline.dev/try/).

This chapter covers using the browser build, its architecture, building it
locally, and embedding the emulator in your own web pages.

(using-the-hosted-page)=
## Using the hosted web emulator

The web version runs at [copperline.dev/try](https://copperline.dev/try/). Everything is
in the row of controls under the picture: each drive has its own menu, **Input** and
**Saves** have theirs, and the slider icon opens **Settings**, which holds the machine,
the picture and netplay. On a phone held sideways the controls are beside the picture.

- **Machine models:** Choose between an Amiga 500 (68000, 512 KiB chip RAM, 512 KiB slow RAM),
  an AGA Amiga 1200 (68EC020, 2 MiB chip RAM) or a [CD32](#browser-cd32). Selecting a model
  while the system is running reboots the machine with the selected profile. URL query
  parameter: `?machine=A1200`.
- **Video standards:** Toggle between PAL (default) and NTSC. URL query parameter: `?video=NTSC`.
- **Boot ROMs:** The open-source AROS Kickstart replacement is fetched automatically at load.
  You can also load 512 KiB or 256 KiB Kickstart ROM files via **Settings -> Kickstart ROM** or
  drag-and-drop. URL query parameter: `?kick=<url>` (a same-origin path).
  The browser remembers the Kickstart for your next visit. **Use AROS** puts the selected
  machine back on AROS and forgets the Kickstart; a running machine is power-cycled.
- **Floppy disk images:** Mount disk images in `DF0:` and `DF1:` (ADF, ADZ, DMS, IPF, SCP,
  or gzip/ZIP-packed) from the menu of each drive. Images mount read-only unless
  **Open disks writable** is checked, which keeps guest writes in memory. **Blank disk**
  inserts an empty formatted disk, **Download this disk** exports the current image, and
  **Open from a link** fetches one from a server that allows cross-origin requests. URL query parameters:
  `?df0=<url>&df1=<url>`. Gzip images may expand to at most 128 MiB; netplay
  replacements have a smaller 16 MiB limit on both the file and its expanded contents.
  A disk image dropped on the page goes into `DF0:`. With a machine running, the drop
  hint over the emulator splits in two: drop on the top half to insert the disk, or on
  the bottom half to insert it and cold-reset the machine so it boots from it. A drop
  anywhere else on the page just inserts.
- **Floppy speed:** 100, 200, 400 or 800 percent, or turbo. URL query parameter:
  `?fdspeed=400` (`0` or `turbo` for turbo).
- **Warp:** Runs the whole machine faster than real time, without sound, like the
  desktop's Warp Speed. **Warp limit** caps it at 2, 4, 8 or 16 times real time;
  **Max** (default) runs as fast as the browser can. While you hold a key or a button on
  the guest's mouse, and for 0.75 s after you let go, warp drops to real-time speed so
  that keys do not repeat and double-clicks still count; clear **Warp yields to input**
  to keep it at full speed. Joystick and gamepad play never slows it. The browser
  remembers the limit and the yield choice, but always starts with warp off. URL query
  parameter: `?warp=max` (or `2`, `4`, `8`, `16`).
- **Display options:**
  - **Monitor presentation:** Combine the CRT shader with the 1084 cabinet or the Classic
    bezel: **1084 (CRT + cabinet)** (default), **Classic (CRT + bezel)**, **CRT filter**,
    **1084 cabinet**, **Classic bezel**, or **Plain**. **TV + 1084 cabinet**, **TV +
    Classic bezel** and **TV filter** use the desktop's [TV shader](display.md) instead:
    composite colour bleed, beams that swell with brightness, a slot mask and a glow in
    the face glass.
  - **View (Overscan):** TV keeps the fixed aperture; Smart corrects stable horizontal display offsets; Full overscan shows the captured raster.
  - **Scaling:** **Smooth** (default) fits the picture to the display element using
    linear interpolation. **Integer** matches desktop `[display] scaling = "integer"`:
    the picture scales by whole device pixels per column and scan line using independent
    per-axis integer multipliers to approximate the 4:3 CRT aspect ratio (e.g. 4:5
    pixels for 200-line NTSC on 1080p, square multipliers for PAL).
  - **Autocrop:** Matches desktop `[display] autocrop`: dynamically crops the display
    to the active raster area containing fetched bitplane data rather than the fixed TV
    aperture. When paired with **Integer** scaling, integer multipliers recalculate
    against the cropped viewport. Both scaling and autocrop are automatically suspended
    when monitor bezels are enabled. Screenshots retain the configured framing aperture
    and centring, including with Smart autocrop, and leave the live settings unchanged.
  - **Screen tint:** Monochrome simulation presets (Black & White, Green, Amber, Sepia).
  - **Deinterlacing:** Motion-adaptive field merging for interlaced display modes.
  - **Phosphor persistence:** Simulates CRT phosphor decay trails.

(browser-cd32)=
### CD32 discs

Choose **CD32** under **Settings -> Model**, or insert a disc before anything has booted and the
page chooses it for you.

- **Open CD image** in the CD drive's menu takes a `.cue` with the files it lists, or a
  `.chd`, `.nrg` or `.iso` (a `.sub` file can come along). The tracks of a cue sheet can be
  BIN, ISO, WAV or MP3 files. Select all the files of the disc together, or drop
  them on the page together. **Eject** empties the drive.
- **A disc of many files** is easier to keep as one ZIP, which the page opens like the
  files in it. The browser unpacks a compressed file in one go when the drive first gets to
  it, which can hold the machine up for a moment and takes as much temporary storage as
  the file. A ZIP made without compression (`zip -0`) has neither cost, and little is lost:
  CD audio hardly compresses, and MP3 not at all. If files of the disc are in different
  folders and share a name, use a ZIP that has the folders: files you select or drop come
  without them.
- **The disc is not copied into memory or browser storage.** The page reads the parts the
  drive gets to from the files on your disk and keeps at most 16 MiB of them. If a read
  is late, the machine waits for it rather than the game seeing a read error. Leave the
  files where they are while the disc is in the drive: a file that moves or changes can
  no longer be read, and the page then ejects the disc and says so.
- **ROMs:** The bundled AROS ROMs start CD32 discs, but compatibility is better with the
  CD32's own Kickstart and extended ROM. **Kickstart ROM** accepts the two files
  together, one after the other, or as a single 1 MiB dump. The page tells the two apart
  by their contents and remembers them separately from the Kickstart of the other
  machines. With the CD32 selected, **Use AROS** forgets only this pair.
- **Saved games:** The CD32's 1 KiB of save memory is kept in the browser between visits.
- **Controls:** Unless you have chosen a joystick mode, a CD32 starts with the keyboard
  mapped to its pad (**CD32** mode), or the on-screen pad on a touch screen.
- **Save states** name the disc but do not contain it. Insert the same disc before you
  load one. Loading a state brings back the save memory of that moment, but it replaces
  what the browser keeps only once the game writes to it.

The CD32 has no floppy drives, and netplay is not available on it.

(browser-whdload)=
### WHDLoad games

**WHDLoad game** on the start screen opens a game from its
[WHDLoad package](whdload.md), an `.lha` or `.zip` file. While a machine is running, use
**Start a WHDLoad game** in the menu of `DF0:` or the CD drive, or drop the package on the
page. The page builds an A1200 with 8 MiB of fast RAM around the game, so choosing one
restarts a running machine. The game then has a drive of its own, **HD**, in the row of
controls. Its menu opens another game, and **Remove game** takes this one out again.

- **Kickstart ROMs:** Many games need a second Kickstart, mostly 1.3, whatever the A1200
  itself runs on. The page names the one that is missing, on the start button and in the
  **HD** menu; choose it there or drop the file, and the game can start. Encrypted ROMs need
  their `rom.key` chosen together with them. The browser remembers these ROMs for other
  games, and **All saves** in the **Saves** menu lists and forgets them.
- **Boot ROM:** The A1200 uses its own Kickstart 3.1 (40.068) if it is among the ROMs you
  have given the page, else the Kickstart you chose if it is 2.04 or later, else AROS. Some
  games run on AROS, but the real Kickstart is more compatible.
- **Saved games:** What a game writes to its disk, such as high scores, is kept in the
  browser and is there when you open the same package again. The game pauses for about three
  seconds each time it saves. **All saves** lists what is kept and deletes it. If you
  replace the package with a different version, that version starts with no saves.
- **Names in a package:** The game goes on an Amiga disk, where names have at most 30
  characters. The page leaves out a file with a longer one, except that a longer name on the
  folder around the whole game does no harm. If the game's `.slave` cannot go on the disk,
  the page says so.
- **Save states** contain the whole game, so they load without the package. Loading one
  brings back the saves of that moment, but they replace what the browser keeps only once
  the game writes to its disk.

Everything stays in your browser. A package can hold up to 128 MiB unpacked, and netplay is
not available with one.

### URL query parameters

| Parameter | Values | Effect |
|---|---|---|
| `machine` | `A500`, `A1200`, `CD32` | Initial machine profile |
| `video` | `PAL`, `NTSC` | Video standard |
| `kick` | Same-origin URL | Load a 256/512 KiB Kickstart ROM; give it twice for the CD32's Kickstart and extended ROM |
| `df0`, `df1` | Same-origin URL | Mount floppy image(s) in `DF0:` / `DF1:` |
| `fdspeed` | `100`, `200`, `400`, `800`, `0`/`turbo` | Floppy speed multiplier |
| `warp` | `2`, `4`, `8`, `16`, `max` | Start at warp speed, with this limit |
| `joy` | `off`, `keys`, `cd32`, `touch` | Joystick emulation mode |

URL parameters override defaults in [`copperline.json`](#browser-page-config).

### Input methods

- **Mouse:** Click the canvas to engage browser Pointer Lock for relative mouse tracking.
  Press `Esc` to release. On touch devices, drag on the canvas to move the pointer.
- **Physical keyboard:** Maps host keyboard scancodes directly to Amiga raw keycodes.
- **On-screen keyboard:** Choose **Input -> Keyboard** to toggle a virtual Amiga 600 keyboard layout
  with latching modifier keys (`Shift`, `Ctrl`, `Alt`, `Amiga`) for mobile and tablet devices.
- **Joystick emulation:** The **Input** menu offers off, **Keys** (arrow keys + Ctrl/Alt), **CD32**
  (adds C/X/D/S/Enter/Z/A), and, on touch screens, **Touch** (virtual on-screen D-pad and
  fire button, plus the CD32 pad's other six buttons while a CD32 runs). On an upright
  phone the touch controls sit below the picture, which gets a little smaller on a short
  phone to make room; in fullscreen, on a phone held sideways, or where there is no room,
  they lie over it once a machine runs. URL query parameter: `?joy=off|keys|cd32|touch`.
- **Gamepads:** Standard USB and Bluetooth gamepads are detected automatically via the
  browser Gamepad API. The first gamepad drives Amiga port 2 (the joystick port); a second
  one takes port 1 for two-player games, and the mouse returns to port 1 when it
  disconnects.
- **Leaving fullscreen:** Hold `Esc` in Chrome and other Chromium-based browsers, press it
  in other browsers, or use the on-screen **Exit** button.

(browser-save-states)=
### Save states in the browser

The web build uses the same `.clstate` file format as the desktop version:

Everything is in the **Saves** menu:

- **Save to a file / Load from a file:** Download or upload state files (`.clstate`). Transfers
  between browser and desktop require devices supported by both builds; the chunked
  format carries states across releases that only add or drop state fields. Desktop
  states that depend on host files or native-only devices are not portable to the
  browser. States saved by 0.19 or earlier cannot be loaded.
- **Quick save / Quick load:** Stores the current session in browser local storage (IndexedDB)
  for instant resumption across page reloads.
- **All saves:** Manage named state slots in browser storage.

### Rollback netplay

**Settings -> Play with a friend** connects two browsers using WebRTC. The host shares an
invitation link or QR code; the other player opens it and clicks **Join game**.
**Advanced** keeps manual offer/answer codes for pages without a room service.
The host sends ROMs, floppy images and machine settings over the encrypted peer
connection. The guest verifies them before startup and uses them only for the
session; its remembered ROM and local choices are preserved. Both pages start
fresh machines with matching ROMs, disks and hardware settings.
During play the host can use **Swap disk** or **Eject selected drive** there;
both peers pause and apply the disk change together. The guest receives each
replacement automatically, including repeated swaps in DF0. Up to eight
spectators can watch through a separate spectator invitation.
Each player controls one Amiga port; late input is predicted and corrected by
rollback. See [browser netplay setup](netplay.md#browser-netplay) for the steps,
controller mapping, relay troubleshooting and restrictions.

Netplay requires WebRTC data channels as well as WebAssembly. It works on a
static site; room invitations use a separate signalling service, while manual
codes need no server. A desktop peer cannot join a browser session. Save
states, media changes, serial connections and pause are unavailable until
disconnect.

## Architecture

The browser implementation consists of the following components:

- **Core emulator crate (`copperline`):** Compiled to `wasm32-unknown-unknown` with default
  desktop dependencies disabled (`--no-default-features`).
- **Web wrapper crate (`crates/copperline-web`):** A lightweight `cdylib` crate exporting
  the `WebEmu` interface via `wasm-bindgen`.
- **Threading and compatibility:** Single-threaded execution without requiring
  `SharedArrayBuffer` or special server headers (`COOP`/`COEP`). Works on standard static
  web hosts (including GitHub Pages).
- **Video pipeline:** Framebuffers are rendered to an RGBA pixel buffer and presented to
  HTML5 `<canvas>` via `putImageData` or WebGL2 textures with custom CRT fragment shaders.
- **Audio pipeline:** Stereo 44.1 kHz float samples are transferred directly to an
  `AudioWorklet` processor for low-latency playback.
- **CD images:** `www/cd-files.js` reads slices of the files the visitor picked (or, through
  `www/zip-files.js`, of the files in a ZIP), and
  `WebCd` hands them to the core's block cache (`copperline::cdrom::media`). The core
  asks for blocks ahead of the drive and steps no frame that could reach a missing one;
  see [Paged disc images](../internals/peripherals.md#paged-disc-images).
- **WHDLoad games:** `WebWhdGame` unpacks a package in memory, and `WebEmu.with_whdload`
  builds the A1200 with the game on its IDE port; see
  [WHDLoad from memory](../internals/peripherals.md#whdload-from-memory). `www/whdload-files.js`
  sorts picked and dropped files into games, ROMs and discs. The page fetches
  `whdboot/WHDLoad_usr.lha` and `whdboot/skick346.lha` from beside itself the first time a
  game is opened.
- **Netplay:** The Rust core owns the shared rollback timeline and bounded packet
  queues. `www/netplay.js` builds the netplay panel and the `RtcLink` peer
  connection on top of `www/netplay-rtc.js` (WebRTC and manual codes) and
  `www/netplay-room.js` (room invitations). `www/netplay-media.js` transfers and
  verifies the host setup on a reliable channel, `www/netplay-swap.js` coordinates
  host disk changes on confirmed frame boundaries, and `www/netplay-watch.js` serves
  and receives the spectator feed. `try.js` owns the session lifecycle and locks
  controls that change the machine.
- **Tested page rules:** `www/warp.js` (warp limits and the input yield) and
  `www/rom-images.js` (telling the CD32's ROMs apart) are kept free of the DOM for the
  page tests.
- **Shared page modules:** `www/input-map.js` (keyboard-joystick and gamepad
  mapping), `www/audio-gate.js` (audio-clock pacing) and `www/present-2d.js`
  (Canvas 2D placement and pointer scale) hold the parts `try.js` shares with
  the web player kit's shell (`www/kit-player.js`).

To ship one title as a single self-contained page instead of hosting this
bundle, see the [web player kit](publishing.md#web-player-kit).

(building-the-web-bundle)=
## Building the WebAssembly package locally

### Prerequisites

Ensure the `wasm32-unknown-unknown` Rust target and the matching `wasm-bindgen-cli` version
are installed:

```sh
rustup target add wasm32-unknown-unknown
# Run from the repository root; the CLI must match the crate exactly.
bindgen_version=$(sed -n 's/^wasm-bindgen = "=\(.*\)"$/\1/p' crates/copperline-web/Cargo.toml)
cargo install wasm-bindgen-cli --version "$bindgen_version" --locked
```

### Compilation

```sh
cd crates/copperline-web
cargo build --release --target wasm32-unknown-unknown --locked
wasm-bindgen --target web --out-dir pkg \
  ../../target/wasm32-unknown-unknown/release/copperline_web.wasm
```

The web crate is a member of the repository's Cargo workspace, so it builds
into the shared `target/` directory at the repository root.

The compiled JavaScript loader (`copperline_web.js`) and WebAssembly binary
(`copperline_web_bg.wasm`) are output to the `pkg/` directory.

The published bundle is also profile-guided and passed through binaryen's
`wasm-opt`, which together take about 30% off the time per frame. To build it
the same way, install Node, binaryen and `rustup component add llvm-tools`,
then replace the `cargo build` line above and add a last step:

```sh
../../tools/pgo-build-web.sh
wasm-bindgen --target web --out-dir pkg \
  ../../target/wasm32-unknown-unknown/release/copperline_web.wasm
wasm-opt -O3 --one-caller-inline-max-function-size=500 \
  pkg/copperline_web_bg.wasm -o pkg/copperline_web_bg.wasm
```

It takes about twice as long as a plain build. The measurements, and why the
inlining limit matters to Safari, are in
[The browser bundle](../internals/jit-performance.md#the-browser-bundle).

From the repository root, `node tools/check-web-netplay.mjs` exercises this release
bundle with two emulators, packet loss/reordering, input changes and different
presentation settings, and `node tools/check-web-netplay-swaps.mjs` adds the
reliable disk-change channel. Run `npm test --prefix crates/copperline-web/www` for the
page controller tests. These checks need no display, network or external ROMs.
`tools/check-web-netplay-browser.mjs` and `tools/check-web-netplay-rooms.mjs`
drive the real page in a browser through Playwright; the second also needs a
room service.

## Embedding with the WebEmu API

The example below assumes that the page has loaded the ROM and floppy bytes,
created a 2D canvas context named `ctx`, and connected an `audioWorkletNode`
whose processor accepts interleaved stereo samples. Resize the canvas to the
presentation dimensions when they change. The complete page and audio processor
are in `crates/copperline-web/www/`.

```js
import init, { WebEmu } from './pkg/copperline_web.js';

const wasm = await init();

// Initialize emulator (Profile, Video standard, Floppy drive count)
const emu = new WebEmu('A1200', 'PAL', 2);

// Load Kickstart ROM and insert disks
emu.load_rom(romUint8Array, extRomUint8Array);
emu.insert_floppy(0, gameDiskBytes, 'game.adf');
emu.insert_floppy_writable(1, saveDiskBytes, 'save.adf');

// Main animation and audio loop
function renderLoop(timestampMs) {
  emu.run(timestampMs, 5); // Step emulator up to current time (max 5 frames)

  const rows = emu.present_rows();
  if (rows > 0) {
    const width = emu.present_width();
    const pixelView = new Uint8ClampedArray(
      wasm.memory.buffer,
      emu.present_ptr(),
      width * rows * 4
    );
    ctx.putImageData(new ImageData(pixelView, width, rows), 0, 0);
  }

  const audioSamples = emu.take_audio(); // Interleaved stereo Float32Array (44.1 kHz)
  if (audioSamples.length > 0) {
    audioWorkletNode.port.postMessage(audioSamples, [audioSamples.buffer]);
  }

  requestAnimationFrame(renderLoop);
}
requestAnimationFrame(renderLoop);
```

### Key `WebEmu` API methods

- `new WebEmu(model, video, drives)`: Instantiate emulator. Each argument is optional:
  `model` takes the desktop `--model` names (default A500), `video` is `"PAL"` or
  `"NTSC"` (default: the profile's), and `drives` fits 0-4 floppy drives.
- `load_rom(mainRom, extRom)`: Fit Kickstart ROM bytes (and an optional extended ROM)
  and cold-reset the machine. 256 KiB images are mirrored automatically.
- `run(nowMs, maxFrames)` / `run_hidden(nowMs, maxFrames)`: Step emulated time up to
  `performance.now()`, at most `maxFrames` frames per call; `run_hidden` skips rendering
  for a hidden page.
- `run_warp(nowMs, multiple, budgetMs, render)`: `run` at up to `multiple` times real
  time (0 = as fast as possible), returning after about `budgetMs` milliseconds of host
  time. Discard `take_audio()` while warping.
- `insert_floppy(driveIndex, diskBytes, label)`: Insert read-only floppy image.
- `insert_floppy_writable(driveIndex, diskBytes, label)`: Insert writable in-memory floppy image.
- `export_floppy(driveIndex)`: Export current in-memory floppy image as `Uint8Array`.
- `eject_floppy(driveIndex)`: Eject floppy image from drive.
- `key_event(code, pressed)`: Send W3C keyboard event code (e.g., `"KeyA"`, `"Digit1"`).
- `key_raw(rawCode, pressed)`: Send Amiga raw key scan code.
- `mouse_delta(dx, dy)`: Inject relative mouse motion.
- `mouse_button(button, pressed)`: Set mouse button state (`0` = Left, `1` = Middle, `2` = Right, matching `MouseEvent.button`).
- `set_joystick_port(port, up, down, left, right, fire, button2)`: Set joystick directional and fire button state (`port` 1 or 2).
- `set_cd32_buttons_port(port, play, rwd, ffw, green, yellow)`: Set CD32 pad extra button state (`port` 1 or 2; red/blue map to `fire`/`button2` via `set_joystick_port`).
- `set_port_device(port, device)`: Configure controller port device (`port` 1 or 2, e.g., `"mouse"`, `"joystick"`, `"cd32"`, `"analogue"`, `"none"`).
- `save_state()`: Export full machine state as `Uint8Array`.
- `load_state(stateBytes)`: Restore machine state from `Uint8Array`.
- `insert_cd(disc, name)` / `eject_cd()` / `load_state_with_cd(stateBytes, disc)`: The
  CD32's drive; see [CD images](#embedding-cd-images).
- `set_overscan(mode)`: `"tv"` (default), `"smart"` or `"full"` presentation overscan.
- `set_scaling(mode)`: `"smooth"` (default) or `"integer"`. Under `"integer"`, 60 Hz
  standard scans present captured apertures at native scanlines without resampling.
- `set_autocrop(on)`: Enable or disable autocrop. In Smart view it selects from the
  unmasked raster, preserving the detected display beyond the TV aperture; pixel
  aspect remains tied to the PAL/NTSC scan. Combine with integer scaling for the
  largest whole-pixel fit without discarding picture content.
- `present_content_rect()`: Returns the active content bounding box as `[x, y, width, height]`
  in presentation-buffer pixels, or an empty array if no frame has been drawn.
- `present_layout(availWidth, availHeight)`: Computes presentation placement for a viewport
  given device pixel dimensions: `[sx, sy, sw, sh, dx, dy, dw, dh, columns, lines]`,
  containing the source sub-rect, destination rect, and integer scale multipliers (`0, 0` for
  smooth scaling). Returns an empty array until the first frame is presented. Used by `try.js`
  when integer scaling or autocrop is enabled without a monitor bezel.

Other methods cover the rest of the page:

- Machine and pacing: `reset()` (cold reset), `resync_clock()` (after a pause),
  `emulated_seconds()`, `last_run_core_ms()`, `last_run_render_ms()`,
  `machine_model()`, `video_standard()`, `machine_summary()`, and
  the static `models()`, `video_standards()`, `floppy_formats()` and `build_info()`.
- Presentation: `set_tv_centre(h, v)`, `set_monitor_bezel(drawn)`,
  `set_deinterlace(on)`, `deinterlace_enabled()`, `set_phosphor(fraction)` (0 to 0.95),
  `phosphor()`, `presentation_revision()`
  and `present_crt_lines()` (for a page-side CRT shader).
- Audio and drives: `set_volume_percent(n)`, `set_mono_audio(on)`,
  `audio_pending()`, `set_floppy_sounds(on)`, `set_floppy_sounds_volume(n)`,
  `set_floppy_speed(percent)` (100/200/400/800, or 0 for turbo),
  `floppy_speed()`, `drive_connected(drive)`, `disk_name(drive)`,
  `floppy_write_protected(drive)` and `fdd_busy()` (a drive is selected
  with its motor running; the Web Player Kit saves disk images only while
  it is false).
- Front panel: `power_led()`, `fdd_led()`, `fdd_drive_led(drive)`, `fdd_track()`,
  `hdd_led()`, `cd_led()` and `caps_lock_led()`.
- CD32: `cd_name()`, `cd_ready()`, `cd32_nvram()` and `load_cd32_nvram(bytes)` (the save
  memory, 1 KiB; load it before the first `run`).
- WHDLoad: `whdload_id()`, `whdload_has_rom()`, `whdload_saves()` and
  `load_whdload_saves(bytes)`; see [WHDLoad games](#embedding-whdload).
- Serial port: `serial_send(bytes)`, `serial_take()`, `serial_input_backlog()`,
  `serial_dtr()` and `serial_set_carrier(connected)`.

(embedding-cd-images)=
### CD images

A CD image is not passed as bytes. Create a `WebCd`, name its files and their sizes, and
serve the byte ranges it asks for from wherever the files are:

```js
import { WebCd } from './pkg/copperline_web.js';

const disc = new WebCd();
const files = [...fileInput.files]; // for example game.cue and game.bin
for (const file of files) disc.add_file(file.name, file.size); // returns 0, 1, ...

async function serve() {
  const wanted = disc.take_requests(); // [file, offset, length, file, offset, ...]
  for (let i = 0; i < wanted.length; i += 3) {
    const [id, offset, length] = wanted.slice(i, i + 3);
    const part = await files[id].slice(offset, offset + length).arrayBuffer();
    disc.supply(id, offset, new Uint8Array(part));
  }
}

const emu = new WebEmu('CD32', 'PAL');
emu.load_rom(kickstartBytes, extendedRomBytes);
while (!emu.insert_cd(disc, 'game.cue')) await serve();
```

`insert_cd` returns `false` while it needs parts of the files to open the image, and
throws if the image is not usable. If two files share a name, put their directories
in the names you give `add_file`, as in `data/track.bin`, and in the one you give
`insert_cd`. Afterwards call `serve()` after every `run`, `run_hidden` or `run_warp`,
without waiting for it. While `cd_ready()` is false those calls step no frames, so a slow
read pauses the guest and never fails its command. If a range cannot be read, call
`eject_cd()`; otherwise the machine waits forever.
`load_state_with_cd` works like `insert_cd` for a state saved with that disc in the
drive. `www/cd-files.js` wraps all of this for picked files.

(embedding-whdload)=
### WHDLoad games

Open the package with `WebWhdGame`, give it WHDLoad's own archives and any Kickstart
images, and build the machine with `with_whdload` instead of `new WebEmu`:

```js
import { WebWhdGame } from './pkg/copperline_web.js';

const game = new WebWhdGame(packageBytes); // an .lha or .zip; throws if it holds no slave
game.set_support(whdloadUsrLhaBytes, skick346LhaBytes);
game.add_kickstart('kick13.rom', kickstart13Bytes); // a third argument is a rom.key
if (game.missing_kickstart()) throw new Error(`needs ${game.missing_kickstart()}`);

const emu = WebEmu.with_whdload(game, 'PAL', 2);
if (!emu.whdload_has_rom()) emu.load_rom(romBytes, extRomBytes);
if (saves) emu.load_whdload_saves(saves); // before the first run
```

`tools/fetch-whdload.sh` fetches the two archives. `whdload_has_rom()` is true when the
A1200's own Kickstart 3.1 was among the images and is fitted already. `whdload_saves()`
returns what the game has written to its disk so far; keep it under `whdload_id()`, which
stays the same for the same package contents. Call it every second or so and store a result
once you have seen it twice in a row, so that you do not keep a half-written file, and
once more before you free the machine. The other methods are `id()` and `title()` of
`WebWhdGame` and its static `is_kickstart(bytes, key)`.

### Embedding netplay

Create and load a fresh `WebEmu` for each connection. After WebRTC opens, call
`start_netplay(player, session, delay, window, controller)` before the first
`run` or `run_hidden` call. `player` is 1 or 2; `session` is a shared 32-digit hex
ID; delay is an integer from 0 to 6, window from 1 to 12, and controller is
`"joystick"`, `"cd32"` or `"mouse"`. Both ports use that controller. A machine that has run
or loaded a save state is ineligible. A fitted RTC is seeded to 2000-01-01 UTC;
this does not add a clock to models without one. Failed startup restores the
machine and leaves it available for local use or another startup attempt.

`RtcLink` in `www/netplay.js` provides `offer(settings)`, `answer(offerCode)` and
`accept(answerCode)`, with `configureIce(iceServers, relayOnly)` for temporary
TURN credentials obtained from a trusted service. `report()` returns sanitized
connection diagnostics. Its `onOpen` callback is the point to construct the machine
and call `start_netplay`. The page sets `settings.media = "host-v1"` to add a
reliable setup channel; its `onOpen` awaits `transferMedia(hostSnapshot, progress)`
on the host, or `transferMedia(null, progress)` on the guest, which returns the
verified host snapshot. Embedders that omit this setting must supply matching
media themselves. Its `onClose` callback must stop the page's loops and
free the machine. Immediately after startup, call `run_hidden(now, 0)` and
`link.send(emu)` once to send the initial fingerprint. From then on, call
`link.receive(emu)` before each `run`/`run_hidden` and `link.send(emu)` after
it, including polls that advance zero frames: those still process handshakes,
corrections and retransmissions. The ordinary render and audio-drain APIs
still apply. On close, drain queued packets and poll once more before freeing
the machine, to surface a pending mismatch error.

For another transport, pass each complete received packet to
`netplay_receive(Uint8Array)`, and drain `netplay_take_packet()` until it returns
an empty array. Preserve packet boundaries; do not interpret packets as text.
The supported browser transport uses an unordered data channel with
`maxRetransmits: 0`; Copperline performs input retransmission itself.

Set `settings.swaps = "disk-v1"` and supply `swapCallbacks.machine` (returning
the current `WebEmu`) to enable the separate reliable disk channel. Optional
`status` and `changed` callbacks update the page. The host calls
`link.swaps.swap(drive, {bytes, name, writable})`, or passes `null` to eject.
Keep polling and running the emulator during this operation: Rust stops
forward execution at the negotiated boundary but must still process input and
acknowledgements. Do not call the underlying hold/stage/apply/resume methods
independently; both peers must complete the coordination protocol before
either resumes.

`netplay_status()` returns `[connected, frame, confirmed, acknowledged, rollbacks,
replayed, checked]`, with `connected` represented by 0 or 1. It returns an empty
array outside netplay. `netplay_release_input()` clears this peer's held input;
call it when the page loses focus. Existing key methods collect local input.
During netplay, the port-2 joystick/CD32 methods collect the local player's
controller even when that player owns Amiga port 1; port-1 calls are ignored.
This preserves the page's first-gamepad mapping.

`WebEmu.netplay_packet_layout()` returns `[protocol, maxBytes, headerBytes,
inputBytes]` for glue compatibility checks. Floppy sound enablement and level
must match before startup; their setters fail during a session. Output volume
and mono/stereo presentation remain local in `WebEmu` (the hosted `try.js`
page propagates and locks the host's `#mono-audio` choice for the room).

Machine/media/state operations, including controller fitting and floppy speed,
fail while a session exists. Serial input is ignored, and so is mouse input
unless the session's controller is `"mouse"`. A protocol error stays latched.
Free the instance and start fresh after any disconnect or error; there is no
operation to resume it locally.

Spectating uses the same shape. A host that will admit spectators calls
`netplay_enable_spectators()` straight after `start_netplay`, before the first
run, so the confirmed history is kept from frame zero; `netplay_identity()`
returns the fingerprint a spectator must reproduce, and each spectator reads
the history through `spectator_feed_open()`, `spectator_feed_take(id, maxBytes)`,
`spectator_feed_frames()`, and `spectator_feed_close(id)`. A browser host refuses new spectators once it
retains more than 64 MiB of history. A spectator page loads the host's media
into a fresh `WebEmu`, calls `start_spectating(controller)`, sends
`spectate_identity()` to the host, and feeds the host's stream to
`spectate_receive(bytes)`; `spectate_status()` returns `[spectating, frame,
behind, checked, diskChanges]`. `www/netplay-watch.js` implements both sides
over a WebRTC data channel.

### HTML element hooks in `try.js`

When using the bundled `try.js` harness, standard UI elements can be connected by ID:

- `#machine`: `<select>` element for machine model selection.
- `#video`: `<select>` element for PAL / NTSC switching.
- `#floppy-speed`: `<select>` for floppy drive speed multiplier (`100`, `200`, `400`, `800`, `0` for turbo).
- `#warp`: button that toggles warp speed, with `#warp-speed` (`<select>`, option values
  `2`, `4`, `8`, `16`, or `0` for no limit) and `#warp-yield` (checkbox).
- `#cd`: `<input type="file" multiple>` for a CD image's files, with the button `#ejectcd`.
- `#whdload`: `<input type="file" multiple>` for a WHDLoad package and Kickstart ROMs, with
  the button `#ejectwhdload`. It needs `whdboot/WHDLoad_usr.lha` and `whdboot/skick346.lha`
  beside the page.
- `#aros`: button that puts the selected machine back on the AROS ROM and forgets its
  Kickstart. It is disabled while there is no Kickstart to go back from.
- `#monitor`: `<select>` for CRT or TV shader and bezel style.
- `#overscan`: `<select>` for TV, Smart or Full overscan framing.
- `#scaling`: `<select>` for smooth vs. integer scaling (`smooth` / `integer`).
- `#autocrop`: `<input type="checkbox">` for the autocrop presentation. A shell can ship
  both with the `hidden` attribute; the glue un-hides them on a bundle that supports them.
- `#df0list` / `#kicklist`: `<select>` elements populated from remote disk/ROM manifests.
- `#bezel-stickers`: optional `<script type="application/json">` decal placement manifest for the monitor bezel.
- `#pause`, `#screenshot`, `#keyboard`: Action button triggers.
- `#touchpad`: optional empty element that sets room aside for the touch joystick, for
  example below the picture on a phone. The joystick is drawn in it while it is at least
  104 CSS pixels tall (220 for a CD32, which has more buttons), and over the picture
  otherwise, in fullscreen, and while a keyboard is open.
- `#extra-controls`: optional element for controls the page does not have.

The glue builds most controls itself when the page does not have them, the warp, CD and
WHDLoad ones included. They go into `#extra-controls`, or beside a related control without it.

(browser-page-config)=
### Page configuration file (`copperline.json`)

You can provide default settings via a `copperline.json` file next to the page (the glue
fetches `./copperline.json`):

```json
{
  "machine": "A1200",
  "video": "PAL",
  "df0": "adf/game.adf",
  "autoboot": true,
  "floppy_speed": 400,
  "monitor": "1084",
  "scaling": "integer",
  "autocrop": true,
  "background_run": true
}
```

Every key is optional. The file accepts `machine`, `video`, `kick` (a same-origin ROM
path, or a list of two for the CD32), `df0`, `df1`, `floppy_speed` (100/200/400/800, or 0
for turbo), `warp` (`"max"`, 2, 4, 8 or 16, or `true` for the visitor's own limit),
`floppy_sounds`,
`mono_audio`, `overscan` (`tv`/`smart`/`full`), `tint` (`none`/`bw`/`green`/`amber`/`sepia`),
`monitor` (`1084`/`classic`/`crt`/`tv-1084`/`tv-classic`/`tv`/`cabinet`/`bezel`/`plain`), `scaling`, `autocrop`,
`deinterlace`, `phosphor` (0 to 0.95), `joy` (`off`/`keys`/`cd32`/`touch`),
`background_run`, `serial_url`, `serial_raw` and `autoboot` (power on once everything
has loaded). The link parameters (`?df0=`, `?df1=`, `?kick=`, `?machine=`, `?video=`,
`?joy=`, `?fdspeed=`, `?warp=`) override the file. Display choices (`overscan`, `tint`, `monitor`,
`scaling`, `autocrop`, `deinterlace`, `phosphor`) and `background_run` are starting
points for first-time visitors: a visitor's own remembered choice wins.

## Serial port over WebSockets

The hosted page can connect the Amiga serial port to a `ws://` or `wss://`
gateway, such as a telnet BBS behind a WebSocket bridge. Enter the gateway URL and
click **Connect**; `serial_url` and `serial_raw` in [`copperline.json`](#browser-page-config)
preset the URL box and the raw checkbox.

- In the default telnet mode, the page answers telnet negotiation and waits to dial
  until the guest's terminal has raised DTR and kept the line quiet for three emulated
  seconds, so boot-time debug output never reaches the far end. The socket's state
  drives the guest's carrier-detect line, and a terminal that drops DTR hangs up; the
  page dials again when the terminal returns.
- In raw mode, bytes pass between the guest and the socket unchanged, with no DTR gate.

(benchmarking-the-core-as-wasm)=
## Headless WebAssembly benchmarking

For building and running the frontend-free `wasm32-wasip1` `copperline-bench`
benchmark under `wasmtime`, see
[Testing and diagnostics](../internals/testing.md#frontend-and-netplay-smoke-checks).
