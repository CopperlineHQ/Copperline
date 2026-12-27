(machine-configuration-screen)=
# Machine configuration screen (Launcher)

Starting Copperline with no machine specified—no `./copperline.toml` or
`copperline.toml` beside the executable, no `--config`, no ROM or override, and
not a headless run—opens the interactive **Machine configuration screen**. You
can also open it anytime during a session from **Machine Configuration...** in
the menu, pre-filled with the running machine's settings.

Saved files use the exact same TOML schema as a hand-written `copperline.toml`
(see [Configuration](configuration.md)), and clicking **Run** builds the same
machine as launching with `--config`.

```{figure} ../images/ui-preview-launcher.png
:alt: The machine configuration screen
:width: 75%

The configuration screen: machine selector across the top, category tabs on the
left, settings on the right, and action bar along the bottom. Settings that do
not apply to the chosen machine (here Zorro III RAM on an A1200's 24-bit
68EC020) are greyed out with the reason shown inline.
```

## Layout and controls

- **Machine selector (top):** Pick **A1000**, **A500 OCS**, **A500**, **A2000**,
  **A500+**, **A600**, **A1200**, **A3000**, **A4000**, **CDTV**, or **CD32**.
  Choosing a profile applies its hardware defaults across every tab and drops
  incompatible attachments (such as an IDE disk on an A500).
- **Settings rows (right pane):** Use `[<]`/`[>]` to step values and
  **Browse** / **Clear** to choose or remove files. File dialogs remember the
  last folder used for each media type (falling back to `[paths]`). On macOS,
  hard-drive slots also let you pick a host directory directly (an **FFS/OFS**
  toggle and volume-name box appear next to **Browse** for directory mounts).
  Inapplicable rows stay greyed out with their exact hardware requirement
  (e.g. `"needs 32-bit CPU"` or `"needs A600/A1200/A4000; Lide has its own"`).
