# Changelog

User-visible changes and upgrade notes for Copperline. New entries go under
**Unreleased** in the same change as the behaviour they describe. Entries
before this changelog was introduced are selected compatibility milestones;
see the [GitHub releases](https://github.com/CopperlineHQ/Copperline/releases)
for the earlier release notes.

## Unreleased

### Added

- Right-click a numbered floppy button in the status bar to toggle write
  protection on the mounted image. A padlock marks protected disks
  ([#1183](https://github.com/CopperlineHQ/Copperline/issues/1183)).
- The browser version runs CD32 discs from CUE, CHD, NRG and ISO images. It
  reads the image from your disk as the drive needs it, so the disc is not
  loaded into memory, and it keeps the CD32's save memory between visits.
  Cue sheets can list WAV and MP3 tracks, and a disc of many files can be
  opened as one ZIP.
- The browser version runs WHDLoad games from their `.lha` or `.zip`
  packages. It asks for the Kickstart ROM a game needs, remembers it, and
  keeps the game's saves between visits.
- The browser version has the desktop's Warp Speed, with an optional limit,
  and its TV shader, alone or with either monitor surround.
- On an upright phone the browser version can put the touch joystick below the
  picture instead of over it.
- The browser version has a **Use AROS** button, which goes back to the
  included AROS ROM after a Kickstart was loaded.

### Changed

- With `[cpu] jit`, reading and writing a hard disk on the A600, A1200 or
  A4000 IDE port takes less host CPU: about a quarter fewer cycles for a
  benchmark of small-file work on an A1200. Emulated timing is unchanged.
- The bundled boot ROM is now [AROS_ROM `afa478e0f5`](https://github.com/CopperlineHQ/AROS_ROM/commit/afa478e0f56951cf792778947765be6b40186d74),
  Copperline ROM 46.15. More CD32 and CDTV discs start and play with it:
  it has the CDTV system interfaces, streams data from the disc faster
  and reads both CD32 pads. Copper lists added by programs, AGA
  scan-doubled screens and classic half-bright palettes also display
  correctly. The mouse no longer accelerates by default.
- The CPU core is now
  [m68k 0.20.0](https://github.com/benletchford/m68k-rs/releases/tag/m68k-v0.20.0).
- The browser version needs about 30% less host CPU per frame: it is now
  built with profile-guided optimisation, and its largest functions are kept
  small enough for Safari to optimise fully. Measured on six titles on an
  Apple M5, by 24% to 38% in Chrome's engine and 30% to 39% in Safari's. The
  download is 6% larger, and the emulated machine is unchanged.
- With `[cpu] jit`, a screen with a Copper colour gradient takes less host
  CPU while a program runs from fast RAM. Emulated timing is unchanged.

### Fixed

- AROS finds the hard disks and CD-ROM drives on the IDE port of an A600 or
  A1200, and boots from them.
- On a 68060, returning from an interrupt or taking an exception no longer
  stalls the CPU when the jump goes far up in memory. With motherboard RAM
  on an A4000, each return from ROM could cost about half a second. This
  came in with 1.5.0.
- On the 68000, the clocks of a register shift now fall before the next
  bus access, as on the real CPU. Loops that poll the beam position with a
  shift see it a few colour clocks differently, and match vAmiga more
  closely.
- A 68040 instruction restarted after a write fault no longer repeats the
  reads and writes it had already completed, and several 68040 and 68060
  FPU exception and rounding errors are corrected.
- A CPU whose bus or address error handler is at an odd address now halts,
  as real hardware does, instead of running on from a bad address.
- With `[cpu] jit`, an interrupt request that a program enables for only a
  few clocks at a time is no longer missed.
- On macOS, a standard Sony DualSense now responds over Bluetooth when
  it sends enhanced reports. Previously it connected but the joystick
  stayed neutral ([#1189](https://github.com/CopperlineHQ/Copperline/issues/1189)).
- After a disc change, an ATAPI CD-ROM drive keeps reporting the medium
  change until the guest issues REQUEST SENSE. It was cleared after
  failing a single command, so a driver could miss it.
- On the A3000 the CPU reads and writes a Chip RAM longword in one bus
  cycle, as on the real board. It took two, so code that uses Chip RAM
  heavily could run at about half speed.
- A 68020 or later CPU takes an extra bus cycle for a Chip RAM word or
  longword that crosses a boundary of the port, and with the instruction
  cache off it fetches a short loop from Chip RAM again on every pass. Both
  were free on the A1200, A4000 and CD32, so such code ran too fast.
- With `[cpu] jit` on, a CPU halted in `STOP` wakes at the next
  interrupt. It could sleep dozens of raster lines past it.
- A CPU halted in `STOP` while an audio channel starts playing wakes at
  the channel's first interrupt instead of a later event.
- The CIA-B TOD clock counts one per raster line from the value software
  loads. Loading it partway down the screen could make it jump by up to
  a frame's worth of lines.
- Clearing the long-frame bit in `VPOSW` with interlace off now gives
  short frames: 312 lines on PAL and 262 on NTSC. The bit was ignored
  and every frame stayed long.
- The WHDLoad support archive is now WHDLoad 21.0. whdload.de replaced
  the previous release, so the game library's download and the
  development fetch script rejected the file.
- The browser version starts in Safari with the Wipr content blocker on.
  It stayed on "loading emulator" forever.

## 1.5.0 - 2026-12-19

### Added

- An experimental Wolf container recipe and a PAL test program for
  streaming Copperline to Moonlight on Linux
  ([#1163](https://github.com/CopperlineHQ/Copperline/issues/1163)).
- The launcher's **Load...** lists up to six recent configurations.
  **Keep current DF0** lets you boot another configuration with the
  mounted floppy and its swap playlist
  ([#1138](https://github.com/CopperlineHQ/Copperline/issues/1138)).
- A seasonal visitor drops by the window's status bar from 1 December
  through 1 January. `COPPERLINE_XMAS=0` keeps him away and
  `COPPERLINE_XMAS=1` previews him at any time of year (see
  docs/guide/ui.md, "Status bar"). Screenshots and recordings never show
  him.

### Changed

- With JIT off, the 68030 now uses its own instruction timings, and
  the 68040 and 68060 account for overlap between integer and
  floating-point operations. The update to
  [m68k 0.19.0](https://github.com/benletchford/m68k-rs/releases/tag/m68k-v0.19.0)
  also lets the JIT compile more indexed memory accesses.
- The bundled boot ROM is now [AROS_ROM `8a2d531c06`](https://github.com/CopperlineHQ/AROS_ROM/commit/8a2d531c062aa985ba9d92c482a34836b8bd54fb).
  Programs start with 92 to 95 KB more free memory on a 1 MB A500 and
  53 KB more on a 2 MB A1200. Boot blocks find low Chip RAM free and
  start with the register values Kickstart gives them, so more disks
  that load to fixed addresses now boot. The screen shown with no
  bootable media is redrawn in hires, with a city skyline at dusk.
- Windows ARM64 release packages now use profile-guided optimisation,
  matching Windows x64, Linux and macOS
  ([#1123](https://github.com/CopperlineHQ/Copperline/issues/1123)).
- The WebAssembly board runtime moves to Wasmtime 36.0.25, which fixes
  RUSTSEC-2026-0691 and RUSTSEC-2026-0693.

### Fixed

- Full overscan keeps the picture steady when a Copper list switches
  between a standard-width playfield and a wider scroller. This fixes
  the sideways jump in Shadows' *Gambling House*
  ([#1157](https://github.com/CopperlineHQ/Copperline/issues/1157)).
- Letter shortcuts and Linux **Input Mapping** follow the host layout.
  On French AZERTY, Alt+Q quits and pressing A to bind a control shows A.
  **Paste as Keystrokes** and the Amiga Keys column use the AmigaOS
  default keymap when available. Existing bindings are unchanged
  ([#1159](https://github.com/CopperlineHQ/Copperline/issues/1159)).
- OCS and ECS now return all ones when the CPU reads a write-only
  custom register on an idle bus. This restores the moving stone letters
  in Magic's *The Dawn of Magic*
  ([#1152](https://github.com/CopperlineHQ/Copperline/issues/1152)).
- AGA wide bitplane fetches that run past the end of a line restart at
  the hardware's left limit on the next one, so the last fetch and its
  modulo are no longer lost. This fixes the corrupted fights in *Super
  Street Fighter II Turbo* on the CD32
  ([#1169](https://github.com/CopperlineHQ/Copperline/issues/1169)).
- Lowering the number of bitplanes partway along a line takes effect
  when Denise next loads its shifters on OCS and ECS, and words already
  fetched for the other planes are kept. This removes the vertical line
  in Prology's *Party Time*
  ([#1164](https://github.com/CopperlineHQ/Copperline/issues/1164)) and
  the stray pixels at the bottom of Alarm's *Broken Dreams*
  ([#1149](https://github.com/CopperlineHQ/Copperline/issues/1149)).
- A bitplane fetch that ECS Agnus carries over from the previous line
  restarts only while the display window is open and bitplane DMA is on.
  This repairs the garbled scroll text in Upfront's *Plastic Passion*
  ([#1165](https://github.com/CopperlineHQ/Copperline/issues/1165)).
- Starting a blit now preserves the previous blit's pending interrupt.
  Crionics' *Total Destruction* now plays the rotating cube sequence
  and reaches the credits ([#1142](https://github.com/CopperlineHQ/Copperline/issues/1142)).
- Sprites now start and stop on the correct scanline when the Copper or CPU
  rewrites their position before the first DMA fetch. This restores the
  sine scroller after the rain in The Silents' *Tropical Sunset*
  ([#1146](https://github.com/CopperlineHQ/Copperline/issues/1146)).
- Floppy drives now sample the head direction when the step pulse ends.
  This fixes a Guru Meditation after the first "Press button" prompt in
  Dual Crew's *Megademo*, where the loader read the boot block instead
  of the first part ([#1125](https://github.com/CopperlineHQ/Copperline/issues/1125)).
- Preparing an unused blitter channel's modulo no longer finishes a
  screen clear early. This fixes flashing horizontal gaps in the rotating
  3D objects in Cryptoburners' *Third Dimension*
  ([#1140](https://github.com/CopperlineHQ/Copperline/issues/1140)).
- On Wayland, the launcher, emulator, Video Toaster monitors and Flyer
  converter now use the installed Copperline desktop entry for their
  taskbar icon ([#1126](https://github.com/CopperlineHQ/Copperline/issues/1126)).
  Standalone players use a per-game ID (see docs/guide/publishing.md).
  The Toaster monitors also show the application icon on X11.
- Submenus that would cover their parent now wait for a click. Moving
  diagonally into an open submenu no longer closes it immediately when
  crossing another row
  ([#1139](https://github.com/CopperlineHQ/Copperline/issues/1139)).

### Compatibility

- Save states keep container version 82, and no chunk changes version.
  This release reads 1.4.0 states and 1.4.0 reads the states it writes.
  That was checked both ways on A500, A1200 (68020, 68030, 68040 and
  68060) and CD32 machines, and on an A1200 with the `[hostsocket]` and
  `[zz9k]` boards.
- A 1.4.0 state resumes under this release's corrected chipset behaviour
  and, on a 68020 or later with the JIT off, its new instruction timings,
  so from the load point on it can play out differently.
- A save state carries its machine's ROM, so a state saved on 1.4.0's
  bundled AROS ROM resumes on that ROM until the machine is started
  afresh. The built-in board firmware that states record is unchanged.
- Netplay still needs the same Copperline build on every peer, so a 1.5.0
  peer cannot play with a 1.4.0 one. RetroArch core states carry the same
  fingerprint, so the 1.5.0 core refuses states saved by the 1.4.0 core;
  load the content afresh and save again.
- No configuration key or command-line option is added, removed or
  renamed, and none changes its default. Letter shortcuts move on host
  layouts that put letters elsewhere than a US keyboard does.
- Several fixes above move emulated events or change what DMA and the CPU
  read: pending blitter interrupts and modulo writes during a blit, sprite
  positions rewritten before the first DMA slot, plane counts lowered
  partway along a line, carried-over ECS and AGA bitplane fetches, OCS and
  ECS reads of write-only registers, the floppy drive's step direction,
  and the 68020 and later CPUs with the JIT off. `--expect-screenshot`
  references and recorded input scripts made with 1.4.0 may need to be
  made again. A machine on the bundled ROM also reaches its boot block at
  a different beam position.

## 1.4.0 - 2026-12-12

### Added

- A **CRT (TV)** shader preset, `[display] shader = "tv"`, shows the window
  the way an Amiga looked on a living-room television through its RF or
  composite output, a less clean picture than the 1084 monitor preset
  ([#1036](https://github.com/CopperlineHQ/Copperline/issues/1036)).
  Detail softens slightly and colour bleeds past its edges, the
  scanlines show in dark areas and swell shut in bright ones, a slot mask
  breaks up the phosphors, and bright areas glow. It draws the same tube
  face as **CRT (1084)**, so both monitor bezels fit it. Pick it from
  *Video Settings -> CRT Shader* or the launcher's *CRT shader* row (see
  docs/guide/configuration.md). `tools/publish-web` accepts `tv` in a
  shared game manifest, and custom WGSL shaders now get the picture's
  width in hi-res pixels in `params2.y`.
- Dragging a file over the emulator window now splits the display into two
  drop zones and lights the one under the pointer
  ([#1033](https://github.com/CopperlineHQ/Copperline/issues/1033)).
  **Insert disk** inserts it as before; **Insert and reset** puts a floppy
  image in DF0: (a CD image in the CD drive) and power-cycles the machine to
  boot from it. A floppy image dropped on a drive's status-bar buttons goes
  straight into that drive, with no chooser. The browser page gets the same
  two zones once a machine is running (see docs/guide/ui.md, "Drag and
  drop").
- The status bar shows which image is in each floppy drive: with the menu
  and panels closed, hover over a numbered disk button, or move keyboard or
  gamepad focus to it, to see the mounted file's name or that the drive is
  empty ([#1103](https://github.com/CopperlineHQ/Copperline/issues/1103)).
  Long names wrap onto further lines there and in the insert and swap
  messages instead of being cut off, and the drive chooser that opens for a
  dropped floppy keeps the beginning and end of each name and shows the
  whole name under the row the pointer or focus is on
  ([#1105](https://github.com/CopperlineHQ/Copperline/issues/1105); see
  docs/guide/ui.md, "Status bar" and "Drag and drop").
- A disc in one of the host's CD or DVD drives can be the disc in the
  emulated machine's CD drive, so original CD32, CDTV and Amiga CD-ROM discs
  play without being copied to an image first
  ([#1006](https://github.com/CopperlineHQ/Copperline/issues/1006)). Name
  the drive the way the host does, `D:` on Windows, `/dev/sr0` on Linux or
  `/dev/disk4` on macOS, anywhere a CD image goes: `[cd] image`, a CD slot
  on `[scsi]`, `[ide]` or `[lide]` (a RIPPLE's ATAPI CD-ROM drive, say),
  `--insert-cd-after`, or a positional argument. `--list-cd-drives` lists
  the host's drives, the launcher's CD page has a **Host CD drive** row, and
  the main menu's new **CD Drive** category puts a drive's disc in during a
  session. No administrator rights are needed on Windows (see
  docs/guide/host-cd.md).
- Host keys can be remapped to other Amiga keys. Copperline reads a host
  key's position, not the symbol the host keymap gives it, so `xmodmap` and
  XKB remaps never reached the Amiga. The new **Amiga Keys** tab of the
  Input Mapping panel, or a `[keyboard]` table in `keymap.toml`, moves a
  host key to another Amiga key or to none: Caps Lock as Ctrl, a home for
  Help or the keypad brackets on a PC keyboard.
- `--press-after`, `--key-after` and script files name the Help,
  punctuation and keypad keys (`help`, `minus`, `kpenter`, `kplparen`, ...).
- `--terminal` passes Insert, Home, End, Page Up and Down, Num Lock,
  Scroll Lock, Print Screen, Pause, Menu, F13-F15 and keypad `=` on to the
  machine instead of dropping them, so a keyboard remap or a controller
  binding can use them as in the window.
- Warp's drop to real-time speed while you hold a key or a mouse button can
  be turned off, with **Warp Settings -> Yield to Input**, the launcher's
  **Warp yields to input** row or `[emulation] warp_input_yield = false`, to
  keep full warp while you click and type. While it is on, the first time
  warp slows for your input after you switch it on, a message on screen says
  so; before, warp seemed to stop working for no reason on a click
  ([#1011](https://github.com/CopperlineHQ/Copperline/issues/1011)).
- Integer scaling is pixel-exact for 31 kHz programmable screen modes
  (DblNTSC, DblPAL, Productivity and the like). They used to be stretched
  onto the display canvas first and only then scaled by a whole number, so
  their pixels came out uneven. The window now draws the mode's picture
  area at its own pixels, a whole number of display pixels per Amiga pixel
  and per line, chosen per axis to keep the 4:3 shape: a DblNTSC 640x400
  screen draws every pixel as a 2x2 block on a 1080p display and as 3x4 on
  4K. A mode taller or wider than the canvas, a monitor bezel, or an open
  menu or panel brings back the stretched picture. Screenshots, frame
  dumps and recordings are unchanged (docs/guide/configuration.md,
  "`[display]`").

### Changed

- The bundled boot ROM now comes from [Copperline's AROS fork](https://github.com/CopperlineHQ/AROS_ROM).
  With no bootable media, it shows a floppy disk and a CD taking turns
  sliding into a drive beneath the Copperline logo. This build also fixes
  user Copper list waits, allows oversized classic Amiga screens to open in
  their requested display mode, keeps a hidden screen title bar out of the
  screen's bitmap and accepts semaphore calls made in supervisor mode.
- Release builds for Linux, macOS and Windows x64 are made with
  profile-guided optimisation and need less host CPU for the same
  emulation. Measured on eight runs of real titles: about a fifth less on
  Linux x86-64 (between 10% and 26% fewer host cycles), about a fifth less
  on an Intel Mac and over a quarter less on Apple Silicon
  (docs/internals/jit-performance.md, "Profile-guided release builds").
  The Windows x64 build is made the same way and has not been measured;
  the Windows ARM64 build is a plain release build, as before.
  The emulated machine is unchanged: a save state from the new build
  matches one from a plain build of the same source in everything but the
  time it was saved. `tools/pgo-build.sh` makes the same build from source
  (docs/guide/getting-started.md, "Profile-guided builds"). The libretro
  cores and the Homebrew formula are built as before.
- The Homebrew formula installs `copperline`, `copperline-ctl` and
  `copperline-import-uae`, the programs every other package ships, and no
  longer builds `flyerclip`, `flyer-convert` or `copperline-net-helper`.
  Each release binary is linked with whole-program optimisation, which
  takes a lot of memory and time; the extra three made a source install
  take over an hour on GitHub's 7 GB macOS runner. The Flyer clip tools
  still come with a source build (docs/guide/getting-started.md).
- The WHDLoad support downloads -- the **Download** buttons on the
  launcher's WHDLoad settings page, `tools/fetch-whdload.sh`, the Homebrew
  formula and the Windows package build -- fetch SKick 3.46 from
  copperline.dev, which hosts the unchanged archive from Aminet, and WHDLoad
  from `www.whdload.de`, because the bare `whdload.de` address had begun
  answering with HTTP 502. Both archives are checked against the same
  SHA-256 sums as before (docs/guide/whdload.md, "WHDLoad support
  archives").
- A video recording started on an RTG screen is recorded at the board's own
  resolution, one pixel of the file for each pixel of the board. Recordings
  were always the size of the Amiga display capture (716x537, or 716x570
  with square pixels), so an RTG screen was resampled onto it at a
  fractional scale: a 640x480 desktop repeated every ninth row and column,
  larger modes lost rows and columns, and one-pixel text came out with
  uneven strokes. The size is now set by the picture on show when recording
  starts. A switch partway through, to another RTG mode or to the Amiga
  display, is scaled to fit that size, with black bars where the shapes
  differ. Its MP4 is not doubled in size as one of the Amiga display is, so
  a large desktop stays within what common players decode (docs/guide/ui.md,
  "Recording video"). Contributed by LIV2.
- In the window, an RTG screen that is not changing costs the emulation
  thread next to nothing to show, and a video recording scales, compresses
  and writes its frames on a background thread. The emulation thread used to
  rebuild a still RTG picture every field (0.35 ms a field for a 640x480
  Z3660 screen on an Apple M5) and to wait for every recorded frame to be
  drawn and written (151 ms of its time over a 95-frame recording, now
  3.3 ms). Stopping a recording finishes the frames and audio still queued
  before it closes the AVI, which holds the same frames and sound as before.
- Attached sprite pairs, which give a sprite 15 colours, take much less host
  work to draw: each pair is expanded once per row instead of being looked
  up again for every pixel. In a sprite-heavy scene of Turrican this cut
  host time by 24-28% on the precise A500 and by 41-50% on an A1200 with the
  JIT, across three hosts. Emulated behaviour and the picture are unchanged.
- The native JIT now compiles loops that wait for a value in directly
  mapped memory. On an A1200 with a 68040 configured at 100 MHz, this cut
  the host time for the first 32 seconds of *Inside the Machine* by
  55-60% across three test machines. Polls of custom and CIA registers
  still synchronize with the hardware on every read.
- A JIT batch no longer searches the rest of the frame for the Copper's
  next wake-up before it starts. A batch ends within 64 colour clocks or
  at the end of the line, so the search stops there. Emulated behaviour
  is unchanged.
- On a JIT machine a bus access keeps no interrupt sample: the batch path
  takes interrupts from the live level and never read it. This cut host
  work by 2-5% for programs that run from chip RAM under JIT. Emulated
  behaviour is unchanged.
- A JIT machine waiting in a loop on a value in directly mapped memory no
  longer executes every turn of it. One turn that comes back to the
  loop's head proves the rest of the batch would repeat it, so the rest
  is counted without being run. With a 68040 at 100 MHz this cut the host
  work for the first 32 seconds of *Inside the Machine* by a further 37%,
  and for a 110 second run of *Frontier* into its rendered intro by 26%
  together with the two changes above.
- Beam advancement and Copper DMA slots do less work per colour clock.
  With the precise CPU, this cut host time for the first 60 seconds of
  *State of the Art* on an A500 by 2.8-4.6% on the two Intel hosts tested.

### Fixed

- **Insert and reset** checks every floppy in the drop before resetting.
  A bad floppy leaves the CD tray and playlist alone. A failed swap
  keeps the current disk number. A dropped WHDLoad game takes priority
  over other media in the same drop.
- Copperline refuses to reopen a host data CD it could not identify on
  insertion. This prevents a different disc with the same track layout
  from being used after eject or on save-state load. Rewind, run-ahead
  and reverse debugging still work while the same disc stays mounted.
- Starting another video recording in the same second preserves the
  previous take, even while its MP4 is being encoded. At the 4 GiB AVI
  limit, recording stops and keeps the last complete frame and its audio.
  Toaster monitors and the control protocol report the saved AVI path.
- Manual macOS and Windows packages pick up the new binaries when Cargo
  builds into a custom target directory, including Windows paths with
  non-ASCII characters.
- Copperline opens its window on OpenGL backends that lack alternate texture
  view formats. Previously, the Windows OpenGL fallback could leave a blank
  window when the UI first drew
  ([#1086](https://github.com/CopperlineHQ/Copperline/issues/1086)).
- On Wayland, leaving fullscreen with `Alt+F` no longer saves fullscreen as
  the default. The remembered setting was read before the compositor had
  answered the toggle, so it recorded the state being left: the next
  dropped WHDLoad game, and every later Run from the configuration screen,
  opened fullscreen. A default already saved that way keeps
  `full_screen = true` until fullscreen is toggled off again or *Start
  fullscreen* is turned off and saved with **Save default**.
- In the **keyboard** joystick input mode, Return types on the Amiga
  keyboard again while the port holds a plain joystick, so a game's typed
  prompt (a manual-protection word, a high-score name) can be answered
  from the host keyboard. The keyboard mapping took every key bound to
  it, including Return, `D`, `S`, `Z`, `A` and numpad Enter, which stand
  for the CD32 pad's extra buttons and drive nothing on a plain joystick.
  A mapping now holds back only the keys for controls the device in its
  port has: all of them on a CD32 pad, the directions and two buttons on
  a joystick, and those plus `D` (the middle button) on a mouse
  ([#1027](https://github.com/CopperlineHQ/Copperline/issues/1027)).
- Run-ahead no longer switches itself off within a second of being
  enabled, logging "speculative frame was not renderable". Its frames were
  desktop stepping quanta, shorter than a field, and each rewind blocked
  the field in progress, so a burst soon ended with no new field to show.
  Each refresh now commits one whole field and runs whole future fields,
  and the rewind keeps the field it lands in, so every refresh shows a new
  field exactly the chosen number of fields ahead
  ([#1065](https://github.com/CopperlineHQ/Copperline/issues/1065)).
- With Smooth scaling and the TV pixel aspect, a picture drawn with a
  program's own scanline effect (lines alternately lit and dark) looks
  even in the window instead of streaked with thick and faint lines. The
  window first resampled the picture's 570 lines to 537 for its 4:3
  shape, dropping up to 33 of them, then scaled the result to the window
  size, which blurred the lines left one row tall. It now scales the
  whole picture onto the 4:3 window in one step, as Integer scaling
  already did, and the lines stay even in a window at least the
  picture's 1x size. Menus and panels look as before: while one is open
  the picture is drawn the old way. Screenshots and recordings are
  unchanged
  ([#1038](https://github.com/CopperlineHQ/Copperline/issues/1038)).
- 31 kHz programmable screen modes such as DblNTSC and DblPAL fill the
  display at a sensible shape instead of a tall, narrow strip. A DblNTSC
  640x400 screen (the AmigaVision launcher's mode) came out taller than it
  was wide. Copperline presented these modes from one sync pulse to the
  next, which put the mode's whole horizontal blanking interval on screen
  beside the picture: about a fifth of the width, against a few rows top
  and bottom. A mode that programs a blank around its sync pulse now shows
  its unblanked area, the part of the scan the mode itself marks visible
  and that a monitor is adjusted to fill, so the same screen fills about
  four fifths of the width and nine tenths of the height. This holds when
  a program switches the blank off partway down the screen, as the
  launcher's coloured menu text does on every line. Modes that program a
  sync pulse but no blank around it keep the previous presentation.
- A `[cpu] jit` machine with no fast RAM (an A1200 with the JIT turned on,
  say) boots at the first attempt, and the same way on every run. Since
  1.2.0 the JIT mapped the services board's handler ROM straight into the
  CPU core, and a batch of code in chip RAM kept that mapping through the
  board's own DiagPoint, which makes the board build a new window image
  and free the old one: the rest of the DiagPoint then ran from freed
  memory. On Linux the allocator had usually reused it by then, so
  Kickstart crashed and reset during expansion setup, several times over
  or without end, and how often varied from one start to the next: a
  headless JIT run was not reproducible either. On macOS the freed bytes
  stayed intact and the machine booted. The board now rebuilds its image
  in the storage it already has, and a batch that starts in chip or slow
  RAM reads a board's ROM through the bus, where the board is configured
  at that moment. The precise core, and JIT machines whose expansion code
  runs from fast RAM, were not affected.
- The precise CPU core is fast again on machines without a Buster. Since
  1.3.0 every CPU access that missed the cache models also ran the address
  decode the A2000, A3000 and A4000 Buster model added (expansion-board
  /OVR, Super Buster cacheability, Zorro bus widths, line bursts), even on
  an A500, A600 or A1200, which made a 68040 A1200 up to 9% slower than
  1.2.0 with the wait-loop skip off. That decode now runs only where its
  parts are fitted. Emulated behaviour is unchanged.
- The starfield and the line-drawn cube in Automa by Vega are erased each
  frame instead of leaving streaked stars and a fan of stray lines. With
  the blitter set to take every chip-bus cycle, a 68000 running from chip
  RAM waits for its next instruction until the blit ends, and the
  vertical-blank interrupt can rise during that wait. The CPU takes it
  right after the stalled instruction, but Copperline counted the
  interrupt's recognition delay from the end of the wait and ran one more
  instruction first. The demo's next instruction set the destination of
  its next clear, which its vertical-blank handler's own blits then
  moved, so the clear landed in the wrong place
  ([#1076](https://github.com/CopperlineHQ/Copperline/issues/1076)).
- Software that reads the keyboard by polling CIA-A's serial data
  register, instead of waiting for its interrupt, sees whole keys only.
  The register showed each byte as its bits arrived, so a key code passed
  through values that read as other keys: on the Omni-Boot bootblock
  menu, releasing F5 looked like pressing F2 and rebooted the machine
  without its trapdoor RAM. The CIA now gathers the bits in a separate
  shift register and updates the data register once the byte is
  complete, as the 8520 does
  ([#1050](https://github.com/CopperlineHQ/Copperline/issues/1050)).
- The starfield of Defjam and Red Sector Inc.'s Megademo is spread across
  the screen instead of gathered in one vertical line
  ([#1092](https://github.com/CopperlineHQ/Copperline/issues/1092)). Writing
  the high byte of a CIA timer in one-shot mode reloads the counter from its
  latch and starts it, as the 8520 datasheet specifies, even while the timer
  is already running. Copperline reloaded only a stopped timer, so timer B
  ran out and stopped while the demo was seeding its stars from it.
- A right click in the menu of Cryptoburners' Megademo starts the chosen
  part ([#1097](https://github.com/CopperlineHQ/Copperline/issues/1097)). A
  controller button that grounds a pot pin Paula drives as an output clocks
  that pin's POTxDAT counter on every horizontal sync, with or without a
  POTGO START scan, and releasing it leaves the count where it stopped. The
  demo reads the right button from that counter; Copperline counted only
  during a START scan, so the count never moved and the click went unseen.
- The last part of Anathema by Bitbuster Crew loads instead of crashing
  with a Guru Meditation. A floppy drive's head can step past cylinder
  79, the last one AmigaDOS formats, to an end stop at cylinder 83, but
  Copperline stopped it at 79. The demo's loader reads one cylinder too
  many, steps to 81 by its own count, and then counts its steps back out
  to the next part, so the head landed two cylinders short and the part
  decrunched from the wrong data. A track with no recording -- past the
  end of an ADF, or one an image leaves unformatted, including a
  UAE-1ADF raw track of zero bits -- now reads as noise with the index
  still pulsing, as on a real drive, so a read there finds a sync word
  by chance rather than waiting forever, and a write past the end of an
  ADF is discarded with a warning. A real drive on a FluxBridge
  interface stops at the last cylinder it reports. Save states from
  earlier builds load with any empty cached track rebuilt as noise
  ([#1070](https://github.com/CopperlineHQ/Copperline/issues/1070)).
- Prophets' Vector Demo boots and reaches its vector sequence
  ([#1114](https://github.com/CopperlineHQ/Copperline/issues/1114)). When
  the motor of the internal double-density DF0: drive is switched off, its
  ready line (/RDY, read on CIA-A's port A) stays asserted for a short time
  (30 colour clocks) before it goes back to following the track 0 sensor, as
  a drive without a drive-ID circuit does. Copperline let it go at once, so
  a loader that checks the line just after stopping the motor saw the drive
  as not ready.
- Commodore France's Amiga 600 dealer demo plays its opening scroller and
  every later part instead of a black screen. The Copper compares the
  beam with a WAIT's position after masking both, and a masked hpos does
  not grow with the beam: with the horizontal mask `$D6`, the position
  `$D6` reaches the target `$D6` even though the last position on the
  line, `$E2`, masks to only `$C2`. Copperline judged such a WAIT on line
  255 unreachable from `$E2` alone and halted the Copper there, and the
  demo's lower-panel list carries one, so the list never switched back to
  the main Copper list and the display stayed black
  ([#1068](https://github.com/CopperlineHQ/Copperline/issues/1068)).
- The line part of Apocalypse by Gods plays on OCS and ECS machines instead
  of ending in a Guru Meditation
  ([#1073](https://github.com/CopperlineHQ/Copperline/issues/1073)). A line
  blit steps its ASH, SIGN and BSH bits inside the live BLTCON0 and BLTCON1
  registers, so a value software writes to them while the line is still
  drawing replaces them. The demo sets up its next screen clear without
  waiting for its last line to finish, and Copperline then put the line's
  own stepped values back over the BLTCON0 and BLTCON1 the demo had written,
  so the clear started as a 256-pixel line and drew through the demo's code.
  A BLTCON write made during a line now stays, and the rest of the line
  steps the written value, as Agnus does.
- The "group initiators" screen of B2 by Lazy Bones has violet, grey and
  cyan bands around its text instead of yellow, white and bright cyan
  ([#1077](https://github.com/CopperlineHQ/Copperline/issues/1077)). Agnus
  writes each word the blitter's A channel fetches into BLTADAT, before the
  first- and last-word masks apply, so a later blit with the A channel off
  uses the last word fetched as its constant A input. Copperline did this
  for the B and C channels but kept BLTADAT at the value the CPU last wrote,
  so the demo's screen clear, which copies a constant A, filled the
  bitplanes with ones instead of zeros.
- The ALARM demo 1824 Overture runs on the default A500 (512K chip and
  512K slow RAM) instead of crashing with a Guru (`#00000004`) in its
  vector-balls part. An ECS 8372A Agnus strapped for 512K of chip RAM
  reaches the trapdoor ("slow") RAM as its second DRAM bank, so DMA aimed
  at `$080000`-`$0FFFFF` reads and writes the RAM the CPU sees at
  `$C00000`, and goes nowhere when no trapdoor RAM is fitted. Copperline
  wrapped that DMA onto chip RAM instead, and the demo, whose screen
  pointer points there every other frame, overwrote its own code. The
  blitter, bitplanes, sprites, Copper, disk and audio now take the
  second bank on these machines. An OCS Agnus still wraps, as it does on
  an early A500
  ([#1031](https://github.com/CopperlineHQ/Copperline/issues/1031)).
- Krypton Force's 6 Days shows its credits over the world map the way the
  demo draws it: each name in white above its role in shadow, and no
  speckled grey band across the bottom of the screen. The screen opens its
  display window at line 1, inside the vertical blank, leaves bitplane DMA
  on across the frame boundary and has the Copper load the bitplane
  pointers again on line 25. Copperline still counted the lines fetched
  before that reload against the reloaded pointers, so the picture started
  24 lines too far down its bitmap. The bottom of the screen then showed
  memory past the end of the picture, and the Copper's colour change
  partway down the screen cut through the shadowed text. A pointer write
  now restarts the count, as it does on the real chipset
  ([#1051](https://github.com/CopperlineHQ/Copperline/issues/1051)).
- The balls over the top logo of Dexion's Megademo are drawn whole, and the
  It Megademo shows all of its right-hand VU meter, moving
  ([#1099](https://github.com/CopperlineHQ/Copperline/issues/1099),
  [#1102](https://github.com/CopperlineHQ/Copperline/issues/1102)). On OCS
  and ECS machines the lines between the end of the vertical blank and the
  top of the captured picture now run their bitplane fetches at the real DMA
  slots, so a BPLCON0 write partway along such a line, which starts the
  planes fetching partway through a fetch group, moves each plane's pointer
  on by what that plane fetched. Copperline replayed those lines a whole row
  at a time. Bitplane fetches stay off through the vertical blank, a
  programmed one included, so a pointer written there is not moved on by a
  fetch. Sprites are drawn from the data Agnus fetched in each sprite slot,
  instead of sprite 7 being hidden whenever the frame's starting DDFSTRT was
  early enough for bitplane fetches to take its slot.
- The scroll text of A Bit of Rotation by Destiny Seven and the status panel
  of the shoot-'em-up part of Antitrax 2010's Megademo are no longer garbled
  ([#1083](https://github.com/CopperlineHQ/Copperline/issues/1083),
  [#1085](https://github.com/CopperlineHQ/Copperline/issues/1085)). A
  display window write that opens the vertical window partway along a line
  reaches Agnus's bitplane fetch two colour clocks later, and a DDFSTRT
  match that came while the window was still closed does not start a fetch
  once it opens. Copperline started one anyway, and its extra fetches moved
  on the bitplane pointers the Copper had just loaded for the band below, so
  that band's first row began partway into its bitmap.
- The scroller of Wings of Tomorrow's Mega-Demo-Disk 2 draws its letters
  cleanly instead of putting the first line of each on top of the next
  ([#1106](https://github.com/CopperlineHQ/Copperline/issues/1106)). A
  bitplane fetch run can start before BPLCON0 selects any planes, and the
  words fetched once it does belong in the run's later fetch groups, after
  the empty ones. Copperline dropped the empty groups and drew the first
  words one group (16 lo-res pixels) too far left. Denise's display and
  lo-res collision gates now also open on the line's first real BPL1DAT
  load, fetched words keep their places when the resolution changes later in
  the line, and on ECS a fetch started on an odd colour clock no longer has
  its first word overwritten by the second.
- The AGA version of Aladdin shows its Disney and Virgin logos, the
  disk-two prompt and the title menu, which stayed black after the
  cracktro. A 2x or 4x bitplane fetch whose DDFSTOP comes before its
  DDFSTRT on the line (Aladdin writes `$0100`, which the register reads
  as `$00`) fetched nothing at all. The stop comparator only ends a fetch
  that is already running, so on the real chipset the fetch DDFSTRT
  starts runs on to the hardwired `$D8` stop, and it now does here too
  ([#1029](https://github.com/CopperlineHQ/Copperline/issues/1029)).
- An AGA lo-res playfield with 32- or 64-bit fetches and a DDFSTRT far
  enough past the fetch grid that its data reaches Lisa more than one fetch
  width after the grid point (DDFSTRT `$2C` with 32-bit fetches, `$5C` with
  64-bit) now sits one full fetch width further right at the BPLCON1 scroll
  values below that overshoot, as on the real chips: those values miss the
  next shifter reload and wait for the one after. They were drawn a fetch
  width too far left, so a game scrolling 2 pixels a frame jumped 32 pixels
  on four frames in sixteen and showed the unfinished column of its scroll
  buffer at the right edge of the screen. Turrican 2 AGA's levels did this
  ([#1024](https://github.com/CopperlineHQ/Copperline/issues/1024)). Hi-res
  and super-hi-res keep their current placement until their timing is
  measured.
- Planet Rocklobster by Oxyron no longer flickers in its logo-and-cubes
  part, where every other frame lost the logo and recoloured the lower
  cube. Each frame now starts with the palette as the last write left it,
  and every colour register write, from the CPU or the Copper, shows from
  the beam position where it landed. Copperline instead remembered a set of
  colours a Copper interrupt handler had written low on the screen and
  painted them over the bottom of every later frame that wrote no colours
  of its own, long after the program had moved on. The same bookkeeping
  also pulled colours written below the picture up over the whole frame, a
  frame early: DESiRE's Inside the Machine now fades out on the frame the
  monitor would show it
  ([#1039](https://github.com/CopperlineHQ/Copperline/issues/1039)).
- The circles part of A.S.S. by Essence no longer shows a narrow grey
  bar down the screen. The last line of the vertical blank (PAL line
  $19, NTSC $14) fetches each sprite's first control words of the field,
  but it is still blank for the sprite position comparators, so a sprite
  whose start line names it never starts there; the first line a sprite
  can show is the one after. Copperline started the sprite on that line.
  The demo runs sprite DMA over a garbage sprite list without reloading
  its pointers, and starting one entry early put the walk out of step
  with the hardware, so the part switched sprite DMA off with sprites
  left armed, which then repeated their last line down the screen
  ([#1059](https://github.com/CopperlineHQ/Copperline/issues/1059)).
- The penguin scene of Noodle Box by Y-Crew shows its whole "let's keep
  surfing on 68000" text instead of only the last few letters
  ([#1037](https://github.com/CopperlineHQ/Copperline/issues/1037)). Denise
  opens the display window with a flip-flop that the DIWSTRT position sets
  and the DIWSTOP position clears. A horizontal DIWSTOP past the end of the
  line (`$1D1` here) never matches, so the window stays open across the line
  end and every line is open from its first pixel. Copperline drew the
  playfield that way but clipped sprites to the span between the two
  register values, which kept only the letters right of DIWSTRT. Sprites now
  follow the flip-flop as well. The lines above the picture also replay the
  frame's own window writes at their beam positions, so a window that closes
  there before the Copper moves both edges out of reach enters the picture
  closed, for the playfield as well as for sprites.
- On the Z3660 RTG board, 15- and 16-bit hardware fills, lines, templates,
  patterns and planar-to-direct blits take their colour from the bytes the
  board's firmware uses: the first two bytes of the colour word, not the
  last two. A driver that sends the 16-bit pixel only in those first two
  bytes, as PrismRTG does, drew those operations black. P96's own
  `Z3660.card` passes on colours with the pixel in both halves, so it draws
  as before
  ([#1016](https://github.com/CopperlineHQ/Copperline/issues/1016)).
- On the Z3660 RTG board, a planar-to-direct blit combines source and
  destination as pens, the way the board's firmware does, rather than
  bitwise on colours. The destination pixel maps back to a pen through the
  blit's colour table, the two pens combine, and the result picks the
  colour stored: ONLYDST of pen 1 over yellow keeps yellow instead of
  leaving green. NOTSRC complements only the planes the source has, so a
  shallow source selects an entry within its depth. As on the board, such a
  blit onto an 8-bit screen writes nothing.
- The WebAssembly board host is built with wasmtime 36.0.24, which fixes
  RUSTSEC-2026-0633, RUSTSEC-2026-0634, RUSTSEC-2026-0637,
  RUSTSEC-2026-0638, RUSTSEC-2026-0639, RUSTSEC-2026-0640,
  RUSTSEC-2026-0642, RUSTSEC-2026-0646 and RUSTSEC-2026-0648.
- Internet netplay is built with curve25519-dalek 5.1.0, which fixes
  RUSTSEC-2026-0620. The advisory concerns the crate's AVX-512 backend,
  which Copperline's builds never select, so earlier releases were not
  exposed to it.

### Compatibility

- Save states keep container version 82. Two chunks move: CIA-A and CIA-B
  (`CIAA`, `CIAB`) go to version 3, which keeps the serial input shift
  register apart from SDR, and the floppy controller (`FLOP`) goes to
  version 2, which turns a track with no recording into noise. This build
  reads the 1.3.0 versions by migration: a CIA saved partway through
  receiving a serial byte completes that byte, and a drive's cached empty
  track is rebuilt as noise. Every other chunk keeps its 1.3.0 version, and
  everything else this release adds to a state (BLTCON words rewritten
  during a line blit, CIA timer reload carries, DF0:'s motor-off ready hold,
  the 8372A second-bank DMA flag, host CD and DVD drives and some renderer
  fields) is in new fields that 1.3.0 states lack and load with defaults, so
  this build reads 1.3.0 states.
- Compatibility is one-way: every state carries the CIA and floppy chunks,
  so 1.3.0 refuses every state this release writes ("CIAA chunk (CIA-A) is
  version 3, newer than the version 2 this build reads; the state comes from
  a newer Copperline").
- A 1.3.0 state resumes under this release's corrected hardware models, so
  from the load point on it can play out differently than it did in 1.3.0. A
  state of an ECS 8372A machine with 512K of chip RAM (the default A500)
  keeps 1.3.0's wrap of DMA above 512K onto chip RAM until the machine is
  next reset.
- Netplay still needs the same Copperline build on every peer: each packet
  carries a state schema fingerprint that covers the release version and
  every chunk version, so a 1.4.0 peer cannot play with a 1.3.0 one.
  RetroArch core states carry the same fingerprint, so the 1.4.0 core
  refuses states saved by the 1.3.0 core; load the content afresh and save
  again.
- No configuration key or command-line option is removed or renamed, and
  none changes its default. This release adds `[display] shader = "tv"`,
  `[emulation] warp_input_yield` (default `true`, which keeps 1.3.0's
  behaviour), host CD and DVD drive names wherever a CD image goes,
  `--list-cd-drives`, key names for Help, punctuation and the keypad in
  scripted input, and a `[keyboard]` table in `keymap.toml`. A positional
  argument that names a host optical drive is now a CD rather than the
  Kickstart ROM path. A hand-written `keymap.toml` that leaves out
  `[controller1]` or `[controller2]` now keeps that mapping's built-in
  layout instead of leaving it empty; Copperline always saves both. 1.3.0
  refuses a configuration that sets `warp_input_yield` (the launcher writes
  it only when it is switched off) or `shader = "tv"`, and ignores a
  `[keyboard]` table.
- Several fixes above move emulated events or change what DMA reads and
  writes: VERTB recognition after a stalled CPU access, CIA serial input and
  one-shot timer reloads, POTxDAT counting, BLTCON writes during a line blit
  and BLTADAT loading, the Copper's masked WAITs on line 255, the start of
  sprites on the vertical blank's last line and their window clipping,
  bitplane fetches above the picture, after a mid-line vertical window
  change and at the start of a fetch run, ECS 8372A second-bank DMA, AGA
  wide fetches and scroll folds, the floppy head's travel to cylinder 83 and
  unformatted tracks, and DF0:'s ready line. `--expect-screenshot`
  references and recorded input scripts made with 1.3.0 may need to be made
  again.
- The bundled boot ROM is a different build. A machine with no Kickstart
  configured boots the Copperline AROS fork, which reaches the boot block at
  a different beam position and leaves 80 bytes less memory free when a
  `--run` program starts. A save state carries its machine's ROM, so a state
  saved on 1.3.0's bundled ROM resumes on that ROM until the machine is
  started afresh. The built-in board firmware that states record (the
  `copperhf.device` boot ROM and the HostSocket and zz9k modules) is
  unchanged, so states with those boards load without the firmware error.
- The Homebrew formula no longer installs `flyerclip`, `flyer-convert` or
  `copperline-net-helper` (only a stub on macOS). A machine with a Video
  Flyer still runs, and logs that the clip converter is missing; build from
  source for the Flyer clip tools.

## 1.3.0 - 2026-11-28

### Added

- The A2000, A3000 and A4000 model Buster expansion-bus arbitration for
  SCSI controllers and DMA-capable WebAssembly cards. Memory TAS, CAS and
  CAS2 hold the bus through their operand cycles. A3000 and A4000
  configurations can select Super Buster revision 7, 9 or 11 with
  `[machine] buster_revision`.

- The DAP adapter serves the debugger features the Amiga Assembly VS Code
  extension (`prb28.amiga-assembly`) offers for FS-UAE and WinUAE, so its
  `emulatorType: "copperline"` sessions get them too. The Debug Console
  and Watch take the UAE debug adapter's commands: `m address[,size[,
  wordSize[,rowSize]]][,ab|a|b|d|c]` dumps memory (or disassembles it),
  `M address=bytes` writes memory from the Debug Console, `d` and `c`
  disassemble CPU code and Copper lists, and `h` prints help.
  Expressions accept its memory references (`@(addr[,size])`,
  `@s(...)`, `#{addr}`, `${expr}`), `0b` binary numbers and the bitwise
  operators with uae-dap's 32-bit semantics. Hovering a label, or
  watching a label or address register, expands to the memory there. The
  extension's *Disassemble memory* and *Disassemble copper memory*
  commands and its *View as Decimal / Hex / Binary* menu work. The
  Variables view gains a Segments scope with the program's hunks, address
  registers and PC show the program label they point into
  (`<twice+$8>`), and the Debug Console completes register, symbol and
  variable names (see docs/debugger/dap.md, "Debugger commands").
- Crashes in the IDE debugger: when an exception breakpoint stops a program
  (an address error, an illegal instruction), the DAP adapter unwinds
  through the exception stack frame, so the call stack continues from the
  handler into the instruction that raised the exception, at its source line
  from vasm `LINE` debug hunks or DWARF, with that code's registers, SR and
  stack, then its callers. The exception details name the faulting address,
  its line, and the address a bus or address error accessed (see
  docs/debugger/dap.md, "Crashes"). In the control protocol a `catch` stop
  reports `exception` (`vector`, `name`, `handler`, `fault_pc`), `regs.get`
  reports `usp` (and `msp` on the 68020-68040), and a catch stop's description names the faulting
  instruction (`Caught Address error (vector 3) at $C0123A, handler
  $F80A2E`).
- Animated clips can be saved as APNG (animated PNG) as well as GIF. The
  Recording menu's new Clip Format, or `[recording] clip_format = "apng"`,
  makes Save Clip write `copperline-clip-<timestamp>.png`, and a headless
  `--gif-after` clip whose path ends in `.png` or `.apng` is written as
  an APNG. An APNG is lossless: a clip whose frames use 256 colours or
  fewer between them shares one palette, and HAM or AGA pictures with more
  are kept as 24-bit RGB instead of being reduced to 256 colours. Frames
  store only the area that changed, which usually makes the file much
  smaller than the GIF, and frame timings are exact to the millisecond, so
  50 and 60 fps clips play at their real rate. Browsers show an APNG in an
  `<img>` tag like a GIF. GIF stays the default.
- The configuration screen has a Recording page (A/V & Emu -> Recording)
  for the `[recording]` section: the clip format (GIF or APNG), clip
  length and frame rate, and the video format (AVI or MP4). With MP4
  chosen it shows which ffmpeg the recording will use, or that none was
  found, and **Browse** picks a different one. These settings are kept
  when the machine model is changed.
- The Frame Analyzer shows the RGA strobe Agnus puts on its refresh
  cycles. The four cycles run back to back across the line boundary: the
  line-end slot (`$E2`, or `$E3` on a long line) carries STREQU, STRVBL
  or STRHOR for the line it leads into, and slot 1 carries STRLONG on a
  long NTSC line. An NTSC frame is traced 228 colour clocks wide so the
  `$E3` slot of every long line is on the raster.
- Each floppy drive shows its own activity LED in the status bar: the
  label on a drive's disk button, marked with the drive number, lights
  amber while that drive's motor runs, so a machine with several drives
  shows which one is working (#1004). The web player's `fdd_drive_led(drive)`
  reads the same LED, and `fdd_busy()` reports a drive selected with its
  motor running, which the Web Player Kit's periodic disk save waits on.
- A DeMoN II freezer cartridge for the A500 and A500+
  (`[cartridge] model = "demon2"`, `--cartridge demon2`, or the launcher's
  **System -> Freezer cartridge** row), with 1 MiB of cartridge RAM. It
  takes a 256 KiB EPROM image built for the board, such as the DeMoN II
  build of Action Replay 5 (`[cartridge] rom`, `--cartridge-rom PATH` or
  the **Cartridge ROM** row); no image is bundled. As the board's CPLD
  does, it snoops CPU writes to the custom registers, enters the monitor
  on reset, on the freeze button (**Freeze (DeMoN II)**,
  `Cmd+Shift+B` / `Alt+Shift+B`, `--freeze-after`) or on its programmed
  CIA triggers by overriding the level-7 vector, and hides its bank again
  in stealth mode when execution leaves the cartridge. The EPROM is
  read-only and the USB port reports no host. Cartridge RAM, visibility
  and a pending freeze are kept in save states (see
  docs/guide/configuration.md, "`[cartridge]` -- freezer cartridge").

### Changed

- The precise CPU core no longer executes every turn of a guest's wait
  loop. A loop that polls a flag in fast RAM or in the CPU caches until an
  interrupt sets it -- proven at run time to repeat exactly, never matched
  by its opcodes -- has its turns retired in bulk up to the next interrupt
  or device event, the way a CPU halted in `STOP` already naps. The machine
  ends in the same state, at the same colour clock, as executing every turn
  would leave it, so the precise core stays cycle-exact and the skip is on
  by default. A guest that spends most of its time polling runs several
  times faster: about 5x on a 68020 polling fast RAM and 17x on a 68040
  polling from its caches. A debugger or trace hook, `[cpu] jit`, or a
  device that cannot predict its events turns it off;
  `COPPERLINE_WAIT_SKIP=0` turns it off altogether. See
  docs/internals/cpu.md, "Skipping wait loops".

- The machine configuration screen, the menu and the status bar are drawn
  with egui over the presented frame, at the window's own resolution,
  rather than into the presentation texture and scaled with the picture.
  They look, click and navigate as before. A value box being typed in is
  now a host text field: text can be selected, copied, cut and pasted, and
  IME input works.
- The Boot Priority page scrolls a list of more than nine drives -- with
  the arrows at its right, the mouse wheel, or by stepping past the last
  drive in view -- instead of paging through it with **Next Page >**.
- The desktop interface, the inspector windows and the Flyer clip
  converter are built on egui 0.37 and wgpu 30. The inspectors take egui's
  roomier controls: taller tab, checkbox and button rows and rounder
  corners, so their panes show slightly less before they scroll.
  Assistive technology sees the inspector and tool tabs as tabs.

- A control-protocol client no longer arms reverse execution and the PC
  history just by connecting. Both servers arm them at the client's first
  reverse, step or `pc_history` request, or `break.add` that installs a
  break, and release them when it disconnects, so a client that attaches
  to send one command no longer slows the machine for the rest of the
  session (each snapshot serializes the whole machine, tens of megabytes
  on an A4000 with a lot of RAM) or leaves the PC history keeping
  `[cpu] jit` off. Reverse history now starts at that first request; a
  client that wants it from the moment it connects sends `reverse_anchor`
  first (see docs/debugger/control.md, "Reverse history").

- In a window, the snapshot ring and the PC history are shared by the
  rewind recording, the debugger and console, a `--gdb-gui` session and a
  `--control-gui` client: each records while any of them needs it and
  stops when the last one lets go. A control client or a GDB session that
  attaches uses a ring already recording as it is, rather than replacing
  it and discarding the rewind history and interval. Closing the debugger
  and console, or detaching GDB, now stops the ring unless another of them
  still needs it; before, a ring they armed kept recording until rewind was
  switched off or another machine was started. A control `state.load`
  restarts the ring at its own budget and interval instead of the control
  server's.

### Fixed

- The status bar's FDD LED follows the drives' motors, lighting while any
  drive's motor is latched on. It used to light only for the drive
  selected at that instant, so it went dark whenever software deselected
  a drive that was still spinning -- between the accesses of a load, and
  through the seconds trackdisk.device leaves a motor on afterwards. The
  web player's `fdd_led()` follows the same rule.
- Save states now write a `[[filesys]]` host folder's lock table and the
  per-rate resamplers of the MHI and Toccata cards in a fixed order.
  They were written in random hash order, so two identical runs could
  leave different machine state in their files while a host folder had
  files locked or a card had played at more than one sample rate. The
  file header's save time (`saved_at_unix`) still differs between saves
  made at different moments. States written before this change still
  load.
- Mouse buttons, joystick directions and fire buttons held down through a
  reset now stay held as the machine comes back up, instead of being let
  go by `Ctrl+Amiga+Amiga` or the CPU `RESET` instruction until pressed
  again. Holding both mouse buttons through the reset chord now opens
  Kickstart 2.0+'s Early Startup Control (boot menu), as it does on a real
  Amiga (#1001). A control-protocol `machine.reset` still drops input
  scheduled with `at_seconds`, but applies at once any queued `input.mouse`
  or `input.joy` release of a control held at the time, so a hold the
  client meant to end is not left down.
- A CPU halted in `STOP` wakes on time for more devices, and no longer
  sleeps past ones it cannot predict. The `STOP` fast-forward and
  `[cpu] jit` batches now share one event horizon. The CD32's Akiko CD
  controller, the Picasso II+ and GVP Graffity retrace interrupts and the
  Toccata's play FIFO now report their next event, and a WebAssembly bus
  master bounds `STOP` naps as it already bounded JIT batches. An expansion
  board that declares no deadline is no longer taken as idle: while one is
  fitted and active (an A2065 with a network backend, an MHI board playing,
  the CD32 FMV cartridge, a WebAssembly plugin), a `STOP` nap lasts at most
  64 colour clocks, as a JIT batch already did.

- Files dragged onto the window from a file manager now arrive under
  native Wayland, as they already did on X11, XWayland, macOS and Windows
  (#936). The windowing layer Copperline uses delivers no drops on Wayland,
  so Copperline now receives them from the compositor itself. A drop is
  always taken as a copy, so the file manager never moves the dropped
  file. Running through XWayland (`WAYLAND_DISPLAY=` before the command) is
  no longer needed for drag and drop. Copy and paste in Copperline's text
  boxes and debugger console go through the same connection: compositors
  such as Hyprland send drops and the clipboard only to an application's
  first one, so pasting from other applications there keeps working too.

- Super-hires screens on an ECS Denise (A500+, A600, A3000) show the
  colours the hardware shows. ECS Denise cannot look a colour up for every
  super-hires pixel: it combines two pixels of each lo-res-wide group of
  four into one colour register (so two bitplanes reach COLOR00 to
  COLOR15), and shows the high bit pair of each RGB nibble of that
  register on one half of the pair and the low bit pair on the other.
  Copperline looked every pixel up, so a super-hires picture whose pixel
  pairs reach a register other than the pixel's own, or whose palette has
  nibbles other than $0, $5, $A and $F, came out in the wrong colours or
  brightness. AGA Lisa still looks every super-hires pixel up, and an OCS
  Denise is unchanged.

- The blitter's area fill now works in ascending mode. Setting BLTCON1's
  IFE or EFE bit runs the fill circuit and its extra idle cycle per word
  whether or not DESC is set; DESC only decides which way the carry moves
  from word to word. Ascending fills used to come out as plain copies and
  finish a third sooner than on an Amiga, so software that waits on the
  blitter saw it free too early. With both bits set the fill is exclusive,
  as on an A500; it used to be inclusive.

- A line blit that only steps sideways (an X-major line whose error term
  stays negative) with an all-zero texture now leaves DMACONR's BZERO set,
  as on an A500. The extra BZERO check that follows a texture-counter wrap
  only happens after a step to a new row; such lines used to report a
  non-zero result they never drew.

- A 68000 address error leaves the registers and the exception frame as
  an A500 does. A fault on a `-(An)` operand read leaves An decremented,
  and one on the destination of MOVE, CMPM or ADDX/SUBX keeps the source
  register's update; `(An)+` and MOVE.L to `-(An)` leave An unchanged.
  JMP, JSR and DBcc to an odd address fault inside the instruction (also
  on a 68010): JSR has pushed nothing, and DBcc faults even when its
  counter has run out, where it used to raise no exception. The frame no
  longer stacks the odd target as its PC. A 68000 stacks the opcode
  address + 2 for JMP, DBcc and JSR `(An)` or `(d16,An)`, and the
  address of the next instruction for the other JSR modes, which no
  hardware measurement covers; a 68010 stacks the address of the
  instruction itself. PEA with an odd stack pointer and MOVEM with an
  indexed source stack the PC the hardware does, MOVE.B and MOVE.W
  record the new condition codes, and a DIVU overflow sets N and clears
  Z. Copperline's own exception stop reports the address of the jump
  instruction as the faulting PC on both CPUs, rather than its odd
  target.

- With BPLCON3 BRDRBLNK set on an ECS or AGA Denise, a rasterline with no
  bitplanes enabled is now black across its whole width, and the stretch
  between DIWSTRT and the first fetched bitplane word of a line is black
  too. Denise opens its display window only at the line's first BPL1DAT
  load; everything before it is border. Copperline showed COLOR00 there,
  so plane-less Copper rulers that are invisible on a real A1200 appeared,
  and a grey band sat left of late-starting bitplane data.
- A BPLCON3 write that sets or clears BRDRBLNK now blanks the border from
  the pixel the write lands on, as a COLOR00 write in the same Copper slot
  would. It took effect 13 colour clocks (52 pixels) later, so a ruler
  with a BRDRBLNK toggle showed an extra stripe before going black.
- Sprites are now clipped by the same display gate as the playfield, on
  OCS, ECS and AGA alike: a sprite between DIWSTRT and the first fetched
  bitplane word of a line stays hidden until the data starts, instead of
  showing from DIWSTRT.

- A save state preserves the 68040/68060 MMU translation cache. Resuming
  keeps the resident page mappings and the bus clocks a table walk would
  consume on a miss.

- A save state now records the identity (length and SHA-256) of the board
  firmware built into Copperline that its machine maps -- the
  `copperhf.device` boot ROM, and the bundled HostSocket and zz9k boards'
  plugin modules and HostSocket ROM -- in a new optional `BROM` chunk. A
  build whose firmware differs refuses such a state with an error naming
  the board and saying to boot afresh, instead of resuming the guest
  against changed firmware and hanging it.
- An interlaced screen whose display window stops on the long field's last
  line (PAL 312, NTSC 262) no longer shows its two fields woven in the wrong
  order. The vertical display window now closes on the last line of the
  field being scanned, so an interlaced short field closes it one line
  earlier instead of carrying it open into the next field, which started
  that field's picture a line early. The Video Toaster 4.2 switcher screen
  was the visible case. The A1000's original Agnus closes the window on
  line zero of the next field instead, so there an open window now shows
  each field's last line.
- Native screenshots (`--native-screenshots`, the native screenshot
  shortcut and the control protocol's `capture.screenshot` with
  `native: true`) of interlaced software that alternates its per-field
  images without reading the long-field flag are no longer combed one line
  apart when the images landed on the opposite fields. As the window's
  deinterlacer already did, the capture puts the short field on the even
  rows when that order is clearly smoother on four consecutive pairs of
  fields; blank, moving or ambiguous pictures keep the long-field order.
  Kang Fu (CD32) showed its GREED splash text combed.
- A netplay control link (setup, disk changes and the spectator feed) no
  longer fails with "setup data exceeds receive window" when the receiver
  holds a window of data behind messages its session has not taken yet,
  as a spectator catching up on a long backlog could. The sender counted
  those held packets as delivered and ran a whole window past what the
  receiver could accept; it now waits for the receiver to take them.
- An animated GIF clip no longer plays some frames slowly in web
  browsers. A frame that the next one replaced a centisecond later got a
  one-centisecond delay, which browsers show for ten; it happened at
  `[recording] clip_fps` rates above 50, above about 45 on an NTSC
  machine, and wherever frames were presented unevenly. No frame is now
  shorter than two centiseconds: a frame replaced sooner is dropped, and
  the clip keeps its length.
- Address decode on the Gary, Gayle and Fat Gary boards follows what each
  part can see, from the Commodore specifications:
  - The custom register bank repeats every `$200` inside any page that
    selects it (`$DFF200` is `$DFF000` again); the chips receive only
    RGA8-RGA1. Fat Gary selects the registers at `$C00000`-`$CFFFFF` and
    `$DFC000`-`$DFFFFF`.
  - On the A500, A1000, A2000 and CDTV the CIAs answer throughout
    `$A00000`-`$BFFFFF`: CIA-A wherever A12 is low, CIA-B wherever A13 is
    low, both where both are. CIA-A is on the low data byte and CIA-B on
    the high one: the byte a selected chip does not drive floats, and
    reading it does not read the chip. Gayle and Fat Gary keep the two
    standard pages.
  - The Kickstart ROM is mirrored at `$E00000` on the A500, A2000, A600
    and A1200, and at `$A80000`-`$B7FFFF` on the A600 and A1200.
  - While OVL is asserted the ROM fills `$000000`-`$1FFFFF` on Gary and
    Gayle boards and `$000000`-`$07FFFF` on Fat Gary. Gary takes OVL from
    CIA-A, so a program can assert it again; Gayle holds it in a latch
    that the first write to CIA-A clears until the next reset.
  - Fat Gary's interrupt-enable latch gates the chipset interrupts at the
    CPU. It answers every word of `$DF8000`-`$DFBFFF`, not only the
    documented `$DF809A`.
- A3000, A4000: a ROM read takes the bus cycle Fat Gary's ROM timing
  jumpers set, eight CPU clocks on the A3000 and six on the A4000, and one
  cycle delivers a longword. It was four clocks a word on every board.
- Ramsey (A3000, A4000): a control write takes effect at the next
  refresh, and in precise mode a motherboard RAM cycle costs what the
  mode in force makes it cost (standard, page hit, page miss, skip,
  burst). The register powers up with the specification's defaults,
  refresh every 238 clocks on a 25 MHz board, and a warm reset no longer
  clears it.
- A1200, A4000, CD32: a long access to the custom registers takes two bus
  cycles, each word read or written on its own. They are a 16-bit port;
  only chip RAM is 32 bits wide.
- OCS and ECS machines: a long write to the custom registers lands each
  word on its own bus cycle. With MOVE.L to an absolute address
  (`move.l d0,$dff180`), MOVE.L from memory (`move.l (a0)+,$e0(a6)`),
  MOVEM.L, and any long write on a 68010 or an accelerated CPU, both words
  used to land together after the second cycle, so the first register of
  the pair (COLOR00 of a write to `$DFF180`, the high half of a bitplane
  or Copper pointer) changed two colour clocks late. MOVE.L from a
  register or an immediate to `(An)` or `d16(An)` was already right. On a
  68020 or faster in an ECS machine, a long register read now waits for
  its data once per word, as on the AGA machines. On a 68020 or faster in
  any machine, a long at an odd register address (`move.l d0,$dff181`)
  runs as a byte, a word and a byte and reaches all three registers; it
  used to run as two words and miss the third.
- 68010: conditional branches take the 68010's own times. A Bcc that is
  not taken costs 6 clocks with a byte displacement and 10 with a word,
  and outside loop mode a DBcc costs 10 clocks with its condition true and
  16 when its count expires; all four ran on the 68000's 8, 12, 12 and 14.
  A `dbra` delay loop is two clocks longer per exit and a fall-through
  `bne` two clocks shorter, which moves beam-timed code on a 68010 by up
  to a colour clock per branch.
- 68010: a MOVE from memory to an absolute long address
  (`move.l (a0),$dff180`) writes before its second extension-word
  prefetch, as on the 68000. The write used to come one bus cycle late.
- 68010: a MOVE to `-(An)` prefetches before it writes and writes a long
  low word first, as on the 68000. It used to write first, high word
  first, and take two clocks too long.
- 68010: an interrupt request is sampled two colour clocks ahead of its
  recognition deadline, as on the 68000, which has the same bus interface.
  It was sampled with no lead, so a handler that interrupts beam-timed
  code on a 68010 started four to twelve CPU clocks late on lines where
  one or two lores bitplanes are fetching.
- 68010: instructions take the 68010's own times from the Section 9
  tables of the M68000 user's manual. About 700 of 1,900 instruction
  forms used to run on a 68020-style figure or on the 68000's without its
  internal clocks: MOVE `(An),Dn` ran a clock long, EOR `Dn,Dn` four
  long, and long register arithmetic, ADDQ.L, Scc, TAS and MOVE from SR
  two to six clocks short. Internal clocks now fall where they do inside
  the instruction instead of after its last bus cycle, so DMA holding the
  bus off no longer swallows them, and DBcc loop mode runs each loop body
  and its DBcc as the pairs the manual times. Where photographs of an
  A500 with a 68010 disagree with the manual the measurement is used:
  ADDQ.W and SUBQ.W to an address register take 8 clocks, CMP.L from
  memory 4 plus the operand fetch, ADDA.L and SUBA.L from a register or
  immediate 8 plus the fetch, MOVE.L `Rn,-(An)` 12, and a taken TRAPV
  40.
- 68010: MULU, MULS, DIVU and DIVS take the 68010's times and prefetch
  where it does. The multiplier prefetches after it computes and the
  divider before (DIVU after a 16-clock lead-in), the reverse of the
  68000. MULU takes 40 clocks and DIVU 108 for any operand, MULS 40 (42
  with a negative multiplier) and DIVS 118 when neither operand is
  negative (the manual's 122 otherwise), each plus its effective address
  time. They used to run on a flat 42 clocks for a multiply and the
  68000's worst-case 140 and 158 for a divide, all prefetching first.
- ECS and AGA, tall programmable screen modes (DblPAL, DblNTSC,
  Productivity and others):
  - VPOSR and VPOSW carry vertical bits 9 and 10, so beam polls no longer
    wrap at line 512. A VPOSW write clears the long-line flag.
  - SPRxCTL bits 6 and 5 (SV9, EV9) are decoded: a sprite, such as the
    Workbench pointer, can sit on line 512 and below.
  - The long field of an interlaced programmable scan is VTOTAL + 2 lines.
  - A programmable scan alternates long and short lines unless
    BEAMCON0.PAL or LOLDIS is set.
- ECS and AGA: reset returns Agnus to the board's PAL or NTSC standard,
  whatever BEAMCON0 last selected. BEAMCON0.LPENDIS makes VPOSR and
  VHPOSR read the running beam instead of the light-pen latch.
- An OCS NTSC Agnus reports chipset ID `$10` in VPOSR.
- AGA sprites: with FMODE.SSCAN2 set, SPRxPOS bit 7 enables vertical scan
  doubling for that sprite alone.
- AGA: HBSTRT and HBSTOP carry Lisa's fine position bits (35 ns steps)
  and apply once BPLCON0.ECSENA and BPLCON3.EXTBLKEN are set. DIWHIGH's
  fine bits move the display window edges in 70 ns steps (35 ns on a
  super-hires canvas). Six-plane HAM works in super-hires. LISAID reads
  `$FCF8` on the A4000.
- ECS Denise:
  - BPLCON3 latches every write; ECSENA only enables what its bits
    select. The 8373 keeps BRDRBLNK, BRDNTRAN, ZDCLKEN and EXTBLKEN and
    ignores the sprite-resolution, playfield-offset and border-sprite
    bits, which are Lisa's.
  - Programmable horizontal blanking needs BPLCON3.EXTBLKEN and ECSENA as
    well as BEAMCON0.BLANKEN. BLANKEN alone no longer blanks the picture.
- OCS Denise ignores BPLCON2.KILLEHB.
- AGA dual playfield with BPLCON4's BPLAM set: Lisa picks the playfield
  that wins and adds the playfield 2 palette offset before it applies the
  BPLAM XOR, so the colour comes from the register the hardware uses.
  The XOR used to come first.
- AGA HAM6 loads the full 24-bit base colour and keeps both nibbles of
  each component it holds: modifying blue in `$123456` gives `$1234AA`.
  With BPLAM set, HAM6 and HAM8 decode the masked plane bits for the
  control code and palette index, and take the new component from the
  unmasked planes, so a masked HAM picture no longer shows wrong colours.
- Writing `$0000` to Paula's SERDAT clears the word waiting to be sent
  and lets a transmission already under way finish, as on an A500. A
  framed NUL (`$0100`) still transmits.
- A1200 and A4000: the blitter's final destination write takes the next
  free bus slot ahead of a waiting CPU, while fixed DMA keeps its priority.
  A CPU polling for the finished word sees it one access sooner.
- Workbench 1.3 no longer shows the year as 1978 when an MSM6242 battery
  clock is fitted (#985). The clock gave the year within its century (26
  for 2026), which Kickstart 1.3's `SetClock LOAD` reads as 1978, also
  under the AROS ROM when a 1.3 startup-sequence runs it. It now counts
  years since 1900 (126), as AROS writes the clock and as WinUAE and vAmiga
  present it. Kickstart 1.3 now reads the right date up to January 2046,
  where Kickstart's own count of seconds since 1978 overflows.
- The bundled zz9k crypto board verifies RSA-4096 signatures. A 4096-bit
  verify with the usual public exponent, 65537, ran out of the plugin's
  per-call instruction budget and took the board offline, so software
  using it stopped getting answers from it; a 3072-bit verify used 84% of
  the budget. The board's RSA moves to rsa 0.10, whose verify costs less
  than half as much, and its worst case (a 4096-bit key with a 32-bit
  exponent) now completes. WebAssembly boards also get 100 million fuel
  units per call instead of 50 million (see docs/zorro.md), so that worst
  case keeps a 2x margin; the budget only stops a runaway plugin.
- The zz9k board's P-256 key exchange and ECDSA arithmetic no longer takes
  branches that depend on secret values: it is built on crypto-bigint
  0.7.11, which fixes RUSTSEC-2026-0387 (0.7.5 was also yanked). The move
  to rsa 0.10 also retires RUSTSEC-2023-0071, which concerned private-key
  operations the board never performs.

### Compatibility

- States written by 1.2.0 and earlier carry no firmware identities and load
  as before, unchecked, with a warning naming the built-in firmware their
  boards map. 1.2.0 would skip the new chunk (with a log line), but see
  the next entry.
- The expansion-board chunk (`ZORR`) moves to version 2, which adds the
  Buster arbiter and A4091 SCRIPTS transfers in progress. 1.3.0 reads the
  version 1 chunks of 1.2.0 and earlier by migration, resuming their boards
  as they ran before. Every state has this chunk, so 1.2.0 refuses all
  states 1.3.0 writes ("ZORR chunk (expansion boards) is version 2, newer
  than the version 1 this build reads"). The container stays at version 82
  and every other chunk keeps its version.
- The bundled zz9k board's plugin module has changed. A state with a
  `[zz9k]` board saved by 1.2.0 still loads, unchecked as above, but the
  board goes offline at its next request, because the saved plugin memory
  belongs to the old module. Boot such a machine afresh and save a new
  state. A state saved by a build that records firmware identities is
  refused with an error instead.
- Save states gain optional fields for Ramsey's DRAM-depth jumper and
  Agnus's board PAL/NTSC standard. States written before load as before
  and take both from the machine they describe; no chunk version moves.

## 1.2.0 - 2026-11-21

### Added

- A video slot, with an emulated NewTek Video Toaster 4000
  (`[video_slot] card = "toaster"`) and the NewTek Video Flyer beside it
  (`flyer = true`). The NewTek switcher (Toaster 4.x) starts and runs with
  its muxes, fader, keys, framestores, wipes and digital effects; the card's
  inputs, recordings and Flyer drives are folders in a host `media` folder,
  ffmpeg decodes video inputs, and the Preview and Program outputs open in
  monitor windows, Program recording to MP4 or AVI. The Flyer plays clips
  and sequences into inputs 3 and 4 with their sound, the `flyerclip` and
  `flyer-convert` tools (source and Homebrew builds) convert video files to
  and from Flyer clips, and an MCP client can drive the Toaster software
  through its ARexx ports and manage Flyer clips (`toaster_*` and `flyer_*`
  tools). The Toaster software and the Kickstart ROM are not included (see
  docs/guide/configuration.md).
- An `A2000` machine profile (`--model A2000`, `[machine] profile = "A2000"`,
  and in the configuration screen's machine selector): the B2000 Rev 6.x
  board, with the 8372A Agnus and OCS Denise, 1M of chip RAM, the
  battery-backed MSM6242 clock and its Zorro II slots. The Rev 4.x and late
  Rev 6 boards are overrides on it (see docs/guide/configuration.md). The
  FS-UAE and WinUAE importers map their `A2000` to it.
- `--terminal` (macOS and Linux) shows and drives the machine in a terminal
  that speaks the Kitty graphics and keyboard protocols (kitty, Ghostty,
  WezTerm) instead of a window, including over SSH with no display server.
  F12 is the host key; `--terminal-fps` caps the frame rate and
  `--terminal-log` sets the log file (see docs/guide/terminal.md). The
  terminal is given back however the session ends, including on SIGTERM,
  SIGHUP, SIGINT and SIGQUIT (exit status 128 plus the signal number), and
  the default log file is always a new, owner-only file.
- `tools/publish-web` packs a floppy title, described by the same manifest
  as the Player kit, into one self-contained HTML file holding the browser
  emulator, the AROS boot ROM, the disk images and the licence texts. The
  page requests nothing but itself, so it runs from any static host or
  straight from disk, with keyboard, mouse, gamepad and touch controls, a
  DF0 list for multi-disk titles, disk changes kept in the visitor's
  browser and, when the manifest allows it, a quick save state (see
  docs/guide/publishing.md).
- High-density floppies: 1,802,240-byte HD ADFs, HD DMS archives, extended
  ADFs whose AmigaDOS tracks hold 22 sectors, and HD ADFs in ZIP files load
  in every drive. As on an HD mechanism, density follows the inserted disk:
  an HD disk turns at half speed with 22 sectors per track and the drive
  answers the ID poll as an HD drive only while one is in, so DD disks run
  as before. The guest needs an HD-aware `trackdisk.device` (Kickstart 1.x
  has none); IPF images of HD disks are still refused.
- Video recordings can be MP4 files (H.264 video, AAC sound) made by the
  host's ffmpeg: `[recording] video_format = "mp4"` or **Recording -> Video
  Format**. The recorder still captures its lossless AVI and hands it to
  ffmpeg in the background when recording stops, removing the AVI only once
  the MP4 is written; without ffmpeg, or with one lacking libx264, the AVI
  is kept. `[recording] ffmpeg` or `COPPERLINE_FFMPEG` names the program,
  and AVI stays the default (see docs/guide/ui.md).
- Files named on the command line or opened from a file manager start what
  they are: floppy images boot in DF0 (several form its swap playlist),
  WHDLoad archives, game folders and slaves boot directly, CD images go in
  a CD32 or CDTV drive, and a `.toml` file loads as the configuration. The
  Windows installer registers **Open with** entries for them, the macOS
  application declares them to Finder, and the AppImage tools archive adds
  `copperline-desktop-setup` to register them per user (see
  docs/guide/getting-started.md).
- `[chipset] genlock = true` fits an external genlock supplying sync:
  BPLCON0.ERSY then slaves the beam to it, so `VPOSR`/`VHPOSR` keep
  counting, instead of stopping the counters as an empty genlock socket
  does. Kickstart's genlock probe finds it and hides the 31 kHz modes a
  genlock cannot follow. A netplay guest takes the host's setting.
- CD subcode R-W data (CD+G graphics) reaches the CD32 and the CDTV from
  images that stored it: a CloneCD-style `.sub` file beside the image, a cue
  sheet `CDG` track, or a CHD with raw subcode. The CDTV drive now delivers
  subcode bytes at all, behind SCOR, while a disc plays.
- `[[tape]]` puts a SCSI tape drive on the `[scsi]` controller. The
  cartridge is a host directory with one file per tape file, or a single
  host file; the files hold only the data, so `tar` archives are tape files
  as they stand (see docs/guide/configuration.md).
- The CDTV's battery-backed bookmark RAM is kept in a file, so title saves
  and preferences survive between sessions: `cdtv-bookmark.bin` in the
  `[paths]` nvram folder by default, another file with `[cd] nvram`, and
  session-only as before with `nvram = ""` or under `--factory`.
- `[audio] live_lead_ms` sets how much sound the live output keeps ahead of
  the host's audio device, 50 to 1000 milliseconds (default 150, the lead
  it always had). A machine near the host's limit, such as a Video Toaster
  with its Flyer playing a project, sounds smoother with a longer lead, at
  the cost of the sound trailing the picture by that much.

### Changed

- With the default `mouse_capture = "click"`, a fullscreen window that shows
  only the display (status bar hidden, no keyboard, MT-32 or Coppersynth
  strip) takes the mouse without a click, as `auto` does: at start-up, on
  focus, on entering fullscreen or hiding the status bar, and when a menu or
  panel closes. Every click there would land on the display anyway, so a
  session started fullscreen no longer needs one before the Amiga pointer is
  the only one on screen. Wherever a mode grabs unasked, a machine started
  by clicking the launcher's Run now takes the grab, as one started from a
  pad or the keyboard already did.
- `[cpu] unimplemented = "trap"`, the default, now covers the 68040 as well
  as the 68060: the transcendental instructions, FMOVECR, packed decimal and
  denormalized or unnormalized operands raise the exceptions 68040.library
  handles, as on the real chip. Without that library such an instruction
  ends in a Line-F exception (Software Failure #8000000B under AmigaOS);
  `unimplemented = "native"` computes them in the core as before. The
  68EC040 and a 68040 with `fpu = false` are unaffected.
- The CPU core is the published m68k 0.17.1, with conformance fixes found
  by a bare-metal CPU test suite: DIVU/DIVS and CAS/CAS2 flags, no spurious
  trace after an exception, each model's RTE and address-error or bus-fault
  frame formats, FPU exceptions enabled in FPCR taken through their vectors
  (they were ignored), and MMU table searches that write the used and
  modified bits back into the descriptors. A 68030 root pointer's limit is
  now enforced.
- `[cpu] jit` with the MMU in use (MMULib on a 68040, for example) costs
  about a quarter less host CPU time, from translated-memory,
  indexed-address and bitfield fast paths in the CPU core and a cheaper JIT
  boundary check.
- `[cpu] jit` runs the `[copperhf]` device driver and the `[[filesys]]`
  handlers at CPU speed: their boot ROMs are mapped as local memory, like
  Kickstart, instead of costing an expansion-bus access for every opcode.
  Filesystem-heavy work on those volumes takes less than half the emulated
  time it did. The precise core is unchanged.
- `--gdb`, `--gdb-gui` and `copperline-ctl --dap-listen` accept only
  loopback addresses unless `--allow-remote-debugging` is given, and every
  address a hostname resolves to must pass. The control server never prints
  its token: it prints its endpoint and the `--control-info` file, creating
  a temporary one when none is named, and its tokens always come from the
  operating system's random source. A WebAssembly board is limited to one
  linear memory of 320 MiB and a table of 65,536 elements.
- `[[filesys]]`, `--run` and WHDLoad host-directory volumes report the disk
  type `DOS\1`, a plain FFS disk, as the UAE filesystem does, instead of
  Copperline's own `CLFS`. Software that lists only `DOS\0`-`DOS\5` volumes,
  such as the Video Toaster's file requesters and `C:Info`, now shows them.
- `[[filesys]]`, `--run` and WHDLoad host-directory volumes carry a fixed
  date, 1 January 1978, instead of the host time their handler started, and
  so do the volumes Copperline builds from a host directory for an `[ide]`
  or `[scsi]` drive, so identical runs no longer vary with the host clock. A
  machine with no battery clock that boots from a host directory starts its
  clock at that date; fit an RTC, or seed one with `rtc_time` /
  `--rtc-time`, for another.
- The bundled AROS ROM is rebuilt from upstream master b6dcaeeaa2
  (2026-11-19). Upstream fixes reaching it include a task switch that could
  leave a signalled task never dispatched again, DOS allocations no longer
  taken from the top of memory (where they collided with CD32Load's
  copies), amigavideo blitter limits and chip-RAM checks, ATAPI media
  changes, and the CD32 `cd.device` interrupt-mask update that could stop
  I/O in an interrupt storm (see assets/aros/README.md).
- The browser, libretro and publisher-kit player frontends are now members
  of the repository's Cargo workspace. They share the root `Cargo.lock` and
  build into the root `target/` directory, so a source-built libretro core
  is at `target/release/` rather than `crates/copperline-libretro/target/release/`.

### Fixed

- `A500OCS` with `[scsi] timing = "period"` now selects the A590 sidecar's
  `seagate-st125n` period drive profile, matching `A500`, `A500+`, `A1000`,
  and `CDTV` rather than falling through to the big-box A2000HD profile.
- The VS Code extension's `attach` launch schema now exposes the `windowed`
  boolean option (default `true`) supported by `copperline-ctl --dap`.
- `copperhf.device` implements `AbortIO`. A held `TD_ADDCHANGEINT` is
  released with `IOERR_ABORTED`, so a task that exits without
  `TD_REMCHANGEINT` no longer waits forever, and a read or board-answered
  command still queued on the board is withdrawn. Writes already on their
  way to the medium complete normally.
- On macOS, switching away with Cmd-Tab no longer leaves the Amiga holding
  Left Amiga. Mouse clicks stopped working after switching back (Intuition
  read each one as a screen drag) until Cmd was pressed again in the
  window. Any key or keyboard-joystick control held on the host keyboard
  while the window loses the focus is now released; `--key-after`,
  `--script` and control-protocol key holds still end at their own release.
- The Windows uninstaller removes its Start Menu and desktop shortcuts even
  when another program has one of them open at that moment. It used to leave
  such a shortcut behind.
- On 68020 and faster machines, an interrupt that a program leaves pending
  in INTREQ and unmasks in INTENA for only a few colour clocks is now
  taken. The CD32 Classic Lotus Trilogy froze at the Lotus 1 race screen,
  with only the HUD drawn, waiting for a handler that never ran.
- An ECS Agnus 8372A machine with 512K of chip RAM mirrors that RAM at
  `$080000`, `$100000` and `$180000`, as an OCS machine does. Loaders that
  size chip RAM by looking for the alias no longer take the default
  512K + 512K ECS A500 for a 1M-chip machine; a cracked Cannon Fodder ended
  in a Guru there.
- AGA playfields and sprites move in Lisa's 35 ns steps: BPLCON1's H1/H0
  bits scroll a lo-res playfield by quarter pixels and H0 a hi-res one by
  half pixels, and SPRxCTL's two fine position bits move a sprite by 70 ns
  and 35 ns in every display mode, not only the 70 ns bit in super-hi-res.
  Sprite-playfield collisions compare at the same pitch. SANITY's Roots 2.0
  lines its sprite screen up with its colour-bank switches this way.
- AGA hi-res and super-hi-res scroll counters wrap at the width of the
  selected resolution, correcting where a super-hi-res scroll wraps with
  32-bit fetches, and a bitplane fetch window that starts at colour clock
  zero keeps its geometry, its fetches before `$18` included, when DDFSTRT
  is rewritten behind the beam.
- A sprite armed by a CPU or Copper write with sprite DMA off is shown on
  every line, in that frame and in every later frame without sprite DMA,
  whatever its VSTART and VSTOP, until an SPRxCTL write disarms it, as
  Denise, which has no vertical comparator, does. It also sets CLXDAT bits
  in each of those frames, not only in the frame it was armed in.
- AGA sprites widened to 32 or 64 pixels by FMODE collide over every word
  they shift out, not only over their first 16 pixels.
- A Copper WAIT evaluated on line 255 compares the eight vertical bits as on
  any other line, so a WAIT for a line below `$80` releases there at once
  instead of waiting for the counter to wrap and count up to it again. The
  `WAIT $FFDF,$FFFE` idiom for reaching the lines after 255 is unaffected.
- After a CPU strobe of COPJMP1 or COPJMP2 the Copper spends a bus-request
  cycle before it fetches the new list, so the list's first MOVE lands two
  colour clocks later. A read-modify-write strobe such as `clr.w COPJMP1`,
  which strobes twice, no longer restarts the Copper from a half-written
  COP1LC when that first MOVE rewrites it.
- A chip-RAM write by a 68020 or faster CPU gets the cycle a BLTPRI-clear
  blit yields to a waiting CPU, as the CPU's other chip accesses do. Under
  a blit using all four channels such writes waited for the whole blit,
  slowing the CPU several hundredfold.
- VPOSR's V8 steps with VHPOSR's line byte, so reading VPOSR, VHPOSR and
  VPOSR again no longer reports line 0 for line 256, or line 256 at the
  frame wrap, and loops that count frames from the beam position no longer
  count extra ones. A 68000 long read of a custom register pair returns its
  first word from that word's own bus cycle, two colour clocks earlier than
  before.
- A CPU halted in `STOP` wakes on time for an audio DMA block-end
  interrupt. The handler could be entered thousands of colour clocks late,
  so programs that sleep between audio interrupts measured wrong intervals
  and refilled short blocks late.
- A `JOYTEST` write loads only bits 7-2 of each quadrature counter, keeping
  the two input bits, and `JOYxDAT` behind a joystick or CD32 pad returns
  the counter's bits 7-2 above the direction bits, as the chip does: a
  `JOYTEST` of `$FFFF` now reads back as `$FCFC`, plus the input bits, on
  either kind of port.
- The battery clocks at `$DC0000` can be set: the MSM6242 and RP5C01 take
  counter writes, stop and restart, and carry by their own rules, and the
  MSM6242's STOP, REST, 24/12, HOLD, BUSY and 30-second adjust work, so
  `SetClock SAVE` sets the time. A time the guest sets lasts for the session
  and its save states; the host clock is never changed, and the next power
  cycle starts from the host time or `rtc_time` again.
- An IDE drive reports the heads and sectors per track that its disk's
  Rigid Disk Block records instead of always 16 and 32, so a disk
  partitioned for another geometry keeps the end of its last partition
  reachable by a Kickstart `scsi.device` that addresses it by cylinder,
  head and sector. A disk without a usable RDB keeps 16 and 32.
- IPF weak bits read differently on each revolution, over a repeating
  cycle of eight, instead of identically every time.
- A ZIP-wrapped floppy image whose file name and extra field together run
  past 64 KiB no longer panics a build with overflow checks enabled; it is
  refused as release builds already refused it.
- An ADF in a ZIP written as a stream, with the entry's sizes and CRC in a
  data descriptor after its data rather than in its header, is read at
  either density. macOS Finder's Compress writes every archive that way,
  so an ADF zipped on a Mac was refused with "invalid ADF file size in ZIP
  archive".
- An IPF image whose gap sample is longer than a track is refused instead
  of aborting the process on an impossible allocation.
- A hard-drive or SD-card write that does not fit inside the drive is
  refused; it grew a raw image file, or panicked with an in-memory image.
  A dynamic VHD whose block table points past the end of the file, as a
  truncated copy's does, is refused at open, and a CHD's metadata is read
  one entry at a time, at most 256 entries and 1 MiB in all.
- Cue sheets: a FILE whose first INDEX is not at 00:00:00 keeps its later
  tracks on the sectors the sheet names (they read the wrong data before),
  a sheet saved with a UTF-8 byte order mark loads, a layout too long to
  address is refused, and so is a WAVE track claiming a sample rate above
  768 kHz.
- UAE extended ADFs, PCMCIA SRAM cards, the CD32 NVRAM and the RP5C01
  battery RAM are written to a temporary file that then replaces the old
  one, so a write cut short (a full disk, a killed process) no longer
  leaves the file short and its contents lost. The file keeps its mode
  and, on Unix, its owner and group.
- External floppy drives answer the /RDY ID probe while their motor is off,
  including before the first motor cycle, so boot-time probes can find DF1.
- Covered or minimised windows no longer leak GPU staging memory.
- A guest can no longer create a file, directory or rename target outside a
  `[[filesys]]` host directory on Windows by putting a drive letter in the
  name, nor open a DOS device such as `NUL` or `COM1` through one. Names
  containing `:` are refused on every host.
- A guest can no longer create, overwrite or rename a file onto
  `copperline.toml` in a `[[filesys]]`, `--run` or WHDLoad host directory,
  where a later run started from that directory would load it as its
  configuration, nor make a directory of that name or write it through
  uaelib's `debug_save`, in any letter case or with trailing dots or
  spaces.
- A file the host creates in a `[[filesys]]`, `--run` or WHDLoad host
  directory after the guest has looked for it and missed is found, as a
  listing already showed it, so a rebuilt `--run` program is picked up. A
  `.uaem` sidecar whose date holds a multi-byte character no longer panics
  the emulator.
- A `[[filesys]]` mount holds at most 96 open files and 32 unfinished
  directory scans, refuses negative `Read()`/`Write()` lengths and deletion
  of its own root, and logs an out-of-memory guest buffer once per request
  instead of once per byte.
- A `copperhf.device` read or write whose buffer is not guest RAM fails
  before any host I/O instead of first allocating and reading the full
  request length.
- A TCP serial or modem peer that stops reading no longer freezes the
  emulator: a write that cannot progress for one second drops the link.
  Input the guest has not read yet is limited to 64 KiB per link, during
  a modem call too, and an unterminated telnet subnegotiation keeps only
  its first 64 bytes.
- The GDB stub survives a client that resets, disconnects mid-packet or
  sends a malformed packet: the session ends as a detach and the server
  waits for the next client instead of exiting. A continue notices a client
  that has gone, a stray byte no longer hides Ctrl-C, a watchpoint covers
  at most 4096 bytes and a connection holds at most 32, and `qXfer` replies
  escape the program names that contain packet framing characters.
- A memory size too large to count in bytes, such as
  `--fast 17592186044424M`, is refused; a release build wrapped it to a
  size that was never asked for.
- The browser build stops downloading a linked disk image as soon as it
  passes the 64 MiB limit, including when the server sends no length.
- Save states carry the CPU's interrupt-sample latches and the chip data
  bus value, so a resumed run takes an interrupt that was recognisable at
  the save point on the same instruction as an uninterrupted run.
- The libretro core no longer publishes a chip-RAM pointer during netplay,
  where rollbacks replace the RAM buffers and a cached pointer would dangle.
- The libretro core announces its memory map with the command `libretro.h`
  defines, so a frontend's cheat search, memory viewer and achievement
  support see every memory region rather than only system RAM.
- The AppImage includes Copperline's licence and the AROS README and
  acknowledgements, as the other packages do.
- Netplay: a host accepts only small control messages from guests and
  spectators instead of buffering up to 512 MiB per link, sends one packet
  at a time to a peer that has not answered yet, and drops a spectator that
  acknowledges nothing for ten seconds during setup. An oversized or failed
  UDP datagram no longer ends a session (it did on Windows), and a host
  cannot make a guest load drive sound samples from a path of its choosing.
- Loading a save state logs a warning for each host file, directory, plugin
  module or network backend the state names that the running session had not
  opened. `SECURITY.md` now states which inputs are trusted: a save state has
  the same access to the host as a configuration file.
- Command-line help is written to stdout. Options accept `--flag=value`,
  misspelled options suggest close matches, and fatal desktop-launch errors
  appear in a native dialog.
- Opening a selection of files Copperline cannot combine from a file manager
  (two CD images, an archive with a disk image) shows the reason in a dialog
  instead of exiting with nothing shown.
- WHDLoad archive extraction limits each member to 256 MiB, each operation
  to 1 GiB of decoded data and 16,384 entries. Oversized or malformed packages
  fail with an error and incomplete staging is removed.
- Windows installers support per-user and all-users installation, update
  existing installations, and preserve settings and saves on uninstall. The
  shipped executables carry their product name and version in
  **Properties -> Details**.
- The manual identifies its package version and source revision, and includes
  troubleshooting, known limits and compatibility notes.
- A control-protocol breakpoint condition that names `d0`-`d7` or `a0`-`a7`
  tests that register. The names were read as the hex constants `$D0`-`$A7`,
  so a conditional breakpoint set from an IDE through the debug adapter
  compared a constant.
- `--pcmcia-cf`, `--pcmcia-sram`, `--serial-device`, `--insert-cd-after`,
  `--waveform`, `--warp-boot`, `--warp-until` and `--profile-live-audio` start
  the machine when given on their own. They opened the launcher, which
  dropped them.
- In the Debug layout, `Cmd+Shift+G` / `Alt+Shift+G` saves a GIF clip instead
  of toggling input ownership, and `Cmd+Shift+V` / `Alt+Shift+V` pastes as
  keystrokes.
- `[machine] mem_controller` ignores case and surrounding spaces, the
  `[chipset] agnus` error lists `8372B`, the rewind-is-off notice names the
  *Emulation Settings* menu, and the MCP description of `copper.list` gives
  its real default start.
- The WebAssembly board host is built with wasmtime 36.0.21, which fixes
  RUSTSEC-2026-0566, RUSTSEC-2026-0569 and RUSTSEC-2026-0571.

### Compatibility

- No configuration key or command-line option is removed or renamed. Save
  states keep container version 82 and every chunk keeps its 1.1.0
  version: what this release adds to a state (the video-slot card, tape
  drives, and new CPU, chipset, drive and board fields) is in new fields
  that older states lack and load with defaults, so this build reads 1.1.0
  states. A WebAssembly board plugin, or a state of one, that needs more
  than 320 MiB of linear memory or a table of more than 65,536 elements is
  refused.
- The built-in `copperhf.device` driver has changed, and it runs from a
  board ROM that save states do not carry, so a 1.1.0 state saved with a
  `[copperhf]` drive attached can hang once loaded in this build (a
  Kickstart 3.1 A1200 state saved while booting from one stops at an empty
  Workbench screen). Boot such a machine afresh and save a new state.
- Compatibility is one-way: 1.1.0 cannot read any state this release
  writes, because its decoder requires fields that are no longer written,
  the floppy drives' `external_id_mode` and the device clock's wall-clock
  fields.
- Netplay still needs the same Copperline build on every peer, so a 1.2.0
  peer cannot play with a 1.1.0 one.
- On a 68040 with an FPU, the default `[cpu] unimplemented = "trap"` now
  leaves the instructions the 68040 does not implement to 68040.library. A
  bare Kickstart, a `--run` program on the bundled AROS ROM, or a WHDLoad
  game that uses them without that library stops with a Line-F exception;
  `unimplemented = "native"` restores the 1.1.0 behaviour. Software that
  enables FPU exceptions in FPCR now takes them.
- A GDB or TCP DAP listener on a non-loopback or wildcard address needs
  `--allow-remote-debugging`. The control server no longer prints `token=`
  on stderr; scripts read the token from the `--control-info` file, or from
  the temporary one whose path it prints.
- A file named on the command line is taken as what its type says: floppy
  images, WHDLoad archives and folders, CD images and `.toml` files are no
  longer the Kickstart ROM path. A `.rom`, `.bin`, extensionless or
  otherwise unrecognized name still is.
- The refreshed AROS ROM leaves a booted machine about 3 KB less free
  memory, and its partition.library has lost its table-writing functions,
  which moves the offsets of every function after them: HDToolBox or
  `C:Partition` from an AROS m68k disk built before that change calls the
  wrong functions under this ROM. The ROM also reaches the boot block at a
  different moment and several chipset timing fixes above move events, so
  `--expect-screenshot` references and recorded input scripts made with
  1.1.0 may need to be made again.
- A cue sheet whose FILE starts at an INDEX other than 00:00:00, with no
  INDEX 00 before it, is laid out as the sheet says: later tracks in that
  file move to the sectors it names, and a lone track of that kind starts
  at LBA 150 behind a 150-sector pregap instead of at LBA 0.
- Three inputs that silently did the wrong thing now do what the manual
  says. A scripted key written as `0` (`--press-after 5 0`) is the zero key;
  it was read as raw key code 0, the backtick key, which is still available
  as `0x00`, the form recorded input scripts use. `copperline-ctl --repl`
  given a method reports an error; the method was never sent. A number after
  `--expect-screenshot SECS PATH` that is not a valid tolerance, such as
  `1.5`, is an error; it was taken as the ROM path.

## 1.1.0 - 2026-10-31

- Added scheduled floppy ejection with `--eject-disk-after`, including the
  equivalent input-script directive.
- The launcher remembers menu settings and offers media search folders through
  `[paths]`; `--factory` bypasses saved defaults and an executable-side config.
- CIA-A and CIA-B save-state chunks moved from version 1 to 2 for corrected
  pulse-output semantics. Version-1 chunks migrate on load; a 1.0.x reader
  cannot read the newer CIA chunks. The container remains version 82.

## Earlier compatibility milestones

| First release | Change | What to do with older files |
|---|---|---|
| 0.21.0 | The CD32 FMV module became opt-in. | Set top-level `fmv = true` (or `fmv_rom = "path"`), or choose an **FMV module ROM** in the launcher, when the cartridge is wanted. |
| 0.20.0 | Save states changed from the flat format to named subsystem chunks (container 81); thumbnails and metadata then introduced container 82. | Recreate states made by 0.19 and earlier. Current readers accept container 81 without thumbnails and container 82. |
| 0.18.0 | LIDE gained named `drive0` through `drive3` keys. | The old `[lide] drives` array still loads; a named key wins for its slot. Saving from the launcher writes the named form. |
| 0.15.0 | FluxBridge replay speed became `replay_speed` / `--floppy-replay-speed`; `bridge_auto_cache` was removed. | The old `bridge_speed` key and `--floppy-bridge-speed` flag remain aliases. Remove `bridge_auto_cache`; there is no background sweep to enable. Replay speed accepts `normal` / `fast` or the older 100 / 200 values. |
| 0.3.0 | `[machine] model` became `profile`; `[emulation] speed` was retired. | `model` remains an alias in `[machine]`. Remove `[emulation] speed`: it is accepted with a warning but ignored. Use `[cpu] clock_mhz` / `speed` for CPU speed and the warp controls for host pacing. |

`[audio] audio_filter` also accepts the spelling `filter`. When updating a
config, keep the canonical key only; specifying both an alias and its canonical
key produces a duplicate-field error. Unknown keys are rejected rather than
silently ignored. The troubleshooting guide in the manual describes recovery
steps and save-state media requirements.
