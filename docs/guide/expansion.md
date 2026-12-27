# Expansion cards (RTG, audio, crypto, and freezers)

Beyond storage and networking, Copperline emulates several classic and modern
Amiga expansion cards: RTG graphics boards, 16-bit and MP3 audio boards, the
ZZ9000 SDK crypto accelerator, and Action Replay-style freezer cartridges.

For writing your own custom RAM or WebAssembly Zorro boards, see
[Writing Zorro board plugins](../zorro.md). For low-level register maps and
autoconfig internals, see [Zorro internals](../internals/zorro.md).

## RTG graphics cards (`[rtg]`)

Copperline fits at most one retargetable graphics (RTG) card for
high-resolution, high-colour Workbench screens through Picasso96:

| `card` value | Bus | CPU requirement | VRAM | Guest driver |
|---|---|---|---|---|
| `"picasso2"` | Zorro II | Any (68000+) | `"1M"` or `"2M"` (default) | `PicassoII.card` (Picasso96) |
| `"picasso2plus"` | Zorro II | Any (68000+) | `"1M"` or `"2M"` (default) | `PicassoII.card` (Picasso96; adds INT2 vblank) |
| `"graffityz2"` | Zorro II | Any (68000+) | `"1M"` or `"2M"` (default) | `Graffity.card` (Picasso96) |
| `"graffityz3"` | Zorro III | 32-bit (68020–68060, not EC020) | `"1M"` or `"2M"` (default) | `Graffity.card` (Picasso96) |
| `"z3660"` | Zorro III | 32-bit (68020–68060, not EC020) | 64 MB backed | `Z3660.card` (open-source) |
| `"none"` | — | Any | — | Disabled |

```toml
[rtg]
card = "picasso2"
vram = "2M"
```

The `A3000` and `A4000` profiles fit `card = "z3660"` by default; all other
profiles leave the RTG slot empty until configured. All boards start on native
Amiga pass-through and switch Copperline's window to RTG output whenever the
guest activates an RTG screen.

### Setting up Picasso96 in Workbench

- **Picasso II / II+ and Graffity:** Both `PicassoII.card` and `Graffity.card`
  ship in the freeware Aminet `Picasso96Install` package (`driver/gfx/Picasso96.lha`).
  Install Picasso96 on Workbench, pick **PicassoII** or **Graffity** in the
  installer so the matching card driver lands in `Libs:Picasso96/` and its
  monitor lands in `Devs:Monitors/`, reboot, and choose a new mode in
  **Prefs -> ScreenMode**. Picasso96's `Picasso96/debug/CheckBoards` tool
  verifies board detection and VRAM base address.
- **Z3660:** Install the open-source `Z3660.card` driver and its monitor file
  in `DEVS:Monitors/`.

```{tip}
The stock Z3660 monitor ships with the `DISPLAYCHAIN=NO` tooltype (modelling a
separate RTG monitor on real hardware). On a single-window emulator, change it
to `DISPLAYCHAIN=YES` in the monitor icon's **Information** window so Copperline
automatically switches back and forth between RTG and native Amiga screens.
```

See [Display](display.md) for integer scaling on RTG screens, and
[Picasso II](../internals/picasso2.md) / [Graffity](../internals/graffity.md)
for chip-level register notes.

## Toccata 16-bit sound board (`[toccata]`)

`[toccata]` fits a MacroSystem Toccata Zorro II sound board (AD1848 codec),
giving AHI-aware software 16-bit stereo playback through the stock open-source
`toccata.audio` driver.

```toml
[toccata]
enabled = true
```

In the launcher, toggle it under **I/O Ports -> Audio**. Its output joins
Copperline's mixer (and appears as the `toccata` stem under `--audio-stems`;
see [Headless mode](headless.md)).

### Setting up AHI on the Amiga

1. Install **AHI 4.18** (Aminet `mus/misc/AHIUser418.lha`) onto Workbench.
2. Copy `toccata.audio` (68020+ build, or the `.000` build for 68000) from
   `AHI/User/Devs/AHI/` into `DEVS:AHI/`.
3. Copy `AHI/User/Devs/AudioModes/TOCCATA` into `DEVS:AudioModes/`.
4. Boot with `[toccata] enabled = true`, open **Prefs -> AHI**, pick a Toccata
   mode for Unit 0, and click **Save** so `ENVARC:Sys/ahi.prefs` persists.

```{note}
Toccata playback is implemented; audio recording/capture is currently a stub
(reads return zero and no record interrupt fires). See
[Toccata internals](../internals/toccata.md).
```

