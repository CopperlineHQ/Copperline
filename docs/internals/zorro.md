# Zorro autoconfig and in-tree boards

This chapter covers Copperline's internal Zorro II/III autoconfig chain
(`src/zorro.rs`), built-in board identities, hardware register maps for the
in-tree RTG boards, and how to add a new in-tree `ZorroDevice` in Rust.

For writing external TOML RAM or WebAssembly plugin boards, see
[Writing Zorro board plugins](../zorro.md). For user setup of built-in network,
RTG, audio, and crypto boards, see [Networking](../guide/networking.md) and
[Expansion cards](../guide/expansion.md).

(built-in-boards)=
## Built-in boards

Every machine builds its Zorro chain in fixed order at startup (`build_machine`
in `src/emulator.rs`):

1. **CD32 FMV cartridge** (when `fmv = true` or `fmv_rom` is set on CD32):
   manufacturer 514, product `$6A`, serial `$0028001E`, 1 MiB memory-space board
   with DiagArea vector `$80` and `ERFF_NOSHUTUP`.
2. **CDTV DMAC** (on CDTV machines): occupies the config window ahead of the
   Zorro chain, matching real hardware.
3. **Built-in Fast RAM** (`[memory] fast`, Zorro II, up to 8 MiB) and
   **Zorro III RAM** (`[memory] z3`, 32-bit CPUs).
4. **User `[[zorro]]` metadata boards** (RAM and WASM plugins) in config-file
   order.
5. **Copperline identification board** (`BoardSpec::copperline_id`, manufacturer
   5192, product 2, 64 KiB inert I/O board; omitted when `identify = false`).
6. **Built-in functional boards:** Copperline services board (`[[filesys]]` /
   `[clipboard]`), SCSI controllers (`[scsi]` A2091 / A4091), Zorro IDE
   (`[lide]`), virtual hardfile (`[copperhf]`), SD controller (`[sf2000sd]`),
   A2065 Ethernet (`[a2065]`), Toccata (`[toccata]`), MHI (`[mhi]`), bundled
   HostSocket WASM plugin (`[hostsocket]`), bundled zz9k WASM plugin
   (`[zz9k]`), RTG graphics card (`[rtg]`), and Video Flyer (`[video_slot]
   flyer = true`).

(how-autoconfig-works-in-copperline)=
## How autoconfig works in Copperline

At reset every board is unconfigured and the first board in the chain appears
in the autoconfig window at `$E80000`–`$E8FFFF` (`AUTOCONFIG_BASE` /
`AUTOCONFIG_SIZE` in `src/zorro.rs`; Zorro III cards configure at `$FF000000`
on Super Buster unless `config_in_z2 = true`). Kickstart's `expansion.library`
then walks the chain:

1. **Discovery.** The board exposes a 16-byte autoconfig ROM, nibble-encoded at
   even addresses of the window. Byte 0 (`er_Type`: Zorro generation, memlist
   flag, size code) is presented as-is; all other bytes are presented inverted,
   per the hardware convention. The ROM carries the product, manufacturer, and
   serial from the spec, plus the size code (`zorro_ii_size_code` /
   `zorro_iii_size_bits`).
2. **Base assignment.** For a Zorro II board, Kickstart writes the base address
   high byte to `$E80048`; for Zorro III it writes a word of the base's high 16
   bits to `$E80044`. The write configures the board at that base and maps its
   space.
3. **Chain advance.** The configured board disappears from the config window
   and the next unconfigured board appears. Kickstart can also write `$E8004C`
   to "shut up" a board it cannot place, removing it without mapping; a board
   with `ERFF_NOSHUTUP` set (such as the CD32 FMV module) ignores that write.

Successful configuration is logged:

```text
zorro II board "fast RAM" autoconfigured at 0x00200000
zorro II board "Copperline" autoconfigured at 0x00E90000
```

Once configured, accesses inside a board's window route through
`ZorroChain::region_at` into board RAM (external-bus memory running at CPU
clock without chip-bus contention; see [](timing.md)) or through
`ZorroChain::device_region_at` into a `BoardDevice`:

- Ordinary I/O boards do not set `ERFF_MEMSPACE`; a device-backed framebuffer
  such as Picasso II product 11 requests memory-space placement explicitly.
- A board with `diag_vec` sets `ERTF_DIAGVALID` in `er_Type` and emits
  `er_InitDiagVec` so Kickstart autoboots from its DiagArea (for example, the
  A2091 points it at `$2000`).
