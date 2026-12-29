# Peripherals and expansion

## Zorro autoconfig (`zorro.rs`)

The `ZorroChain` implements the Zorro II/III autoconfig protocol --
nibble-encoded config ROMs in the `$E80000` window, base-address
assignment, shut-up, chain advance, and power-on reset. Boards are
described by data (`BoardSpec`) rather than a trait; the built-in fast and
Z3 RAM options and user `[[zorro]]` metadata boards all build the same
specs, and functional boards add a `ZorroDevice` behind theirs. The
user-facing guide, including the list of built-in boards, the metadata file
format, the WASM plugin ABI, and the autoconfig walk-through, is
[](../zorro).

## Fat Gary and Ramsey (`gary.rs`, `ramsey.rs`)

The A3000 and A4000 profiles fit the big-box motherboard pair: Fat Gary,
the bus controller, and Ramsey, the memory controller. Both answer in the
`$DE0000` page Gary decodes, with an address decode cruder than a register
map suggests: only the byte lane and two address bits matter (lanes 0-2
are Gary's, lane 3 is Ramsey's), and the whole layout repeats every `$100`
to the end of the page, so every register is mirrored many times over --
the Ramsey version register Kickstart reads at `$DE0043` answers equally
at `$DE0047` or `$DE0143`. Diagnostic tools reading addresses that look
like nothing in particular are reading a mirror.

Gary's three registers are single read/write bits in bit 7: TIMEOUT
(`$DE0000`, whether an unanswered bus cycle produces BERR or DSACK), TOENB
(`$DE0001`, timeout enable), and COLDBOOT (`$DE0002`, the power-up flag).
Bus timeouts are not modelled -- an unanswered cycle floats -- so TIMEOUT
and TOENB only store and read back. The read/write COLDBOOT bit is what
identification tools use to detect a Fat Gary, and without one they never
go looking for the Ramsey behind it. COLDBOOT also steers Kickstart's reset
path: early in every reset Kickstart tests it and then clears it, and
finding it set, it clears `$4` and cold-starts, discarding everything a warm
reboot keeps (KickTag/KickMem residents, the capture vectors, a recoverable
RAM disk, and the Kickstart 3.2 boot menu's boot-device choice, which
crosses a `ColdReboot()`). Only a power cycle sets it: the /RESET line from
the keyboard or the CPU RESET instruction clears the timeout registers but
leaves COLDBOOT as the OS last wrote it.

Ramsey drives the motherboard fast RAM (`[memory] motherboard`): a 32-bit
local bank ending at `$08000000` and growing downward, so a full 16 MiB
reaches `$07000000`. Its two byte-wide registers sit on lane 3: the
control register at `$DE0003` (refresh rate, page/burst/skip modes, DRAM
geometry) and the read-only version register at `$DE0043` -- `$0D` for
the A3000's Ramsey-04, `$0F` for the A4000's Ramsey-07, a distinction
that matters because the two parts disagree about control bit 4
(Ramsey-04 DRAM width versus Ramsey-07 cycle-skip mode). Every bit has a
power-up default: page, burst and wrap off, the depth bit from the board's
RSIZE jumper (taken to match the fitted RAM), the Ramsey-04 width bit set,
and the refresh rate from the RSPEED input, which selects 238 clocks on a
25 MHz board. Only a power cycle reloads them. The /RESET line does not
reach the register, so a warm reboot starts in whatever mode the last
session left. A control write takes effect at
the next refresh: until then Ramsey keeps the previous refresh rate and
page, burst and skip modes. The register reads back the written byte
immediately. Commodore's specification says the value cannot be read back
before that refresh, but detection code such as SysInfo's writes a mode
and reads it back on the next instruction with no retry, and would report
no Ramsey (and skip its Gary probe) on most boots under that rule.
Kickstart spins until it reads its value back, so it works either way.
The read-back delay has not been measured on a board. The rate field
selects 154, 238 or 380 board clocks between refreshes, or disables
refresh. When software restarts a stopped counter, Copperline schedules
the first edge one newly selected interval later.

