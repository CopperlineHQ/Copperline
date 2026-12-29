# Chipset modules

Each custom chip is a module under `src/chipset/`, owned by the `Bus` and
stepped in emulated time; the CIAs and the keyboard MCU
(`chipset/keyboard.rs`, see [](peripherals.md)) live there too, and the
floppy controller is `src/floppy/`. Unit tests live inline in each
module's `#[cfg(test)] mod tests` block, and the tests that need the whole
bus or the renderer live in `src/bus/tests.rs` and
`src/video/bitplane/tests.rs`. The suites are large and are the best
specification of the modelled behaviour.

Inactive spans between fixed DMA slots can advance in one call. The scheduler
stops before the next fetch from the cached DDF sequencer or a wide-FMODE
line's published slot mask, a Copper WAIT wake, a pending Copper restart, a
delayed blitter interrupt, refresh or line rollover. A busy blitter, posted CPU
write, slot observer or wide-FMODE line whose fetch registers changed under way
keeps the per-colour-clock path. Beam and capture bookkeeping still use the ordinary
advance routine; audio clocks accumulate over the same interval. Differential
tests compare every serialized bus field against the quantum-by-quantum path,
including spans crossing scanlines and frames.

The beam step itself has a short form (`Bus::advance_beam_within_line`). A step
that ends inside the visible line it began on, on a fixed PAL or NTSC scan with
no interrupt in its recognition pipe, no delayed blitter interrupt, no pending
Copper restart, no light pen aimed and no beam observer, only moves `hpos` and
runs the sprite and bitplane captures. Any other step takes the general form
(`Bus::advance_beam_full`), which retires those deadlines and handles the line
and field boundaries. `beam_steps_inside_a_line_match_the_general_beam_step`
holds the two to the same serialized state.

## Agnus (`agnus.rs`)

Agnus owns the beam: `vpos`/`hpos` counters advanced per colour clock, PAL
(313 lines, 227 CCK/line) and NTSC (263 lines with long/short line
alternation) geometry, the long-field flag for interlace, and VPOSR/VHPOSR.
The long/short line toggle runs whenever the PAL decodes are off and
BEAMCON0.LOLDIS is clear, on a programmable scan as well: VARBEAMEN lines
then alternate HTOTAL + 1 and HTOTAL + 2 colour clocks, which is why the
programmable display modes set LOLDIS.
It also owns DMACON and the display-fetch machinery: for FMODE=0 fetches
the per-line fetch table comes from the DDF sequencer flop model
(`src/chipset/ddf_sequencer.rs`; see the [arbitration model](timing) for
the flop semantics: comparator edges, stop drain through a final
modulo-applying unit, cross-line run carry, OCS/ECS rule differences).
Each fetch unit uses the BPLCON0 value the sequencer sees at that point,
so a mid-row plane-count change cannot retroactively fetch earlier words,
but it can add or remove planes for later units in the same row; word
addressing stays unit-based. The DDF register value is masked to the Agnus
revision's comparator precision (OCS keeps 4-CCK precision; ECS/AGA keep
2-CCK precision), and a DDFSTOP landing mid-unit extends the fetch through
the unit starting at-or-after it plus the drain unit (the CDTV trademark
screen's hi-res $64/$A8 window fetches 20 words per row, not the truncated
18). In lo-res OCS, bit 2 of DDFSTRT and DDFSTOP remains visible
to the 8-CCK fetch-unit count: $34/$D4 fetches 21 words, $28/$D4 fetches
23, and $4A/$B6 fetches 15. Wide-FMODE units (16/32 CCK) use the same rule
rather than moving DDFSTRT down to an absolute grid. In
lo-res, the plane-order slots for a wide unit are packed into the unit's
first eight CCKs; the remaining CCKs are free for other bus users. If a
bitplane fetch block that started before sprite 7's late DMA slot is still
active at $30, sprite 7 DMA is blocked for that line; a DDFSTRT value of
$30 itself matches on the following odd cycle and does not steal the already
decided sprite slot. The condition is derived from the fetch-block sequence,
not from a single DDFSTRT value. The renderer uses the captured sprite data
after Agnus has resolved conflicts at each slot. SANITY Roots II's AGA
256-colour effects cover both sides of this: the hi-res FMODE=3 pictures need
raw-DDFSTRT unit rounding to preserve their 40-word rows, and the lo-res
FMODE=3 landscape needs packed first-eight CCK plane slots instead of
spreading those slots across the 32-CCK unit.

Like SPRxPT below, each BPLxPT is one live counter: bitplane fetches
advance it and the end-of-line modulo adds to the full pointer, carrying
across the 16-bit register boundary, and it is never reloaded at vertical
blank -- software rewrites the pointers each field. A BPLxPTH/PTL write
replaces only that half of the DMA-advanced value, which programs exploit
to flip 8-bitplane double buffers with half the Copper writes: the modulo
is sized so the end-of-frame carry lands the high half on the next
buffer, and only the PTL half is rewritten per frame.
The [pointer-write collision note](a500-bitplane-pointer-collision-2026-10-20.md)
records A500 collision-witness captures in which an OCS/ECS BPLxPT half-write
one CCK before that plane's data fetch is lost, leaving the DMA-advanced
pointer.

