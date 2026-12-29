# Save states

A save state stores the emulated machine in a single file. With the same
external media and repeatable inputs, restoring it reproduces the guest
timeline. Host files, physical devices, and live services have separate
[replay limits](#determinism-boundaries); they are not rolled back with RAM.

User-facing behaviour (shortcuts, menu items, the `--save-state-after` /
`--load-state` flags, and the operational caveats) is documented in the
[interactive UI guide](../guide/ui.md#save-states) and the
[headless-runs guide](../guide/headless.md#save-states-headless), and the
control protocol's `state.save`, `state.load`, and `state.info` methods in
the [control protocol reference](../debugger/control.md#state-snapshot-files).
This chapter is the implementation and format reference.

## Design

Most state uses `serde` derives on the live structs, including `Bus` and
the `m68k` core. Types with file handles, decoder internals, or
feature-dependent board variants use custom serialization. `CpuCore`
serializes architectural state, prefetch state, MMU state, and timing
configuration; runtime-only decoded-op, FastMem, and trace-JIT caches are
skipped and rebuilt after deserialization. New fields are picked up by the
derives automatically, and because a state file names its fields, most
struct changes need no version at all (see [Versioning](#versioning)).
In a file the `Bus` is split into one chunk per subsystem; in memory it
is one struct, and the split is a serialization-time view.

What is captured:

| Component | Contents |
|---|---|
| `CpuCore` | registers, SR flags, prefetch queue, pending interrupt/stop state, MMU/CACR state including resident 68030 and 68040/68060 ATC entries, cycle-timing configuration, `cpu_type` and address mask |
| `MachineRuntimeState` | the `M68kMachine` fields outside the core: `last_cacr`, `sync_cck_on`, `cpu_clocks_per_cck`, `cpu_clock_carry`, `stop_poll_phase`, `jit_window_bank` (the fast-RAM bank the JIT fastmem window covers while code runs outside fast RAM; it decides which fast-RAM accesses allocate cache lines, and saves without it read `None`), and the live CPU interrupt-sampling latches (`sampled_irq_level`, `ipl_sample_held`, `ipl_latched_level`) |
| `icache` / `dcache` | the CPU cache models (`Option<Box<CpuCache>>`, `None` when absent or opted out). When the state carries `None`, load keeps the running machine's cache model, if it has one, and re-derives its enable and freeze bits from the restored CACR |
| `Bus` | chip, slow, motherboard, and accelerator RAM, ROM and extended ROM, Zorro boards (including their RAM), both CIAs, RTC, Agnus/Copper/Denise/Paula/blitter state, floppy controller with in-memory disk images, Gayle IDE and its PCMCIA card (an SRAM card's contents included), A2091 SCSI, Akiko/CDTV with NVRAM, beam-event capture buffers, DMA pointers, interrupt latches, and the bus-arbitration counters |

Deliberately excluded, with the mechanism in parentheses:

- **Host sinks and taps**: Paula's `Box<dyn SerialSink>`, `AudioMux`,
  and the bounded CCP serial-observation tap
  (`#[serde(skip)]`; the sink defaults produce inert null devices). On load,
  `Bus::adopt_host_resources` moves the live sinks and tap from the old Bus
  onto the restored one, so output and an active subscription continue
  uninterrupted. A sink with a live connection (a host serial port) is
  told of the timeline jump, drops what it had queued from the abandoned
  one, and is handed the restored CIA-B `/DTR`/`/RTS` and SERPER rate. The
  same call carries over the parallel-port device, the Video Flyer board's
  `FlyerLink` to the Toaster card, the CDTV bookmark RAM's backing file
  (`adopt_bookmark_file_from`), Paula's capture and scope taps, the CCP
  bus-event queue and CD command trace, the floppy drive-speed setting, and
  the `keep_ram_addresses` allocation-preservation policy used by libretro
  memory maps. It first reattaches any A2065 network backend and reacquires
  saved host disks, so a failure there leaves the running machine untouched.
- **The video-slot card as an object**: the session's card (its compose
  thread, outputs and input files) stays with the session, like the
  parallel peripheral. What the card holds is not excluded: the bus
  writes `VideoSlotDevice::save_state` in the card's place and the same
  call hands a loaded state's bytes to the live card (`load_state`), or
  resets it to power-on when the state carries none. See
  [the video-slot tap](video.md).
- **Host preferences**: Paula's output volume, video-slot audio volume
  (`video_slot_volume`), channel mode, stereo separation, and filter override
  (`#[serde(skip)]`; volume, video-slot gain, and separation default to full
  scale, so a Paula decoded on its own is neither muted nor mono). `Bus::adopt_host_resources` copies them from
  the live Paula onto the restored one, so no restore changes them: not a
  state load, a rewind, a run-ahead rewind, or a netplay rollback. Being
  outside the payload also keeps them out of netplay's checkpoint
  checksums, so peers with different volumes do not read as
  desynchronized. States written before the volume became a host
  preference still name `output_volume`; the named-field decoder ignores
  it. The uaelib trap's host file root is read before a load and
  reapplied after it (`Emulator::adopt_loaded_state`).
- **Diagnostic host state**: the `COPPERLINE_TRACE_BLITTER` file handle
  (skipped, moved across like the sinks), the debugger and its
  breakpoints/watchpoints (never serialized; they stay armed across a
  load), and the `dbg_*` instrumentation counters in `M68kMachine`.
- **Wall-clock anchors**: `DeviceClock::realtime_anchor` is an
  `Instant` and is skipped; it deserializes as `None` and
  `realtime_cck_due` lazily re-anchors to the host clock on first use.
  `Emulator::load_state` additionally re-baselines the frame pacer
  (`reanchor_realtime_clock`) so the run does not sprint to "catch up"
  the emulated-time jump. Live cpal output also drops any queued host
  frames from the abandoned timeline and rebuilds its prebuffer from the
  restored Paula stream; this is host presentation state, not serialized
  audio hardware.
- **Memo caches and transient diagnostics**: the bitplane slot-plan `Cell`
  cache, the pending debugger-window register hit, and the low-memory
  blit crash-context alarm (`diag_lowmem_blit`, consumed only by
  `COPPERLINE_DIAG_CRASH`) are skipped (rebuilt or transient). Excluding
  host diagnostics from the state payload ensures that resumed runs and
  uninterrupted runs produce byte-identical save states
  (verified by `tests/savestate_roundtrip.rs`).

Alongside the machine descriptor (described below), a state carries a
`StateMeta` (`savestate/meta.rs`) in its own clear-text `META` chunk:

- a PNG thumbnail of the display at the save: 240 pixels wide, and 180
  rows for a chipset frame (whose presentation is always the 4:3 glass)
  or the board's own shape for an RTG frame. It is rendered by the
  side-effect-free display path `capture.screenshot` also uses
  (`video::render_capture_frame`) and area-averaged down, so a headless
  and a windowed save of the same frame produce the same bytes. A frame
  that cannot be rendered leaves the thumbnail empty rather than failing
  the save;
- the emulated time, in seconds and frames;
- the host wall-clock time of the save (0, "unknown", in the browser
  build, whose wasm32 target has no std clock);
- the descriptor's `short_summary()`;
- `MediaNames`: the file names (never paths) of the inserted floppies per
  connected drive, of every hard-drive image on every controller
  (`Bus::media_names` walks Gayle, the A4000 IDE port, the A3000 SDMAC
  bus, and the A2091, A4091, IDE-Zorro, and copperhf boards), and of the
  disc in the CD drive.

The metadata is host information, not machine state:
`Emulator::state_meta` builds it at save time and nothing reads it on
load. Its wall clock is the one thing two saves of the same machine at
the same instant are expected to differ in (see
[Verification](#state-verification)).

The ROM bytes are embedded in the state, not loaded from a path: a state
is self-contained with respect to everything that was in memory, so
loading one always rebuilds *its own* machine -- restoring the Bus and
CPU restores the machine model along with them (the CPU bus adapter's
address-mask copy is re-synced from the restored core's `address_mask`).
A state loaded under a different config restores the saved machine model.

To make that takeover visible and to keep host-side derived values in
step, the header carries a `MachineDescriptor` (`config/mod.rs`): the
machine "shape" -- CPU model, chip, fast, slow, motherboard, and
accelerator RAM sizes, chipset (OCS/ECS/AGA), video standard, and machine
profile -- plus a fingerprint of the boot and extended ROM (`RomId` =
byte length + CRC-32 via `flate2::Crc`). It is *not* a correctness gate
(the Bus is authoritative); it is the human-readable identity used to
detect that a load swapped in a different machine. On a mismatch
`Emulator::load_state` logs the field-by-field difference and
**reconfigures the host to match the state** rather than the now-stale
running config, adopting the state's descriptor as the running one:

- The frame pacer's cost-per-instruction is re-derived from the restored
  CPU clock (`cpu_clocks_per_cck`, which travels in `MachineRuntimeState`)
  via `cpu_cycles_per_instruction_for_clock`, so an accelerated or slower
  restored CPU is paced correctly. Every load does this, whether or not
  the descriptors match. Presentation geometry already tracks the
  restored Bus (the renderer reads `bus().frame_geometry()` per frame),
  so PAL/NTSC and resolution follow automatically.
- The window surfaces the reconfiguration in its load OSD and drops its
  disk-swap playlists, which describe the previous machine's drives;
  headless runs report the loaded machine summary in the
  `save state loaded:` log line.

The ROM fingerprint is taken from the *in-memory* image (post
normalization -- a 256 KiB Kickstart 1.x mirrored up to 512 KiB), so the
running descriptor matches the bytes a save would embed. It is computed
from the `Bus`, not the `Config` (which holds only a path):
`emulator::build_machine` stamps the shape from `Config::descriptor()`,
and `Emulator::set_machine_descriptor` fills the ROM fields from the live
`Bus` via `MachineDescriptor::set_rom_fingerprint`; `reload_rom` refreshes
them when the Kickstart is hot-swapped. Consequently a state taken on the
same machine shape but a *different* Kickstart is flagged on load (e.g.
"ROM 512K:f6290043 -> 512K:fc24ae0d"). Storage image paths are
deliberately *not* fingerprinted, but missing storage is still caught on
load: HDF/CD images reopen by path and fail the load cleanly if absent
(see below).

(built-in-board-firmware)=
### Built-in board firmware

Most board ROMs travel in the state with their board, because the board
keeps the bytes in a serialized field: the A2091, A4091, LIDE and SF2000
boot ROMs, the CD32 FMV cartridge ROM, the HRTMon cartridge bank, the
services board's window image (which holds the `[[filesys]]` handler), and
the uaelib trap page. A few boards instead serve firmware compiled into the
binary, listed by `zorro_device::BuiltinRom`: the copperhf boot ROM that
`copperhf.device` runs from in place, and, for the bundled plugin boards,
the HostSocket boot ROM and the HostSocket and zz9k plugin modules (whose
linear memory the state replays). The state carries the board's registers
and the guest memory initialised from that code, but a load maps whatever
bytes the loading build embeds, so a state is only sound against the
firmware it was saved with: a Kickstart 3.1 A1200 state saved while
booting from a copperhf drive under 1.1.0 hangs at an empty Workbench
screen in 1.2.0, whose copperhf ROM is 5,416 bytes instead of 5,260.

`M68kMachine::write_chunks` therefore writes a `BROM` chunk
(`savestate/board_rom.rs`) recording the id, length and SHA-256 of each
piece of built-in firmware the machine's boards map
(`BoardDevice::builtin_roms`). The writer puts the chunk before the `Bus`
chunks, and a load compares each record with this build's bytes as soon as
it is read: any difference refuses the load, naming the firmware and its
board and saying to boot afresh, with the live machine untouched. In the
order Copperline writes, that happens before any board is rebuilt. The
reader accepts chunks in any order, though, so a rewritten file that puts
`ZORR` ahead of `BROM` has its boards rebuilt first (a bundled plugin board
instantiates this build's module and restores its linear memory into it).
A mismatch there is still refused before the machine is touched, but a
board whose restore fails outright reports its own error rather than the
firmware diagnostic. A record for firmware this build does not embed is
logged and left to the board's own chunk. A state without the chunk
(written by 1.2.0 or earlier) loads unchecked, as it always did, and the
load logs a warning naming the built-in firmware its boards map. A board
added later that serves embedded bytes must be listed in `BuiltinRom` and
returned by `BoardDevice::builtin_roms`, whose match names every board for
that reason.

### File-backed images

Hard-drive and CD backends store enough metadata to reopen their backing
files during deserialization. Missing or moved images cause a load-time error:

- `HardDriveImage` (shared by IDE, SCSI, and copperhf) serializes as
  `HardDriveImageState { path, memory, total_sectors, rdb_overlay,
  overlay_write_warned, scsi_bus, host_device, session, chd_overlay,
  fault }`. A file-backed image stores `memory: None` and reopens `path`
  read/write on load; an in-memory directory-built volume stores the whole
  image in `memory`, so writes it holds only in memory survive the round trip.
  The synthesized-RDB overlay for bare hardfiles and any installed
  `disk.fault.*` policy state (`fault`) are embedded either way.
  Consequence: HDF *file contents* are not part of the state -- guest
  writes made after the snapshot are still visible after restoring.
- A CHD hard-disk image (`harddrive/chd.rs`) is the exception: it reopens
  by `path` like an HDF (sniffed by its magic), but the guest's writes live
  in its `.wov` overlay sidecar rather than in the image, and every
  overlaid sector travels in `chd_overlay` (`#[serde(default)]`, so states
  from before the field load with `None` and leave the sidecar as found).
  Loading rewrites the sidecar to exactly the saved set, so a resumed run
  sees the disk as it was when the state was taken. If the overlay cannot
  be opened to put the saved set back, the load fails rather than resuming
  on the wrong disk. The field is `None` for every other backing and for a
  CHD attached write-protected (no overlay).
- A netplay session disk (`harddrive/session.rs`) stores only its written
  sectors and a digest of its base image in `session`. The base itself is
  not in the state and must already be loaded in the same process, so such
  a state restores only there.
  A disk that carries its base, as those of a WHDLoad game in the browser
  do, has the image in `session.base` too. Its state restores anywhere, and
  a base that does not match the digest fails the load.
- `CdImageState::Bin { sources, tracks, extents, total_sectors, fault,
  subcode }` stores the source descriptions and optional `.sub` subcode path
  needed to reopen BIN/WAVE/MP3, ISO, and NRG data, plus any installed
  `disk.fault.*` state. `CdImageState::Chd { path, fault }` stores the CHD
  path and fault state and rebuilds the CHD backend on load.
  `CdImageState::Host { drive, toc, fingerprint, released, tracks,
  total_sectors, fault }` names a host optical drive (`src/cdrom/host.rs`);
  on load it reopens the drive and fails unless the disc in it has the
  recorded table of contents and volume-descriptor fingerprint, except for
  a drive the machine had let go (`released`: its emulated tray open),
  which is opened and checked only when the guest reads it again. A
  missing fingerprint prevents a data disc from reopening. Audio-only
  discs are checked by track layout. All three reopen media read-only.
  For a mounted data CD without a fingerprint, in-process snapshots
  (rewind, reverse debugging and run-ahead) use `CdImageState::HeldHost`.
  The ID resolves through a weak reference on the originating machine.
  A released drive or a media change invalidates the snapshot. File
  saves always use `Host` and cannot reuse this reference.
- A SCSI tape drive (`src/scsi/tape.rs`) serializes as `TapeState { path,
  cartridge, names, write_protected, capacity, loaded, block_len,
  last_block_len, file, offset, buffered_mode, sense }`. On load it reopens
  the cartridge at `path` (single file or directory) as currently present on
  the host and reconciles the saved head position against the cartridge's
  files, warning and clamping to the nearest valid position if the cartridge
  changed externally.
- A physical disk stores its identifier, fingerprint, and write-access
  setting in `host_device`. Deserialization creates a pending device;
  the host-disk reopen path then checks its identity and access rules.
  It is never reopened as an ordinary file. Browser builds reject these
  states.

Floppy images need no special handling: `FloppyImage` keeps its data
in memory (`FloppyImageData::StandardAdf(Vec<u8>)` or per-track
structures), so inserted disks travel inside the state, unsaved track
writes included.

### Host bindings a state carries

Reopening by path means a state file names host resources, and a load opens
what it names: hard-drive, CD, SCSI tape cartridge, and file-backed floppy
image paths (a file-backed floppy writes the guest's changes back to its
path), each `[[filesys]]` mount's `MountSpec` (path and `readonly`), a
WebAssembly board's module path and manifest (capabilities, network backend,
resource files), and an A2065's `NetConfig`. Only the `uaelib` host file root
is carried over from the running session instead. State files are therefore
trusted like configuration files (`SECURITY.md`).

`hostbind` keeps a process-wide set of the host resources the configuration,
command line or UI opened, recorded where each is opened
(`HardDriveImage::open_inner` and `open_device`, `cdrom::Source::open` and
`CdImage::load_chd`, `ScsiTape` via `hostbind::Kind::Tape`, `FloppyImage`
with a file backing, `FilesysBoard::set_mounts`, `WasmBoard::from_file`,
`A2065::new`). The
restore paths ask it about each resource a state names -- during
deserialization for images and plugins, in `Bus::adopt_host_resources` for
floppies and mounts -- and log one warning per resource the session had not
opened. The kind of access is part of the identity, so a directory the
session mounted read-only does not cover a state that mounts it writable.
The check does not refuse the load.

## File format

```
offset  size  contents
0       8     magic, ASCII "CLSSTATE"
8       4     container version, u32 little-endian (STATE_VERSION, 82)
12      ...   DESC chunk: the MachineDescriptor, uncompressed
...     ...   META chunk: the StateMeta, uncompressed (optional; none in v81)
...     ...   zlib stream (RFC 1950) of chunks, ending in an END chunk
```

Every chunk, in the clear or inside the zlib stream, is framed the same
way:

```
offset  size  contents
0       4     tag, four ASCII bytes ("PAUL", "BUS ", "END ")
4       4     chunk version, u32 little-endian
8       8     payload length, u64 little-endian, or all ones
16      ...   payload
```

A payload length of all ones (`chunk::STREAMED`) means the writer did not
know the length up front and the payload follows as a run of blocks, each
a `u32` little-endian length followed by that many bytes, ended by a
zero-length block. Blocks are at most 1 MiB. The `Bus` chunks are written
this way; the descriptor, the metadata, and the value chunks carry their
length. A reader accepts either form for any chunk.

The `DESC` chunk sits uncompressed ahead of the zlib stream so a load can
read it (and detect a machine mismatch) without inflating the whole
machine; `savestate::load` returns the descriptor to `Emulator::load_state`
for the comparison. The `META` chunk follows it in the clear for the same
reason: `savestate::peek` (and `peek_path`) reads the header, the
descriptor, and the metadata and stops, so a state browser can read every
file in a folder for the cost of a few kilobytes each; it never inflates
the machine. A reader tells the chunk from the zlib stream by the
four-byte probe after the descriptor: the `META` tag means a metadata
chunk, anything else (including the `0x78` a zlib stream starts with, and
the end of a truncated file) is handed on as the body. A state written
without the chunk therefore reads exactly as it did before the chunk
existed, which is how version 81 is still read.

The clear-text layout is part of the container framing: a reader must know
every tag it may meet ahead of the stream, so `META` is the only
clear-text chunk besides `DESC`, and adding another there (as opposed to
inside the stream, where unknown chunks are skipped) is a `STATE_VERSION`
change. `META` itself moved the version to 82 for exactly that reason:
the chunks either side of it are unchanged, but a version-81 reader
expects the zlib stream directly after `DESC`, and a file that claims 81
without one there would be a version number describing two incompatible
layouts. A load that meets a `META` chunk it cannot decode (damaged, or
written at a version this build has no migration for) logs a warning and
restores the machine anyway, since the machine does not depend on it.
`peek` reports the same condition as an error, and the state browser
lists the file without a picture.

Three more readers stop short of a load. `savestate::read_descriptor`
checks the header and returns the descriptor, so a frontend with a fixed
configuration can reject a different machine before loading it.
`savestate::inspect` reports the header, the descriptor, the metadata, and
the chunk directory of a file without restoring anything; it inflates the
body to walk it, checking the framing and end marker as a load does.
`savestate::machine_body_offset` gives the offset of the zlib stream in a
file's bytes, for comparing the machine of two files regardless of their
metadata. `tools/compare-states.py` makes that comparison from the command
line, and compares the clear-text chunks as well, apart from the time the
state was saved.

The zlib stream holds the chunks `M68kMachine::write_chunks` produces, in
this order (the `Bus` chunks follow the order of their fields in `Bus`,
with the catch-all last), then the `END ` marker: version 0, empty, and
followed by nothing but the end of the zlib stream. A stream cut short
before the marker is refused; data after it is refused; reading up to the
end of the stream is what makes the zlib decoder verify its trailer
checksum. A file cut off after the marker still loads, since every chunk
before it arrived complete.

| Tag | Payload | Contents |
|---|---|---|
| `DESC` | value, in the clear | `MachineDescriptor` |
| `META` | value, in the clear, optional | `StateMeta`: thumbnail PNG, emulated and wall-clock save times, machine summary, media names |
| `CPU ` | value | `CpuCore` |
| `MACH` | value | `MachineRuntimeState` |
| `ICAC`, `DCAC` | value | `Option<Box<CpuCache>>`, `nil` when absent |
| `BROM` | value, optional | `board_rom::BoardRoms`: the id, length and SHA-256 of each piece of [built-in board firmware](#built-in-board-firmware) the machine maps; absent from states written before it existed, which load unchecked |
| `MEM ` | bus fields | `mem` (chip/slow/motherboard/accelerator RAM, ROMs, WCS, and the Zorro autoconfig chain with its RAM boards), `ram_init` |
| `CIAA`, `CIAB` | bus fields | `cia_a`, `cia_b` |
| `PAUL` | bus fields | `paula` |
| `AGNS` | bus fields | `agnus` |
| `COPR` | bus fields | `copper` |
| `DENI` | bus fields | `denise`, `denise_revision` |
| `BLIT` | bus fields | `blitter` |
| `FLOP` | bus fields | `floppy` (controller, drives, in-memory disk images) |
| `RTC ` | bus fields | `rtc`, `rtc_present` |
| `GAYL` | bus fields | `gayle` |
| `PCMC` | bus fields | `pcmcia` (the card in Gayle's slot: a CF card's ATA state and configuration registers, or an SRAM card's RAM and backing path); optional, absent from states written before the slot existed, which load with an empty socket |
| `MOBO` | bus fields | `ramsey`, `gary`, `sdmac`, `ide_a4000` |
| `UAEL` | bus fields | `uaelib` |
| `CART` | bus fields | `cartridge` |
| `AKIK` | bus fields | `akiko` |
| `CDTV` | bus fields | `cdtv` |
| `ZORR` | bus fields | `devices` (including in-flight A4091 SCRIPTS transfers and the queued buffers and byte offset of WebAssembly DMA) and `buster` (revision, owner, registrations, fairness and outstanding waits) |
| `KEYB` | bus fields | `keyboard` (the 6500/1 MCU model) |
| `INPT` | bus fields | `input` (controller ports) |
| `BUS ` | bus rest | every other `Bus` field: DMA arbitration, interrupt latches, beam-event capture, presentation windows, diagnostics |

The chunks for optional hardware (`GAYL`, `PCMC`, `MOBO`, `UAEL`, `CART`,
`AKIK`, `CDTV`) hold only `Option` fields and are not required: a state
without one loads with that hardware absent. Apart from `META` and `BROM`,
a state missing any other chunk is refused with a message naming it.

`Bus` keeps a single derived `Serialize`/`Deserialize`; the split is done
by two serde adapters in `savestate/split.rs`. `BusSplitter` is a
`Serializer` that only accepts a struct and streams each field into the
chunk that claims it (`savestate/chunk.rs` holds the table): a chunk
opens when its first field arrives and closes when a field of another
chunk does, so a chunk's fields must be adjacent in `Bus` (the splitter
refuses a chunk that closes short), and only the catch-all `BUS ` chunk,
whose fields are scattered through the struct, is buffered until the end.
A field added to `Bus` lands there with no table edit. `BusJoiner` is the
`Deserializer` counterpart: it pulls chunks from the stream as the derived
visitor asks for the next field, decoding each `Bus` chunk's field map
straight from the stream and handing the value chunks to the machine, in
whatever order the chunks appear, so `Bus::deserialize` sees what a
single-map encoding would have given it. Each `bus fields` payload is
therefore a map from field name to value; a `value` payload is the value
itself.

Neither side holds a copy of the state: saving keeps at most one block of
the chunk being written plus the catch-all buffer (a few MiB of glue), and
loading keeps at most one block of the chunk being read plus what has been
decoded so far. A machine with gigabytes of memory-backed disk images
therefore saves and loads with the same footprint the flat format had.

Chunk payloads are MessagePack in a fixed dialect (`chunk::encode`):

- structs as maps keyed by field name; enum variants by name (a unit
  variant is its name as a string, a variant with data is a one-entry map
  `{name: data}`);
- `Vec<u8>` and byte slices as MessagePack `bin` (the `rmp-serde`
  `ForceIterables` bytes mode), so RAM, ROM, and disk images are stored
  as raw bytes; other sequences and fixed arrays (including the
  `serde-big-array` ones) as arrays;
- integers at their natural MessagePack width, so a field widened from
  `u8` to `u32` still reads its old values; `Option` as `nil` or the
  value; `HashMap`/`BTreeMap` as maps;
- `BoardDevice` keeps its custom encoding as a two-element array of an
  explicit `u32` kind and the board payload (`zorro_device/state.rs`).
  IDs stay reserved when their Cargo feature is disabled, and loading an
  unsupported kind reports the missing board. Existing IDs must never be
  reused or renumbered.

A `Bus` chunk decoded from the stream runs under the decoder's own
nesting limit (64 levels), and its framing must end exactly with its last
field. A payload that is decoded from memory (the descriptor, the value
chunks, and any chunk a migration rewrites, whose value-tree decoder has
no limit of its own) is first walked by `chunk::check_shape` without
building anything: it must be exactly one well-formed value that ends at
the end of the payload and nests no deeper than 64 levels. So a crafted
payload cannot drive a recursive decoder off the stack. Payload buffers
grow one MiB at a time as bytes arrive, so a header or block claiming more
than the stream holds fails at the end of the stream having allocated no
more than one MiB past what exists; a state's legitimate size is unbounded
by design (memory-backed disk images ride in the payload), so there is
deliberately no fixed cap.

Compression is `flate2` at `Compression::fast()`; any standard zlib
inflater reads it regardless of level.

Container versions 1 through 80 were a different layout: the descriptor
(from version 5) and five bincode components (`CpuCore`,
`MachineRuntimeState`, the two caches, the whole `Bus`) written
positionally, with no field names and one global version. Those files
are refused with a message saying the state must be saved again from a
current build; there is no reader for them.

In-process snapshots do not use this container. `M68kMachine::write_state`
writes the same five components as unframed positional bincode for the
reverse-debugging ring and run-ahead (`emulator.rs`), where speed matters
and only the build that wrote a blob ever reads it. Memory buffers (chip,
slow, motherboard and accelerator RAM, the ROMs, Zorro board RAM, the
frame's chip RAM copies, the RTG boards' VRAM, the A2065's and CD32 FMV
cartridge's RAM, the Flyer's SRAM and DRAM) are serialized with
`bytes_serde`, which writes them with `serialize_bytes`: bincode then
copies each in one go instead of a call per byte. That matters for the
ring a control client arms (a snapshot every five frames): an A4000 with
its 64 MB Z3660 VRAM, 18 MB of RAM and a Flyer spent most of its host
time serializing byte by byte. The snapshot buffer is allocated at the
last snapshot's size, so a capture is one pass of copying rather than a
chain of reallocations. The encoding is the one
serde's `Vec<u8>` had (bincode: a length and the bytes; the file dialect:
`bin`, or an empty array when empty), so blobs and files read back
either way. Netplay rollback
checkpoints use `write_rollback_state`, which prefixes the same blob with
the rollback latches (the Bus rollback state and the CPU's sampled
interrupt level). `write_chunks` is the file-format twin; all of them go
through the same `adopt_state` tail on restore.

A file state carries the CPU's interrupt sample too (`sampled_irq_level`,
`ipl_sample_held`, and `ipl_latched_level` in `MachineRuntimeState`) and the
last value driven on the chip data bus (`Bus::data_bus`): both are live at the
instruction boundary a state is taken on, where the next boundary compares the
live interrupt level against the sample and an open-bus read returns the bus
value. A JIT machine keeps no sample of its own (the batch path takes the
live level), so it writes the level a sample taken at the save would latch,
which is what a precise core resuming the state needs. States written
before these fields existed resume with the reset values. The Bus rollback state's presentation fields stay out of file
states, which block rendering of the partly reconstructed field instead.
`DeviceClock::realtime_enabled` is host policy and is never read from a
state.

(versioning)=
## Versioning

Three things are versioned, at three rates:

- **The container** (`STATE_VERSION`): the framing above. It moves only
  when the framing changes, and a mismatch is refused outright.
- **Each chunk** (`chunk::CHUNKS`): the meaning of one subsystem's
  payload. A chunk written at an older version than the build reads is
  upgraded on load by the `chunk::Migration` steps registered for it
  (`chunk::MIGRATIONS`), one version at a time, as a rewrite of the
  decoded value tree, before the payload is decoded into the live structs.
  A missing step fails the load naming the chunk and both versions; a
  chunk from a newer build is refused as such.
- **Nothing**, for most struct changes. Because payloads name their
  fields, the derived deserializers tolerate a field the file has that the
  struct no longer has (ignored), a field the struct has that the file
  lacks when it is an `Option` or carries `#[serde(default)]` (defaulted),
  reordered fields, and widened integers. Unknown chunks are skipped, so a
  build may add a chunk without invalidating its states for older builds.

The CIA-A and CIA-B chunks are version 3, and the ZORR and FLOP chunks are
version 2.
Loading a version 1
ZORR chunk selects the earlier machine without expansion arbitration.
An older CPU chunk without a 68040/68060 ATC field starts with an empty
translation cache.
The CIA migration replaces the old active-low PB pulse fields with explicit
active-high pulse fields. In pulse mode it preserves the saved physical pin
level on load, then lets an inherited high expire on the next E edge under
the corrected output model. Toggle output latches retain their saved values.
States saved by intermediate, unreleased timing prototypes at CIA version 1
cannot be distinguished from released version-1 states; recreate those
investigation checkpoints.
The version 3 CIA migration splits the serial input shift register out of
SDR. Version 2 shifted input bits straight into SDR, so a state saved
mid-byte holds the bits received so far under the low bits of the previous
byte, whose high bits are lost. The migration moves the saved value into
the shift register, so the byte completes as it would have, and leaves SDR
showing the saved value until the eighth edge loads the whole byte. A guest
polling SDR therefore sees nothing it could not already read at the save
point. `chunk::MIGRATIONS` registers the CIA upgrades from both earlier
versions.

The FLOP chunk is version 2. Version 1 cached a track with no recording,
such as a cylinder past the end of a short image or an unformatted slot of
an extended ADF, as no revolutions at all, where version 2 turns noise
under the head. The migration drops the cached track of any drive that has
an image and an empty cache, so the next tick fetches the track again and
builds the noise; the cache is derived from the inserted image, so nothing
is lost.

The rule for a change to a serialized struct is therefore:

1. Adding a field: give it `#[serde(default)]` (or `#[serde(default =
   "fn")]`, or make it an `Option`) when the default is the right reading
   of a state that predates it. No version changes. Without a default the
   field is required and every older state fails to load naming the chunk
   and field, which is only acceptable while the format is on a
   development branch.
2. Removing or reordering a field: nothing to do.
3. Renaming a field whose old value must carry over: `#[serde(alias =
   "old_name")]`.
4. Changing what a field means, or its representation in a way the
   MessagePack reader cannot bridge (an integer that became a struct, a
   tuple whose elements changed roles, a widened enum whose old variants
   were renumbered): bump the owning chunk's version in `chunk::CHUNKS`,
   note it in the version comment there, and add a `Migration` for the
   previous version that rewrites the old shape. Add a test that loads a
   payload of the old shape through it.
5. Adding a subsystem: give it a chunk (table entry naming its `Bus`
   fields, which must sit next to each other in `Bus`) rather than letting
   it grow the `BUS ` catch-all.

`savestate::SCHEMA_FINGERPRINT` hashes the crate version, the container
version, and every chunk's tag and version; the netplay handshake
(`netplay/wire.rs`) carries it so two peers agree they serialize a machine
identically before trusting each other's frame checksums.

`savestate::tests` cover each of these paths against a real machine:
unknown chunks and reordered chunks
(`unknown_chunks_are_skipped_and_chunk_order_does_not_matter`), fields a
struct no longer has or did not have yet
(`states_survive_fields_a_struct_no_longer_has_or_did_not_have_yet`),
migrations and newer-chunk refusal
(`older_chunk_versions_load_through_migrations_and_newer_ones_are_refused`),
the table naming real `Bus` fields
(`every_bus_chunk_holds_exactly_the_fields_it_claims`), the end marker and
trailer checks (`the_end_marker_and_the_compressed_trailer_are_verified`),
hostile lengths and nesting
(`hostile_chunk_lengths_and_nesting_fail_instead_of_exhausting_memory`),
and the metadata chunk: two checked-in fixtures of the test machine,
`tests/fixtures/state-v81-no-meta.clstate` (a real version-81 state, never
re-blessed, so the container this build writes is proven not to have
orphaned the one before it) and `state-v82-meta.clstate`, both of which
must keep loading and peeking as expected
(`fixture_states_with_and_without_metadata_load_and_peek`;
`COPPERLINE_BLESS_STATE_FIXTURES=1` rewrites the current-version one from
this build), peek stopping at the clear chunks
(`peek_reads_the_metadata_from_the_clear_chunks_alone`), the body's
independence from the metadata
(`metadata_is_outside_the_byte_identity_of_the_machine_body`), and the
warn-on-load / fail-on-peek split for unreadable metadata
(`unreadable_metadata_warns_on_load_but_fails_peek`).

## Snapshot point and atomicity

File saves write through a buffered compressor into a unique sibling temporary
file. After compression and flushing succeed, the file is synced and atomically
renamed over the destination. Returned errors leave an existing save untouched
and remove the temporary file. This guarantees complete-file replacement, not
power-loss durability of the directory entry: the containing directory is not
fsynced. The browser build saves through `save_to_writer`
(`Emulator::save_state_bytes`) and manages publication itself.

The app-level contract is that states are taken at presentation-quantum
boundaries: the window event loop and the headless timers both act only
after `step_frame` returns, and `--save-state-after` fires at the first
quantum past its deadline. A quantum can land inside an emulated field, so
the serialized surface must round-trip any inter-instruction point (the
unit test saves mid-frame after arbitrary `step_slice` counts). When a load
resumes anywhere other than the start of a field, the hardware state
continues exactly from that beam position, but the renderer marks that
partly reconstructed field non-presentable and waits for the next complete
field before updating screenshots, frame dumps, or the window.

`savestate::save` takes `&M68kMachine` and does not mutate emulated
state. `Emulator::save_state` first quiesces a copperhf.device board, so
its worker-thread I/O is drained before the board is serialized.
`savestate::load` parses fully before applying, then moves host resources
across and clears transient video capture buffers; `Emulator::load_state`
then drops any queued live-audio presentation frames from the old
timeline. The restored guest RAM, custom registers, and beam event journal
stay intact, while Agnus rebuilds sprite control/data latches from the
restored pointer context under the current descriptor rules.
Register-armed sprite streams whose transient descriptor latch was not
serialized are reconstructed from Denise's retained
SPRxPOS/SPRxCTL/data-armed state and the next after-slot SPRxPT low-word
write in the rendered field, so the first complete field after load
follows the same data-stream rule as a live run. On success the window
forces power on, clears any CPU halt latch, and resets its render
pipeline (`reset_render_pipeline`, which clears
`last_rendered_emulated_frame`), so the next presentation re-renders from
the restored Bus.

(state-verification)=
## Verification

The regression checks cover serialization, failure recovery and replay:

- `cpu::tests::save_state_round_trip_replays_identically`: runs a
  chip-RAM loop that also writes COLOR00 (so CPU, RAM, and beam-event
  capture all advance), saves at T1, runs 20k instructions to T2 saving
  the state again, rewinds to T1, replays the same step pattern, and
  asserts the trace matches **and the re-serialized T2 state file is
  byte-identical** to the original timeline's.
- `zorro_device::state::tests` read and reproduce the same checked-in board
  fixture in default, core-only and MHI-only builds. Disabled kinds also have
  explicit error coverage.
- `savestate::tests` cover resumption under an active blitter, Copper,
  and interrupt workload
  (`resumed_state_continues_byte_identically_under_active_workload`),
  the in-memory writer/reader path the browser build uses
  (`writer_reader_round_trip_matches_the_file_format`), failed writes and
  failed publication preserving existing destinations and cleaning up
  temporary files, magic/version rejection (including the flat pre-81
  layout), the truncated-payload atomicity guarantee, the header
  descriptor round trip (`round_trips_the_machine_descriptor`), the chunk
  directory a file presents
  (`state_file_is_a_directory_of_versioned_subsystem_chunks`), the
  split/join adapters on their own
  (`splitter_streams_struct_fields_by_chunk_and_joiner_reassembles_them`),
  the compatibility paths listed under [Versioning](#versioning), and that
  a CD controller travels in the state so the status bar's CD controls
  appear on load (`cd_controller_travels_in_the_state`).
- `savestate::meta::tests` cover the thumbnail's shape and area averaging
  for chipset and RTG frames, the media summary and its JSON form, and the
  refusal of damaged or oversized thumbnails.
- `config::tests::rom_fingerprint_distinguishes_same_shape_kickstarts`
  covers flagging a swapped same-shape Kickstart;
  `emulator::tests::pacing_cost_scales_with_cpu_clock` covers the
  host-pacing re-derivation a load performs; `harddrive::tests` and
  `cdrom::tests` cover the reopen-by-path round trips and the missing-file
  error paths.
- `tests/savestate_roundtrip.rs` compares the resumed and uninterrupted
  runs' final state files from `machine_body_offset` on -- the `META`
  chunk ahead of it carries the wall clock of the save -- and separately
  requires the two files' metadata to agree on everything that is a
  function of the machine (emulated time, thumbnail bytes, media names).
- In-process byte-identity checks (the debugger views that must not
  disturb the machine, the USS import determinism test) compare
  `Emulator::machine_state_bytes`, the file's machine body without the
  `META` chunk, for the same reason.
- The window's browser is driven against a real machine by
  `window::tests::state_browser_lists_loads_flags_and_deletes_states`
  (a quick save's card, keyboard and pad navigation, load, the delete
  question, and the other-machine flag); the panel's own list logic and
  layout are covered in `ui::states::tests`.
- End-to-end: save mid-run plus `--screenshot-after T`, then
  `--load-state` plus `--screenshot-after T` in a fresh process, and
  `cmp` the PNGs. Verified byte-identical on Kickstart 2.05, State of
  the Art mid-demo (floppy and blitter state in flight), and A1200
  Workbench (AGA, Gayle).

## Reverse debugging (`timetravel.rs`)

Reverse debugging keeps a ring of recent machine states. To reach an earlier
point, it restores the nearest preceding snapshot and replays forward.
The user-facing controls (headless `COPPERLINE_DBG_RWATCH`, the
window's **&lt; Step** / **&lt; Run**) are documented in
[](../debugger/reverse.md); this section is the model.

### Snapshot ring

`SnapshotRing` (in `timetravel.rs`) holds `Snapshot { pos, frame, cck,
blob }` entries, captured by `Emulator::tt_capture_if_due` at frame
boundaries -- the same quiescent point save states require. `cck` is the
emulated colour-clock count, the coordinate the remaining history is
reported in. The `blob` is produced by `M68kMachine::write_state` into a
`Vec`, **bypassing the zlib + magic + version framing** of a file save
state: snapshots live and die inside one process running one binary, so
format compatibility is a non-issue and skipping it keeps capture cheap.
Captures are taken at most every `COPPERLINE_DBG_RR_INTERVAL` frames and
the oldest are evicted once the total blob size passes
`COPPERLINE_DBG_RR_BUDGET_MB`; the ring never drops below one anchor. A
debugger can also force a capture at a stop
(`Emulator::debug_time_travel_anchor_now`, the control protocol's
`reverse_anchor`), so a later step back replays from the stop rather than
from an older frame boundary. Repositioning to an earlier point discards
the snapshots and logged input after it (`Emulator::tt_discard_after`),
since they describe a future that will not happen again.

### Position coordinate

Reverse ops navigate by `Emulator::retired_instructions`, a monotonic
count bumped per retired instruction in `execute_cpu_slice`. It is stored
alongside each snapshot in the ring, outside the serialized machine blob.
A reverse step to position *P* restores the nearest
snapshot with `pos <= P` and single-steps to *P* through `run_one_step`,
the exact per-instruction body the forward `step_real` loop uses (factored
out so replay reproduces the forward run instruction-for-instruction,
including the `STOP`-state idle fast-forward).

### Input replay (`inputsched.rs`)

Replay is only byte-identical if input is reproduced at the position it was
applied. The live forward run keeps applying input exactly as before; when
reverse mode is armed it also *records* each action into a position-keyed
`ReplayInputLog` (`Emulator::tt_note_input`, called from the central
keyboard, mouse-button, mouse-motion, joystick, pot, and light-pen
helpers, through which scripted, window, and control-protocol input
funnel, and from the freezer cartridge button). During replay the engine
re-applies logged actions as it reaches their positions. A floppy media
change is logged as a marker that warns on replay rather than silently
diverging (the inserted image is host-file state, not in the log).

(determinism-boundaries)=
### Determinism boundaries

The same host boundary as save states applies, plus the requirement that
*time-dependent* inputs be pinned, since replay re-executes them:

- A fitted RTC reads host wall-clock time unless seeded with `--rtc-time`
  or fixed with `COPPERLINE_RTC_FIXED_SECS`. The headless reverse-mode
  warning checks only the environment override, so it can still appear
  when `--rtc-time` already makes the clock deterministic.
- Directory-backed (host-folder) filesystems stamp guest-visible host
  datestamps with no fixed-time override -- avoid for reverse replay.
- HDF, CD, and SCSI tape cartridge paths reopen from the host and are
  externally mutable, so a guest write to an HDF or tape cartridge after a
  snapshot is not rolled back by restoring it. Floppy contents and a CHD
  hard disk's write overlay are in the state and safe.
- Physical media and live network, serial, MIDI, or sampler input cannot
  be reproduced from the snapshot alone.
- Host clipboard sharing (`[clipboard] share`) injects host text when a
  windowed session's poll or a control client stages it. The staged text
  and the bridge's generations are in the services board's state, so a
  transfer in flight resumes, but the text is not replayed by reverse
  execution; headless runs never read the host clipboard.

### Verification

- `cpu::tests::reverse_step_reconstructs_earlier_state_and_finds_last_writer`
  reverse-steps then replays forward to the original position and asserts an
  exact match, and pins the unique writer of a counter word.
- `cpu::tests::reverse_replay_reproduces_logged_input` proves a logged mouse
  motion is re-applied when replayed through from an earlier snapshot.
- `cpu::tests::reverse_watchpoint_does_not_disturb_the_forward_run` runs the
  state-mutating query bracketed by snapshot/restore and asserts a run with
  the watch armed matches one without it.
- `timetravel::tests` cover the ring's interval/eviction/lookup policy;
  `inputsched::tests` cover the replay-log cursor and pruning;
  `window::tests::opening_the_debugger_arms_reverse_and_step_reconstructs`
  drives the window controls.


(winuae-interchange)=
## WinUAE interchange (`uss.rs`)

USS import is separate from native serialization and does not change
`STATE_VERSION`. `UssFile` parses and validates the complete ASF chunk stream
before installing RAM, CPU registers and hardware latches in a newly built
machine. Lengths include the 12-byte chunk header; bit 0 requests zlib with
a big-endian inflated length prefix. Padding is `4 - (payload_length % 4)`,
including four bytes for an aligned chunk. END has an eight-byte header.
Input and total inflated bytes are limited to 256 MiB, individual chunks to
128 MiB, and the stream to 4096 chunks.

The compact CHIP layout omits audio and sprite register blocks, which are
restored from AUD0-3 and SPR0-7. Custom writes skip command/trigger registers
such as BLTSIZE, COPJMP and DSKLEN; importing them as ordinary writes would
start transfers absent from the snapshot. CIA counters use big-endian words
while their saved latches and TOD bytes use little-endian ordering. ROM
matching uses the declared CRC over the normalized 256/512 KiB image,
accepting a mirrored 256 KiB ROM and naming a mismatch through `romdb`.
The validated CHPX flag word restores the live boot-ROM overlay at address
zero; absent CHPX data retains the older chip-RAM mapping convention.

WinUAE's event queue, CPU prefetch/cache contents, Copper phase and shift
register pipelines have no direct Copperline representation. Import starts
at a reconstructed beam boundary, restarts Copper from COP1LC, and advances
one discarded frame through the normal CPU/chipset path. This is an
interchange approximation, not byte-identical resumption of WinUAE timing.
Unsupported active blitter/disk operations and device chunks are rejected;
other omitted chunks are reported. See the
[coverage assessment](../guide/winuae-state.md#coverage) before extending it.

An externally forced debugger PC write invalidates the instruction prefetch
queue before execution resumes at the new address. Native snapshot restores
retain their saved queue for exact replay; USS imports start with a cold
queue at the imported PC.

## Bartman GDB sessions

The Bartman binary profile writer (`profile/bartman.rs`) is a driver-owned
bounded operation shared by headless and GUI GDB and the offline CLI
(`copperline-ctl`). It uses the normal precise CPU sampler and full bus
trace, translates wire record fields explicitly, and embeds the real
framebuffer. Its temporary file, progress transport and instrumentation
are host state and never enter native snapshots.

Windowed Bartman `--run` sessions start paused before the first GDB client
connects. The initial stop query then drives the shared core's LoadSeg
handshake and saves the program-entry state that `monitor reset` restores:
an in-memory state file (`Emulator::save_state_bytes`, restored with
`load_state_bytes`). Starting paused keeps debugger startup latency from
consuming the load event before the per-connection library tracker is
armed. Other GUI GDB launches keep their normal run-until-attach
behaviour.

## Libretro checkpoints

Libretro uses the same descriptor, subsystem chunks, MessagePack codec and
transactional component adoption as file states. Its `CLFRONT1` envelope
contains the schema fingerprint, `DESC`, a versioned `FLAT` chunk holding
CPU interrupt-sampling and Bus rollback latches, then the ordinary machine
chunks and end marker. The machine chunks are uncompressed because RetroArch
captures them every field and handles transport/storage compression itself.
A checkpoint loads only into a build with the same schema fingerprint and
a running machine whose descriptor matches exactly (`savestate::load_frontend`).
The ordinary desktop `.clstate` format is unchanged by this frontend.

The libretro adapter adds its content identity, checksum, playlist writes,
pending input and presentation state around that checkpoint. A scoped CD
path resolver maps verified immutable sources to content-derived names;
WHDLoad disks reference deterministic session bases and carry their sector
writes. Loading parses all chunks before adopting either the machine or its
rollback latches. Netplay excludes host audio backlog and persistent writes.
