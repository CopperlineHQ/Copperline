# Writing Zorro board plugins

Copperline lets you add custom Zorro II and Zorro III expansion boards without
recompiling the emulator, using either:

- **TOML RAM boards (`type = "ram"`):** An autoconfig identity over a slab of
  RAM, described purely in a metadata file.
- **WebAssembly plugin boards (`type = "wasm"`):** Functional boards with
  registers, interrupts, DMA, and optional networking or file resources,
  supplied by an external `.wasm` module and TOML manifest.

For built-in user-facing boards, see [Networking](guide/networking.md) (A2065,
HostSocket) and [Expansion cards](guide/expansion.md) (RTG, Toccata, MHI,
zz9k). For autoconfig internals, the built-in chain order, manufacturer ID
5192, and adding an in-tree Rust `ZorroDevice`, see
[Zorro internals](internals/zorro.md).

## Adding a RAM board in TOML

Reference a board metadata file from your machine configuration:

```toml
# copperline.toml
[[zorro]]
metadata = "boards/megaram.toml"
```

Paths resolve relative to the working directory. Multiple `[[zorro]]` entries
preserve file order: RAM boards follow built-in `[memory]` fast/Z3 boards, and
plugin boards follow the built-in storage controllers (see
[Built-in boards](internals/zorro.md#built-in-boards)).

Create `boards/megaram.toml`:

```toml
name = "MegaRAM"        # human-readable name shown in logs
zorro = 3               # 2 or 3
type = "ram"            # "ram" or "wasm"
size = "64M"
manufacturer = 0x07DB   # 16-bit autoconfig manufacturer ID (0x07DB = prototype)
product = 0x20          # 8-bit product code, unique per manufacturer
serial = 0              # optional, defaults to 0
memlist = true          # optional; defaults true for "ram", false for "wasm"
```

- **Legal sizes:** Zorro II accepts `64K`, `128K`, `256K`, `512K`, `1M`, `2M`,
  `4M`, or `8M`. Zorro III accepts any power of two from `64K` to `1G` and
  requires a 32-bit CPU (68020–68060, not 68EC020).
- **`memlist`:** Sets `ERTF_MEMLIST` so Kickstart adds the board to Exec's
  free-memory list. Leave `true` for RAM boards and `false` for I/O plugins.
- **Validation:** Unknown keys, invalid sizes, out-of-range IDs, and bad
  backing types are reported at startup with the metadata file's path.

(slave-timing-on-buster-backplanes)=
### Slave timing on Buster backplanes (`[timing]`)

An optional `[timing]` table in any board metadata file describes the bus
signals the card drives on Buster/Super Buster backplanes (A2000/A3000/A4000):

```toml
[timing]
wait_cck = 1          # extra colour clocks per transfer (Z2 XRDY / Z3 DTACK)
ovr = false           # Z2 RAM: assert OVR to suppress B2000 motherboard decode
mtack = true          # Z3 RAM: accept Level II cache-line burst transfers
cache_inhibit = false # Z3 RAM: inhibit CPU caching
config_in_z2 = false  # Z3 card wired to configure at $00E80000 instead of $FF000000
```

All fields default to zero/`false` (Copperline's built-in Zorro III RAM board
accepts bursts).

(wasm-plugin-boards)=
## Your first WASM plugin board

A WebAssembly plugin board pairs a `.wasm` module with a TOML manifest. Because
the module's entire mutable state lives in its linear memory, Copperline
snapshots and restores plugin state in save states identically to Amiga RAM.

### 1. Write the module

Any language targeting `wasm32-unknown-unknown` works (Rust, C, Zig, WAT).
Here is a minimal working board with one 32-bit read/write scratch register at
offset `0x00` and a fixed magic ID (`0x12345678`) at offset `0x04`:

**In WebAssembly Text (WAT)** (assemble with `wat2wasm example.wat -o example.wasm`):

```wat
(module
  (memory (export "memory") 1)

  ;; Offset 0x00: scratch word stored at linear address 0.
  ;; Offset 0x04: fixed ID 0x12345678.
  (func (export "read") (param $off i32) (param $size i32) (result i32)
    (if (i32.eq (local.get $off) (i32.const 0))
      (then (return (i32.load (i32.const 0)))))
    (if (i32.eq (local.get $off) (i32.const 4))
      (then (return (i32.const 0x12345678))))
    (i32.const 0))

  (func (export "write") (param $off i32) (param $size i32) (param $val i32)
    (if (i32.eq (local.get $off) (i32.const 0))
      (then (i32.store (i32.const 0) (local.get $val)))))

  (func (export "tick") (param $cck i32)))
```

**In Rust (`no_std` `cdylib`, built with `cargo build --release --target wasm32-unknown-unknown`):**

```rust
#![no_std]
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering};

static SCRATCH: AtomicU32 = AtomicU32::new(0);

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

#[no_mangle]
pub extern "C" fn read(off: u32, _size: u32) -> u32 {
    match off {
        0x00 => SCRATCH.load(Ordering::Relaxed),
        0x04 => 0x1234_5678,
        _ => 0,
    }
}

#[no_mangle]
pub extern "C" fn write(off: u32, _size: u32, val: u32) {
    if off == 0x00 {
        SCRATCH.store(val, Ordering::Relaxed);
    }
}

#[no_mangle]
pub extern "C" fn tick(_cck: u32) {}
```

*(For full production examples, see `crates/hostsocket-plugin/` and
`crates/zz9k-plugin/` in the Copperline repository.)*

### 2. Write the manifest and attach it

```toml
# boards/example.toml
name = "Example Board"
zorro = 2
type = "wasm"
size = "64K"
manufacturer = 0x07DB
product = 0x10
wasm = "example.wasm"    # resolved relative to this manifest
dma = false              # capabilities (all default false)
int2 = false             # may assert INT2 (PORTS)
int6 = false             # may assert INT6 (EXTER)
# resource_write = true  # allow writing back to file-typed options
# diag_vec = 0x40        # DiagArea offset for a plugin serving an autoboot ROM
# net = "nat"            # none | loopback | nat | bridge
# net_interface = "en0"  # required for bridge
# resolve = true         # host-OS DNS lookups (resolve_start / resolve_poll)
# host_sockets = true    # direct host-socket passthrough (sock_* imports)
```

Attach it in `copperline.toml`:

```toml
[[zorro]]
metadata = "boards/example.toml"
# config = { mode = "fast" }   # optional per-board overrides for [config]
```

## Runtime determinism and resource limits

- **Determinism:** Modules execute with NaN canonicalization and without SIMD
  or WebAssembly threads. Keep all persistent state in linear memory (WASM
  globals are not snapshotted by save states).
- **Fuel metering:** Every export call receives 100 million fuel units; a
  runaway loop traps and faults the board offline rather than hanging the
  emulator.
- **Memory & table caps:** Each plugin is limited to one linear memory of at
  most **320 MiB** (enough for a 256 MiB Zorro III window plus 64 MiB working
  RAM) and one table of at most **65,536** elements. Excess growth returns `-1`.
- **Save states:** Snapshots record the manifest/module path and linear memory
  image; the `.wasm` module and any referenced resource files must stay at the
  same path to restore.

```{warning}
Capabilities that talk to the outside world (`net` other than `"loopback"` or
`"none"`, `resolve`, `host_sockets`, and `resource_write`) break Copperline's
byte-identical replay guarantee while active.
```

(module-abi)=
## Module ABI

```text
  Amiga CPU / Bus <---> Copperline Host (src/wasmboard.rs) <---> Plugin (.wasm)
                          Calls exports: init, read, write, tick, int2, int6
                          Provides env imports: log, config_get, resource_*,
                                                dma_*, net_*, resolve_*, sock_*
```

### Exports (called by Copperline)

All exports are optional except `memory`:

| Export | Signature | Purpose |
|---|---|---|
| `memory` | *(linear memory)* | Required; holds all saved board state |
| `init` | `() -> ()` | Called once after instantiation |
| `read` | `(off: i32, size: i32) -> i32` | Register read at window offset (`size` = 1, 2, or 4) |
| `write` | `(off: i32, size: i32, value: i32)` | Register write |
| `tick` | `(cck: i32)` | Advance board state by `cck` colour clocks |
| `int2` | `() -> i32` | Level-sensitive INT2 (PORTS) state (non-zero = asserted) |
| `int6` | `() -> i32` | Level-sensitive INT6 (EXTER) state (non-zero = asserted) |

Interrupts are level-sensitive and polled: hold `int2`/`int6` non-zero while
asserted; the bus handles INTREQ delivery automatically.

### Host imports (module `"env"`)

Importing a function whose capability is not enabled in the manifest fails to
load the board:

| Import | Signature | Capability | Purpose |
|---|---|---|---|
| `log` | `(ptr: i32, len: i32)` | *(always)* | Emit a UTF-8 log message |
| `config_get` | `(kptr, klen, optr, ocap) -> i32` | *(always)* | Copy setting value to `optr`; returns full length or `-1` if unset |
| `resource_len` | `(nptr, nlen) -> i32` | *(always)* | Byte length of a file option, or `-1` if absent |
| `resource_read` | `(nptr, nlen, off, optr, len) -> i32` | *(always)* | Read up to `len` bytes from file resource at `off` |
| `resource_write` | `(nptr, nlen, off, iptr, len) -> i32` | `resource_write` | Write-through to file resource at `off` (returns count or `-1..-4`) |
| `dma_read` | `(addr, ptr, len)` | `dma` | Copy `len` bytes from Amiga `addr` into linear memory `ptr` |
| `dma_write` | `(addr, ptr, len)` | `dma` | Copy `len` bytes from linear memory `ptr` to Amiga `addr` |
| `net_send` | `(ptr, len)` | `net` | Transmit raw Ethernet frame |
| `net_recv` | `(ptr, cap) -> i32` | `net` | Receive next Ethernet frame into `ptr` (returns length or `0`) |
| `resolve_start` | `(nptr, nlen) -> i32` | `resolve` | Start async host OS DNS lookup; returns request ID or `-1` |
| `resolve_poll` | `(id, optr) -> i32` | `resolve` | Poll lookup: `-2` pending, `-1` failed, `0` writes big-endian IPv4 to `optr` |
| `sock_*` | *(see table below)* | `host_sockets` | Non-blocking BSD host-socket passthrough |

### Host-socket imports (`host_sockets`)

All `sock_*` imports are non-blocking, return normalized BSD errnos (negative
values such as `-EAGAIN` / `-EINPROGRESS`), use big-endian IPv4 addresses and
6-byte address structs (`4-byte IPv4 + 2-byte port`), and become stale
(`-EBADF`) after a save-state restore:

| Import | Signature | Purpose |
|---|---|---|
| `sock_open` | `(domain, type_) -> i32` | Open `AF_INET` (2) `SOCK_STREAM` (1) or `SOCK_DGRAM` (2) socket; returns handle |
| `sock_connect` | `(h, ip, port) -> i32` | Non-blocking connect (`0` or `-EINPROGRESS`) |
| `sock_bind` / `sock_listen` / `sock_accept` | `(h, ip, port)` / `(h, backlog)` / `(h)` | Server socket lifecycle (`sock_accept` returns new handle or `-EAGAIN`) |
| `sock_send` / `sock_recv` / `sock_peek` | `(h, ptr, len_or_cap) -> i32` | Stream send, receive, or `MSG_PEEK` (`0` = EOF on `recv`) |
| `sock_send_oob` / `sock_recv_oob` | `(h, ptr, len_or_cap) -> i32` | Send or receive TCP out-of-band (`MSG_OOB`) data |
| `sock_sendto` / `sock_recvfrom` | `(h, ptr, len, ip, port)` / `(h, ptr, cap, out_addr)` | Datagrams with explicit peer address |
| `sock_poll` / `sock_nread` | `(h) -> i32` | Readiness bitmask (bit 0 readable, 1 writable, 2 error) / readable byte count |
| `sock_local_addr` / `sock_peer_addr` | `(h, out_ptr) -> i32` | Write 6-byte bound/peer address into `out_ptr` |
| `sock_setopt` / `sock_getopt` | `(h, level, opt, val_or_out) -> i32` | `SO_REUSEADDR`, `SO_KEEPALIVE`, `SO_RCVBUF`, `SO_SNDBUF`, `TCP_NODELAY`, `SO_ERROR` |
| `sock_dup` / `sock_shutdown` / `sock_close` | `(h)` / `(h, how)` / `(h)` | Duplicate, half-close, or close socket handle |

### DMA rules and Buster arbitration

- `dma_read` and `dma_write` are valid only inside `read`, `write`, or `tick`
  (calling DMA from `init` fails instantiation; calling it from `int2`/`int6`
  faults the board offline).
- Within a callback, `dma_write` journals up to 4,096 transfers (16 MiB) and
  commits them in order on normal return; a trap discards the journal.
- On Buster/Super Buster backplanes, physical plugins arbitrate for the bus per
  DMA buffer (Zorro II: 24-bit, up to 2 B/cycle; Zorro III: 32-bit, up to
  4 B/cycle on Super Buster rev 9/11—Zorro III DMA requires rev 9 or 11).
  Interrupt queries wait for queued DMA writes to drain so completion IRQs
  safely publish buffers. The bundled HostSocket service commits writes
  synchronously before returning.

## Fault isolation and lifecycle

If a plugin traps during `read`, `write`, `tick`, `int2`, or `int6` (fuel
exhaustion, out-of-bounds memory, `unreachable`, or illegal DMA):

1. The board enters a **faulted offline state** immediately.
2. Host resources are released (open sockets closed, uncommitted DMA journal
   discarded, pending DNS lookups dropped).
3. Future reads return open bus (`0xFFFF_FFFF`), writes and ticks are ignored,
   and interrupt lines stay deasserted.
4. The faulted state persists across save states until a bus reset (including a
   warm keyboard reset), which re-instantiates the module cleanly.

## Plugin settings, file resources, and launcher UI

Declare defaults in `[config]` and UI schema entries in `[[option]]` inside the
board's TOML manifest:

```toml
[config]
mode = "bridged"
mtu = 1500

[[option]]
key = "mode"
label = "Mode"
type = "enum"            # string | bool | int | file | enum
choices = ["bridged", "nat"]

[[option]]
key = "rom"
label = "Boot ROM"
type = "file"            # host loads file and exposes bytes via resource_*
```

- `[[option]]` entries render automatically as controls on the launcher's
  **Zorro** tab and store user overrides under `[[zorro]] config = { ... }`.
- File-typed defaults resolve relative to the manifest. Plugins read settings
  with `config_get` and file bytes with `resource_len`/`resource_read` (e.g.
  copying an autoboot ROM into linear memory during `init` and setting
  `diag_vec` in the manifest).
- Setting `resource_write = true` in the manifest grants write-through updates
  to named file resources via `resource_write` (keyed by option name, never
  arbitrary paths, never extending past `resource_len`; errors return `-1`
  missing/non-file, `-2` out of bounds, `-3` bad pointer, `-4` host I/O error
  without faulting the board).