- `ZorroChain::power_on_reset` resets all boards to unconfigured and zeroes RAM
  by default; a machine cold boot applies `[memory] init`.

(the-copperline-manufacturer-id)=
## The Copperline manufacturer ID

Copperline's built-in virtual boards autoconfig under manufacturer ID **5192**
(`0x1448`)—the registered ID of dec0de Consulting, maker of the ROMulus
flash-ROM board:

| Product | Board |
|---:|---|
| 1 | ROMulus (physical hardware; not emulated) |
| 2 | Copperline identification board |
| 3 | Built-in fast RAM (`[memory] fast`) |
| 4 | Built-in Zorro III RAM (`[memory] z3`) |
| 5 | Copperline services board (`[[filesys]]` and `[clipboard]`; `src/filesys.rs`) |
| 6 | HostSocket `bsdsocket.library` board (`[hostsocket]`; `src/hostsocket.rs`) |
| 7 | MHI virtual MPEG audio decoder board (`[mhi]`; `src/mhi.rs`) |
| 8 | `copperhf` virtual hardfile controller (`[copperhf]`; `src/copperhf.rs`) |

The **identification board** (`BoardSpec::copperline_id`) lets guest software
such as [identify.library](https://github.com/shred/identify) detect Copperline
via `FindConfigDev(5192, 2)`. Its serial number packs the running version as
`major << 16 | minor << 8 | patch`. It sits after RAM boards so their base
addresses stay unchanged; `identify = false` omits it.

## Bundled WASM boards

Two built-in boards are implemented as bundled [WASM plugin boards](../zorro.md#wasm-plugin-boards)
whose compiled modules ship inside the `copperline` binary so plain Rust builds
need no `wasm32` toolchain:

### HostSocket (`[hostsocket]`)

- Source: `crates/hostsocket-plugin/` (rebuild with `make` to refresh
  `assets/hostsocket/hostsocket_plugin.wasm`) and `guest/hostsocket/` (autoboot
  stub ROM `assets/hostsocket/hostsocket_rom.bin`).
- Config resolution (`src/hostsocket.rs`) registers a plugin entry with the
  sentinel path `<bundled-hostsocket>`. The embedded `smoltcp` TCP/IP stack
  lives in linear memory and rides in save states; under `net = "host"`, TCP
  and UDP sockets bypass `smoltcp` via the `host_sockets` capability.
- Autoconfigs as manufacturer 5192, product 6. Conformance status against
  `bsdsocktest` is tracked in `crates/hostsocket-plugin/docs/bsdsocktest-status.md`.

(crypto-the-bundled-zz9k-board)=
### zz9k crypto board (`[zz9k]`)

- Source: `crates/zz9k-plugin/` (rebuild with `make` to refresh
  `assets/zz9k/zz9k_plugin.wasm`). Config resolution (`src/zz9k.rs`) uses the
  sentinel `<bundled-zz9k>`.
- Pure compute (no DMA, no network, no host sockets), so it remains fully
  deterministic and replay-safe.
- Presents MNT's own ZZ9000 identity (**manufacturer `0x6D6E`**, product **4**
  on Zorro III / **3** on Zorro II) so unmodified `zz9000-sdk` software finds
  it via `FindConfigDev`. See [](zz9k.md) for the protocol contract.

## Built-in RTG board aperture maps

### Z3660 (`src/z3660.rs`)

Autoconfigs as a Zorro III board (**manufacturer `0x144B`**, product **1**)
with a 128 MB window (first 64 MB backed). The 32-bit register file occupies
the first 2 KB; Picasso96 VRAM starts at `+0x200000`, and the `GFXData`
blit-parameter mailbox lives at `+0x3200000`. Scanout and presentation are
covered in [](video.md).

### Village Tronic Picasso II and II+ (`src/picasso2.rs`)

Enumerates as two chained Zorro II identities under Village Tronic
**manufacturer 2167 (`$0877`)** (serial `$00020000` for Picasso II / CL-GD5426,
`$00100000` for Picasso II+ / CL-GD5428; CRTC `$27` reads `$90` vs `$98`):

| Product | Size | Autoconfig space | Purpose |
|---:|---|---|---|
| 11 | 1 or 2 MB | Zorro II memory (`ERTF_CHAINEDCONFIG`, not in memlist) | Linear VRAM aperture |
| 12 | 64 KB | Zorro II I/O | VGA registers and monitor switch |

Product 12 decodes `$0000`–`$0FFF` as direct VGA I/O ports, `$1000`–`$1FFF` as
odd ISA byte lanes (`port + 1`), `$2000`–`$7FFF` as open bus, `$8xxx`/`$Axxx`
(even write) to select RTG, and `$9xxx`/`$Bxxx` (even write) to select native
pass-through. Only Picasso II+ drives INT2 (`$1001` enable, `$1000` disable;
CRTC `$11` bit 4 acknowledges). Product 13 (segmented mode) is omitted because
Picasso96 does not support it. See [](picasso2.md).

### Ateo Concepts Graffity Zorro II and Zorro III

Reuses the CL-GD5428 core under Ateo Concepts **manufacturer 2092 (`$082C`)**
(see [](graffity.md)):

- **Zorro II (`graffityz2`):** Chained VRAM aperture (product 34, 1 or 2 MB)
  plus 128 KB register aperture (product 33, direct port addressing with no
  `+0x1000` mirror; monitor switch strobe from `+$8000` upward).
- **Zorro III (`graffityz3`):** Single 16 MB window (product 33) with fixed
  sub-apertures: `+$400000` (64 KB monitor-switch strobe only), `+$800000`
  (64 KB VGA registers), and `+$C00000` (1 or 2 MB linear VRAM).

Monitor switch decode uses address bits 6:5 (`11` / `+$60` selects RTG; `10` /
`+$40` selects native pass-through). INT2 follows the CL-GD5428 vertical-blank
state directly.

## Adding an in-tree board in Rust

Most new functional boards should be written as [WASM plugins](../zorro.md).
Add an in-tree Rust board only when it requires host integration or performance
a plugin cannot provide (`src/a2091.rs` and `src/lide.rs` are worked examples).

In-tree functional boards implement `ZorroDevice` (`src/zorro_device.rs`) and
are stored as `BoardDevice` enum variants in `Bus::devices`; the Zorro chain
maps each board window via `BoardBacking::Device(slot)`:

1. **Implement `ZorroDevice` and register `BoardDevice`:** Implement `read`,
   `write`, `tick`, `int2_line`/`int6_line`, and `reset` (DMA routes through
   the `DeviceHost` parameter). Add a `BoardDevice` variant in
   `src/zorro_device/state.rs` with a new permanent wire ID (never reuse IDs,
   even from disabled features), and update all forwarding `match` arms
   (`read`, `write`, `peek_word`, `tick`, `next_deadline`, `streams_audio`,
   `int2_line`, `int6_line`, `take_activity`, `reset`, `kind`).
   - Report `streams_audio() == true` whenever `tick` feeds a Paula audio ring
     so the precise core's wait-loop skip does not batch device time across
     audio samples.
   - Implement `next_deadline` accurately (`Idle`, `In(cck)`, or `Unknown`): an
     `Unknown` board caps `STOP` idle naps at 64 colour clocks, costing host
     CPU. `tick` must be linear in colour clocks up to its reported deadline.
   - Expose side-effect-free ROM slices via `plain_rom` so the JIT fast path
     can read them directly.
2. **Add a `BoardSpec` constructor:** Mirror existing constructors in
   `src/zorro.rs`, using `backing: BoardBacking::Device(slot)`:

   ```rust
   pub fn fast_ram(size_bytes: usize) -> Self {
       Self {
           name: "fast RAM".into(),
           version: ZorroVersion::II,
           manufacturer: COPPERLINE_MANUFACTURER_ID,
           product: PRODUCT_FAST_RAM,
           serial: 0,
           size_bytes,
           backing: BoardBacking::Ram,
           memlist: true,
           memory_space: true,
           chained: false,
           no_shutup: false,
           window: 0,
           timing: SlaveTiming::default(),
           diag_vec: None,
       }
   }
   ```

3. **Wire it in `build_machine` (`src/emulator.rs`, not `src/main.rs`):**
   Assign a slot, push the `BoardSpec` onto the chain, and push the
   `BoardDevice` onto `Bus::devices`. Boards serialize by named fields in the
   `ZORR` save-state chunk, so adding a new board does not require bumping the
   chunk version; bump `ZORR` with a migration only if an existing board's
   serialized meaning changes (see [Save-state versioning](savestate.md#versioning)).
4. **Add unit tests** alongside the existing autoconfig tests in `src/zorro.rs`.

Follow the hardware-first rule: guest-visible IDs, sizes, timings, and ROM
bytes must match real hardware of that class.
