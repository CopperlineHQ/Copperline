(video-slot)=
# Video Toaster 4000 and Video Flyer

Copperline emulates a **NewTek Video Toaster 4000** in the Amiga 4000's video
slot, along with an optional **NewTek Video Toaster Flyer** Zorro II card and
companion clip-conversion tools (`flyerclip` and `flyer-convert`).

```{note}
The NewTek Video Toaster software, Kickstart ROM, and Flyer support files are
copyrighted third-party software and are not included with Copperline. Clip
recording into the Flyer, SMPTE time code, and the TBC module are not emulated
yet; playback, cutting (Process Clip), and clip import/export are supported.
```

## Quick configuration

```toml
[machine]
profile = "A4000"

[display]
overscan = "smart"
autocrop = true

[video_slot]
card = "toaster"          # "none" (default) or "toaster"
media = "C:/Toaster/Amiga Toaster Files"   # host folder standing in for connectors
# monitors = true         # Preview and Program monitor windows (default true)
# preview_overlay = false # switcher interface over Preview (default false)
# volume = "ToasterFiles" # also mount media in the Amiga as ToasterFiles:
# flyer = false           # also fit a Video Flyer (needs card = "toaster")
# converter = true        # with a Flyer, open the clip converter window too
```

`card = "toaster"` fits the card in the A4000's video slot, watching the
digital RGB output line by line and answering on the parallel port as the real
hardware does. While fitted, the card supplies genlock sync (see `[chipset]
genlock` in [Configuration](configuration.md)).

The Toaster switcher's own screen is an NTSC overscan display taller and wider
than standard TV framing, so the default TV crop cuts off the bottom AUTO/TAKE
row and left edge. Setting `[display] overscan = "smart"` with `autocrop = true`
(or toggling **Video Settings -> Framing** and **Autocrop** live) reveals the
full switcher screen.

## Media folder and video inputs

