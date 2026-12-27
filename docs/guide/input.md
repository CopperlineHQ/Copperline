# Input, controllers, and key mapping

This chapter covers game ports, mouse capture and sensitivity, keyboard
joystick mode, four-player multitap adapters, gamepad calibration, and host key
remapping.

## Quick configuration (`[input]`)

```toml
[input]
port1 = "mouse"              # mouse | gamepad-mouse | joystick | cd32 | analogue | lightpen | none
port2 = "joystick"           # same except gamepad-mouse; default "cd32" on CD32
# port3 = "joystick"         # parallel-port 4-player multitap: joystick | none
# port4 = "joystick"
joystick = "gamepad"         # "gamepad" (default) or "keyboard"
mouse_sensitivity = 50       # 0-100 (50 = neutral default)
mouse_capture = "click"      # click | auto | manual
middle_click_release = false # middle click releases mouse capture instead of reaching guest
autofire_hz = 0              # 0 = off, up to 30 Hz
```

```{tip}
**Keyboard arrows not controlling your game?** Copperline starts in `gamepad`
mode by default so typing in Workbench and Shell works with no surprises. Press
`Cmd+J` (macOS) / `Alt+J`
(Linux/Windows) or click the gamepad icon in the status bar to switch to
**keyboard** joystick mode.
```

(controller-ports)=
## Controller ports

