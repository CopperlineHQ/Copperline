# Headless and scripted execution

Copperline runs without a window for continuous integration, regression
testing and scripted capture. A run that schedules a screenshot, screenshot
expectation, frame dump, GIF clip or `--coverage` file, or that waits for a
`--run` program's return code with `--exit-on-return`, opens no window,
needs no display server, and runs unthrottled; the emulated result is the
same as a windowed run's. Other scheduled work (`--save-state-after`,
`--audio-wav`, `--record-input`, the scripted-input flags) does not make a
run headless by itself: add a capture flag to end the run.
`--warp-boot` and `--warp-until` only affect windowed sessions, since a
capture run is already unthrottled from the start.

To watch and drive an interactive session where there is no window server,
for example over SSH, see [Terminal display](terminal.md). To play remotely
with sound and gamepads, see [Streaming to Moonlight](moonlight.md).

Physical floppy drives attached through [FluxBridge](fluxbridge.md) require
wall-clock pacing. For repeatable captures, use image-backed media, a fixed
RTC seed when a clock is fitted, and repeatable inputs. Live networking,
serial or audio input, and changing host files also affect replay; see the
[host boundary](../internals/architecture.md#determinism-and-the-host-boundary).

## Capturing screenshots

To emulate for 30 emulated seconds, save the display as a PNG, and exit:

```sh
./target/release/copperline --config copperline.example.toml --noaudio \
  --screenshot-after 30 /tmp/out-30s.png
```

Repeat the flag to capture several screenshots in one run:

```sh
./target/release/copperline --config copperline.example.toml --noaudio \
  --screenshot-after 10 /tmp/menu.png \
  --screenshot-after 30 /tmp/level.png \
  --screenshot-after 60 /tmp/boss.png
```

The run exits after the last scheduled capture of any kind: screenshot,
expectation, GIF clip or frame dump. The one exception is a frame dump,
which ends the run as soon as its last frame is written, even when a
screenshot or clip is scheduled later. Schedule those to finish before the
dump does, or use a separate run.

Scheduled screenshots use the deterministic CPU presentation buffer and bypass
window scaling, tint, GPU shaders and bezels. The interactive camera button
captures the displayed output instead (see [Saving screenshots](ui.md#saving-screenshots)).

For pixel verification, add `--native-screenshots`:

```sh
./target/release/copperline --factory --noaudio --native-screenshots \
  --screenshot-after 30 /tmp/native.png
```

This captures the original rendered pixels before TV framing, aspect
correction, filtering, deinterlacing, phosphor persistence or tint. The crop
follows the active playfield's display-window envelope, removing the
surrounding border without trimming black pixels inside the picture.
A standard 320x256 lo-res playfield saves at 320x256; a 640x256 hi-res
playfield at 640x256. Mixed-resolution frames keep the finest programmed
pitch, and finer sprite or Copper detail is retained if collapsing repeated
columns would lose it. Super-hi-res samples remain separate. The crop is
limited to the raster Copperline captures; a frame without a playfield keeps
the full field. RTG output uses the board's native width and height.

Interlaced chipset output saves both fields woven at full height: a
640x512 hi-res laced screen saves at 640x512, each field's lines on
alternate rows. Fields are placed by the long-field flag (LOF), the long
field on the even rows, as the display hardware places them. Software
that alternates its per-field images without reading LOF can start on
either field, so its images may belong in the opposite order on every
pair of fields. When the two fields weave clearly smoother with the
short field on the even rows, and so did each of the three pairs of
fields before them (the same comparison of the lines where the fields
meet, and the same four pairs of evidence, that the window's
deinterlacer uses), the capture is saved in that order instead of
combed one line apart. Otherwise the LOF order is kept, as it is for
blank or ambiguous pictures, for the first few fields after interlace is
switched on, and for moving pictures: motion can make one pair favour
the other order, but does not keep doing so pair after pair. The first
field after interlace is switched on (or after a reset or state load)
has no partner yet and saves on its own. `--expect-screenshot` uses the
same native capture when this flag is present. Frame dumps, GIFs and video recordings retain their
presentation geometry.

(screenshot-expectations)=
## Checking screenshots against expected images

`--expect-screenshot SECS PATH [TOLERANCE]` captures the frame at SECS
exactly as `--screenshot-after` would (the same capture path, so an image
saved by `--screenshot-after` compares pixel for pixel) and compares it with
the PNG at PATH. Repeat the flag for several checks; they schedule alongside
`--screenshot-after` and the run ends after the last capture of either kind:

```sh
./target/release/copperline --config copperline.example.toml --noaudio \
  --expect-screenshot 10 expected/menu.png \
  --expect-screenshot 30 expected/level.png 0.001
```

`TOLERANCE` is optional: a number with a decimal point is the largest
fraction of pixels allowed to differ (`0.001` is 0.1 percent of the frame),
a plain integer is an absolute pixel count (`250`). Without it the images
must match exactly. Only the colour channels are compared.

A failed check prints one line naming the expected image, how many pixels
differ (or the size mismatch) and the bounding box of the differences:

```text
expect-screenshot: expected/level.png: MISMATCH 1204 of 421056 pixels differ (0.286%), bounding box (96,112)-(311,201), tolerance exact; wrote expected/level.actual.png; wrote expected/level.diff.png
```

The captured frame is written next to the expected image as
`<stem>.actual.png`, and for a same-sized mismatch a red-on-black mask of
the differing pixels as `<stem>.diff.png`. A missing expected image fails the
same way but still writes the `.actual.png`, so a new expectation is blessed
by renaming that file into place. A failed check does not cut the run
short: every other scheduled screenshot, state save and input still fires,
and the process exits with status 3 once the run finishes (see
[](#exit-statuses)).

(exit-statuses)=
## Exit statuses

| Status | Meaning |
|---|---|
| 0 | The run completed and every screenshot expectation held |
| 1 | Copperline itself failed: configuration, assets, host errors |
| 3 | At least one `--expect-screenshot` check failed |
| 4 | `--exit-on-return` was given but the guest program had not returned when the run ended |
| 0-255 | The guest program's AmigaDOS return code, with `--exit-on-return` (see [](run.md#exit-on-return)) |

A non-zero guest return code takes precedence over a failed expectation; a
zero one does not hide it (the run still exits 3). A guest that stops the
emulator through the [uaelib trap's](run.md#uaelib-trap) `ExitEmu` ends the
run with status 0, or 3 if an expectation had failed.

## Dumping frame sequences

To capture consecutive frames (useful for debugging animation or beam
synchronization):

```sh
./target/release/copperline --config copperline.example.toml --noaudio \
  --dump-frames /tmp/frames --dump-start 24 --dump-count 120
```

`--dump-frames DIR` needs `--dump-count COUNT`; `--dump-start SECS`
defaults to 0. Frames are saved in DIR as `frame-000000.png`,
`frame-000001.png`, and so on, and the run exits after the last one.

(capturing-gif-clips)=
## Capturing GIF and APNG clips

To write a stretch of the display as an animated GIF or APNG -- the same
clip the window's [Save Clip](ui.md#saving-a-gif-clip) produces, from a
scheduled emulated time instead of the last few seconds:

```sh
./target/release/copperline --config copperline.example.toml --noaudio \
  --gif-after 24 /tmp/intro.gif --gif-seconds 5
```

`--gif-after SECS PATH` starts the clip at SECS emulated seconds. The
file's extension picks its format: a PATH ending in `.png` or `.apng`
writes an animated PNG, anything else a GIF (so `--gif-after 24
/tmp/intro.png` is the APNG of the clip above). The APNG is lossless
whatever the picture's colour count, usually smaller, and plays at up
to 60 frames per second; see [Saving a GIF clip](ui.md#saving-a-gif-clip)
for the trade-offs.
`--gif-seconds N` sets its length (up to 120 seconds) and defaults to
`[recording] clip_seconds` (10); with `clip_seconds = 0` it must be given.
Frames are thinned to `[recording] clip_fps` (25 per second on PAL, 30 on
NTSC by default), presented through the same crop and aspect as a
screenshot, and given delays from the emulated timeline, so the file plays
back at real speed however fast the run went.
The flag repeats to bracket several moments in one run; each clip is its
own file. A run ends when every scheduled capture has finished, whichever
kind comes last: a clip that completes early keeps running for a later
`--screenshot-after`, and a finished screenshot schedule waits for a clip
that is still recording. A clip has no audio track; record the run's
sound with `--audio-wav`.

Timestamps are absolute like every other scheduled flag, so the capture
composes with `--load-state`, `--script` and the scheduled-input flags:
resuming a 120 s state, `--gif-after 125 clip.gif` starts five seconds
in. Because frames are taken on the emulated timeline, the same run
produces a byte-identical clip every time. `--gif-after` cannot be combined
with `--benchmark-until`, `--gdb`, `--control`, or netplay.

(save-states-headless)=
## Save states in headless runs

Save states allow fast iteration by skipping lengthy boot and loading sequences:

```sh
# Create a snapshot at 120 emulated seconds:
./target/release/copperline --config copperline.example.toml --noaudio \
  --save-state-after 120 /tmp/snapshot-120s.clstate \
  --screenshot-after 121 /tmp/marker.png

# Resume from snapshot to capture output at 125 seconds:
./target/release/copperline --config copperline.example.toml --noaudio \
  --load-state /tmp/snapshot-120s.clstate \
  --screenshot-after 125 /tmp/scene.png
```

`--save-state-after` repeats, and the run keeps going after each save; it
needs a capture flag (here the marker screenshot) to run headless and end.
After `--load-state`, every scheduled timestamp stays absolute on the
original emulated timeline: resuming a 120 s state, `--press-after 130 ...`
fires ten seconds in, and anything scheduled before 120 s has already
passed.

A state written by `--save-state-after` carries the same metadata card as
one saved from the window: a thumbnail of the display at the save
(rendered by the display path `capture.screenshot` uses, so it matches a
screenshot of the same frame), the emulated and wall-clock save times, a
machine summary, and the media names. Read it without a session:

```sh
copperline-ctl state-info /tmp/snapshot-120s.clstate --thumbnail /tmp/at120.png
```

prints the card as JSON and writes the thumbnail PNG (see the
[control protocol reference](../debugger/control.md#state-snapshot-files)).

## Guest code coverage

`--run PROG --coverage FILE` counts every instruction the program retires
from its first instruction to its exit and writes lcov line/function
coverage to FILE. On its own it is a capture run that ends with the program;
with `--screenshot-after` it ends with the last screenshot instead:

```sh
./target/release/copperline --factory --noaudio \
  --run build/hello --coverage build/lcov.info \
  --coverage-source-map /build/src=$PWD/src
```

The program's own debug information (`-g`, or vasm `-linedebug`; a
`PROG.elf` beside it is picked up) supplies the source lines.
`--coverage-source-map FROM=TO` rewrites a source path prefix in the
output and can be repeated. See
[Guest code coverage](../debugger/profiling.md#guest-coverage).

## Scripted input events

Keyboard, mouse, controller and media events can be scheduled at emulated
timestamps. Every flag repeats:

| Flag | Description |
|---|---|
| `--press-after SECS KEY` | Press and release a key (100 ms hold) |
| `--key-after SECS KEY MS` | Hold a key for MS milliseconds |
| `--type-after SECS TEXT` | Type TEXT on the US Amiga keyboard from SECS, one key every 100 ms ([below](#typing-text)) |
| `--click-after SECS BTN MS [PORT]` | Hold mouse button `left`, `right` or `middle` for MS (default port 1) |
| `--joy-after SECS BTN MS [PORT]` | Hold a joystick/CD32-pad control for MS on port 1-4 (default port 2; 3 and 4 are the parallel-port adapter's sockets) |
| `--mouse-after SECS DX DY [PORT]` | Move the mouse by a relative delta (DX, DY) (default port 1) |
| `--mouse-to-after SECS X Y [PORT]` | Steer the sprite 0 pointer to pixel (X, Y) of a `--screenshot-after` capture ([below](#pointing-at-the-screen)) (default port 1) |
| `--pot-after SECS X Y [PORT]` | Set an analogue paddle/pot position, 0-255 per axis (default port 2) |
| `--pen-after SECS X Y [PORT]` | Hold the light pen over pixel (X, Y) of a `--screenshot-after` capture, as `--mouse-to-after` takes; a negative coordinate lifts it off (default: the port with the pen) |
| `--insert-disk-after SECS DFN PATH` | Insert a disk image into `df0`..`df3` |
| `--defer-disk-insert SECS DFN` | Start with DFN empty and insert its configured disk at SECS |
| `--eject-disk-after SECS DFN` | Eject the disk in DFN at SECS, leaving the drive empty ([below](#ejecting-floppy-disks)) |
| `--insert-cd-after SECS PATH` | Swap the CD image (`.cue`, `.iso`, `.nrg`, `.chd`), or the disc in a host CD/DVD drive (`D:`, `/dev/sr0`; see [Host CD and DVD drives](host-cd.md)), into the machine's CD drive |
| `--freeze-after SECS` | Press the fitted freezer cartridge's button at SECS |
| `--expect-screenshot SECS PATH [TOLERANCE]` | Compare the frame at SECS with a PNG ([above](#screenshot-expectations)) |
| `--script FILE` | Read scripted-input directives from FILE ([below](#input-recording-and-script-files)) |
| `--record-input PATH` | Record input for the whole run and write it as a script to PATH on exit |

KEY is a raw key code in decimal, `0x45` or `$45` form, or a name:
letters, digits, `space`, `return`, `tab`, `esc`, `del`, `backspace`, `help`,
`up`/`down`/`left`/`right`, `f1`-`f10`, `shift`/`lshift`/`rshift`, `caps`,
`ctrl`, `lalt`/`ralt`, `lami`/`rami`, the punctuation keys `grave`, `minus`,
`equal`, `backslash`, `lbracket`, `rbracket`, `semicolon`, `quote`, `comma`,
`period` and `slash`, and the keypad's `kp0`-`kp9`, `kpperiod`, `kpenter`,
`kpminus`, `kpplus`, `kpstar`, `kpslash`, `kplparen` and `kprparen`. Names
ignore case, and `-` and `_` in them. A digit names
that digit's key, so `0` is the zero key; write raw key code 0 as `0x00`. The
`--joy-after` controls are `up`, `down`, `left`, `right`, `red` (or `fire`),
`blue`, and the CD32 pad's `green`, `yellow`, `play`, `rwd` and `ffw`.

(typing-text)=
### Typing text

`--type-after SECS TEXT` turns a host string into the key presses a person
would make on a US Amiga keyboard: letters, digits and the punctuation on
the key caps, with Shift held for upper case and shifted symbols. `\n` is
Return, `\t` Tab, `\e` Esc, `\b` Backspace, and `\\` a literal backslash;
characters the US keymap has no key for are an error. Keys are paced in
emulated time (each held 50 ms, one key every 100 ms, Shift 20 ms ahead of
the key it qualifies), a rate the keyboard MCU's ten-event type-ahead buffer
and the guest's keyboard driver keep up with:

```sh
./target/release/copperline --config workbench.toml --noaudio \
  --type-after 40 "dir df0:\n" \
  --screenshot-after 45 /tmp/listing.png
```

The text expands into ordinary scheduled key events, so it composes with
`--press-after`, is recorded by `--record-input` as the individual keys,
keeps its absolute timestamps under `--load-state`, and is available in
[script files](#input-recording-and-script-files) as `type SECS TEXT`. The
same typing queue serves the control protocol's `input.type` and the
window's *Paste as Keystrokes* action (`Cmd+Shift+V` / `Alt+Shift+V`, see
[](ui.md)). Interactive paste can use the guest's default keymap.
Scripted typing and `input.type` always use the US layout.

(pointing-at-the-screen)=
### Pointing at the screen

`--mouse-to-after` and `--pen-after` take a position you can read straight
off a `--screenshot-after` PNG: X and Y are pixels of that capture, framed
as the run's `[video] overscan` and TV centre frame it (the default
capture, not the `--native-screenshots` crop). Copperline maps the pixel
back through the capture's framing to the rendered field before acting on
it, so a target waits until the first frame has been presented. The
control protocol's `input.mouse_to` and `input.pen` instead take the
coordinates of its own `capture.screenshot`, which is the unframed field.

The Amiga mouse reports relative motion only, so `--mouse-to-after` steers:
it feeds mouse counts, watches where the hardware draws sprite 0 (the
pointer), and corrects until the pointer lands within 2 pixels of the
target. Software reads the mouse at vertical blank and moves the pointer
in the next field, so each correction takes about two fields; a target
across the screen typically arrives in 10 to 25 fields. Targets run one at
a time in timestamp order, and one the pointer cannot reach within 60
fields (or that it settles short of) logs a warning. A guest that draws
its pointer into a bitplane rather than with sprite 0, or a display taken
over by an RTG board, has no pointer to watch, and the target is dropped
with a warning.

A light pen (`[input] port1`/`port2 = "lightpen"`) is positioned with
`--pen-after` and its tip switch / trigger is the port's `red` button in
`--joy-after` (or `left` in `--click-after`): `--pen-after 5 320 128
--joy-after 5.5 red 200 2` holds the pen over pixel (320, 128) and presses it
half a second later. The pulse only reaches Agnus from the port the board
wires to `LP` (port 2 on every Amiga after the A1000). Joysticks in the
parallel-port four-player adapter (`--parallel joystick-adapter`) are ports
`3` and `4` in `--joy-after`'s trailing PORT token.

`--freeze-after` requires an enabled cartridge (`--cartridge MODEL` or
`[cartridge] model`, see [Configuration](configuration.md#freezer-cartridge)).
Later `--screenshot-after` captures show the monitor screen, and a
`--save-state-after` snapshot taken inside the monitor resumes inside it.
Input recordings store freeze events as `freeze-after SECS`.

(ejecting-floppy-disks)=
### Ejecting floppy disks

`--eject-disk-after SECS DFN` takes the disk out of `df0`..`df3` at SECS and
leaves the drive empty, exactly as the status bar's eject button does: the
drive latches `/CHNG` low and reports no disk until another one goes in, so
the guest's disk-change polling sees the removal. Writes the guest made to
the image were already saved as each track was written, so an eject loses
nothing. The log records `floppy.dfN ejected`. Ejecting a drive that holds
no disk at that moment logs a warning and the run carries on; naming a drive
that is not connected is refused at startup, as for `--insert-disk-after`
(raise `--floppy-drives` or configure the drive).

If the drive still holds a disk, `--insert-disk-after` starts a swap at
the scheduled time. The Amiga sees an empty drive for two emulated seconds,
then the new disk. To control the interval yourself, schedule an eject
first. Insertion into an empty drive takes effect at the specified time.

Ejects share one schedule with `--insert-disk-after` and
`--defer-disk-insert`, applied in timestamp order, so a removal followed by
a different disk is two flags:

```sh
./target/release/copperline --config a500-2drives.toml --noaudio \
  --eject-disk-after 75 df1 \
  --insert-disk-after 85 df1 other.adf \
  --screenshot-after 95 /tmp/out.png
```

Scripts take `eject-disk-after SECS DFN`, and `--record-input` writes that
line for each eject (status bar or `media.floppy.eject`).

(input-recording-and-script-files)=
### Input scripts and recording

An input script is a text file of directives, one per line, written like
the flags without their leading dashes:

```text
# Automated test script
joy-after 60.0 red 300
key-after 75.0 f1 200
type 80.0 "dir df1:\n"
eject-disk-after 88.0 df1
insert-disk-after 90.0 df1 "disk2.adf"
joy-after 95.0 red 300 1
expect-screenshot 100.0 "expected/level.png" 0.001
freeze-after 120.0
```

The accepted directives are `press-after`, `key-after` (also spelled
`hold-key-after`), `type` (also `type-after`), `click-after`, `joy-after`,
`mouse-after`, `mouse-to-after`, `pot-after`, `pen-after`,
`insert-disk-after`, `defer-disk-insert`, `eject-disk-after`, `insert-cd-after`,
`freeze-after` and `expect-screenshot`, each taking the same arguments as
its flag. Other flags, including `--screenshot-after` and
`--save-state-after`, are not accepted in a script, and a script cannot
include another. Blank lines and lines starting with `#` are ignored, and
double quotes keep a token with spaces (such as a path) together.

Run with `--script`:

```sh
./target/release/copperline --config myconfig.toml --noaudio --cartridge hrtmon \
  --script test.clscript --screenshot-after 125 /tmp/out.png
```

Host clipboard sharing is off unless asked for, windowed or headless (see
`[clipboard]` in [Configuration](configuration.md#clipboard)). Sharing fits
a services board, so it is part of the machine. To replay a recording made
in a window that had sharing on, pass `--clipboard` so the headless machine
matches; a headless run never reads the host clipboard, so the replay stays
deterministic.

To record an interactive session to a script file:

- Press `Cmd+Shift+R` (macOS) or `Alt+Shift+R` (Linux/Windows) in the
  emulator window to start, and again to stop. The script is written as
  `copperline-input-<YYYYMMDDHHMMSS>.clscript` in the recordings folder
  (see [Recording input](ui.md#recording-input)).
- Or launch with `--record-input /tmp/session.clscript`, which records the
  whole run and writes the file on exit.

Mouse motion is recorded as relative `mouse-after` counts. Light-pen moves
are recorded as `pen-after` lines in `--screenshot-after` pixels, so a
replay holds the pen over the same picture position.

Floppy inserts replay with write protection enabled. The recorder omits
changes to the write-protect tab and logs a warning if you toggle it
during recording.

## Battery-backed memory between runs

Two identical runs are only identical if they start from the same
battery-backed memory, and by default some of that memory lives in files
that one run writes and the next reads:

| Memory | Default file | To pin a run |
|---|---|---|
| CDTV bookmark RAM | `cdtv-bookmark.bin`, not used under `--factory` | `--factory`, or `[cd] nvram = ""`, or a scratch file of your own |
| CD32 save EEPROM | `cd32-nvram.bin`, used under `--factory` too | `[cd] nvram` set to a fresh scratch file |
| RP5C01 battery RAM (A3000/A4000) | `battmem.nvram`, used under `--factory` too | `[machine] battmem = ""` |
| Coppersynth settings | `coppersynth.nvram`, not used under `--factory` | `--factory` |
| Hayes modem stored profile | `modem.profile`, not used under `--factory` | `--factory` |

A file named in the configuration is always used, so a test that wants a
particular starting state can supply one and delete it afterwards.

## Setting a deterministic real-time clock (RTC)

To test date- and time-dependent guest software, seed the RTC with a fixed timestamp:

```sh
# Set RTC to 2005-03-18 01:58:29 UTC (Unix timestamp 1111111109):
./target/release/copperline --config test.toml --noaudio \
  --rtc-time 1111111109 \
  --screenshot-after 45 /tmp/clock.png
```

`--rtc-time` takes Unix seconds or `"YYYY-MM-DD HH:MM[:SS]"` and fits a
battery clock if the machine has none. The clock then ticks in emulated
time, so every run boots to the same moment. Use `--rtc-frozen` to hold
the RTC at the seed without advancing. Kickstart 2.0 and later load the
system time from the battery clock at boot; Kickstart 1.3 needs
`SetClock LOAD` in the startup-sequence. A
[control protocol](../debugger/control.md) session can also read, move,
freeze and resume the clock mid-run with `rtc.get` and `rtc.set`.

## Audio capture and stem separation

- `--noaudio`: Run silently.
- `--audio-wav PATH`: Write the mixed stereo output to a 32-bit float
  44.1 kHz WAV file in emulated time, instead of playing it.
- `--audio-stems DIR --audio-stems-mode LIST`: Write separate WAV stems into
  `DIR` instead of playing the output. `--audio-stems` and `--audio-wav`
  cannot be combined. Without `--audio-stems-mode`, the list comes from
  `[audio] stem_granularity` in the configuration. `LIST` is a
  comma-separated combination of:
  - `master`: Master mix (`DIR/master.wav`).
  - `source`: Individual audio sources conditionally generated based on configured
    hardware: `DIR/paula.wav` and `DIR/drivesounds.wav` are always created, while
    `DIR/cdda.wav`, `DIR/mt32.wav`, `DIR/coppersynth.wav`, `DIR/toccata.wav`, and
    `DIR/mhi.wav` depend on the configuration and compiled features. With
    `--load-state`, additional source files are created because the restored
    machine may have different hardware; unused sources produce silent files.
  - `channel`: Individual physical hardware channels (`DIR/paula-0.wav` through `DIR/paula-3.wav`).
- `--profile-live-audio SECS`: Run a windowless Paula-to-host-audio
  profiling workload for SECS seconds and exit; combine it with
  `COPPERLINE_AUDIO_PROFILE=1` for live-audio counters (see
  [Peripherals](../internals/peripherals.md)).

## Benchmarking CPU performance

Measure host emulation throughput without a window:

```sh
./target/release/copperline --config demo.toml --benchmark-until 30
```

The emulator runs unthrottled until the absolute emulated time 30 s (after
`--load-state`, the target must lie beyond the state's own time), then
reports the emulated and host time taken, the frame count and rate, the
p50/p90/p99/max host time per frame, and every frame that took longer than
20 ms, and exits. Live audio is off unless `--audio` is given.

`--benchmark-until` cannot be combined with scheduled screenshots or
expectations, frame dumps, GIF clips, save-state writes, scheduled input,
scheduled floppy or CD changes, input recording, `--exit-on-return`,
`--profile-live-audio`, `--gdb`, `--gdb-gui`, `--control`, `--control-gui`,
`--terminal`, or netplay.

For a smaller executable that measures only the core, or the core plus CPU
rendering, build the standalone benchmark:

```sh
cargo build --release --locked --no-default-features --features bench-bin --bin copperline-bench
./target/release/copperline-bench --config tools/performance/a500-pal.toml \
  --rom assets/aros/aros-amiga-m68k-rom.bin --ext assets/aros/aros-amiga-m68k-ext.bin \
  --seconds 30 --render
```

Omit `--render` to measure core execution alone. Unlike `--benchmark-until`,
`--seconds` is a duration. The tracked configuration freezes the RTC and uses
the bundled AROS pair with no disk. The [CI performance gate](../internals/jit-performance.md#ci-aros-performance-gate)
compares these workloads against a pinned source revision using alternating
trials on one host. It does not include GPU presentation or live audio.

To measure real-time behaviour instead of throughput, `COPPERLINE_HEADLESS_PACED=1`
paces a windowless capture run (`--screenshot-after`, `--exit-on-return` and
the like) to the wall clock exactly as the window does, sleeping each frame
until real time catches up. Scheduled captures and input still fire on
emulated time. Together with `COPPERLINE_REAL_PACING_PROFILE=1` it shows how a
configuration holds real time on this host, and it is how `[cpu] speed =
"fastest"` can be watched adapting without a window (an unpaced headless run
stays at `clock_mhz`). It only changes host timing, except under `[cpu] speed
= "fastest"`, where pacing moves the JIT clock and supplies the
spare-time CPU bursts.

## Automated compatibility testing (vAmigaTS)

Copperline includes a test runner for the [vAmigaTS](https://github.com/dirkwhoffmann/vAmigaTS)
test suite:

```sh
COPPERLINE_VAMIGATS_DIR=/path/to/vAmigaTS \
COPPERLINE_VAMIGATS_KICK13=/path/to/kick13.rom \
COPPERLINE_VAMIGATS_FILTER=bbusy0 \
cargo test --release --test vamiga_ts -- --ignored --nocapture
```

Each case is one of the suite's RetroShell scripts (`<name>.retrosh`),
and the runner builds the machine that script describes: the vAmiga
setup (`A500_OCS_1MB`, `A500_ECS_1MB`, `A500_PLUS_1MB`, `A1200_2MB`),
the CPU revision, `mem set SLOW_RAM`, `amiga set VIDEO_FORMAT NTSC`,
extra drives (`dfN connect`), and joystick, mouse and keyboard input at
the script's own times. The screenshot is taken when the script takes
its own, which is the sum of its `wait` lines.

Test options:

- `COPPERLINE_VAMIGATS_FILTER=TEXT`: Run only the cases whose name contains TEXT.
- `COPPERLINE_VAMIGATS_LIMIT=N`: Maximum tests to run.
- `COPPERLINE_VAMIGATS_JOBS=N`: Run N cases at a time (default 1). The
  core is deterministic and each case owns its output files, so the
  result does not depend on N.
- `COPPERLINE_VAMIGATS_SECONDS=SECS`: Screenshot time for every case,
  overriding each case's own (default 9 s for a script with no wait).
- `COPPERLINE_VAMIGATS_OUT=DIR`: Directory to save test screenshots.
- `COPPERLINE_VAMIGATS_BASELINE=DIR`: Baseline directory for automated PNG comparison.
- `COPPERLINE_VAMIGATS_SHIPPED_REFS=1`: Use the vAmiga reference dump
  the suite ships beside each script (`<name>.raw`), copied to
  `<case>.vamiga.raw` in the output directory. No vAmiga build is needed.
- `COPPERLINE_VAMIGATS_VAMIGA=PATH`: Generate the reference instead, by
  running a local `VAHeadless` binary on a script that mirrors the case
  (collision detection is always switched on in it). A case's
  `screenshot set cutout` is applied to the generated dump, so it scores
  the same region as the shipped one. Not together with
  `COPPERLINE_VAMIGATS_SHIPPED_REFS`.
- `COPPERLINE_VAMIGATS_VAMIGA_SETUP=SETUP`: Machine setup for every
  reference run, instead of the one each case's script names.

### Scoring a sweep

Set `COPPERLINE_SHOT_RAW=1` for a sweep so each screenshot is the raw
716x570 framebuffer, which lines up with vAmiga's 716x285 dump, and pick
a reference source:

```sh
COPPERLINE_VAMIGATS_DIR=/path/to/vAmigaTS \
COPPERLINE_VAMIGATS_OUT=/path/to/out \
COPPERLINE_VAMIGATS_SHIPPED_REFS=1 COPPERLINE_VAMIGATS_JOBS=8 \
COPPERLINE_SHOT_RAW=1 \
cargo test --release --test vamiga_ts run_vamiga_ts_adf_screenshots -- --ignored --nocapture

python3 tools/vamigats-compare.py /path/to/out          # differing pixels per case, worst first
python3 tools/vamigats-analyze.py /path/to/out          # the same with a divergence class (needs numpy and Pillow)
python3 tools/vamigats-diffview.py /path/to/out/Agnus/Copper/lc/lc1 lc1.png lc1_ocs
```

The tools work two things out from each dump before comparing
(`tools/vamigats_ref.py`). vAmiga paints a grey checkerboard over
everything outside a script's `screenshot set cutout` box, which is how
a test's author masks a region that is not stable, and below the end of
an NTSC frame; that area is not scored. And the dumps come in two
colour encodings depending on the vAmiga build that recorded them, a
linear one and a gamma-curved one that also crushes the darkest shades
to black; each case is scored under the encoding that fits it.

A score is a count of pixels that differ from vAmiga, not from an
Amiga. Where the suite ships a photograph of the test on real hardware
(`*_A500_ECS.jpeg`, `*_A500_plus.jpeg`, `*_A1200.jpeg`), the photograph
decides, and in several AGA and ECS Denise cases it sides against the
dump. A super-hires dump also records only every other 35 ns pixel.

### Self-checking CPU tests

Some CPU tests ship no script and no reference picture. Each measures
something (an exception stack frame, the registers after an address
error, a trace sequence), compares it with the values recorded on real
machines, and paints the verdict as the background colour. A second
test runs each of them on every CPU it carries expected values for (a
68000, a 68010 and a 68EC020; the 68020-only tests run on the 68EC020
alone) and reads the verdict back:

```sh
COPPERLINE_VAMIGATS_DIR=/path/to/vAmigaTS \
COPPERLINE_VAMIGATS_OUT=/path/to/out COPPERLINE_VAMIGATS_JOBS=8 \
cargo test --release --test vamiga_ts run_vamiga_ts_cpu_self_checks -- --ignored --nocapture
```

It writes `selfcheck.tsv` to the output directory, one
`name<TAB>cpu<TAB>verdict` line per run, where the verdict is `pass`,
`fail`, `no-exception` (the instruction under test did not fault, which
is the right answer for a data access to an odd address on a 68020) or
`wrong-exception`. `COPPERLINE_VAMIGATS_SELFCHECK_BASELINE=FILE` names
an earlier `selfcheck.tsv`; the test then fails if a run that passed
there no longer does. `COPPERLINE_VAMIGATS_FILTER` and
`COPPERLINE_VAMIGATS_JOBS` apply as above.

## Importing a WinUAE state

`--load-uss scene.uss` derives the CPU, chipset and memory from a WinUAE
AmigaStateFile, verifies the configured ROM, and skips one reconstructed
frame. Scheduled times start on Copperline's new timeline. See
[WinUAE state import](winuae-state.md) for commands, supported chunks and
limits on using these states for frame profiling.

## Debugging headless runs

These interfaces are documented with the debugger:

- The `COPPERLINE_DBG_*` environment variables add breakpoints,
  watchpoints, instruction traces, Copper-list dumps and per-hit
  screenshots to any run without changing its timeline
  ([Headless debugger](../debugger/headless.md)).
- `--waveform PATH` with `--wave-trigger`, `--wave-duration` and
  `--wave-signals` writes a VCD chip-signal trace for GTKWave
  ([Waveform export](../debugger/waveform.md)).
- `--control ADDR` runs the machine under the JSON-RPC
  [control protocol](../debugger/control.md), and `--gdb ADDR` under a
  [GDB remote stub](../debugger/gdb.md). Each owns the run loop, so neither
  combines with the scheduled capture and input flags; use the protocol's
  own capture, state and input methods instead.
