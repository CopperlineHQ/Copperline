# The window, status bar, and menus

Copperline opens a single window: the emulated display presented at a
TV-like 4:3 aspect ratio, above a status bar with the machine's controls.
The window scales continuously when resized.

When Copperline is started from Finder, Explorer, or the installed Linux
desktop entry, fatal session errors also appear in a native error dialog.
Configuration-screen Run and auto-launch failures remain on the screen's
status line so the settings can be corrected. Command-line syntax errors
and headless captures, benchmarks, debugger servers, and listing commands
report to stderr without opening a dialog; their exit statuses are unchanged.

The display defaults to VSync presentation on all desktop platforms; toggle it
live under ***Video Settings -> VSync*** (saved as `[display] vsync`). For
Wayland presentation profiling (`COPPERLINE_PRESENT_PROFILE=1`), Linux Vulkan
setup, or Windows `WGPU_BACKEND` / `WGPU_ADAPTER_NAME` selection, see
[Graphics, Vulkan, Wayland, and Windows backend issues](troubleshooting.md#graphics-vulkan-wayland-and-windows-backend-issues).

## Keyboard shortcuts

The app shortcut modifier is `Cmd` on macOS and `Alt` on Linux/Windows.
Letter shortcuts follow the host layout. On French AZERTY, press the
key marked **Q** with **Alt** to quit. The ten quick-save and quick-load
slots keep their number-row positions, even on keyboards where typing
a digit requires Shift. Shortcuts on punctuation keys with Shift keep their
US key positions too.

| macOS | Linux/Windows | Action |
|---|---|---|
| `Cmd+Q` | `Alt+Q` | Quit (also the [menu's](#and-last) last row; a [calibrated gamepad's](input.md#gamepad-calibration) optional Quit hotkey, held, quits too) |
| `Cmd+E` | `Alt+E` | Open / close the menu (also the status bar's hamburger button); releases a captured mouse |
| `Cmd+Option+S` | `Ctrl+Alt+S` | Save a native screenshot at the original pixel size |
| `Cmd+S` | `Alt+S` | Save the displayed picture with its current effects (`copperline-screenshot-<YYYYMMDDHHmmSS>.png` in the [screenshots folder](#where-files-go); the on-screen confirmation overlay is not part of the saved image) |
| `Cmd+R` | `Alt+R` | Start / stop a video-with-audio recording (below) |
| `Cmd+Shift+R` | `Alt+Shift+R` | Start / stop an input recording (below) |
| `Cmd+Shift+V` | `Alt+Shift+V` | Paste as keystrokes: type the host clipboard's text on the emulated keyboard (also **Input Settings -> Paste as Keystrokes**) |
| `Cmd+Shift+G` | `Alt+Shift+G` | Save the last few seconds of the display as an animated GIF or APNG (`copperline-clip-<YYYYMMDDHHmmSS>.gif` or `.png` in the [recordings folder](#where-files-go); see [Saving a GIF or APNG clip](#saving-a-gif-clip)) |
| `Cmd+Shift+S` | `Alt+Shift+S` | Save a state (`copperline-state-<YYYYMMDDHHmmSS>.clstate` in the [states folder](#where-files-go)) |
| `Cmd+Shift+L` | `Alt+Shift+L` | Open the [Load State browser](#load-state-browser) |
| `Cmd+1`..`Cmd+9`, `Cmd+0` | `Alt+1`..`Alt+9`, `Alt+0` | Quick-save to numbered slot 1-10 |
| `Cmd+Shift+1`..`Cmd+Shift+0` | `Alt+Shift+1`..`Alt+Shift+0` | Quick-load from that slot |
| `Cmd+D` | `Alt+D` | Swap the first drive with a queued playlist to its next disk |
| `Cmd+G` | `Alt+G` | Capture / release the host mouse (clicking the display also captures) |
| `Cmd+B` | `Alt+B` | Toggle the [Debug layout](../debugger/window.md) |
| `Cmd+Shift+B` | `Alt+Shift+B` | Press the freezer cartridge's button: enter its monitor (`[cartridge] model`, see [Configuration](expansion.md#freezer-cartridge)) |
| `Cmd+K` | `Alt+K` | Toggle the [Console](../debugger/console.md) in Debug layout |
| `Cmd+J` | `Alt+J` | Toggle joystick input mode: gamepad / keyboard (also the status-bar icon) |
| `Cmd+M` | `Alt+M` | Turn the monitor bezel off, or back on to the chosen front (**Video Settings -> Monitor Bezel** picks it; `[display] bezel` sets the start-up value) |
| `Cmd+Shift+A` | `Alt+Shift+A` | Cycle the audio output: Default, each host device, then Disabled (also **Audio Settings -> Audio Output**) |
| `Cmd+A` | `Alt+A` | Cycle Paula's audio filter: auto, on, off (also **Audio Settings -> Audio Filter**) |
| `Cmd+Shift++` / `Cmd+Shift+-` | `Alt+Shift++` / `Alt+Shift+-` | Raise / lower the parallel-port sampler input gain (only when a sampler is attached; also **Parallel Port -> Sampler Gain**) |
| `Cmd+Shift+>` / `Cmd+Shift+<` | `Alt+Shift+>` / `Alt+Shift+<` | Raise / lower the host mouse sensitivity (also the launcher's Input tab) |
| `Cmd+F` | `Alt+F` | Toggle fullscreen on / off |
| `Cmd+Shift+F` | `Alt+Shift+F` | Show / hide the status bar |
| `Cmd+P` | `Alt+P` | Toggle the [performance overlay](#performance-overlay) (`[display] perf_overlay` sets the start-up value) |
| `Cmd+W` | `Alt+W` | Toggle Warp Speed (turbo) on / off; one press also ends every warp a control client, a GDB client, the guest, or a boot phase engaged |
| `Cmd+Shift+W` | `Alt+Shift+W` | Cycle the Warp Speed limit: 2x, 4x, 8x, 16x, Max |
| `Cmd+Z` | `Alt+Z` | Rewind the machine one step (needs `[emulation] rewind` or **Emulation Settings -> Rewind**) |
| `Esc` | `Esc` | Close an open menu or overlay panel (in Debug controls, return to Play); otherwise passed through to the Amiga |
| `Ctrl+Amiga+Amiga` | `Ctrl+Amiga+Amiga` | Keyboard reset (warm reboot) |

Host modifiers that are passed through to the emulated keyboard map onto
the Amiga keyboard: Alt becomes Amiga Alt, Cmd/Super becomes the left/right
Amiga keys, and left Ctrl becomes Amiga Ctrl, so `Ctrl+Amiga+Amiga` is
typed naturally. The Amiga keyboard has no right Ctrl, so host right Ctrl
also acts as the right Amiga key -- handy on PC/laptop keyboards that lack
a right Super/Win key. Host `F11` types the Amiga Help key, and the ISO key
between left Shift and Z types the Amiga key in the same position.

All other keys reach the emulated machine through a bit-timed model of the
keyboard's microcontroller. It clocks each transition into CIA-A's serial
register over the emulated KCLK/KDAT lines, with the real handshake,
power-up stream, and recovery protocol, so software that drives the
keyboard hardware directly works too. `Ctrl+Amiga+Amiga` runs the
authentic reset protocol (reset warning, then KCLK held low), so the
reboot lands a fraction of a second after the chord, as on real hardware.

A reset does not let go of anything the hand is holding: mouse buttons,
joystick directions and fire buttons held down through
`Ctrl+Amiga+Amiga` stay held as the machine comes back up. Holding both
mouse buttons through the chord therefore opens Kickstart 2.0+'s *Early
Startup Control* (the boot menu), as on a real Amiga. With the default
`mouse_capture = "click"`, the click that captures the mouse is not
passed to the Amiga, so capture the mouse first and then hold the
buttons (see [Mouse capture](input.md#mouse-capture)).

During a netplay session only a few of these shortcuts apply; see
[Netplay controls](netplay.md#netplay-controls).

(keyboard-and-controller-navigation)=
## Keyboard and controller navigation

Everything the mouse can reach in the launcher, the menu, the status bar
and the overlay panels can be reached with the arrow keys or a
controller.

The arrows move the focus, which lights the control it is on. Return or
Space (or the pad's fire button) works it; `Esc` (or the pad's second button) steps
back out -- out of an open setting, then the page, then the surface.
Left and right move along the row, up and down to the row above or below;
at the edge of a surface the focus stays where it is. Controls that
cannot be pressed are skipped.

| Control | Return / fire |
|---|---|
| Buttons, tabs, the close gadget | Presses it |
| Tick boxes and cover art | Ticks it |
| Text boxes | Opens it for typing |
| `< value >` settings | Opens it; left and right change the value, Return closes it |
| Volume slider | Opens it; left and right move it |

Lists -- the games, the favourites, the host's disks -- are walked with
up and down, which move the list's own selection and scroll it. Right
steps to the tick beside a row and then out of the list; left leaves it.
The Boot Priority drives scroll the same way: stepping past the last
drive in view brings the next one in.

While a text box is open for typing it takes the editing keys a host text
field does: the arrows and Home/End move the caret, Shift selects, and the
host's copy, cut and paste shortcuts work. Return or Tab keeps what was
typed, `Esc` throws it away.

Stepping down off the foot of a surface reaches the status bar, and up
returns. Left out of a settings page returns to the category button that
opened it, and right opens that button's page. Walking off the bottom of
the menu closes it and leaves the focus on the menu button.

Clicking anything hides the focus and moves it to where the pointer
pressed, so going back to the keyboard resumes from there. While the
focus is shown the pointer highlights nothing; moving the mouse hides the
focus again.

A controller drives all of this with its d-pad, fire and second button.
Its [Menu button](input.md#gamepad-calibration) is the way in from a running
machine, and the way out too: the menu's last row is **Quit**, and the
Menu button *held* quits -- unless the pad's calibration bound a
separate Quit control, which then owns the hold instead.

The inspectors of the [Debug workspace](../debugger/window.md) -- the
debugger, Frame Analyzer and Console -- are not walked this way. There
`Esc` leaves a text field first and then returns to Play, and the pad's
second button closes the inspector in front.

## Status bar

The status bar is a 44-pixel strip below the display. `Cmd+Shift+F` /
`Alt+Shift+F` or **Video Settings -> Status Bar** hides it entirely. From
left to right it holds:

- **LED block.** PWR and FDD always. The FDD LED lights while any
  drive's motor is running; each drive's own LED is on its disk button
  (below). A green HDD activity LED appears on
  machines with a hard-disk controller (Gayle or A4000 IDE, a SCSI
  adapter, a Lide board, or the SF2000 SD controller) or a host-folder
  filesystem mount (`[[filesys]]`), and lights while either is accessed.
  A blue CD activity LED appears on the CDTV and CD32 and lights while the
  drive reads data or plays CD audio. On a machine whose CD drive is a
  SCSI CD-ROM unit, the CD LED shows CD-DA playback and the unit's data
  reads light the HDD LED with the rest of the SCSI bus. Small digital
  counters show the current floppy and CD tracks, in green and blue
  respectively. The floppy counter reads the track number, or with
  **Video Settings -> Track Display -> Cyl.Side** the cylinder and side
  (`40.1` is cylinder 40, upper side). A machine with only one kind of removable drive gets one
  full-size counter; a machine with both gets two vertically stacked
  counters, and a zero-floppy CDTV/CD32 does not show an empty FDD
  counter. When a built-in CD controller and an expansion CD-ROM are both
  fitted, the CD LED, counter, and media buttons stay assigned to the
  built-in drive. The PWR LED is lit whenever the machine is powered and
  follows the guest's /LED line as an A500 rev 6 or later board does:
  full brightness while the line is engaged (Paula's analogue filter on),
  dimmed -- not extinguished -- once the software releases it. It follows
  the pin itself, so the **Audio Filter** menu override changes what you
  hear, never the LED.
- **Per-drive floppy controls.** Every connected drive gets a disk button
  marked with the drive number. Left-click it to open the file dialog and
  select one or more images. **Right-click the numbered disk button** to
  toggle write protection on the mounted image. A padlock marks a protected
  disk, and a message at the bottom left confirms each change. Unlocking
  a plain or UAE extended ADF lets the Amiga write to the image file.
  Copperline checks the file against the mounted image before unlocking.
  If the file changed on the host, reload it first.
  Compressed images, DMS, IPF and SCP stay locked. The toggle is unavailable
  in netplay and on physical drives. If an older save state lacks the
  original image format, load the image again before unlocking it.

  The swap button cycles through the selected images, and the eject button
  removes the disk. Each new load or swap uses the drive's configured
  protection. Replacing a disk or changing its tab leaves the drive empty
  for two emulated seconds so the Amiga can detect the change. The name
  and padlock update immediately. Changing the tab during a swap keeps
  the original insertion time. Eject cancels the insertion. Swap and
  eject grey out when there is nothing to swap to or eject.

  Rewind and save states restore each disk's tab setting. The restore
  message lists drives that can write to host files.

  With the menu and panels closed, hover over a numbered disk button or
  move keyboard or gamepad focus to it to see the mounted filename or
  whether the drive is empty. Long filenames wrap in the readout and in
  insert and swap notices.
  The disk button's label turns amber while the drive's motor runs, including
  the seconds trackdisk.device leaves it on after an access. Two drives light
  together during a disk copy. With three or four drives the clusters stack two-up.
  A physical drive keeps its numbered disk button. Change its disk by hand
  (see [](fluxbridge.md)).
- **CD controls** on machines with a CD drive (CDTV, CD32, or a SCSI
  CD-ROM unit): a CD button that loads (or swaps) a CD image
  (`.cue`/`.iso`/`.nrg`/`.chd`) with the proper media-change notification, and a
  CD eject button. These do not appear on machines without a CD drive.
- **CCP tag** (left of the keyboard toggle): the letters `CCP` show while a
  [control-protocol](../debugger/control.md) or [GDB](../debugger/gdb.md)
  client is connected, so a machine that pauses or steps by itself is
  explained.
- **Keyboard toggle** (just left of the joystick toggle): a small keyboard
  icon, lit while the on-screen Amiga keyboard is up. Click it to show or
  hide it (see [](#on-screen-keyboard)).
- **Joystick toggle** (just left of the volume control): a gamepad or
  keyboard icon showing which source drives the joystick port. Click it to
  flip between gamepad-only and keyboard joystick emulation; see
  [](input.md#controller-ports).
- **Volume slider**: drag, or scroll the mouse wheel over it for 5% steps.
  Clicking the speaker beside it mutes; clicking it again restores the
  volume it muted from. Moving the slider while muted unmutes at the new
  level.
- **Hamburger menu button**: opens the pop-up menu (below).
- **Camera button**: saves a screenshot (same as `Cmd+S` on macOS or
  `Alt+S` on Linux/Windows).
- **Pause / power / reboot buttons.** Pause freezes emulation while staying
  powered; power cold-boots (reinitializing RAM with the Memory page's
  Power-on fill policy) or powers off back to the test screen; reboot is a
  warm reset.

From 1 December through 1 January, keep an eye on the space between the
drive buttons and the keyboard. If there's room, a visitor drops by while
the Amiga is running. Try clicking him. The dates follow the host's local
calendar, even with a frozen Amiga clock.

Set `COPPERLINE_XMAS=0` before launch to switch off the animation, or
`COPPERLINE_XMAS=1` to preview it any time of year with shorter waits.

(on-screen-keyboard)=
## On-screen keyboard

The keyboard button in the status bar, or **Input Settings -> On-Screen
Keyboard**, draws an Amiga keyboard in a strip between the display and the
status bar. The window grows to make room for it: the picture keeps its
size, the canvas gets taller, and hiding the keyboard gives the height
back. A window you have resized yourself keeps its size, and the display
reflows into it as usual.

It is an **A600** -- the one Amiga keyboard with no numeric keypad, so the
whole machine fits the window's width at a usable cap size. Clicking a cap
sends that key's rawkey to the emulated keyboard MCU over the same
authentic serial protocol a host keystroke uses, and is recorded the same
way, so on-screen keys are captured by `--record-input` and replay from the
resulting `--script` file. The two keyboards are independent holders of the
same key: pressing a cap the host keyboard is already holding down changes
nothing for the machine, and the key comes up only when the last of the two
lets go.

The keyboard reaches the keys a host keyboard may lack -- Help, both
Amiga keys, and the `#`/`~` key beside Return -- and lets you drive a
session entirely with the mouse.

- **Qualifiers latch.** So that chords can be entered with sequential
  clicks, Ctrl, both Shifts, both Alts and both Amiga keys stay down when
  clicked: click one and it is held for the next keystroke, then released
  with it. Click it twice in quick succession to lock it down until you
  click it again; click a locked one to let it go. Press and *hold* one
  instead, and it behaves like the real key, coming up when the button
  does. A latched qualifier is drawn with an orange ring, a locked one
  filled orange.
- **Ctrl+Amiga+Amiga** is typed by latching the three, as any other chord
  is. The moment the chord completes, the keyboard lets go of all three --
  the MCU's reset protocol is already running, and qualifiers still held
  would be reported held again through the power-up stream.
- **Caps Lock** carries a lamp in the corner of its cap, driven by the
  keyboard MCU itself rather than by the clicks, so it follows a
  save-state load or a guest that toggles the key in software.
- **UK/US legends.** The chip marked UK/US in the cursor notch swaps the
  five caps a US A600 prints differently (`2`, `3`, `'`, and the two keys a
  US machine ships blank). It changes what the caps say, not what they
  send: the guest's own keymap decides that.
- **The X chip** above it puts the keyboard away, the same as the status
  bar button. It sits in the slot farthest from the cursor keys, so a
  missed arrow cannot fold the keyboard away mid-game.

(performance-overlay)=
## Performance overlay

`Cmd+P` (macOS) / `Alt+P` (Linux/Windows), **Video Settings -> Performance**, or
`[display] perf_overlay = true` shows a live emulation-performance readout
in the top-right corner of the display, one line per data point at the
menu's font size (it follows *Menu Size*), refreshed twice a second:

| Line | Meaning |
|---|---|
| `50.0 fps` | Emulated video frames retired per host second: 50 (PAL) or 60 (NTSC) when the machine holds real time, lower when the host cannot keep up, far higher under Warp Speed |
| `x1.00` | Speed factor: emulated seconds advanced per host second (the effective multiplier under Warp Speed) |
| `emu 3.2 ms` | Host milliseconds of emulation work per emulated frame, pacing sleeps excluded |
| `host 16%` | Share of host wall time spent emulating. In real-time mode this is the share of the frame budget (20.0 ms PAL, 16.7 ms NTSC) used per frame |
| `audio 148 ms` | Live audio output lead -- the cushion that absorbs host scheduling hiccups (steady state is about 150 ms) |
| `xrun 0` | Audio underrun frames per second: the audible symptom of the host falling behind |
| `slip 0` | Times the pacer reset its host-time target after exceeding the catch-up limit (for example, after a host stall), since the last guest reset |
| `cpu 212 MHz` | Only under `[cpu] speed = "fastest"`: the JIT's current effective clock, which follows the host's headroom (see [Configuration](configuration.md)) |

Copperline never skips frames to keep pace: when the host cannot sustain
real time the machine slows down (fps and the speed factor fall below
nominal while `host` sits near 100%). After a long stall, the pacer resets
its host-time target and increments `slip`; guest execution continues from
the same point. Under Warp Speed the presentation shows one frame per
burst, but every emulated frame is still computed.

Like the transient message overlay, the readout is painted into the
presentation only. Interactive screenshots include it; scheduled screenshots,
frame dumps, and recordings exclude it. While a video recording is running the block steps below the `REC`
badge. `COPPERLINE_PERF_OVERLAY=1|0` overrides the config for a single
run, and `--perf-overlay` shows it from the command line; the launcher's
*Perf overlay* row (*A/V & Emu*, *Display*) makes it stick. The same
counters are exported through the control protocol's `status` reply for
headless runs (see [](../debugger/control)).

## Guest debug overlay

Guest programs (such as those using the vscode-amiga-debug template) can draw
debug shapes and text on the screen with the uaelib trap helpers
(`debug_rect`, `debug_filled_rect`, and `debug_text`; see [](run)). They stay
until `debug_clear` removes them. Their coordinates are in a virtual 768x576
space mapped across the active display area, so they follow the autocrop and
scaling settings. The debug overlay is drawn beneath the host UI (status
bar, OSD, performance overlay) and affects only live window presentation;
interactive screenshots include it, while scheduled screenshots, frame dumps,
and video recordings exclude it. Disabling
`[emulation] uaelib` removes the uaelib trap entirely.

## Drag and drop

```{figure} ../images/ui-preview-drop-zones.png
:alt: The drop overlay split into an Insert disk zone above and a lit Insert and reset zone below
:width: 80%

While a file is dragged over the window the display splits into two
zones, and the one a drop would land in is lit.
```

Disk images can be dropped anywhere on the emulator window. While a file
is dragged over it, the display splits into two zones and lights the one
under the pointer:

- **Insert disk** (the top half) inserts the disk as described below.
- **Insert and reset** (the bottom half) puts a floppy image in DF0: (a CD
  image in the CD drive) and then power-cycles the machine, as pressing
  the power button off and on would, so it boots from the new disk. A
  machine that is switched off is switched on. Copperline checks every
  floppy in a multi-disk drop, including the ones queued for later swaps.
  If a floppy fails to load, DF0 keeps its previous disk and playlist
  and a CD in the same drop stays out of the drive.
  If any dropped disk fails to load, the machine stays running.

A floppy image can also be dropped on a drive's buttons in the status bar
to go straight into that drive, with no chooser. The zones are not offered
during netplay, while input is being recorded (a recorded script cannot
express the reset), or on a machine with neither a DF0: that takes images
nor a CD drive; then a single hint covers the display and every drop
inserts. When DF0: is a physical drive (`[floppy.df0] bridge`), the reset
zone takes only a CD image. In the debugger layout only a drop on the
display's own pane picks a zone; one over the debugger's panels inserts.

What a drop does depends on the kind of file:

- **Floppy images** (ADF/ADZ/DMS/IPF/SCP, plain or gzip packed, plus
  ZIP-packed ADF): with one connected drive the disk is inserted
  immediately. With several, a drive chooser opens over the display --
  click a drive, press its position in the list (`1`-`4`), or press `Esc`
  to cancel. Long filenames in this chooser keep their beginning and end
  with dots in the middle. Hover over or focus a drive row to read its full
  mounted filename. Dropping several floppies
  at once queues them all as the target drive's swap playlist, exactly
  like a multi-selection in the disk dialog. A failed swap keeps the
  current position, so the next swap retries the same disk.
  A dropped `.zip` is checked
  for a WHDLoad slave; without one, it is loaded as a floppy image, just
  like selecting it through the drive's disk button.
- **CD images** (`.cue`/`.iso`/`.nrg`/`.chd`) mount in the machine's CD drive
  (CDTV, CD32, or a SCSI CD-ROM unit), with the media-change notification.
  A `.chd` is read to see what it holds: one made with chdman's `createhd`
  is a hard-disk image and is treated as such below.
- **WHDLoad packages** (`.lha`, `.lzh`, `.zip`, or a bare `.slave`) reboot
  the machine straight into the game through the
  [WHDLoad booter](whdload.md), keeping any explicit machine choices,
  whichever zone they are dropped on. The first game takes priority
  over floppies and CDs in the same drop.
  A ZIP containing a `.slave` or `.slav` file takes this path even if it
  also contains disk images.
  Dropped on the configuration screen they fill the **WHDLoad** page's
  game field instead; that screen refuses every other kind of drop.
- **Hard disk images and Kickstart ROMs** (`.hdf`, `.hdz`, `.vhd`, `.img`,
  a hard-disk `.chd`, `.rom`) are not accepted as drops. Configure hard disks
  in the machine configuration screen. To replace a running machine's ROM
  and cold-reset it, use **Load Kickstart ROM...** from the menu.

During a [netplay](netplay.md) session only the host can drop disks, and
only floppy images; they go to the first connected drive.

The windowing layer reports file drops without a cursor position, so
Copperline asks the host where the pointer is while a drag is over the
window: the window's mouse location on macOS, the cursor position on
Windows, and `XQueryPointer` on X11. Under native Wayland that layer
reports no drops at all, so Copperline takes them from the compositor
itself, whose drag events carry the position. It accepts a dragged list
of files (`text/uri-list`) as a copy, never as a move, so the file manager
keeps the files; non-file URLs and files on another host are ignored.

## Menu, tool windows, and overlay panels

```{figure} ../images/ui-preview-menu-open.png
:alt: The pop-up menu with a category open
:width: 75%

The menu, with a category open beside it.
```

The hamburger button at the right of the status bar opens the menu, as does
`Cmd+E` / `Alt+E`. It grows upward from the status bar and dims the picture
behind it, so the menu stays readable over a busy picture. Interactive
screenshots include the menu and its dimming. Scheduled screenshots, frame
dumps and recordings exclude them.

The top level holds the tools, then a category per area of the machine,
then **Load Kickstart ROM...**, **Keyboard Shortcuts...**, **About...**,
and **Quit** at the foot. A category is marked `>` and opens a list of its
own beside it; a setting with more than two values opens a further list of
those values with the one in force ticked, and a setting that is simply on
or off is ticked in place. Categories with nothing to offer are not shown
at all: the serial port unless it is in MIDI mode, the parallel port
unless a sampler is on it, and the PCMCIA slot on machines without one.

Click a category to open it immediately. If its list fits beside the
parent menu, resting the pointer on the category for half a second also
opens it. A list that would cover the parent menu waits for a click. This
is especially useful at 2x, where the new list could otherwise change
what is under the pointer. Moving diagonally towards an open list gives
you a quarter of a second to cross neighbouring rows without closing it.
Moving up or down the parent menu changes the highlight immediately.

Point at a row to move the keyboard cursor there. The cursor keys walk
the same path -- up and down
within a list, right into a category, left back out -- and Return picks the
row under the cursor. `Esc` steps back one level, and closes the menu from
the top.

Picking a row that opens something else -- a window, a panel, a file dialog
-- closes the menu behind it. Changing a setting leaves the menu up with the
new value marked, so a run of changes costs one open rather than one each.
Opening the menu also releases a captured mouse.

**Menu Size** under *Video Settings* draws the whole menu at 1x or 2x. The
start-up size is `[display] menu_scale`, `--menu-scale`, or *Menu size* on
the launcher's A/V & Emu page (Display category).

(menu-settings-persist)=
### Settings the menu remembers

A setting changed from the menu, its hotkey or the status bar is kept for
the next launch: Copperline writes it into the
[saved default](launcher.md#machine-configuration-screen) configuration as soon as it
changes, creating that file if there is none yet. This covers the controller
ports, the joystick input mode, autofire, mouse sensitivity, rewind, run
ahead, the warp limit, floppy speed, clipboard sharing, the video
recording format, and the Video and Audio settings (framing, aspect, scaling,
auto-crop, shader and strength, tint, bezel,
screen centring, fullscreen, the status bar, the performance overlay, VSync,
menu size, audio output and filter). Only the settings you change are
written, so a value that comes from the machine profile -- the CD32 pad in a
CD32's port 2, say -- is not copied into the default every machine starts
from. The changes also show on the
[machine configuration screen](launcher.md#machine-configuration-screen) when it is
opened during the session, so **Save**, **Save As** and **Save default**
include them.

A session started from a file you named -- `--config`, or a
`copperline.toml` in the working directory or beside the executable -- leaves
that file alone, as does a `--factory` run: their menu changes last for the
session, and the configuration screen's **Save** or **Save As** keeps them. A machine started from the
configuration screen writes to the saved default even when **Load...** brought
another file in; the loaded file itself is rewritten only when you press
**Save**. Scheduled headless runs never write the default.

The [Debug workspace](../debugger/window.md) puts the Amiga display beside the
debugger, Frame Analyzer, and Console in the main window. Switch inspectors with
the tabs at the top, close one with the close box on its own tab, and resize the
display using the divider. The title bar's **Play / Debug** switch changes
layout: **Play** restores the display layout and keeps the inspectors open, with
their selections, captures, and command history. Switching layouts preserves the
current run/pause state.

Click the display to send keyboard and mouse input to the Amiga; `Cmd+G` / `Alt+G`
returns input to the debugger. In the inspector controls, `Esc` leaves a text
field first, then returns to Play. When the Amiga owns input, `Esc` belongs to
the guest. Overlay panels remain modal: their keys and clicks stay in the UI.

### Tools

- **Machine Configuration...**: opens the configuration screen
  ([below](launcher.md#machine-configuration-screen)) to reconfigure the machine and
  relaunch it. The same screen opens automatically on a no-machine start.
- **Debugger...** (also `Cmd+B` / `Alt+B`): opens the [Debug workspace](../debugger/window.md),
  with the debugger, Frame Analyzer, and Console available from its selectors.
  The analyzer inspects captured chip-bus activity and registered resources;
  the [Console](../debugger/console.md) provides the command line (`Cmd+K` / `Alt+K`
  opens it directly).
- **Freeze (HRTMon)** or **Freeze (DeMoN II)** (also `Cmd+Shift+B` / `Alt+Shift+B`): presses the
  freezer cartridge's button, so the machine runs on into the cartridge
  monitor on its own screen; the monitor's `x` command returns to the
  program. Greyed out unless a cartridge is fitted (`[cartridge] model`,
  or the configuration screen's *Freezer cartridge* row); see
  [Configuration](expansion.md#freezer-cartridge).

### Emulation Settings

- **Floppy Speed**: the emulated drive speed -- turbo (disk DMA transfers
  complete almost instantly), 100% (real speed), 200%, 400%, or 800%.
  Changes apply to the live machine immediately. The row is greyed when no
  connected drive reads from an image -- no drives at all, or only
  [physical drives](fluxbridge.md), whose data rate is the disk's own. The
  start-up value comes from `[floppy] speed`; see
  [Configuration](configuration.md) for what each level preserves and the
  compatibility trade-off.
- **Rewind** (the hotkey is `Cmd+Z` / `Alt+Z`): records rewind history. While
  it is on, the emulator keeps a ring of whole-machine snapshots and the
  hotkey steps the machine back through them -- the whole machine, not just
  the picture: CPU, chips, RAM and all. One press goes back one capture
  interval (half a second of emulated time by default). Turning it off
  releases the snapshots, which is where the memory goes; the budget and
  interval are `[emulation] rewind_budget_mb` and `rewind_interval_frames`,
  and `rewind = true` starts recording at launch (see
  [Configuration](configuration.md)); turning it on from the menu
  [sets that for the next launch](#menu-settings-persist). It shares its substrate with the
  debugger's reverse controls, so the same determinism caveats apply -- see
  [](../debugger/reverse).
- **Run Ahead**: input-latency reduction for play -- **Off**, or 1 to 4
  frames, each one whole video field. Each display refresh commits one
  field, runs that many silent future fields, presents the last future
  image, and rewinds to the committed boundary, so the picture is always
  exactly that many fields ahead. Level **1 frame** is the best starting
  point; higher levels need proportionally more host CPU (watch the
  performance overlay) and skip more intermediate animation. When a live
  device, writable medium, debugger, capture, or other host coupling makes
  speculation unsafe, selecting a level keeps it configured but the OSD
  says why it is inactive. The start-up value is `[emulation] run_ahead_frames` or
  `--run-ahead`; the full compatibility list is in
  [Configuration](configuration.md).

### Audio Settings

- **Audio Output** (also `Cmd+Shift+A` / `Alt+Shift+A`): the system default,
  any host output device, or **Disabled** (sound off entirely, equivalent to
  `--noaudio`). The device switches live without a restart.
- **Audio Filter** (also `Cmd+A` / `Alt+A`): Paula's analogue low-pass
  filter -- **Auto** (guest-driven, the default), **On**, or **Off**. The
  forced settings apply regardless of what the software asks; Auto
  restores hardware behaviour. The PWR LED keeps following the guest's
  /LED line whatever is forced here.

### Video Settings

- **Menu Size**: 1x or 2x, described above.
- **Pixel Aspect**: **TV (4:3)**, the CRT pixel aspect (the default; PAL
  lo-res pixels slightly wider than tall, as a real TV shows them), or
  **Square** (a 320x256 screen is an exact 640x512, handy for pixel-exact
  comparison with square-pixel emulators). The window and its backing
  texture resize with the mode. The start-up mode comes from
  `[display] pixel_aspect` (see [Configuration](configuration.md)).
- **Framing**: **TV** keeps the fixed monitor aperture (the default);
  **Smart** corrects small horizontal display offsets after the hardware
  envelope stays stable, with at most eight lo-res pixels of automatic
  adjustment; **Full overscan** shows the entire captured raster. Blank
  frames hold the previous Smart position. Manual centring adds a trim.
  Screenshots and frame dumps follow the selected framing.
- **Scaling**: how the display canvas is mapped to the window:
  - **Smooth** (default): fits the display canvas to the window while
    preserving the aspect ratio, using linear interpolation. Under the TV
    aspect the field reaches the 4:3 picture in that one step, with no
    intermediate resample that drops scanlines, so a program's own
    alternate-line effects stay even in a window at least the picture's 1x
    size in physical pixels; a smaller window has too few pixel rows to
    keep every line. While a menu or panel is open the picture is drawn
    from the resampled 4:3 canvas.
  - **Integer**: scales by whole-number multiples of the native canvas,
    centred with black borders and point-sampled. Under the default TV aspect
    the horizontal and vertical axes take independent integer multiples that
    approximate the 4:3 aspect ratio (e.g. 4:5 pixel aspect for NTSC on
    1080p). In square pixel mode, scaling is uniform. Integer scaling also
    applies to RTG modes at multiples of native resolution, falling back to
    smooth scaling if the window is smaller than 1:1. Programmable 31 kHz
    modes (DblNTSC, DblPAL, Productivity and the like) are drawn at their
    own pixels: a whole number of display pixels per Amiga pixel and per
    line, picked per axis to keep the 4:3 shape, so a DblNTSC 640x400
    screen draws at 2x2 blocks on a 1080p display. Toggling integer
    scaling in TV mode resizes the window to the native canvas. The start-up
    mode is `[display] scaling` (see [Configuration](configuration.md)).
- **Autocrop**: crops the presentation to the active raster lines the Amiga
  hardware is programmed to display, so software with a smaller display
  window fills more of a wide screen. Combined with integer scaling, the
  integer multiplier is recalculated for the cropped area. The status bar
  and overlay panels stay docked at the bottom of the window; opening a menu
  or panel temporarily expands the display to the full area so the controls
  remain reachable. Interactive screenshots follow the visible crop;
  scheduled screenshots, frame dumps and recordings use the configured aperture.
  It works with the CRT shaders and programmable
  multisync modes, and is suspended while a monitor bezel is drawn or an RTG
  mode is shown. The start-up value is `[display] autocrop` (see
  [Configuration](configuration.md)).
  In Smart framing, autocrop selects from the unmasked raster before the
  TV aperture clips artwork. Integer scaling fits the complete detected
  display; PAL/NTSC pixel aspect stays tied to the scan.
- **Screen Centring**: nudge where the TV picture sits on the glass, the
  H-CENTER/V-CENTER controls a real monitor carried on its front.
  **Picture Left/Right** step one lo-res pixel (up to 16 each way),
  **Picture Up/Down** one scan line (up to 8), **Reset** recentres; the
  category row shows the current nudge. Stepping right brings the
  captured left overscan into view -- artwork that leans off the default
  view, like the CD32 boot logo's leading serif -- while glass nudged
  past the captured raster shows black, as past the raster's edge on a
  real tube. It is a TV-aperture control, so it is greyed under
  `overscan = "full"`, which already shows everything. Unlike the shader
  and tint it is picture geometry, not a window effect: screenshots and
  frame dumps follow it. The menu
  [remembers it](#menu-settings-persist); the start-up values are
  `[display] tv_h_centre` / `tv_v_centre`
  (see [Configuration](configuration.md)).
- **CRT Shader**: the GPU tube-emulation pass over the picture --
  **Disabled**, **Scanlines** (the line structure of a 15 kHz set), **Mask**
  (an RGB phosphor shadow mask), **CRT (1084)** (both, plus a bowed tube face
  and a corner vignette), **CRT (TV)** (a domestic set fed composite: a
  softer picture with colour bleeding past its edges, scanlines that swell
  shut on bright lines, a slot mask and a glow around bright areas, on the
  same tube face), and **Custom**, greyed unless the config names a
  shader of your own, which is re-read from disk each time it is chosen.
  The menu [remembers the choice](#menu-settings-persist); the start-up
  preset, the strength knob, and how to write a custom shader are
  `[display] shader` and `shader_strength`
  (see [Configuration](configuration.md)). Interactive screenshots include
  the active pass; scheduled screenshots, frame dumps and recordings bypass
  it. The pass steps aside while the menu or any panel is open, under RTG,
  and in programmable multisync scan modes.
- **Shader Strength**: how strongly the shader pass is applied, stepped
  10% at a time with **Stronger** / **Softer** (the category row shows the
  figure); greyed while the shader is off. The start-up strength is
  `[display] shader_strength` (see [Configuration](configuration.md)).
- **Screen Tint**: the monochrome-monitor tint over the picture --
  **Colour** (full colour), **Black & white**, **Green** and **Amber** (the
  two classic monochrome phosphors), and **Sepia** -- the same looks as the
  web frontend's *Screen* selector. Remembered like the shader; the
  start-up tint is `[display] tint` (see [Configuration](configuration.md)).
  Interactive screenshots include the tint; scheduled screenshots, frame
  dumps and recordings stay untinted. The menu and status bar keep their
  colours, and RTG scanout is never tinted.
- **Fullscreen** (also `Cmd+F` / `Alt+F`): borderless fullscreen on the
  window's current monitor. The picture keeps its aspect with black letterbox
  bars as needed, exactly as when resizing the window.
- **Status Bar** (also `Cmd+Shift+F` / `Alt+Shift+F`): show or hide the
  status bar. Handy alongside fullscreen for a clean, chrome-free picture.
- **Track Display**: what the status bar's floppy counter reads --
  **Track** (the track number) or **Cyl.Side** (cylinder and side, `40.1`).
  Greyed out while the status bar is hidden. The start-up choice is
  `[display] track_display` (see [Configuration](configuration.md)).
- **Monitor Bezel**: which monitor front the picture sits inside instead
  of filling the window -- **Disabled**, **1084** (a two-tone cabinet with
  the tube sunk into its moulding, and the model badge, the Copperline name
  and the power lamp along the bottom), or **Classic** (the plainer rounded
  frame Copperline drew first). The picture gets a little smaller to make
  room for either, and the tube shows a little more of it: the whole
  captured raster fills the glass edge to edge, border colour and all,
  so the opening's rounded corners crop into the overscan border the way
  a real tube's do, not into the picture. `Cmd+M` / `Alt+M` turns the
  chosen front off and back on; it never changes which. Remembered like
  the shader; the start-up value is `[display] bezel` (see
  [Configuration](configuration.md)). Interactive screenshots include the bezel.
  Scheduled screenshots, frame dumps and recordings exclude it. A
  folder of PNG stickers can be drawn onto either front -- die-cut decals
  on the plastic, riding the same toggle -- via `[display] bezel_stickers`
  (no menu item; see [Configuration](configuration.md)).
- **Performance** (also `Cmd+P` / `Alt+P`): show or hide the
  [performance overlay](#performance-overlay). Remembered like the other
  Video settings; the start-up value is `[display] perf_overlay` (see
  [Configuration](configuration.md)).
- **VSync**: synchronize presentation to the monitor's vertical blank
  (on by default). Turning it off requests presentation without waiting for
  vblank where the graphics backend supports it; this may reduce latency
  but can tear. It takes effect immediately and leaves the emulation speed
  unchanged. The choice carries into **Machine Configuration...** when
  saving a config, as `[display] vsync`.

### Input Settings

- **Port 1 Device / Port 2 Device**: hot-plug the controller in a game
  port -- **Mouse**, **Gamepad Mouse** (port 1 only), **Joystick**,
  **CD32 Pad**, **Analogue**, **Light Pen**, or **None**; see
  [](input.md#controller-ports).
- **Joystick Input** (also `Cmd+J` / `Alt+J`, or the status-bar icon):
  Gamepad-only or Keyboard joystick emulation.
- **Autofire**: the autofire rate (off, 3, 5, 8, 12, 16 Hz), which pulses a
  *held* fire button on live gamepad and keyboard input. Scripted input is
  never gated; see the `[input]` section of
  [Configuration](configuration.md).
- **On-Screen Keyboard** (also the status-bar keyboard icon): draws an
  Amiga keyboard under the display; see [](#on-screen-keyboard).
- **Paste as Keystrokes** (also `Cmd+Shift+V` / `Alt+Shift+V`): types the
  host clipboard's text using the default keyboard selected in AmigaOS.
  Copperline reads that layout at paste time. Before AmigaOS starts or
  when the layout is unavailable, it uses the US Amiga keyboard. Programs
  with their own keyboard tables can interpret the keys differently.
  Each character gets one key with Shift or Alt as needed, a newline
  becomes Return and a tab becomes Tab. Keys are spaced 100 ms apart in
  emulated time. Characters requiring several keys, such as a dead-key
  accent followed by a letter, and characters missing from the layout are
  skipped (the on-screen confirmation says so). Typing starts a moment after
  the shortcut so its own Shift is up before the first typed Shift goes
  down. The typed keys go through the scheduled-input queue, so an input
  recording captures them as individual key events.
- **Share Clipboard**: host <-> guest clipboard text, both ways (text the
  guest copies lands on the host clipboard; host text is available to paste
  in the guest). Off unless the machine was started with `[clipboard] share
  = true` / `--clipboard`, and greyed out otherwise: the guest side is part
  of the services board's boot, and that board is not fitted unless it was
  asked for, because it moves the guest's memory map. See the `[clipboard]`
  section of [Configuration](configuration.md#clipboard).
- **Calibrate Gamepad...**: the guided calibration flow, described below.
- **Input Mapping...**: edits which host keys drive the controller controls,
  for both keyboard mappings, and which Amiga key each host key types; see
  [](input.md#input-mapping).

### Warp Settings

- **Warp Speed** (also `Cmd+W` / `Alt+W`): runs the emulator unpaced for
  fast-forward. Toggling back re-anchors real-time pacing cleanly. A
  control-protocol client (`warp.set`), a GDB client (`monitor warp`), or the
  guest program (`warpmode()` through the uaelib trap, see
  [Direct launching](run.md)) can engage warp too. Each holds it
  independently and releases only its own; such a warp mutes live audio,
  the OSD names who asked, and one press of the shortcut ends them all.

  Warp runs the guest's clock as fast as its CPU, so a key or mouse button
  held for a tenth of a second would be held for seconds of emulated time:
  the guest would repeat the key, and two clicks would land too far apart
  to count as a double-click. While you hold down a key on the host
  keyboard or a button on the guest's mouse, warp therefore yields to
  real-time pacing, and keeps yielding for three quarters of a second after
  you let go so the second click of a double-click lands in time. It picks
  up again on its own; warp stays engaged throughout. The first time this
  happens after warp is switched on, a message at the bottom of the display
  says so. Scheduled and control-protocol input is timed in emulated time
  already and does not slow warp down, so text pasted as keystrokes still
  types at warp speed. For a Workbench that is fast while you use it, a
  faster CPU or the JIT (`[cpu] jit`, 68020 and up) speeds the guest up
  while keeping its clock real-time.
- **Warp Limit** (also `Cmd+Shift+W` / `Alt+Shift+W`): how fast warp runs.
  With VSync enabled, emulating one frame per presented frame would cap
  warp at the host monitor's refresh rate (about 1.2x for 50 Hz PAL on a
  60 Hz display). The limit sets an output frame skip -- 2x,
  4x, 8x, 16x, or **Max** -- so warp retires that many emulated frames per
  presented frame, making the effective speed roughly the limit times the
  refresh rate (host CPU permitting). `Max` runs flat out and still presents
  at vsync when enabled. With VSync off, presentation frequency depends on
  host throughput and compositor redraw scheduling. The default is set by
  `[emulation] warp_speed` (see [Configuration](configuration.md)).
- **Yield to Input** (on by default): whether warp drops to real-time speed
  while you hold a key or a mouse button, as described under **Warp Speed**
  above. Turn it off to keep warp at full speed while you click and type,
  for example to fast-forward a game you are playing. Held keys then repeat
  and double-clicks usually fail. The setting is kept for the next launch,
  and `[emulation] warp_input_yield` sets it in a configuration file.

### Serial Port and Parallel Port

Shown only when something is on the port: the serial port in MIDI mode,
or a sampler on the parallel port.

- **MIDI In / MIDI Out** (serial port in MIDI mode): Paula's serial bridge
  onto the host's MIDI sources and destinations; see the `[serial]` section
  of [Configuration](configuration.md). Each list starts with **None**.
  **MIDI Out** also offers the built-in **MT-32** and **Coppersynth**, and
  **MIDI In** offers the MT-32 while it is running, so an editor or
  librarian on the Amiga hears its replies.
- **MT-32** (the MT-32 chosen as the MIDI output): **Front Panel** shows or
  hides its panel, **Display** (with the panel up) picks the panel's
  display style, and **Control ROM** / **PCM ROM** name the loaded ROM
  images, each with a **Load...** row to fit another. See
  [The MT-32](mt32.md).
- **Coppersynth** (Coppersynth chosen as the MIDI output): **Front Panel**,
  **SoundFont** (**Load...** another, or **Reset** to the bundled one), and
  **MT-32 Mode** (**Auto**, **On**, or **Off**). See
  [Coppersynth](coppersynth.md).
- **Sampler Input / Sampler Gain** (parallel-port sampler attached): the
  sampler's host capture device, and its input gain, which the *Increase* and
  *Decrease* rows step (also `Cmd/Alt+Shift +/-`). Both change live. See the
  `[parallel]` section of [Configuration](configuration.md).

### PCMCIA Card

Offered only on an A600 or A1200, whose Gayle carries the credit-card
slot. The list opens with what is in the slot, which cannot be picked:
the card image's file name, in the colour a value carries (cut short with
a `~` if it is wider than the list), or a greyed *None*.

- **Insert CF Card Image...**: pick a hard-disk image (anything `[ide]`
  accepts) and push it into the slot as a CompactFlash card, ejecting
  whatever was there. Gayle latches the card-detect change, so a
  `card.resource` client sees a real insertion.
- **Eject Card**: pull the card (greyed with an empty slot). An SRAM
  card's backing file is written back on the way out.

See the `[pcmcia]` section of [Configuration](configuration.md) for
boot-time cards, SRAM cards, real card readers, and the fast-RAM rule.

### CD Drive

Offered on a machine with a CD drive (a CDTV, a CD32, or a CD-ROM drive on
SCSI or IDE), when the host has a CD or DVD drive of its own. Each of the
host's drives is a row, marked when its disc is the one in the machine and
greyed when it has no disc in it. Picking one ejects the current disc and
puts the host drive's disc in, with the same tray time and media-change
notice an image swap has. **Eject Disc** takes the disc out and lets the
host drive go, so the host can eject the real disc (greyed with no disc
in). Image files still load from the status bar's CD button. See
[Host CD and DVD drives](host-cd.md).

### Recording

- **Record Toaster Program** (shown only when a video-slot card with outputs
  is fitted): starts recording the card's Program output; reads **Stop Toaster
  Program Recording** while running.
- **Show Toaster Monitors** (shown only when a video-slot card with outputs
  is fitted): reopens closed Preview and Program monitor windows.
- **Record Video** (also `Cmd+R` / `Alt+R`): starts a video-with-audio
  recording. While one runs the row reads **Stop Video Recording**, and it
  (or the shortcut again) stops it. See below.
- **Video Format**: what Record Video writes, **MP4 (H.264, via ffmpeg)**
  or **AVI (lossless)** (the default; `[recording] video_format`). A
  change applies from the next recording. See
  [MP4 recordings](#recording-mp4).
- **Record Input** (also `Cmd+Shift+R` / `Alt+Shift+R`): records every
  input event that reaches the emulated machine. The row then reads **Stop
  Input Recording**; stopping writes a script file that `--script` replays
  deterministically. See below.
- **Save Clip as GIF** (also `Cmd+Shift+G` / `Alt+Shift+G`): writes the
  last `[recording] clip_seconds` (ten by default) of the display as an
  animated GIF, or an animated PNG when Clip Format is APNG (the row then
  reads **Save Clip as APNG**). See [Saving a GIF or APNG clip](#saving-a-gif-clip).
- **Clip Format**: what Save Clip writes, **GIF (256 colours)** (the
  default) or **APNG (lossless)** (`[recording] clip_format`).
- **Save Native Screenshot (1:1)** (also `Cmd+Option+S` / `Ctrl+Alt+S`):
  saves a native screenshot at the original pixel size.

### Save State

- **Quick Save** and **Quick Load** each list all ten numbered slots, naming
  when the slot was written or showing it as empty, so an overwrite is
  visible before it is chosen. No dialog, and no file to name. The hotkeys
  reach the same slots -- `Cmd/Alt+<digit>` saves and
  `Cmd/Alt+Shift+<digit>` loads, with `0` as the tenth. See below.
- **Save State...** (also `Cmd+Shift+S` / `Alt+Shift+S`): snapshot the
  whole emulated machine to a timestamped file in the states folder. See
  below.
- **Load State...** (also `Cmd+Shift+L` / `Alt+Shift+L`): opens the
  [Load State browser](#load-state-browser) -- the states folder and the
  quick-save slots as a list of thumbnails, newest first -- to restore one
  and continue from exactly that point. Its **Browse...** button is the
  file dialog, for a state kept somewhere else.

(and-last)=
### Application controls

- **Load Kickstart ROM...**: fit a different boot ROM. Pick a 512 KiB
  Kickstart or a 256 KiB Kickstart 1.x image, then optionally a second
  file for the extended ROM (512 KiB at $E00000 or 256 KiB at $F00000;
  Cancel to skip and remove any fitted extended ROM). The machine then
  cold-resets, as if the chip had been swapped and the power cycled. The
  OSD names the image it fitted -- the file name plus the Kickstart it was
  identified as, e.g. `ROM: kick40068.A1200 (Kickstart 3.1 (40.68) A1200)`.
- **Keyboard Shortcuts...**: the shortcut reference.
- **About...**: the app version and a summary of the emulated machine --
  its `ROM:` line names the boot ROM file and, for a released image, which
  Kickstart it is (identified by checksum, see
  [Configuration](configuration.md)) -- and credits, including
  Copperline's contributors and Patreon sponsors (see `CREDITS.md`).
  Builds made from an untagged git commit append the short commit ID to
  the version shown in the About panel; the window title shows the plain
  release version.
  The desktop window title also shows the machine and boot ROM; its format can
  be changed with `[display] title` in the configuration file.
  On macOS, **About Copperline** in the application menu opens this same panel.

  The panel's **Check for updates** button asks GitHub which Copperline
  release is the latest and compares it with the running version. If a
  newer release is out, the line beside the button names it and the
  button becomes **Open release page**, which opens that release's notes
  and downloads in your browser (or, if no browser will open, puts the
  page's address on the clipboard). Pre-release ordering follows semantic
  versioning, so `1.0.0` counts as newer than `1.0.0-rc.1`; a build from an
  untagged commit is compared by its version alone. Copperline never checks
  on its own: nothing is sent until the button is pressed, and the
  answer is forgotten when Copperline quits. The request is a plain HTTPS
  `GET` to `api.github.com` whose only identifying detail is the
  `Copperline/<version>` user agent. GitHub limits how often one network
  address may ask, so a check repeated many times in an hour may be told
  to wait. Builds without the `update-check` feature have no button.
- **Quit** (also `Cmd+Q` / `Alt+Q`): exits Copperline. It is the last row
  so that a [controller or keyboard walking the
  menu](#keyboard-and-controller-navigation) finds it at the foot, with
  nothing below it to pick by mistake; there is no confirmation, as with
  the shortcut.

```{figure} ../images/ui-preview-shortcuts.png
:alt: The keyboard shortcuts window
:width: 75%

The Keyboard Shortcuts window.
```

```{figure} ../images/ui-preview-about.png
:alt: The About panel showing version, machine summary, and update check
:width: 75%

The About panel showing version identity, ROM summary, credits, and the
manual update check button.
```

## Machine configuration screen and Create Image

Starting Copperline with no machine configured—or choosing
**Machine Configuration...** from the menu—opens the interactive launcher for
choosing machine profiles, memory, ROMs, storage, I/O ports, netplay, WHDLoad,
and creating fresh ADF/HDF disk images. See
[Machine configuration screen (Launcher)](launcher.md) and
[Create Image workshop](launcher.md#create-image).

## Saving screenshots

The camera button and `Cmd+S` on macOS or `Alt+S` on Linux/Windows save the
picture at its current displayed size, including the current crop, scaling,
tint, CRT shader, monitor bezel and stickers. The status bar and surrounding
window margins are excluded. Open menus and panels, their dimming, and any
overlays within the picture are included. The save confirmation appears
after capture.

(native-screenshots)=
## Saving native screenshots

Press `Cmd+Option+S` on macOS or `Ctrl+Alt+S` on Linux/Windows, or choose
**Recording -> Save Native Screenshot (1:1)**, to save the active playfield at
its original pixel size, without the TV border, aspect correction, filtering,
phosphor persistence or tint. Black pixels inside the playfield are kept.
RTG screens save at the board's native resolution. Interlaced chipset screens
save both fields woven at full height, so a 640x512 laced screen saves at
640x512 (see [native headless captures](headless.md#capturing-screenshots)).

`--native-screenshots` selects native scheduled captures and expectations.
See [native headless captures](headless.md#capturing-screenshots) for resolution
and crop details. Screenshots save to the [screenshots folder](#where-files-go).

(recording-video)=
## Recording video

`Cmd+R` on macOS or `Alt+R` on Linux/Windows (or the menu's "Record Video")
starts capturing the emulated display and sound to
`copperline-video-<YYYYMMDDHHmmSS>.avi` (or `.mp4`, see
[MP4 recordings](#recording-mp4)) in the
[recordings folder](#where-files-go); pressing it again stops and
finalizes the file. A red REC badge sits in the display's top-right corner
while a recording runs. Like the screenshot overlay, the badge, status
bar, and menus are never part of the captured video.

If the name is taken, Copperline adds a number such as `-1` before the
extension. You can start another recording while a previous MP4 is being
encoded. The same naming rule applies to automatic Toaster recordings.

Both formats use a single AVI during capture. If the next frame or its
audio would bring the file to 4 GiB, Copperline stops and saves the AVI
through the last complete frame. For MP4 captures, look for the
`.recording.avi` file. The Toaster monitor reports the name of the
kept AVI on screen. Start another recording to continue.

The file is an AVI with lossless ZMBV video (the DOSBox capture codec:
zlib-compressed keyframes plus frame deltas, which keeps typical Amiga
output to a few MB per minute) and uncompressed 16-bit stereo PCM audio
at 44.1 kHz. It plays directly in VLC, mpv, and anything else built on
ffmpeg, but not in QuickTime, a web browser, or most of the places a video
is shared; an MP4 recording does.

The video is the picture on show when the recording starts: the Amiga
display at the **Pixel Aspect** setting's capture size, or an RTG
screen at the board's own resolution, every board pixel kept as it is. A
switch between them, or to another RTG resolution, partway through is
scaled to fit that first picture's size, with black bars where the shapes
differ; to record an RTG desktop pixel for pixel, start recording once it
is showing.

Frames and audio are captured on the emulated timeline, not the host
clock: the recording stays in sync even when the host stutters, and a
capture made under Warp Speed plays back at normal speed. The audio
track is tapped before the status bar's volume slider, so recordings
keep full level regardless of the live output volume. Pausing (or
powering off) suspends the capture; recording resumes when emulation
continues. The desktop encodes frames in the background. Stopping the
recording finishes queued pictures and audio before closing the AVI.

(recording-mp4)=
### MP4 recordings

With **Recording -> Video Format -> MP4 (H.264, via ffmpeg)** (or `[recording] video_format =
"mp4"`), a recording is an MP4 with H.264 video and AAC sound, which plays
almost anywhere. Copperline has no encoder of its own for those, so it
records the AVI exactly as above (as
`copperline-video-<YYYYMMDDHHmmSS>.recording.avi`) and, when the recording
stops, hands it to **ffmpeg** in the background: the screen says
"Saving ..." and then "Saved ..." once the MP4 is written, and the AVI is
removed. Recording costs no more than an AVI recording does, since all the
encoding happens after Stop, and ffmpeg runs at a lowered priority so the
emulation keeps the host while it works.

The MP4 shows the recorded picture at twice its size, every pixel doubled
with nearest-neighbour sampling, so the picture stays sharp and a hires
pixel keeps its own colour through H.264's 4:2:0 colour sampling (and the
TV aspect's 537 rows become an even number, which 4:2:0 needs). A
recording started on an RTG screen is not doubled: the MP4 is the board's
own resolution, with one black column or row added to an odd size, since
a large desktop doubled (2560x1440 becoming 5120x2880) would be more than
many players can decode. It is
encoded at CRF 18 with 192 kb/s AAC, in BT.709 colour, with its index at
the front so it can play while it is still downloading.

ffmpeg must be installed, built with libx264: the Homebrew, MacPorts and
winget (`Gyan.FFmpeg`) builds are, as are most Linux distributions'
(Fedora's default `ffmpeg-free` is not; RPM Fusion's `ffmpeg` is).
Copperline uses the one `COPPERLINE_FFMPEG` names, else
`[recording] ffmpeg`, else an `ffmpeg` beside Copperline, on the `PATH`,
or in the usual package-manager folders (`/opt/homebrew/bin`,
`/usr/local/bin` and `/opt/local/bin` on macOS; `/usr/local/bin` and
`/usr/bin` on Linux), since an app started from the Dock or a desktop menu
does not see the `PATH` a terminal does. If there is none, the recording
is made as an AVI and the screen says "no ffmpeg for MP4". If ffmpeg
fails, the AVI is kept, the screen says so, and the log has ffmpeg's
reason. Quitting while recording, or while an MP4 is still being saved,
leaves ffmpeg to finish it after Copperline has exited; the AVI then
stays beside it.

To make the same MP4 from an AVI recorded earlier:

```bash
ffmpeg -i copperline-video-<ts>.avi -vf "scale=iw*2:ih*2:flags=neighbor:out_color_matrix=bt709:out_range=tv,format=yuv420p,setsar=1,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv" -c:v libx264 -crf 18 -c:a aac -b:a 192k -movflags +faststart copperline-video-<ts>.mp4
```

A plain `ffmpeg -i copperline-video-<ts>.avi out.mp4` is not a substitute:
for this RGB source ffmpeg picks H.264's 4:4:4 profile, which QuickTime,
browsers and most video sites cannot play.

(saving-a-gif-clip)=
## Saving a GIF or APNG clip

The window keeps a rolling ring of the last ten emulated seconds (by
default) of the picture it presents, so a moment worth sharing can be
saved *after* it happened: `Cmd+Shift+G` on macOS or `Alt+Shift+G` on
Linux/Windows (or the menu's "Save Clip as GIF") writes the ring as
`copperline-clip-<YYYYMMDDHHmmSS>.gif` in the
[recordings folder](#where-files-go) and confirms the file name on screen
when it is done. The clip is written on a background thread, so emulation
never pauses; asking for another clip while one is still being written
only shows a notice.

The GIF shows exactly what a screenshot would: the presentation's crop,
TV aperture, H/V centre and pixel aspect, with the status bar, menus and
the on-screen message left out. Frames are thinned to 25 per second on
PAL and 30 on NTSC (`[recording] clip_fps` sets another rate) and each
carries its own palette, so the usual Amiga picture is stored losslessly;
a frame with more than 256 colours (a HAM picture, for example) is
reduced to 256 with NeuQuant when the file is written. Frame delays
follow the emulated timeline, so a clip made under Warp Speed plays at
normal speed, and a stretch where Warp presented no frames plays as one
held frame rather than a burst. A clip has no sound; use
[Record Video](#recording-video) for that.

The Recording menu's **Clip Format** (`[recording] clip_format =
"apng"`) makes the same item save an animated PNG instead, as
`copperline-clip-<YYYYMMDDHHmmSS>.png`. Every current browser plays an
APNG in an `<img>` tag as it does a GIF, and the format has none of the
GIF's limits: one palette is shared by the whole clip when its frames use
256 colours or fewer between them, and any more (HAM, AGA 24-bit) are
written as 24-bit RGB, so nothing is ever quantized. Each frame after the
first stores only the rectangle that changed, and delays are kept to the
millisecond, so 50 and 60 frames per second play at their real rate. On
typical footage the APNG is a third to nine tenths smaller than the GIF.
GIF stays the default because some sites still convert an uploaded APNG
to a still picture of its first frame.

`[recording] clip_seconds` sets the ring's length (up to 120 seconds; 0
switches the ring off, and the menu item and shortcut then only say so)
-- see [Configuration](configuration.md#recording-config). The ring holds
pictures in their palette-indexed form and stores a picture once however
long it stays on screen, so a ten-second ring costs well under 100 MB of
host memory in practice; it is bounded at 256 MB regardless. Loading a save
state, resetting or running a different machine starts the ring over.
The headless `--gif-after` flag writes the same kind of clip from a
scheduled emulated time (see [](headless.md#capturing-gif-clips)).

## Recording input

`Cmd+Shift+R` on macOS or `Alt+Shift+R` on Linux/Windows (or the menu's
"Record Input") starts recording key presses and hold times from the host
and [on-screen keyboard](#on-screen-keyboard), mouse buttons and motion,
joystick / CD32-pad controls, analogue pot positions, and floppy inserts
and ejects. Each event includes its emulated time and the port or drive
it used. Press the shortcut again to stop recording and write
`copperline-input-<YYYYMMDDHHmmSS>.clscript` in the
[recordings folder](#where-files-go). Run `copperline --script FILE` to
replay the recorded events at their original emulated timestamps.

Recordings omit changes to floppy write protection. Recorded inserts
replay with the disk protected, so a session that writes to a floppy
after unlocking it can play out differently.

This is the direct way to turn "I can reproduce it by hand" into a
regression: play the sequence once while recording, then keep the script
(optionally together with a [save state](#save-states) to skip the
lead-in) as a deterministic, shareable reproduction. The format and the
headless `--record-input` variant are described in
[](headless.md#input-recording-and-script-files).

(save-states)=
## Save states

`Cmd+Shift+S` on macOS or `Alt+Shift+S` on Linux/Windows (or the menu's
*Save State -> Save State...*) writes a snapshot of the whole emulated machine to
`copperline-state-<YYYYMMDDHHmmSS>.clstate` in the [states folder](#where-files-go): CPU,
chip/slow/fast RAM, ROM, the full chipset and CIA state, floppy images
(including unsaved in-memory changes), expansion boards, and CD/NVRAM
state. `Cmd+Shift+L` / `Alt+Shift+L` (or "Load State...") opens the
[browser below](#load-state-browser) to restore one; the machine continues
from exactly the saved point, byte-for-byte -- the core is deterministic,
so a resumed run is indistinguishable from one that was never interrupted.
Your audio output settings (the volume slider, mono/stereo, stereo
separation, and the filter override) are not part of the machine: loading
a state or rewinding keeps whatever they are set to now.

Every state also carries a small card about itself, written ahead of the
machine so it can be read without loading anything: a thumbnail of the
display at the moment of the save (240 pixels wide, the same picture a
screenshot would take), the emulated time and the wall-clock time of the
save, a one-line machine summary, and the names of the media in the
drives (floppies, hard-drive images, CD). The browser shows it, and
`copperline-ctl state-info FILE.clstate` prints it as JSON (with
`--thumbnail FILE.png` to write the picture out; see the
[control protocol reference](../debugger/control.md#state-snapshot-files)).
States written before this card existed load exactly as before and show
in the browser without a picture.

States are taken at emulated-frame boundaries and are versioned per
subsystem: the file is a set of tagged chunks (CPU, memory, Paula, Agnus,
floppy, expansion boards, ...) that name their fields, so a state keeps
loading across releases that add or drop state fields, and a release that
changes what a subsystem's state means upgrades that chunk on load. A file
a build cannot read is refused with a message naming the chunk and
versions rather than producing a corrupt machine. A build still needs
support for every expansion board present in the snapshot. States written
by Copperline 0.19 and earlier used a flat layout with a single version
and must be recreated.

For cross-release compatibility and load errors, see
[save-state troubleshooting](troubleshooting.md#a-save-state-will-not-load)
and the [changelog](../changelog.md). A newer subsystem chunk can be refused
even when both builds use the same container version.

Saving over an existing file replaces it only after the new snapshot has
been completely written and flushed. A failed save leaves the previous
file intact.

A state is self-contained: it carries its own RAM, ROM, and chipset, so
loading one always restores the machine it was taken on -- even if you
launched Copperline with a different config. When the loaded machine
differs from the running one -- a different model, chipset, video
standard, RAM size, or even a different Kickstart of the same machine
(the ROM is fingerprinted) -- the load reconfigures to match the state
and tells you so (the load message names the restored machine, e.g.
"reconfigured to A1200 / 68EC020 / AGA / PAL"); your current config is
not silently mixed in. Three caveats:

- Firmware built into Copperline's own boards (the `[copperhf]` boot ROM
  and the bundled `[hostsocket]` and `[zz9k]` boards) comes from the
  running build, not the state. A state records which firmware it was
  saved with, and a build whose firmware differs refuses to load it, since
  the guest would hang; boot afresh instead (see
  [troubleshooting](troubleshooting.md#a-save-state-will-not-load)).
- Hard-drive images (HDF files) are referenced by path, not embedded.
  The state reopens the same file on load, so guest writes made to the
  hard drive *after* the snapshot are still visible after restoring --
  treat a state as a CPU/chipset snapshot, not a disk backup. In-memory
  volumes (directory-as-HDD) and floppy images are embedded whole.
- CD images are likewise reopened by path; keep the cue sheet and its
  files (or the CHD) where they were. A disc in a host CD drive is reopened
  from the same drive, and the load fails if a different disc is in it.

Because a state restores the machine it was saved on, it also restores that
machine's connections to the host: the image paths above, any `[[filesys]]`
host directories and whether the guest may write to them, plugin modules and
their capabilities, and a network board's backend. These come from the state,
not from the configuration you started with. A state file from someone else
therefore deserves the same care as a configuration file from them: loading
it runs their machine with access to whatever host paths it names. Copperline
logs a warning for each host resource a loaded state names that the running
session had not already opened.

(load-state-browser)=
### Load State browser

```{figure} ../images/ui-preview-load-state.png
:alt: The Load State browser listing quick-save slots and named states with thumbnails
:width: 75%

The Load State browser: the ten slots, then the folder's states newest
first. One state was taken on a different machine and is flagged; one
file is not a state at all and says so.
```

**Load State...** (or `Cmd+Shift+L` / `Alt+Shift+L`) lists the
[states folder](#where-files-go): the ten [quick-save slots](#quick-save-slots)
first, empty ones included, then every other `.clstate` in the folder,
newest first. Each row shows the state's thumbnail, when it was saved,
how far into the emulated run it was taken, the machine it was taken on,
and what was in the drives. A state taken on a different machine than
the one running -- another model, chipset, memory size, or Kickstart --
is shown in amber with the difference named; it still loads (a state
carries its own machine, and the load reconfigures to match it, as
described above), the flag just says that it will. A file the build
cannot read is listed with the reason, so a stray or damaged file can
still be found and deleted from here.

Clicking a row loads it and closes the browser. With the keyboard, up
and down move the selection (Page Up/Down and Home/End move faster),
Return (or Space) loads the selected state, and Delete (or Backspace) asks
before removing its file -- the question comes up with **Cancel** under the
focus, so a second Return keeps the file and Delete again (or left, then
Return) removes it. Down off the foot of the list reaches the button row, where
left and right pick **Load**, **Delete**, or **Browse...**; Esc closes
the browser (or withdraws the question first). A controller walks the
same list with its d-pad, fire, and second button, as
[everywhere else](#keyboard-and-controller-navigation). **Browse...**
opens the file dialog for a state kept outside the folder.

A deleted slot shows as empty again; a deleted named state leaves the
list. Loading reports "Loaded Slot 3" or the file's name on the OSD, and
a state that fails to load puts the browser back up with the reason on
its status line.

(quick-save-slots)=
### Quick-save slots

Naming a file is the wrong interaction for the "before this jump" save you
take twenty times an hour, so there are ten numbered slots as well.
`Cmd/Alt+<digit>` saves to that slot and `Cmd/Alt+Shift+<digit>` loads it,
with `0` as the tenth. The menu's **Quick Save** and **Quick Load** lists
reach the same ten, each row naming when that slot was written or showing it
as empty.

A quick save overwrites its slot without asking -- that is the point of it --
and loading a slot that has never been written reports "Slot N is empty"
rather than failing. Slots are ordinary `.clstate` files, identical in format
to a named save, kept in the states folder below, and the
[Load State browser](#load-state-browser) lists them first, each with its
thumbnail, so a slot can be told from another by what it shows rather
than by its number. And because they are per user and not per machine, a
slot may hold a state from a different Amiga than the one running. That is
safe: as above, the state carries its own machine and the load
reconfigures to match it and says so, and the browser flags such a slot
before it is picked.

The headless flags `--save-state-after SECS PATH` and `--load-state PATH`
script the same feature for [debugging workflows](headless.md): snapshot a
long-running program just before the scene under investigation once, then
iterate from the state in seconds instead of re-emulating minutes. The
file format and what exactly is (and is not) captured are specified in
[the internals chapter](../internals/savestate.md).

(where-files-go)=
### Where files go

Everything Copperline produces is kept per user rather than per working
directory, so it is reachable however Copperline was launched. The host-data
directory is:

| Host | Location |
|---|---|
| Linux/BSD | `~/Documents/Copperline/` |
| macOS | `~/Documents/Copperline/` |
| Windows | `%USERPROFILE%\Documents\Copperline\` |

with a folder inside it for each kind of file: `screenshots/`, `states/`
(named saves and the quick-save slots), `recordings/` (video captures, GIF
clips and recorded input scripts), `nvram/` (battery-backed clock RAM, CD32 game
saves and the CDTV's bookmark RAM), `traces/` (debugger traces and waveform captures), and `configs/`
(configurations saved from the configuration screen). Each folder is created
on first use, and each can be moved with the `[paths]` section of the
configuration or the configuration screen's **A/V & Emu -> Paths** page --
see [](configuration.md). Headless flags that take an explicit path
(`--screenshot-after` and friends) write exactly where they are told and
ignore all of this.

A `battmem.nvram` or `cd32-nvram.bin` left in the working directory by an
earlier Copperline keeps being used from there -- they hold real game saves,
so nothing is moved or abandoned behind your back.

For a self-contained installation, create an empty file named `portable.txt`
beside the Copperline executable (or beside the downloaded `.AppImage`) and
restart Copperline. That folder then becomes the host-data directory, and all
of the folders above -- plus gamepad calibration, keyboard mappings, recent
configurations, the default WHDLoad library and other per-user host data -- live inside it, so
the whole installation moves as one folder. Delete `portable.txt` to return
to the platform location above; Copperline does not move existing files in
either direction. The folder must be writable by you, so on Windows use the
ZIP or a per-user install for this, not an all-users install in Program
Files. An installation can also carry its own machine: a
`copperline.toml` in the same folder boots straight into that machine,
skipping the configuration screen (see [](configuration.md)).

## Controllers, mouse capture, calibration, and key mapping

Game-port devices (`mouse`, `joystick`, `cd32`, `analogue`, `lightpen`,
`gamepad-mouse`), four-player multitap setup, mouse capture and sensitivity,
keyboard joystick mode, gamepad calibration, and host key remapping
(`keymap.toml`) are covered in [Input, controllers, and key mapping](input.md).