- **Action bar (bottom):**
  - **Load...:** Pick one of the last six recent configs or browse for a `.toml`
    (see [Loading a configuration](#launcher-load)).
  - **Save...:** Opens a small dialog with **Save** (overwrite the last
    loaded/saved file), **Save As** (write a minimal diff `.toml`), **Save
    default** (make this the startup configuration for future runs without
    `--config`), and **Reset default** (delete the saved default).
  - **Defaults:** Reset the screen to the selected machine profile's defaults
    (and forget the current file path so the next **Save** asks where to write).
  - **Run:** Validate and boot the configuration; any error stays on the screen
    with a clear message on the status line.

## Category tabs

| Tab | What you configure |
|---|---|
| **System** | Chipset/Agnus/Denise overrides, PAL/NTSC, RTC, Copperline identify board, RTG card, and freezer cartridge |
| **CPU** | 68000–68060 model, FPU, clock speed, caches, experimental JIT, and JIT speed (`fixed` / `fastest`) |
| **Memory** | Chip, Fast, and Slow RAM; power-on fill pattern; motherboard, accelerator, and Zorro III RAM |
| **ROM** | Kickstart (with checksum-identified Name/Version/Revision), Extended ROM, and CD32 **FMV module ROM** (**Fit** bundled open ROM, pick custom 256 KiB ROM, or **Remove**) |
| **Floppy** | Drive count (`0–4`), floppy speed, per-drive disk images & write-protect, and **Physical drive** ([FluxBridge](fluxbridge.md)) per-drive setup |
| **Storage** | Onboard IDE master/slave, SCSI controller (A2091 / A4091 / A3000 onboard) + units, and eight sub-pages (see below) |
| **Input** | Port 1 / Port 2 devices, joystick input mode, mouse sensitivity, mouse capture, and middle-click release (see [Input and controllers](input.md)) |
| **Netplay** | Internet or Direct IP rollback netplay, seat, invitations, delay/rollback tuning, and spectators (see [Netplay](netplay.md#set-up-in-the-gui)) |
| **I/O Ports** | Four sub-pages: **Serial Port** (stdout, MIDI/MT-32/Coppersynth, TCP, PTY, Modem, host port), **Parallel Port** (printer, sampler, 4-player multitap), **Networking** (A2065 and HostSocket), and **Audio** (Toccata and MHI) |
| **Zorro** | Extra `[[zorro]]` metadata files and schema-driven option panels for WASM plugin boards |
| **WHDLoad** | WHDLoad game library, Kickstart folder, and per-game launch settings (see [WHDLoad](whdload.md)) |
| **A/V & Emu** | Six sub-pages: **Audio**, **Video**, **Display**, **Emulation** (auto-launch, warp, hard-drive timing, WHDLoad toggle), **Paths** (`[paths]` folders), and **Recording** (`[recording]` clip/video formats and `ffmpeg`) |

### Storage sub-pages

Buttons across the top of the **Storage** tab open eight sub-pages (each has a
**< Back** button to return):

- **CD:** Built-in CDTV/CD32 disc image or [physical host CD/DVD drive](host-cd.md),
  insert delay, and CD32 NVRAM.
- **Host Folder:** Up to four live `[[filesys]]` directory mounts with boot
  priority and read-write/read-only access (the config file itself supports up
  to eight).
- **Host Disk:** Attach a [physical host disk or CF card](host-disks.md).
- **Lide:** Built-in `[lide]` Zorro II IDE board (RIPPLE, RIDE, AT-Bus 2008),
  boot ROMs, and up to four drives (hard disk or ATAPI CD image).
- **Copperline HD:** Virtual `[copperhf]` hardfile controller with up to seven
  hard-disk units (hard disks only; live swap uses `copperhf.attach`/`eject`
  via the [control protocol](../debugger/control.md)).
- **SF2000 SD:** Zorro II SD card controller (`[sf2000sd]`) and optional boot ROM.
- **Boot Priority:** Set each bare hardfile's synthesized RDB `de_BootPri`
  (`-128..127`, where `DF0:` is `5` so `6` boots ahead of a floppy). Clearing
  **Bootable** writes `-128` (mounts without booting). Newly added drives get
  cascading defaults (`0`, `-35`, `-40`, `-45`). Images with their own RDB or
  real host disks use their own partition priorities.
- **Create Image...:** Create fresh ADF and HDF images (see below).

```{figure} ../images/ui-preview-launcher-boot-priority.png
:alt: The Boot Priority sub-page of the Storage tab
:width: 75%

The Boot Priority sub-page: an A1200 whose IDE master boots at priority 0, its
slave marked non-bootable (`-128`), and one SCSI unit on a fitted A2091.
```

(launcher-load)=
## Loading a configuration

Click **Load...** to pick from the last six configurations loaded or saved by
the launcher (stored in `recent-configs.json` in the host data directory) or
click **Browse...** to open any `.toml` file. Missing files are hidden cleanly
so configs on removable drives reappear when reconnected.

```{figure} ../images/ui-preview-launcher-load-menu.png
:alt: Load configuration dialog with three recent files, Keep current DF0 and Browse
:width: 75%

Tick **Keep current DF0** before picking a configuration to test the currently
mounted floppy on another machine profile.
```

- **Keep current DF0:** Available when DF0 holds a file-backed image whose
  playlist paths are UTF-8 (starts unticked). Replaces the loaded config's DF0
  playlist with the current one, clears any `[whdload] game`, and preserves
  write protection if either side requests it. Fails safely if the target
  machine has no file-backed DF0.
- A config with `[emulation] auto_launch = true` boots immediately on selection;
  otherwise review it and click **Run**.

(create-image)=
## Create Image workshop

Open **Storage -> Create Image...** to create new empty **Floppy Disk** (`.adf`)
or **Hard Disk** (`.hdf` / `.img`) images. Settings here are one-off creation
options and are never saved into your machine configuration. Writing runs in
the background so the UI stays responsive. To convert a finished HDF into a
compressed CHD, run `chdman createhd`.

### Floppy Disk

| Option | Effect |
|---|---|
| **Density** | `DD (880K)` (901,120 bytes) or `HD (1.76M)` (1,802,240 bytes; needs an HD-aware `trackdisk.device`, Kickstart 2.0+) |
| **Container** | `Standard ADF` (sector image) or `Extended ADF` (`UAE-1ADF` per-track container) |
| **Filesystem** | `Unformatted`, `OFS`, or `FFS` |
| **DOSType** | `International` (KS 2.0+), `Dir cache` (KS 3.0+), or `Long names` (third-party FS) |
| **Volume name** | AmigaDOS volume label |
| **Bootable** | Writes standard `dos.library` bootblock code |

### Hard Disk

| Option | Effect |
|---|---|
| **Size** | Up to `9999` MB or GB (rounded up to whole cylinders; images over 2048 GB require `Partitioning: None` and `Unformatted` due to 32-bit block numbers) |
| **Geometry** | `Auto` or `Custom` (**Configure** opens the geometry editor) |
| **Partitioning** | `RDB` (Rigid Disk Block + one full partition) or `None` (volume starts at block 0) |
| **Filesystem & DOSType** | Same options as Floppy Disk (`DOS0`–`DOS7`) |
| **Device / Volume name** | Mount device name (e.g. `DH0`, RDB only) and volume label |
| **Bootable & Boot priority** | RDB bootable flag and `de_BootPri` (`-128..127`; `6` boots ahead of `DF0:`) |
| **Read only** | Marks the created host file read-only |
| **Sparse image** | On by default (writes structure only; host allocates blocks on demand). Unchecking writes all bytes immediately after checking free host space |

```{figure} ../images/ui-preview-launcher-new-hard.png
:alt: The Hard Disk page of the Create Image sub-page
:width: 75%

The Hard Disk page configured for a 64 MB bootable FFS RDB image with custom
geometry.
```

### Geometry editor

Click **Configure** with **Geometry** set to `Custom` to set **Cylinders**,
**Surfaces**, **Sectors per track**, **Reserved blocks** (default `2`), and the
RDB identity strings (**Drive** 8 chars, **Type** 16 chars, **Revision** 4
chars) shown in HDToolBox. **Auto** recalculates defaults from the size.

```{figure} ../images/ui-preview-launcher-new-geometry.png
:alt: The geometry editor of the Create Image sub-page
:width: 75%

The geometry editor showing cylinder/surface/sector geometry and RDB drive
identity strings.
```

### DOSType reference

| Ticked options | OFS type | FFS type | Minimum Kickstart |
|---|---|---|---|
| *(none)* | `DOS0` | `DOS1` | 1.2 / 1.3 (FFS) |
| International | `DOS2` | `DOS3` | 2.0 |
| International + Dir cache | `DOS4` | `DOS5` | 3.0 |
| International + Long names | `DOS6` | `DOS7` | Third-party filesystem |

`Dir cache` and `Long names` are mutually exclusive and both imply
`International`.