An Amiga has two game ports, and either accepts any controller. Set `[input]
port1` / `port2`, pass `--port1` / `--port2`, use the launcher's **Input** tab,
or hot-plug live via **Input Settings -> Port 1 / Port 2 Device** (releasing
the old device's lines while preserving quadrature counters).

(port-devices)=
### Port devices

| Device | Hardware behaviour |
|---|---|
| `mouse` | Quadrature mouse with left (`/FIRx`), right (`POTxY`), and middle (`POTxX`) buttons. Default on port 1. |
| `gamepad-mouse` | Port 1 only. Lets a gamepad (d-pad or proportional left stick + fire/button 2) steer the mouse alongside the host mouse. While active, the pad does not drive any joystick port. |
| `joystick` | Digital switch joystick driven by a USB or Bluetooth gamepad (or keyboard mode) with fire (`/FIRx`) and second button (`POTxY`). Default on port 2 (non-CD32). |
| `cd32` | CD32 joypad: digital joystick plus serial Red/Blue/Green/Yellow/Play/Rewind/Forward protocol (`lowlevel.library`). Default on port 2 for CD32. |
| `analogue` | Analogue paddles/stick on `POTxX`/`POTxY` with buttons on left/right lines. Driven via `--pot-after` scripting or `input.analogue` in the control protocol. |
| `lightpen` (`lightgun`) | Follows the uncaptured host pointer over the display; latches beam position in `VPOSR`/`VHPOSR` while `BPLCON0.LPEN` is set. Left click activates tip/trigger (`POTxX`). Reaches Agnus only on port 1 (A1000) or port 2 (A500+); wrong-port placement logs a warning. Script via `--pen-after` or `input.pen`. |
| `none` | Empty port. |

### Four-player multitap (ports 3 and 4)

The parallel-port four-player joystick adapter adds ports 3 and 4 (`joystick`
or `none`). Enable it in **I/O Ports -> Parallel Port -> Device -> Multitap
(4 joysticks)**, via `[parallel] device = "joystick-adapter"`, or on the
command line:

```sh
copperline --parallel multitap --port1 joystick --port2 joystick --joystick gamepad
```

Connected USB/Bluetooth controllers fill configured joystick ports in port
order, each with its own calibration; unplugging one leaves other players in
their seats. Cursor-key and numeric-keypad mappings fill any remaining seats
(so 2 gamepads + 2 keyboard layouts drive all 4 players). Script ports 3 and 4
with `--joy-after ... 3`/`4` or `input.joy`.

(mouse-capture)=
## Mouse capture and sensitivity

Capturing the host mouse confines and hides the host cursor so only the Amiga
pointer is visible. Press `Cmd+G` (macOS) /
`Alt+G` (Linux/Windows) to toggle capture at any time.

| `mouse_capture` | When capture engages |
|---|---|
| `click` (default) | Clicking the display grabs focus (the grab click is consumed so it does not double-click Amiga gadgets). In fullscreen with no status bar or panel strips visible, grabs automatically on focus. |
| `auto` | Grabs whenever the window gains focus or enters fullscreen. |
| `manual` | Grabs only via `Cmd+G` / `Alt+G`; clicks pass straight to the guest. |

- **Middle-click release:** Set `middle_click_release = true` (or **Middle to
  release** in the launcher's **Input** tab) to release capture on middle click
  instead of forwarding middle click to the guest.
- **Panels and Debug workspace:** Opening an overlay panel or entering the
  [Debug workspace](../debugger/window.md) temporarily borrows the cursor and
  restores capture when you return to Play (unless you explicitly released it
  with `Cmd+G` / `Alt+G`).
- **Sensitivity (`mouse_sensitivity`):** Exponential scale `0`–`100` (`50` =
  neutral default, `0` = 0.25×, `100` = 4×), adjusting live with
  `Cmd+Shift+>` /
  `Cmd+Shift+<` (or `Alt+Shift+>` / `<`).
  Captured motion compensates for window magnification and HiDPI scaling (and
  uses native board pixels on RTG). Host deltas are clamped to 63 counts/axis
  per emulated frame so high-DPI host mice never wrap the 8-bit `JOYxDAT`
  counters. Live sensitivity never affects deterministic `--mouse-after`
  scripts.

## Keyboard joystick mode and autofire

Toggle between **gamepad** and **keyboard** mode via the status-bar icon,
**Input Settings -> Joystick Input**, `Cmd+J` /
`Alt+J`, or `--joystick MODE`:

- **`gamepad` (default):** Only physical controllers drive joystick ports; all
  keyboard keys pass straight to the Amiga.
- **`keyboard`:** Cursor keys drive the first joystick port (and numeric keypad
  drives a second joystick port if no gamepad is connected). With mice in both
  ports, `keyboard` mode steers the second mouse via cursor keys.

Only keys corresponding to controls the port's device actually has are withheld
from the Amiga keyboard—on a plain 2-button joystick, `Return`, `D`, `S`, `Z`,
and `A` still type normally (so typing answers to prompts works).

| Control | Primary keyboard (Controller 1) | Numpad (Controller 2) |
|---|---|---|
| Directions | Arrow keys | Numpad `8` / `2` / `4` / `6` |
| Fire / CD32 Red | Right Ctrl, Right Alt, Left Ctrl, or `C` | Numpad `0` |
| Button 2 / CD32 Blue | Left Alt or `X` | Numpad `.` |
| CD32 Green / Yellow / Play / Rev / Fwd | `D` / `S` / `Return` / `Z` / `A` | Numpad `Enter` (Play) |

**Autofire (`autofire_hz`):** Pulses a held live fire button at up to 30 Hz in
emulated time (`0` = off; toggle live via **Input Settings -> Autofire** or
`--autofire HZ`). Scripted inputs are never altered.

(gamepad-calibration)=
## Gamepad calibration

Most controllers work out of the box via Copperline's bundled
`SDL_GameControllerDB` (and honor `SDL_GAMECONTROLLERCONFIG` mappings):

- **D-pad / Left stick:** Directions
- **South (A/Cross):** Fire / CD32 Red; **East (B/Circle):** Button 2 / Blue;
  **West (X/Square):** Green; **North (Y/Triangle):** Yellow
- **Start:** Play/Pause; **Shoulders/Triggers:** Rewind / Forward
- **Select / Back:** Tap opens/closes the menu; **hold (~1.5 s)** quits
  Copperline with an on-screen countdown. (Guide button opens the menu only.)

On macOS, the standard Sony DualSense uses this layout over USB and Bluetooth,
including when it switches to enhanced Bluetooth reports. With **Gamepad**
input and **Joystick** on port 2, hold Cross to fire while steering with the
D-pad or left stick.

For unrecognized or unusually mapped controllers, run **Input Settings ->
Calibrate Gamepad...** or `copperline --calibrate-gamepad`.

```{figure} ../images/ui-preview-calibration.png
:alt: The gamepad calibration window
:width: 75%

The gamepad calibration window mid-flow. Use **Skip** for buttons your
controller does not have.
```

- Follow the prompts for directions, fire, button 2, CD32 extras, **Open
  menu**, **Quit Copperline**, and **alternate directions** (so both stick and
  d-pad steer simultaneously; stick axes also give proportional speed in
  `gamepad-mouse` mode).
- Only the four primary directions and fire are required; skip any other step
  with **Skip** or a 0.7 s hold (5 s in terminal mode).
- Calibrations save per controller UUID in `gamepads.toml` inside your
  Copperline data directory ([Where files go](ui.md#where-files-go)) and always
  override database entries. To calibrate a second controller in a multi-pad
  setup, connect it alone while calibrating.

(input-mapping)=
## Input mapping and remapping Amiga keys

Open **Input Settings -> Input Mapping...** to customize both keyboard
controller layouts (**Controller 1**, **Controller 2**) and physical host-to-Amiga
key remaps (**Amiga Keys**). Click **Set** on any row and press a key (`Esc`
cancels the row); **Clear** unbinds, **Defaults** resets the active tab, and
**Save** writes `keymap.toml` beside `gamepads.toml` (deleting the file
restores defaults).

```{figure} ../images/ui-preview-input-mapping.png
:alt: The input mapping window
:width: 75%

Editing the Controller 1 keyboard layout with the Fire row armed for capture.
```

- Controls accept multiple key aliases OR'd together; binding a key removes it
  from any previous control so two controllers never collide.
- On Linux, the panel reads your active keyboard layout and displays local key
  labels (e.g. `A` on French AZERTY even though `keymap.toml` stores physical
  position `KeyQ`). On macOS and Windows, local labels appear once a key is
  pressed after **Set**.

(remapping-amiga-keys)=
### Remapping Amiga keys (`[keyboard]` in `keymap.toml`)

Copperline maps keys by physical scancode so the Amiga's own keymap chooses
characters—host OS remaps (`xmodmap`, XKB `ctrl:nocaps`) do not reach the
guest. Use the **Amiga Keys** tab (or edit `[keyboard]` in `keymap.toml` by
hand) to remap physical host keys:

```{figure} ../images/ui-preview-input-mapping-keys.png
:alt: The Amiga Keys tab of the input mapping window
:width: 75%

The Amiga Keys tab with Caps Lock remapped to Ctrl.
```

```toml
[keyboard]
CapsLock = "ctrl"       # Caps Lock types Amiga Ctrl
ControlLeft = "caps"    # Left Ctrl types Amiga Caps Lock
Insert = "help"         # give Help a dedicated key
NumLock = "kplparen"    # keypad brackets missing on PC keypads
ScrollLock = "kprparen"
F11 = "none"            # disable default F11 -> Help mapping
```

- Left-hand keys use [winit `KeyCode`](https://docs.rs/winit/0.30/winit/keyboard/enum.KeyCode.html)
  names (US physical positions, e.g. `KeyQ` for AZERTY `A`); right-hand values
  accept any Amiga key name or hex code from
  [Scripted input events](headless.md#scripted-input-events), or `"none"`.
- Host `Cmd`/`Alt` shortcut modifiers always use the real host keys.
- On macOS, Caps Lock is reported by the OS only as a lock state rather than a
  press/release, so `CapsLock` cannot be captured or remapped there.
- `[keyboard]` remaps apply to desktop and `--terminal` sessions (libretro and
  browser use their own frontend input maps).
