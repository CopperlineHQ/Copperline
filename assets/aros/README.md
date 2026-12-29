# Bundled AROS ROM

Copperline boots these AROS m68k ROM images when the user supplies no
Kickstart of their own (see `src/romsearch.rs`). AROS (the AROS Research
Operating System) is an open-source, freely redistributable re-implementation
of the AmigaOS API, licensed under the AROS Public License (`LICENSE`). Unlike
a real Kickstart it can legally ship with the program.

## Files

| File                          | Size      | Maps at  | Role                          |
|-------------------------------|-----------|----------|-------------------------------|
| `aros-amiga-m68k-rom.bin`     | 512 KiB   | $F80000  | Kickstart-replacement ROM     |
| `aros-amiga-m68k-ext.bin`     | 512 KiB   | $E00000  | Extended ROM                  |

The two halves are consumed exactly as WinUAE and FS-UAE take them.

## Provenance

Copperline ROM 46.15 was built on 2026-12-28 from
[`CopperlineHQ/AROS_ROM` at `afa478e0f5`](https://github.com/CopperlineHQ/AROS_ROM/commit/afa478e0f56951cf792778947765be6b40186d74)
on `main`, without local patches. The fork starts from
[upstream AROS `06b625d7f2`](https://github.com/aros-development-team/AROS/commit/06b625d7f2a965aed05efcedad02493273697243).

Changes since the 2026-12-18 build (`8a2d531c06`):

- CD32 and CDTV:
  - cdtv.device (`72fdf6d389`), bookmark.device (`e0f05e7782`),
    playerprefs.library and debox.library (`6d0b49484e`) load on demand for
    discs that use the CDTV interfaces.
  - Large and nearly sequential reads stream from the disc without
    rereading sectors (`4bb479f4ff`, `12cee58135`, `4c306045ce`).
  - CD buffers and task stacks stay clear of the Chip RAM that some games
    load to without allocating it (`9b3dd1a8a3`, `16caaec2eb`).
  - lowlevel.library reads both pads, turns controller changes into key
    events and repeats held keys (`72fbc9df56`, `2469c19c04`,
    `2a0f11f0d8`).
- Boot and memory:
  - Exec's MaxLocMem covers the first Chip RAM bank. It was zero on
    machines with only Chip RAM (`27600be736`).
  - A machine with 1 MiB of Chip RAM keeps the low-memory startup
    (`e90e340669`).
- Display:
  - Copper lists that programs add or edit are merged into the display
    and kept up to date (`77479daaae`, `9622316fe7`, `de850a65b3`).
  - AGA scan-doubled modes are supported (`1c5830d613`).
  - `MoveScreen()` keeps a front screen visible when it uncovers the one
    behind (`0ae9bd9eb8`).
  - Masked `Flood()` is faster, and the half-bright colours of classic
    six-plane screens are back (`8c79f69bb1`).
- Interrupts: handlers that programs install for the serial, blitter,
  vertical blank and Copper interrupts see their own requests
  (`75f7d628e1`, `86496d5e43`), and so do CIA-B alarm handlers
  (`d8c403b316`).
- Input: the mouse moves without acceleration by default (`185fa10baa`).
- DOS and Shell:
  - A failed program load reports its real cause (`4c70e7bfc7`).
  - A `C:` path with no file falls back to the resident command
    (`53e29451a0`).
  - `|` is an ordinary character in scripts unless pipes are turned on
    (`2521463171`).
- Workbook: icons stay selected on repeated clicks (`33d8e52fbf`), window
  titles show just the volume or drawer name (`a047b51538`), and a missing
  volume brings up a requester (`1bb7d6a1cd`).

Built with GCC 6.5.0 and binutils 2.32, the main bank uses 519,808 bytes
(4,480 spare) and the extended bank uses 510,964 bytes (13,324 spare).
They hold 80 resident modules: the 76 of the previous build and the four
CDTV modules above, in the extended bank. gameport.device and
mathieeesingbas.library move from the main bank to the extended bank.

Free memory at `--run` entry, from a bare assembler probe calling
`AvailMem(0)` with `--factory` and no Fast RAM. Both columns use the same
probe, which is 40 bytes smaller in memory than the one used for the
previous build:

| Machine                       | `8a2d531c06` | `afa478e0f5` | Change |
|-------------------------------|-------------:|-------------:|-------:|
| A500, 512K chip + 512K slow   |      882,704 |      882,736 |    +32 |
| A500, 1 MB chip only          |      882,880 |      882,840 |    -40 |
| A1200, 2 MB chip only         |    1,878,744 |    1,878,688 |    -56 |

On the 512K chip + 512K slow A500, free chip RAM stays at 522,744 bytes.

## Earlier builds

Copperline ROM 46.12 was built on 2026-12-18 from
[`CopperlineHQ/AROS_ROM` at `8a2d531c06`](https://github.com/CopperlineHQ/AROS_ROM/commit/8a2d531c062aa985ba9d92c482a34836b8bd54fb)
on `main`, without local patches. The fork starts from
[upstream AROS `06b625d7f2`](https://github.com/aros-development-team/AROS/commit/06b625d7f2a965aed05efcedad02493273697243).

Changes since the 2026-12-12 build (`cce29f497e`):

- Boot and runtime memory use is lower. The boot process becomes the
  shell, the console is set up when first needed, resident modules and
  workers start on demand, and HIDD dispatch data stays in ROM
  (`aee0c37270`).
- More low Chip RAM is free when a boot block runs, for trackloaders that
  load to fixed addresses without allocating them. Task stacks come from
  the top of RAM (`977134f3b9`), trackdisk.device takes its buffers when
  it starts and creates its track cache only for filesystems
  (`12fda96001`), and the no-media screen stays clear of low Chip RAM
  (`5783d61c2d`). The track cache is freed when memory runs low
  (`cdc95b1185`).
- Boot blocks are entered with the registers and condition codes that
  Kickstart passes (`917e031af0`).
- The ROM banks are no longer listed as memory in Exec's MemList
  (`2aabf91317`).
- ata.device no longer frees a controller twice when it is expunged
  (`9d73130c4c`).
- `ChangeScreenBuffer()` and `ChangeVPBitMap()` report a flip the display
  cannot show instead of replying as if it had happened (`a143f0dfce`).
  Masked blits the blitter cannot do go to the generic code
  (`b424e02fa5`).
- The console handler accepts closes and lock releases while a read is
  waiting (`56d53c10e6`).
- The no-media screen is redrawn in hires, with a night skyline behind
  the drive (`7a8cc10381`).

Built with GCC 6.5.0 and binutils 2.32, the main bank uses 519,012 bytes
(5,276 spare) and the extended bank uses 494,636 bytes (29,652 spare).
They hold 76 resident modules: the 75 of the previous build and
amigainput.resource in the extended bank.

Free memory at `--run` entry, from a bare assembler probe calling
`AvailMem(0)` on Copperline `557d4ab6` with `--factory` and no Fast RAM.
Both columns use the same probe:

| Machine                       | `cce29f497e` | `8a2d531c06` |  Change |
|-------------------------------|-------------:|-------------:|--------:|
| A500, 512K chip + 512K slow   |      785,408 |      882,664 | +97,256 |
| A500, 1 MB chip only          |      788,656 |      882,840 | +94,184 |
| A1200, 2 MB chip only         |    1,823,928 |    1,878,704 | +54,776 |

On the 512K chip + 512K slow A500, free chip RAM rises from 509,112 to
522,744 bytes.

Copperline ROM 46.12 was built on 2026-12-12 from
[`CopperlineHQ/AROS_ROM` at `cce29f497e`](https://github.com/CopperlineHQ/AROS_ROM/commit/cce29f497e8c976f3bf55f43db3e43ec137c879f)
on `main`, without local patches. The fork starts from
[upstream AROS `06b625d7f2`](https://github.com/aros-development-team/AROS/commit/06b625d7f2a965aed05efcedad02493273697243).

The fork replaces the no-media display with the Copperline logo, ROM
version and alternating floppy and CD animation. Its Amiga changes also
correct the horizontal position and line-256 wrap of user Copper waits
(`6768708423`), preserve the requested mode on oversized classic screens
(`f7c74720ac`), keep hidden title bars out of the bitmap (`52dd1a21f8`)
and allow supervisor-mode semaphore calls (`7859a45129`).

Built with GCC 6.5.0 and binutils 2.32, the main bank uses 496,600 bytes
(27,688 spare) and the extended bank uses 486,456 bytes (37,832 spare).
The two banks contain the same 75 resident modules as the November build.

A bare assembler probe calling `AvailMem(0)` at `--run` entry found 80
fewer bytes free on each machine. Both columns use the same probe on
Copperline `3d80ff9e` with `--factory` and no Fast RAM. The probe differs
in size from the one used in November.

| Machine                       | November ROM | Copperline ROM |
|-------------------------------|-------------:|---------------:|
| A500, 512K chip + 512K slow   |      785,488 |        785,408 |
| A500, 1 MB chip only          |      788,736 |        788,656 |
| A1200, 2 MB chip only         |    1,824,008 |      1,823,928 |

On the 512K chip + 512K slow A500, free chip RAM stays at 509,112 bytes.

The 2026-11-20 refresh used upstream AROS master `b6dcaeeaa2` with no
local patch or unmerged pull request.

That build linked `.rom` at 494,524 bytes and `.ext` at 482,996 bytes of the
524,288-byte banks, leaving 29,764 and 41,292 bytes spare (2,072 and 2,184
at the previous refresh). The ROM carries the same 75 resident modules.
The room comes from upstream work to shrink the m68k ROM:

- Modules share common code instead of carrying their own copies:
  gfx.hidd (about 9.9 KB, `fb4105368c`), exec (`f40790db90`), dos
  (`eec64f2c6d`), graphics (`1d7931b8eb`), intuition (`72f5d7478b`),
  amigavideo.hidd (`1659e168bb`), p96gfx.hidd (`863a023246`), layers
  (`2461f44787`), console.device (`ceeb1ed39e`), ata.device
  (`577b133a02`), afs (`d49e5e0633`), con-handler (`bcf450476f`),
  cdrom-handler (`9aea166f5d`), gadtools (`c5aef0f2c5`), icon
  (`84e8b2c80f`) and other m68k code (`01b2c5e6c5`).
- The kernel no longer builds the TLSF allocator on amiga-m68k, where
  nothing creates TLSF memory headers (`e451625d6a`).
- partition.library (now 4.0) keeps only the functions that read
  partition tables. Creating, writing and editing tables moves to a
  disk-based partitionedit.library (`da5bab9a88`, `856c7976c8`). The
  write functions are removed from the function table, so the LVOs of
  the functions after them move: HDToolBox and C:Partition from AROS
  disks built before this change call the wrong functions under this ROM.

mathieeesingbas.library moved from the ext bank to the main bank
(`37e5538a58`) when the ext bank overflowed by 712 bytes earlier in the
cycle, before most of the shrinking work landed.

Free memory when a `--run` staged program starts on a `--factory` machine,
measured with a guest probe that calls `AvailMem` (a bare assembler
executable, so no C startup code allocates first; these figures are not
comparable with the older table further down, which used a C probe). Both
columns were measured with this refresh's probe, whose executable differs
slightly in size from the previous refresh's, so the previous-ROM column
reads 8 bytes below the figures quoted for it further down:

| Machine                        | previous ROM | this ROM  | change  |
|--------------------------------|--------------|-----------|---------|
| A500, 512K chip + 512K slow    |      788,704 |   785,464 |  -3,240 |
| A500, 1 MB chip, no slow/fast  |      791,952 |   788,712 |  -3,240 |
| A1200, 2 MB chip, no fast      |    1,827,248 | 1,823,984 |  -3,264 |

The largest contiguous chip block shrinks by more: 4,248 bytes on the 1 MB
A500 (785,144 -> 780,896) and 4,288 on the A1200 (1,820,456 ->
1,816,168). On the 512K chip + 512K slow A500 the loss is all slow RAM;
free chip RAM stays at 509,112 bytes.

2,080 bytes of the loss are oop.library's. `2712c1290e` sizes every OOP
hash table to a power of two at least twice its expected entry count,
raises the interface ID table's expected count from 31 to 64, and fixes
lookups that hashed interface IDs to different buckets on insert and
lookup. This was traced by breaking on exec.library `AllocMem()` and
`FreeMem()` through the control protocol from power-on to the probe's
load, and attributing each call to the first return address on the stack
outside exec.library: oop.library makes the same 279 allocations on both
ROMs, 2,080 bytes more in total. The remaining 1,100 bytes or so were not
attributed by that method.

Upstream changes since the previous refresh (master `1fef6c415e`, 479
commits) that reach this ROM:

- exec and kernel:
  - m68k `Switch()` masks interrupts while it puts the outgoing task back
    on TaskReady or TaskWait. An interrupt that `Signal()`ed a waiting
    task during that list work could unlink a node and leave a task
    TS_READY on no list, never dispatched again (`d0b5fa16ab`).
  - Private memory pools (`Allocate()`/`Deallocate()` on a caller's own
    MemHeader) accept region sizes that are not a multiple of the chunk
    size, and their updates are serialised against task switches, for a
    pool two processes share (`3076e12f66`).
  - A task that removes itself is marked invalid only once it is off its
    own stack, which the service task frees as soon as it sees the task
    invalid (`c60297e56f`).
- dos.library:
  - m68k executable hunks, `RunCommand()` stacks and standard DOS packets
    are allocated normally again instead of from the top of memory, which
    collided with CD32Load takeover copies and fragmented RAM preloading
    in Fury of the Furries (`6283e9c420`).
  - FileInfoBlock, ExAllData, InfoData64 and RecordLock64 take the MorphOS
    V51 64-bit layouts; `fib_Size64` and `fib_NumBlocks64` overlay
    `fib_Reserved` (`29019867d8`).
  - NIL: lock packets pass the right arguments (`aa9fb479d9`), and
    `ReadArgs()`, pattern matching, `StrToLong()` and `DupLock()` get
    NULL, overflow and failure checks (`97a5a13cf0`, `452c758ff4`,
    `e1d8c7e58d`).
  - LDDemon puts its own current directory back after a lookup instead of
    keeping a lock the caller may already have freed (`a5e2ee7e53`).
- graphics, layers and intuition:
  - amigavideo falls back from the blitter before an operation exceeds
    the blitter's size limits, checks that every plane is in Chip RAM
    before using DMA, and accelerates diagonal scrolling (`9e193ec320`).
  - Area fills keep their line-walk arithmetic in LONGs, so wide or tall
    polygons no longer read and write outside the TmpRas (`82bfd1df86`).
    `BltBitMap()` clips negative destination coordinates (`af91a9f30a`),
    and disposing a region from a hole keeps its chunk chain intact
    (`506d0f80ea`).
  - Intuition's synchronous actions (`CloseWindow()`, `OpenWindow()` and
    the like) work for a task with every signal bit allocated
    (`2a3000acab`), and Workbench is not reopened for the depth it
    already has (`b062db2606`).
- CD32 and ATAPI:
  - cd.device updates its Akiko interrupt-enable shadow and CDINTENA
    together with interrupts disabled. An IRQ2 between the two writes
    left a stale mask that stopped I/O with an interrupt storm
    (`5a129afd9c`).
  - ata.device treats NOT READY / BECOMING READY as a disc spinning up,
    reports UNIT ATTENTION 06/28 as a media change, and drops the
    spurious media change its initial probe used to report
    (`c790a4ff7f`, `9c65fbdac0`).
- afs refuses to rename a directory into itself (`6b7b11a967`); RAM:
  refuses an empty name and keeps `ExNext()` valid after its entry is
  deleted (`33fa525b3e`, `7fc67df7ab`); utility.library `CheckDate()`
  rejects 29 February outside leap years (`e54d391643`).

The previous refresh was built on 2026-10-30 from master `1fef6c415e`,
also with no local patch and no unmerged pull request. It linked `.rom`
at 522,216 bytes and `.ext` at 522,104 bytes, leaving 2,072 and 2,184
bytes spare (1,132 and 1,610 at the refresh before it). Upstream had made
room before adding the gfx.hidd display compositor (`b72155e2bb`): module
strings and the empty symbol set every module carried were pooled per
bank and the generated library setup code shared (`aaab1ff30d`,
`c9b64995c2`), duplicated ext-bank helpers were compiled once
(`e46ecb2e00`), and the no-media boot image was LZ-packed and cut to 8
colours (`b48168b9cf`). audio.device and disk.resource moved to the ext
bank (`adff8323a1`). Measured with that refresh's probe, it had 1,776
bytes less free memory at a `--run` program's start than the refresh
before it: 790,488 -> 788,712 bytes on the 512K chip + 512K slow A500,
793,736 -> 791,960 on a 1 MB chip-only A500 and 1,829,032 -> 1,827,256 on
a 2 MB A1200. That loss was not traced to a single commit.

That refresh picked up these changes since master `949d6834f8` (74 of the
662 commits in the range change the ROM's contents):

- exec: the m68k task-exception trampoline calls Enable() after a
  `tc_ExceptCode` dispatch and restores the interrupted code's condition
  codes, where IDNestCnt used to stay one too high (`4ac3fbc085`).
- graphics, amigavideo, layers and intuition (mostly Nicolas Ramz):
  - LoadView() re-enables the vertical blank interrupt (INTENA
    `INTF_SETCLR|INTF_VERTB`) on every call, so WaitTOF() works after a
    hardware takeover (`02bd74f1d9`).
  - OwnBlitter() and DisownBlitter() preserve D0/D1/A0/A1, as Kickstart
    3.1 does (`646e6ddc3c`).
  - CWait()/CMove() initialise a zeroed user Copper list (`6352e27331`).
  - Planar AND copies, solid lines, small raw blits and masked planar
    copies go through the blitter, with BLTCON1 written before BLTBDAT
    (`93f52fbbfe`, `948f893399`).
  - A displayed ViewPort's Copper list is retired rather than freed
    while the Copper still runs it (`1ef776834d`), and FreeRaster()
    leaves the planes of a displayed bitmap alone (`c52d5395f2`).
  - RemakeDisplay() no longer holds the IBase lock across
    RethinkDisplay(), a deadlock that hung boot shells running
    add21k-style tools (`1b2f22c6b8`).
  - A classic screen's BitMap copy keeps its stride and interleave, and
    OpenScreen() leaves an SA_BackFill screen to its hook (`00f0156312`).
  - Superbitmap layers follow Kickstart 3.1 scrolling and backup offsets
    (`d7b4f80e7b`).
  - Display composition moves into gfx.hidd (`b72155e2bb`), with layer
    input shapes (`5fd290b1fb`). amigavideo reports its own compositing,
    so native screens never get composited layers.
- CD32:
  - cd.device keeps its Akiko read-ahead range across CD_CHANGENUM and
    CD_CHANGESTATE (`a98b378cdc`). CD_PAUSE and CD_PLAYTRACK take word
    arguments as the CD32 Kickstart does (`5d4ecffdfa`, `665a5d5194`).
  - cd32mpeg.device is registered only when an FMV cartridge is present
    (`e35afb03ee`).
  - lowlevel.library ElapsedTime() returns 16.16 E-clock intervals
    instead of milliseconds (`9b519b5624`).
  - A quiet CD boot keeps a windowless boot-console port as the boot
    process's console (`a1b8aa6fd8`).
  - CDVDFS gets ISO, Rock Ridge, Joliet and HFS bounds and read-error
    hardening (`550c1bd0a9`), and takes back reclaimed caches when memory
    frees up (`ae64047e08`).
- audio.device stops the active channel DMA on a flush, and aborting a
  queued write no longer stops the playing sample (`a399fe2fc7`).
- trackdisk.device keeps SysBase, GfxBase and DiskBase at the Kickstart
  1.x TrackDiskBase offsets $34/$38/$3C (`876234286f`) and opens
  graphics.library once instead of per track decode (`a57919d299`).
- dosboot keeps the boot block buffer after a successful boot, as
  Kickstart does, for boot blocks that free or reuse it themselves
  (`35bdefb030`).
- Shell and Run: the Shell unloads `cli_Module` after a command, fixing
  PowerPacker and Imploder self-decrunchers (`fef7adea47`), and Run keeps
  the child command's quoting and redirections (`cc44e4a360`,
  `bf7075aab8`).
- dos.library: LIBS: and DRIVERS: get separate boot locks (`4ae0a994fe`),
  and pattern matching and NameFromLock() handle a zero current directory,
  allocation failures and short buffers (`67f7b77542`, `247ca6ed33`,
  `7bc6eecbe8`).
- afs-handler reads only the volume's own bitmap blocks when counting
  used blocks, rather than a 64 KB read-ahead on every floppy mount
  (`dc7bed951d`), and validates volumes with more than one bitmap block
  correctly (`9ebf8cb390`).
- RAM: handler enumeration, allocation-failure, soft-link and Info()
  fixes (`df6a9f8e40`, `086ebfff52`, `f44a5135a1`, `a1634b9aa5`,
  `149f75e414`, `7f89733b59`).
- CON: startup, timed-wait and result fixes (`d07303a318`) and Ctrl-W
  word deletion (`afc9815ef9`).
- `672e4ef2ed` turns off the debug tracing diag, expansion and romboot
  printed to the serial port on every boot (the board, `callroms` and
  `romtaginit` lines).

The previous refresh was built on 2026-10-09 from master `949d6834f8`,
also with no local patch and no unmerged pull request. It linked `.rom`
at 523,156 bytes and `.ext` at 522,678 bytes, leaving 1,132 and 1,610
bytes spare (8,352 and 15,902 at the refresh before it). The main bank
had overflowed upstream during that cycle and `55d7530cc1` moved
lowlevel.library into the ext bank, which also gained ramdrive.device
(`1bcf9a04ae`). Measured the same way, it had 31,968 to 35,112 bytes
more free memory at a `--run` program's start than the refresh before
it: 758,520 -> 790,488 bytes on the 512K chip + 512K slow A500, 758,624
-> 793,736 on a 1 MB chip-only A500 and 1,793,920 -> 1,829,032 on a 2 MB
A1200.

That refresh picked up these changes since master `f1ec64f45a`:

- m68k memory footprint (Nicolas Ramz). The Exec housekeeper, the
  AmigaVideo display housekeeper, the CD32 unit task and the
  console.device task, measured at well under 1 KiB of stack each, run on
  2 KiB instead of 4 KiB stacks, and the m68k NewCreateTask() floor drops
  to 2 KiB so those sizes take effect (`b76276f7dc`); DOS processes keep
  the 8 KiB floor. The Exec Guru task allocates its 2 KiB alert text
  buffer only while an alert is shown (`92fd9dff5b`, `180182129b`).
  Buffered DOS file handles get a 1 KiB buffer instead of 4 KiB unless a
  4 KiB Fast RAM block is free (`b52d25bbba`, `c6b414e515`). RunCommand()
  no longer raises every command stack to 16 KiB; it clamps to the 8 KiB
  platform process default and still honours a larger `Stack`
  (`a473d5fc64`). The 16 KiB stack the Exec bootstrap task runs on is
  freed when that task exits (`b99f4ee097`), a CD boot runs its Initial
  CLI in the boot process rather than as a second process (`b20cbfb400`),
  and CDVDFS splits its minimum cache from a part it reclaims under
  memory pressure (`cd6da4ca7b`).
- cia.resource: `28bd18636a` lays CIABase out like Kickstart -- hardware
  address at $22, masks at $26-$29, the server Interrupt at $2A, five
  12-byte {iv_Data, iv_Code, iv_Node} vectors at $40 and ExecBase at
  $7C -- and dispatches through those vectors with iv_Data in A1. A
  program that hooks a CIA interrupt by writing the vector in place
  (Gloom patches the CIA-A keyboard vector at $64/$68) used to overwrite
  the resource's jump table instead.
- exec: `ba01955a0b` keeps SFF_SoftInt, SFF_QuantumOver and the
  pending-switch flag in SysFlags bits 13-15 as Kickstart does, leaves
  m68k interrupt handlers through the ExitIntr() vector, decides
  Schedule() with interrupts masked, and enters tasks through
  ex_LaunchPoint, so programs that SetFunction() ExitIntr() or Schedule(),
  or replace ex_LaunchPoint, are called (AROS issue 1460).
- timer.device: `ca064a18a5` reloads the E-clock CIA timer latch with a
  full period once a migrated partial count expires, so only the first
  interrupt after moving the timer is short.
- lowlevel.library: `29a86ffb7a` fixes CD32 pad sampling -- /FIR is made
  an output before POTGO switches pin 5 to shift mode, the first button
  is read before the first clock pulse, and the identity check expects
  the pad's final high-then-low bits -- and `1bd99782c2` reports a native
  mouse as JP_TYPE_MOUSE with both counters and three buttons.
- CD32: cd.device delivers audio frame callbacks and accepts the normal
  playback mode (`bbeddf4f81`), and gayle_ata no longer probes A4000 IDE
  registers on a CD32 (`8afbfdc79c`), where the open-bus reads sometimes
  passed the drive check and left an ATA controller and its 4 KiB task
  behind.
- graphics, amigavideo and intuition (Nicolas Ramz): caller-owned
  SimpleSprite DMA streams are published on their hardware channels and
  Chip RAM SetPointer images stay live (`a97b08b258`, `0874c9a4e1`,
  `fda2055a28`); interleaved planar bitmaps are allocated, wrapped and
  displayed with the right row stride (`1158d7a150`, `dd2ec763a6`);
  caller-owned Chip RAM planar screens are displayed and blitted natively
  (`e3ac66f33a`, `e0800b31d5`, `8e82b0cbe9`, `0b29635c8b`); raw
  custom-bitmap screens display and draw through the screen's embedded
  bitmap (`684b78f85c`, `46b571944c`); user Copper lists are sized from
  the instructions they emit (`f97e556f3c`); a beam-synchronised blit
  that misses its frame restarts at the next VBlank (`0c93e963a4`); and
  displayed rows are clipped to the viewport height (`a2fad85b02`).
- dos.library: legacy BCPL packets carry a reply port and honour
  packet-wait callbacks (`2e692b5661`, `5e2cfa1966`), large FRead() and
  FWrite() requests bypass the file buffer with pushback preserved
  (`11b8928bd9`, `ba40ca031a`), GetDeviceProc() fails cleanly on a
  non-binding assign whose target is missing (`d81983080a`), and
  interactive Execute() shells stay open after their initial command
  (`03a6bc9b30`).
- afs-handler hardening (`319982a85a`, `df1c24d000`, `65eb2ac0a1`,
  `ce18cdc5ea`, `4f87fc68a2`, `82f34b893c`, `aa4a8d34f9`, `0fa13c0639`)
  and `ACTION_FLUSH` (`3b53709ac4`); CDVDFS opens existing files for
  update on read-only media (`7b213567e6`) and reuses the detected
  protocol on remount (`ef92933d55`).
- console.handler control-key line editing, wrapped history and quoted
  filename completion (`e2c97e7c70`, `b0f0838f5f`, `b01e5dbafe`,
  `c7f312f1be`), and console.device CSI raster offsets (`4db224352d`).

The previous refresh was built on 2026-09-25 from master `f1ec64f45a`,
also with no local patch and no unmerged pull request. It linked `.rom`
at 515,936 bytes and `.ext` at 508,386 bytes; the ext bank had only 682
bytes spare at the refresh before it, and the room came from
icon.library, which no longer links zlib's deflate code into the
kickstart (`15d1417e3a`). The refresh before it had merged pull request
1179 on top of master while it was still open; review asked for it to be
split up, every part landed in master as its own commit (listed below)
and the pull request was closed. Free memory at a `--run` program's
start came within 800 bytes of the merged build (758,624 against 759,424
bytes on a 1 MB chip-only A500, 1,793,920 against 1,794,720 on a 2 MB
A1200), so the split-up pull request gives back what the merged one did.

That refresh picked up these changes since master `311afcc057` merged
with pull request 1179:

- Pull request 1179 itself, merged as separate commits: m68k CPU context,
  task state and exception-handler list (`7c59bc3f94`, `38dc95623a`,
  `0162d11a35`), Exec pools (`03a0533795`, `d11990b395`), gameport and
  CDVDFS buffers (`3aef17ee44`, `9fa21af22f`, `2ecea7e9d1`, `38eb271bcd`),
  OOP and HIDD dispatch (`6d72120452`, `2f0d0b809f`), Intuition helpers and
  class pools (`97a7b938fa`, `f242f983e7`), Shell buffers (`f050679d31`,
  `fdb29b04f7`, `fc70b44dde`) and RunCommand stacks (`561cbb7099`). The
  2026-09-11 refresh's notes below describe what each part does.
- Low-memory placement follow-ups: on m68k, DOS packets (`42e43be60a`) and
  the hunks LoadSeg allocates (`ed7865194b`) now come from the high end of
  free memory like RunCommand's stacks, so short-lived packets no longer
  punch holes in the low-address block that legacy software addresses
  with 16-bit Copper pointer updates. A `--run` program is therefore
  loaded near the top of memory rather than the bottom.
  `6a327488b5` makes exec's and lddemon's OpenLibrary compare only the
  low word of the requested version on m68k, as Kickstart does, for
  callers that load only the low word of D0.
- cd.device (CD32): cached `CD_INFO` requests complete synchronously
  under `IOF_QUICK`, so an interrupt-time caller never enters `WaitIO()`,
  and the service task keeps Commodore's priority (`b218ecc5ff`); audio
  playback command transitions are fixed (`fdf3c4b137`); `CD_TOCMSF`
  returns binary positions, `CD_PLAYMSF` and `CD_PLAYLSN` go through the
  shared asynchronous playback path, raster DMA state is preserved for
  programs that take over the hardware, and input.device keeps forwarding
  queued internal events while it is stopped (`de4966229c`, Kid Chaos);
  and sequential Akiko read streams are retained between requests
  (`33bf472091`).
- amigavideo: `66496fd516` fixes AROS issue 1235 (reported by Toni Wilen,
  PowerPacker 4.x): the classic planar display path of `8643e85cd8`, which
  the previous two refreshes carried, placed DDFSTOP one fetch unit past
  the last one -- $DC for a 640-pixel FMODE 0 hires line -- while charging
  that unit in the modulo. Agnus stops fetching at $D8 (Copperline models
  this hard stop), so the unit was never fetched and every line started
  4 bytes early. DDFSTOP now names the start of the last unit ($D4), as
  Kickstart programs it. `e5336e8b40` fires the display activation
  callback only for the frontmost screen, so reshowing the native display
  behind an RTG screen no longer steals the pointer (issue 998), and
  `096616b657` stops gfx.hidd redrawing an already drawn software pointer.
- `8480de989a` (amiga kernel): the level 1-6 interrupt handlers set
  INTENA's master bit again on the way out. A program that holds
  Disable() while enabling interrupts itself (INTENA=$C020 plus a VERTB
  server) froze at the first vertical blank, because the Disable()/Enable()
  pair inside AROS's own VERTB servers cleared INTEN (issue 742).
- `11d17ac37f` (graphics, intuition, issue 1174): screen user Copper lists
  work again -- CMove() keeps only the register offset, and RethinkDisplay()
  remakes every visible ViewPort as AmigaOS does. Fixes WHDLoad 20's
  "Couldn't find UCL instruction". graphics.library and intuition.library
  also take their documented argument widths throughout (`2cb305e297`,
  `93a688b4d8`, `724a9e700f`).
- `9e8f557c57` (exec): the reset-callback chain survives a handler that
  never returns.
- dos.library: `f5c544701d` sends Rename() names as written unless they
  hold a parent reference, instead of canonicalising both through locks
  (28 packets for a four-level rename).
- Shell: the pipe character is enabled by default (`ecdd659765`) with
  pipe-token parsing fixes (`286175f865`, `96f013e09e`, `881855060b`),
  error-output redirection is added (`c913c27d17`), readLine reserves a
  whole line before writing into a buffer that now grows in 128-byte
  steps (`c8860e674d`), and `.def`/`.key`/`.pushis` script handling is
  tightened (`94edf67334`, `92a7198be1`, `7f932ef422`, `22ed1a46b9`,
  `9d6f145b44`).
- console.device and console.handler: a CSI parameter-width and
  character-count series (`2123ec9cdc`, `1bbe5f23c0`, `2caea5e827`,
  `fc64d8feca`, `20b8c29f92`, `be435afed4`, `6d98198dfb`, `c91cfa7b7b`,
  `f4a7eab198`, `52fa1abb40`), per-unit keymaps (`87805db897`), the BEL
  visual beep restored (`17af99cb7b`), the live bottom kept when a window
  grows (`f064f0be82`), and AUTO window lifecycle and completion fixes
  (`3a937f6bcc`, `1cbf81c69a`, `63c7d64c51`, `3a5cb742d5`, `18ddde7c35`).
- filesystems and storage: afs-handler read-ahead only fills free cache
  buffers (`1210ab42d9`; recycling a clean buffer could repurpose a
  directory block a caller was walking) and honours `DE_MAXTRANSFER`
  (`c175ccd980`), and ata.device hardens its ATAPI packet transport
  (`5b2e8650f5`: `HD_SCSICMD` result fields, 12/16-byte CDBs, odd-length
  transfers, timeout reset).

The 2026-09-11 refresh was built from master `311afcc057`
merged with pull request 1179
(https://github.com/aros-development-team/AROS/pull/1179, head
`2776346929`). It carried no local patch: upstream commit `765871daef`
defines `PROC_MINSTACKSIZE` as `PROC_STACKSIZE` (8 KiB) in
arch/m68k-amiga/dos/dos_platform.h, which is exactly the floor the refresh
before it carried as
`patches/0001-m68k-amiga-dos-keep-the-8-KiB-process-stack-floor.patch`, so
that patch and the `patches/` directory went away. The 4 KiB floor of
`e9c4ecde99` was what broke every `--run` and copperhf autoboot: a boot
that runs a Startup-Sequence with handler processes overflows a 4 KiB
process stack, the staged program never starts and the boot process
warm-reboots a minute later.

Pull request 1179 ("m68k: memory footprint reduction", Nicolas Ramz) was
why that refresh existed. It trims the resident OS's own allocations,
which is memory a game or demo gets back:

- m68k CPU context allocations are sized to the processor actually
  detected (a full bootstrap context is still kept until detection runs),
  every ETask drops the scheduler bookkeeping m68k does not use and reuses
  the saved CPU context for stopped-task alert details instead of keeping
  a second one, and the exception-handler table becomes one sparse list
  instead of 256 preallocated empty ones.
- Exec pools: a pool handle block, which holds no allocatable payload,
  no longer carries allocator search state, and a pool's first data puddle
  starts at the requested size and grows toward the configured puddle size
  as the pool expands. Pools that retain a handful of objects no longer
  commit a full puddle each -- the single largest saving in the series.
- The gameport event buffer, the CDVDFS SCSI command buffer (sized for
  the largest supported TOC response; the 32 KiB CD data cache is
  unchanged) and the CDVDFS volume-name buffer are right-sized, and only
  the ISO primary volume descriptor fields used after mount are retained.
- OOP root objects are allocated at their known size and freed with
  FreeMem, so no allocation header sits in front of every object, and each
  HIDD class coallocates its method and interface tables with 16-bit
  method metadata.
- Intuition creates a BOOPSI class pool when the class is first
  instantiated, starts the menu handler at first menu use, and starts the
  screen-notify reply task only for the asynchronous port notifications
  that need it.
- The Shell sizes each execution buffer from the bounded path and parsed
  argument lengths instead of holding a fixed 4 KiB temporary, grows its
  parsing buffers in 128-byte rather than 512-byte steps, and allocates
  the `.key`/`.def` argument tables only while a script directive needs
  them.
- RunCommand's temporary stacks are taken from the high end of free
  memory on m68k, which keeps the largest low-address block contiguous for
  legacy software.

Measured under Copperline with a guest probe that calls `AvailMem` at the
moment a `--run` staged program starts on a `--factory` machine. Total
free memory (chip plus slow, in bytes):

| Machine                        | before      | after      | gain    |
|--------------------------------|-------------|------------|---------|
| A500, 512K chip + 512K slow    |     646,768 |    741,832 | +95,064 |
| A500, 1 MB chip, no slow/fast  |     646,872 |    741,936 | +95,064 |
| A1200, 2 MB chip, no fast      |   1,680,816 |  1,777,232 | +96,416 |

The largest contiguous chip block gains slightly more than the total,
because the freed allocations were scattered: 630,864 -> 735,632 bytes on
the 1 MB A500 and 1,664,768 -> 1,770,928 on the A1200. The pull request
reports 96,600 bytes saved at Startup-Sequence entry and 117,928 after
reaching a Workbench 1.3 desktop, so Copperline sees the same figure at
the point its boot volume hands over.

That refresh also picked up these changes since the one before it
(master `a3cfa659ed` plus the local stack-floor patch):

- `765871daef` fixes m68k stack alignment and restores the 8 KiB process
  floor described above.
- `00d74535c5` (cd.device, CD32 startup memory and audio playback): the
  unit task registers the boot node at normal priority and is raised to
  the Commodore driver's priority afterwards, so early boot is not starved
  and does not fragment chip RAM; CDVDFS reads ahead in a single 32 KiB
  chunk, which keeps the contiguous chip block a demanding title needs on
  a stock 2 MB CD32; the CD audio path is unmuted once the unit is added;
  and a PLAY request lives until the drive reports the audio finished,
  with the unit task still answering pause, status and abort.
- `e35256ca74` (delayed CD32 media insertion): cd.device starts at its
  final priority without filesystem polling, a media change that arrives
  late is tracked and the boot retried only after the no-media screen is
  released, and cached planar wrappers are detached with their allocation
  size preserved so closing that screen restores a contiguous chip layout.
- `93c01c8c78` reverts the m68k CIA timer one-shot "kickstart"
  (`d771e49b4c`, part of the pull request 1109 series described
  below): CheckTimer already forces the
  microhz interrupt through SetICR, which reprograms a stopped one-shot,
  so the extra 1-tick timer fired a second interrupt while the real
  deadline was still counting, timer.device requests completed early and
  the boot hung in device init (AROS issue 1118).
- a Shell hardening series (`b638d1316f`, `c988aa538d`, `c740f4f7aa`,
  `0bc387a50b`, `4ad38eaa15`, `864361c553`, `ed4f8d8631`, `e179264d53`,
  `b8dda1cdf9`, `71f46f3b11`, `d781171526`, `6b7570c523`, `2aece1d9c7`,
  `63ba39ea0f`, `8593679171`, `278b8cb90f`): buffer-growth failures are
  propagated instead of silently truncating a line, embedded interpreter
  state is finalised and its ReadArgs ownership fixed, a failed append
  redirection is cleaned up, backtick temporary files are deleted and the
  backtick state inherits the CLI number, and dot-argument names must
  match in full.
- `1d19150234` (Run): the child's output and error handles are duplicated
  through a checked helper, because the parent Shell closes its
  redirections when the command returns, and a seekable stream keeps its
  position so `>>` no longer overwrites what it should append to.
- console.device and console.handler bounds and lifetime fixes
  (`92ed0dc1b0`, `b687e5051b`, `46d6c94554`, `2bec5a669e`, `b4451d4ab7`,
  `9345da6d0a`, `ce632624c2`, `82b41642bc`, `474db96eae`, `c83001d91f`),
  and `ccabe7136e`, which preserves the classic ACTION_DISK_INFO data a
  con-handler returns.
- `1059af68fb` and `da6ef05b95` (ata.device): ATAPI interrupt handling
  stops once a command completes, and queued I/O requests abort properly.
- `e37a98368a` and `f7e31afa34`: graphics/diskfont arbitrates the font
  list with a semaphore, shared by name rather than by LVO.

The 2026-09-05 refresh (master `a3cfa659ed`) picked these up since master
`6b5933dc` plus the then-draft pull request 1089:

- pull request 1089 (https://github.com/aros-development-team/AROS/pull/1089,
  merged 2026-09-01) is now in master: the open `cd32mpeg.device`, Mode-2
  continuous `CD_READXL`, and the diagnostic-ROM gate which prevents
  Commodore's cartridge from replacing the AROS `cd.device`. Copperline's
  CDXL ordering fix, previously carried as draft commit `ebfc7d9`, landed
  as commit `64eb7ed1a8` ("cd: preserve CDXL sector arrival order"): each
  PBX snapshot is sorted by absolute MSF before it is copied into the CDXL
  stream, because Akiko services the highest armed PBX slot first and
  slot-number order can otherwise swap adjacent MPEG sectors after a high
  slot is re-armed. Commit `0a5afc83e5` adds the device to the ROM's
  module dependency list so the ext bank actually builds it.
- the CD32 chip-memory and Microcosm series of pull request 1109
  (https://github.com/aros-development-team/AROS/pull/1109, merged
  2026-09-03): bootstrap stack allocation units fixed, measured m68k
  system-task stacks reduced, CDVDFS readahead shrunk, CD32 services (the
  FMV worker, phantom floppy support) created only when first needed, and
  the Akiko EEPROM used directly instead of mounting a RAM-backed NVRAM
  filesystem -- free chip RAM at Microcosm startup rises from 1,236,496 to
  1,562,168 bytes, which lets the game's CDXL arena avoid its
  producer/consumer wrap deadlock on a stock 2 MB CD32. The same series
  honours zero-length CDXL transfer terminators, fixes Microcosm's CDXL
  startup, and restarted the CIA timer after an aborted timer.device
  request (that last one was reverted by the 2026-09-11 refresh, see
  `93c01c8c78` above).
- the CDXL presentation series of pull request 1125
  (https://github.com/aros-development-team/AROS/pull/1125, merged
  2026-09-04): PBX sector copying moves to the cd.device task with
  completed-node callbacks kept in softint context, palette updates are
  batched and published with the plane changes as one guarded copper-list
  transaction, DBufInfo replies are deferred to the next graphics VBlank
  (Alien Breed: Tower Assault no longer shows a new palette over an old
  bitmap), `CD_READXL` node-list handling is fixed, classic planar viewport
  display updates are supported, stale ColorMap ViewPortExtra references
  are cleared, repeated `LoadView(NULL)` behaviour is preserved, and the
  CD32 filesystem readahead is 64 KiB.
- ROM footprint work by Nick Andrews (commits `31fceee88e`, `c92a242d9a`,
  `7405611e23`, `21d72f3c45`, `f2f0885604`, `bb0ebd96b9`): every kickstart
  module of the amiga-m68k ROM is now built for size through
  `ROM_OPTIMIZATION_CFLAGS` (before, only exec, dos, Shell and the shell
  commands were), static-library code whose only callers live in the ext
  bank is placed in the ext bank (18.6 KB out of the main bank), genmodule's
  per-module init and expunge sequences are shared in libautoinit instead
  of being emitted inline into every module, and exec, intuition and a
  set of modules that forced `DEBUG` on no longer carry their runtime
  debug logs.
- the exec locking series of pull request 1086
  (https://github.com/aros-development-team/AROS/pull/1086, merged
  2026-08-29): the port, resource, semaphore and library paths take the
  matching system-list spinlock, and SumLibrary holds the library lock
  across the checksum; the m68k ROM picks these up as common exec code.
  Commits `1d1fe254cd` and `119c3206c2` add `SD_ACTION_REBOOT`, serialise
  the reset-callback chain with a timer-bounded wait per handler, and keep
  that state in IntExecBase (a kickstart module has no `.bss`).
- dos.library: the first access through a late assign with ADD/PREPEND
  entries now searches every directory (commit `1913822229`, the
  `IMAGES:`/`THEME:Images` case in the Startup-Sequence), and the
  security.library hooks of pull request 1084 stay inert on this ROM,
  which does not link the library.
- filesystem work that reaches the ROM's afs-handler and partition.library:
  file replacement no longer corrupts the directory, the volume node is
  created before it is published, runs of consecutive blocks are read in
  one request with read-ahead into free cache buffers, and the default
  buffer count is arch-overridable (amiga-m68k keeps 20).

Earlier refreshes picked up these fixes Copperline contributed or depends
on, all in master:

- the cd.device interrupt-source fix of pull request 1070
  (https://github.com/aros-development-team/AROS/pull/1070, merged
  2026-08-26): cd32.c CD32_Interrupt masks CDINTREQ with the driver's
  own enable state (`status = readl(AKIKO_CDINTREQ) & cu->cu_IntEnable`).
  The Akiko
  CDINTREQ read returns the raw request latches (WinUAE and MAME agree,
  and CD32 titles that drive the DRIVE port directly poll latches they
  never enable), and the completion bits stay latched until the matching
  comparator register is rewritten, so an INT2 server that reacts to
  sources it has not armed signals its unit task at unexpected moments
  and desynchronises the command exchange -- a permanent CD wedge once
  the task closes the receive comparator behind a half-delivered
  response.
- the ciab.resource port-direction fix of pull request 1063
  (https://github.com/aros-development-team/AROS/pull/1063, merged
  2026-08-24): cia_init programmed CIA-B DDRA to 0xff, driving all
  eight port A pins as outputs, where only /DTR and /RTS are outputs
  on the machine. PA0-2 are the parallel port's Centronics status
  inputs and PA3-5 the serial port's /DSR, /CTS and /CD, so an AROS
  guest could never read printer status or see a serial control line
  change -- under Copperline's serial bridges, which drive those lines
  (carrier follows the TCP connection), every input read back 1. DDRA
  is now 0xc0, matching Kickstart, and the same guest probe reads the
  same values under this ROM as under Kickstart 3.1.
- the dosboot stale-IORequest fix of pull request 1051
  (https://github.com/aros-development-team/AROS/pull/1051, merged
  2026-08-22): dosboot closed the trackdisk request and deleted it and
  its reply port before calling the init code a boot block hands back
  (dos.library's init, for a DOS disk), assuming that init never
  returns. It does return whenever CliInit cannot mount the boot
  volume -- a disk whose root block cannot be read, for instance -- and
  the strap then closed and deleted the same request again, by which
  time exec had reused the memory as a library jump table, so
  CloseDevice jumped through a JMP opcode and the machine died with an
  illegal address access in the Exec Bootstrap Task. Such a disk now
  falls through to the "Waiting for bootable media" screen like any
  other unbootable node.
- the exec SMP series of pull requests 1046, 1048 and 1049 (merged
  2026-08-21 to 2026-08-22), which reworks the shared exec memory
  allocator, task state, signalling and scheduling arbitration, and
  ETask lifetime handling; the m68k ROM picks these up as common exec
  code.
- the m68k chip-RAM footprint series of pull request 1034
  (https://github.com/aros-development-team/AROS/pull/1034, merged
  2026-08-20): the boot-time chip RAM cost of the ROM drops by well over
  a megabyte on an unexpanded machine. The CD32 boot node asked CDVDFS
  for 32 buffers, which CDVDFS multiplies into 16-sector chunks - a 1 MB
  cache allocated from MEMF_24BITDMA the moment CD0: mounts, which on a
  fast-RAM-less CD32 is chip RAM (and why adding fast RAM used to "fix"
  CD games); it now asks for 4 (128 KiB). CreatePool committed a full
  puddle up front, so the ~45 pools alive after boot pinned 324 KiB that
  was 97% empty; the pool header is now a chunk-sized allocation and the
  first data puddle is sized to the first request. And exec's
  NewCreateTaskA floored every task stack at 16 KiB on m68k - roughly
  200 KiB across the resident tasks against measured per-task peaks in
  the hundreds of bytes; the floor is now 4 KiB there (interrupts run on
  the supervisor stack on m68k, so task stacks carry only user-mode
  frames), the resident system tasks take measured sizes with generous
  headroom, and the boot shell and default CLI command stacks are 8 KiB
  (Kickstart's default is 4000 bytes). Free chip RAM at the boot
  handoff: A1200 1.30 MB -> 1.72 MB, CD32 with a disc in the drive
  164 KiB -> 1.48 MB, and a 1 MB A500 keeps 236 KiB of its slow RAM free
  where before the OS left 64 bytes. Chip-only CD32 games that needed a
  fast-RAM expansion under the AROS ROM now boot without one.
- the CD32 quiet-boot and requester-gate series of pull request 1032
  (https://github.com/aros-development-team/AROS/pull/1032, merged
  2026-08-19): a CD boot runs appliance-quiet like the CD32 Kickstart
  (the boot process keeps pr_WindowPtr at -1 through the whole run and
  the initial CLI gets NIL: instead of a console window, so no "Please
  insert volume" requester can ever block a pad-only machine);
  cd.device no longer aborts the command exchange when the drive
  volunteers a play-status packet, which desynchronised every later
  command by one reply and dumped Pinball Fantasies to the shell when a
  table started its music; CD_PLAYTRACK sends a real M:S:F lead-out end
  position and CD_ATTENUATE handles mute/unmute/query correctly;
  ReadJoyPort's controller probe drives the right port's POTGO bits;
  and lowlevel.library implements the Kickstart-private requester-gate
  vectors at LVO -120/-126 (a nested EasyRequestArgs suppress/restore
  pair, semantics recovered from the real 40.34 ROM) that CD32 titles
  call blind at startup - Pinball Illusions crashed into genmodule's
  poison vector there and hung on its loading screen. With these, both
  Pinball Fantasies and Pinball Illusions cold-boot from CD to playable
  tables on the AROS ROM.
- the low-chip boot-console series of pull request 1022
  (https://github.com/aros-development-team/AROS/pull/1022, merged
  2026-08-19):
  a boot console that cannot get its window latches the failure and
  degrades to a sink instead of re-attempting a 40 KiB Workbench screen
  on every packet (the loop a CD32 game that fills all of chip RAM used
  to trigger), the bitmap-allocation failure paths gain diagnostics
  including free-chip figures, and a window closed on a failed
  console.device open no longer leaves a dangling pointer.
- the cd.device CD32 CD-boot series of pull request 1018 (merged
  2026-08-19):
  CD0: registered with the DosType CDVDFS actually claims (a 2019
  regression had left it unmountable), latched-completion handling in
  the Akiko command loop, the disc probe moved off the boot task onto
  the unit task, timeouts on the drive waits, and a DosEnvec that no
  longer carries stack garbage. With these, CD32 discs mount through
  CDVDFS and boot.
- the NTSC boot fix of pull request 876
  (https://github.com/aros-development-team/AROS/pull/876, commit
  c4780bddbd): dosboot and intuition probed BestModeID for a 640x480 mode
  before opening their screens and dead-ended with alert 84000009
  ("unknown type of system screen") when it was absent, which made every
  NTSC machine guru and reboot-loop at boot because an NTSC-only display
  database holds nothing taller than 400 lines.
- the input-event-loss fix of pull request 878
  (https://github.com/aros-development-team/AROS/pull/878, commit
  03a6393257): input events delivered before the first consumer
  registered with the input subsystem were dropped, so the keyboard's
  power-up key stream (the codes of keys held during boot, drained the
  moment the driver starts handshaking) never reached keyboard.device's
  matrix, KBD_READMATRIX read all zeros, and dosboot's hold-SPACE/HELP
  Early Startup menu check could not fire (Copperline issue 317). The
  fix buffers pre-consumer events in the input subsystem and replays
  them to the first consumer that attaches.
- the EnableAGA low-memory fix (commit 7df15c66cb): SetChipRev rebuilt
  every composited screen's copper list in place with AGA-sized content,
  overrunning the pre-AGA-sized chip RAM allocation and trampling low
  memory including AbsExecBase, so the first program run after
  C:SetPatch on an AGA machine jumped through a garbage ExecBase.
- the amigavideo / graphics.library correctness batch merged 2026-07-29
  to 2026-07-31 (pull requests 879, 886, 895, 896, 902, 903 and 906):
  AGA palette writes through NULL copper pointers, RectFill drawmode
  handling, `rp->Mask` reaching the drivers, plane counts in the HIDD
  BltBitMap path, pattern/template fill masks, blitter edge- and
  write-mask handling in the Amiga driver, and a blitter-matching line
  tie-break.
- the follow-up batch merged 2026-08-01 to 2026-08-06: further
  graphics.library blit semantics (the minterm applied over pens rather
  than resolved colours, the plane mask applied to source pens, FRST_DOT
  polyline complement handling, COMPLEMENT JAM2 pattern fills, bitmaps
  freed with their allocated size), amigavideo taking BltPattern's word
  masks from the mask and flushing the pixel cache before plane
  readback, three exec fixes (task registration without preempting the
  creator, named callers in bad-free alerts, C runtime taken from the
  static linklib), a con-handler rework (served over a device rather
  than a console window, clean ACTION_DIE shutdown, no requesters
  without a window), DOS treating a short read as a failure, afs/fat
  filesystem hardening, and a new Paula serial hidd for m68k-amiga.

Master also includes the boot-time optimizations of pull request 829
(https://github.com/aros-development-team/AROS/pull/829: single-pass
romtag scan, fast memory clearing, blitter-drawn boot animation), which cut
the m68k boot to the insert-disk screen from roughly 25-30 s to under 10 s
and shorten every AROS-booted golden probe run in CI (tests/probe_golden.rs),
the boot-animation rendering fix of pull request 848
(https://github.com/aros-development-team/AROS/pull/848: reverts an unsafe
OCS rollover display change in the amigavideo driver), the m68k
Workbench/console rendering speedups of pull request 844, and the fix for
issue 849 (https://github.com/aros-development-team/AROS/issues/849,
commit 747405ba10): the early-startup Boot Options page formatted its
device list with a 64-bit UQUAD block count under a 32-bit `%d` specifier,
so every following argument read from the wrong varargs offset and the Exec
Bootstrap Task crashed on machines with RDB drives attached.

## Building the bundled ROM

Build on Linux in a fresh build directory. The AROS crosstools do not
build cleanly on macOS. To use the source revision shipped here, run

    git clone https://github.com/CopperlineHQ/AROS_ROM.git
    cd AROS_ROM
    git checkout --detach afa478e0f56951cf792778947765be6b40186d74
    git submodule update --init --recursive
    mkdir ../build && cd ../build
    ../AROS_ROM/configure --target=amiga-m68k    # needs python3-mako and python3-yaml
    make kernel-link-amiga-m68k
    # ROMs land in bin/amiga-m68k/gen/boot/aros-amiga-m68k-{rom,ext}.bin

Installing new images here also means pinning their SHA-256 digests in
`tools/performance/baseline.json` (`rom_sha256`): the AROS performance gate
boots both its baseline and candidate binaries on these images and refuses
to run against unpinned ones.

Reconfiguring a fresh build directory against an existing crosstools tree
avoids rebuilding the cross compiler and avoids the stale generated
headers an incremental build across commits leaves behind:

    ../AROS_ROM/configure --target=amiga-m68k --with-aros-toolchain=yes \
        --with-aros-toolchain-install=<old build>/bin/linux-<arch>/tools/crosstools
    cp -a <old build>/bin/Sources/. bin/Sources/   # skip the source downloads

Both files must be exactly 524288 bytes (512 KiB). The ROM embeds the
build date and Git origin URL, so building the same revision on another
date or from a different clone URL can change the checksums. Refresh
`LICENSE` and `ACKNOWLEDGEMENTS` from the same source tree.
