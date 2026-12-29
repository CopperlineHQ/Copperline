# CPU integration

## The wrapper and the bus adapter

`M68kMachine` (`src/cpu.rs`) uses the pure-Rust m68k core. Copperline and the
conformance runner use the same crates.io release,
[`m68k` 0.20.0](https://github.com/benletchford/m68k-rs/releases/tag/m68k-v0.20.0).

The core sees
the machine through an adapter implementing its `AddressBus` trait, so
every CPU-visible access -- RAM, ROM, custom registers, CIA, RTC,
autoconfig, Gayle, Akiko -- routes into the shared `Bus` and is billed in
colour clocks:

- Chip and slow RAM go through chip-bus arbitration
  (`grant_cpu_bus_access`) and genuinely wait for free slots.
- Fast RAM, ROM, and other external-bus targets are billed at the CPU
  clock (`cpu_external_access`), scaled by `cpu_clocks_per_cck` with
  sub-CCK carry so accelerated clocks bill fractional costs exactly.
- Unmapped space bills one ordinary external cycle per 16-bit bus cycle
  the access performs (an aligned word is one cycle; a misaligned word
  on 020+ is two), not one per byte of the sized access. On a real CD32
  (`tools/cd32-probe` rows URD/ROMRD/ULRD/UWR), a word-read loop over the
  empty $A80000 expansion window runs at exactly the Kickstart-ROM pace
  (12.0 CPU clocks per CMP.W (A4)+/DBF iteration), so unmapped reads take
  the fast `cpu_external_access` class. Dropped unmapped writes are posted
  and earn a one-clock overlap credit so the measured 8.0-clock write+DBF
  cadence lands. exec's ROMTAG scan word-reads that window for seconds at
  CD32 boot, which is why the earlier per-byte slow-class billing started
  the boot show visibly late.
- Addresses are masked to the model's bus width: 24-bit for
  68000/68010/68EC020, 32-bit for 68020/68EC030/68030/68EC040/68040/68EC060/68060.

Selectable models: 68000, 68010, 68EC020, 68020, 68EC030, 68030, 68EC040,
68040, 68EC060, 68060 (setting `[cpu] fpu = false` on a 68040 or 68060
models the FPU-less 68LC040/68LC060).

`[cpu] fpu` fits a 68881/68882 to any 020 or 030; it is on by default
for the 68040 and 68060, whose FPU is on-die. The `m68k` core executes
the 6888x instruction set in true 80-bit extended precision via a
pure-Rust software floating-point engine
([`softfloat.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.17.1/src/fpu/softfloat.rs)).
It models arithmetic (add, sub, mul, div, sqrt, and the single-accuracy
FSGLMUL/FSGLDIV, which round the mantissa to 24 bits but keep the
extended exponent range -- gcc -m68040 emits them for `float` arithmetic,
and the Linux/m68k kernel FPSP has no emulation entry for them, so a
Line-F there is a userspace SIGILL), ordered compare, round-to-integer,
scale, getexp/getman, the format conversions, FMOVE/FMOVEM in every
operand format (including packed decimal), the constant ROM,
FBcc/FScc/FDBcc/FTRAPcc, the control registers, the FPCR rounding
mode/precision, the FPSR exception/accrued bytes, and the FSAVE/FRESTORE
state frames. The state frame is NULL after reset and, once the FPU has
been touched, the CPU's own IDLE frame: the 68881-style $18-byte frame on
020/030 systems, the 68040's four-byte ($4100) idle frame on the 040, and
three long words on the 060 (see [The 68060](#the-68060)).
Guests validate the size byte, and Linux/m68k's sigreturn kills a process
whose saved FPU frame carries a foreign size. FMOD/FREM compute the exact
remainder and the FPSR quotient byte. This covers Kickstart's detection
and per-task FPU context switching.

The transcendentals (FSIN/FCOS/FTAN, FASIN/FACOS/FATAN, the hyperbolics,
FETOX/FETOXM1/FTWOTOX/FTENTOX, FLOGN/FLOGNP1/FLOG2/FLOG10) and FSINCOS run
in extended precision too: a double-`FloatX80` ("double-double",
~128-bit) layer
([`dd.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.17.1/src/fpu/dd.rs))
evaluates Taylor/atanh series over reduced ranges and rounds the result
to extended under the FPCR mode, setting INEX and the domain flags
(OPERR/DZ). Accuracy is validated against an arbitrary-precision oracle
(the pure-Rust `astro-float`, a dev-only dependency;
[`fpu_accuracy.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.17.1/tests/fpu_accuracy.rs)):
every function is within 1 ULP across a wide sweep and all four rounding
modes, and round-to-nearest is correctly rounded in practice. The results
are not chip-bit-exact -- the real 6888x uses its own CORDIC/polynomial
microcode, and on a bare 68040 these instructions trap to a software FPSP.

The 68000's per-instruction cycle counts in the `m68k` core have been
corrected to exact totals across the SingleStepTests 68000 cycle corpus
([validation details](https://github.com/benletchford/m68k-rs/tree/m68k-v0.17.1#validation--testing)),
which is what makes cycle-budgeted pacing trustworthy. Instruction
semantics are also checked against Toni Wilen's WinUAE cputest suites
(generated register and memory states): `crates/cputest-runner` drives the
test sets against the same `m68k` release as the emulator. Every PR runs a
fixed 68020/030/040/060 subset with full extension addressing and 32-bit
addresses, plus asset-free MMU translation/protection/fault-frame tests and
interpreter-versus-native-JIT comparisons, including MMU-on and rewritten
hot code. The JIT test requires compiled trace execution; decoded fallback
cannot satisfy it. Scheduled/manual `cputest.yml` runs add the full generated
instruction sets for 68000 and 68010; the bounded 020+ gate runs there too.

The generated corpus checks registers, stores and exception numbers. Its
length-prefixed detailed exception-frame records are **not validated** by
the current C adapter; the separate MMU tests cover selected fault-frame
fields, not exhaustive pipeline/exception conformance. These are functional
checks, not a 020+ cycle-timing qualification. See the
[runner instructions](../../crates/cputest-runner/README.md) for local commands
and the exact PR opcode list. Empty, incomplete, stale and zero-case corpora
fail instead of reporting success.

The lockfile workflow also runs `python3 tools/check-m68k-locks.py`, which
requires the root application, player, web, libretro and conformance runner to
resolve the same m68k version and source. The core's own unit and native JIT
suites run in the core repository's CI; Cargo does not run dependency unit
tests as part of Copperline's suite. The standalone runner tests execute our
checks against that resolved package directly. Require the stable
`CPU conformance (020+)` check in branch protection alongside lockfile sync
to block an untested dependency bump; a workflow file alone does not make a
check mandatory in GitHub repository settings.

## The batch/JIT execution mode

`[cpu] jit` (experimental, 68020+) swaps the per-instruction precise loop
for the core's instruction-budgeted batch path
(`CpuCore::run_batch`): hot straight-line runs and self-loops execute as
compiled Cranelift traces (the `cpu-jit` cargo feature; without it, wasm
builds included, the same trace machinery runs interpreted). The native
build also compiles loops that test or compare a directly mapped memory
location and branch back to repeat the test. Polls of custom or CIA
registers leave the trace at the read. A turn of such a loop that comes
back to its head has changed nothing but the condition codes, and no
device advances inside a batch, so every turn left in the batch's budget
would repeat it: the core executes one turn and retires the rest of the
budget without executing it. The instruction count, and so the time
billed, is what running every turn would have given. Copperline services
devices between batches, and the next batch reads the operand again.

Local memory reaches the core as direct-memory regions, read and written
without a bus call. The primary window (`AddressBus::fast_mem`) is the
fast-RAM bank the batch starts executing in, else the bank it covered last
(a call into ROM or an interrupt handler in chip RAM keeps its caller's
bank, with the caller's stack and data), else the largest bank. Following
the code matters because the guest decides where things live: Kickstart 3.2
on an A3000 gives the motherboard RAM it sizes itself a higher allocation
priority (30) than a Zorro III board (20), so with 16 MB on the motherboard
and a 256 MB board, ExecBase, libraries and programs land in the smaller
bank first.

Up to eight further regions (`AddressBus::fast_mem_regions`) cover
read-only main and extended ROM and the other motherboard, accelerator and
Zorro fast-RAM banks, and then the boot ROM of any expansion board that
declares it plain (`ZorroDevice::plain_rom`). Copperline's own boards do:
`copperhf.device` and the HOSTFS handlers execute in place from their board
windows, and through the device path every opcode word they fetch is a
two-colour-clock expansion-bus access that also flushes the timed devices.
Mapped as local memory that code runs like Kickstart's, in deadline-bounded
batches and compiled traces, which more than halves the emulated time
small-file traffic on a `copperhf` volume takes. Only the ROM bytes are
mapped: a board's registers, tables and pools, and every write to its
window, stay on the device path, and the precise core keeps the
expansion-bus timing for all of it. The core holds the ROM's address until
its batch returns, and the batch can contain the access that makes the
board reset or rebuild itself, so a board keeps those bytes in one place
for as long as it exists: the services board writes its power-on image
back into the same storage when its DiagPoint rings the doorbell. Chip and
slow RAM, the boot-time ROM overlay, WCS and every other device or cartridge
mapping stay on the bus. A store or a whole read-modify-write instruction
aimed at ROM, and an access that crosses a region boundary, falls back to
the bus before the instruction changes any register.

The host pointers are taken afresh for each native batch and never
serialized. Which regions exist is worked out once and reused by the
batches that follow (a batch ends at every shared-bus access, so OS code
starts one every few dozen instructions) until something that can move a
mapping happens: a write to anything but memory or the custom chips, RESET,
a new primary bank, or the end of the CPU slice. Custom-chip writes are
exempt because no register there moves a CPU mapping and the OS writes
INTENA for every `Disable` and `Enable`. The primary bank choice is saved
with the machine (`MachineRuntimeState::jit_window_bank`): with more banks
fitted than the table holds it still decides which accesses allocate cache
lines, so it is emulated state, not only host speed.

The timing contract is deliberately approximate
(`M68kMachine::step_slice_jit`):

- every retired instruction is billed a flat single CPU clock, converted
  to colour clocks at the configured clock ratio, and fast-RAM/ROM
  accesses bill nothing (an ideal zero-wait external bus) -- the machine
  behaves like a perfect pipelined accelerator whose throughput tracks
  `[cpu] clock_mhz` directly, e.g. ~50 MIPS for a 50 MHz 68040 in fast
  RAM. At a fixed clock this is deterministic; the opt-in
  `[cpu] speed = "fastest"` (below) varies the clock with the host;
- chip and slow RAM accesses still arbitrate into DMA slots through the
  normal `CpuBus` paths and advance the beam as they land (that bus is
  shared silicon), and CIA/RTC accesses keep their E-clock costs, keeping
  chipset side effects ordered against display DMA;
- a batch of code in fast RAM or ROM runs at most 4096 instructions and
  stops at the CPU's event horizon (`Bus::cpu_event_horizon`, the same
  one a CPU halted in `STOP` naps to; see "Interrupts and STOP" below):
  the next CIA timer or alarm, a CIA interrupt reaching Paula's request
  input, Copper wake-up, blitter completion or interrupt, audio, floppy,
  storage or expansion-board, serial, keyboard or pot event, or a pending
  interrupt's recognition latency; then at the end of the scanline, and in
  any case within 64 colour clocks. The budget converts that horizon to instructions with both
  fractional clock carries, so a batch overshoots it by at most one
  instruction. Because the batch ends at the end of the line or 64 colour
  clocks on at the latest, the horizon it asks for
  (`Bus::cpu_event_horizon_before`) stops looking for the Copper's
  wake-up there: a `WAIT` for a position further down the frame is
  otherwise searched for line by line at the start of every batch;
- inside such a batch the core reports each completed instruction through
  `AddressBus::batch_boundary`, which only records the count: no device
  advances while the batch runs from local memory. Because it runs before
  every decoded instruction, the hook compares a cached interrupt level and
  stop condition against the SR mask; when no interrupt is pending, no host
  stop is active, and no shared-bus fetch is waiting to complete, a fast
  `JitTiming::quiet` flag lets the inline boundary hook check only whether a
  shared-bus access occurred. Only a shared-bus access or a prefix flush, the
  sole ways the interrupt state can change mid-batch, clears `quiet` and makes
  it read the chipset again. `CpuBus` bills the
  completed prefix when something could observe it -- before a chip-bus or
  device access, a cache-control operation or RESET -- and the host bills
  the rest when the batch returns. A chip-bus or device access ends the
  batch at the next instruction boundary, so the chipset catches up before
  more local code runs. An instruction fetched from chip or slow RAM
  completes first: yielding between its fetch and dispatch would make the
  core fetch it again;
- the words of an IDE data block are the exception to that rule
  (`CpuBus::jit_data_port_cycle`). A programmed-I/O driver moves every
  sector through one register, 256 words at a time, and ending a batch at
  each word cost more host time than emulating the chipset for it. The
  Gayle and A4000 ports sit off the chip bus, and until the word that ends
  a DRQ block a data-register cycle only steps the drive's buffer: ATA
  changes INTRQ, BSY, DRQ and the task file at a block boundary alone
  (`AtaBus::within_block`). So once an ordinary access has reached the
  register and left the block open, the batch carries on across the words
  that follow. Each still takes two colour clocks. The chipset is given
  them later, in one step with the CPU clocks billed between them: before
  the next access that is not such a word, or when the batch ends. The
  clocks are exactly those the ordinary path would have counted, and the
  event horizon still ends the batch: the boundary after each word checks
  that the rest of the instruction budget fits before the deadline, since a
  compiled trace may retire all of it without another check. A batch that
  continues a transfer starts with a smaller budget, at most 128
  instructions and a quarter of the horizon, to leave the time to the
  words.

  The guest cannot tell the difference, and the machine is in the same
  state afterwards, down to the bytes of a save state. (The registers the
  core sets aside for fault recovery are the possible exception: with or
  without a transfer, they depend on whether the last instructions ran
  from a compiled trace.) These take the ordinary path: the last word of
  each block; the first word of the next while the INTRQ raised between
  them has yet to reach Paula, which the device tick of that access delivers
  (`Bus::ide_interrupt_in_flight`); every word of a copy to or from chip RAM, whose
  chip-bus cycles must find the beam where it is; and all of them while a
  watch, the frame analyzer or another observer follows the bus, a Buster
  bus master or a cartridge is fitted, or a device's state depends on how
  its time is divided into ticks (`Bus::device_batch_limit_cck`: a floppy
  drive settling, a CD drive playing audio). A spare-time burst (below) is
  a single batch, so it ends at its first data word as before;
- a batch that starts in chip or slow RAM keeps the coarser lump model:
  it runs at most 64 instructions with no deadline prediction, declines
  the core's boundary calls (`AddressBus::wants_batch_boundaries`), and
  its CPU clocks are billed in one lump when it returns. Its bus accesses still arbitrate and advance the beam as they
  land, but the CPU time between them is not interleaved exactly, and
  interrupts wait for the batch to end, so their latency there is bounded
  by the batch size rather than modelled. Exact billing cost host time on
  every instruction there and made chip-RAM polling loops about a third
  slower to emulate; software whose timing depends on chip-RAM code needs
  the precise CPU mode. A spare-time burst (below) still runs one
  instruction there, since a shared-bus access ends it. A lump captures
  its direct regions when it starts, so a board it configures becomes
  direct, and leaves the cache models, from the next batch. It also holds
  those regions until it returns, through any device write or RESET it
  executes, where a batch of local code ends at such an access and the
  next one maps afresh. So a lump is never handed a board's boot ROM as a
  direct region (`CpuBus::withhold_board_roms`): a RESET or a
  configuration write can unmap the board under it. Its accesses to the
  ROM go through the bus instead, which looks the board up where it is
  configured now, takes its current bytes and bills the same nothing.
  This is how a board's expansion-init code runs on a machine with no
  fast RAM: Kickstart calls each DiagPoint from a copy in RAM, which is
  chip RAM there. RAM banks stay direct in a lump, so a board's RAM that a
  RESET unconfigures stays readable there until the lump returns, at most
  63 instructions later. A
  one-instruction batch gets no direct pointers (it cannot enter a native
  trace), but its local accesses keep the same cache exclusions as the
  batches around it.
  A slice reuses those exclusions on the same terms as the region list
  above; slice entry and state adoption always rebuild them;
- interrupts are recognized at batch boundaries from the live
  INTENA/INTREQ state, and a fast-RAM or ROM batch also ends as soon as a
  pending level rises above the mask (an SR write unmasking it, say). A
  level the boundary cannot deliver is never left in the core, since the
  batch would take it as soon as the mask drops without recomputing INTREQ
  (a spurious handler re-entry). Posted-write overlap during interrupt
  entry is charged to the interrupt itself;
- a slice that runs and then executes STOP is billed only its executed
  time -- the idle period is the next slice's event-bounded fast-forward,
  exactly like the precise path's STOP handling;
- traps surfaced by the batch (A-line/F-line/TRAP/BKPT/illegal) are taken
  as their real hardware exceptions, mirroring the precise loop's no-op
  HLE policy.

The on-chip cache models stay active under JIT: on a real accelerator it
is exactly the caches that let chip-RAM-resident code run at CPU speed
instead of paying chip-bus arbitration on every fetch, so bypassing them
made a fast-RAM-less Workbench measure 3x slower under JIT than precise.
A cache hit serves the access with no bus cycle; a miss pays the real
chip-bus (or zero-wait external) cost. A MOVEC to CACR or a CINV/CPUSH
inside a batch reaches the models before the next fetch, as on the CPU:
the core hands it to `CpuBus` through `AddressBus::cache_control` as the
instruction completes. Code that is rewritten, has its cache cleared
and runs again within one batch (LoadSeg over previously cached chip
RAM, then CacheClearU) therefore executes the new bytes.

The fastmem window is offered with the cache models present. The core reads
and writes the window directly, past every `CpuBus` method, so a store
there never reaches the data cache's write-through invalidation, and the
instruction cache does not snoop anyway: a line held inside the window
would serve stale bytes to the accesses the batch still sends through the
bus (instructions the full dispatcher runs, extension words, exception
frames). The models therefore hold no lines inside the window while the
core has it (`CpuBus::keep_caches_out_of_window`): capturing a window drops
the lines it overlaps, and a miss there allocates nothing. Under JIT a
fast-RAM access is free whether it hits or misses, so nothing is lost. The
exclusion covers every offered region, ROM included: capturing a mapping
drops the lines it newly covers, a batch that runs with no direct regions
lets the bus path cache them again, and a restored state rebuilds the list,
with its evictions, on its first batch. Chip RAM is never offered and stays
cached. Code inside any region is coherent the moment it changes, whether
the guest rewrites it or a device DMAs it there (LoadSeg through copperhf):
compiled traces compare their code bytes on every entry, and no cache line
can hold the old bytes. All regions are withheld while something must see
every plain fast-RAM access: memory-write debug hooks, the heatmap, SMC
detection, and injected bus faults force each access back onto the bus.
Arming any per-instruction debug or diagnostic hook (breakpoints, watches,
traces, `COPPERLINE_DBG_*`) drops the whole slice back to the precise loop,
so the debugger always sees every instruction.

The accesses a batch still sends through the bus take a shortcut of their
own (`CpuBus::jit_local_read`, `jit_local_write`): while a batch runs,
`CpuBus` keeps descriptors of the regions it offered and serves a read,
fetch or RAM write inside one straight from memory. Nothing is skipped that
the batch contract uses, since such an access bills no bus time, finds no
cache line, has no watch, heatmap or fault injection to pass (their
presence withholds the regions) and takes no interrupt sample (the batch
path reads the live level). For the same reason an access that does go
through the bus keeps no interrupt sample on a JIT machine
(`CpuBus::sample_ipl`): it only lets a staged CIA request that is due
reach Paula, and switching JIT off takes one sample for the precise
core's first boundary. A state saved by a JIT machine records the level
a sample taken at the save would latch, so a precise core that resumes
it starts the same way. About one instruction in eight of compiled C
still goes through the bus this way, so the ordinary decode of every such
access had been a measurable share of host time. The descriptors are
dropped the moment `run_batch` returns: exception entry, interrupt service
and the precise loop always take the ordinary path.

The regions hold physical addresses, and they stay in use when the guest
enables the MMU (bundled AROS does at boot, as do mmu.library, MuForce and
Linux/m68k). The core then translates each direct access through the
transparent-translation registers and the ATC alone, never a table search.
An access they cannot map into the window -- an ATC miss, a cached
translation the access would fault on, a page-crossing access, a physical
address outside every region -- runs on the ordinary bus path, which searches
the tables (billing the descriptor reads) and raises the fault with the
precise core's frame. The core translates before it calls `CpuBus`, so the
cache models see the same physical addresses as the regions and keep no
lines inside them under translation either. Compiled traces translate the
same way, and are re-recorded if the guest switches the MMU on or off
under them. While the window translates, no 68030 ATC hit records a use in
the replacement order -- not through the window, a trace or the bus path --
so entries age by when table searches loaded them (the precise core keeps
least-recently-used replacement). Table searches happen at the same
instructions whether a trace or the interpreter runs them, so that saved
state does not depend on what the trace JIT has compiled: a resumed state,
whose JIT caches start empty, behaves like the uninterrupted run.

The host-side instruction profiler (`profile::samples::InstructionSampler`)
retains at most 262,144 pending instruction/IRQ records, about 42 MiB on
64-bit hosts. Both producers check the cap before constructing a record or
unwinding a stack. Overflow drops new records without altering CPU execution,
increments a saturating counter, and warns once per sampler lifetime. Draining
or clearing the buffer allows sampling to resume but preserves the counter.
The profile status and summary retain the loss count after the sampler stops.
This bound is independent of frame polling, so a debugger execution path that
does not drain samples cannot grow the buffer indefinitely.

(jit-fastest-speed)=
### Fastest possible (`[cpu] speed = "fastest"`)

The opt-in host-adaptive mode, WinUAE's *Fastest possible*, keeps the
chipset, audio and emulated time in real time and gives the CPU whatever
host time each frame leaves. It adds no second timing model; two
mechanisms share the paced frame:

- The regular quantum runs at an adaptive clock.
  `M68kMachine::set_jit_speed_factor` divides every CPU clock the JIT path
  bills (the flat per-instruction clock and the exception and interrupt
  entry costs) by a factor, kept as a 16.16 fixed-point divisor with its
  sub-clock remainder carried across batches. Dividing the CPU's own
  clocks is exactly a faster CPU clock: chip-bus and CIA accesses keep
  their bus-time costs, fast RAM and ROM stay free, and beam, DMA and
  interrupt delivery remain as consistent as at any fixed `clock_mhz`. The
  emulator's speed governor picks the factor and never lets it drop below
  1, the configured clock ([the pacing chapter](#jit-fastest-pacing)
  describes the control loop). At a factor of 1 the divisor is unity and
  the billing path is the unscaled one.
- The time left before the frame is due runs spare-time bursts
  (`M68kMachine::step_jit_spare_slice`) with a zero divisor: instructions
  that touch only fast RAM and ROM consume no chipset time at all. A burst
  retires at most 4096 instructions. Chip-bus and device accesses keep
  their normal cost and advance the hardware, and interrupts are
  recognized between bursts. STOP, a debugger stop or slice preemption
  ends the phase, as does a cumulative 256 colour clocks (about 72
  microseconds) of chipset progress, so a polling loop cannot run the
  devices through the whole spare interval; only the instruction that
  crosses that budget can overshoot it. The divisor and both fractional
  carries are restored before the call returns, so no burst state ever
  reaches a save state.

Neither mechanism runs outside paced quanta: fixed clocks and unpaced
headless runs keep their deterministic billing. [](jit-performance.md)
describes how to measure the mode.

The 68000 and 68010 never take the batch path. On the small-box machines
every CPU cycle drives the one bus shared with Agnus, and the floating-bus
model is prefetch-order dependent: Kickstart's diagnostic-ROM probe
(`CMPI.W #$1111,(A1)` against unmapped `$F00000`) relies on the prefetch
queue having fetched the following words so the undriven bus does NOT
float to the immediate just read. The batch contract runs without
prefetch, which lands the float on the immediate and false-detects a
diagnostic ROM. `[cpu] jit` on these models logs a note and stays
precise.

### CPU-core batch extensions

`m68k` 0.15.0 was the first release with the two batch extensions
Copperline depends on:
[PR #222](https://github.com/benletchford/m68k-rs/pull/222) added the
`AddressBus::batch_boundary` callback (and `wants_batch_boundaries`, which
lets a host decline it for a batch) and
[PR #223](https://github.com/benletchford/m68k-rs/pull/223) the extra
physical RAM/ROM regions (`FastMemRegion`). Every Cargo workspace resolves
the same `m68k` source (see the lockfile check above).

(cpu-core-conformance-fixes-awaiting-upstream)=
### CPU core release and conformance fixes

The pinned core includes the CPU, FPU and MMU conformance fixes from
`m68k` 0.17.1 described below. That release also adds faster indexed
operations and memory accesses under translation
([PR #264](https://github.com/benletchford/m68k-rs/pull/264)).
A decoded batch can reuse a translated instruction page when a single fastmem
region covers the whole page. A native trace can use a live 68040/68060 data
ATC hit for a 4 KiB page in the primary window. A write that needs to set the
modified bit goes through the normal translation path.

- **Integer core and exceptions.** DIVU/DIVS clear C on overflow and before
  a zero-divide exception. CAS and CAS2 set the flags of `<ea> - Dc`. An
  instruction that takes a non-trap exception (illegal, line A/F,
  privilege violation) is not traced, and the 68040/68060 do not report a
  trace pending with TRAP, TRAPV, CHK or a zero divide. CALLM and RTM are
  illegal instructions on the 68030 and later. RTE accepts each model's
  own frame formats ($3 on the 68040/68060, $4 on the 68LC040/68EC040, $9
  on the 68020/68030; no throwaway frame on the 68060).
- **Address-error frames.** The 68000 stacks its seven-word group 0 frame
  in hardware order (status word lowest, PC highest), with I/N clear
  during instruction processing, the full 32-bit access address, program
  space for a PC-relative operand, and the prefetch address as the stacked
  PC; the layout and PC are checked against the SingleStepTests hardware
  traces. The 68010 frame carries the special status word and the fault
  address. The 68020/68030 stack the format $B bus fault frame for an odd
  instruction fetch, the 68060 the format $2 frame the 68040 already had.
  Where the manual is silent, the 68000 follows the vAmigaTS
  `CPU/Exceptions/StackFrame/addrerr11`-`43` tests, each photographed on
  an A500. A fault does not undo an address register update the CPU has
  already written back: a `-(An)` operand read leaves An decremented,
  and a fault on the destination of MOVE, CMPM or ADDX/SUBX keeps the
  source register's update, while `(An)+` and MOVE.L to `-(An)` leave An
  as it was. JMP, JSR and DBcc to an odd target fault inside the
  instruction, on the 68010 as well: JSR has pushed nothing, and DBcc
  faults even when its counter has expired. The PC the 68000 stacks for
  them depends on the instruction. It is the opcode address + 2 for
  DBcc, for JSR `(An)` and `(d16,An)` and for every JMP mode: JMP
  `(An)`, JSR `(d16,An)` and DBcc are the photographed cases, and the
  SingleStepTests traces give the same value for JSR `(An)` and the
  other JMP modes. The remaining JSR modes (indexed, PC-relative and
  absolute) have no photograph and keep the SingleStepTests value, the
  address of the next instruction: opcode + 4, or + 6 for `JSR xxx.L`.
  PEA with an odd stack pointer and MOVEM `(d8,An,Xn)` stack their
  measured PCs, MOVE.B/.W set the CCR before the destination write, and
  DIVU overflow sets N and clears Z. The 68010 keeps the core's restart model: a full
  register rollback, and the instruction's own address as the stacked
  PC whatever the instruction (an odd `JMP (An)` at `$2000` stacks
  `$2000`, where the 68000 stacks `$2002`), so its frames match
  hardware only in the special status word, the fault address and the
  CCR. The debugger's exception stop is separate from both frames: for
  an odd jump target it reports the address of the jump instruction
  itself as the faulting PC on the 68000 and the 68010, and the odd
  target from the 68020 on.
- **FPU.** Enabled exceptions (BSUN, SNAN, OPERR, OVFL, UNFL, DZ, INEX)
  are taken through vectors 48-54. A signalling NaN raises SNAN alone.
  FPCR and FPSR read their unused bits as zero. FRESTORE validates the
  frame and takes a format error for one the FPU does not accept; the
  68040 idle FSAVE frame is the four-byte one. The 68040 rounded opmodes
  (FSADD, FDMUL, FSSQRT and friends) take the F-line exception on a
  6888x. FMOVECR rounds per FPCR and reports INEX2; packed-decimal
  conversions report their inexact results; the IEEE-nonaware predicates
  set BSUN on an unordered condition. An extended operand with a zero
  mantissa is a zero whatever its exponent field holds (dividing by one
  used to panic the host). With its trap gate clear the 68040 saves the
  unimplemented-instruction and busy state frames, traps denormalized and
  unnormalized operands, and completes or reports what an FRESTOREd frame
  describes.
- **MMU.** Table searches write the used and modified bits back into the
  descriptors on the 68030, 68040 and 68060 (an ATC entry loaded by a read
  is re-walked by the first write to set M). 68040 PTEST reports the page
  descriptor's fields in MMUSR. A fault on the later part of a page-split
  access sets the misaligned-access bit of the 68040 SSW / 68060 FSLW. A
  write through a write-protected 68040/68060 transparent-translation
  register faults, and the 68060's TTRs are matched at all. The 68030 TT
  registers are decoded at their documented bit positions, the root
  pointer and long-descriptor limits are enforced, and PTEST level 0
  searches the ATC.

Register-destination arithmetic exceptions can stay pending until the next
FPU instruction. The 68060 saves and restores its EXCP frame. With the guest
software package enabled, the 68040 and 68060 trap arithmetic overflow and
underflow even when their enable bits are clear. On both models, FMOVE to
memory or a data register still completes without taking an arithmetic
exception, and rounding to single or double precision retains the extended
exponent range. PMOVE still omits the MMU configuration exception. The PMMU checks write permission on the first read of
a locked TAS, CAS or CAS2 operand. On the 68030, transparent translation
of that operand requires a TT register with RWM set. A fault releases the
bus before stacking the frame and records the read-modify-write status
in the 68010/020/030 SSW, the 68040 SSW or the 68060 FSLW.

On a failed 68040 CAS2, Copperline writes the original value back to
destination 1 to end the locked transfer. The programmer's reference
names destination 1, while the 68040 user's manual describes the last
operand read. The external operand order has yet to be verified on
silicon. [M68000 Family Programmer's Reference Manual, p. 4-68](https://www.nxp.com/docs/en/reference-manual/M68000PRM.pdf)
and [M68040 User's Manual, section 7.4.5](https://www.nxp.com/docs/en/reference-manual/MC68040UM.pdf)

The boundary callback is a no-op for ordinary embedders; Copperline uses
it to keep hardware accesses ordered without calling the host from every
instruction inside a native trace. Its batch accounting is transient: the
persistent CPU-clock and 16.16 remainders return to `MachineRuntimeState`
before a save or rollback can happen.

## Prefetch

The 68000's two-word instruction prefetch queue (IRD/IRC) is modelled in
the `m68k` core
([`prefetch_queue`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.17.1/src/core/cpu.rs)):
the next opcode is fetched before the current instruction finishes, so
self-modifying code that overwrites the *next* instruction executes the
stale pre-write word (real MC68000 Class 1 SMC behaviour), while a taken
branch flushes and refills the stream from the target. The queue lives in
the backend core rather than a Copperline-side bus cache, because correct
flushing depends on the CPU's own control flow, exceptions, and
interrupts. It is gated to the 68000 and 68010 (`prefetch_enabled`);
68020+ fetch directly at PC through the bus adapter (their real pipelines
hide behind the instruction cache model instead). Chip-RAM probes pin both
cases: `cpu_prefetch_probe_documents_self_modified_next_opcode_behavior`
(stale fall-through) and
`cpu_prefetch_probe_branch_refetches_self_modified_chip_ram_target`
(branch refetch).

MC68000 division spends its internal computation interval before the final
prefetch. DIVS with a nonnegative dividend and negative divisor, excluding
early absolute overflow, samples IPL two CPU clocks before that prefetch.
The backend exposes this through `AddressBus::ipl_poll_internal`: Copperline
takes a fresh sample at that synchronized internal boundary and holds it
through the later prefetch until the instruction-boundary decision. This
differs from `ipl_hold_sample`, which retains a preceding bus access's sample.
The fetch position and total instruction duration stay unchanged. One ROM
measurements on the PAL A500 support this sign-dependent poll point; ordinary
instruction and host IRQ propagation timing remain separately testable.

The two-CCK boundary and four-CCK operand leads are calibrated for internal
Paula sources and now also apply to requests tagged as CIA-fed after their
separate CIA-output and Paula-input stages. Software-set `INT_PORTS` and
`INT_EXTER` retain the no-lead deadline; the source bit alone does not identify
physical propagation. The first forwarded CIA request has its own eligibility
deadline, while a held CIA input reasserts through the ordinary recognition
delay after Paula acknowledgement. See [CIA output phase and raw request
visibility](timing.md#cia-output-phase-and-raw-request-visibility) for the
measured stages and remaining external-source phase uncertainty.

Instruction handlers can move the final prefetch earlier than the generic
end-of-instruction top-up when 68000 microcode does so. That matters for
register-only forms too: immediate ALU and CMPI to `Dn` perform the final
prefetch before the data-register write or compare flags, and long register
forms spend their trailing internal clocks after that prefetch. Plain
`CMP.L <ea>,Dn` computes its flags before the final prefetch, then spends its
2-clock long-compare tail after that prefetch. Long `ADD/SUB/AND/OR <ea>,Dn`
forms write `Dn` before the final prefetch, then spend their 2- or 4-clock
long-ALU tail after it depending on whether the source operand came from memory.
`ADDA/SUBA` and `CMPA` likewise place their address-arithmetic tail clocks after
the final prefetch. `EOR Dn,Dm` follows the memory-destination EOR ordering:
flags are computed first, then the final prefetch/tail runs before the `Dm`
writeback. Register `ADDX/SUBX Dm,Dn` also poll IPL on the final prefetch before
writing `Dn`, with long forms flushing their 4-clock tail first. `MOVE SR,Dn`
also waits until after the final prefetch and 2-clock tail before storing the SR
word into `Dn`. `MOVEA <ea>,An` has no flags or tail clocks, but still delays
the `An` update until after the final prefetch and IPL sample. The privileged
`MOVE An,USP` and `MOVE USP,An` forms use the same
prefetch-before-register-update point. Status-register writes also have
instruction-specific side-effect timing: `MOVE <ea>,CCR/SR` and
`ORI/ANDI/EORI #imm,SR` spend their internal status-write delay before the
architectural CCR/SR mutation and post-write refill, while immediate-to-CCR
mutates the CCR before that delay on the 68000.
`MOVEM.L <regs>,-(An)` also exposes the 68000's word-step predecrement
microcode on the bus: each long transfer writes the low word at `An-2`
before the high word at `An-4`, leaving memory big-endian while matching
the observed access order.
`JSR` on the 68000 fetches the first word at its target, pushes the return
address, then fetches the second word, so a failed first fetch leaves the
stack pointer alone.
A register shift or rotate on the 68000 does its final prefetch first. Its
remaining `2 + 2n` clocks (`4 + 2n` for a long) follow and are billed inside
the instruction, so the next bus access starts after them.
For `Bcc`/`BRA`/`BSR`, the branch-long `$FF` displacement-byte sentinel is
gated to 68020 and later; on the 68000/010 the same byte remains the signed
8-bit displacement `-1`, so no extension word is consumed.
`CHK.W` on the 68000 tests the upper bound before the lower bound; upper-bound
traps take the shorter pre-frame comparison path. A negative `Dn` that reaches
the lower-bound test also takes that shorter path when the preceding signed
upper-bound subtraction overflowed; ordinary lower-bound traps spend two more
clocks before stacking the group-2 exception frame.

## 68010

The 68010 shares the 68000's bus interface and two-word prefetch queue but
adds the vector base register, the format-stacking exception model
(format 0 four-word frames, format 8 bus/address-error frames, RTD), and
DBcc loop mode: a DBcc that branches -4 back to a loopable one-word
instruction holds the body/DBcc pair in the prefetch queue and re-executes
it with no instruction fetches until the condition turns true, the counter
expires, or an exception intervenes (`loop_mode` in
[`core/cpu.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.17.1/src/core/cpu.rs);
the loopable set and the DBcc entry/exit arms live in
[`core/decode.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.17.1/src/core/decode.rs)).
A looping DBcc iteration costs 6 internal clocks and touches the bus only
for the body's operands, which is what makes tight copy/clear loops
measurably faster on a real 68010.
[`loop_mode_timing_tests.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.17.1/tests/loop_mode_timing_tests.rs)
pins engagement, the 68000's non-engagement, and the no-fetch iteration
cost.

The 68010's own cycle costs where they differ from the 68000 are
calibrated against the vAmigaTS `CPU/Timing`/`CPU/Timing2` measurements
(cross-checked with Moira's cycle-exact 68010 path, which matches
A500+68010 photos): MOVES spends per-EA-mode internal clocks between the
address calculation and the SFC/DFC data cycle, MOVE from CCR and
privileged MOVE from SR both cost 4 clocks to a register and perform their
final prefetch before updating `Dn`, MOVE from CCR to memory prefetches
before its write, long register shifts/rotates use the same base-8 cycle
total as the 68000 rather than the later barrel-shifter timing, a
format-0 RTE is 24 clocks (the format word is read once, not re-read),
and an interrupt dispatch is 46 clocks (12 internal before the four-word
format-0 frame) against the 68000's 44. The conditional branches follow
the 68010's own table (M68000UM Table 9-15, against Table 8-9 for the
68000): a Bcc that is not taken costs 6 clocks with a byte displacement
and 10 with a word (8 and 12 on the 68000), and outside loop mode a DBcc
costs 10 with its condition true (12) and 16 when its count expires (14).
The manual gives totals only; the internal clocks sit where Moira puts
them, two before the first bus cycle on every path and the expired
DBcc's extra two between its discarded read and the refill. A taken
branch is 10 clocks on both processors. A MOVE from memory to an
absolute long address keeps the 68000's Class 2 order: the write follows
the first extension-word prefetch, and the second extension-word
prefetch and the final prefetch follow the write. A MOVE to `-(An)`
keeps the 68000's sequence too: the final prefetch comes before the
write, a long writes its low word first, and the address computation
costs no clocks of its own. Moira is the reference for both orders on
the 68010; neither is measured on 68010 silicon. The golden probe
`regprobe-longwrite-68010` holds all three against the beam and matches
vAmiga 4.4's 68010 pixel for pixel.

From 0.18.3 the 68010 has its own timing table, as the 68020, 68030,
68040 and 68060 do:
[`timing_010.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.18.3/src/core/timing_010.rs)
transcribes the M68000UM Section 9 times for every instruction whose
time the opcode fixes. The core bills each internal clock where it falls
rather than leaving it for Copperline to add after the instruction's
last bus cycle, where it would land behind the final prefetch or write
and vanish whenever DMA had held that cycle off. Two exceptions remain:
BCLR to memory leaves the two clocks Table 9-14 gives it over BSET, and
a divide by zero its lead-in clocks, for Copperline to add at the end.
Instructions that end
on a register prefetch first and idle after, as on the 68000; Scc, TAS,
MOVE from SR and CLR to memory, which the 68010 does not read first,
spend Table 9-1's no-fetch clocks ahead of the prefetch and the write;
and loop mode times each body with its DBcc as the pairs Tables 9-3 to
9-17 print. A few rows follow photographs of an A500 with an MC68010
(vAmigaTS `CPU/Timing` and `CPU/68010/Loopmode`) where they disagree
with the manual: ADDQ/SUBQ.W to An is 8 clocks, CMP.L from memory 4
plus the fetch, ADDA/SUBA.L from a register or immediate 8 plus the
fetch, MOVE.L `Rn,-(An)` 12, a taken TRAPV 40. The multiplies and
divides follow vAmigaTS `CPU/Prefetch` and `CPU/Timing/MUL`/`DIV`: the
multiplier prefetches after it computes and the divider before (DIVU
after a 16-clock lead-in), the reverse of the 68000; MULU is 40 and DIVU
108 for any operand, MULS 40 (42 with a negative multiplier) and DIVS
118 with no negative operand (the manual's 122 otherwise, unmeasured).
[`cycle_timing_68010_tests.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.18.3/tests/cycle_timing_68010_tests.rs)
checks about 1,900 instruction forms and 36 loops against the tables
and asserts that the core bills their clocks itself (BCLR to memory
excepted).

STOP semantics are shared with
the 68000: the SR operand is loaded verbatim (a single-stepped STOP
observes S and T exactly as written; the SingleStepTests 68000 fixtures
pin this), and an S-clear SR stops only momentarily -- at the next
instruction boundary the stopped state's supervisor check raises a
privilege violation stacking the STOP itself, so the handler's RTE
re-executes it; a pending trace (T set in the SR the instruction started
with) has priority and recovers from the stop, while a T bit loaded *by*
STOP does not fire while stopped.
[`stop_and_68010_timing_tests.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.17.1/tests/stop_and_68010_timing_tests.rs)
pins all of these.

## Caches

The on-chip caches are silicon, so they are modelled by default on the parts
that have them: the instruction cache on the 68EC020/68020/68030/68040/68060
and the data cache on the 68030/68040/68060
(`CpuModel::has_instruction_cache`/`has_data_cache`). CACR (and CAAR on the
020/030) are always stored; software
(AmigaOS at boot) enables and clears the cache exactly as on hardware. A cache
hit costs no bus cycle, so a cached instruction fetch does not contend with
chip-bus DMA. That is the point of modelling it: 020+ code looping out of
chip RAM otherwise pays a bitplane-DMA arbitration stall on every fetch and
runs at roughly half speed, drifting an AGA demo's interrupt-driven music or
animation to half its intended rate. The data cache only covers expansion
RAM/ROM because chip and slow RAM are DMA-visible and cache-inhibited, as on
real machines. A 68000/68010 models no cache. `[cpu] icache = false`/`dcache =
false` opt a cached CPU back out; with no cache modelled, the cache-control
instructions are no-ops and self-modifying code always executes fresh bytes
(the safe direction).

Each cache is a power-of-two array of direct-mapped longword entries
(`src/cache.rs`): 64 entries (256 bytes) on the 020/030 -- the exact 68020
instruction-cache geometry -- 1024 (4 KB) on the 68040, and 2048 (8 KB) on
the 68060. The larger capacity is the part that matters here: a chip-RAM
loop bigger than 256 bytes stays resident on a 040 where it would thrash a
020. The 040's 4-way set-associative, 16-byte-line, copyback organization
(and the 060's set associativity) is deliberately not modelled, and need
not be -- the data cache only covers expansion RAM, which chipset DMA
cannot reach, so write-back versus write-through cannot be told apart.

Virtual boards, however, can host-DMA into expansion RAM behind the
model (the services board answering a DosPacket, copperhf draining a
completed disk read, the A3000 SDMAC pumping SCSI data), so both paths that
let a device touch guest memory report it and the data cache is dropped: the
synchronous device-access path clears it inside the access, and device
`tick`-path DMA latches `Bus::devices_wrote_memory` -- keyed on actual DMA
writes (`DeviceHost::wrote_memory` and the SDMAC/A2091 write latches), not
on mere memory access, so a board that only borrows memory on its tick does
not disable the cache -- consumed at the next instruction-boundary flush
(`flush_timed_devices_dcache_coherent`) and, because the JIT batch path can
flush timed devices mid-batch, before any data-cache read hit. Without
the tick half, PFS3 on a 68040 read corrupted file data through copperhf's
asynchronous completions.

The 040 and 060 also redefine CACR (the cache models take only its
instruction and data cache enable bits; there are no freeze bits or
cache-clear strobes) and move invalidation to the CINV/CPUSH
instructions; the model maps a CINV/CPUSH to a whole-cache clear of the
indicated cache(s) -- over-clearing line/page scopes, which is always
coherent (a push has no dirty data to write back in a write-through
model). The data cache is write-through, and a write that
hits invalidates its entry.

The instruction cache does not snoop writes (authentic 68020 behaviour): a
line stays valid when the CPU or DMA rewrites its backing memory, until
software clears it (via CACR on the 020/030, via CINV/CPUSH on the 040/060)
or another fill replaces it. Only debugger memory writes invalidate it
directly.

Restoring a save state that predates cache modelling (or was captured with
the cache disabled) re-establishes the model's cache cold and re-derives its
enable bits from the restored CACR, so the machine keeps the cache its CPU
has rather than silently running cacheless after a load.

(the-68060)=
## The 68060

The 68060 is modelled as the full part (the LC060 and EC060 drop its FPU,
the EC060 its MMU too): on-die FPU and MMU, the 8 KB
caches (in the same pragmatic direct-mapped host model as the other
parts), and its own timing engine.

**Instruction set.** The 060 dropped instructions from silicon; on real
boards the OS-side `68060.library` (Motorola's 68060SP) emulates them
via the chip's trap interface, and Copperline models exactly that
contract. The unimplemented integer set (MOVEP, CHK2/CMP2, CAS2,
misaligned CAS, 64-bit MUL/DIV) raises vector 61 with a format $0 frame
stacking the faulting instruction, gated before any architectural side
effect so the handler can re-decode and re-execute. The unimplemented
FPU set (the transcendentals, FGETEXP/FGETMAN,
FMOD/FREM/FSCALE, FSINCOS, FMOVECR, and the FDBcc/FTRAPcc/FScc
conditionals) raises the Line-F vector with the six-word format $2
frame the 68060SP dispatches on -- next-instruction PC stacked, the
calculated operand EA in the frame, FPIAR pointing at the instruction.
Packed decimal is the unsupported-data-type exception (vector 55),
dynamic-list FMOVEM and immediate packed operands the unimplemented-EA
exception (vector 60). `[cpu] unimplemented = "native"` executes the
whole set directly instead, for systems without the library. LPSTOP is
implemented as STOP semantics.

**Registers and frames.** PCR (MOVEC $808) carries the identification/
revision word with EDEBUG/DFP/ESS writable; BUSCR shares MOVEC code
$008 with the 040's DACR0, dispatched by model. The 060 CACR persists
the cache/branch-cache/store-buffer enables with CABC/CUBC as
write-only clear strobes. The part has a single supervisor stack: the
SR M bit is storable (and interrupts clear it) but never banks A7, and
MSP/ISP are gone from the MOVEC set. Access errors push the eight-word
format $4 frame with the fault address and FSLW (composed from the MMU
walk cause, R/W, size, and transfer modifier), and RTE pops it as well
as the 040's format 7. Every FPU state frame is three long words, NULL
included (MC68060UM section 6.7), where the 68881/68882/68040 NULL frame
is one long word -- the frame Kickstart's exec hand-builds into every new
task's context. Restoring that context on an enabled 060 FPU consumes
eight bytes too many and launches the task from the wrong PC. A real
060 board's boot ROM therefore disables the FPU (PCR.DFP) on every
reset, and `68060.library` enables it once it has converted exec's
context switch; Copperline sets DFP on every CPU reset to model that
firmware (as WinUAE does), so without the library a 060 runs FPU-less,
as on a real board. The LC/EC060 (`fpu = false`) presents the same way,
but as the part itself: PCR identifies it as $0431 (the full part is
$0430) and DFP stays set across MOVEC writes and resets, so no software
can enable the FPU it lacks. FINT and FINTRZ are implemented in
silicon (only the 040 traps them). The MMU shares the 040's three-level
walker and TC[15] enable; PTEST is gone (undefined F-line) and PLPAR/PLPAW translate
an address into An, faulting with the format $4 frame.

**Timing.**
[`timing_060.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.20.0/src/core/timing_060.rs)
uses the MC68060UM Chapter 10 dispatch classes and clock counts. The
opcode selects the base cost. Extension words supply details such as the
index format, the register count for MOVEM and the FPU operation.
Copperline bills memory latency at each bus access.

With PCR.ESS enabled, two cached instructions can share a cycle when
the second fits the secondary pipeline, its words are available in time,
and the pair passes the register and addressing-mode checks. At most one
of the pair can access a memory operand. The model tracks the 96-byte
instruction buffer, stalls on recently written address inputs and loads
that overlap pending stores, and lets integer work overlap an FPU operation.

The 256-entry branch cache (CACR.EBC) predicts that a branch will go
the same way as last time. A correct prediction can fold a branch into
the preceding cycle.
Two consecutive branches cannot both fold, so a bare `bra self` loop
still advances emulated time. Save states include the pipeline and branch
cache because they affect when the CPU next reaches the chipset.
`timing-test` rows 28-30 exercise pairing, register dependencies and
branch folding.

With the 68060 software package in the guest, a denormalized or
unnormalized operand takes the unsupported-data-type exception and FSAVE
records it in an EXCP frame.

(the-68040-fpu)=
## The 68040 FPU and 68040.library

The 68040's FPU implements FMOVE, FADD, FSUB, FMUL, FDIV, FSQRT, FABS,
FNEG, FCMP, FTST, FSGLMUL/FSGLDIV and their single- and double-rounding
forms. Everything else is left to Motorola's floating-point software
package (M68040FPSP), which AmigaOS ships as `68040.library`:

- The transcendental instructions, FMOD/FREM/FSCALE, FGETEXP/FGETMAN,
  FINT/FINTRZ, FSINCOS and FMOVECR are **unimplemented instructions**: the
  Line-F vector with the six-word format $2 frame (next-instruction PC,
  the operand's effective address), FPIAR at the instruction.
- Packed decimal operands, and denormalized or unnormalized operands of
  the hardware instructions (the source in any format, the destination
  register of a dyadic instruction, the register of an FMOVE to memory),
  are **unsupported data types**: vector 55, with the four-word frame for
  an instruction whose destination is a floating-point register and the
  format $3 frame carrying the destination address for an FMOVE out.

`[cpu] unimplemented = "trap"` (the default) raises those exceptions;
`"native"` computes the result in the core, as every Copperline release
before this one did on the 68040.

The package does its work from the FPU's internal state, which FSAVE
exposes and FRESTORE reloads, and that state is what the core models.
After an unimplemented instruction FSAVE writes the $34-byte frame
(`$4130`): the command word (CMDREG1B), the source converted to extended
(ETEMP) and the destination register (FPTEMP) with their type tags, the U
flag, and E1 with the raw twelve bytes for a packed source. After an
unsupported data type it writes the $64-byte busy frame (`$4160`) with E1
set and the same operands; the T flag marks an FMOVE out. The handler
normalizes or unpacks the operands in the saved frame, sets its CU_SAVEPC
byte to `$FE` and FRESTOREs it, and the FPU then runs the instruction from
the frame: that FRESTORE is where a `fadd.x` on a denormal finally
executes. A frame restored with E1 or E3 still set is an exception the
package wants reported (an enabled exception of an instruction it
emulated, or the overflow of one): the next floating-point instruction
takes it, and overflow and underflow are taken there even when disabled,
because the package's own overflow and underflow handlers store the
result. Enabled arithmetic exceptions of the hardware instructions leave a
busy frame as well (E1 with the operands for SNAN, OPERR and DZ; E3 with
the result in WBTEMP for OVFL, UNFL and INEX).

The frame layout follows the package's own equates and was checked
against the displacements in `68040.library` 37.30. That library, opened
on Kickstart 3.1, was run with the earlier `copperline/040-fpsp` core
through 792 floating-point cases (every
unimplemented instruction, packed conversions in and out, denormalized
and unnormalized operands of each hardware instruction in every rounding
mode and precision, FMOVE out of denormals) under `"trap"` and compared
with `"native"`. 587 cases are bit-identical in result and FPSR, 14
transcendental results differ by at most two units in the last place, and
54 have the same result with different FPSR status (the package flags
UNFL for a denormal result, for one). The other 137 are places where the
package's result is not the native one: it rounds to single or double
range as well as precision (93), writes four-digit packed exponents and
an infinity's `$7FFF` (19), converts a denormal to the integer 0 in every
rounding mode (9), and normalizes unnormalized operands, which the native
arithmetic does not (16).

The current core defers register-destination arithmetic exceptions until the
next floating-point instruction. FSAVE can capture a pending exception before
it is delivered. Arithmetic exceptions of FMOVE to memory or a data register
remain unimplemented. The 68LC040/68EC040's format $4 frame for floating-point
instructions is not modelled (they take the plain Line-F frame). In `68040.library` 37.30
the unsupported-data-type handler stores an FMOVE.B/W/L of a denormal to
a data register through a register table it indexes with the whole
opcode word (the mask its operand-error handler applies is missing
there), so that one case does not complete under `"trap"`; whether real
hardware survives it was not checked.

## 68020 timing

The 68000/68010 cycle counts are validated against the
[SingleStepTests](https://github.com/SingleStepTests) (TomHarte) corpus,
but no equivalent vectors exist for the 68020. The later part has an
instruction cache, a three-stage pipeline, execution overlap, dynamic bus
sizing, and alignment-dependent transfers, so an opcode does not have one
context-free cycle count.

[`timing_020.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.20.0/src/core/timing_020.rs)
transcribes the integer timing tables from section 8.2 of the
[MC68020 User's Manual](https://www.nxp.com/docs/en/data-sheet/MC68020UM.pdf).
The manual publishes Best Case (cached with maximum execution overlap),
Cache Case (cached without overlap), and Worst Case (uncached without
overlap). The 68020 model uses Cache Case when all opcode, extension and
immediate fetches hit the instruction cache. Any instruction-stream miss
selects Worst Case. This covers the standard effective-address tables, the
complete MOVE matrix, arithmetic and logical instructions, multiply/divide,
shifts, bit/bitfield operations, branches, control flow, and save/restore
paths. The 68000 and 68010 keep their own timing paths.

The 68030 uses its own MC68030UM section 11.6 tables. For cached
instructions, the core overlaps the start of address calculation with
the end of the preceding instruction, and the start of the operation
with the end of address calculation (section 11.3.4). A fetch miss
selects the average no-cache time without overlap. A cached, taken
`dbra` costs six clocks on a 68030 even at a longword boundary.

Both sets of tables include aligned 32-bit transfers without wait states,
three clocks per transfer on the 68020 and two on the 68030. Copperline
bills each actual access as it happens and advances only the unconsumed
part of the instruction total. It leaves the core's extra fetch and data
stall callbacks at zero to avoid charging bus waits twice. An A1200
chip-RAM access can therefore extend an instruction through Alice
arbitration even when the table gives a smaller total.

Because the billing follows the accesses, an operand has to reach the bus at
the width the processor actually transfers it. The 68020/030 size an operand
as a byte, word, three-byte or long (MC68020UM 5.3.1), so a memory bit field
is one transfer of whatever it spans rather than a composed sequence. The
three-byte case has no equivalent in the 68000 the `AddressBus` grew up
around, so the m68k core carries a dedicated three-byte transfer (0.7.0) and
`M68kMachine` overrides it.

What that transfer costs is then decided by the addressed port, which is
dynamic bus sizing: the processor requests the whole operand and the port
answers with its own width. A 32-bit port takes all three bytes in one cycle;
a 16-bit port makes the processor run a word cycle and then a byte cycle for
the remainder. Copperline splits on that boundary. Plain memory is a byte
array whichever width it answers at, so it takes the sized access and
`grant_cpu_bus_access_at` bills it by port width -- one Alice slot on AGA, two
on a 16-bit Agnus. Every device port is 16 bits and keeps the split cycles,
which is both what the silicon runs and what keeps each register's own
read/write side effects: a device decodes a register per access, so a single
three-byte read of `$DFFxxx` would name no register and would drop the third
byte rather than fetching it from the next one.

Billing the composed pair everywhere instead over-charged the 32-bit case,
which `timing-test/bfprobe.asm` row 10 (`bfextu (a0){4:16}`) measured as a
0.5% overcharge against a real A1200 -- visible only on the 32-bit chip bus,
where a span within four bytes is one cycle but a word and a byte are two. The
other bit-field spans, and the `BFSET` pair driving SANITY Roots II AGA's
"DIE" dissolve (issue #371), were already right; that row was the outlier.
Sizing the access to the span also keeps it off the byte beyond the field,
which on a memory-mapped register or at the end of a mapped region would be
observable rather than merely mistimed.

On a real A1200 (stock 68EC020 at 14.19 MHz), a cached taken `dbra`
costs seven clocks when its opcode is longword-aligned and six at
`pc % 4 == 2`. The first probe disk placed every measured `dbra` on
a longword boundary. A second disk exposed the alignment dependency
(see "Real A1200 column" in `timing-test/README.md`). The core applies
the same alignment rule to taken `Bcc` and `BSR` on the 68020.

The core records extension words to time full-format indexed addressing.
Floating-point instructions use MC68881 timings on the 68020 and MC68882
timings on the 68030. The model charges the full coprocessor time without
overlap with integer work or a second MC68882 instruction. Unlisted
encodings retain a scaled fallback. The probes in `timing-test/` check the
combined CPU, cache and chip-bus timing against hardware.

### The chip-access phase

On the AGA machines and the A3000, chip RAM is a 32-bit port for the 020+
CPU (`Bus::chip_ram_port_is_32_bit`). One granted slot transfers an aligned
longword. The CPU's cache holding register keeps the last longword fetched,
with the instruction cache on or off, so the second opcode word of that
longword takes no bus access (`Bus::cpu_fetch_longword`). It is a single
register: only the instruction cache keeps a loop of two longwords off the
bus. The custom registers are a 16-bit port even there: a long register
access is two word cycles. On the
other OCS/ECS boards the CPU shares the chips' 16-bit bus. The 68000/010 use
their four-clock bus cycle; the 020+ path is selected by
`Bus::cpu_short_bus_cycle`.

For precise 020+ execution, the CPU's position is
`emulated_cck * cpu_clocks_per_cck + Bus::cpu_chip_clock_phase`.
Execution clocks accumulate in this shared phase and advance the beam when
a whole colour clock is due (`Bus::charge_cpu_clocks_to_cck`). A chip-RAM
read first waits out any partial colour clock
(`Bus::sync_cpu_to_chip_clock`), then waits for a free bus slot. After the
grant it pays one colour clock for data return and two further CPU clocks
(`CPU_020_CHIP_READ_RETURN_CLOCKS`). Access time is credited against the
instruction's own charge so it is not billed twice.

The two-clock return cost comes from `timing-test/rdprobe.asm` on a stock
A1200. The same chip-read loop measures 16 CPU clocks per iteration with a
six-clock branch and 20 with a seven-clock branch. With four CPU clocks per
colour clock, a read occupies ten clocks from the boundary it starts on;
the next read's synchronization accounts for the difference between the two
loop alignments. The probe and recorded hardware results live in
`timing-test/`.

Chip writes are posted. The bus unit accepts a write at the end of its
three-clock cycle, credits those clocks against the instruction charge
(`take_cpu_bus_overlap_clocks`), and retires the transfer into a later free
slot (`cpu_posted_write_debt`). Only one transfer can be pending; the next
chip access waits for it to retire. The port accepts transfers at a
two-colour-clock cadence. Memory is currently updated before the deferred
slot retires, so DMA can observe a posted write early; this is a modelling
limitation.

A posted write is still a CPU bus request for as long as it is pending,
whether or not execution has stalled behind it. Every colour clock that
passes it over counts towards the blitter's slowdown yield, so with BLTPRI
clear the blitter gives up one bus cycle for it after three misses, the
same one-in-four share a synchronous access gets. With BLTPRI set the write
waits for a cycle the blit does not use. Tests:
`posted_write_request_counts_blitter_misses_while_the_cpu_runs_on`,
`back_to_back_posted_writes_are_not_starved_by_a_nice_blitter`,
`posted_write_waits_out_a_bltpri_blitter`; golden probe `bltprobe-post`.

Custom-register reads use a separate return path: one colour clock for
data return, another for crossing the chipset's 16-bit bus, and one CPU
synchronizer clock. They are deliberately not aligned to the chip-RAM
clock boundary. Hardware probes have not yet isolated this path as fully
as chip RAM; the existing Copper-poll beam-position test agrees with the
current model, while chip-write-plus-poll composite rows remain about 9%
low in the recorded comparison.

The 68000/010 keep their existing instruction/bus reconciliation because
their four-clock cycle spans two colour clocks at the stock rate. JIT
batches also use the older accounting: a batch does not refresh the shared
phase at every instruction, and is not the precise timing path.

The earlier result-forwarding interpretation of `timing-test` rows 28/29
was removed from m68k. `fwdprobe.asm` reversed the apparent dependency
advantage by moving the loop branches to the opposite alignments. The
measured distinction is the taken `DBcc` opcode's alignment: seven clocks
at `pc % 4 == 0`, six at `pc % 4 == 2`. Twenty-four of the 26 probe rows
match this model exactly; the two rows containing `NOP` are about 0.5%
low. These are measurements of particular loops on one stock A1200, not a
claim that the full 020 pipeline is cycle-exact.

## 68040 timing

[`timing_040.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.20.0/src/core/timing_040.rs)
uses the MC68040UM section 10 tables for the integer and floating-point
pipelines. Address calculation and the lead time of an operation can
overlap the preceding instruction. The core tracks when each stage
becomes free and charges only the clocks the instruction adds to the
end of execution. The tables assume aligned cache hits. Copperline bills
memory latency at the bus.

On a 25 MHz A3640, `timing-test/accelprobe.asm` measures 4.06 clocks per
iteration for a bare taken `dbra` and 4.08 with a one-clock `move.w`
body. The model now allows the body to overlap the branch and charges
four clocks in both cases. It charges ten clocks for `CPUSHL` where the
manual gives six plus idle time.

The multiply loop still runs slowly. With the bundled AROS ROM and the
memory layout in `tt-a4000-040.toml`, row 8 (`mulu.w #$5555,d5` and
`dbra` over 4096 iterations) takes 1992 E-clock ticks in 0.19.0. The
A3640 measured 1630 ticks and the previous core took 1524.

The same accelprobe columns quantify two effects no CPU timing table
covers, both still open on the Copperline side:

- The A3640/BFG9060 CPU-slot bridge increases chip-RAM `move.l` read latency
  to 2.5-3.4 us (the 68030 board's chip path matches emulated timing directly).
- Fast RAM regions exhibit distinct access speeds on hardware (CPU-card ~66 ns,
  motherboard ~320 ns, Zorro III ~530 ns per sequential longword read) whereas
  the current emulator bills all fast RAM at native CPU clock rates.

## MMU

The 68030, 68040, and 68060 model the on-chip MMU (`has_pmmu`; the EC parts
without one are covered at the end of this section), so software
that sets up and enables address translation runs rather than having its MMU
writes ignored. The 030 and 040 differ enough to need separate walkers: the
68030 uses its programmable table walk (CRP/SRP selection, the optional
function-code lookup level (TC FCL), the TC index fields TIA-TID, 4-/8-byte
descriptor modes, early-termination descriptors, indirect descriptors when
the configured levels are exhausted, and the long-format supervisor-only
bit), while the 68040 (and the 68060, which shares its walker) has a
fixed-format three-level walk (root -> pointer -> page, 4 KB or 8 KB pages,
URP/SRP split by supervisor) keyed off its own TC layout. Both walkers
share the transparent translation registers (TTRs: the 030's TT0/1, the
040's ITT0/1 + DTT0/1), which short-circuit the walk for a matching address
range. Accesses carry their function code into the walk: `MOVES` translates
in the SFC/DFC space (mmu.library's 030 MMU-detection probe remaps the
user-data space and reads it back with `MOVES` from supervisor mode), and
`PTEST`/`PLPA` probe the DFC space.

One register set (`mmu_*` in `CpuCore`) is canonical for both paths, so the 030
`PMOVE` writes, the 040 `MOVEC` writes, and the walker can never desync (the 040
root pointers overload the CRP/SRP address slots, dispatched by `cpu_type`). The
enable bit differs by part -- TC[31] on the 030, TC[15] on the 040 -- via
`tc_enable()`. `PMOVE`/`MOVEC` load the registers (including the 030 MMUSR
via `PMOVE PSR`).

The 68030 keeps recent translations in its address translation cache, as
the silicon does: 22 fully associative entries, each tagged with the
access's function code and logical page (`mmu::Atc030` in the `m68k`
crate). A hit costs the access nothing; only a miss searches the tables,
and only a miss pays for the descriptor fetches, which are billed like any
other memory read. The page is as large as the address bits the configured
TC levels leave untranslated, so an early-termination descriptor that maps
more than a page fills one entry per page used. Entries are replaced least
recently used first. `PFLUSHA`, `PFLUSH fc,#mask` and `PFLUSH
fc,#mask,<ea>` invalidate what they name, `PLOAD` searches the tables and
loads an entry, and a `PMOVE` to TC, SRP or CRP flushes the cache unless it
is the `PMOVEFD` form. A write to a descriptor does not reach the cache;
software flushes, as on real hardware. A write to a write-protected page
misses and re-walks, which raises the fault. Not modelled: entries for
invalid translations (the B bit), the CI bit, and the part's exact
replacement order (the modified bit is tracked: an ATC entry loaded by a read
re-walks on the first write to set M). The cache is saved with the CPU state, so a
resumed run misses where the original would have. Before it existed every
translated access, including instruction fetches that hit the instruction
cache, re-walked the tables. A 68030 with its MMU on (bundled AROS enables
it at boot) ran a CPU-bound loop about twelve times slower than it does
with the cache, and under `[cpu] jit` most of the host time went to table
walks.

A 68040 table walk costs three descriptor fetches, far too much to pay on every
access, so the 040 walker is fronted by address-translation caches
(`mmu::atc` in the `m68k` crate). As on the real 68040 and 68060,
instruction fetches and data accesses have separate four-way caches of 64
entries each, mapping a logical page to a physical page, keyed by page frame
and supervisor flag. Save states keep both. They are flushed when the
mapping could change: a write to TC / a root pointer / a TTR, or a PFLUSH.
As on real hardware, a plain write to a descriptor does not auto-flush;
software must PFLUSH, which is where the ATCs are cleared.

The 68040 enforces page protection: a write to a write-protected page (the W
bit, accumulated across the table and page descriptors) or a user access to a
supervisor-only page (the S bit) raises an access fault, delivered as a 68040
format-7 access-error stack frame at the bus-error vector. The faulting
instruction is rolled back and its PC stacked, so after the handler fixes the
mapping an `RTE` restarts it (the demand-paging / memory-protection model). The
ATC carries the protection bits, so a cached translation cannot bypass the
check. The frame's SSW reports the read/write direction, the access size, the
transfer modifier (function code), and -- for faults that came out of the
table walk rather than the physical bus -- the ATC bit; that bit is how an
OS-level page-fault handler (mmu.library, VMM, Enforcer) tells a translation
fault it must service from a real bus error it must pass on, and mmu.library's
lazily-materialized user tables guru without it (issue #90). A faulted write
is reported in writeback slot 3 (WB3S valid bit, size and transfer modifier,
address and data in WB3A/WB3D), matching real 68040 silicon -- WB2 is
reserved for MOVE16 cacheline writes and stays clear. A handler that clears
WB3S.V has absorbed the store -- how Enforcer/MuForce discard writes into
protected pages -- and RTE honours that by discarding the restarted
instruction's matching write; MuGuardianAngel completes an allowed write by
storing WB3D to WB3A itself. A handler that completes the writeback manually
but leaves V set gets the restart's store instead (a double store to plain
memory, the restart-model gap). The other writeback slots and continuation
fields stay clear.

Real silicon goes on from the pending write, so the restart must not repeat
what the instruction had already done. The core logs the data accesses an
instruction completes
([`replay_040.rs`](https://github.com/benletchford/m68k-rs/blob/m68k-v0.20.0/src/core/replay_040.rs)),
files the log under the fault's stack frame, and answers the restarted
instruction's accesses from it until it runs out. A read before the fault
therefore keeps its first value and an earlier write is not applied twice.

Any access through an invalid/unconfigured descriptor raises an access
fault, instruction fetches included -- data faults are how Enforcer/MuForce
catch low-memory and freed-memory hits, and fetch faults are how a
demand-paged OS (Linux/m68k) pages code in; software that must keep
executing across an MMU enable covers itself with the transparent
translation registers. The fault delivery itself translates like any other
supervisor access: the frame pushes and the vector fetch go through the
MMU (supervisor stacks and VBR hold logical addresses -- Linux runs its
kernel at virtual 0 with RAM at a physical offset and splits URP from
SRP, so an untranslated push or vector read lands in unrelated physical
memory), a `MOVES` fault's SFC/DFC override is consumed into the frame's
SSW rather than leaking into the dispatch, and a fault raised while
delivering a fault is a clean double-fault halt. Because the rollback
model re-executes the faulting instruction, its post-fault side effects
are also contained: bus accesses are suppressed, and the handler-entry
PC/SR/register state is re-asserted at the instruction boundary so an
aborted flow instruction (a `JSR` whose stack push faulted) cannot divert
the dispatch into its branch target, nor a predecrement `MOVEM` walk the
handler's stack pointer away.

Access granularity follows the 32-bit bus: an aligned long transfer is one
bus cycle, so a faulted long RMW writeback is reported as one long-sized
WB3 entry (not the 68000's low-word-first word pair -- a writeback-
completing handler like Linux `do_040writebacks` would otherwise complete
half a store). A misaligned access that straddles an MMU page boundary
runs as separate cycles with each side translated on its own page, data
and instruction-stream fetches alike; translating only the base address
would touch the physically adjacent page instead of the mapped one (under
Linux/m68k that mis-fetched the low half of a page-straddling `BSR.L`
displacement and sent execution mid-instruction).

`PTEST` (68040) walks the addressed page, fills in the physical address and
MMUSR attribute and status bits (G, U1/U0, S, CM, M, W, R, T, B), and updates
descriptor U/M history and the ATC. The 68030 `PTEST` searches the TT
registers and ATC at level 0 (`T`, `I`, `W`, `M`), or performs a real
level-limited table walk in the extension word's function-code space at
levels 1-7 and composes the 16-bit MMUSR (`B`, `L`, `S`, `W` -- reported for
read tests too -- `I`, `M`, and the level count `N`); with the `A` bit it
hands back the physical address of the last descriptor examined, which is
how mmu.library's fault handler locates the shared descriptor slot to
materialize.

68030 faults push the long bus-cycle fault frame (format $B, 46 words):
SSW (DF/RW/SIZ/FC for data faults, FB|RB with the stage B address for
instruction faults), the data-cycle fault address, and -- for write faults
-- the write's value in the data output buffer. `RTE` supports both
continuation protocols on top of the rollback/restart core: a handler that
fixed the mapping RTEs with DF set and the instruction restarts; a handler
that *completed* the data cycle itself clears DF, supplying a faulted
read's result in the data input buffer (mmu.library emulates lazily-zeroed
pages this way) or absorbing a faulted write, honoured as a one-shot
substitution on the re-executed instruction's matching access. Remaining
68030 MMU gaps: `DT=1` page-descriptor roots, the cache-inhibit (CI) bit, and
invalid-entry ATC (`B`-bit) caching.

### The MMU-less EC parts

The 68EC030, 68EC040 and 68EC060 (`CpuModel::M68EC0x0`) are the full
parts with the paged MMU removed: `M68kMachine::new` clears `has_pmmu` for
every model without one, so the walk never runs and every address passes
through untranslated, whatever software writes to TC. What differs is how
each part answers the MMU's instructions and registers:

- **68EC060** runs the core's 060 type with `fpu_present` clear (PCR
  identifies $0431, shared with the LC060). MOVEC to TC/URP/SRP takes no
  exception (MC68060UM appendix B.2 leaves the TC E/P bits and root pointers
  undefined), `PFLUSH` is a no-op and `PLPA` leaves An unchanged, all of
  which follow from translation being off.
- **68EC040** runs the core's **LC040** type. The EC040's access control
  unit answers at the MMU's MOVEC codes -- TC and MMUSR become its
  control/status pair and ITT/DTT its IACR/DACR (MC68040UM appendix B.6) --
  and `PTEST`/`PFLUSH` raise no exception. The core's own EC040 type traps
  those MOVEC codes as illegal instructions, which kills AROS's 040 boot
  (it clears TC with MOVEC); the LC040 type differs from it only in that
  MOVEC table and raises Line-F on FP opcodes the same way.
- **68EC030** runs the core's EC030 type, which raises Line-F on every PMMU
  encoding. The silicon has an access control unit there instead
  (M68000PRM `PMOVE`/`PTEST` (MC68EC030)): `PMOVE` moves AC0/AC1 (the
  68030's TT0/TT1 encodings and format) and ACUSR (the MMUSR encoding),
  `PTEST` sets ACUSR bit 6 when AC0 or AC1 matches, and `PFLUSH`/`PLOAD`
  have no effect. `cpu/ec030_acu.rs` completes those instructions from the
  trap the core surfaces before taking it -- `StepResult::FlineTrap` from a
  precise step (the precise loop steps a PMMU opword with the plain
  `step()` on this part, judging the next opword through the instruction
  cache the way the core will fetch it), `BatchExit::FlineTrap` from a JIT
  batch -- so both paths agree. A bus error on one of the instruction's
  accesses ends it the way the core ends its own faulted instructions:
  nothing is committed, no trace exception follows, and execution resumes
  at the fault handler's entry. The ACU registers live in the core's TT0/TT1/MMUSR
  fields. `PMOVE` to TC/SRP/CRP is undefined on the EC030; it takes no
  exception here, drops writes and reads back zero. The other ACUSR bits
  are undefined and read as zero, and the 68030 `PTEST` form's level and
  address-register operands are ignored. Bundled AROS needs this: it picks
  its MMU code from AttnFlags alone, so on any 68030 it issues `PTEST`
  without a trap handler.

Both core-side gaps (the EC040's MOVEC set, the EC030's ACU) are marked
TODO at their workarounds for when the m68k crate models them itself.

## Interrupts and STOP

Paula's INTENA/INTREQ levels are delivered as M68K autovectors through the
modelled IPL pipe and boundary sampling described in [](timing). When the CPU
executes `STOP`, the frame loop fast-forwards device time to the next
event that can raise an interrupt instead of spinning -- behaviour the
debugger's Step control inherits. It naps to the CPU's event horizon
(`Bus::cpu_event_horizon`, shared with `[cpu] jit` batches), then to the
frame wrap and the frame's display-start line. A `[cpu] jit` batch that
runs into `STOP` naps the same way from its next slice. The horizon is the
earliest moment any device can raise an interrupt, write guest memory by
DMA or request the bus without the CPU touching it. Each device reports its
own; an expansion board through `ZorroDevice::next_deadline`, the CD32's
Akiko from its command, DMA and CD-frame countdowns. A request still on its
way to the IPL inputs counts too, including the short pulse left by a source
software has masked again ([](timing)); a batch looks for a live pulse at its
instruction boundaries as well, for the moment the SR mask drops.

The Copper's part is when it could next complete an instruction that
matters to the CPU. For a running Copper that would be two colour clocks
away at all times, so on a 68020 or later the horizon looks at the list
ahead (`Copper::quiet_cck`) and passes over instructions that change only
the picture: WAITs, and MOVEs to the display window, fetch, bitplane, sprite
and colour registers and FMODE. Any other MOVE, a SKIP or the end of the
list stops the search, and so does BPLCON0, whose ERSY and LPEN bits reach
the beam counters. A new register belongs in that list only if nothing it
does can wake the CPU, start a DMA channel or move the beam. The look-ahead
is off while a blit or disk DMA runs, since either can rewrite the list and
display writes move the end of a blit. The 68000 keeps the two-clock steps:
its interrupt sampling follows a four-clock grid laid by the step sizes.

Some sources cannot be predicted, and the horizon fails safe for them
rather than treating them as idle:

- a board that declares no deadline (`DeviceDeadline::Unknown`: the
  A2065 while its LANCE runs with a network backend, an MHI board while
  playing, the CD32 FMV cartridge, WebAssembly plugin boards) caps the
  horizon at 64 colour clocks;
- a serial sink with a live host input side (TCP, pty, the browser
  channel) can start a reception at any wall-clock moment, so while one
  is attached the horizon is capped to a fraction of a serial character
  time: a byte landing mid-nap raises RBF and wakes the CPU before a
  second byte can complete and overrun Paula's one-word receive buffer --
  matching a real machine, which wakes from `STOP` within microseconds of
  the interrupt.

The horizon records whether every source predicted its event
(`EventHorizon::exact`), for optimisations that must not rely on a
fail-safe cap.

## Skipping wait loops

A guest that polls a flag in fast RAM until an interrupt handler sets it
spends most of its time in a two- or three-instruction loop whose turns
change nothing. The precise core retires such turns in bulk, the running
counterpart of the `STOP` fast-forward (`src/emulator/wait_skip.rs`,
`src/cpu/wait_loop.rs`). It is exact: the machine ends in the state
executing every turn would have left it in, so it is on by default, and
`COPPERLINE_WAIT_SKIP=0` turns it off.

A loop is proven at run time, never recognised by its opcodes:

- After a backward branch of at most 64 bytes, the turns from its target
  are executed while the CPU bus counts every access a proof cannot rely
  on: any write, any chip-bus, slow-RAM or device access, any cycle that
  Buster or Ramsey times (their cost follows the clock and the other bus
  masters), and with them every exception and interrupt, which write the
  stack. A *pure* turn makes none: it hits the cache models or reads ROM or
  fast RAM whose cost depends only on the CPU's own clock carries.
- At each head the CPU-side state is compared: registers, status, the
  core's full serialized state, the cache models, the interrupt-sample
  latches, and the bus's CPU carries and phases (`Bus::cpu_side_state`).
  A turn's CPU clocks need not be a whole number of colour clocks, so the
  sub-colour-clock phase can take several turns to come back round; a
  cheap key finds the period and the full state confirms it. A turn that
  changes a register after the first is not a wait loop (a counting or
  searching loop), and the candidate is dropped until the CPU leaves it.
- The 68040 records absolute clocks for address calculation, fetch and
  execution. Copperline compares their spacing and requires all three
  to advance by exactly the period's CPU clock count. It reads the named
  fields of the core's save format. If an FPU result or the minimum
  interval between taken DBcc instructions can still delay execution,
  the loop runs normally. All other pipeline state must match exactly.
- A pure period that starts and ends in the same state, reading the same
  bytes, repeats exactly from that state: the same instructions, cycle
  charges and reads, until something outside the CPU acts.

At the loop's head the skip retires the periods that fit before the CPU's
event horizon, the frame wrap and the display-start line, one full period
short of the earliest, and never past the end of the run loop's real-time
quantum. It first checks that the state and the uncached bytes the loop
reads are still those it proved from, and that no interrupt the CPU would
take is already asserted. The chipset and the timed devices then advance
through the periods' colour clocks in one span, and the instruction count,
the reverse-debugging position and the pacing budget advance by what the
periods would have added. On the 68040 the skip also advances the three
stage clocks by the skipped CPU clocks. This keeps a snapshot identical
to one taken after executing every turn.

Stopping at the quantum's end is what keeps the run identical: the
quantum's boundaries are where the `STOP` fast-forward partitions its naps,
so a skipped run must reach them at the same instructions an executed one
does. The quantum is a deterministic function of the run so far, kept
across control stops ([](architecture.md)).

It stays off whenever it could not be exact or could be seen: under `[cpu]
jit`, with any debugger, trace, profiling or coverage hook armed, with a
frame analyzer, bus observer, beam trap, waveform capture, heat map or
freezer cartridge, while a device without an exact deadline is fitted
(`EventHorizon::exact`), and for debugger-driven stepping and reverse
replay.

One long device tick has to leave every device where a run of short ones
would, for everything a save state carries, and three things are not
linear that way (`Bus::device_batch_limit_cck`). The skip waits while one
of them is in play, or stops short of it:

- a device streaming host audio (an ATAPI or SCSI CD drive, the CDTV or
  CD32 drive playing CD-DA, a Toccata or MHI board playing,
  `ZorroDevice::streams_audio`) fills its mixer ring before Paula drains
  the ring for the same span, and checks how full the ring is before it
  adds a sector;
- with drive sounds on, the synthesizer takes a winding or coasting floppy
  platter's spin level at each tick, so the ramp it plays would depend on
  how the time was cut up;
- the floppy controller tests whether it is idle before each tick, so a
  tick across the moment its coast and settle timers run out keeps
  counting the drives' clocks; the skip ends before that moment
  (`FloppyController::cck_until_idle`). Polls of a custom register (VPOSR, DMACONR) are never skipped:
each turn is a chip-bus access whose cost depends on DMA contention.

`src/emulator/wait_skip.rs` runs a guest (`tests/data/wait_skip/guest.asm`)
that polls a fast-RAM flag set from VBL, blitter and CIA timer interrupts,
on a 68000, 68020, 68030 and 68040, with the skip on and off, and requires
the same machine state after every quantum and after every single skip.
The ignored `wait_skip_host_cost` benchmark compares the host time for
five emulated seconds with and without skipping on a 14 MHz 68020
polling fast RAM and a 25 MHz 68040 polling from its caches.

## Exceptions

Guest exceptions -- bus and address errors, illegal and unimplemented
instructions, traps, privilege violations -- are taken as the real hardware
exceptions through the guest's vector table: the precise loop hands every
trap to the core's no-op HLE handler, which declines it. Two conditions stop
the machine instead:

- A step result the wrapper does not expect ends the frame with an error
  (`unexpected m68k step result ... at PC=...`). The window marks the CPU
  halted and stops stepping, but stays alive showing the last framebuffer,
  and the debugger can inspect the halted state. A headless capture run
  fails instead, since its captures can never fire.
- A double fault (a bus or address error during exception processing)
  halts the CPU, as on real silicon (`M68kMachine::cpu_double_faulted`).
  The window pauses and reports `CPU halted: double fault at pc ...` once,
  on the Console and to the control protocol as a `double_fault` stop, and
  leaves the state for inspection.