In precise mode a stock 25 MHz motherboard access costs five board clocks,
or four with Ramsey-07 cycle skip. Page mode models static-column DRAM. An
open row costs three clocks to access and a switch to another row costs
seven. Refresh closes the row. A cache burst adds two clocks per following
longword. WRAP permits a burst to continue at the beginning of the same
16-byte line. These timings apply to the physical Ramsey aperture, down to
`$07000000`. JIT retains its ideal accelerator-memory timing. [Commodore Ramsey specification](https://github.com/nonarkitten/amiga_replacement_project/blob/143ad5f1b5acae093ea66186e832a8ab4fb1bc0f/ramsey/390541-0x_Ramsey_specification.pdf)

Fat Gary also drives the motherboard interrupt-enable input on U701. A
write to bit 15 at `$DF809A` gates the chipset IPL lines at the CPU. The
specification places the latch at that offset of the four 4 KiB pages
`$DF8000`-`$DFBFFF`, but the part has no A2-A11 pins, so it cannot tell one
offset from another: every write cycle in the range loads the latch from
D31, the one data line Gary sees. The range is a 16-bit port, so that is
the top bit of the byte on the upper data strobe. A long write runs two
cycles and the second decides. A lone byte at an odd address is on the
lower strobe and leaves the latch alone. Reset enables interrupts at this
gate. Paula keeps
its INTENA and INTREQ latches throughout, so re-enabling the gate exposes
any request still pending. [Commodore Fat Gary specification](https://github.com/nonarkitten/amiga_replacement_project/blob/143ad5f1b5acae093ea66186e832a8ab4fb1bc0f/FatGary/390540-02_FatGary_specification.pdf)

Fat Gary times the ROM cycle itself and ends it with `*STERM`. Two board
jumpers on its ROMJP1 and ROMJP0 inputs select 5, 6, 7 or 8 CPU clocks; the
access time the ROMs are allowed is one clock less, 160 to 280 ns at 25 MHz.
The 25 MHz A3000 boards ship with J151 and J152 both at 1-2, eight clocks:
the system ROMs need 250 ns, and 280 ns is the only 25 MHz setting that
covers it. The A4000 ships with J151 at 1-2, six clocks (200 ns). The ROM
is a 32-bit port, so one cycle delivers an aligned longword whatever the
operand size, an operand across two longwords takes two cycles, and the
second opcode word of a longword the CPU has just fetched costs none. In
precise mode a ROM read is billed that way on both profiles; other boards
keep the generic external cycle of four CPU clocks a word, and JIT bills
ROM nothing. The CIA cycle on these boards (Fat Gary shortens ECLK's high
time during a CIA access) is not modelled: it still follows the 68000 E
clock rule. Golden probe `fatgary-romcycle`.

Gary ends a chip RAM cycle with both DSACKs and a register cycle with DSACK1
alone. Chip RAM is therefore a 32-bit port for the CPU on both boards, the
A3000 with its 16-bit ECS Agnus included, and the registers a 16-bit one
([Chip-bus arbitration](timing.md#chip-bus-arbitration)). [Commodore Fat Gary specification](https://github.com/nonarkitten/amiga_replacement_project/blob/143ad5f1b5acae093ea66186e832a8ab4fb1bc0f/FatGary/390540-02_FatGary_specification.pdf)

Beyond Ramsey's four banks the big-box memory map reserves
`$04000000`-`$06FFFFFF` for motherboard RAM expansion; on the A4000
profile the bank keeps growing downward through it, up to 64 MiB at
`$04000000`, still sized by Kickstart's top-down probe (the control
register keeps describing the fully populated 1Mx4 geometry -- it has
no way to say more). The complementary `[memory] accelerator` bank
models CPU-slot local RAM: it starts at `$08000000` and grows upward
through the coprocessor-slot space, up to 128 MiB at `$10000000` where
Zorro III space begins, gated only on a 32-bit CPU
(`memory::Memory::accel_ram`).

## Gayle IDE (`gayle.rs`)

A600/A1200 machines get the Gayle gate array: the ID register at
`$DE1000`, the IDE interface at `$DA0000`, and the IDE interrupt and
status bits. The task file has a 4-byte stride, with its byte registers on
the even half, and the control block is at `+$1018`. A13 is not decoded, so
both appear at `$DA0000` and again at `$DA2000`: Kickstart's `scsi.device`
uses the second image, AROS and Linux the first. The drives, task file, and
command engine are the shared ATA core in `ata.rs`, over the shared drive
backend described below; on an untimed drive PIO transfers complete
synchronously within
the access, and a drive with period mechanics holds BSY until its
mechanism has the data (see "Drive mechanics" below). A timed drive's
INTRQ can rise from the bus tick rather than a register access, so Gayle
latches the edge into `$DA9000` there too. Gayle
byte-swaps the IDE bus, so IDENTIFY data words are low-byte-first while
sector data passes through untouched -- Kickstart 3.1 expects exactly
this. The absent-slave behaviour follows the WinUAE-verified model so
device scans terminate correctly.

When an ATA disk attaches, `AtaDrive::default_geometry` inspects the image's
RDB header (`HardDriveImage::rdb_physical_geometry`) for valid ATA-addressable
CHS geometry (1-16 heads, 1-255 sectors per track, cylinders fitting within
the image) and falls back to 16 heads x 32 sectors per track when none is
present.

### Gayle PCMCIA slot (`gayle.rs`, `pcmcia.rs`)

Gayle's PCMCIA side is modelled from the Commodore register map as
captured by Linux's `amigayle.h` (disassembled from card.resource) and
WinUAE's `gayle.cpp`; nothing in it is keyed to a driver.

Registers, all on the even byte of their A12 page:

| Address | Register | Model |
|---|---|---|
| `$DA8000` | card status | read: the slot pins -- CCDET (bit 6), BVD1/SC (5), BVD2/DA (4), WR (3), BSY/IRQ (2) -- OR-ed with the bits last written, plus live IDE INTRQ on bit 7. An empty socket reads with every pin bit clear. Write: bit 0 DIS disables the slot (the windows unmap and the pins read as an empty socket; both edges latch a card-detect change), bit 1 DAEN, and bits 7-2 read back as written (card.resource's `CardMiscControl` write-protect override lands on bit 3) |
| `$DA9000` | interrupt change | a latch per pin, set whenever the sampled pin differs from the last value shown (an insertion or removal latches every pin that moved); the IDE bit is the INTRQ edge; BSY/IRQ is also re-latched while the pin stays high, since IREQ# is a level. Write-to-clear with AND semantics, except bits 1:0 (RESET, BERR from the preliminary datasheet) which are set by writing them: both together reset the card's configuration, RESET alone reboots the machine on the next card-detect change (BERR alone is logged, not modelled) |
| `$DAA000` | interrupt enable | bits 7-2 admit the matching latches; bit 1 BVD_LEV and bit 0 BSY_LEV pick INT6 over INT2 for the battery and busy/IRQ sources |
| `$DAB000` | config | programming voltage (bits 1-0) and access speed (bits 3-2), stored, four bits readable |

Routing: IDE and WR changes drive INT2 (PORTS); card detect always drives
INT6 (EXTER); BVD1/BVD2 and BSY/IRQ follow their level bits. Both lines are
levels into Paula, re-asserted each tick while a latched, enabled source
stands. The bus re-samples the pins after every insert, eject, and card
access (`Bus::pcmcia_sync_pins`), which is how a CF card's IREQ# reaches the
status register.

Address windows, decoded by the CPU after the plain-memory regions so an
autoconfigured Zorro II RAM board always wins the address:

| Window | Cycle |
|---|---|
| `$600000`-`$9FFFFF` | common memory (4 MiB) |
| `$A00000`-`$A1FFFF` | attribute memory: the CIS on even bytes (odd bytes mirror), a CF card's configuration registers at `$200`-`$206` |
| `$A20000`-`$A2FFFF` | I/O, 16-bit and even 8-bit registers |
| `$A30000`-`$A3FFFF` | I/O, odd 8-bit registers (A0 forced high: `$A30000+2n` is register `2n+1`) |
| `$A40000`-`$A7FFFF` | card reset: a write asserts RESET (a CF card drops its configuration and resets its ATA function), a read releases it |

Gayle cross-wires the byte lanes, so a byte at card address N is the byte at
CPU address N and a 16-bit register reads with its bytes exchanged -- the
same convention as the Gayle IDE data port, which is why the CF card drives
the shared `ata.rs` engine unchanged (IDENTIFY words arrive swapped, sector
data in natural order).

**The fast-RAM rule.** The common window is Zorro II space. Fast RAM
autoconfigures from `$200000`, so more than 4 MiB reaches `$600000`;
`Config::pcmcia_slot_shadowed` decides this at machine build, the emulator
warns, and `Gayle::set_slot_shadowed` makes the slot read as empty and
decode nothing, as on a real A1200 with an 8 MiB Zorro II expansion. Other
Zorro II RAM that lands in the window shadows it at the decode level by
construction (autoconfig RAM is classified before the slot).

**CompactFlash card** (`pcmcia::CfCard`): one `AtaBus` with the drive in
slot 0 behind the CF register layout. The Configuration Option Register
(attribute `$200`) selects it: index 0 (power-on) memory-mapped, with the
16-byte task-file block at the start of every 2 KiB of common memory and
`$400`-`$7FF` a window on the data register; index 1 contiguous I/O (A3-A0
decoded); index 2/3 PC primary/secondary I/O (`$1F0`/`$3F6`, `$170`/`$376`).
Block offsets 8/9 repeat the data register, `$D` error/feature, `$E`
alternate status/device control. In an I/O configuration the registers
leave common memory, and INTRQ (masked by nIEN) drives the BSY/IRQ pin.
COR bit 7 is a soft reset. The CIS is the CF specification's example
layout (device, JEDEC, VERS_1, FUNCID fixed disk, FUNCE ATA, CONFIG at
`$200` with last index 3, one CFTABLE_ENTRY per index). Pins: CCDET, BVD1,
BVD2 (STSCHG#/SPKR inactive), WR (CF cards are never write-protected).

**SRAM card** (`pcmcia::SramCard`): up to 4 MiB of RAM in the common window
(undecoded beyond its size), a CIS built the way WinUAE established
card.resource needs -- CISTPL_DEVICE (DTYPE_SRAM, 100 ns, WPS from the
switch, the size in the tuple's unit-count/unit-size encoding, hence the
size rule in the configuration guide), DEVICEGEO, VERS_1, FUNCID memory,
MANFID -- and pins CCDET, BVD1, BVD2 (battery good), WR from the switch.
Kickstart adds a card present at boot as credit-card RAM. A backing file
is written back about once an emulated second when dirty, on eject, and
on drop; the RAM itself travels inside save states.

The card lives in `Bus::pcmcia` (its own `PCMC` state chunk); Gayle holds
only the register file, the sampled pins, and the slot flags. Runtime
insert and eject (`Bus::pcmcia_insert`/`pcmcia_eject`, the window's PCMCIA
Card menu, the `pcmcia.*` control-protocol methods) go through the same
pin sampling as a boot-time card, so the guest sees a real card-detect
change.

Observed on Kickstart 3.1 (40.068, A1200) through the control protocol:
with a 2 MiB SRAM card present at boot, exec's MemList gains a header at
`$600200` (card.resource adds the card as credit-card RAM, keeping the
first `$200` bytes for the card's own header) and card.resource writes
`$DA9000` with the RESET bit set -- which is why a real A600/A1200 reboots
when a memory card is pulled, and why `pcmcia.eject` on that machine
resets it. A CF card hot-inserted afterwards has its four latched changes
(CCDET/BVD1/BVD2/WR) acknowledged by the ROM's INT6 handler within a
second, and an empty socket reading all-zero pins boots cleanly. Register
semantics and CIS layouts were cross-checked against WinUAE's model. The
tests cover the register file in `gayle.rs` (status/change/enable/config
bits, INT2/INT6 routing, DIS, RESET/BERR, shadowing), the card in
`pcmcia.rs` (window decode, CIS, SRAM size encoding, backing file), and
the machine in `bus/tests.rs` (CF task-file mapping per configuration,
IREQ# to INT2, reset register, eject to INT6, SRAM window, shadowing).

Either IDE drive slot may instead be an ATAPI CD-ROM (a
`.cue`/`.iso`/`.nrg`/`.chd` image): `ata.rs`'s task-file engine drives the
PACKET (0xA0) command,
handing 12-byte CDBs to the same bus-agnostic SCSI-2 CD-ROM command engine
(`scsi/cd.rs`'s `ScsiCdRom`) the `[scsi]` host adapters use, so the read
family, TOC/sub-channel queries, mode pages, and CD-DA playback all behave
identically over ATAPI PACKET or a WD33C93 SCSI bus. The one difference is
how the medium-change unit attention clears. On a SCSI bus it is reported
once, and the next command clears it and executes (SCSI-2 7.9). Over ATAPI
it persists, failing every command except INQUIRY and REQUEST SENSE, until
REQUEST SENSE reports it (SFF-8020 9.6). Other sense data is lost on both
buses if the next command is not REQUEST SENSE.

## A4000 motherboard IDE (`ide_a4000.rs`)

The A4000 profile decodes the same ATA task file (`ata.rs`) at `$DD2020`
with no gate array in front of it -- the layout Kickstart's own
`scsi.device` probes, with the Gayle-style 4-byte register stride, the
control block one A12 page up at `$DD3038`, and an interrupt status byte
at `$DD3020` whose bit 7 is the drive's INTRQ. Unlike Gayle there is no
interrupt-change latch: INTRQ feeds INT2 directly and the driver drops it
by reading the status register. Drives come from the same `[ide]`
section as Gayle machines, ATAPI CD-ROMs included -- same `ata.rs` engine,
same PACKET protocol.

## SCSI controllers (`a2091.rs`, `a4091.rs`, `sdmac.rs`, `scsi.rs`)

The `[scsi]` option attaches one of three host adapters, selected by its
`controller` key: the Zorro II A2091 (`"a2091"`, the default), the Zorro
III A4091 (`"a4091"`), or the A3000's motherboard Super DMAC (`"a3000"`,
the default on a machine that has one). All three drive the same SCSI-2
target layer in `scsi.rs`.

### A2091 (`a2091.rs`)

The A2091 is a Zorro II device board pairing the Commodore DMAC (rev 02
modelled) with a WD33C93A SBIC, plus the board's autoboot ROM whose
`scsi.device` drives them. The autoconfig identity comes from the DMAC --
Commodore West Chester (514), product 3, `ERTF_DIAGVALID` with
`er_InitDiagVec` pointing at `$2000` -- while the ROM supplies the
DiagArea and the driver. Copperline defaults to its bundled clean-room
open ROM (`a2091-rom/`); `rom`/`rom_odd` override it with merged or split
EPROM dumps (interleaved U13-first).

Board window layout: ISTR `$40`, CNTR `$42`, WTC `$80/$82`, ACR
`$84/$86` (low bit forced even), DAWR `$8E`, the WD33C93 SASR/auxiliary
status at `$90/$91` and data port at `$92/$93`, the ST_DMA/SP_DMA/CINT/
FLUSH strobes at `$E0/$E2/$E4/$E8` (read- or write-triggered), and the
boot ROM repeating from `$2000` to the end of the 64K window. Unpopulated
decode below the ROM reads as floating bus (`$FF`): the boot ROM's drive
probe ANDs the A590 XT-interface bytes at `$A1/$A3/$A5/$A7` and only
takes the SCSI-only path when they all read `$FF` -- zeros wedge it
polling a phantom XT drive.

The WD33C93A model covers both ways drivers run the bus, verified against
the real 7.0 boot ROM booting a Workbench install end-to-end:

- the **Select-and-Transfer** combination command (full transaction in
  one command, status byte landing in the Target LUN register, CSR
  `$16` then the `$85` disconnect interrupt), including the short-data
  pause (`$4B`, command phase `$46`) and resume that real targets force
  on MODE SENSE-style reads; and
- the **manual path** the 7.0 ROM uses: Select-with-ATN posting CSR
  `$11` then service-required `$88|phase`, identify message and CDB via
  Transfer Info (with the single-byte-transfer modifier), phase-qualified
  completions (`CSR_XFER_DONE | next phase`), message-in pausing with
  `$20` until Negate ACK releases the target to disconnect.

Data phases run through the DMAC handshake (a word per DMAC cycle into
chip, slow, or Zorro RAM with the 24-bit ACR auto-incrementing) or
through the PIO data register with DBR. On an untimed target, like the
untimed Gayle model, transfers complete within the access. A target with
drive mechanics only starts the data-in phase once its first block is in
the drive's buffer (the chip stays BSY|CIP until then), `dma_remaining`
and DBR are capped to the blocks already buffered, to the room left in
the drive's write buffer and to the profile's asynchronous SCSI rate --
always ending on a word boundary of the phase, since both DMACs move a word
per cycle -- and a write's status follows once the media (or the write
cache, unless the CDB sets FUA) has the data. The A2091 and SDMAC report
the chip's next timed event to the idle fast-forward. Completion interrupts
are delivered after a short emulated delay, and INT2 is the level `CNTR_INTEN && ISTR &
(INTS|E_INT)` fed to Paula's PORTS latch each tick. DMAC bus-master
cycles on the A2000, A3000 and A4000 take one word per expansion grant.
See [Buster and Super Buster](timing.md#buster-and-super-buster).

The bundled ROM's driver runs inquiry, sense, and mode commands with
asynchronous PIO. Sector transfers use the DMAC when the buffer address and
length are even and the whole buffer lies below 16 MiB; other transfers are
bounced through DMA-capable 24-bit Fast RAM, falling back to Chip RAM. On
Kickstart 1.3 the ROM reserves suitable free Fast RAM ranges with `AllocAbs`;
on newer Exec versions it requests `MEMF_FAST | MEMF_24BITDMA`.

Bounced disk reads alternate two buffers of up to 64 KiB. The driver starts
the next WD33C93/DMAC command before copying the previous completed buffer,
and drains that command before reusing its buffer. Memory pressure selects
a single buffer or smaller whole-sector chunks. SCSI-direct commands retain
their CDB and use one bounce buffer. On a read error, `io_Actual` includes only
chunks already copied to the caller; DMA is stopped before buffers are freed.
A DMA transfer programs the ACR, starts
the DMAC, and completes through a shared `INTB_PORTS` interrupt server that
captures command completion. The command tail drains disconnect status with
interrupts gated.

### A4091 (`a4091.rs`)

The A4091 is a Zorro III SCSI-2 controller carrying an NCR 53C710 and a
nibble-wide autoboot ROM. Within its 16M window, `$000000-$7FFFFF` is the
boot ROM presented nibble-wide (expansion.library reassembles the
DiagArea with DAC_NIBBLEWIDE, and the ROM's own relocator copies the
driver the same way), `$800000` is the 53C710 register file (only the low
6 address bits decode, so it mirrors across the window -- the driver
relies on the `+$40` shadow as a cache write-allocate workaround), and
`$8C0003` reads the DIP-switch byte (host ID, termination, negotiation
enables). A DSP write starts the 53C710's SCRIPTS processor, whose phase
engine executes the driver's SCRIPTS programs against the disk targets.
The autoconfig identity is Commodore product 84 with `er_InitDiagVec`
`$0200`. With no `rom` named, Copperline serves the open-source A4091
project's `a4091_cdfs.rom` release (`assets/a4091/`), which carries
`a4091.device` and a CD filesystem.

With a timed disk (drive mechanics) the SCRIPTS processor can stall: a
table-indirect block move the target is not ready for -- DATA IN bytes not
yet in the drive's buffer or not yet carried at the SCSI bus rate, DATA OUT
bytes beyond that rate or the room left in the drive's buffer, STATUS
before the overhead, seek or media write is done -- rewinds DSP to the move and records when it can complete, and the
board's tick resumes `run_scripts` then, exactly as the real chip waits for
the target's REQ. The live nexus (`Connection`), its timing and the stall
are part of the save state.

### A3000 Super DMAC (`sdmac.rs`)

The SDMAC is the SCSI DMA controller on the A3000 motherboard, not a
Zorro board: a register file at `$DD0000` (repeating at `$DD0100` -- the
"ALT" shadow that write-through tools use to defeat CPU write buffering)
that owns the DMA FIFO and interrupt plumbing and maps a WD33C93's
register file into a select latch and data port. It is the same layering
as the A2091 -- two front-ends onto the one `Wd33c93` core -- differing in
the register map, the ISTR bits, and a 32-bit DMA address counter
(physically in Ramsey) instead of the Zorro II DMAC's 24-bit one.
Kickstart's built-in `scsi.device` drives the pair directly, so there is
no boot ROM to configure.

### Tape drive (`scsi/tape.rs`)

A `[[tape]]` entry attaches `ScsiTarget::Tape`, a SCSI-2 sequential-access
target (peripheral type 1) that all three controllers drive like any other
target: the host adapters only see a CDB turn into a data phase and a
status.

The tape is a row of *tape files*, each closed by a filemark, followed by
end-of-data. The cartridge is a host directory with one host file per tape
file in name order (regular files and links to them; hidden files and
subdirectories are not part of the tape), or a single host file, which is a
tape holding exactly one tape file when the file exists and a blank tape
when it does not. A path with nothing at it is created as a directory
unless the configuration says `kind = "file"`. The host files hold only
data, so a `tar` archive is a tape file as it stands. The position is a
tape file number and a byte offset; the tape file after the last is
end-of-data.

The drive keeps its tape files as names inside the cartridge, never as
paths, and makes the host path of each from the configured cartridge
(`ScsiTape::file_path`). Files the guest writes are named `NNNNN.tape`, or
`~NNNNN.tape` and its like when a file already there would outrank that
(`new_file_name`): always after the last existing name, and no longer for
the thousandth file than for the first. Three things bound what a guest can
make the host do: a directory holds at most `MAX_TAPE_FILES` tape files, a
configured `capacity` bounds the data, and a single-file cartridge has room
for one tape file -- data for a second fails with VOLUME OVERFLOW and the
EOM bit as the physical end of a tape does, while further filemarks, which
only mark the end of the data again, are accepted.

Two consequences of storing bare data are part of the model rather than
accidents of it. Host files carry no record marks, so the drive's block
length decides how a tape file is blocked: a fixed block length (512 at
power-on, set by MODE SELECT) reads it as blocks of that length, and a
shorter last block is an incorrect-length block; variable-block mode
(length 0) gives each READ the bytes it asks for up to the end of the tape
file, and SPACE over blocks there counts in units of the last block moved.
And every tape file ends in a filemark whether or not the initiator wrote
one, so WRITE FILEMARKS steps to the next tape file and each further
filemark makes an empty one. Writing anywhere cuts the tape there, as
sequential-access writing does.

Exception conditions are reported as CHECK CONDITION with fixed-format
sense, the valid bit set and the residue in the information field
(requested minus done, in blocks for a fixed-block command and bytes for a
variable one, negative when a block was longer than the buffer or the
motion was backward): FILEMARK when a read or space ran into the end of a
tape file (the head ends past the filemark going forward, on its
beginning-of-tape side going backward); EOM at beginning-of-tape and on
the overflowing write; ILI for a block that is not the length asked for
(SILI suppresses the report for a short block in variable mode); and BLANK
CHECK, end-of-data detected, at EOD. UNLOAD leaves the cartridge in the
drive but not ready (LOGICAL UNIT NOT READY, INITIALIZING COMMAND
REQUIRED) until LOAD, which rewinds and re-reads the directory.

A tape with a `capacity` has an early-warning zone, its last 1/32nd (at
most 1 MiB): a write or filemark that leaves the head inside it is carried
out and reported with NO SENSE, EOM and a zero residue. A write that
reaches the end places the whole blocks that fit (a variable block is
placed whole or not at all) and reports VOLUME OVERFLOW with the residue; a
write none of which fits gets no data phase. A data phase that ends short
of the command's count is reported as ABORTED COMMAND with the residue,
after the whole blocks that did arrive are written.

The command set is TEST UNIT READY, REWIND, REQUEST SENSE, READ BLOCK
LIMITS, READ(6), WRITE(6), WRITE FILEMARKS, SPACE (blocks, filemarks,
end-of-data), INQUIRY, MODE SENSE(6)/MODE SELECT(6) with the block
descriptor and the device configuration page, RESERVE/RELEASE, ERASE,
LOAD/UNLOAD, SEND DIAGNOSTIC and PREVENT/ALLOW MEDIUM REMOVAL. Not
modelled: setmarks, partitions, READ POSITION and LOCATE, and tape motion --
every command completes at once, like a disk target without drive
mechanics.

Save states: the state holds the drive (cartridge path and kind, head
position, mode parameters, sense) and the names its tape files had, never
paths to them. `ScsiTape`'s `Deserialize` registers the cartridge with
`hostbind` (as `opened` does when the configuration attaches it), reads the
cartridge again, and reconciles: if the names differ from the saved ones or
the saved head position is not on the tape any more, it warns and moves the
head to the nearest position there is (the end of a shortened tape file,
or end-of-data); a cartridge that cannot be read at all leaves the drive
unloaded. So a changed cartridge shows at load time, not as a medium error
later, and nothing in a state can make the drive touch a file outside its
cartridge. The cartridge's contents are not part of the state, and host
writes are not undone by loading one, as with a hard-disk image.
`guest/tape-test` drives the target through
`scsi.device` end to end (`tests/scsi_tape.rs`).

### Shared drive backend

All IDE (Gayle, A4000, lide, PCMCIA CompactFlash), SCSI, copperhf, and
SF2000 SD drives share the `harddrive.rs` sector backend:
raw HDF images, bare partition hardfiles wrapped in a synthesized RDB
(bootable `DHn` named after the unit), gzip-compressed hardfiles (`.hdz`,
sniffed by gzip magic and unpacked by `gzip.rs` into memory at open time
because deflate has no random access, which is what makes their writes
session-only), CHD and VHD hard-disk images (below), and host directories built
into in-memory FFS or OFS volumes by
`dirfs.rs` (FFS by default; `filesystem = "ofs"` on the drive picks OFS,
the one every Kickstart from 1.2 onward can read with no guest-side
setup -- FFS needs a handler loaded from disk or an RDB `FileSystemHeader`
chain, neither of which Copperline bundles). The volume label defaults to
the directory name, or a `name` override configured on the drive. Entries
carry their host files' mtimes, but the root block's dates (root change,
disk change, creation) are the AmigaDOS epoch, never the host clock: with
no battery clock the OS sets its system time from the boot volume's date,
so a build-time wall-clock stamp started the guest clock at a different
moment on every run, the same leak the `[[filesys]]` volume node had
(below). `dirfs.rs` reads no clock at all, so the floppy image
`copperline-ctl exe2adf` writes through the same builder is dated the same
way; only `build_image_at`, which portable frontends use to stamp every
entry and the root with one caller-chosen date, overrides it
(`undated_volume_root_is_the_amigados_epoch_not_the_host_clock`). The
SCSI-2 disk target in `scsi.rs` answers INQUIRY, REQUEST SENSE, MODE
SENSE(6)/(10) (pages 3 and 4, or all), MODE SELECT, READ CAPACITY(10)/(16),
READ/WRITE(6)/(10)/(12)/(16), VERIFY, SYNCHRONIZE CACHE, READ DEFECT DATA,
and the no-op housekeeping commands (TEST UNIT READY, SEEK, START STOP,
RESERVE/RELEASE, FORMAT UNIT, and the like), with sense state kept per
target.

`HardDriveImage::write_protected` says whether the backing refuses writes
(a CHD with no overlay, a read-only netplay session copy, a host disk
attached read-only); a refused write comes back `PermissionDenied`, which
the SCSI target reports as DATA PROTECT / WRITE PROTECTED (and shows as
the WP bit in the MODE SENSE header), copperhf as `TDERR_WriteProt` with
`CHF_UNIT_RDONLY`/`TD_PROTSTATUS` set, and the ATA core as an aborted
command (ATA has no write-protect status). The filesystem turns those into
its own write-protect error instead of a disk fault.

### Drive mechanics (`harddrive/mechanics.rs`, `harddrive/profiles.rs`)

A hard disk may carry `DriveMechanics` (`timing` in the config; `None`,
the default, is the instant drive). The model is pure arithmetic on the
device clock -- colour clocks accumulated from the controller's ticks --
and the request stream:

- **Command overhead**, from the profile.
- **Seek**: `t2t + (full - t2t) * d^p`, with `d` the distance as a fraction
  of the stroke and `p` chosen so the mean over random seeks equals the
  datasheet average (`p = (sqrt(1 + 8/k) - 3) / 2`,
  `k = (avg - t2t) / (full - t2t)`). A head switch on the same cylinder
  costs the profile's head-switch time.
- **Rotation**: the platter angle is `(now - spindle_ready) mod rev`, so the
  wait for a sector is exact rather than averaged.
- **Media**: each zone keeps its native sectors per track; the image's LBA
  space is shared between the zones in proportion to their native capacity,
  so any image size runs at the drive's rates and seek distances scale onto
  the real stroke. Track and cylinder skew (published, or the head-switch
  and track-to-track times rounded up to whole sectors) make sequential
  transfers across track boundaries cost what they did.
- **Read-ahead**: after a read the head keeps reading into the buffer, up to
  the profile's prefetch limit. A later request in that stream is served
  from it; a profile with `partial_hits = false` takes only complete hits.
- **Writes** pass through the buffer: a block is accepted while there is
  room, and on a write-cache drive the command completes before the data
  reaches the platter, with the mechanism busy until it does. Sectors still
  on their way keep their buffer space into the next command, so a
  following write waits for room.
- **Spin-up, standby and idle head park**, for the drives whose manuals
  describe them.

Only `+ - * /` and `sqrt` are used on floating point (no `powf`; a power
is built from repeated square roots), so every platform computes the same
times. Netplay bundles carry each slot's resolved profile, and save states
carry the whole mechanism.

The ATA engine (`ata.rs`) asks the mechanics for every sector's ready time
when a READ is issued and offers each DRQ block when its last sector is in
the buffer, holding BSY until then; a WRITE takes blocks (its first one
included) while the buffer has room and completes when the media (or, with write cache, the buffer)
has the data. A pending step's due time caps the emulator's STOP-state
idle fast-forward (`Bus::storage_deadlines`, part of the CPU's event
horizon), so a guest waiting on
the disk interrupt is woken on time. A drive spinning up from power-on
(`spin_up`) reads back BSY alone and ignores commands; SEEK, IDLE/STANDBY
(immediate or with the timer, which `DriveMechanics::set_standby_timer`
applies) and CHECK POWER MODE are implemented on timed drives only, so an
untimed drive keeps aborting them exactly as before. The SCSI disk target
answers NOT READY / becoming ready (02/04/01) while spinning up, except to
INQUIRY, REQUEST SENSE and START STOP UNIT, which spins a timed drive down
and up. Commands that need neither spindle nor heads (INQUIRY, REQUEST
SENSE, mode pages, capacity, any error status) answer after the controller
overhead alone, without waiting for a spindle coming up to speed or
starting a stopped one; SYNCHRONIZE CACHE reports once the mechanism has
finished writing, and a WRITE with FUA (or a WRITE AND VERIFY) reports
from the media even on a write-cache drive.

An image no larger than the profile's drive lies on its outer cylinders
like a partition at the start of the disk, so seeks between its cylinders
are real cylinder distances; a larger image is shared between the zones in
proportion to their capacity with more cylinders than the drive has, and
seek distances scale onto the real stroke. Stretching a small image across
the whole stroke instead would put adjacent image cylinders several
physical cylinders apart and lose a revolution at every cylinder crossing,
which the cylinder skew cannot cover.

The drive controllers latch read/write activity, which the bus drains to
light the status-bar HDD LED; the LED holds for a short minimum period so
brief accesses stay visible. Gayle (including a CompactFlash card in the
PCMCIA slot), the A4000 IDE, the A2091, the SDMAC, the lide-compatible
board, copperhf, and the SF2000 SD controller report activity, and the
services board and the A2065 blink the same LED for host-filesystem
packets and network traffic. The A4091 shows the LED but does not latch
activity into it yet.

#### Host block devices (`blockdev/`)

`[[host_disk]]` (`--host-disk`, `--host-disk-read-only`) puts a whole
physical disk behind a drive slot in place of an image: an IDE or lide
channel, a SCSI unit, or the PCMCIA slot as a CompactFlash card (see
[](../guide/host-disks)). `blockdev/` enumerates the host's disks without
opening them and classifies the disk the host runs from as a system disk,
which is never offered for attachment (`--list-disks` names it but marks it
unusable) and never opened. The platform backend (`linux.rs`,
`macos.rs`, `windows.rs`) obtains the raw-media privilege through the
system's own prompt and translates between the guest's 512-byte sectors
and the medium's native block size. Nothing synthesizes an RDB over a
physical disk: it must carry its own.

The medium's contents are not machine state. A save state records the
device name, its hardware fingerprint, and whether it was writable; a load
decodes the whole state first and only then reopens the disk
(`HardDriveImage::materialize_host_disk`), matching it by fingerprint so a
renamed device is still found and a missing or ambiguous one is refused.

#### CHD hard-disk images (`harddrive/chd.rs`)

A hard-disk CHD -- MAME's compressed container as `chdman createhd` writes
it from an HDF: compressed hunks of whole 512-byte sectors and one `GDDD`
metadata entry, `CYLS:401,HEADS:16,SECS:32,BPS:512.` -- is read through
the same `chd` crate as the CD backend in `cdrom/chd.rs`, with the same
raw-header pre-validation (the crate sizes its hunk map and codec buffers
straight from the header's words with no v5 bounds checks, so a hostile
124-byte header is refused before it reaches the allocator) and the same
single-hunk decompression cache; the sector arithmetic is LBA to
hunk/offset with no track layout. The header's logical size fixes the
sector count; `GDDD` is parsed only to insist on 512-byte sectors, and CD
track tags make the open fail with "attach it as a CD image". The
`MComprHD` magic is sniffed by content like the gzip one, so the file's
name is irrelevant to the open. Delta CHDs (a parent SHA-1 in the header)
are refused: nothing about the convert-your-own-HDF use case needs them.

`harddrive::chd::media_kind` classifies a `.chd` for the configuration
(`config::is_cd_image_path`), the launcher, and the window's drop handler
by walking only the header and the metadata chain -- never the hunk map --
so the launcher can ask about a path on every redraw; `is_hard_disk_chd`
caches the verdict against the file's size and mtime. A `.chd` that cannot
be read keeps its traditional reading as a CD image, so the open that
follows reports the real problem.

The `chd` crate is read-only and nothing rewrites compressed hunks in
place (MAME writes only uncompressed CHDs, which forfeit the compression
that is the point), so guest writes go to a **copy-on-write overlay
sidecar**, `<image>.wov`, created beside the image on first attach. A read
checks the overlay index before decompressing; a write lands in the
overlay only, and the CHD is never opened for writing. The format:

```text
offset  size  field
0       8     magic "CLWOV001"
8       4     sector size, u32 little-endian (512)
12      8     image sectors, u64 little-endian (the CHD's logical size / 512)
20      20    the CHD header's SHA-1, so an overlay is refused on any other image
40      8     reserved, zero
48      ...   records: u64 LE LBA, then the sector's 512 bytes, repeated
```

Records are an append-only log: every write adds one, and the scan at open
rebuilds the LBA-to-record index so that the last record for a sector
wins. Nothing is ever overwritten in place, which is what makes the
recovery rule hold: a record cut short by a crash is dropped at the next
open, leaving the sector's previous record (or the CHD itself) in force,
whereas overwriting a record would leave a full-length one holding half of
each version that a scan could not tell from a sound one. Rewriting the
same sector therefore leaves superseded records behind, so an open whose
live records account for less than half the file rewrites it compacted,
through the same temporary-file-and-rename the state restore uses. Every
write reaches the file as it happens (the `File` is unbuffered), which is
the eject/exit flush. An overlay that names another image (SHA-1, sector
count) or is not one at all is left alone and the disk attaches
write-protected, as it does when the sidecar cannot be created; deleting
the `.wov` returns the disk to the pristine image. A netplay session copy
decompresses the whole image into memory instead and never touches a
sidecar, like the gzip form.

The overlay is machine state: `HardDriveImageState` carries every
overlaid sector (`chd_overlay`), and loading a state rewrites the sidecar
to exactly that set by building a sibling file and renaming it over the
old one, so a restore that fails partway leaves the previous sidecar
intact rather than a half-written disk. A resumed run sees the disk as it
was when the state was taken -- unlike an HDF, whose file contents are deliberately not
part of the state (`docs/internals/savestate.md`).

#### VHD images (`harddrive/vhd.rs`)

Microsoft's Virtual Hard Disk container, which WinUAE creates and attaches
hardfiles in (as do Windows Disk Management, Virtual PC, VirtualBox and
`qemu-img -f vpc`), is recognized by its 512-byte `conectix` footer --
sniffed by content after the gzip and CHD checks, so a VHD named `.hdf`
opens as one and a raw image named `.vhd` opens raw. The footer's disk
type picks the layout:

- **Fixed** (type 2): the sectors from offset 0, then the footer. The
  disk is everything in front of the footer; the footer itself is neither
  readable nor writable as a sector, so a bare partition inside still
  comes to a whole number of cylinders and gets its synthesized RDB.
- **Dynamic** (type 3): a footer copy at 0, a `cxsparse` header, and a
  block allocation table of big-endian sector numbers (`0xFFFFFFFF` for a
  block not yet in the file), each block a sector bitmap padded to 512
  bytes followed by the block's data (2 MiB by default). An unallocated
  block reads as zeros and an all-zero write to one is dropped. The first
  other write appends the block where the footer was -- bitmap all ones,
  data zeroed, as qemu and WinUAE append one -- then writes the footer
  after it, and only then points the BAT entry at it, so a write cut off
  part way leaves the disk reading as it did. Reads ignore the bitmap (as
  qemu and WinUAE do); a write into a block another tool appended with its
  bit clear sets the bit, since Windows reads a clear bit as zeros. A file
  whose trailing footer was lost that way still opens from the copy at 0,
  and the next block goes past whatever was left behind.
- **Differencing** (type 4) is refused with a pointer to merging it into
  its parent; the parent is named by a Windows path.

The header is validated before anything is sized from it: the disk at most
2 TiB, the block size a power of two up to 256 MiB, the table no larger
than 4 Mi entries and inside the file, and no allocated block overlapping
the footer copy, header or table. Footer and header checksums are checked
but a mismatch only warns. Guest writes go straight into the file, so a
save state reopens a VHD by path exactly as it does an HDF, and a netplay
session copy reads the virtual disk whole into memory. As with an HDF the
file is the authority: a block's place never changes once it has one, so a
handle reads again any BAT entry it last saw unallocated and takes the
append position from the file's current end, and reads and sets a bitmap
byte on the file rather than from a cached copy. Two handles on one image
-- a save state reopened beside the machine that took it -- therefore see
each other's writes and never append over each other.

(whdload-from-memory)=
### WHDLoad from memory (`whdload/memory.rs`)

The desktop version unpacks a WHDLoad package into host directories and
mounts them live. The browser version has no directories, so `Game` builds
the package into an FFS volume (`dirfs::build_image_from_entries`) and puts
it on the A1200's IDE port as the slave drive, never booted from. The master
is the generated boot volume, with WHDLoad, the Kickstart images and the
`S/Startup-Sequence`.

Both are session disks (`harddrive/session.rs`): an immutable base, known by
its SHA-256, and the sectors written since. The game's saves are the written
sectors of its disk, kept under the digest of the base. The digest therefore
has to come out the same whenever the package is opened: files are sorted,
every date is 1 January 2000, and the volume's size, file system and 4 MiB
of free space are part of the format. A unit test pins the digest of a
fixture, because a change to any of these orphans everyone's saves.

These disks also carry their base into save states, unlike the netplay ones,
whose peer has the image already. A state then needs nothing else to resume,
at the cost of about the package's size.

WHDLoad runs with `NoWriteCache`. By default it holds what a game writes in
memory until the player quits the game, and a page is closed without that.

## lide.device-compatible Zorro II IDE (`ide_zorro.rs`)

`[lide]` attaches a Zorro II IDE board compatible with LIV2's
actively-maintained open-source `lide.device`, in three AutoConfig
personalities selected by `board`: **RIPPLE** (mfg `0x144A`/product 7, two
ATA channels), **RIDE** (mfg `0x144A`/product 9, one channel, sharing
RIPPLE's ROM image and register layout), and **AT-Bus 2008** (mfg
`0x082C`/product 6, one channel, the register model shared by that board's
whole clone family). All three reuse the front-end-agnostic ATA core in
`ata.rs` (the same one Gayle and the A4000 IDE port use) and the shared
drive backend above; what is specific to the board is its address decode,
since none of the three personalities resembles Gayle's 4-byte task file.
Drive slots may be ATA hard disks, ATAPI CD-ROM images (`.cue`/`.iso`/`.nrg`
or a CD-holding `.chd`), or host disks attached with `[[host_disk]]`.

**Register decode.** Each ATA channel occupies a 4K block of the board
window, with register index `(offset >> 9) & 7` -- ATA A0-A2 are wired to
CPU A9-A11, so a register answers throughout its 512-byte slot, which is
what lets the driver bulk-transfer a sector with `movem.l`. Every register
but the 16-bit data port sits on the *upper* byte lane (even addresses,
D15-D8); the odd lane floats. RIPPLE's two channels sit at window offset
`$1000`/control `$5000` (channel 0) and `$2000`/`$6000` (channel 1) -- two
chip selects per physical connector, task file and control block, per the
RTL's own decode; RIDE and AT-Bus 2008 have one channel at `$1000`, control
block at `$2000` (so `$2C00` is the alternate-status register the driver's
channel-autodetect polls against `$1E00`). A channel with **no drives
attached at all** floats every register, not only status: `AtaBus::read_reg`
only special-cases status/alt-status for "no drive selected", so the
front-end checks `AtaBus::any_drive_attached` itself. Otherwise an empty
channel's device/head register reads a hard zero, which real `lide.device`
takes as "a device answered", and it then polls forever waiting for that
device (reproduced by booting a real `lide.rom` under RIPPLE with only
channel 0 populated; see `ide_zorro.rs`'s tests and module docs).

**ROM window and banking.** The flash is byte-wide, so a 32K bank fills 64K
of window at even addresses (stride 2; the odd lane on AT-Bus 2008, whose
`er_InitDiagVec` is `1` rather than `8` for exactly this reason). Before
the first write anywhere in the window, ROM covers the whole window (bank
selected by address bit 16 -- bank 1 being the optional CD filesystem);
that first write latches `ide_enabled`, after which ROM remains only in
the upper 64K (RIPPLE also keeps it in the low 64K wherever address bits
12 and 13 agree, which is exactly where the register blocks above are
not). The bank register is written anywhere in `$8000-$FFFF`: RIPPLE has
two banks and it is write-only; RIDE has four and reads back with
`otherram_en`/`maprom_en` on the next nibble down. AT-Bus 2008 has no latch
and no banking: its image sits on the odd lane across the whole window,
always. None of the three boards wire an interrupt line -- `lide.device`
is a purely polling driver.

A fitted board with no `rom`/`rom_bank2` named defaults to Copperline's own
bundled ROMs (`assets/lide/`, `src/config/resolve.rs`,
`resolve_bundled_lide_rom`): RIPPLE/RIDE get `lide.rom`, AT-Bus 2008 gets
its own `lide-atbus.rom`. The two are not interchangeable -- upstream links
them with different scripts (`bootrom/rom.ld` puts a 4-byte `"LIV2"` header
before the bootloader; `bootrom/atbusrom.ld` starts the bootloader at offset
0), matching the different `diag_vec` `BoardSpec::lide` already carries per
personality above (`0x0008` vs `0x0001`). `cdfs.rom` (the CD-filesystem
bank) only defaults on RIPPLE/RIDE, which have the flash banking to put it
in. `rom = ""` opts out into hardware-only mode: no DiagArea, no autoboot,
`diag_vec` absent from the `BoardSpec`, but drives still answer once a
disk-loaded driver finds them.

All three personalities have booted a real `lide.rom`/`lide-atbus.rom`
release end-to-end to a real Workbench (Kickstart 1.3 and 3.1, `--cpu
68020`): AutoConfig, the DiagArea, `lide.device` loading as a resident
module, finding an attached drive, and mounting a boot node from a real
RDB image.

AT-Bus 2008's ROM and register blocks share address space by byte lane
(ROM odd, registers even, per above), including inside the control block
at `$2000`, which is where the boot ROM's chainloader fetches its
relocatable driver payload from the odd lane. `IdeZorro::read()` therefore
checks the ROM lane before dispatching to a register block: matching the
control block first would float those reads as an unpopulated register,
and `lide.device` would never load (the machine stops at the "insert
disk" screen). RIPPLE and RIDE cannot hit this, since their ROM sits on the
even lane, clear of any register (see `ide_zorro.rs`'s tests).

## SF2000 accelerator Zorro II SD card controller (`sf2000sd.rs`, `sdcard.rs`)

`[sf2000sd]` attaches the SF2000 accelerator's SD card controller: mfg
`0x144A`/product 11 (the same manufacturer ID `lide` uses), a 64K Zorro II
I/O window over an SPI-mode SD card, register-compatible with the upstream
RTL (`sdcard.v`/`shifter.v`/`fifo.v`/`tx_cpu_buf.v`/`rx_cpu_buf.v`). Split
across two files the way `ide_zorro.rs`/`ata.rs` are: `sf2000sd.rs` is the
Zorro board (register file, ROM overlay, `ZorroDevice` impl), `sdcard.rs` is
the SD-over-SPI protocol engine, wrapping the same `HardDriveImage` sector
backend `ata.rs`/`a2091.rs` use -- an SD card image is handled exactly like
a `[lide]`/`[copperhf]` hardfile (RDB images, bare partition hardfiles with
a synthesized RDB, gzip-compressed images).

**Register decode.** The whole 64K window mirrors one 32-byte register block
(`off & 0x1F`), word-addressed: `$00` CLKDIV, `$02` SLAVE_SEL, `$04`
CARD_DET, `$06` STATUS, `$08` SHIFT_CTRL (mode + receive length), `$0A`
INTREQ, `$0C` INTENA, `$0E` INTACT, `$10`-`$1E` the TX/RX data port (byte
access: upper lane only, matching `ide_zorro.rs`'s task-file convention).
Full bit layout is in `sf2000sd.rs`'s module documentation.

**No cycle-accurate SPI timing.** `CLKDIV` paces real SCLK bit timing on
hardware; a polled register protocol has no need for that to behave
correctly (`ide_zorro.rs`'s task-file registers are likewise instant rather
than ATA-bus-timed), so it is stored/read back faithfully but never used to
delay anything -- every SPI byte-time (`SdCard::clock_byte`) resolves
synchronously. What *is* modelled faithfully is the FIFO backpressure
contract driver code loops on: the RX queue is capacity-34 (32-entry FIFO +
2-stage CPU buffer, matching the RTL); a `SHIFT_CTRL` receive request tops
it up to capacity immediately and tracks the remainder, refilling one byte
per drained read until exhausted, so STATUS's busy bit stays observably set
across any request bigger than 34 bytes.

**The `clock_byte` model.** Every SPI byte-time is bidirectional on the real
bus even though `sdcard.v`'s TX/RX/BOTH shifter "mode" is a local FPGA
buffering convenience, not a bus-level distinction: in TX mode the shifter
still receives a byte from the card each byte-time, it just discards it
instead of pushing it to the RX FIFO; in RX mode it still drives real clock
edges, it just always sends `0xFF` filler. `SdCard::clock_byte` models the
one true primitive -- advance the card's command/response state machine by
one byte, in both directions at once -- and `Sf2000Sd` calls it once per
byte-time regardless of which RTL mode is active, discarding the reply on a
TX-only byte exactly as the real shifter does.

**SD-over-SPI protocol.** `sdcard.rs` implements the command set verified
against Mike Stirling's `sd.c` (`k1208-drivers`, also used by the `spisd2`
Amiga driver): CMD0/CMD8/CMD55+ACMD41/CMD58 (the init handshake), CMD9/CMD10
(CSD/CID -- CMD9 in particular is load-bearing: without it a driver has no
way to learn capacity, and its bit layout was checked field-for-field
against `sd_parse_csd`), CMD13 (status), CMD16 (accepted no-op, block length
is always 512), CMD17/CMD24 (single-block read/write), CMD18/CMD25/CMD12
(multi-block read/write/stop -- not an edge case: any trackdisk-style
request wider than one sector takes this path, since `device.c` passes
`io_Length >> 9` straight through as the sector count), ACMD23 (its result
is never checked by the driver, so it falls through to the catch-all
"unknown command" response harmlessly), CMD59 (accepted no-op -- CRC
checking is never enforced, including on CMD0/CMD8's normally-mandatory
fixed CRC bytes, a deliberately permissive choice: friendlier for driver
bring-up than a strict card). `[[host_disk]]` passthrough is not implemented
yet. Presented throughout as a block-addressed (SDHC-style) card via
CMD8/ACMD41's HCS bit and CMD58's OCR CCS bit, so a real driver always
addresses it by block number -- matching `HardDriveImage`'s own `u64` LBA
unit directly.

CMD18's block stream and CMD25's block-accepting loop are each modelled as
their own `Activity` state in `sdcard.rs` (`StreamingRead`/`AwaitWriteToken`
with a `multi` flag) rather than as one-shot replies: the driver interleaves
these with an unknown number of per-block round trips before finally
stopping (CMD12 for a read, the `0xFD` STOP_TRAN token for a write), so the
card has to keep responding correctly for as long as the driver keeps going,
including recognizing a CMD12 frame arriving in place of the next block's
start token.

**ROM overlay.** The RTL available for this board is a development build
with no boot ROM wired up, so the mapping comes from the real firmware
instead: `spisd2`'s `bootrom/bootldr.S` and `bootrom/mungerom.py` place the
flash image on the *odd* byte lane at stride 2 -- `window[2k+1] = rom[k]`,
the even lane floats (`0xFF`) -- exactly like `ide_zorro.rs`'s AT-Bus 2008
personality, with a 32K image spanning the whole 64K window and no banking.
`bootldr.S`'s relocation code confirms the stride: it computes the driver
payload's window offset as the flash offset "times 4 (nibble-wise
DiagArea)", one factor of 2 being `mungerom.py`'s nibble-doubling of the
DiagArea/bootstrap portion (baked into the ROM file itself, reassembled by
Kickstart in software) and the other this lane stride. `er_InitDiagVec` is
`0x0001`, i.e. window offset 1 = `rom[0]`. A word read combines the two
lanes (`0xFFxx`, ROM byte low), as AT-Bus 2008 does, so word-wide copies of
the DiagArea see the real bytes; `peek_word` serves the same overlay to the
debugger without side effects. Gated the same way `ide_zorro.rs`'s
RIPPLE/RIDE personalities are: before the first write anywhere in the
window, the odd lane reads ROM and the even lane floats; that first write
latches the interface live, and from then on the whole window is the
register file, with no ROM visible anywhere (unlike RIPPLE, which keeps ROM
in part of its post-latch window). `rom` absent (or `""`) is hardware-only
mode: registers are live immediately, no autoboot. Unlike `[lide]`'s `rom`,
there is no bundled default -- this ROM is the SF2000 firmware author's, not
Copperline's to ship.

## Host filesystem service (`filesys.rs`)

`[[filesys]]` mounts export host directories as live AmigaDOS volumes
(`HOSTFS0:` ... up to 8 mounts), with no disk image in between -- distinct
from the `dirfs.rs` path above, which snapshots a directory into an
in-memory FFS or OFS volume behind a virtual drive. The guest side is a tiny
handler (see `guest/services/`) mapped into the Copperline services board
with a mount table and a hand-built DiagArea. DiagPoint only patches a
Romtag into the retained diag copy; Kickstart's cold-start resident scan
calls its rt_Init once DOS-list surgery is actually safe (doing it
straight out of raw DiagPoint context corrupts Kickstart 1.3's own boot),
and rt_Init builds one DeviceNode per mount and `AddBootNode`s it (at the
mount's configured boot priority), so DOS mounts the devices at boot. The
handler probes the library versions at runtime and falls back to the
1.3-era calls on Kickstart 1.3: `AddDosNode` for a non-boot mount, and a
hand-built BootNode `Enqueue()`d on `eb_MountList` (mirroring the
V34-era A590/A2091 boot ROM recipe) for a bootable one, so `bootpri`
boots the machine from a hostfs volume on 1.3 exactly as it does on
2.0+. V34's own boot-time handler startup carries BCPL process
parameters rather than a V36 `ACTION_STARTUP` (`dp_Arg3` is NULL; the
handler locates its unit through `dp_Arg2`'s `FileSysStartupMsg`
instead). The handler forwards every DosPacket to the host through a
doorbell register in the board's
MMIO window: writing the packet APTR to `REG_DOSPKT` services the packet
synchronously inside the register write, so `dp_Res1`/`dp_Res2` and the
result registers are filled before the next guest instruction runs. All
`ACTION_*` semantics -- reads, writes, create/rename/delete, directory
walks, protection, comments, datestamps -- are implemented host-side
against the real filesystem, with results written straight into guest
memory.

Each mount unit owns its own bank of longword registers in the window
(layout shared with the guest via `guest/services/copperline_board.h`):
`REG_MSGPORT` publishes the handler process's MsgPort while the unit is
live, and `REG_RESULT`/`REG_ARG` tell the handler what to do with the
packet it just rang in (reply it, `AddDosEntry` a host-built volume
DosList node, or exit on `ACTION_DIE`). One handler process runs per
unit against its own bank, so mounts never synchronize with each other.
The volume node's `dol_VolumeDate` is fixed per unit (the AmigaDOS epoch,
one tick apart per unit so same-named mounts stay distinct disks), never
the host clock: with no battery clock the OS sets its system time from
the boot volume's date, so a wall-clock stamp gave the guest's
timer.device a different sub-second phase on every run, and two identical
headless runs drifted apart by a few E-clock ticks
(`volume_node_date_is_fixed_per_unit_not_the_host_clock`, and the repeat
checks in `tests/hd_timing.rs`).
A single global `DIAG_DOORBELL` strobe carries the expansion-init work,
which runs before any handler process exists. That init strobe is also
where `[machine] rom_scsi_device_disable` takes effect: the board's
DiagPoint culls the ROM's `scsi.device` resident tag (`romtags.rs`),
which is why setting the flag instantiates the services board even with
no `[[filesys]]` mounts configured.

These longword registers are written with a single `move.l` in the guest
ROM/handler, but on a 68000/68010 that compiles to two word-sized bus
cycles (high word, then low word -- a real 16-bit-bus artifact the CPU
core reproduces). The board fires each doorbell (`DIAG_DOORBELL`,
`REG_DOSPKT`, `REG_MSGPORT`) on whichever write actually completes the
value -- a single 4-byte access on a 32-bit bus, or the low word of a
split pair on a 16-bit one -- reading the result back out of the already-
latched window image rather than trusting the write that triggered it.

Amiga attributes a host filesystem cannot hold live in UAE-style `.uaem`
sidecar files (read when present, written back on change, hidden from
guest listings); the delete-protection bit is honoured on
`ACTION_DELETE_OBJECT`. Filenames map between host UTF-8 and guest
Latin-1, hiding names with no Latin-1 spelling; host symlinks are
followed (the guest cannot create one, so a symlink is the host user
deliberately grafting a tree into the mount), while path escapes that a
guest could construct on its own (`..`, embedded separators) are
blocked. A `readonly` mount refuses writes with the standard
write-protection error.

### Clipboard service (`clipboard.rs`)

`[clipboard] share` fits the clipboard unit on the same services board: a
mount-table entry of its own kind (the entry's last byte) whose DOS device,
`HOSTCLIP:`, exists only so DOS starts its handler process at mount time --
the same DiagPoint/Romtag/`AddBootNode` path as a mount, on Kickstart 1.3
as on 2.0+. That process (`clipboard_main` in `guest/services/handler.c`)
answers its startup packet through a pump bank of its own
(`CLIP_REGS_OFFSET`, away from the eight mount banks so a full set of
mounts and the clipboard coexist) and refuses any other packet with
`ERROR_ACTION_NOT_KNOWN`, then becomes the bridge. It opens
`clipboard.device` unit 0 on a backing-off timer (the device is disk-based
on 1.3 and 3.1, so `DEVS:` must exist first; eight failed attempts and it
idles for good), installs a `CBD_CHANGEHOOK` hook on a V36+ device (a V34
device has no hooks: the clip is re-read every two seconds instead and
pushed only when its ID is new), and adds an `INTB_PORTS` server. Both
callbacks are assembly in `entry.s`: each runs in a foreign context (the
interrupt chain, the device's task) and only records a clip ID or
acknowledges the interrupt, then `Signal()`s the process.

Host -> guest: the host converts its text to Latin-1 with LF line ends,
bumps `CLIP_REG_HOSTGEN`, and holds the board's INT2 line
(`ZorroDevice::int2_line`, sampled by the bus like any expansion board's)
until the guest's server writes `CLIP_CTRL_IRQACK`; the line is only ever
asserted after the guest reported its server with `CLIP_CTRL_ENABLE`. The
process then pulls the text through the 4K H2G window (`CLIP_CTRL_FETCH`
with `CLIP_REG_OFFSET`; `CLIP_REG_LEN`/`CLIP_REG_TOTAL` answer) and writes
it into `clipboard.device` as `FORM FTXT { CHRS }` straight out of the
window (`io_Data` points into the board; the device advances `io_Offset`),
then reports the generation in `CLIP_REG_GUESTGEN`. Newer host text
arriving mid-transfer is promoted only at the next `FETCH` at offset 0
(`CLIP_REG_STAGEDGEN` names the text in flight), and the process loops
while `HOSTGEN` is ahead of what it wrote. Guest -> host: for a change hook
whose clip ID is not the bridge's own last write, the process `CMD_READ`s
the raw IFF stream into the G2H window chunk by chunk (`CLIP_CTRL_PUSH`),
reading until `io_Actual == 0` releases the clip, then `CLIP_CTRL_COMMIT`s;
the host parses the `FORM FTXT`, concatenates its `CHRS` chunks, and drops
anything else. The window loop (`service_clipboard`) polls the host
clipboard a few times a second while the window is focused, staging a
change by hash, and puts committed guest text on the host clipboard,
recording its hash so the poll does not stage it back. All the bridge's
registers are `move.l` stores from the guest, so they fire on the write
that completes the longword exactly as the pump doorbells do.

Determinism: the host clipboard only reaches the machine through that
windowed poll or a control-protocol `clipboard.set`, never from the board
itself, so a headless run with the unit fitted (`--clipboard`) executes
the same timeline as one without host traffic. The service's guest-visible
state (staged text, generations, the pending doorbell) is part of the
board's save state; what the host clipboard held is not.

## uaelib trap (`uaelib.rs`)

WinUAE's boot ROM ("rtarea") provides a service trap at `rtarea_base + 0xFF60`
called by guest utilities and cross-compiler templates (`uae-configuration`,
`vscode-amiga-debug` helpers `warpmode()`, `KPrintF()`, `debug_*()`). Copperline
provides a compatible ABI at `$F0FF60` (see
[Direct launching](../guide/run.md#uaelib-trap)).

- **Bus-level implementation**: Rather than hooking CPU opcodes, Copperline
  decodes a 32-byte ROM-like region in the memory map (`cpu.rs`) holding
  ordinary 68k code: a `JSR` to an internal entry followed by `RTS`, and at
  that entry `MOVE.L A7,(doorbell)`, `MOVE.L (result),D0`, `RTS`. The first
  word, `0x4EB9`, is what the vscode-amiga-debug template checks for.
  Arguments are read from the guest stack at `A7 + 8 + 4n` through the CPU
  address mask; D0 and CCR are the only modified registers.
- **Doorbell synchronization**: Longword writes to the doorbell register trigger
  synchronous processing on completion (`completes_long_reg`), latching the
  result for the subsequent read. The region is cache-inhibited.
- **Memory hierarchy**: `classify_plain_memory` decodes RAM and ROM with higher
  priority, so a CDTV extended ROM at `$F00000` covers this region.
- **Function dispatch**: Function 13 (WinUAE `ExitEmu`, `uae_quit()`) latches
  an exit request the frontend takes at the next frame boundary and ends the
  session on (exit status 0, or 3 after a failed screenshot expectation; see
  `verdict.rs`); function 82 parses `"key value"` pairs and handles
  `warp`; function 86 prints log strings to stdout and queues `event.debug`
  events; function 88 manages the resource registry, idle time accounting, and
  the 768x576 debug overlay, plus file load/save when
  `[emulation] uaelib_files = true` (confined to the `--run` program's
  directory). Unhandled functions return 0. The exit latch is host-side and,
  like the warp latch, is not carried by a save state.
- **State serialization**: Trap state, resource registries, and overlay lists
  travel in the `UAEL` save-state chunk. The memory-write debug-port queue and
  partial-word latch travel with them; older chunks default to an empty queue.

The same `UaeLib` instance serves WinUAE's write-only printf ports at `$BFFF00`
(arguments) and `$BFFF04` (format pointer), implemented in
`uaelib/debug_port.rs`. The CPU bus decodes these writes after real RAM/ROM
and before the CIA windows, and bills them as the hardware decode of those
addresses would: an E-clock cycle with neither CIA selected on a Gary board,
an unmapped write elsewhere.
Reads and neighbouring addresses keep their normal hardware decode. Word
transfers within one instruction are assembled in either order; a provisional
high-word argument is replaced by the completed longword. The instruction-fetch
boundary clears the partial-word latch so a standalone word cannot combine with
the next instruction's store. A format pointer triggers only after a longword
completes. This also works when a CDTV extended ROM covers the trap.

The formatter uses bounded guest RAM/ROM reads and formats Amiga 16/32-bit
integers in Rust, with no host variadic calls or I/O reads. It holds at most
32 arguments and limits format/output to 4096 bytes. Completed messages use
the function-86 echo, bounded console mirror, and `event.debug` queue, including
the existing suppression of speculative run-ahead output. Reset clears the
argument queue and partial-word latch. See
[Memory-mapped debug output](../guide/run.md#winuae-debug-port) for the guest ABI.

## Freezer cartridge (`cartridge.rs`)

The freezer cartridge models an Action Replay-style system monitor mapped in
memory and entered through a level-7 NMI (see
[Expansion cards](../guide/expansion.md#freezer-cartridge)).

DeMoN II decodes a 256 KiB EPROM at $A80000 and 1 MiB of SRAM at
$AC0000. The board snoops CPU writes to $DFFxxx into $AFFxxx even in
stealth mode. A trigger exposes the bank and raises IPL7. The CPLD drives
the EPROM during vector reads and hides the bank on the first external
program fetch after entry. The 68000/68010 core uses ordinary bus reads for
prefetch, so Copperline also checks the instruction address before its
operands access the bus. The low two bits at $A80001 report the cause
and arm the CIA triggers on writes.

The default jumpers enable stealth mode. The supplied image is read-only,
and the USB FIFO reports an unplugged host. An accelerated CPU uses the
precise execution path while this cartridge is fitted.
See the [board CPLD](https://github.com/gerbilbyte/DeMoN2/blob/b6bcdb21d9550fc0ef6109e72d9445ffbda231a2/Quartus/DeMoN.v).

The bundled implementation is HRTMon 2.39 assembled for the UAE cartridge
target (`hrtmon-rom/`, installed as `assets/hrtmon/hrtmon.rom`).

- **Memory mapping**: A 1 MiB bank at `$A10000` holds the monitor code,
  stack, and workspace RAM. The bank is present at all times, not only after
  a freeze.
- **Configuration header**: The block at `+20`..`+72` of the image tells the
  monitor about the machine (`mon_size`, screen colours, chipset, video
  standard, IDE interface, chip RAM size). The host fills it from the
  emulated hardware when the cartridge is fitted and again at every reset.
- **Register shadows**: Because the custom chipset registers are write-only,
  the bus shadows every custom-register write (CPU and Copper) in a 512-byte
  image, plus the last byte written to each CIA register
  (`write_custom_word_from`, `custom_read`). On a freeze the shadows are
  copied into the cartridge bank (`$A9F000` for the custom registers,
  `$A9E000`/`$A9D000` for the CIAs) so the monitor can show and later
  restore them.
- **Entry mechanism**: `Cartridge::freeze` updates the register shadows,
  points the level-7 autovector (VBR + `$7C`) at the monitor entry, and
  raises an NMI. The CPU takes it at the next instruction boundary whatever
  the SR mask says, and the interrupt acknowledge consumes the request.
- **State serialization**: Cartridge memory, register shadows, and the
  pending interrupt travel in the `CART` save-state chunk, so run-ahead and
  rewind restore them with the guest.

## A2065 Ethernet (`a2065.rs`, `net/`)

The `[a2065]` option fits a Commodore A2065: a Zorro II board carrying an
Am7990 LANCE and 32 KiB of on-board RAM, driven by the AmigaOS SANA-II
`a2065.device`. Unlike the DMAC boards the LANCE never masters the Amiga
bus: its init block, descriptor rings, and packet buffers all live in the
board's own RAM, which the CPU reaches through the board window, so the
board is self-contained and owns a host `NetBackend` (`net/`) for real
frames. The LANCE engine models the Am7990 programming surface a real
driver exercises: TX and RX buffer chaining (STP..ENP spans across
descriptors), the stored FCS trailer (MCNT counts it; drivers read the
payload as `MCNT - 4`), the init-block MODE gates (DTX/DRX and the LOOP
internal-loopback self-test SANA-II drivers run at power-up), and MISS on
an RX ring overrun.

The LANCE sees the board RAM at chip addresses `$8000`-`$FFFF`, as the
Linux, NetBSD and Commodore drivers program it: A15 selects the RAM and
A16-A23 are not decoded (`chip_ram_index`). Every chip access goes through
that decode: the CSR1/CSR2 init-block address, the ring bases, the
descriptors and the buffers. An access with A15 clear reads 0 and drops the
write, with no MERR, so rings placed there read as host-owned and nothing is
sent or received, and buffers placed there transmit zeros and lose received
data, as on a real Ameristar A2065. CSR3 BSWP applies only to frame bytes
(`frame_byte_addr`): with BSWP clear each 16-bit word of frame data is
byte-swapped, while the init block and descriptors are always read
big-endian.

The `nat` backend (`net/nat/`, `net-nat` build feature) is a slirp-style
userspace NAT: a dedicated `a2065-nat` thread owns a smoltcp interface
that terminates ARP and the guest's TCP on the virtual gateway
(10.0.2.2, DNS forwarder 10.0.2.3, guest 10.0.2.15/24), splices each TCP
flow onto a non-blocking host socket, NATs UDP per flow, resolves DNS
through the host's own resolver, and answers BOOTP/DHCP and ICMP echo at
frame level. Frames cross to the emulated NIC over bounded channels that
drop on overflow, so the emulator thread never blocks on the host
network. Networking is inherently non-deterministic, so a fitted NIC
breaks byte-identical replay while traffic flows; save states record only
the chosen backend and bring up a fresh one on load (flows die; the
guest's TCP retransmits). The board and backend story, including the WASM
plugin `net` capability, is covered in [](../zorro).

The `bridge` backend (`net/bridge/`, `net-bridge` build feature) uses the
same bounded worker boundary but carries unmodified Ethernet frames to a
selected physical adapter: AF_PACKET on Linux, system libpcap/BPF on macOS,
and runtime-loaded Npcap on Windows. A platform filter and a second software
guard admit only the guest station address and multicast/broadcast, while
guest-source capture echo is discarded. The LANCE's init-block PADR updates
that filter. Linux's companion process owns only `CAP_NET_RAW`, validates an
interface request, and passes a bound descriptor with `SCM_RIGHTS`; it never
handles a frame. Backend construction is fallible so bridge errors abort
machine startup or state restoration rather than changing connectivity.

## HostSocket (`hostsocket.rs`, `crates/hostsocket-plugin/`, `guest/hostsocket/`)

The `[hostsocket]` option fits the bundled HostSocket board: guest-facing
`bsdsocket.library` backed by a smoltcp TCP/IP stack on the host, so socket
applications run with no guest network stack at all. It is deliberately
*not* a native device like the A2065 but a WASM plugin board hosted by
`wasmboard.rs`, with its module and guest stub ROM embedded in the binary
(`hostsocket.rs` holds the bytes and expands the config section into an
ordinary plugin-board entry whose module path is a sentinel the plugin host
and save-state restore resolve). The plugin boundary is what makes the
board save-state-clean: the entire TCP/IP stack -- smoltcp interface,
socket set, fd table, DNS state -- lives in the module's linear memory,
which snapshots and restores byte-for-byte like Amiga RAM; a native port
would have to hand-serialize live smoltcp state, which smoltcp does not
support. The guest side (`guest/hostsocket/`) installs the library via an
`rt_Init`-deferred Romtag (safe on real Kickstart 1.3/3.1 and AROS) and
stages each LVO through a Forbid-bracketed register-window RPC, with a
wake-queue interrupt path for blocking calls -- the same host-does-the-work
pattern as the services board's hostfs handler. The board reuses the shared
`NetBackend`s above through the plugin `net` capability; `loopback` is
deterministic, `nat`/`bridge` are not. `net = "host"` instead routes new TCP
and UDP sockets straight to real host sockets through the plugin's
`host_sockets` capability (the `sock_*` imports), bypassing smoltcp; it is
equally non-deterministic.

Under `net = "nat"`, `"bridge"`, or `"host"`, `gethostbyname()` defaults to
the plugin ABI's `resolve` capability (`resolve_start`/`resolve_poll`,
registered in `wasmboard.rs`'s `register_host_fns`), which resolves through
the host OS resolver on a short-lived background thread. That is the same
`getaddrinfo`-on-a-thread code the NAT DNS forwarder uses
(`net::nat::dns::resolve_a`), so name lookups work under `net = "bridge"`
with no `dns_server` configured to match the LAN. `[hostsocket] resolver =
"dns"` makes the board speak DNS itself over its `net` traffic instead, to
query a specific server.

The library's LVO table follows the real `bsdsocket_lib.sfd` order from
`socket()` to the table's end at LVO -858 (checked against Olaf Barthel's
authoritative `.sfd`), well past the AmiTCP 4.0 subset that ends with
`ObtainServerSocket` at -696. `inet_aton`/`inet_ntop`/`inet_pton`,
`In_LocalAddr`/`In_CanForward`, the `setservent`/`setprotoent`/`setnetent`
iterator families, and Roadshow's resolver extension
(`getaddrinfo`/`getnameinfo`/`gai_strerror`/`freeaddrinfo`, plus the
reentrant `gethostbyname_r`/`gethostbyaddr_r`) all have real bodies. The
LVOs with no equivalent in this model (raw packet capture, host routing
tables, live interface reconfiguration, direct BSD mbuf-chain manipulation,
and Roadshow's internal global-data-access functions) point at `_hs_stub`
rather than off the end of the table; the jump-table comment in
`guest/hostsocket/entry.s` has the full accounting.

## zz9k crypto board (`zz9k.rs`, `crates/zz9k-plugin/`)

The `[zz9k]` option fits the bundled ZZ9000 SDK crypto board: a
register-compatible subset of the MNT ZZ9000's SDK v2 service platform
(CORE + MEMORY + CRYPTO) whose crypto runs host-side on pure-Rust
RustCrypto inside the plugin, so the zz9000-sdk's unmodified Amiga
software -- transport library, tools, accelerated AmiSSL -- offloads
TLS-era crypto at host speed. Like HostSocket it is a bundled WASM plugin
board with a path-sentinel module, but unlike every other bundled board it
autoconfigs under MNT's own manufacturer ID (0x6D6E, product 4/3): the
SDK's `FindConfigDev` probe is the detection mechanism, so compatibility
*is* the identity. The whole board -- registers, ring mailbox, and the
shared-buffer heap the guest copies payloads through -- is one byte array
in the plugin's linear memory; there is no DMA, no network, and no host
randomness (key-exchange scalars always come from the guest), which keeps
the board pure compute and therefore deterministic, replay-safe, and
save-state-exact including mid-operation (pending completions carry
remaining-colour-clock counters, never host time). Requests are picked up
by the plugin's tick scanning the request ring -- the SDK's Zorro II
transport never rings the doorbell -- computed at dispatch, and completed
after a deterministic latency table, one request per tick so no single
wasm call approaches the plugin fuel budget. The register/opcode contract,
the pinned zz9000-sdk revision, and every firmware-latitude choice are
specified in [](zz9k.md).

## Z3660 RTG board (`z3660.rs`)

Fitted with `[rtg] card = "z3660"` (and fitted by default on the `A3000` and
`A4000` profiles, whose stock CPUs have a 32-bit address bus), the Z3660
board presents the Z3660 accelerator's RTG core as a Zorro III autoconfig
board (manufacturer `0x144B`, product `1`, 128 MiB window with the first
64 MiB backed as board RAM -- Picasso96 VRAM from `+0x200000` and the
`GFXData` blit-parameter mailbox at `+0x3200000`). The 32-bit register file
sits at window offsets `$100..$800` (mode/pan/sprite/vblank status, blitter
DMA and accelerator doorbells, firmware version `1.6`, palette upload mailbox,
and monitor switch). The core blitter operations (fill, copy, invert,
template, pattern, line, and planar) execute into VRAM on the doorbell, the
four MNTVA pixel formats (8-bit paletted, 15-bit, 16-bit 565, 32-bit) scan
out with hardware sprite compositing when the driver switches to RTG, and
synthetic 60 Hz vblank status pulses drive `WaitVerticalSync`. The firmware
byteswaps a blit's coordinates, pitches and offsets but not its `rgb` pen
words or a planar-to-direct colour table, so a pen's pixel is the word's
last byte at 8 bits, its first two bytes at 15 and 16 bits, and all four
bytes at 32 bits. A planar-to-direct blit works in the pen domain, as the
firmware's `p2d_rect` does: the destination pixel maps back to the first
colour-table entry below `(1 << depth) - 1` that holds it (pen 0 if none),
the minterm combines that pen with the source pen as a byte -- an inverted
source covers only the enabled planes within the depth, while a complemented
destination pen, like NOR, NAND and NEOR, is a whole byte -- and the result
selects the entry stored. At 8 bits the firmware stores
nothing. At 15 and 16 bits the firmware's lookup reads `dp[x]` through a
32-bit pointer, comparing the pixel pair at byte `4x` with the whole entry
word; the model compares pixel `x` with the pixel the entry stores, which is
what the lookup is for. p96cts, whose BltBitMap scenes passed under the
earlier bitwise-colour model, has not been run against this one. `ACC_OP`
surface ops remain stubbed.

## Video Toaster 4000 and Video Flyer (`toaster/`, `flyer/`)

The Video Toaster 4000 video-slot card (`[video_slot] card = "toaster"`) and
its companion NewTek Video Flyer Zorro II board (`[video_slot] flyer = true`)
are documented in the [video pipeline chapter](video.md) (see also the
recovered hardware specifications under `docs/toaster/README.md` and the
VTASC clip container format in `crates/flyerclip/FORMAT.md`).

## CDTV (`cdtv.rs`, `cdrom.rs`)

The CDTV model pairs the DMAC (which autoconfigs ahead of the Zorro chain,
as on the real machine -- the CDTV firmware requires the DMAC to be the
first configured board) with a Matshita drive speaking its fixed-length
command/response protocol: seek, read, play (LSN/MSF/track), status, SubQ,
and TOC queries, with responses delivered byte-by-byte with STEN pulses.
Data sectors DMA onto the system bus at the 24-bit ACR address -- chip,
slow, or Zorro board RAM, like the A2091's DMAC; Kickstart allocates the
CD buffers in fast RAM when a board is fitted -- paced at single speed and
raising the DMAC interrupt on completion. The drive handshake lines (SBCP,
SCOR, STCH, STEN) and the drive/DAC control strobes run through a 6525 TPI
in the same 64 KiB window. CD audio streams into the shared mixer ring like
the CD32's.

The drive's subcode output is wired to the 6525, and the model follows the
wire. With nothing playing, SCOR pulses once per CD frame (75 Hz) and SBCP
stays quiet. While a sector plays, its 96-byte subcode frame (below) is
clocked out behind it: SCOR marks the frame, then one byte per subcode
symbol period follows -- 98 symbols span the 1/75 s frame, so the period is
`CCK_PER_CD_FRAME / 98` colour clocks, 7350 bytes a second. Each byte lands
on port A and raises SBCP (port C bit 0, active low, and the 6525's
interrupt latch); reading port A takes SBCP away, and a byte nobody read is
replaced by the next, as in the shift register. Port A presents the symbol
bit-reversed (P in bit 0 ... W in bit 7), per WinUAE's `cdtv.cpp`. Starting,
pausing or stopping a play abandons the frame in transit. Data reads do not
produce subcode bytes. The drive reports its next symbol and its next
sector to the idle fast-forward (`CdtvController::next_event_cck`), so a
CPU asleep in STOP between subcode bytes is woken for each one rather than
sleeping past them. Symbols are clocked in emulated time whatever the host
tick size, so a device tick that spans several symbol periods delivers only
the last of them, exactly as a guest that did not read for that long would
find.

Three things here are not verified against hardware or a real CD+G disc,
none of which was available: the port A bit order (taken from the
reference); the layout of stored subcode (below); and pause, where the
model follows the reference -- a paused drive raises no SCOR at all,
neither frames nor the idle pulses, although a real drive holding its
position may well keep decoding subcode there. A known gap: a frame is
produced only for a sector that actually plays, and a play is held back
while the host mixer's ring is full, so subcode stalls with it. A CD+G disc therefore plays its graphics data out to
the guest when the image stored it, and any disc delivers its Q position.

The 256 KiB extended ROM sits
at `$F00000`. The battery-backed bookmark RAM at `$DC8000` (16 KiB,
mirrored to `$DCFFFF`) persists to a raw image file (`[cd] nvram`, default
`cdtv-bookmark.bin` in the nvram folder). The default file is only given to
a machine once a frontend has asked for it (`cdtv::set_default_bookmark_file`,
which `main` sets from `--factory`), so tests, library users and `--factory`
runs start blank and stay reproducible; a configured file is always used.
A file that cannot be read, or that is longer than the RAM, is never bound.
The RAM is plain SRAM with no
transaction to mark the end of a save, so the controller tracks whether the
RAM differs from the file -- only a write that changes a byte counts -- and
writes the whole image a quarter of an emulated second after the first
unwritten change, on a system reset, and when the controller is dropped.
Each save goes to a temporary file beside the image and is renamed over it,
never written in place, so the previous image survives a failed save; a
failed save stays pending and is retried at the next interval. The file is
the running session's, not the machine's: it is not part of a save state,
and on a state load the restored controller takes the live one's file over
and, if its RAM differs, writes the restored contents
(`CdtvController::adopt_bookmark_file_from`, from
`Bus::adopt_host_resources`). A machine with a backing file is excluded
from run-ahead for the same reason as one with a persistent CD32 EEPROM: a
host write cannot be rewound. The credit-card memory slot at `$E00000` is
not modelled.
`[cd] insert_delay` (which the CD32 drive also honours) holds the disc out
of the tray for that many emulated seconds, for discs that only boot when
inserted after the boot screen.

## CD32 Akiko (`akiko.rs`)

Akiko sits at `$B80000` with its `$C0CACAFE` ID: the chunky-to-planar
converter, the I2C lines to the 24C08 NVRAM EEPROM (persisted to the
`[cd] nvram` file), and the CD command/response rings talking to a Chinon
drive model (stop, pause, seek/play/read, LED, SubQ, status). Data sectors
stream as 2352-byte raw frames at 75 (or 150 at 2x) sectors/second; CD
audio mixes into the host output, and both light the blue CD LED. The
512 KiB extended ROM sits at `$E00000`, and the CD32 pad protocol drives
port 2.

Every sector the pickup delivers, data read or CD-DA play alike, comes with
its 96-byte subcode frame: with the subcode flag enabled Akiko DMAs it into
the misc page's subcode area (alternating 128-byte halves, `$FFFF $0000` end
marker, offset register advanced by 100) and raises the subcode interrupt.
The frame comes from the image layer (`CdImage::subcode_frame`,
`cdrom/subcode.rs`), which the CDTV drive shares: one symbol per byte, P in
bit 7 through W in bit 0. Most images carry no subchannel data, so the Q
channel is regenerated from the TOC as an ADR 1 position packet (control,
track, index, track-relative and absolute MSF in BCD, CRC) with P and R-W
blank. An image that stored its subcode supplies R-W, which is where CD+G
graphics and CD-TEXT live (the three layouts are as their formats are
documented, unverified against a real CD+G image): a CloneCD-style `.sub` file beside a
single-file cue or ISO image (96 bytes per sector, channel after channel,
checked against the image's sector count and reopened with the image on a
state load), a CHD track marked `SUBTYPE:RW_RAW`, or a cue sheet `CDG`
track (2448-byte sectors: the 2352 audio bytes, then the 96 subcode bytes
one symbol per byte). Stored P and Q are
passed through only when the stored Q packet's CRC verifies; rippers
commonly leave them blank, and then the regenerated position takes their
place. Not read: a CHD's "cooked" `SUBTYPE:RW` (packs already
de-interleaved and corrected, which is not what a drive delivers). That
stream is what the
Kickstart `cd.device` turns into `CD_ADDFRAMEINT` server calls and
`CD_QCODEMSF`/`CD_QCODELSN` positions, and the drive's SubQ command reports
the same position while a play is running or paused (regression example:
Liberation's CD32 intro busy-waits on its first frame interrupt after
`CD_PLAYTRACK`).

The drive model feeds a host-side command trace (`cdtrace.rs`): each packet
becomes a record stamped in emulated colour clocks when its first byte left
the host (TX DMA fetch or PIO write, tracked per byte through the drive's
receive buffer), when the drive parsed it, executed it, and delivered its
reply, when a read, play, or TOC dump delivered its first and latest unit,
and when it ended. The Bus sets the trace clock to `emulated_cck` before each
register access and each deferred tick; a countdown that expires inside a
tick's batch (the command turnaround, the sector and CD-DA frame pacing) is
stamped where it expired, `batch end - batch length + countdown`, not at the
end of the batch. The trace is an observer only: it is not serialized, moves
across state loads as a host resource (ending the commands in flight as
`abandoned`; a command the restored drive was already running is not
traced), and survives a guest reset (which ends open commands with the
`reset` outcome). It backs the debugger's CD tab,
the console's `CDTRACE`, `COPPERLINE_DBG_CD`, and the control protocol's
`cd.trace` / `event.cd`.

### CD32 Full Motion Video module (`cd32_fmv.rs`)

Top-level `fmv = true` fits a 1 MiB Zorro II FMV cartridge on the CD32
profile using the bundled open ROM, and `fmv_rom` fits it with another image.
The slot is empty by default, as on a stock CD32, because the module's
resident ROM moves the guest's memory layout and boot timing. The module is
the first autoconfig board, normally at `$200000` (manufacturer 514, product
`$6A`, serial `$0028001E`). Its window follows the physical decode: 256 KiB
ROM at `+$000000`, board status/control at `+$040000`, the LSI L64111 MPEG
Layer II audio decoder at `+$050000`, the C-Cube CL450 bitstream port at
`+$060000`, CL450 registers at `+$070000`, and 512 KiB module RAM at
`+$080000`.

The guest module ROM remains responsible for reading sectors through Akiko
and programming both chips. Copperline implements their register, command,
FIFO, interrupt, SCR/PTS, presentation, and audio-buffer contracts; MPEG-1
video is decoded through CopperlineHQ's safe pure-Rust `plmpeg` core and
MPEG-1 Layer II audio through Symphonia. The production player never programs
Denise/Lisa's digital genlock controls: the cartridge keys the dark native RGB
level in its analogue output path, which the renderer models alongside
explicit chipset genlock transparency while preserving the module's border
and blanking controls. The CL450's interpolated 704-pixel output line maps to
the captured TV aperture rather than the deeper native overscan framebuffer;
the later TV presentation therefore retains both edges of the 352-pixel MPEG
source instead of applying a second, one-sided crop. The decoder's partial
bitstream, prediction frames, and presentation state are serialized directly,
so a resumed headless run produces the same frames without retaining the
already-decoded program stream.

`fmv-rom/` builds the bundled open 256 KiB image. Its DiagArea installs three
residents under CD32 Kickstart 3.1: `cd32mpeg.device`, `videocd.library`, and
a version 41 `cdstrap`. The device worker configures the host `cd.device` for
2328-byte Mode-2 sectors, reads them in chronological LSN order with standard
`CD_READ`, separates system/PES data, and feeds the two decoder ports. The
library temporarily selects 2048-byte sectors, reads White Book INFO.VCD and
ENTRIES.VCD at LSN 150/151, obtains track boundaries with `CD_TOCLSN`, and
restores the prior drive configuration before returning. The strap replaces
the CD32 extended ROM's lower-version resident in place, claims only White
Book media, and chains the displaced init entry for normal game discs. A
claimed disc starts a controller-driven task which lists the parsed tracks,
submits asynchronous `PLAYLSN`, and aborts it on Blue before hiding the
decoder overlay and redrawing the menu. Under AROS (with its PR 1089) the
system ROM's own MPEG device is used instead, and the cartridge diagnostic is
deliberately skipped so the legacy Commodore ROM cannot replace AROS's
`cd.device`; the cartridge library and player are therefore not installed on
AROS. Both paths use the cartridge's empty CL450 container. Starting
`CPU_CONTROL` is the boundary at which Copperline marks its command-level
CL450 model ready, so no proprietary microcode is copied or executed.

Akiko allocates the highest armed PBX slot first, so when a high slot is
re-armed before an older low-slot sector is consumed, slot-number order is no
longer arrival order. AROS's `cd.device` therefore sorts each CDXL snapshot
by the raw sector MSF, preserving an exact chronological Mode-2 stream
without changing Akiko's hardware arbitration. Copperline contributed that
fix upstream as commit `64eb7ed1`, merged with AROS PR 1089 on 2026-09-01
(`fmv-rom/AROS-CDXL-ORDERING.md`).

The optical sector clock and the firmware command transport are separate:
sector payloads retain their physical 75/150 Hz cadence, while the drive's
cached TOC is returned over the command ring at 600 packets/second. This lets
CDStrap receive a coherent TOC during its first media probe, including on
CD32 discs mastered with the older CDTV trademark boot layout. Two mechanism
behaviours gate that transport, both pinned against a real CD32 (a filmed
cold boot plus the `tools/cd32-probe` rows): a freshly loaded disc pays the
mechanism's spin-up before the first lead-in dump delivers entries (~8.8 s
from a cold power-on, ~3.5 s for a change on a warm drive; a guest reset
keeps the disc spinning, so warm reboots skip it, and does not stop the
tray either, so a disc loaded just before a reset still lands when the tray
settles, as the CDTV drive's does), and an in-flight dump is
finished before the drive acts on the next queued command. Together these
hold the Kickstart driver's first TOC transaction -- and every I/O request
queued behind it, the boot screen's one-shot `CD_CHANGESTATE` included --
open until the disc is genuinely readable. That is why a real CD32 with a
bootable disc inserted at power-on goes straight from the Kickstart grey
screen to the boot display without ever starting the fly-in show, and why
the emulated cold boot reaches the startup-sequence within 50 ms of the
filmed real machine (14.36 s vs 14.31 s). The hold is the drive's, not Akiko's: the
TX DMA keeps draining the guest's command ring into the drive's receive
buffer whatever the drive is doing, and the drive parses commands out of
that buffer one at a time between dumps. The distinction matters because
Kickstart's driver queues a 3-byte LED packet for every TOC entry it
receives (and an unpause right behind the request itself). On a disc with
more than about 25 tracks those packets would outrun a 256-byte ring that
nothing consumed, and the lapped bytes would parse as garbage after the
dump, turning the driver's LED toggles and its unpause into checksum-error
replies that the real machine never produces (the regression example is
Pinball Illusions CD32, 39 tracks, whose boot showed four such replies
before the first data read). A data locate
also pays the tray mechanism's real seek time, calibrated against a real
CD32 with `tools/cd32-probe`: a +500-sector hop costs 253 ms, +1000 costs
301 ms, and long strokes flatten out around 1.4 s (WinUAE bills a single
sector slot). Only a seamless continuation of the running stream skips the
relocate. The measured 2x sequential rate (150.0 sectors/s) matches the
model exactly.

READ DATA's end MSF is exclusive. At that boundary the PBX path retains one
final position-bearing raw frame, matching the sector already buffered by a
continuous physical read. The ROM driver uses its on-disc MSF to detect when
the next filesystem request is outside the current stream, stop it, and seek
to the new LSN; dropping the buffered boundary frame instead would leave the
driver asleep waiting for a PBX interrupt that can never arrive.

The drive protocol is cross-checked against both ROM drivers known to have
run on real hardware, Kickstart's cd.device and AROS's, which pinned down
three behaviours where the two disagree with older emulator lore: the drive
microcontroller answers a command about a millisecond after its last byte
rather than inside the guest's register write (drivers arm their
completion interrupt in that window), and an enabled TX-DMA completion is
presented before the corresponding RX completion on the half-duplex drive
link; the TOC dump streams the track
entries before the A0/A1/A2 session entries, since a parser may treat the
lead-out entry as end-of-TOC; and the media-status packet reports a present
disc as `$83` (Kickstart masks the byte with 3, AROS compares it whole --
only `$83` satisfies both). The CDINTREQ status read returns the raw
request latches; CDINTENA gates only the INT2 line. Direct-drive software
depends on the raw view -- Jim Power's CD32 loader polls DRIVEXMIT before
each PIO command byte with that source never enabled -- and the completion
bits stay latched until the matching comparator register is rewritten, so
an INT2 server that reads CDINTREQ on every chain entry must ignore
sources it has not armed (an earlier Copperline masked the read to protect
AROS's server from its own stale latches; that server is fixed instead,
and the bundled ROM carries the fix). Akiko's DMA engines drive a full
24-bit address bus (the address registers mask to `$00FFF000`), so the
rings and sector buffers resolve through every RAM bank in the low 16 MB --
Zorro II fast RAM included, which is where AROS places its `MEMF_24BITDMA`
allocations when fast RAM exists -- not just chip RAM. The command/status comparator indices
are eight-bit and the DMA addresses fold to their 256-byte pages on every
access, TX and RX alike: Kickstart's command producer uses eight-bit index
arithmetic, so a packet whose bytes straddle index `$FF` wraps to the start
of the TX page (a register trace of the boot screen's LED packets shows the
straddling packet's checksum at page offset 0 -- carrying the address into
the following page instead reads unrelated memory and fails the packet's
checksum, and the resulting error reply aborts the driver's TOC read).
The next parsed packet rebases the counter to its visible index, even if the
producer queued several packets under one comparator value.

`cdrom.rs` parses cue sheets (single- or multi-file; MODE1/2048,
MODE1/2352, MODE2/2336, MODE2/2352, AUDIO, and CDG tracks;
`PREGAP`/`POSTGAP` as unstored zero-fill
extents, like a CHD's gaps) for both machines and the SCSI/ATAPI drives,
and lays every `FILE` out as a run of extents over a byte-addressed
source. Nero NRG images use the same extent model after their 32- or
64-bit CUE/DAO or ETN footer has supplied the track offsets and stored
pregaps (the older `CUES` chunk addresses each index as an absolute BCD
MSF, as the Q sub-channel does; the newer `CUEX` stores a signed LBA). A raw read from a cooked MODE1/2048 source synthesizes the complete
2352-byte frame: sync and BCD MSF header, EDC, the reserved bytes, and both
Reed-Solomon P/Q parity fields. MODE2/2336 similarly gains its omitted sync,
BCD MSF, and mode header without disturbing the stored XA subheader, payload,
EDC, or parity. Akiko therefore presents the same raw-sector
shape to CDXL players whether their video disc is a bare ISO or BIN/CUE. A
`BINARY` source is the file itself; a `WAVE` or `MP3` source
(`cdrom/audio.rs`) presents the decoded audio as CD-DA sectors --
588 stereo frames per sector, the last sector zero-padded, other sample
rates linearly interpolated in integer arithmetic -- so the layout code
sees only sector bytes. Decoding is on demand: a WAV is random access
(`cdrom/wav.rs`, via `hound`); an MP3 (`cdrom/mp3.rs`, Symphonia's
decoder behind the `cd-mp3` feature) is indexed at load without decoding
(frames located by header, ID3v2 skipped, a Xing/Info frame dropped, a
LAME tag's encoder delay and padding trimmed) and then decoded by a
cursor that follows sequential reads. A jump warms a fresh decoder up on
as many earlier frames as it takes to refill the Layer III bit reservoir
(511 bytes of main data for MPEG-1, 255 for MPEG-2/2.5 -- sized in bytes
from the frame index, since a frame at the bottom of the MPEG-2 range
carries only a byte or two of main data) plus the one-frame-deep
overlap-add and synthesis state, so a sector decodes to the same bytes
whichever way the cursor reached it; that is what keeps a run resumed
from a save state byte-identical to an uninterrupted one, and a unit
test holds it to that down to 8 kbps streams.
A save state records each file's path, format, and sector byte length and
reopens (re-indexes) it on load.

(paged-disc-images)=
### Paged disc images (`cdrom/media.rs`)

A browser can read any part of a file the visitor picked, but only
asynchronously, which nothing in the synchronous core can wait for in the
middle of a frame. `PagedMedia` bridges the two for the cue, ISO, NRG and
CHD backends. An MP3 cue track is indexed from end to end when the disc is
opened, so all of it passes through the cache once. The frontend registers
the files and their lengths; reads go through a least-recently-used cache of
64 KiB blocks, at most 256 of them (16 MiB) over the whole set, and a missing
block is recorded as wanted and fails the read with `WouldBlock`. The
frontend takes the wanted ranges, neighbouring blocks joined up to 1 MiB,
and supplies their bytes when they arrive.

Files are matched from the end of their paths, because a cue sheet or a save
state may name them by where they were on another machine: the file name has
to agree, and of several the one with the most directories in common is
used. Two equally good candidates are an error. So is a cue sheet with two
different paths that find one file, since then the other is missing.

The guest must never see that failure, so the frontend asks
`Bus::cd_media_ready` before each frame. For the CD32 that is
`Akiko::media_ready`: whether the sectors the drive can reach in its next
8 single-speed CD frames of work are cached. It also asks for the 512
sectors ahead of a running stream, 1.2 MB, so that in ordinary play they
are there before the drive is. While it says no, the frontend steps no
frame. The guest's clock stands still, and what the guest sees does not
depend on how fast the host's storage is, with one known exception: a CD
audio play command whose first sector is not cached starts one CD frame
late.

`crates/copperline-web/src/cd.rs` is the only user. Opening an image and
loading a save state with a disc in the drive read through the same cache,
so both are retried until their blocks are in.

## Host optical drives (`cdrom/host.rs`)

A host CD/DVD drive is a third `CdImage` backend beside the plain-file and
CHD ones, so every CD consumer (SCSI and ATAPI targets, Akiko, the CDTV
drive) reads a real disc through the same `read_data_sector`/
`read_audio_sector`/`read_raw_sector`/`subcode_frame` calls as an image.
`CdImage::load` recognises a drive name before it looks at extensions: a
drive letter with nothing after it, or `\\.\X:`, that `GetDriveTypeW`
calls a CD-ROM on Windows; an `sr` block device (major 11) on Linux; the
whole medium of an `IOCDMedia`/`IODVDMedia`/`IOBDMedia` on macOS. Only
paths written as devices are ever looked up, so image paths cost nothing.

The platform backends are small: the table of contents, and reads by area
-- cooked 2048-byte user data, CD-DA frames, and for a CD-ROM XA track the
2336 bytes after a Mode 2 sector's header (`TrackKind::Mode2_2336`). Only
calls an unprivileged user may make are used, so a CD drive needs none of
the host-disk broker (`blockdev`); macOS shares its `authopen` path. The
image layer synthesizes raw frames and regenerates Q subcode exactly as for
a cooked image without stored subcode. Per host:

- Windows: the formatted TOC with LBA addresses for the tracks and the
  full TOC (format 2) for each session's disc type; cooked data as a plain
  read of `\\.\X:`, CD-DA and Mode 2 through `IOCTL_CDROM_RAW_READ`. Its
  `XAForm2` fallback reads Form 2 only, so a Form 1 sector it refuses is
  read cooked and rebuilt (`cdrom::mode2_form1_payload`: data subheader,
  EDC, P/Q parity over a zeroed address).
- Linux: the CD-ROM layer's TOC ioctls, with XA read from the mode byte of
  each data track's first sector (`CDROMREADRAW`), since the sr driver's
  own probe behind `CDROMMULTISESSION` is off by default (`xa_test`).
- macOS: the full TOC with the MSF bit set, the form the SCSI layer
  corrects from BCD. The whole node of CD media is 2352-byte frames
  (`IOCDMedia::read` asks for area `$F8`), so every CD read is a
  `DKIOCCDREAD`, data cut from whole sectors by the mode byte; only DVD and
  Blu-ray media, read as one Mode 1 track, take plain 2048-byte reads.

The controllers read a sector on the emulation thread when the guest's
timing calls for it, which a drive that must seek or spin up cannot match.
Reads therefore go through a cache of 16-sector runs (clipped to their
track, so one read never mixes areas), and a worker thread fetches the
eight runs after the last one read; a miss reads the run synchronously,
and a run that fails is retried sector by sector so one bad sector costs
only itself. The bytes never depend on the cache, so a host disc gives the
same emulated timeline as an image of it.

A disc is identified by its table of contents and, where it has a data
track, a hash of that track's volume descriptor (sector 16), read as it
goes in. The drive retries the descriptor read once. If both attempts
fail, the current mount remains usable, but reopening a data disc without
its original hash fails. Discs with only audio tracks can reopen by
layout alone because a second read of their audio need not match.
Ejecting the emulated disc (`CdImage::release_host_drive`, from
`ScsiCdRom::eject`; Akiko and the CDTV drop the image) closes the drive and
empties the cache, so the host can eject the real disc. The drive is also
let go when it reports a change of medium (Linux `CDROM_MEDIA_CHANGED` and
drive status, the Windows media-change count; macOS revokes the descriptor
instead), which every read that goes to the drive asks and a cached read
asks at most every half second, and so does the worker before each run it
fetches. A drive let go is reopened by the next read and must hold the same
disc, or the read fails. A save state stores the drive name, table of
contents, fingerprint, layout and whether the drive was let go
(`CdImageState::Host`); a held drive is reopened and proved on load, one
let go only when the guest reads it. If the descriptor could not be read,
in-process rewind and run-ahead reuse the original open drive and check
for a media change before resuming.

## RTC (`rtc.rs`)

A four-bit battery clock at `$DC0000`, present on machines configured with
`rtc = true` (the default only on the profiles that shipped with one). Two
parts fill that socket, selected by `[machine] rtc_chip`: the Oki MSM6242
(the default; A500+/A2000/CDTV boards and the clock expansions) and the
Ricoh RP5C01 of the A3000/A4000 motherboards, which has a different
register layout, banked register blocks, and 26 nibbles of battery-backed
RAM. AmigaOS probes for either part, but Linux/m68k drives the one its
machine model dictates, so the A3000/A4000 profiles fit the RP5C01. The
RP5C01's battery RAM persists to `[machine] battmem` (default
`battmem.nvram`) in the `.nvram` layout WinUAE and Amiberry use, so AmigaOS
`battmem.resource` settings survive a power cycle.

Until the guest touches the counters, reads reflect the time source: the
host's local time, or a seed (`[machine] rtc_time`, `--rtc-time`), which
replaces the host clock: the chip powers on reading the seed and ticks with
emulated time, so reads are reproducible byte-for-byte, and `rtc_frozen`
stops the tick altogether (see [](../guide/configuration)).

The counters themselves are read/write, as on both parts. Stopping the
clock or writing a digit detaches the chip from the time source: it then
holds its own BCD digit counters (a digit is loaded exactly as written, so
the order of a multi-digit update does not matter) and carries once per
second of the time source by the part's rules:

- the day of the week is a free-running counter, not derived from the
  date;
- the MSM6242 takes the leap year from the year digits (divisible by
  four); the RP5C01 from its leap-year counter (block 1, select B; 0 is a
  leap year), which counts up with the year;
- 12-hour mode reads 12, 1 .. 11 with the PM flag in the ten-hours digit
  (bit 2 on the MSM6242, bit 1 on the RP5C01); changing the 24/12 select
  does not convert the digits.

The MSM6242's CF register holds STOP, REST and the 24/12 select: the clock
counts while STOP and REST are both clear, and REST clears the divider
below the seconds, so the first carry after a restart is one whole second
later. HOLD freezes the registers for reading without stopping the divider;
BUSY reads 1 for 190 microseconds after each carry; writing the 30-second
adjust bit rounds the seconds to the nearest minute, restarts the divider
and clears itself. TEST is not modelled. On the RP5C01, MODE's TIMER EN
stops and starts the carries (the divider keeps its count across the
stop) and RESET bit 1 clears the divider.

The reset line does not reach the counters. It returns the RP5C01's MODE to
its power-on value, so a clock it finds stopped starts again at the instant
of the reset. A 68000 `RESET` instruction leaves emulated time running; a
keyboard reset takes it back to zero, and with it a chip still mirroring a
seed, while counters the guest has set count on from where they stand.

A time the guest sets lasts for the session and its save states. The host
clock is never changed, and a power cycle or a new `rtc.set` starts again
from the time source. Tests: the `msm6242_*` and `rp5c01_*` tests in
`rtc.rs`.

The part is four bits wide and wired to the low byte lane alone, so it answers
on odd addresses while the even lane floats with the bus -- with or without a
chip in the socket, since nothing else drives it either. The register select is
A2-A5, so A1 does not reach the decode and each register answers at both of its
odd bytes (register 0 at `+1` and `+3`, register 1 at `+5` and `+7`, ...);
AmigaOS uses `$DC0000 + N * 4 + 3` by convention, not because the part is deaf
at `+1`. Writes take the same lanes as reads.
With `rtc = false` the page still answers the cycle, and the odd lane reads
back `$40` (measured on real A500 hardware) rather than floating. That
distinction matters: every OS clock probe -- AROS `battclock.resource`,
1.3's `SetClock`, 2.0+'s `battclock.resource` -- decides a clock is present
by writing a control nibble and reading it back, so a lane floating to the
last value on the data bus eventually echoes the write and hands the guest
an imaginary clock, and then an imaginary date.

## Input (`gamepad.rs`, window input paths)

Input Mapping stores physical winit key codes. When the panel opens on
Linux, `video/window/key_labels.rs` looks up unshifted symbols in the
active XKB group. X11 supplies the symbols directly. On Wayland the
existing data-device worker keeps the compositor's keymap file and group
for the panel to read. Each capture can update the displayed name from
winit's unmodified key. Letter shortcuts use the unmodified letter at
the time of the event. The guest and controller paths keep the physical
key for both press and release.

Interactive paste and the Amiga Keys column take a read-only snapshot
of the default guest keymap (`amigaos/keymap.rs`). Copperline checks the
pointer following the library header against the registered keymaps in
`keymap.resource`. It reads the low key table for plain, Shift, Alt and
Shift+Alt, including the plain characters in dead-key tables. Paste
prefers the fewest modifiers and queues ordinary raw key events. If the
default cannot be identified, the US table is used. No guest code is
called and input recordings still contain only the resulting keys.

Host keyboard events translate to Amiga raw codes and feed a 6500/1
keyboard-MCU model (`chipset/keyboard.rs`) that clocks each event into
CIA-A bit by bit over the emulated KCLK/KDAT lines: 60 us bit cells,
the KDAT handshake after every byte (the MCU samples the line within
microseconds and accepts any deliberate pulse, so software that reads
the keyboard with a brief handshake -- e.g. Pinball Dreams at ~13.5 us
-- works, not just the boot ROM's longer pulse), lost-sync recovery
(lone sync bits, $F9, retransmission), the $FD/$FE power-up stream,
the $78/KCLK-low reset protocol behind Ctrl+Amiga+Amiga, Caps Lock's
keyboard-owned LED toggle, a 10-event type-ahead buffer with $FA
overflow, and ghost suppression on the real A500 key matrix (the seven
qualifiers are on dedicated lines and never ghost). The protocol was
cross-checked against real-hardware-validated replacement keyboard
firmware. Only transitions made while the window has the focus count:
a key already down when it gains the focus (typically the shortcut that
switched to it, whose release the window manager keeps) reaches the
machine only once it is pressed again. Losing the focus releases every
key and keyboard-joystick control the host keyboard still holds, since
their releases will go to another window. X11 and Windows report those
releases themselves; macOS does not, and without this a Cmd-Tab away
left Left Amiga (Cmd) held, so Intuition treated later clicks as screen
drags. Scheduled and control-protocol key holds are not the host
keyboard's and are left alone: they are timed in emulated time and end
at their own release. Mouse deltas
feed the mouse port's JOYxDAT quadrature counters (JOY0DAT for the usual
port 1). Gamepads are read through `gilrs`
with its bundled SDL controller database enabled: a recognized pad
resolves through a fixed standard layout, overridden per-UUID by the
calibration described in [](../guide/ui), which records raw event codes
(one per control, plus an optional alternate per direction so a stick
and a d-pad can both steer) and is the only path for unrecognized pads.
A direction pair recorded on the two ends of one raw axis is reported
as that stick's deflection as well, which is what the gamepad-mouse
device paces the pointer by. On CD32 machines the pad
output is serialized through the CD32 pad protocol instead of the plain
digital joystick lines, modelled after the pad's 4021 shift register:
in load mode the register's output follows Blue continuously (which is
how Blue doubles as the plain second button on POTxY), and while the
register is clocking each shifted bit reflects only its own button
line, a held Blue included.

The window layer has one host-source policy for the emulated port-2
joystick/CD32 pad: gamepad (the default) or keyboard. Keyboard mode
skips gamepad polling for port-2 input; gamepad mode disables keyboard
joystick capture so the mapped keys take the normal Amiga keyboard path.
(The old auto-detect mode has been removed; `"auto"` in a config parses
as a backward-compatibility alias for gamepad.) Both sources ultimately
call the port-indexed `InputState::set_joystick`
and `set_cd32_buttons` helpers, so JOY1DAT, /FIR1, POT1Y/POTGOR, and
the CD32 serial bits remain hardware-derived.

The two game ports are joined by the parallel-port four-player adapter's
sockets (ports 3 and 4, `InputState::parallel_joysticks`) when
`[parallel] device = "joystick-adapter"` fits it. The adapter is wiring,
not a peripheral: each direction switch shorts one CIA-A port-B data pin to
ground (D0-D3 port 3, D4-D7 port 4), port 3's fire shorts the Centronics
SEL line (CIA-B PA2), port 4's fire shorts BUSY (PA0) and either second
button shorts POUT (PA1) -- the assignment WinUAE's
`handle_parport_joystick` models, which the four-player titles were
written against. The bus overlays the pull-downs on the CIA reads only
for pins the guest has left as inputs (DDR bit clear), so a printer driver
driving the port as outputs is unaffected. The host routing
(`host_routing_for_gamepads`) queues the sockets behind the game ports.
The desktop reader accumulates events separately for four stable controller
slots, identified by the backend's device ID; model UUIDs select calibration
only. Disconnecting a controller clears only its slot. Keyboard mappings
fill vacant player ports, with Keyboard mode reserving the cursor-key port.
The recorder, `--joy-after` and the control protocol address the adapter as
ports 3 and 4. Libretro frontend ports 3 and 4 drive these same input states;
its first two frontend ports retain their reversed native-port mapping.

A `lightpen` port device models the pen/gun's two signals. The
photodetector pulls the port's pin 6 (/FIRx) low as the beam sweeps past
it, and on the board that pin is Agnus's LP input -- port 1's on the A1000
(detected by the WCS at $FC0000), port 2's on the A500 and every later
Amiga -- so `Bus::light_pen_wired_port` decides whether a fitted pen
reaches the chip at all. The pen's glass position is kept in rendered-field
coordinates (the space `sprite_framebuffer_origin`, `input.mouse_to` and
`capture.screenshot` share; `--pen-after`, `--mouse-to-after` and recorded
`pen-after` lines are `--screenshot-after` pixels, mapped to and from the
field through `present_common::CaptureFieldMap`); at every frame start the
bus maps it back through the renderer's comparator origin
(`bitplane::framebuffer_beam_position`) to the beam line and colour clock
that paints that pixel and hands Agnus the target, and Agnus fires the
latch as its counters sweep past that exact clock (`light_pen_sweep`),
once per field while BPLCON0 LPEN is set. ECS BEAMCON0 LPENDIS does not
stop the latch: it makes VPOSR/VHPOSR read the running counters. The Denise output-pipeline delay is not subtracted -- a real pen
reads late by the same clocks, and pen software calibrates it away. The
tip switch / trigger is the port's third-button line (POTxX, read through
POTGOR), because /FIRx is the pulse line and cannot also hold a switch;
`set_mouse_button` index 0 and `set_joystick`'s fire both close it on a
pen port. In the window the pen follows the uncaptured host pointer, traced
back from the canvas pixel through the display copy
(`canvas_source_point`) and the field placement
(`FieldPlacement::field_point`); headless, `--pen-after` and the control
protocol's `input.pen` set the position directly.

Keyboard joystick emulation is deliberately a host input source, not a
guest-keyboard behaviour. When active, the winit key handler consumes the
mapped host keys before rawkey translation. `keymap.rs` holds two mappings
so one keyboard can drive two controllers. The default first mapping is
the FS-UAE layout: cursor keys for directions, Right Ctrl, Right Alt, Left
Ctrl, or C for fire, Left Alt or X for the second button, and D/S/Return/Z/A
for the CD32 green, yellow, play, rewind, and forward buttons. The default
second mapping is the numeric keypad. Both can be rebound, and the
overrides persist in the per-user `keymap.toml` (see [](../guide/ui)).
Each alias is tracked independently before resolving to a single joystick
state, so releasing one fire alias does not clear fire while another alias
is still held. Releases for keys already captured as joystick controls are
also swallowed if the source mode changes before key-up, preventing stray
Amiga rawkey releases.

## Audio output (`audio/`)

`AudioSink` (`audio/mod.rs`) abstracts the host boundary: a cpal live sink,
a WAV-file sink (`--audio-wav`), and a null sink (`--noaudio`); the mixer
and stem capture in front of it are described in [](audio.md). Paula renders
in emulated time; the live sink resamples and buffers against wall-clock.
The `CPAL_*` lead/prebuffer/stale-drop targets in `audio/mod.rs` are fixed
rather than adaptive (currently a 131072-frame ring, a ~150 ms prebuffer
equal to the ~150 ms steady lead, and a ~300 ms stale-drop threshold at
44.1 kHz).
Playback starts only after the first audible frames have filled that
prebuffer, so silent boot/load periods do not queue seconds of zeros. If the
cpal callback later drains the queue completely, it stops playback, outputs
silence, and waits for the same prebuffer depth before restarting. While an
already-started queue is merely below target, the sink reports the missing
buffer depth as extra live-audio lead so the real-time pacer runs ahead and
restores the cushion without forcing a host-side silence gap first.

The live queue is host presentation state, not Paula state. A save-state or
reverse-debug timeline jump keeps the restored Paula/CD/floppy mixer state but
discards queued cpal frames from the abandoned timeline, then rebuilds the live
prebuffer from the restored emulated audio stream. Offline WAV capture is not
affected by any of this buffering policy.

Two profiling knobs cover the audio/pacing boundary, both emitting one
`info` line per second:

- `COPPERLINE_AUDIO_PROFILE=1` -- live-audio queue depth and the cpal
  callback counters (callbacks, callback frames, estimated device CCK,
  plus cumulative underrun/overrun/stale-frame totals). The cpal callback
  itself never logs; it only updates atomic counters under this flag.
- `COPPERLINE_REAL_PACING_PROFILE=1` -- the real-speed pacing line:
  retired instructions, raw `m68k` cycles, chip-bus wait CCK, device CCK,
  CPU chip-bus slots, host sleep count/time, wall-time late count/time,
  and, under `[cpu] speed = "fastest"`, the JIT's effective clock
  (`jit_mhz`). Kept separate so CPU/device pacing can be measured without
  enabling the lower-level cpal counters.

Default live-audio warnings are emitted from the producer side at the same
one-second cadence, and only when an underrun, overrun, or stale-frame
counter is nonzero.

(serial-sink)=

## Serial (`serial.rs`)

Paula's SERDAT transmit path lands on a `SerialSink`. The default
`StdoutSink` prints to the host terminal -- this
is how DiagROM's diagnostic stream and the `timing-test/` results are
captured in terminals and CI logs. `TcpSerialSink` bridges the port to a
listening TCP socket (`[serial] mode = "tcp"`, one client at a time) or
dials out to a remote endpoint (`mode = "tcp-connect"` with `connect =
"host:port"` -- the BBS-client wiring), and `PtySerialSink` bridges to a
host pseudo-terminal pair (`mode = "pty"`, Unix only); all are
bidirectional, so an `AUX:` shell on the Amiga side gives a remote
AmigaDOS console. `ModemSerialSink` (`modem/`, `mode = "modem"`) puts a
Hayes-compatible AT modem on the port, dialling or answering TCP
connections, with an optional telnet layer and a scripted-session
transport for reproducible headless runs (see [](../guide/modem)).
`mode = "off"` fits an inert sink: output is discarded and nothing is
received. The browser build swaps in a channel-backed sink that the page
bridges to a WebSocket.

`DeviceSerialSink` (`serial/device.rs`, `mode = "device"`, behind the
`host-serial` feature) is a real host serial port on the same trait: the
`serialport` crate FluxBridge already uses, opened 8N1 with OS flow
control off, so the guest owns the handshake exactly as on a real machine.
The sink is written against its own small `HostSerialPort` trait (read
with a bounded timeout, write, the four line settings, the four modem
inputs, discard, clone), which the crate backend implements and an
in-memory fake stands in for under test, so the whole sink -- threads,
unplug, reopen -- is unit-tested with no hardware. Two background threads
own the host I/O: a reader blocking on the port with a 20 ms timeout, which
samples CTS/DSR/DCD/RI after every return (so a line change is seen within
one timeout) and publishes them as `SerialControlLines` bits in an atomic
the bus reads on each CIA-B PRA read; and a writer draining a 256-byte
bounded queue, which the emulation thread blocks on only when it outruns
the wire (an unthrottled run is paced by the port, as a real machine would
be). The guest's settings follow it onto the port: `baud_changed` maps
the SERPER-derived rate onto the nearest standard rate within 3%
(`host_baud_for`; an off-grid rate is passed through for the driver to
judge), `write_word` infers one or two stop bits from the SERDAT word's
bits above the data (Paula has no stop-bit register; the guest writes
them), and `set_control_outputs` mirrors `/DTR` and `/RTS` onto the pins.
A 9-bit word loses its ninth bit (host UARTs carry eight); a received
byte comes back with bit 8 clear. RI is read but has no CIA pin to land
on, so it is only logged. A read or write error is treated as the adapter
gone: the sink detaches (lines float high like an unplugged cable, output
is dropped) and the reader retries the same path every second, reapplying
the settings and DTR/RTS when it reopens. The sink is a live host boundary
(see [architecture](architecture.md#determinism-and-the-host-boundary)):
`reset_after_timeline_jump` drops the host bytes queued on the abandoned
timeline and keeps the port, and `Bus::adopt_host_resources` then pushes
the restored CIA-B outputs and, through `Paula::republish_serial_line_rate`,
the restored SERPER rate onto it.

A `SerialSink` that can *produce* input must override
`has_pending_input` alongside `read_byte`/`read_word`:
Paula's per-tick UART step takes an idle fast path that skips the receiver
entirely while it reports false -- the TCP and pty sinks poll a counter
there, never a syscall.

The sink is also the device on the far end of the RS-232 cable, so it owns
the handshake inputs. `SerialSink::control_lines` reports DSR, CTS, and
carrier detect as asserted-or-not (`SerialControlLines`); the bus samples
it on every guest read of CIA-B PRA and overlays PA3-5 with the levels the
motherboard's inverting 1489 receivers would present (asserted = pin low,
undriven = pulled high), leaving pins the guest has switched to outputs
CIA-driven -- the same shape as the Centronics status overlay on PA0-2.
The guest's `/DTR` (PA7) and `/RTS` (PA6) outputs are the CIA's own pins,
readable by a host bridge through `Cia::port_a_pins`. The default is an
unplugged cable (every input high), which is what the inert and MIDI sinks
keep; `StdoutSink` is a ready device with no carrier; `TcpSerialSink`
is a modem whose carrier follows the live connection (an atomic flag the
acceptor/reader thread maintains, so the PRA read never touches the
writer lock); `ModemSerialSink` holds DSR and CTS asserted and raises
carrier for a call (or always, after `AT&C0`); `PtySerialSink` is a
null-modem peer with its port open;
`ChannelSerialSink` starts ready-without-carrier and lets the frontend set
the lines (`ChannelSerialHandle::set_carrier`, exported to the browser as
`serial_set_carrier`); `DeviceSerialSink` reports the real wire. The lines
are host-side state like the bytes
themselves -- never serialized, never part of the deterministic timeline.
Paula has no framing-error or parity hardware: a received word always
carries its stop bit(s) set, and `serial.device` computes parity in
software, so neither needs a model here.

CCP serial observability is a host-side tap beside `SerialSink`, not another
serial device. When a control connection subscribes, each successfully
completed transmit word is copied into a 4,096-entry `VecDeque`; the normal
sink receives the same word immediately. Overflow evicts and counts the
oldest observation, so a debugger cannot back-pressure Paula. The tap is
skipped by serde and carried across state loads with the live serial/audio
sinks; disconnecting or unsubscribing removes it.

## MIDI serial bridge (`midi/`)

`[serial] mode = "midi"` (or `--midi-out`/`--midi-in`) bridges Paula's
serial port to host MIDI, behind the default-on `midi` cargo feature -- a
build without it compiles none of this and the mode falls back with a clear
message. The whole thing hangs off one `SerialSink`, `MidiSerialSink`, so
the emulator core is unchanged from any other serial target. The MIDI-Out
target can also be one of two in-process synthesizers instead of a host
port, `mt32` (the Roland MT-32 emulation, [](../guide/mt32)) or
`coppersynth` (the built-in General MIDI synthesizer,
[](../guide/coppersynth)); both render into Copperline's own mixer as
their own stems.

The load-bearing detail is that byte timing survives to the wire. Paula
stamps each transmitted byte with the emulated colour clock it left on
(`SerialTimeAnchor`); `MidiSerialSink` maps that to a host `Instant` and
asks the backend to *schedule* the message for that instant rather than
send it now, so a frame's worth of bytes flushed together still leaves at
the original spacing. Two host-agnostic pieces sit above the backend: a
`MidiFramer` reassembles the single-byte serial stream into whole MIDI
messages (a receiver rejects lone data bytes), tracking running status and
SysEx and passing interleaved real-time bytes straight through; and Active
Sensing (`0xFE`) is forwarded by default -- a real Amiga passes it down the
wire -- and only dropped under `COPPERLINE_MIDI_STRIP_ACTIVE_SENSE=1`.
Input arrives on a lock-free SPSC ring the receiver drains on its idle
fast path, so the poll never locks.

The host connection lives behind the `MidiBackend` trait, chosen by
`cfg(target_os)`: macOS drives CoreMIDI (`coremidi.rs`), Linux the ALSA
sequencer (`alsa.rs`), and Windows WinMM (`winmm.rs`); any other target gets
`stub.rs`, which enumerates nothing and refuses to open. Each backend links its
platform library directly with no wrapper crate, and each maps the
scheduled send onto that platform's timed-delivery primitive: a CoreMIDI
packet timestamp, an ALSA real-time queue event, or -- since WinMM carries no
timestamp -- a scheduler thread that fires each message when it comes due. A
new backend implements `send`/`set_output`/`set_input`/`current_output`/`current_input`
plus free `enumerate`/`open`; nothing else changes. The raw FFI is
layout-sensitive -- CoreMIDI packs its packet list to 4 bytes, the ALSA
`snd_seq_event_t` scheduling helpers are header-only inlines whose field writes
are replicated by hand, and WinMM's `MIDIHDR` is packed -- so the mirrors are
pinned with compile-time layout assertions and want checking against live MIDI,
not just review.

On macOS the process holds exactly one `MIDIClient`, created at first use
(enumeration included) and never disposed. CoreMIDI's link to the MIDIServer
daemon is per-process and does not recover: the daemon exits a few seconds
after the system-wide last client is disposed, and a process whose link dies
that way cannot create a client again until it is relaunched. The one held
client keeps the daemon running for the app's lifetime; each machine's
backend owns only its ports.

Two debug knobs help tell a dead path from a routing one:
`COPPERLINE_MIDI_DEBUG=1` reports per-second tx/rx byte counts and the
first bytes sent (no tx while a song plays means the guest is not driving
serial, i.e. the fault is upstream of the bridge); `=2` decodes every
message in each direction. `COPPERLINE_MIDI_IMMEDIATE=1` bypasses
scheduling and sends each message for immediate delivery, to separate a
timing problem from a connection one.

## Parallel port peripherals (`parallel.rs`, `sampler.rs`)

The Centronics port's peripheral boundary is the `ParallelPort` trait.
CIA-A port B (`$BFE101`) carries the eight data pins and CIA-A's `PC`
output is the active-low printer strobe: the bus forwards each strobe
with the physical pin levels, and a peripheral that accepts the byte
returns true, which the bus turns into the printer's active-low `/ACK`
edge on CIA-A FLAG. An input peripheral instead drives the data pins
itself on every CIA-A port-B read. The status lines BUSY, POUT, and SEL
are CIA-B port A pins 0-2, peripheral-driven inputs with motherboard
pull-ups. The default null peripheral is an unplugged cable: it neither
acknowledges nor drives any pin, and the pulled-up status lines read all
high.

`[parallel] device = "joystick-adapter"` is not a `ParallelPort` peripheral
at all: the four-player adapter's switches live in the deterministic
`InputState` (see the Input section above) and the bus overlays them on
the CIA reads, so save states and reverse replay carry them like any
other controller.

`[parallel] device = "printer"` captures strobed bytes to the configured
output file (`FileParallelPort`), holding the status lines at
ready-online levels (SEL high, BUSY and POUT low) -- without those,
`parallel.device` polls BUSY forever and never sends a byte. `device =
"sampler"` fits the classic mono 8-bit parallel-port digitizer
(AMAS/DSS-class, modelled on the open-amiga-sampler schematics): a host
capture stream fills a ring in real time and each port-B read returns
the sample for the elapsed *emulated* time, so recordings line up
however fast or slow the Amiga polls. Samples are 8-bit offset-binary
(128 = silence), host left and right are summed to the mono input, and
the preamp gain is clamped to +/-24 dB. `COPPERLINE_SAMPLER_DEBUG=1`
logs the captured input level about once a second -- a CLI VU meter for
checking the host microphone is feeding the port.