`media` is the host directory standing in for the card's physical connectors
(default: `Amiga Toaster Files` inside Copperline's data folder). Copperline
creates these subfolders on first use:

| Subfolder | Role |
|---|---|
| `Input 1` .. `Input 4` | Video files or still images (PNG, JPEG, BMP) fed into each switcher input. Multiple files play sequentially in name order and loop (stills hold for 5 emulated seconds); an empty folder is an unplugged input. |
| `Output` | Program output recordings (MP4 or lossless AVI). |
| `Flyer` | Video Flyer SCSI drives (`Flyer/FA0`, `Flyer/FB0`, ...). |

Changes to the input folders are picked up while the machine runs. Video files
are decoded in emulated time via `ffmpeg` (looked up via `COPPERLINE_FFMPEG`,
then `ffmpeg` inside the media folder, beside Copperline, on `PATH`, or in
standard package-manager directories; see [MP4 recordings](ui.md#recording-mp4)),
so output is deterministic across fast and slow hosts, headless or windowed.

Each input video's audio follows the switcher: whatever is on **Program** is
mixed proportionally into Copperline's sound output and Program recordings
(dissolves crossfade audio, wipes mix by area, framestores and mattes are
silent). Until the switcher initializes the card after boot, both outputs stay
black and silent and input folders are not read.

Setting `volume = "ToasterFiles"` also mounts the `media` folder inside the
Amiga as a non-booting volume (like `[[filesys]]`), letting the Toaster load
framestores from the input folders, save to `Output`, and run the optional
ARexx control link.

## Preview and Program monitors

With `monitors = true` (the default), Copperline opens dedicated **Preview**
and **Program** studio-monitor windows. Closing a monitor window hides it;
**Recording -> Show Toaster Monitors** brings both back.

The studio monitors' front-panel controls work like hardware:

- **POWER:** Switches the CRT on or off (with simulated degauss thump/hum on
  power-on and beam collapse on power-off; heard only on host speakers, never
  in recordings or WAV captures). Recording continues even with the monitor off.
- **APERTURE, BRIGHT, CHROMA, PHASE, CONTRAST:** Adjust peaking, black level,
  saturation, hue, and gain on that monitor window only. **RESET** restores
  pass-through presets (lamp lit when at presets).
- **VOL:** On Program, adjusts host speaker volume for the card's sound
  (recordings stay unaffected). On Preview, displays level only.
- **BLUE ONLY, UNDER SCAN, H-V DELAY:** Standard studio monitor test modes.
  **INPUT A** is the card; **INPUT B/C** are unconnected. **ANALOG/DIGITAL**
  only lights.

Per-monitor settings save to `.copperline/monitors.json` inside `media`. You
can replace the bezel artwork by placing `monitor-program.png`,
`monitor-preview.png`, or `monitor.png` in `media` (custom artwork disables the
interactive front panel).

`preview_overlay = true` lets the switcher draw its interface over the Preview
output for a classic single-monitor setup; it defaults to `false` because the
Amiga display already has its own window.

### Recording Program output

In the **Program** window, click **REC** (or press `R`) or use
**Recording -> Record Toaster Program** to record picture and sound into
`Output`. Click **SETUP** beside **REC** to configure:

- **Format:** MP4 (H.264 square pixels + AAC audio, default) or lossless AVI.
- **MP4 quality:** Standard (CRF 18, 192 kb/s) or High (CRF 12, 320 kb/s).
- **Open Output folder** button.

MP4 recordings capture to a temporary AVI first and transcode via `ffmpeg` on
stop (the button shows `SAVING` until finished; if `ffmpeg` is unavailable or
fails, the AVI is preserved). Recording settings persist in
`.copperline/recording.json`.

## AmigaOS assigns and effect sounds

The Toaster software expects the standard assigns added by NewTek's installer
in `S:User-Startup`:

```text
Assign Toaster: <path-to-NewTek>
Assign REXX: Toaster:Arexx ADD
Assign HIIP: Toaster:Programs/Hiip_Support
Assign ToasterFonts: Toaster:PSFonts
```

**Effect sounds:** Some transitions (such as Shatter, Falling Sheep, or Camera
Iris) play 8SVX samples through Paula, which Copperline mixes into host audio
and recordings. NewTek's switcher disables these sounds whenever a Flyer is
present, so with `flyer = true` they stay silent just as on real hardware.

## ARexx and MCP automation link

With `volume` set and `S:Copperline-Link.rexx` (from `assets/toaster/`)
started in `S:User-Startup`:

```text
Run >NIL: SYS:Rexxc/RX S:Copperline-Link.rexx
```

an MCP client connected to `copperline-ctl --mcp` can drive the Toaster
software directly by dropping ARexx jobs into `.copperline` inside `media`.
See [Control protocol](../debugger/control.md#mcp-server) for the
`toaster_switcher`, `toaster_project`, `toaster_program`, `toaster_rexx`,
`toaster_status`, `toaster_capture`, `toaster_record`, `toaster_input`, and
Flyer clip (`flyer_import`, `flyer_export`, `flyer_list`) tools.

```{warning}
Any ARexx script that registers the switcher's or editor's ARexx function host
with `addlib` must release it with `remlib` when done; leaving them registered
intercepts Character Generator macros and hangs them. The provided link script
handles this automatically per job.
```

## Video Flyer

Setting `flyer = true` (alongside `card = "toaster"`) fits a NewTek Video
Toaster Flyer Zorro II card (manufacturer 2191, product 0) that plays clips
into Toaster inputs 3 and 4. At boot, `FlyerInit` downloads the Flyer firmware
and chip files from `NewTek:Programs/Flyer_Support` and reports "Okay". A
typical `S:Toaster-Auto` or `S:User-Startup` runs
`NewTek:Programs/System_Support/c/FlyerInit` before
`rx Toaster:Programs/StartToaster`.

### Flyer drives (`Flyer/FA0`, ...)

Each Flyer SCSI bus/unit maps to a folder under `media/Flyer/`: `FA0` (bus A,
unit 0, created automatically) plus `FB0`, `FC0`, and so on whenever those
folders exist. A `.flyervol` file inside a drive folder sets its Amiga volume
name (otherwise `FlyerA0`, `FlyerB0`, ...). Copying
`NewTek/Programs/System_Support/Devs/DOSDrivers/FA0` into `DEVS:DOSDrivers`
mounts the drive as `FlyerA0:`.

- Clips added to the folder on the host appear the next time the Grazer lists
  the drive.
- Clips are read-only from the Amiga (existing clips cannot be overwritten or
  deleted, though Process Clip writes new clips). Crouton icons (`.I`) and
  other ordinary files are written directly into the folder; filenames starting
  with `.`, containing `\`, or naming reserved Windows devices are refused.

### Playing, jogging, and cutting clips

- **Projects & croutons:** Add clips from the Grazer or via Editor ARexx
  (`CROUTONLOAD('FlyerA0:movie.clip')`). Generate crouton thumbnails with
  `MAKEICON` or the Flyer controls (writes `movie.clip.I`). Playing a project
  (`PROJECTPLAY`) or single clip (`CROUTONRUN`/`CROUTONSTOP`) routes channels A
  and B onto Toaster inputs 3 and 4 with full transitions, in/out points,
  volume, pan, attack/decay, and audio envelopes.
- **Audio:** The Flyer's 8-channel mixer (735 samples/field, ~44.056 kHz,
  video-locked) feeds emulator audio and Program recordings. Any input folder
  channel currently taken over by Flyer playback is muted.
- **Jog & shuttle:** Dragging in/out sliders, jogging with mouse or arrow keys
  (`Shift` for 30 frames), or using shuttle arrows steps through clips a colour
  frame at a time with frame-accurate audio scrubbing.
- **Process Clip:** Mark in/out segments, pick picture/sound/both, and click
  **Perform** to write new cut clips (aligned to whole colour frames) with
  icons. Destructive cuts move the original file into a `Trash` folder beside
  the drive folders rather than deleting it permanently.
- **Performance:** Worker threads decode Flyer clips ahead of time so output is
  identical regardless of host speed. Enabling `[cpu] jit = true` works
  correctly, though Flyer playback is dominated by chip-bus and CIA accesses
  that run at precise chipset speed.

## Converting clips (`flyerclip` and `flyer-convert`)

Source builds produce two utilities for converting between standard video files
and VTASC-coded Flyer `.clip` files (752 × 480 NTSC composite fields at
59.94 fields/s, 16-bit stereo audio at 44.056 kHz; see
`crates/flyerclip/FORMAT.md` for the container specification):

### Command line (`flyerclip`)

```sh
flyerclip import movie.mp4       # writes movie.clip into Flyer/FA0
flyerclip export movie.clip      # writes movie.mp4 beside it
flyerclip info movie.clip        # prints clip metadata
```

Useful options: `--hq5` / `--hq6` (higher per-field bitrate budget),
`--no-audio`, and `--seconds N` (stop early). Dropping a file onto the binary
selects import or export automatically. Both tools rely on `ffmpeg` for
decoding and encoding; anamorphic sources are squared and fitted to 4:3 with
3:2 pulldown for 24 fps film and per-field sampling for interlaced/60 fps video.

### Graphical converter (`flyer-convert`)

```sh
flyer-convert [--media DIR] [FILE|FOLDER...]
```

When `flyer = true` and `converter = true` (default), windowed Copperline
launches `flyer-convert` automatically pointed at `media`. Drop video files,
stills, folders, or numbered image sequences onto it (or use **Add Files** /
**Add Folder**), pick target Flyer drive, quality (`Standard`/`HQ5`/`HQ6`),
motion (`59.94` fields or `29.97` frames), fit mode, still duration/sequence
rate, and audio channels/gain, then click **Convert**. Each converted clip is
written with a `<clip>.I` crouton icon automatically; `.clip` files dropped in
are copied straight across. Settings persist in `flyer-convert.json` beside the
executable.

## Headless captures and diagnostics

Scheduled headless screenshots (`--screenshot-after SECS shot.png`) also write
`shot-preview.png` and `shot-program.png` beside the main capture when a
Toaster is fitted. For internal hardware diagnostics, see
`COPPERLINE_DIAG_TOASTER` and `COPPERLINE_DIAG_FLYER` in
[Testing and diagnostics](../internals/testing.md) and the video-slot internals
in [Video internals](../internals/video.md).