Agnus revisions are modelled independently of Denise (machines shipped
mixed): OCS (8370/8371), ECS 8372A (1M chip RAM reach), ECS 8375 (2M), and
AGA Alice (2M, HRM IDs $23/$33). VPOSR bits 8-14 report the chipset ID:
$00/$10 (PAL/NTSC) on OCS, $20/$30 on every ECS Agnus regardless of
revision, and the Alice IDs above. The ECS Agnus adds DIWHIGH and the
implemented subset of BEAMCON0 (PAL/VARBEAMEN/LOLDIS/HARDDIS and friends);
Alice adds the FMODE wide-fetch latch, which scales the bitplane and
sprite fetch quanta (FMODE=0 stays byte-identical to the OCS/ECS slot
timing). The fetch phase supplies the low pointer bits: 32/64-bit fetches
therefore alias words when BPLxPT/SPRxPT is not naturally aligned, and the
FMODE `10` page mode duplicates the first 16-bit word while advancing the
pointer by the full 32-bit width. Fetch bandwidth also bounds valid AGA plane
counts: FMODE0 permits 8/4/2 planes in lo-res/hi-res/SHRES, FMODE1-2 permits
8/8/4, and FMODE3 permits eight in every resolution. An overprogrammed count
fetches no bitplanes rather than clamping. BSCAN2 controls bitplane scan
doubling. With SSCAN2 set, SPRxPOS.SH10 selects doubling independently
for each sprite. Alice fetches that sprite's data only on lines whose
parity matches its vertical start. Lisa displays the held words on the
other lines, and those chip-bus slots are free. A channel with SH10 clear
continues fetching every line. SSCAN2 also masks
the high bit of Lisa's sprite horizontal comparator: HSTART `$100..$1FF`
aliases `$000..$0FF` while the bit is active. DblPAL/DblNTSC modes rely on that
alias for the Workbench pointer. DMA sprite data becomes armed at its channel's
fetch slot; when the low-byte HSTART comparison has already passed, SSCAN2's
next horizontal match places that sprite 256 lo-res pixels later in the line.
An armed sprite can also display again at that second match when its first
match occurred after the DMA fetch. Each match uses FMODE and the sprite's
armed latch at that beam position: a same-line FMODE change can add or remove
the second match, and a SPRxCTL write between matches suppresses it until
SPRxDATA arms the channel again. The renderer and live collision path use
these same beam-timed decisions. A sprite widened by FMODE's SPR32/SPAGEM
bits collides over every word its serializer shifts out, 32 or 64 sprite
pixels, the same pixels the renderer draws; a manually written SPRxDATA
word repeats across that width in both paths.