## MHI virtual MPEG audio board (`[mhi]`)

`[mhi]` fits a virtual MPEG-1/2/2.5 Layer III decoder board on the Zorro chain
so MHI-aware MP3 players such as AmigaAMP decode MP3 streams on the host while
keeping emulated-time determinism.

```toml
[mhi]
enabled = true
```

Requires a build with the `mhi` Cargo feature (enabled in all default desktop
builds; omitted in the browser build). Toggle it in the launcher under
**I/O Ports -> Audio**.

### Installing `mhi_copperline.library` in the guest

The guest library is not auto-installed:

1. Copy `guest/mhi/mhi_copperline.library` from the Copperline repository
   (available on [GitHub](https://github.com/CopperlineHQ/Copperline/tree/main/guest/mhi)
   if you installed a binary release) into the Amiga's `LIBS:mhi/` drawer.
2. MHI clients scan `LIBS:mhi/` for `mhi#?.library`; in AmigaAMP, enable MHI
   output in preferences if it does not pick up the driver automatically.

Decoded audio joins Copperline's mixer as the `mhi` stem for `--audio-stems`
and stays deterministic in `--audio-wav` captures. See
[MHI internals](../internals/mhi.md).

## ZZ9000 SDK crypto accelerator (`[zz9k]`)

`[zz9k]` fits a pure-compute subset of the MNT ZZ9000 "SDK v2" platform
(`CORE`, `MEMORY`, and `CRYPTO` services), accelerating SHA-1/2, BLAKE2s, HMAC,
Poly1305, ChaCha20-Poly1305, AES-GCM, X25519, P-256, and ECDSA/RSA verification
at host speed for unmodified `zz9k.library`, `zz9k-*` tools, and accelerated
AmiSSL builds.

```toml
[zz9k]
enabled = true
# zorro = 3      # 2 or 3; defaults to 3 on 32-bit CPUs, else 2
# size = "4M"    # Zorro III window (power of two 1M..256M); Zorro II is fixed at 4M
# int2 = false   # report INT2 instead of the INT6 default
# seed = "..."   # reserved 1-64 hex digit DRBG seed
```

- Pure compute: fully deterministic, headless-safe, and save-state-safe (even
  mid-operation).
- `zorro = 3` requires a 32-bit CPU address bus (68020–68060, not 68EC020).
- Only the SDK compute services are emulated—the ZZ9000's RTG, USB, and
  Ethernet faces are absent, so do not install `zz9000.card` against this
  board. See [ZZ9000 internals](../internals/zz9k.md).

(freezer-cartridge)=
## Freezer cartridges (`[cartridge]`)

`[cartridge]` fits an Action Replay-style freezer cartridge mapped into its own
memory space so you can interrupt running software into a classic Amiga machine
monitor at any instant.

```toml
[cartridge]
model = "hrtmon"              # "none" (default), "hrtmon", or "demon2"
# rom = "/roms/hrtmon.rom"    # optional custom HRTMon ROM, or required DeMoN II ROM
```

Command-line overrides: `--cartridge MODEL` and `--cartridge-rom PATH`. In the
launcher, configure **System -> Freezer cartridge**.

| `model` | Hardware & ROM | Notes |
|---|---|---|
| `"none"` | Empty slot (default) | — |
| `"hrtmon"` | Bundled HRTMon 2.39 (`hrtmon.rom`, GPL-2.0-or-later) | Maps a 1 MiB bank at `$A10000` with live snapshots of write-only custom and CIA registers. Optional `rom` replaces the bundled image (must carry `HRT!` at offset 0 or 4). |
| `"demon2"` | A500/A500+ DeMoN II sidecar (1 MiB cartridge RAM) | Requires a user-supplied 256 KiB EPROM image (such as the DeMoN II build of Action Replay 5). Boots in stealth mode with read-only EPROM; can enter on reset, freeze button, or programmed CIA triggers. |

### Freezing and resuming

Trigger the cartridge's freeze button (asserting level-7 NMI) via:

- Menu: **Tools -> Freeze (HRTMon)** (or DeMoN II)
- Shortcut: `Cmd+Shift+B` (macOS) / `Alt+Shift+B` (Linux/Windows)
- Headless script: `--freeze-after SECS` (recorded in input scripts as `freeze-after SECS`)
- Control protocol: `cartridge.freeze`

Inside HRTMon, type `help` for monitor commands and `x` to resume execution.
Cartridge RAM, register snapshots, and active monitor sessions survive save
states and reverse-execution history. See [Peripherals](../internals/peripherals.md)
for hardware details.