Lisa has its own HBSTRT and HBSTOP comparators. Bits 7-0 select the colour
clock and bits 10-8 select one of its eight 35 ns samples. BPLCON0.ECSENA
and BPLCON3.EXTBLKEN enable the programmable horizontal output blank.
Wrapped windows can blank both edges of the image. The native SHRES canvas
preserves a transition within a single hi-res pixel. ECS Agnus retains its
whole-clock comparator. [Commodore AA chipset specification](https://github.com/nonarkitten/amiga_replacement_project/blob/143ad5f1b5acae093ea66186e832a8ab4fb1bc0f/Specifications_AA_Chipset-Manual-ENG.pdf)

ECS Denise has no blank comparators of its own. BPLCON3.EXTBLKEN, enabled
by BPLCON0.ECSENA, switches it from its fixed internal blank decode to its
CBL* pin, which Agnus's CSY* pin drives: with BEAMCON0.BLANKEN that pin
carries composite blank, so the picture blanks from HBSTRT to HBSTOP;
without it the pin carries composite sync and the picture blanks for the
sync pulse alone (the programmed HSSTRT..HSSTOP pulse under VARCSYEN; the
hardwired pulse lies inside the fixed blank and hides nothing). With
BLANKEN and VARCSYEN both set the pin is active only where the two
windows overlap. BLANKEN by itself therefore changes nothing in the
picture, and an OCS Denise beside an ECS Agnus always blanks on its fixed
decode. Only the horizontal window of the pin is modelled: its vertical
component (programmed vertical blank without VARVBEN, sync serration and
equalisation) is not. [Commodore 8373 Denise specification](https://github.com/nonarkitten/amiga_replacement_project/blob/143ad5f1b5acae093ea66186e832a8ab4fb1bc0f/denise/refs/Denise_specification.pdf)

The CPU sees the reach too: the motherboard decode (Gary and equivalents)
routes the whole $000000-$1FFFFF window to Agnus, which decodes only as
many address bits as it is wired to see, so the fitted chip RAM image
repeats across the window. A 512K OCS machine mirrors chip RAM at
$080000/$100000/$180000, and the 8372A (A20 unused) repeats its 1M image
at $100000, while addresses past the fitted RAM inside one image select
no DRAM bank and stay open bus ($0C0000-$0FFFFF on an 8372A with 768K
fitted). Kickstart's chip sizing detects the wrap and still reports the
fitted size. Action Replay freeze-disk loaders are a regression example:
they park the supervisor stack at $100000 on a 512K OCS machine and rely
on the pushes landing at the top of chip RAM.

An 8372A machine with 512K of chip RAM mirrors like OCS, not like a 1M
machine with half its RAM missing. The 8372A's A19 input selects its
second 512K DRAM bank, and the board straps that pin (JP2 on the A500
rev 6A) to CPU A19 only when the second bank is chip RAM. In the 512K
position it follows CPU A23, which is what puts the second bank at
$C00000 as trapdoor RAM, so a chip-window access always reaches Agnus
with A19 low and the first bank answers at $080000/$100000/$180000.
Loaders that size chip RAM by writing at $080000 and looking for the
alias at $000000 depend on it: a cracked Cannon Fodder unpacks to
$080000 when it finds no alias, and ran into a Guru on the ECS-Agnus
512K + 512K A500 while the mirror was missing. vAmiga maps the window
the same way.

The strap only rewires the CPU's path into Agnus. The second bank is
still Agnus's own, and its DMA keeps the 8372A's full 1M reach: the DMA
pointers hold bit 19, and any DMA address with it set
($080000-$0FFFFF) selects the second bank, which on this strapping is
the trapdoor RAM the CPU sees at $C00000. Blitter, bitplane, sprite,
Copper, disk and audio DMA at $080000 + n therefore read and write
$C00000 + n. With no trapdoor RAM fitted (or past the part of the bank
that is), writes go nowhere and reads float to the last value the chip
data bus carried, usually the word the previous DMA slot moved: blitter
and disk DMA latch each word they transfer into `Bus.data_bus`, as the
display and audio fetches do. The first bank holds the chip RAM,
repeating through its 512K when less is fitted, and an address past
$0FFFFF (a Copper PC stepping off the end of the second bank) wraps to
$000000, since the 8372A has no A20. The CPU samples trapdoor RAM at its
granted bus slot, as it does chip RAM, because DMA can change that
RAM in the cycle's trailing colour clock. `src/chipset/dma_ram.rs`
decodes these addresses for the channels. The renderer's frame image
lays out both banks for fetches it replays, with trapdoor RAM at $080000
and smaller chip RAM once per repeat, and the debuggers disassemble
Copper lists through the same DMA view. vAmiga models the same DMA view as its
"ECS memory mirroring" option (on by default). OCS pointers hold only 19
bits, so a 512K OCS machine wraps the same DMA onto chip RAM. A
regression example: the ALARM demo 1824 Overture double-buffers through
a pointer whose swap is two bytes off, so every other frame it clears
and draws a screen at $0A0964. On a 512K + 512K A500 rev 6A that lands
harmlessly in free trapdoor RAM, as it does in chip RAM on a 1M machine.
Wrapped onto chip RAM, it wiped the demo's own code
([#1031](https://github.com/CopperlineHQ/Copperline/issues/1031)).

Sprite DMA is modelled at the register level, the way the chips work:
there is no separate "descriptor" concept. Each channel keeps Agnus-side
copies of its SPRxPOS/SPRxCTL words and the vertical comparator values
derived from them, updated identically by DMA fetches and by CPU/Copper
pokes (POS supplies the vertical start's low bits, CTL the high bits, the
whole vertical stop, and disarms the display latches). The comparators
are nine bits wide on OCS; the ECS Agnus and Alice add a tenth start and
stop bit from SPRxCTL bits 6 and 5 (SV9, EV9), which is what lets a
sprite sit below line 511 of a programmable scan. At each line start
the comparators run: passing vstart sets the channel's DMA flip-flop,
passing vstop clears it -- even when SPREN is off, which is what leaves a
sprite dead until the next field when software disables DMA across its
vstop line. Writes landing on the matching line re-evaluate immediately.

A sprite line's two DMA slots ($15+4N and $17+4N) are evaluated at their
own colour clocks. On the channel's vstop line the slots fetch the next
control words (POS in the first slot, CTL in the second); on other lines
an enabled channel fetches DATA and DATB, so chip RAM rewritten between
the two slots is seen by DATB but not DATA. The vertical-blank reset
(PAL line $19, NTSC line $14 -- sprite DMA is inhibited above it) forces
every channel's vstop to that line, which is how each field's first
control-word fetch happens; software reloads SPRxPT each vblank to point
it at the sprite list. The reset line itself is still vertical blank for
the comparators: a VSTART or VSTOP equal to it matches neither when a
control word fetched or written on that line lands nor at a later line
start, so PAL line $1A (NTSC $15) is the first a sprite can display, and
a first pair naming the reset line fetches no data and waits, pointer
parked on its next pair, for its VSTOP (vAmiga's `inVBlankArea`, the
Minimig sprite DMA engine's `vbl` term; `timing-test/sprprobe-vblankline`).
Starting the channel there instead read a field's worth of the list as
sprite data and, with SPRxPT left to walk, put the walk out of step. An
"inverted" pair (vstop before vstart, or a
$0000/$0000 terminator) simply parks the comparators on values the beam
has passed or never shows: the terminator decodes to vstart=vstop=0 and
the channel stays silent until the next field's reset.

DMACON's SPREN is sampled by each DMA slot individually, so a mid-line
edge fetches exactly one word of the pair. SPRxPT advances only on words
actually fetched: a skipped slot leaves the pointer behind and the stream
shifts accordingly. The display line assembles from the fetched words
plus the stale latch on a skipped side; a missed DATA slot never arms the
sprite, and an armed channel with DMA off keeps redisplaying its latches
at the current POS/CTL decode until a CTL fetch or poke disarms it (the
vAmigaTS sprena/sprdis families' vertical bars).

Because SPRxPT only moves on fetches, a channel that consumed its list
leaves the pointer parked at the DMA frontier past it, and the next
field's replay seeds from that frontier rather than from the stale
last-written value; programs must reload SPRxPT every field (normally
from the Copper) to keep a sprite displayed. The frame-start replay path
replays off-screen DMACON, SPRxPT and SPRxPOS/CTL writes in beam order
before rendering the visible field. The whole per-channel register state
is chip state: save states serialize and restore it directly.

A modelling note that catches people out: OCS lo-res with BPU=7 is an
overprogrammed mode. Denise still decodes six BPLDAT latches, but Agnus
only schedules four DMA streams, so planes 5 and 6 display whatever was
last latched -- this is hardware behaviour, not a bug.

## Copper (`copper.rs`)

The Copper decodes MOVE/WAIT/SKIP and executes on its beam-locked fetch
cadence (see [](timing.md)). It runs from Agnus beam
time, is gated by DMACON's COPEN, restarts from COP1LC each frame, and its
register writes are recorded as beam events for the renderer.

## Blitter (`blitter.rs`)

A scheduled per-DMA-slot engine with the hardware per-word channel
sequences for normal, line, and fill modes; see [](timing.md). Normal-mode
A/B barrel-shifter carry is a datapath latch and survives BLTSIZE row
boundaries; first/last masks, area-fill state, and modulos remain row
scoped. ECS adds BLTSIZV/BLTSIZH for larger blits.

A/B/C DMA reads chip RAM live at each granted slot, so concurrent CPU writes
and earlier D-channel writes from an overlapping blit are visible to subsequent
source fetches directly without a pre-read source snapshot or D overlay (see
[Blitter timing](timing.md)). The legacy snapshot and overlay fields remain on
the save-state struct only so older active saves still deserialize; new blits
leave them empty.

On the A1200 and A4000, Alice's blitter-completion signal inhibits the
motherboard blitter slowdown for the final normal-mode destination write.
A waiting CPU can still take a preceding body slot, and fixed DMA keeps
its usual priority over the final write.

## Paula (`paula.rs`)

Paula owns the interrupt system (INTENA/INTREQ, delivered through the
modelled IPL-pin pipe and 68000 boundary sampling), serial, and audio.

The recognition pipeline (`DEFAULT_IRQ_LATENCY_CCK`, 6 CCK) is calibrated
against the combined A500 board/CPU STOP path; it is not an isolated measurement
of propagation to the CPU IPL pins (see [interrupt-recognition latency](timing.md#interrupt-recognition-latency)):

- **Independent pipelines**: each interrupt source runs its own pipe
  (the per-bit `irq_latency_visible_at` deadlines in `src/bus.rs`), so
  asserting one source does not postpone another that is already on its
  way to the pins.
- **Waking from STOP**: the idle fast-forward of a CPU halted in `STOP` is
  bounded by the moment a latched interrupt leaves its pipe
  (`Bus::next_irq_visible_cck`), so the handler starts a few colour clocks
  after the raise rather than a whole idle step late. Without that bound
  the handler entry jitters across raster lines, which breaks software
  that rewrites sprite descriptors straight after the vertical-blank
  interrupt (regression example: *Spooky Town* by Ghostown). The
  fast-forward is bounded by interrupts still to come as well, each device
  reporting the earliest moment it can raise one (the CPU's event horizon,
  [](cpu.md#interrupts-and-stop)). For an audio channel
  playing from DMA that is the end of its block: `Paula::next_audio_irq_cck`
  places it from the words the length counter still has to count, so a
  nap that starts anywhere in a block ends at the block-end interrupt
  rather than running through it. A channel that is starting up has no
  block to count yet. Its interrupt comes with the first DMA word, so the
  deadline is the channel's next DMA slot that can serve the request it
  has posted (`Bus::next_audio_irq_cck`).

The rest of Paula:

- **Audio**: four channels running the HRM per-channel state machine
  (states 000/001/101/010/011): AUDxDAT arrivals, the period counter,
  and DMACON edges drive the transitions, whether the data comes from
  the channel's DMA slot or a CPU write (Paula cannot tell them apart,
  so a CPU AUDxDAT poke during DMA playback counts against the length
  counter like a fetch). DMA start-up performs two fetches -- the first
  from the stale pointer, discarded, raising the channel interrupt and
  resetting the pointer to AUDxLC -- before output begins; the length
  rollover reloads pointer/length at the final-word fetch and interrupts
  at the following word start. State-machine DMA requests transfer to
  Agnus at each line end and the fixed audio slots service them on the
  next line regardless of the DMACON bits (a request posted by a brief
  AUDxEN pulse is still fetched after the channel is switched off, which
  kicks the channel into free-running IRQ-mode output at the AUDxPER
  cadence -- the software "period timer" idiom, vAmigaTS pertimer1).
  Clearing AUDxEN while the channel is outputting is not sampled at the
  DMACON write: Paula only re-evaluates AUDxON at the word-start boundary
  (the 011 period event, which idles the channel when AUDxON is low and
  the channel interrupt is pending). A clear followed by a re-enable
  before that boundary is therefore missed entirely and playback
  continues from the live pointer rather than restarting from AUDxLC
  (the 2c1.adf regression, issue #74; vAmiga idles immediately on the
  clear and gets this case wrong). Only the DMA start-up states 001/101,
  which have not begun output, idle at the write.
  ADKCON attach modes feed the fetched words to the next channel's
  volume latch at word starts and period latch mid-word. LEN=0 plays a
  full 65536-word block, as on hardware. Output is band-limited onto the
  44.1 kHz mixer grid and mixed to stereo with the LED filter in emulated
  time; the live output sink converts that to the host device's rate
  ([](audio.md)).
- **Serial**: SERDAT through a one-word transmit buffer and a timed shift
  register to the configured serial sink (stdout by default; see
  [peripherals](peripherals.md#serial-sink)); SERDATR reports
  TBE/TSRE/RBF. A zero SERDAT clears the waiting word and leaves an active
  shift running. An 8-bit NUL frame includes its stop bit ($0100).
  DiagROM's diagnostic stream arrives this way.
- **Disk registers**: DSKLEN/DSKBYTR/DSKSYNC/DSKDAT and the disk-block
  interrupt, fed by the floppy controller below.
- **Pots**: POTGO/POTGOR's integrating converter is H-sync-clocked. START
  discharges the four capacitors and holds their counters at zero for 8 PAL or
  7 NTSC lines; each input then increments until its RC charge crosses the
  comparator threshold. The fixed-threshold transfer is linear in resistance
  (`t = -RC ln(1-Vt/Vcc)`), calibrated so the HRM's 528 kOhm maximum reaches
  count 255 (the recommended 470 kOhm paddle reaches 227). Each channel
  latches independently. During a START scan, a disconnected pin or a pin
  driven low by Paula remains below threshold and its counter wraps. A
  controller switch grounding an output clocks its POTxDAT counter even
  without START. When a pin configured as output-high is released, it
  charges immediately and latches its current count. An output-high pin
  that is already released at START stays at zero, as expected by software
  writing POTGO=$FFFF (e.g. the Bitmap Brothers input poll). POTGOR's
  production-Paula ID field is explicitly zero.

`JOY0DAT`/`JOY1DAT` (`$00A`/`$00C`) and `JOYTEST` (`$036`) sit on Denise's
quadrature counters (owned by the controller-port state in `src/bus.rs`):
`JOYTEST` loads bits 7-2 of all four counters simultaneously regardless of
what device is plugged into each port, leaving bits 1-0 (the quadrature input
pins, bits 9-8 and 1-0 of the 16-bit word) unaffected. Reading `JOYxDAT` on a
joystick or CD32-pad port combines the switch-driven quadrature bits 1-0 with
the retained counter bits 7-2; an analogue paddle port overlays its button
bits on top of the counters.

## Denise (`denise.rs`)

Palette (32 12-bit entries as seen by OCS/ECS; the store is the AGA
256-entry layout of high/low nibble-plane pairs giving 24-bit colour plus
the genlock transparency (T) bit, with Lisa COLORxx writes routed through
BPLCON3 BANK/LOCT banking), BPLCON0-4,
display window (DIWSTRT/DIWSTOP, ECS DIWHIGH), sprite
position/control/data registers, and CLXCON/CLXDAT collision detection.
On Lisa, CLXCON2 extends the plane match to planes 7-8 in both the rendered
and live beam-timed collision paths. Denise revisions: OCS 8362,
ECS 8373, AGA Lisa. DENISEID reads $FFFC from the 8373; Lisa drives only
the low byte ($F8) and the motherboard supplies the high one: $00 on the
A1200 and CD32, $FC on the A4000. The AGA decode adds 8 bitplanes,
HAM8, the BPLCON4 BPLAM palette-address XOR mask, and the OSPRM/ESPRM sprite
palette banks. Lisa also decodes both HAM modes in every resolution; OCS
and ECS Denise decode at most two planes in super-hires, which keeps HAM
out of it there.

Each revision latches only the control bits it has flip-flops for, and
the render replay is given the latched value. OCS Denise has no BPLCON3
and no BPLCON2.KILLEHB, so six planes without HAM or dual playfield are
always extra-half-brite on it; ECS Denise and Lisa honour KILLEHB without
ECSENA. ECS Denise implements four BPLCON3 bits (BRDRBLNK, BRDNTRAN,
ZDCLKEN, EXTBLKEN): the sprite-resolution, playfield 2 offset,
border-sprite and palette-bank fields are Lisa's, and writing them on the
8373 leaves its fixed behaviour in place. BPLCON3 latches every write on
both chips; ECSENA gates the border, genlock and blank features where
they are used, so software can write the register first and enable it
later. BRDRBLNK blanks everything Denise treats as border, which is not
only the area outside the DIW comparator window: the stretch between
DIWSTRT and the rasterline's first BPL1DAT load, and the whole of a line
with no BPL1DAT load, are border too (see video.md, the display gate). A
BRDRBLNK toggle takes effect mid-line at the colour-output position of
the write. The two BPLCON4 fields are on different Lisa timing paths:
the low byte that selects sprite palette bases (ESPRM/OSPRM) reaches sprite
colour lookup on an earlier sprite palette-control path than ordinary COLORxx
palette writes, while the high-byte BPLAM XOR continues on the normal
bitplane/control path. Lisa selects the winning playfield from the raw plane
bits, adds the PF2 palette offset when appropriate, then applies BPLAM to
the colour address. The XOR therefore cannot change sprite priority.
Lisa HAM6 loads all 24 bits of a base colour and retains both nibbles of
each unmodified component. In HAM6 and HAM8 the XOR mask selects the
operation and base palette entry. Component writes use the raw bitplanes,
as in [WinUAE's HAM XOR fix](https://github.com/tonioni/WinUAE/commit/13d09ad85c0d029c52122c6378baf82ce75e0b26).
AGA also widens dual
playfield: OCS/ECS split six bitplanes into two three-bit fields (PF1 =
planes 1/3/5, PF2 = planes 2/4/6), while Lisa extends each field to four
bits by feeding bitplane 7 into PF1 and bitplane 8 into PF2, so a 7-8
plane dual playfield addresses palette entries 8..15 per field. The extra
bits are gated on the AGA revision; pre-AGA chips never carry bitplanes
7/8 and keep the exact three-bit decode. Denise state is not rendered live
-- writes become beam events that the [video pipeline](video.md) replays.

BPLCON2's PF1P/PF2P priority codes behave differently on the two chip
generations, and the split is where the evidence is. Denise draws a dual
playfield field transparent when its code is programmed out of range (5-7):
the winning field collapses to the background instead of revealing the
field behind it. That is photographed on an A500 (vAmigaTS
Denise/Registers/BPLCON0/invprio1 runs PF2 code 7 and the real machine
shows background between the bars).

Lisa does not inherit it. Alfred Chicken runs its whole in-game display at
BPLCON2 = 0x003F -- both codes 7 -- and draws an eight-plane dual playfield
on real AGA hardware, which the Denise rule would blank to the background
colour. The quirk came from an OCS/ECS-only reference, so it never
carried evidence about Lisa in the first place; WinUAE, which does model
AGA, resolves the playfield colour from the plane bits alone and uses the
codes only to mask sprites. On both chips the code still saturates in the
sprite comparison, where it counts the sprite pairs passing in front of the
playfield: 101/110/111 behave as 100. No AGA photo of invprio1 exists yet
to confirm Lisa ignores out-of-range codes entirely rather than differing
some other way.

The ECS DIWHIGH high bits only stay in force until the next DIWSTRT or
DIWSTOP write, which re-arms the OCS-implicit high bits derived from the
low DIWSTRT/DIWSTOP values. Software that programmed a wide window through
DIWHIGH and then touches DIWSTRT/DIWSTOP falls back to the implicit
window, so the replay must drop the stale DIWHIGH on those writes rather
than hold it.

Lisa's DIWHIGH also carries two fine bits per edge (bits 4-3 for the
start, 12-11 for the stop): H1 is a 70 ns step and H0 a 35 ns step below
the low-resolution position DIWSTRT/DIWSTOP name, in every resolution.
They extend the window comparators, not the bitplane position, so an edge
moves across a picture that stays put. ECS Denise has no such bits. The
beam-timed collision path and the frame analyzer's window markers still
use the low-resolution window.

DIWSTRT value zero is still a real Denise comparator position. The emulator
only treats the display window as unprogrammed when DIWSTRT and DIWSTOP are
both zero; a zero start paired with a non-zero stop opens the window at beam
zero and can expose deep overscan.

Vertically the window is a flop, not a level comparison: it is set when the
beam line matches DIWSTRT.V and reset when it matches DIWSTOP.V (reset wins
a tie), with the comparators running against the live register values. A
mid-frame rewrite of the window therefore arms the comparators for a later
line but never re-opens a window whose old DIWSTOP already matched this
frame. That ordering is what makes the common copper screen-split idiom
safe on real hardware: close the main screen at line N, spend the rest of
line N writing the lower band's DIW, mode and bitplane pointers, and let
the new DIWSTRT match open the band at line N+1 (Kang Fu CD32's status bar
is the regression example; a level test resumed fetching in the tail of
line N and raced the pointer writes). The flop is evaluated at every line
start and after DIW writes; the last raster line of the field being
scanned forces a reset (winning over a DIWSTRT match on that line), so a
window whose DIWSTOP line the beam never reaches stays open only to the
end of its own field and the next field's top starts closed. That line
follows the field: 312 (PAL) or 262 (NTSC) on a progressive or interlaced
long field, one line earlier (311 / 261) on an interlaced short field,
and the programmable frame's last line under VARBEAMEN, whose frame may
end before line 312 or run past it mid-frame (DblPAL). The A1000's
original DIP Agnus (8361/8367) is the exception: its vertical blank starts
on line zero and forces the window closed there, so an open window shows
every field's last line and the next field's line zero never fetches
(WinUAE and Minimig model the same split). Copperline has no separate
revision for the DIP Agnus yet; it is the OCS Agnus of the machine with
the A1000's WCS at `$FC0000`.

The short field's own reset keeps the two fields of an interlaced screen
aligned when its DIWSTOP is the long field's last line. vAmiga resets on
the fixed standard line only, which a short field never reaches: the
window then carries across the wrap and the long field fetches from the
top of the frame, one field shifted against the other, which a woven
picture shows as swapped fields. The Video Toaster 4.2 switcher is the
regression example: its NTSC interlaced screen (DIWSTRT line 21, DIWSTOP
line 262) has planes of exactly 481 rows, the 241 lines the long field
shows (21-261) and the 240 the short field shows when its line 261
closes the window (21-260). The `vdiwprobe-flop` golden render pins the
progressive-PAL case and `vdiwprobe-lace` the interlaced one; no hardware
photograph pins the reset line on programmable totals yet. The latch is
part of the save state: it is
history-dependent, and control sessions can snapshot mid-frame where no
register-derived reconstruction is exact.

Setting `DIWSTRT.V == DIWSTOP.V` (often below the visible area via
`DIWHIGH`) creates a vertical display window that never opens, which
software uses to blank the bitplanes for a whole frame while it redraws
its buffers. Sprites do not use the bitplane vertical comparator, so
backdrop sprites (`BPLCON3.BRDRSPRT`) stay visible through the blanking
(regression example: *Nexus 7* scene transitions with
`DIWSTRT.V = DIWSTOP.V = 301`). The level-based window test treats this
tie as closed; the `vdiwprobe-empty` golden render (verified against
vAmiga) pins the whole-frame blanking.

If the registers are rewritten to matching values mid-frame after an earlier
`DIWSTRT` match already opened the window, the window remains open until the
beam reaches the shared comparator line, where reset takes precedence. The
renderer uses DMA capture history as the authoritative vertical window state
and falls back to level tests only when no DMA rows were fetched
(`vdiwprobe-tieopen`).

The interlace long-frame latch (VPOSR bit 15) auto-toggles only while
BPLCON0 LACE is set; outside interlace it holds its value -- the power-on
state is set, so progressive fields normally read LOF=1, and a value
written through VPOSW persists until the next laced toggle. The latch
alone selects the frame length: 313 lines set and 312 clear on PAL, 263
and 262 on NTSC, with LACE on or off. A progressive display therefore
runs short frames after software clears LOF through VPOSW, or switches
LACE off during a short field, until something sets the latch again
(`posprobe-lof`, verified against vAmiga). LACE only makes the latch
toggle at the end of each field.
A programmable scan (BEAMCON0.VARBEAMEN) replaces the fixed counts with
VTOTAL + 1 lines, and under interlace its long field runs VTOTAL + 2
lines, as the AA register list describes VTOTAL. WinUAE extends the
field by the latch alone (VTOTAL + 1 + LOF), which differs for a
non-laced scan with the latch set; that case stays at VTOTAL + 1 here
until a hardware measurement settles it.
The held power-on state matters for the phase: the first field after
software enables LACE toggles to a short field, as on real hardware,
which is the absolute field order that software pairing its per-field
images blindly (without reading VPOSR) was authored against.

## CIA (`cia.rs`)

A small 8520 model used for both CIAs: I/O ports, the
interval timers with cascading and underflow pulses, the 24-bit TOD
counters (VSYNC-clocked on CIA-A, HSYNC on CIA-B) with latch and alarm
semantics (including the hardware quirk that a reset alarm is $000000),
and the ICR with its read-clears behaviour. The /IRQ pin follows an
INT-flag edge one E-clock later, armed per interrupt source (timers land
on the same E-cycle their underflow was observed; the other sources take
the extra cycle), matching the CIASetInt latency observable from the CPU.

CIA-B TOD counts one per raster line from whatever value software loads,
wherever in the frame the load lands. It has no link to the frame, so
its value says nothing about the beam line unless software loaded it at a
known one.

CIA-A carries /OVL (the reset-time ROM overlay at `$0`), the keyboard
serial port (SDR/ICR with the KDAT handshake and an emulated
keyboard-controller pacing delay; input bits shift into a separate
register and SDR takes the whole byte on the eighth CNT edge, so
software polling SDR sees the previous byte until then, never a partial
one), the fire-button lines, and the
Centronics parallel data port: its port-B access pulse (`PC`) is the
Centronics `/STROBE`, so the bus samples the physical PRB pins without
creating another access, forwards one strobe to the attached parallel
peripheral, and feeds an accepted byte's `/ACK` edge back through CIA-A
FLAG. With no peripheral attached the line remains unacknowledged, like an
unplugged cable. CIA-B carries the floppy control lines (motor, select,
side, step), the FLAG input pulsed by the disk index, the parallel
status lines (BUSY/POUT/SEL on port A bits 0-2), and the RS-232 control
lines: /DSR, /CTS, and /CD inputs on port A bits 3-5, driven through the
inverting 1489 receivers by whatever the serial port is wired to on the
host (see [peripherals](peripherals.md#serial-sink)), and the /RTS and
/DTR outputs on bits 6-7. PB6/PB7 pulse-output mode
holds the selected pin low for one E-clock; reading PRB observes the pulse
without shortening it.

CIA timing is resolved on the E-clock grid (one tick per five colour clocks),
which is the smallest phase the current CPU/bus boundary exposes. Timer
underflow and delayed-source IRQ differences are preserved on that grid, as
are the TOD mid-ripple alarm quirk and one-E PB pulse width. Transitions wholly
inside one E-clock -- the internal high-byte load edge and individual TOD
nibble carry phases -- are deliberately collapsed into the enclosing register
access or TOD tick. They require a per-phase CIA scheduler before software can
observe them; adding ad-hoc instruction delays would make their phase depend
on host slice size and is therefore outside the deterministic timing model.

The 68000 `RESET` instruction asserts the external reset line without
resetting the CPU core or clearing RAM. Copperline resets the CIA port
state on that line, so CIA-A releases `/OVL` and the boot ROM overlay is
visible again before Kickstart reads the reset vectors.

## Floppy (`floppy/`)

Disk DMA sees the data passing under the head as the disk rotates. The
index pulse fires once per revolution into CIA-B FLAG.

The drive selected just before the rising edge of `/STEP` (CIA-B PB0)
samples `DSKDIREC` (PB1) on that edge. A trackloader can pull `/STEP`
low, change direction, then raise `/STEP` to move away from cylinder 0.
Sampling on the falling edge loses that first inward step and leaves
the head one cylinder behind. The stepper ignores pulses less than 140
colour clocks (about 40 us) after the last accepted rising edge in
either direction. Read data takes longer to settle after a reversal
than after another step in the same direction.

The head travels from cylinder 0, where /TRK0 gates further outward
pulses, to an inner end stop at cylinder 83, past the 80 cylinders that
AmigaDOS formats (WinUAE and vAmiga stop at the same cylinder). A
trackloader that steps beyond cylinder 79 and then counts its pulses back
out stays where it believes it is; clamping at 79 would leave it short by
however far it overshot (regression example: *Anathema* by Bitbuster
Crew, issue #1070). A real drive on a FluxBridge interface stops at the
last cylinder that drive reports instead, so the emulated head never asks
it for one it cannot reach, and a write the bridge is handed for a
cylinder outside its range is refused rather than laid on another one.
A track with no recording -- past an image's last cylinder, a slot an
extended ADF, DMS, IPF or SCP image leaves empty, or a UAE-1ADF raw slot
of zero bits (how WinUAE stores an unformatted track, with its bytes
reserved for a later write) -- reads as unformatted media: the platter
turns at the medium's speed and pulses the index once a revolution, and
the read channel delivers random cells, drawn afresh each revolution. The
generator is seeded by the track and by a count, kept in the save state,
of the revolutions of noise the drive has drawn, so the cells do not
depend on how emulated time is sliced into ticks and runs stay
deterministic. A sync search over that noise eventually matches by
chance, as it does on a real drive. Writes to tracks a standard ADF has
no room for are discarded with a warning.

Reads assemble MFM bitstreams from the AmigaDOS track layout (11 sectors
per track at double density, 22 at high density);
DSKSYNC matching, word-at-a-time DSKDAT, and DMA into chip RAM behave as
Paula documents. Non-WORDSYNC read DMA drains Paula's recovered 16-bit
disk word phase even when DSKLEN is armed between disk-word boundaries.
WORDSYNC is the explicit mode that realigns framing to a matched sync word
before transfer and again on every later DSKSYNC match during it, so the
sectors after an index wrap on a track whose cell count is not a multiple
of 16 still land word-aligned (AROS's trackdisk.device reads 1.08
revolutions this way and scans the buffer on the word grid; Kickstart's
reads without WORDSYNC and bit-searches itself).

DSKBYTR is driven by the track read shifter: received bytes and `DSKBYT`
reflect the shifter's bit counter (reset by `WORDSYNC` matches whether or
not a DMA transfer is active), while `WORDEQUAL` reflects the
instantaneous comparator level (true only for the single cell matching
`DSKSYNC`). Reading `DSKBYTR` clears `DSKBYT`, while the `DSKSYNC`
interrupt latches the comparator edge. This keeps byte framing correct
from any sync-word phase on IPF and flux tracks, which protection schemes
such as Copylock depend on (regression example: *Lemmings*).

Supported image formats (`floppy/formats.rs`): ADF (read/write), UAE
extended ADF, DMS (decompressed by `dms.rs`), and read-only IPF (decoded
by `ipf.rs`) and SCP flux images, each optionally gzip-packed (ADZ) or the
single file in a ZIP. Real 3.5" drives attach through FluxBridge
(`src/fluxbridge/`, [](../guide/fluxbridge.md)). Connected mechanisms with
no media keep the active-low disk-change line asserted; a step pulse only
clears that latch once media is actually present, so guest software sees a
no-disk condition rather than unreadable track data.

Replacing a mounted image in one operation models an eject followed by an
insert two emulated seconds later. Some loaders pulse `/STEP` before sampling
`/CHNG` about once a second. With an instantaneous swap, that pulse would
clear the latch before the loader could observe the empty drive. During the
interval the head can step, but the drive supplies no data or index pulses.
The controller retains the decoded image and counts down in colour clocks
even when deselected. Save states preserve both. An explicit eject cancels
the countdown, so separate eject and insert operations retain their own
timing.

Moving the write-protect tab uses the same empty interval and retains
the mounted image. A tab change during a swap leaves its countdown alone.
Writes are blocked while the drive is empty. Once the disk seats, CIA-A
reports the new tab position after the usual settling delay.

The decoder records whether the source file supports write-back separately
from the tab, since a packed ADF has the same decoded sectors as a writable
one. Unlocking checks the host file against the mounted bytes. Extended
ADF decoding can discard padding, so the check uses the original length
and SHA-256 until the first track write re-encodes the whole image.

The window's drop handler checks ZIP member names through `package::list`
before routing an archive. A `.slave` or `.slav` member selects WHDLoad;
otherwise the archive goes to the floppy loader, as it does through the
disk picker. The package listing ignores macOS metadata files and requires
no payload decompression for this decision.

Standard ADF and AmigaDOS tracks are synthesized as one PAL-sized
revolution: 11 sectors occupy 5984 MFM words, and the generated revolution
is 6334 16-bit MFM words so the index gap matches normal Amiga floppy
timing. This matters for raw loaders that DMA a fixed-size window and make
their own assumptions about the post-sector gap. UAE extended raw tracks,
IPF tracks, and SCP flux captures keep their stored track length and
per-revolution timing instead of using this synthetic geometry.

Density is a property of the inserted medium, sensed the way an HD
mechanism senses the disk's HD hole. A high-density image -- a
1,802,240-byte ADF, an HD DMS archive, an extended ADF whose AmigaDOS
tracks hold more than 11 sectors, or a raw revolution too long for one
DD rotation at 2 us cells -- turns at 150 RPM. The generated HD
revolution is 12668 MFM words, exactly twice the DD one (22 sectors
fill 11968 and the index gap the rest), fitted to the doubled
revolution period, so Paula sees the DD word cadence and only the
revolution takes twice as long.

The drive-ID poll follows the medium as an HD mechanism's does: the HD
answer while an HD disk is inserted, the DD answer with a DD disk or
none. disk.resource's `GetUnitID` reports these as `DRT_150RPM`
(`$AAAAAAAA`) and `DRT_AMIGA` (`$00000000`), and trackdisk re-reads the
ID on every insertion to choose 11- or 22-sector geometry, so DD boots
are unchanged. That includes DF0: the internal DD mechanism has no ID
circuit (its /RDY mirrors /TRK0 with the motor off), but the A3000 and
A4000 internal HD mechanism does, so DF0 shifts out the HD ID with an
HD disk inserted.

IPF images are decoded by `ipf.rs` rather than the closed-source `capsimg`
library. The format stores each track as blocks of *stream samples*: sync
marks and raw runs are already-encoded MFM written through untouched (which
is how an address mark keeps its illegal clocking), while data and gap
samples hold decoded bytes the loader MFM-encodes, setting the clock bit
only between two zero data bits. Block gaps are filled either from a single
repeated byte or from forward and backward gap streams whose loop samples
stretch to meet at the write splice in the middle. Each track is checked
against the bit counts its descriptors declare and then rotated so the
revolution starts at the index, matching the shape a flux capture already
has. IPF track density variations (the `IMGE` density field) are
modelled as cell-time weights relative to nominal speed, following the
CAPS library's definitions: Copylock Amiga masters key sectors at -5.5%,
-0.5%, and +4.5% (blocks 4-6 or 0-2), while the Copylock ST, Speedlock,
and Brierley models apply +/-5-15% weighting per block. Scaling the cell
clock (`TrackRev::prefix_cck`) lets timing loops that poll `DSKBYTR`
detect the intended cell density differences (the Copylock check on
*Lemmings*, for example). A weak sample carries only a length, with no
payload; each decoded bit reserves two weak cells. The decoder records those
spans before index rotation, resets the following MFM context, and produces
eight realizations using a local fixed-seed PRNG. Only weak cells change.
Each revolution is separately word-padded, so partial-word track ends do not
shift the next revolution. `RawMfm.revolutions` feeds the existing cyclic
reader, save states and netplay transport without adding runtime RNG state.
Tracks without weak samples still contain one revolution. The eight-pass
cycle is a deterministic approximation, not a physical noise distribution.
The generated bits represent raw readback cells, including clock positions;
they are not constrained to legal MFM or filtered to exclude `DSKSYNC`
matches. This follows the preservation decoder's
[`CCapsImageStd::UpdateWeakBit`](https://raw.githubusercontent.com/rsn8887/capsimg/c92d17b4383ebf432788f7b5a38fdd6902376f00/CAPSImg/CapsImageStd.cpp),
which writes pseudo-random raw bitfields directly. An accidental sync in a
weak span can therefore reframe Paula's following words; that is part of
this readback approximation. MFM-encoding the noise or rejecting sync values
would impose a constraint absent from the weak-medium representation.

The drive sounds ([](../guide/configuration)) are driven by this model's
real state transitions -- motor spin-up, seeks, the empty-drive poll click.
Each step that reaches the stepper is reported with its drive and the
cylinder it landed on (a sample set picks its click by cylinder), and disk
inserts and ejects are reported so a set's "snatch" plays on the next
spin-up. What a sample set plays is computed from a serialized record of
these events that does not depend on which set, if any, is installed, so
save states and netplay checksums are the same with or without one.

Floppy drive motors are controlled by an internal latch: `/MTR` is sampled on
the falling edge of `/SEL`, and the level of `MTR` while selected is ignored.
Starting the motor requires asserting `/SEL` while `/MTR` is low; stopping
requires `/MTR` to be high before and after the select transition (matching
WinUAE and vAmiga hardware tests). External drives clock their drive ID shift
registers off these select edges while the motor is stopped; a standard DD
`DF0:` mechanism contains no ID hardware (an HD disk in `DF0:` shifts out the
HD ID as described above). An external unit presents the current ID bit on `/RDY`
whenever its motor is stopped -- from power-on, not only after the
motor-on/off reset that begins an ID read -- and the register is circular, so
clocking past the last bit brings the first one back round. A standard Amiga
DD drive's ID is all ones, so it holds `/RDY` asserted whenever it is selected
with the motor off; software can probe for a connected external drive that
way at any time, long after Kickstart's own ID read at boot.

When internal DD `DF0:` latches motor-off with `/RDY` asserted, the line
stays asserted for 30 colour clocks before returning to the `/TRK0` level.
The hold applies to the CIA status input. The motor latch stops disk-cell
delivery immediately.

Disk DMA against a mechanism that cannot deliver cells -- no media in the
drive, or the motor line off -- arms normally and then pends: Paula has no
readiness interlock and waits for data forever, so the guest's own timeout
governs. A media insert or motor start mid-transfer brings the pending
transfer to life exactly as on hardware; nothing completes early (the
turbo burst also refuses drives that are not ready).

## Known AGA/ECS gaps and non-goals

Most ECS and AGA behaviour is implemented (the register notes above and
[](video.md)), including AGA palette reads through BPLCON2.RDRAM with
BANK/LOCT selection and the read-only COLORxx window (the `rdram-aga`
golden render); other ECS register readback is pinned by unit tests and
the vAmigaTS sweep. The chipset gap that remains:

- **Sub-unit AGA DDF stop effects** beyond whole-unit completion are not
  modelled; the current model starts from DDFSTRT, or from `$18` when
  BPHSTART is still latched from the previous line, and rounds DDFSTOP
  through complete FMODE units.

Deliberate non-goals, recorded so they are not re-investigated: A2024 /
UHRES dual-scan display (a one-time "not emulated" warning is kept),
genlock ZD output beyond register storage, and AGA "double CAS"
memory-timing fidelity beyond what `timing-test/` measurements justify.

### A500 single/dual playfield collision checks

Paired A500 measurements confirm sprite-PF1 matching differs: single-playfield
mode also requires the even-plane match, while dual-playfield mode permits the
odd match independently. The matrix found no corresponding mode difference in
sprite-PF2 or PF-PF bit0. The active paired test pins sprite matching.

The consensus fixture `src/bus/tests/data/a500_playfield_modes.csv` comes from
two independent 512-case PAL A500 runs, two repeats per condition. It covers two
lores planes, four constant patterns, four CLXCON enable masks and four desired
values, sprite0 on/off, and DPF off/on. BPLDAT starts zero before constant DMA
output. Full references are versioned in
`amiga-hardware-probes/references/playfield-modes-v1`; ROM SHA256 is
`3a614aba9686ad37d83a210a0016b6ec870e36d1fa07294ba0e4ab0c31d82765`.

Live PF-PF bit0 uses the enabled CLXCON odd/even matches in either playfield
mode, including zero-valued data. Classic lores DMA comparison starts one lores
pixel before the first copied BPL1 word reaches the comparator. Its data stream
follows the captured fetch origin, independently of DIW. The first BPL1 slot
is at origin+7 CCK; data follows two CCK later. DIW still gates comparison.

CLXCON/CLXCON2 collision-control events use the absolute pixel comparator
coordinate and a two-CCK register delay, separately from render-write placement.
The event keeps the correct scanline when those delays straddle line end.
CLXDAT's CPU sampling phase is unchanged.

The additional fixture `src/bus/tests/data/a500_playfield_gates.csv` contains 896
consensus cases from two independently repeated A500 sweeps. Finite Copper
lists open/close CLXCON gates, with an INTREQR completion witness and zero second
CLXDAT controls. Independent DDF/DIW shifts and isolated first/last-bit words
distinguish mask delay, startup and stream placement. References:
`amiga-hardware-probes/references/playfield-gate-v1` and
`amiga-hardware-probes/references/playfield-word-gate-v1`.

The original late-clear matrix retains 24 mismatches: Copperline clears four
CCK later in those cases, crossing the short startup zero interval. Its strict
512-case contract remains unchanged; these are unresolved CPU/DMA observation
timing differences. This correction does not claim complete AGA, hires, manual
bitplane or sprite-edge timing coverage.

Run the active paired regression with
`cargo test --profile ci --locked --lib bus::tests::playfield_modes`.
The paired PF-PF tests and the new gated hardware fixture are active. External
ROM replay remains necessary to cover the CPU and DMA instruction paths.
