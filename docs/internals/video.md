# The video pipeline

The renderer's central rule: **it never races the chipset.** The chipset
does not paint pixels as it runs; instead, every render-relevant event is
recorded with its beam position, and the renderer replays the completed
frame's events afterwards. The live emulation and the painting of pixels
are decoupled in time but exact in beam position. In normal windowed and
headless runs, replay runs on a render worker thread, and a window's GPU
presentation runs on a present worker thread; the CPU and custom-chip
model stay on the main thread.

## Recording: beam events (`video/beam.rs`)

As the core runs, the bus records Copper and CPU writes to render-relevant
registers -- BPLxPT, BPLCONx, COLORxx, DIWSTRT/STOP, DDFSTRT/STOP, modulos,
sprite registers -- as `BeamRegisterWrite` events tagged with
`(vpos, hpos, source)` (`bus.rs`). Chip-RAM writes that can affect a frame
already being fetched are recorded similarly, as `BeamChipRamWrite`.
`BeamEventIndex` (`video/beam.rs`) buckets events per scanline so replay
does not rescan the full frame log per line.

## Replay: planar to RGBA (`video/bitplane.rs`)

At frame end the renderer starts from a snapshot of display state, then
walks each scanline applying that line's recorded events at their beam
positions: a palette write at `hpos` changes the colour of pixels to its
right, and a mid-line BPLCON1 write shifts the scroll mid-line, exactly as
the beam would have seen it. The snapshot is Denise's state at the frame
wrap, so a frame opens with the palette the last write left, and every
COLORxx write of the frame, from the CPU or the Copper, is replayed at the
beam slot where it landed. Nothing is carried in from other frames: a
palette written below the picture, as a Copper interrupt handler often
does, first shows on the next frame, as it does on the monitor (test
`palette_written_in_a_copper_interrupt_is_not_replayed_into_later_frames`).
Writes above the first captured line fold into that row's starting palette
in beam order, whichever chip made them. A write carried in a field's last
few slots takes effect on the next field's first line: the bus journals it
into the next field, which it opens
(`cpu_palette_write_landing_past_the_field_end_shows_from_the_next_field`).
Bitplane data is fetched via the recorded BPLxPT state in the hardware
fetch order, shifted through beam-timed BPLCON1, decoded through EHB / HAM
/ HAM8 / dual-playfield rules (the pixel pipeline carries 24-bit colour
end to end; OCS/ECS paths keep their exact 12-bit maths and expand by
nibble), and composited with the eight sprites under playfield priority,
while CLXDAT collisions are accumulated.
Size-split child modules in `video/bitplane/` hold the fetch geometry
(`fetch.rs`), Denise pixel output and colour decode (`output.rs`), sprite
collection and drawing (`sprite.rs`), and the `COPPERLINE_*` diagnostic
logging (`diag.rs`).

The CLXCON/CLXCON2 playfield classification is a frame-local 256-entry
truth table retained across scanlines and rebuilt when its control key
changes. Each framebuffer collision entry is packed into one byte; this
is only a representation change, and the same playfield-presence and
match bits feed sprite priority and CLXDAT.

For DMA-fetched HAM playfields, the display window gates framebuffer output
and collision recording, but it does not rewind the HAM component history:
Denise's hold register advances on every shifted sample, so fetched samples
that sit before DIW opens (a late DIWSTRT, or an early DDFSTRT) still
advance the hold colour, and replay pre-advances those hidden samples
before painting the DIW edge. The standard `$81` window edge
is flush with the standard `$38` picture (both at framebuffer x 62,
hardware-verified on the sblit0 A500 photo), so a stock screen hides no
samples. Overscan HAM pictures rely on the hidden span: the Lemmings 2
FES demo's DMA Design logo (DDFSTRT `$30`, DIW HSTART `$79`) opens each
line with a set-palette pixel in the eight hidden lo-res samples, and
bounding the history to the display-phase samples turned its left edge
into modify-green streaks.

Single-word lo-res fetch placement is linear in DDFSTRT: each 8-cck fetch
period before the standard `$38` slot moves the picture exactly 16 lo-res
pixels left (hardware-verified against the vAmigaTS
`Agnus/DIW/OLDDIW/diw1` A500 photos, OCS and ECS). Early and late
single-word lo-res DDF keep the picture beam-anchored; the renderer must
not add or subtract a sample just to align the picture to a fetch-unit
boundary. Hi-res early DDF is beam-anchored the same way: content fetched
ahead of the window edge is hidden by the window comparator alone
(XSysInfo's DDFSTRT `$38` panel clips exactly its one pre-fetch word), so
when an extreme-overscan screen opens the window early as well (KS 3.2
Overscan editor on ECS: DDFSTRT `$28` with DIWSTRT h `$5D`), the early
words are visible inside the window rather than being snapped away
(issue #186).

Denise's display gate has two parts: the horizontal DIW flip-flop AND the
rasterline's first BPL1DAT load. DIWSTRT alone does not open the window.
When DDFSTRT is late enough that DIW opens before DMA has delivered the
first BPL1DAT word for the row, the output stays border until that plane-0
fetch reaches Denise, and a rasterline with no BPL1DAT load at all (BPU = 0,
or a mode whose fetch table carries no planes) is border across its full
width whatever DIWSTRT and DIWSTOP say. On OCS Denise the border is COLOR00
either way, so the distinction is invisible there; with ECS/AGA
BPLCON3.BRDRBLNK (and ECSENA) those stretches are black, which is how the
vAmigaTS `Denise/Registers/BPLCON3/brdrblnk2` and `Agnus/DDF/AGADDF`
A1200 photos show it: plane-less Copper-ruler lines vanish under BRDRBLNK,
and nothing but black sits left of the bitplane data. The window stays open
from the load to DIWSTOP, so the stretch after the last fetched word keeps
showing COLOR00. The gate column of a DMA line follows the BPL1DAT load
itself (the last slot of the first fetch group), not the shifter reload the
picture is placed at; the two coincide for an on-grid DDFSTRT. For an
off-grid lo-res DDFSTRT the picture waits for the next reload slot while
the gate is already open, so COLOR00 shows in front of the data
(`Agnus/DDF/AGADDF/agaddf3`, DDFSTRT `$3C`: a grey strip left of the lo-res
data on the A500+ and A1200 photos that the on-grid `agaddf1` lacks). The
gate never opens after the first painted sample, so a wide-FMODE picture
placed ahead of its fetch slot is not cut back, and BPLCON1 delays the data,
not the gate, so a scrolled line shows COLOR00 between the two. A manual
BPL1DAT write (Copper or CPU) opens the gate too, at the bus-recorded
write column. After the playfield paint the renderer repaints the open-DIW
stretch before the gate with the border pixel
(`enforce_display_gate_border`), sampling BPLCON3 and COLOR00 per pixel.

That gate is placed in the bitplane/DIW coordinate domain, not the normal
Copper/register-write output domain, because it follows the fetch slot that
loads BPL1DAT. Once that first DMA word is visible, the renderer samples the
enabled bitplanes from the complete latched word; it does not expose the
first word plane-by-plane according to each plane's individual DMA slot.

BRDRBLNK itself switches the border between COLOR00 and black at Denise's
colour-output stage: a BPLCON3 write that toggles it takes effect at the
column a COLORxx write in the same bus slot would (without Lisa's
one-hires-pixel palette delay), mid-line, so a BPLCON3 MOVE replacing one
COLOR00 move of a Copper ruler blanks from exactly the stripe it replaces
(`brdrblnk2` A500+ and A1200 photos). The other BPLCON3 fields keep the
generic register timeline. The two timelines are independent: when a
control write shortly before the toggle (a BPLCON2 MOVE in the previous
Copper slot, say) has already recorded its change at a later column, the
blanking bit still starts at its own colour-output column and is carried
into that later change, and neither write moves the other.

If a manual BPL1DAT write starts a word before a later DMA BPL1DAT load
point, replay stops the manual word where that DMA word replaces Denise's
shifter.
A manual BPLxDAT write (Copper or CPU, typically with bitplane DMA off --
the "chunky copper" display technique) loads Denise's holding register, and
the serializer parallel-loads the held word on its free-running word
cadence, not at the write position: the 16-pixel batch snaps to the next
word-grid slot after the write's bus landing (slots every 32 framebuffer
pixels in lo-res and 16 in hi-res, anchored two pixels left of the DIW
`$81` column) and is DIW-clipped there like any fetched pixel. Writes four
colour clocks apart can land in the same slot, and re-arming before the
load strobe replaces the held word instead of starting a second batch, so
a per-line raced (COLORxx, BPL1DAT) stream renders as a continuous field
with a straight window-edge clip. Pinned by the `bplprobe-dat` golden
probe (WAIT-position sweeps against the DIW border plus double-write,
bit-order, scroll, and hi-res bands; vAmiga-verified byte-identical) --
the Desire "Hamazing" Hexagon left-edge regression class.

The OCS/ECS BPLCON1 scroll nibbles count lo-res pixels regardless of
resolution: one step shifts a hi-res playfield two hi-res samples and a
super-hi-res playfield four, and the comparison narrows with the word
cadence, so hi-res ignores nibble bit 3 and super-hi-res bits 2-3 (pinned
by the `ddfprobe-hscroll` golden probe on the Kickstart 2.05 boot-screen
constellation, vAmiga-verified). AGA's extended BPLCON1 fields feed the
same per-plane delays through `aga_bplcon1_scroll_samples` (the part below
one native pixel is `scroll_subsamples`, described with the 35 ns output
below), masked to one
fetch-unit width in native samples: 16, 32 or 64 samples for the selected
FMODE. In hi-res that is 8, 16 or 32 lo-res pixels; in SHRES it is 4, 8 or
16. Applying a lo-res-sized mask at every resolution left SHRES BPL32 taps
8/16/24 one or two words too far right. The `ddfprobe-agaresfold` matrix
checks those wrap points against vAmiga v5 band interiors.

An off-grid DDFSTRT interacts with the scroll in both fetch regimes. An
FMODE=0 fetch placed off the shifter reload grid rounds UP (the data is
late for its own slot), and a scroll that covers the lateness catches the
floor slot one gulp earlier (vAmiga-verified, `ddfprobe-phase`). On a wide
FMODE fetch, the shifter uses the grid point at or before the DMA run
start as its reference. The distance from that point to the run start
in pixels is `earliness`. Denise's reload comparator runs on the absolute
hpos gulp grid, so the fold boundary is `earliness + pipeline`, with an
8-cck fetch-to-comparator pipeline. Scroll taps at or past the boundary see the
next gulp's data and sit one full gulp left of taps below it, and an
exactly on-grid start folds from the pipeline alone (taps at or past 16
lo-res px). The boundary wraps at the gulp: a tap reloads on the first
grid cell at or past the arrival, so an arrival more than one gulp past
the grid point also misses the following cell for the taps below
`boundary - gulp`, which sit one full gulp right of the others, while an
arrival exactly one gulp past leaves every tap on the following cell and
nothing folds. Pinned by `ddfprobe-agafold4` on the Turrican 2 AGA
playfield constellation (issue #1024: lo-res BPL32, DDFSTRT `$2C` ->
arrival 40 px, wrapped boundary 8, plus a BPL64 phase-28 group with
boundary 8), vAmiga-verified band by band: the game pans 2 px a frame
over taps 30..0 and steps its bitplane pointer one 32-bit fetch on the
tap 8 -> 6 frame, so a saturating boundary threw its picture 32 px left
on taps 6..0 and showed the unfinished buffer column at the right edge.
Only lo-res applies the wrap; hi-res and SHRES keep the saturating rule
until their pipeline is measured (see the `ddfprobe-agaresfold` note
below).
The unwrapped boundary is pinned by two golden probes, both
FS-UAE-verified band by band and re-verified against vAmiga 5.0b1's
`A1200_2MB` AGA setup:
`ddfprobe-agafold` on the
Alien Breed II AGA playfield constellation (issue #248: lo-res BPL32,
DDFSTRT `$24` -> earliness 8 px, boundary 24), whose scroller pairs the
folded taps with a one-gulp pointer step and jumps 32 px for 4 of every
16 pan frames without the fold, and `ddfprobe-agafold2`, which sweeps
the DDFSTRT phase on the 64-bit fetch across the SANITY Roots II AGA
swirl/kaleidoscope constellation (issue #371: lo-res BPL64, DDFSTRT
`$58`/`$38` -> earliness 48 px, boundary past the 0..63 tap range), whose
taps 16..43 must render linearly -- the earlier last-earliness-window
rule (`fold at gulp - earliness`) reproduced AB2's map but folded every
Roots tap >= 16, pulling the swirl a gulp left and shearing the
kaleidoscope line by line. The hi-res/SHRES scaling of the pipeline is
not yet externally verified; only lo-res is pinned.

`timing-test/ddfprobe-agaresfold.asm` supplies the missing observation
matrix: 48 bands covering hi-res and SHRES, 32/64-bit fetches, on-grid
starts and off-grid phases, and taps around the candidate pipeline
boundaries. At vAmiga v5 revision `8ee181c8a4ac420f04402c82de20977b312027c5`,
the resolution-dependent scroll mask removes the SHRES BPL32 wrap
disagreements. The complete matrix still differs by 256 of 202,628 aligned
pixels (0.126%): 32 pixels on each of the four lines in bands 40 and 44.
(The first line's 28-pixel disagreement went once the renderer took the
captured wide-FMODE row's word count over the register window of a mid-line
DDFSTRT rewrite.) Those two bands select SHRES BPL64,
DDFSTRT `$42`, and legacy taps 0/16 (both wrap to native tap 0). vAmiga puts
their markers one 64-sample gulp to the right. The other 46 band interiors
agree. That is the lo-res wrapped boundary (arrival 16 + 64 samples, one
gulp of 64, wrapped boundary 16) applied with the scaled 8-cck pipeline;
it stays unapplied because no hi-res case with an arrival past the gulp
has a reference, and the same rule would move a hi-res wide-fetch
DDFSTRT `$3C` screen a full gulp right at tap 0. The 8-cck pipeline remains a hypothesis for these off-grid SHRES
cases; the golden records the current output and does not establish
hardware correctness. Physical AGA verification remains open.

The phase is the fetch run's, not the register's. On ECS Agnus and AGA
Alice a DDFSTRT below the hardwired start (`$18`) only latches BPHSTART;
the run starts when SHW rises at `$18`, on every line, so DDFSTRT
`$10`..`$16` takes the `$18` run's phase (24 cck past the 32-cck grid on
the 64-bit fetch, boundary past the tap range: nothing folds). OCS keeps
the raw comparator anchor, since its surviving SHW latch arms the run at
the match itself. Pinned by `ddfprobe-agafold3`, vAmiga-verified band by
band: the Skeleton Krew CD32 constellation (issue #836: lo-res BPL64,
DDFSTRT `$10`, taps swept across 0..63 while the camera scrolls) folded
taps >= 48 from the register's phase-16 boundary, jumping the playfield
one gulp left with black past the fetched data on the right.

A captured FMODE=0 run at colour clock zero carries an explicit DDF-window
validity flag in the renderer's per-line control state. Its origin stays at
zero and the synthesized stop records the captured span, while word counts,
fetch plans and content bounds recognize the captured window. Register-only
unprogrammed fallback stays distinct. `ddfprobe-zero` exercises an OCS
surviving-SHW run at `$00`, with standard and `$08` control bands.
Its middle band rewrites DDFSTRT to `$10` behind the beam after the run
starts, then restores `$00` for the next line. That register view must not
replace the captured origin. The corrected complete probe agrees with the
vAmiga v5 OCS reference at every pixel after two-line alignment and a
bijective palette mapping.

A run can start with zero bitplanes selected. The capture keeps leading
empty word intervals in the first run that supplies data. A run at `$20`
whose first two-plane fetches are at `$2B` and `$2F` puts those words in the
second group. Denise's display and lores collision gates use the actual
BPL1DAT transfer at `$2F`. If the first run ends without any transfers, a
later run supplies its own origin and word positions. The sequencer counts
word intervals at the resolution in effect as it walks the line, so a
later resolution change cannot overwrite words captured earlier.

The capture also keeps the highest display plane count seen during the
row's fetches. When a Copper write lowers BPLCON0's plane count, Agnus can
still deliver a word from the old fetch sequence. Resizing the row for a
shorter run must preserve the earlier words from every plane. Denise uses
the plane count at the shifter reload to select which of those words to
display. On OCS/ECS, a reduction to a smaller nonzero count at unchanged
resolution takes effect on the next 16-sample boundary, using the same
reload grid as manual BPLxDAT writes. A lores five-to-one change recorded
at $7E thus leaves the first eight words of a $38 fetch intact and hides
planes 2-5 for the entire ninth word.

When ECS starts DMA on an odd colour clock, the first fetch unit can
already be past counter zero. Transfers from that partial unit occupy the
first word interval. Counting from the next counter-zero slot would
assign the same index to the first two words and let the second overwrite
the first before Denise has finished shifting it. The
`a500-display-boundaries` probe observes this through CLXDAT bit 0.

BPLCON1-delayed samples at the left edge of a scanline do not reuse the
previous line's final bitplane word. Before the current line's shifter has a
sample for a delayed tap, replay marks playfield output active but returns
colour index 0. Same-line samples fetched before DIW opened do scroll into
view, on every line alike: the delay taps pixels the shifter loaded from the
line's own pre-window fetch, so the first line of a bitplane-DMA block --
whether gated by a Copper DMACON BPLEN write or by DIWSTRT's vertical
comparator -- renders its scrolled-in left edge exactly like the interior
lines (`ddfprobe-blockscroll`, vAmiga-verified; the Super Skidmarks CD32
menu corner-notch regression class). The scroll-in still never comes from a
previous scanline's tail. AGA's extended BPLCON1 delays can exceed one
16-bit shifter word; the extra leading gap also stays background until
current-line samples reach Lisa. A BPLCON1 write whose normal register
position is already at or beyond DIW's right edge is not pulled left into
the current line's bitplane-scroll domain; it updates following lines
without retapping the visible HAM tail of the current line.

The playfield pixel loop runs in control-run chunks: recorded control,
scroll, and palette events take effect at output-pixel boundaries, so
between two event positions everything derived from `ControlState` (the
BPLCON0 mode decode, display-window edges, fetch-origin quantization,
per-plane scroll delays) is constant and is computed once per run rather
than per pixel. The per-pixel decisions inside a run are unchanged -- the
chunking is a host-CPU optimization, not a model change.
History-independent colour modes also cache their complete 256-entry
Denise/Lisa index tables in up to eight frame-local entries, one per
colour control: the AGA colour-path selection and
the complete BPLCON0, BPLCON2, BPLCON3 and BPLCON4 registers. A Copper colour
gradient rewrites an entry or two on every row, so a table follows the palette
in place: it records which one or two palette entries each index reads and
resolves again only the indices whose entries changed. Scroll, fetch,
DMA, display-window and collision changes reuse that table: they affect
which sample is drawn or how its output is composed, rather than the
colour, colour latch and playfield mask resolved for a given sample index.
HAM -- HAM6 and Lisa's HAM8 alike -- remains on the sequential path because
every output depends on the preceding colour. An indexed lookup still
seeds the held colour for a later switch into HAM. Prepared planar rows
similarly share a single byte lookup when the odd and even BPLCON1 taps
have the same delay; the exhaustive prepared-pixel/word-sampler comparison
covers both that common path and separate dual-playfield taps.

The horizontal display-window flip-flop keeps the 9-bit Denise counter
model. Lines without a mid-line DIW write solve its exact comparator
transition ticks directly; a changed line replays all 454 ticks. A randomized
equivalence test compares both paths across counter starts, wrap behaviour,
window bounds and carried flip-flop state. Vertical sync sets the
flip-flop, and the lines above the framebuffer run it through the frame's
own register history: each DIWSTRT/DIWSTOP/DIWHIGH write there is replayed
at its beam position, from the register state the frame started with. A
stop that matches on those lines before the Copper moves both edges out of
the counter's reach leaves the window closed for the frame; replaying the
lines on the values they end with would carry the vertical-sync set state
into the display instead (`timing-test/sprprobe-diwvblank.asm`,
vAmiga-verified on OCS, ECS and A500+).

The flip-flop's carried state also decides where the playfield painter
starts. A row that enters the framebuffer with the flip-flop open --
carried from the previous line, typically held by a DIWSTOP beyond the
counter's $1C7 wrap that never matches -- is not gated on the left by the
DIWSTRT position at all: setting an already-set flip-flop is a no-op on
hardware, and data fetched left of the DIWSTRT position is visible at its
fetch-derived beam position (vAmigaTS Agnus/DIW/OLDDIW diw10 A500 photos
prove the carried flip-flop; `timing-test/ddfprobe-diw1.asm` is the golden
render probe). Chambers of Shaolin's Grandslam intro relies on this:
DIWSTRT H $C0 with DIWSTOP H $1D8 (unreachable) leaves the flip-flop
permanently open, and the logo fetched from the standard DDF $38 window
shows in full left of the $C0 anchor. The rule follows the carried-in
state, not the comparator alone: a row that enters open, closes at a
reachable HSTOP left of HSTART, and reopens at the anchor still reveals
the carried-in run's data, with only the closed gap masked as border.
Rows that enter the framebuffer closed keep the DIWSTRT anchor as the
paint start, so ordinary windows clip exactly as before. Sprites follow
the same flip-flop: on a row that entered open, a sprite left of the
DIWSTRT position shows, and only the flip-flop's closed intervals hide it
(`timing-test/sprprobe-diwcarry.asm`, vAmiga-verified; Noodle Box's
sprite text at H $85 under DIWSTRT $2CC1 / DIWSTOP $2CD1, issue #1037).
Sprites answer to the same two-part gate as the playfield:
the horizontal DIW flip-flop AND the line's first BPL1DAT load, so a sprite
between DIWSTRT and the first fetched word of a late-DDF line stays hidden
and a sprite on a line with no BPL1DAT load is not shown. The vAmigaTS
`Denise/Sprites/clip/diwclip1..8` photos show it on all three Denise
generations (A500 with OCS Denise, A500+, A1200): the sprite bar's left
edge holds at the first data pixel while DIWSTRT sweeps left of it, and
the knee moves with DDFSTRT. The renderer's sprite clip uses the same
per-line gate column and flip-flop runs as the border repaint above.
Collisions do not follow the flip-flop yet. The bus-side live collision
detector still opens the gate of a DMA line at DIWSTRT and clips sprites
to the register-derived DIWSTRT..DIWSTOP range, and the renderer's own
collision accumulation keeps that range clip so that CLXDAT reads the same
whichever path presented the frame: a sprite shown left of DIWSTRT under a
carried-open window does not collide -- remaining gaps. Horizontal DIW
clipping applies to sprites unless AGA border sprites are enabled by
BPLCON3.BRDSPRT; if BPLCON3.BRDRBLNK is asserted, the border-sprite bypass
is suppressed along with the blanked border.

Lisa's fine DIWHIGH bits place an edge between low-resolution counter
positions. The flip-flop still switches on the low-resolution match; the
recorded open run is moved by the fine offset, and the shifter-origin
anchor the playfield painter hangs the fetched data from stays on the
low-resolution position, so the picture does not follow the edge. The
70 ns step (H1) is one framebuffer column: on a row that has one, a
native pixel can straddle the edge, and the painter asks the window for
each column of the pixel instead of once per run (the fast interior is
off on such rows). The 35 ns step (H0) is half a column. Where the frame
is rendered at 35 ns per column (a programmable-scan super-hires frame)
the open run covers the whole column and the closed half is restored to
border after compositing; on the 70 ns canvas the step is below the
output pitch and is dropped. Sprites are gated per 35 ns sample against
the same closed halves, so a sprite straddling the edge shows only its
open sample. That covers rows the border repaint skips, outside the
vertical window, where a manual BPL1DAT write still opens the sprite
gate.

BPLCON0 has separate timings for the shifter and colour selection. The
resolution bits use the generic register timing. Plane-count reductions
follow the reload rule above. The HAM select bypasses the shifter and
picks how the already-serialized index becomes a colour, in the same
colour-selection phase a COLORxx write feeds. Replay therefore samples the
HAM bit `DENISE_HAM_SELECT_PIPELINE_FB` framebuffer pixels left of the generic
register position, so a HAM change and a COLORxx write carried by the same
chip-bus slot land on the same pixel (see `docs/internals/timing.md`; vAmiga
records the same relation in `Denise::setBPLCON0`). A game that paints a HAM
picture and an ordinary indexed panel on the same scanlines -- Hollywood
Poker Pro clears HAM at `WAIT hp=$A2` for its scoreboard -- otherwise decodes
the first columns of the panel as HAM modify commands. As with the
bitplane-scroll domain, a segment whose position has saturated past the
display window keeps the register-domain position. `hamprobe-select` in
timing-test/ pins the landing column against vAmiga.

AGA Lisa has one known split control path in this replay: BPLCON4's
high-byte BPLAM bitplane XOR follows the normal control timeline, but the
low-byte ESPRM/OSPRM sprite palette-base fields are visible to sprite
colour lookup at Lisa's earlier sprite palette-control x position. Ordinary
COLORxx palette writes stay on the Denise palette-output timeline; sharing
the sprite path shifts Copper palette gradients horizontally and
turns smooth per-line colour ramps into bands. The render event journal
therefore creates a sprite-only BPLCON4 segment
when those two x positions differ, then applies the full BPLCON4 value on
the normal control segment.

Manual and held-sprite replay has a smaller split of its own. SPRxDATA and
SPRxDATB writes update Denise's data latches in the normal register-output
domain, but the sprite serializer copies those latches only when the
horizontal comparator fires. A DATA/DATB write after that compare is for a
later compare or scanline, not the word already shifting. SPRxPOS writes
re-arm the sprite horizontal comparator: if the write occurs before the
newly programmed HSTART, the sprite can still begin at that HSTART. The
replay clips those position intervals in the sprite-comparator domain
(seven colour clocks ahead of the normal register-output position) so
adjacent manual sprite words can abut at their HSTARTs and staggered
even/odd attached-pair position writes do not create artificial half-pair
strips. Once a manual
sprite word has started shifting, later same-line POS/CTL writes can arm a
future compare but do not truncate that active word. A POS write that lands
exactly on the HSTART compare boundary is on the already-started side of
that rule.

For an attached pair the renderer expands both channels into one row of
35 ns samples. Each sample holds the even channel in bits 0-1 and the odd
channel in bits 2-3. Overlapping segments keep the first nonzero value in
each channel independently, in capture and replay order. This avoids
searching the segment lists for every half pixel. The collision logic
still sees the two channels before display gating, priority and palette
selection.

When sprite DMA was observed for the frame, captured DMA lines are the
authoritative data source for DMA-fetched spans. Manual replay is seeded by
beam-timed SPRx register writes, not by frame-start SPRxDATA latches alone:
the data latch can persist across frames without proving that the sprite
vertical comparators are active in the current field. A same-line SPRxPOS
write after the sprite DMA slot can re-arm the horizontal comparator and
reuse the line data DMA already loaded, so the renderer seeds those POS-only
reuse spans from the captured DMA line. Sprites whose data was established
by DMA before SPREN was cleared are carried separately as held sprites and
can still be repositioned by later SPRxPOS/CTL writes. Merely enabling
sprite DMA and crossing an empty sprite pair slot is not enough to make
captured DMA authoritative; the frame must contain actual fetched or held
sprite data.

Sprite DMA starts at the top of the field above the active display window
(PAL line $19, NTSC $14). The pre-display scanlines are reconstructed by replay
in `bus/frame_capture.rs`. This replay is paced cycle by cycle with the raster
beam -- executing sprite slots as the beam advances and applying intermediate
`DMACON`, `SPRxPT`, and `SPRxPOS`/`SPRxCTL` writes -- because the DMA reads
chip RAM that the CPU may still be changing. Replaying all the pre-display
cycles at display start instead let descriptors modified by the vertical-blank
interrupt corrupt earlier sprite control fetches (the *Spooky Town*
regression).

A DMA fetch arms the channel as it lands, but the serializer still only
copies the latches when the horizontal comparator fires, so a SPRxCTL write
between the fetch slot and HSTART cancels the fetched line outright: it is
displayed neither at its own HSTART nor at a position a later same-line
SPRxPOS write moves it to, because POS never re-arms. Captured lines whose
channel is disarmed before their comparator fires are dropped before
rendering and collision accumulation; a CTL write past HSTART leaves the
line alone, since it cannot recall pixels already shifted out. This is how a
Copper-multiplexed sprite panel retires its channels on the line below the
panel while sprite DMA is still fetching against a descriptor whose vertical
stop never matches -- Hybris's SCORE/LIVES/HIGH panel does exactly that, and
without the disarm the still-fetching channels paint a stray 16-pixel dash
under the digits (issue #278). `sprprobe-disarm` in timing-test/ pins both
directions against vAmiga.

Two manual-replay guards exist only to reconcile DMA writes the beam replay
cannot see (Agnus drives POS/CTL/DATA through the same Denise registers
without recording beam events): an early same-line SPRxPOS write hands the
line to the DMA capture, and a pre-visible SPRxDATA/DATB write seeds the
latch for later retiming instead of arming direct output. Both apply only
when sprite DMA was observed in the frame. With sprite DMA idle Denise's own
rules hold unmodified: SPRxDATA arms at any beam position (including
vertical blank), SPRxCTL disarms, SPRxPOS never disarms, and an armed sprite
serializes at HSTART on every line because Denise has no vertical
comparator. A vblank arm sequence with VSTART equal to VSTOP therefore
displays full-height columns, which is how Gen-X draws the vertical
edge-masking line sprites of its shutter transitions.

Because DMA fetches land in the same SPRxPOS/CTL/DATA/DATB registers a
CPU/Copper write hits, Denise keeps two views of them: the CPU/Copper write
shadow (`sprpos`/`sprctl`/`sprdata`/`sprdatb`/`spr_armed`), which the
manual replay above and the live collision path are calibrated against, and
the hardware-true view (`spr_hw_*`), which additionally receives every
sprite DMA fetch -- a DATA fetch arms it, the vstop control fetch
(including the 0/0 list terminator) disarms it. The DMA-idle latched
redisplay seeds from the hardware-true view: software relies on the
terminator's CTL to silence a channel for good, so a later bare
SPRxDATA arm must redisplay the DMA-written words, not the last manual
pattern (Hamazing's scene switch writes SPRxDATA=$0000 after a DMA sprite
scene and expects invisible sprites; the stale write-shadow pattern would
paint full-height bars). The live collision path takes its sources from the
same hardware-true view in every frame without sprite DMA, so a sprite the
latch redisplays also collides. In such a frame neither path applies the
control words' VSTART/VSTOP to an armed sprite, in the frame it was armed in
or in any later one: those bits only steer Agnus's sprite DMA, and a sprite
armed with VSTART equal to VSTOP is displayed, and collides, on every line.
While sprite DMA fetches, the CPU/Copper write shadow is not the whole
register history, and a latch seeded from it is kept to its vertical
window. Before the display starts, beam-paced replay writes the Denise
latches as each sprite DMA slot passes. From the display start onward,
live capture writes those same latches at their fetch slots. The
`sprprobe-latch` golden covers the sequence.

The mapping from beam coordinates to framebuffer x is anchored by
constants that encode the hardware's fetch-to-display pipeline delays --
register writes, palette writes, and bitplane data each land at their own
documented offset, and the bitplane fetch reference differs between lo-res
and hi-res. The display-window comparator maps a DIWSTRT hstart H to
framebuffer x = 2H - 196 (hardware-verified against the sblit0 A500 photo).
A standard lo-res `$81`/`$38` picture is flush with that edge; a standard
hi-res `$81`/`$3C` picture starts its 640 fetched pixels one lo-res pixel
inside the window (matching vAmiga), with no wider leading border.

Wide-FMODE DMA fetches normally start at the revision-masked DDFSTRT
match and complete whole units. When a latched BPHSTART restarts DMA
at the hard window, the captured row supplies the `$18` origin for
both shifter placement and the BPLCON1 scroll phase, even if the
programmed start predicts the same word count. The displayed shifter
origin is quantized by the FMODE fetch gulp. That absolute gulp grid
remains linear below the standard fetch slots, even below the `$18`
hard start. In lo-res BPL64,
DDFSTRT `$18` / DDFSTOP `$B8` therefore puts the whole first 64-pixel gulp
left of a standard `$81` DIW and fills the window with the remaining five
gulps; `ddfprobe-agaorigin` pins the hidden first gulp and the flush right
edge against an equivalent FS-UAE A1200 capture.

Denise's output line starts at the horizontal blanking start counter;
COLORxx writes before that counter are the wrapped tail of the previous
output row, while the palette value they load is still the base colour for
the following row. These anchors were calibrated against real-hardware
captures and other emulators; `COPPERLINE_HCENTER=0` and
`COPPERLINE_OVERSCAN=full` help when re-checking them.

For FMODE=0 lo-res, the one-sample phase bias is applied on both
standard and late fetch origins. If a late DDF row completes exactly at
DIWSTOP, the final visible DIW sample still includes undelayed planes; BPLCON1
delay only retaps the per-plane shifters, it does not make the undelayed planes
drop one sample before the display window closes.

The framebuffer is a 716x285 overscan field (lo-res pixels doubled
horizontally). It captures deep overscan on all sides.
For standard 15 kHz PAL/NTSC fields, row zero is anchored at Copperline's
fixed overscan top rather than the current DIWSTRT vertical value. DIW still
acts as the hardware display-window flip-flop: it decides when the frame's
chip-RAM snapshot and bitplane DMA capture begin, but changing DIWSTRT later
in the field does not recentre the already-visible top border. Programmable
VARBEAMEN scans instead use their programmed visible window as the render
origin. Under VARBEAMEN, Denise's horizontal counter restarts at 0 with the
programmable line rather than free-running at the standard 15 kHz phase, so
the DIW and sprite comparators sit later on the canvas by that origin
difference (Linux/m68k amifb and the KS3.1 DblPAL screen both program their
windows against the zero origin). A programmable frame is presented like a
multisync monitor adjusted to the mode, on both axes. When the mode
programs a sync pulse and a blank that encloses it (the retrace interval
with its porches), the glass shows the unblanked span: HBSTOP to the next
HBSTRT across the line, where the retrace on any line of the frame runs
under the horizontal blank (BPLCON3.EXTBLKEN), and VBSTOP to VBSTRT down
the frame (VARVBEN), which is already the captured field. EXTBLKEN set at
the wrap is not required: a Copper list that selects an AGA palette bank
rewrites the whole of BPLCON3, and the AmigaVision launcher does so on every
menu text line with EXTBLKEN clear, while graphics.library set it at the top
of the frame. The mode's active line is still the span it blanked around, so
each frame's glass follows the last retrace blank its own lines took,
sampled as the beam reaches each line's HSSTRT (a blank programmed away
from the sync, a slit in the picture, never replaces it), and only a frame
with no such line falls back. That span is the mode's own statement of its
active video, and what a monitor's size controls (or an LCD's auto-adjust)
fill the screen with; the sync-to-sync span would also put the blanked
porches on the glass, and a 31 kHz mode's horizontal blank is a far larger
share of its line than its vertical blank is of its frame, so the picture
would come out narrow (a DblNTSC 640x400 screen filled 80 of 120 colour
clocks across but 400 of 471 lines down). When the mode programs a sync
pulse but no blank around it, the glass shows the line from the HSYNC
trailing edge to the next pulse (VARHSYEN) and the frame from the VSYNC
trailing edge to the next pulse (VARVSYEN), so the picture sits where the
mode's own porches place it, with blanked border rows above and below the
programmed vertical window. Without a programmed horizontal sync the whole
line maps onto the glass time-linearly (each colour clock covers
227/line_cck of a standard clock's width); without a programmed vertical
sync the captured rows keep covering the full glass height.

Super-hi-res output: AGA Lisa resolves every 35 ns sample through the
full palette pipeline (the complete 8-bit index path, e.g. the 4-plane
FMODE=3 Linux amifb console). ECS Denise (8373) cannot look a colour up
at that dot rate and pairs pixels instead
(`ecs_denise_shres_pair_outputs`): on each aligned group of four
super-hi-res pixels (one lo-res pixel) it pairs across the group, pixel
0 with 2 and 1 with 3, into a 4-bit register index
`(pixel[base + 2] & 3) * 4 + (pixel[base] & 3)` with `base = p & 1`, so
two bitplanes reach COLOR00..COLOR15. Of that register the first 35 ns
sub-pixel of each 70 ns column shows the high bit pair of every RGB
nibble and the second the low pair, each replicated over the nibble
($0/$5/$A/$F); the classic canvas blends the two in signal space (before
any gamma), which is what makes the perceived brightness follow the sum
of the bit pairs. The group grid is the fetched data's own lo-res pixel
grid: the fetch origin sits on a gulp boundary whatever DDFSTRT is, and
ECS BPLCON1 scrolls super-hi-res in whole lo-res pixels (4 samples), so
a group never straddles the edge of the fetched data; a manually
written BPLxDAT word pairs on its own word grid. The priority and
collision sample keeps the bitplane bits, not the paired index. Dual
playfield keeps the per-pixel lookup (the measured rule covers one
playfield), as does an OCS Denise behind an ECS Agnus. The rule and its
evidence are vAmigaTS `Denise/Modes/shres` (A500+ photographs of
shindex, shspot, shramp; golden probe `timing-test/shresprobe-pair`).
The order of the two nibble halves is not observable on the photographs;
the high pair goes first as in vAmiga and Amiberry. A programmable scan that drives SHRES
renders a double-width canvas at the 35 ns pixel pitch
(`canvas_scale_for`): each of the two per-column samples is emitted as
its own framebuffer pixel, and the presentation, screenshots, and the
browser canvas carry the doubled width through (the desktop window shows
it 1:1 on a 2x HiDPI texture). Every logical coordinate in the replay --
comparators, fetch origins, sprite positions, the collision buffers --
stays in the classic hi-res-pitch domain; only the framebuffer writes
fan out. The sprite serializer keeps its own 35 ns sample coordinate:
BPLCON3 SPRES=11 emits one sample per doubled-canvas pixel, SPRES=10 emits
two, and the lo-res encodings emit four. Standard 15 kHz scans keep the
classic single-width canvas byte-identical; their SHRES playfield and
sprite subpixel pairs are blended into each 70 ns pixel. The renderer keeps
the two playfield colours and priority masks separate until sprite
composition. Sprite-to-sprite collisions keep a 70 ns column pitch: two
35 ns sprite samples that share a column meet. Attached and unattached lines
are both expanded into a row of samples one sprite bit at a time
(`SpriteLineSampler::painted_spans`) rather than looked up per column.

Lisa positions and scrolls below the hi-res pitch in every display mode.
SPRxCTL bit 4 moves a sprite by 70 ns and bit 3 by 35 ns whatever the
resolution of the playfield or of the sprite (SPRES changes the width of a
sprite pixel, not where the serializer starts); the 35 ns step is half a
framebuffer pixel on the standard canvas, where it blends, and a whole pixel
on the 35 ns canvas. ECS Denise has no bit 3, and the model applies its
bit 4 in super-hi-res only. BPLCON1's H1/H0 bits (9-8 for playfield 1, 13-12
for playfield 2) delay a lo-res playfield by 35 ns each, and H0 a hi-res one:
a run with such a remainder is resolved as two 35 ns samples per framebuffer
pixel, each playfield tapped at its own delay, through the same path a
super-hi-res pair takes (HAM takes both plane groups' sub-pixel delay from
playfield 1). A playfield written through BPLxDAT without bitplane DMA keeps
whole-pixel scroll. The live collision path follows: on Lisa a sprite meets
a playfield only where both are present in the same 35 ns sample, with the
scroll decoded from all eight bits of each BPLCON1 field. Two things follow
the sprite's 35 ns offset. A repositioned sprite's segments (several SPRxPOS
writes on one line) clip at the offset too, so they join without a half
pixel between them. And a mid-line BPLCON4 write reaches the sprite colour
lookup one 35 ns sample into the framebuffer column it is placed at: the
left half of that column keeps the old bank. SANITY's Roots 2.0 shows both:
its Copper-coloured sprite screen sets the 35 ns bit on all eight sprites so
their pixel edges meet the bank switches it makes every 96 pixels, and with
the switch on a whole column each one left a dark half-pixel line (test
`aga_sprite_colour_bank_switches_one_35ns_sample_into_its_column`). WinUAE applies the
same position and scroll bits; neither vAmiga 5 nor a hardware capture was
available to check the sub-pixel collision pitch, which follows the AGA
documentation. Tests: `aga_lores_playfield_scrolls_in_quarter_pixel_steps`,
`aga_hires_playfield_scrolls_in_half_pixel_steps`,
`aga_sprite_meets_a_quarter_pixel_scrolled_playfield_at_35ns_positions`;
golden probe `agafine-scroll`.

Three vertical edge cases the replay honours:

- A display window can open above the captured canvas. OCS/ECS runs the
  live DMA slots on unblanked rows above the canvas. A mid-line BPLCON0
  write can start fetching partway through a group, so the planes can
  advance by different amounts. The renderer keeps the resulting pointers
  at the canvas top for rows without captured DMA words. Rows below the
  canvas are outside this capture path.
  When live pre-display slots are unavailable, the capture and renderer
  replay BPLCON0, DMACON, DDFSTRT, DDFSTOP and BPLxPT in beam order using
  `agnus::bitplane_dma_line_progress`. A DDF rewrite takes effect on its
  own line if the DDFSTRT comparator has yet to fire. A pointer reload
  takes effect between the plane's fetch slots and each plane's modulo
  is applied with the line's last fetch. Live capture, replay, and pointer
  write arbitration all inhibit bitplane fetches during vertical blank,
  allowing pointer writes to land there without a DMA counter update.
  For example, the CDTV boot screen opens DIW at line 5 and enables six
  planes at line 24, so the first PAL fetch is on line 25. Tests:
  `clipped_row_advances_each_plane_from_its_first_enabled_fetch_slot`,
  `clipped_rows_advance_bitplane_dma_only_after_vblank_pointer_reload`,
  `clipped_rows_render_fallback_starts_after_vblank_pointer_reload`,
  `clipped_rows_skip_pal_vertical_blank_with_or_without_a_video_slot_card`,
  `bitplane_pointer_write_lands_during_programmable_bottom_blank`,
  `clipped_rows_drop_a_pointer_write_only_when_its_plane_fetches`,
  `clipped_rows_land_pointer_write_before_plane_slot_ahead_of_the_row`,
  `clipped_rows_land_pointer_write_between_fetch_slots_mid_row`,
  `clipped_rows_fetch_with_the_ddf_window_active_on_their_line`.
- DIWSTRT=0 is not a sentinel. If DIWSTOP is non-zero, the replay opens the
  display window at beam zero and clips the overscan rows/pixels that fall
  before the captured framebuffer; only DIWSTRT=DIWSTOP=0 falls back to the
  reset/default visible window.
- Canvas rows whose beam line lies at or past the frame wrap (the fixed
  285-row field is taller than a standard PAL scan) are forced to black:
  the beam never produces those lines, and a deep-overscan window would
  otherwise let the replay keep walking bitplane memory past the image.

## Threaded frame handoff (`RenderInput`, `video/window.rs`)

At frame end, `Bus::begin_new_beam_frame` freezes the just-finished frame:
the render-event journal, Denise's state at the wrap (the next frame's
starting palette), chip-RAM snapshot, captured bitplane/sprite DMA rows,
display geometry, frame line count, framebuffer start line, and Agnus programmable blanking latches become the source for
`RenderInput::from_bus`. The large immutable chip-RAM and captured-bitplane
bundles use shared ownership between the bus and `RenderInput`; queueing a
worker job therefore does not copy the full RAM image or deep-clone every
plane row. A completed job releases those references before the next frame
wrap so the RAM allocation normally returns to the capture side. Released
bitplane rows are kept in a bounded capture-side pool, preserving the eight
plane-vector allocations across frames while clearing their contents before
reuse. `render_from_input` consumes only this frozen bundle, so the main
thread can start emulating frame N+1 while the worker renders frame N.

Each render thread also retains a `RenderScratch` arena across calls. The
per-row base palettes and control state, their nested segment vectors, the
playfield/collision canvases, horizontal-window rows, DMA-output origins and
manual-HAM selector buffer are cleared and resized in place. The sprite
lines, attached-pair beam lists and full-frame sprite collision mask live
there too. This preserves their allocations across
changing frames and avoids rebuilding several large temporary buffers at
field rate; thread-local ownership keeps the synchronous browser/native paths
and the desktop worker independent without locking.

`window.rs` starts a persistent `copperline-render` worker by default.
`COPPERLINE_THREADED_RENDER=0` (also `false`, `off`, or `no`) disables the
worker and uses the synchronous wrapper path. The default worker owns a
scratch framebuffer and the deinterlacer history, calls
`bitplane::render_from_input`, applies the same presentation post-processing
as the synchronous path, and returns a presentation framebuffer tagged with
the render generation and emulated frame number. Resets, power changes, and
save-state loads bump the generation so stale worker results are ignored
instead of being shown after the machine timeline changes.

The worker never mutates emulator-visible hardware state. `CLXDAT`
collisions are CPU-visible Denise state, so the bus completes unread live
collision replay to the end of the frame before rolling the frame buffers.
The synchronous fallback still ORs the render result's collision bits into
Denise after painting, but the threaded path treats those bits as diagnostic
render output and records only the returned render timing on the main
thread.

The render worker returns a chipset picture to the main thread. A second
worker, `copperline-present`, owns the GPU surface, textures and shader
passes. For an unobstructed chipset picture it either samples the picture
directly with the scaler or composes the display rows for CRT, bezel, tint
and the recording badge. Each job carries the geometry of its own frame.
The main thread can still compose a frame with an open panel, OSD or
performance overlay. The worker uploads the textures, paints egui and
presents. This keeps an ordinary surface vsync wait off the
emulation loop every frame. Up to two frames are in flight
(`PRESENT_FRAMES_IN_FLIGHT`); a third redraw waits for the next pass.
Everything the passes need (scaler draws, CRT uniforms, the RTG rect) is
resolved on the main thread into the `PresentJob`. The worker issues
winit's pre-present hint after the draw and before the present, as the
main thread does, except on macOS, where every winit window method waits
on the main thread and the hint is a no-op anyway.

RTG board writes and resets invalidate the desktop scanout. The window
keeps the last native pixels across quiet fields, including fields that a
recording must count. Changed frames travel to the present worker in
shared immutable storage. A chrome redraw can reuse the uploaded board
texture. The 716-column image used by captures is sampled on demand.
If a board cannot supply pixels during a mode change, captures retain the
last complete RTG picture until another frame is presented.
The scanout cache belongs to the host and is invalidated on restore.

The GPU side comes home for the operations that need the main thread:
surface and texture resizes, present-mode and shader changes, and any
frame carrying the inspector's egui paint or an output screenshot,
which still present synchronously (`Render::gpu_mut` reclaims it,
waiting out a frame in flight). The worker shares the window with the
main thread but never owns the last reference to it. On macOS a winit
window dropped off the main thread dispatches its drop to the main thread
and waits, and the main thread is the one joining the worker at shutdown,
so the worker's clone releasing the window inside that join would
deadlock the exit; the main-thread side therefore keeps a reference past
the join. `COPPERLINE_THREADED_PRESENT=0` presents every frame from the
main thread.

When nothing has to be composed over the picture on the CPU -- no menu,
panel, OSD, badge or guest overlay, no tint, and no CRT, bezel or RTG pass
that samples the composed texture -- the display draw of the scaler pass
samples the presentation buffer itself (`ScalerDraw::picture`,
`PresentScaler::upload_picture`) instead of a CPU copy of it into the
texture. The buffer goes up at the canvas's own size, and the shader
reproduces `copy_window_present_frame` per texel of the texture it stands
in for: the same row selection and the same 8.8 two-column glass blend in
the same integer arithmetic (`picture_texel` in `scaler.rs`, from the
`PictureMap` `present::picture_map` builds from the copy's inputs), then
the same clamp-to-edge bilinear filter in linear light that the sampler
applies to the composed texture. Point sampling is bit-identical to the
CPU path; the sharp filter differs by the sampler's weight precision,
within two LSBs (`picture_draws_match_the_composed_texture`). The chrome
band below the picture still comes from the CPU texture, and every case
above falls back to composing the whole frame on the CPU.

Normal display can be one frame behind emulation; exact capture paths
call `finish_render_for_current_frame` so scheduled screenshots, frame dumps,
recordings, debugger step, and run-to-PC output use the requested
emulated frame.

Run-ahead (`[emulation] run_ahead_frames`) sits above this pipeline. A burst
first retires one committed anchor field, snapshots the machine, and then
retires `n` speculative fields with per-frame pacing suppressed. Every step
of a burst is a whole field (`Emulator::step_runahead_frame` runs to the
next field boundary, as netplay's frames do), not the desktop quantum
`step_frame` retires: that is a CPU budget of about 1/60 s, shorter than a
PAL or NTSC field, so a burst of quanta would not commit one field per
refresh, would look less far ahead than configured, and could end on a
field already presented with a picture computed from older input. Each
refresh therefore presents a new future field exactly `n` fields ahead of
the committed machine. The guest can hold the beam back with VHPOSW/VPOSW
writes, so a step gives up after two of the longest standard fields of
emulated time (`RUNAHEAD_FRAME_LIMIT_CCK`, about 40 ms) and the burst stops
there instead of spinning on the window thread. The anchor snapshot is the
rollback form netplay uses (`write_rollback_state`), which keeps the render
capture of the field in progress across the restore; the save-state form
would block that field. Every speculative field is silent: `AudioMux` drops
all master/source/channel fanout, and Paula withholds completed serial words
from both its sink and observer. The final future field is synchronously
rendered while its bus is still live; only then is the anchor restored.
Rendering after restore would present the past, and merely submitting a
worker job before restore would race the fallback renderer. A burst that
ends on the field already presented (a field held open past the limit) or
with no completed field since a reset keeps the display's image, and the
generic renderer still stays out of it. One `pace_runahead_burst` call at
the end uses the anchor's emulated time, so snapshot, speculation,
rendering, and restore all share one display-period budget. Speculative
fields contribute host busy time but not the committed-frame counter.

The eligibility gate is deliberately conservative. It excludes any device or
observer with host state that `M68kMachine::write_state` cannot rewind; the
user guide lists the current set. A snapshot or restore failure disables
run-ahead for the session instead of silently advancing by extra frames. If
stepping or rendering interrupts a burst after speculation has started, the
anchor restore is still attempted before run-ahead is disabled: output from
those abandoned future frames was suppressed and they cannot become the
committed timeline.

Progressive frames have two exact reuse checks. First, two consecutive
renders with identical lightweight inputs arm a pre-render key containing
every captured bitplane row, sprite line/latch, register/event stream,
geometry and blanking input. If replay fetched words from the chip-RAM
snapshot, the key also retains each timed address/value dependency and
replays those reads against the next snapshot; unrelated guest RAM therefore
does not defeat reuse. A match skips replay and keeps the prior collision and
presentation result. The two-frame arming step avoids deep-copying captured
plane data on changing displays. Interlace, phosphor history, and
time-dependent render diagnostics do not take this shortcut.

The browser wrapper exposes a wrapping presentation revision counter.
It advances only after a non-reused frame has completed post-processing and
been copied into the page-facing presentation buffer. JavaScript remembers
the last uploaded revision, so an exact pre-render reuse also suppresses the
typed-array construction, texture upload and monitor draw. Display-only
changes such as a resize, tint, monitor mode or WebGL context restoration can
force a draw of the held texture without pretending the emulated picture
changed.

The WebAssembly frontend shares presentation mathematics with the desktop
client via `present_common`: autocrop hysteresis (`AutocropLatch`), per-axis
integer fitting (`per_axis_fit`), and coordinate mappings translating renderer
content boundaries to presentation buffer pixels (`FieldPlacement::content_rect`
and `region_present_content_rect`). Under integer scaling, 60 Hz NTSC modes
present native scanlines without vertical resampling to PAL row counts. WebGL
monitor passes draw the cropped sub-rectangle via the `u_src` uniform (matching
`crt.wgsl`'s `src_rect`), while 2D canvas fallback scales to the device
viewport.

For a progressive frame without phosphor persistence, presentation writes
directly into the frontend-owned buffer instead of first filling the
deinterlacer's full woven buffer. The browser's standard-TV path goes one step
further: it maps the captured aperture's destination rows straight back to
the source field, combining line doubling, PAL/NTSC vertical presentation
scaling and cropping in one copy. LACE fields and phosphor persistence keep
the history-dependent weave/blend path and then crop its output. The
deinterlacer grows its weave, motion-mask and phosphor buffers lazily, so a
frontend that disables both effects pays neither their frame cost nor their
multi-frame scratch allocation.

After post-processing and deinterlacing, the frontend compares the complete
active presentation buffer and its geometry with the current one. This is a
word-for-word comparison, not a hash. An exact repeat keeps the current
buffer and, when the status LEDs/media state and overlays are also unchanged,
does not request a main-window redraw; that avoids the CPU copy, texture
upload, and GPU present even when harmless differences in the raw event log
made the conservative pre-render key reject the frame. Recording still emits
the duplicate video frame, and status/UI changes still redraw over a held
Amiga picture.

## Video-slot tap (`videoslot.rs`)

A card in the A2000/A3000/A4000 video slot watches Denise's digital output
as it is generated, which the replay architecture above does not provide by
itself. The tap gives such a card (the NewTek Video Toaster is the
motivating case) two views of the picture, both side-effect free and both
painted by the same `render_from_input` the display uses:

- **Completed fields.** At each frame wrap, after `begin_new_beam_frame` has
  promoted the capture, `Bus::notify_video_slot_field_complete` renders the
  finished field once more on the main thread and passes it to
  `VideoSlotDevice::field_complete`. A card that does not need it opts out
  with `wants_completed_fields`, which skips the extra render. A card that
  answers `takes_render_input` is handed the frame's `RenderInput` bundle
  instead (`field_render_input`) and paints the field itself, on a thread
  of its own (the Toaster, below): the bus refills a bundle the card gave
  back (`take_spent_render_inputs`, `RenderInput::refill_from_bus`) rather
  than allocating one per field, and the card lets go of the bundle's
  shared chip-RAM snapshot as soon as it has painted
  (`release_shared_buffers`), so the capture side gets the allocation back
  at the next wrap as it does from the display's renderer.
- **The field in progress.** A card that reacts within the same field gets
  a `LiveField` on every guest read of `$BFE101`. Its `pixels()` call
  renders the beam's own line, and `line(v)` any line above the beam, from
  a `RenderInput` built from the capture side
  (`RenderInput::from_bus_in_progress`, the in-progress halves of the
  `frame_*`/`last_frame_*` pairs: the frame-start chip-RAM snapshot and its
  beam-timed write log, captured bitplane rows and sprite lines, and the
  frame's register events so far) for the beam's own line alone, whose
  captured words reach the beam (one row per render, so software that polls
  the port thousands of times a field stays cheap); `line(v)` renders a line the beam has
  passed the same way. A line render leaves out register writes from later
  lines, so a passed line shows what it showed then, and starts one line
  early (a lead row, then dropped) because the painter folds every write on
  its first row into that row's starting palette: on the lead row, the
  line's own colour writes keep their beam positions. The render is reused
  while the beam stays put; a reset, which restarts the frame count,
  forgets it.
- **Sync.** A card that supplies sync, or a configured stand-alone genlock,
  keeps BPLCON0.ERSY from freezing the beam counters. Agnus's flag is
  recomputed from both wherever either changes under the other: a reset's
  new Agnus, and a state load, which keeps the live session's card but the
  state's genlock setting (and freezes the counters at once when ERSY is set
  and nothing supplies sync).

Both views paint a line wider than the display framebuffer. A video card
samples the whole active line -- the Toaster's 768 pixels start at lo-res
`$5C`, left of the capture's `$62`, and run past the capture's right edge --
so `bitplane::render_wide` paints colour clocks `SLOT_FIRST_CCK` (`$24`)
onwards for `SLOT_LINE_CCK` clocks, stitched from origin-shifted renders of
the same field. The shift is `RenderInput::canvas_origin_cck`, installed as
the thread-local `ACTIVE_CANVAS_ORIGIN_CCK` for the render: every
beam-to-column anchor (`DIW_HSTART_FB0`, `COPPER_WAIT_HPOS_FB0`,
`COLOR_WRITE_HPOS_FB0`, `SPRITE_PALETTE_CONTROL_HPOS_FB0`, the H-counter
framebuffer start tick) is read through a function that adds it, so
comparator-anchored and beam-anchored positions move together and the
picture slides on the canvas. Display renders use 0 and keep the calibrated
constants bit-for-bit. The per-line sprite display enable column is recorded
in display coordinates, clamped at the capture's edge; a clamped 0 stays
"from the canvas start" on a shifted render.

Rows start at the capture's first line. With a card fitted the capture
starts at the first line sprite DMA can run on (`Bus::capture_start_vpos`:
NTSC `$14`, PAL `$19`) instead of the deep-overscan `$1C`, because the
Toaster's line headers are sprites on lines from `$15`.
`FieldPixels::column_for_hpos`, `column_for_lores`, `pixel_at_beam` and
`rgb12_at_beam` map beam positions to the canvas.

The card can also drive the parallel data pins (`parallel_read`), ahead of
the Centronics peripheral and the joystick adapter; pins the guest has made
outputs (DDRB set) stay CIA-driven. A card that supplies genlock sync
(`supplies_sync`, the Toaster) puts Agnus in genlock mode while fitted:
`BPLCON0.ERSY` then leaves the beam counters live instead of freezing them
(`Agnus::set_genlock_sync`; `[chipset] genlock` does the same without a
card). A fitted card blocks run-ahead: a burst would carry the card's
framestores through every snapshot, and the host files on its inputs cannot
be rewound.

Like the parallel peripheral the card is host-attached
(`Bus::attach_video_slot`) and a save-state load keeps the session's own
card object, but what the card holds is machine state and is saved:
`VideoSlotDevice::save_state` gives the bytes the bus writes in the card's
place (`videoslot::state_serde`, one optional byte string in the `BUS `
chunk), and `Bus::adopt_host_resources` hands a loaded state's bytes to the
session's card through `load_state`. A state that carries none (it was
saved without that card, or before cards were saved) puts the card back as
it powers on, so nothing of the session that was left stays in it. Saving
leaves the card as it was. The Toaster saves its framestore banks, header
latches, pictures digitized but not yet encoded, field phase, last Program
frame and the frames' sound not yet handed to Paula (`SavedToaster` in
`toaster/mod.rs`); the host files on its inputs play on from where they
are, and its outputs show the next frame composed.

That state is about 3 MB for a card the switcher drives (the two banks,
1.5 MB, and the last Program frame, 1.4 MB) and up to 6 MB while both banks
hold a digitized picture not yet encoded; a card nothing has written to
saves no banks. Every state write carries it, in-memory snapshots included,
so with a card fitted the rewind and reverse-debugging rings hold that much
less history per snapshot, and each snapshot first waits for the compose
thread to finish the fields it has in hand (two at most).

### The Video Toaster (`toaster/mod.rs`)

`[video_slot] card = "toaster"` fits the one card so far. The NewTek
protocol it decodes is written up at the top of `toaster/mod.rs` and in the
recovered hardware specifications under `docs/toaster/README.md`; the parts
pinned against the real 4.2 switcher are:

- Every line's first sixteen lo-res pixels from comparator position `$5C`
  (the switcher's sprites 0 and 1 at HSTART `$5B`) are the line header: four
  words, one per card input line (`R`, `G`, `B`, `I`, each wired to two
  bits of the AGA low nibbles). `R` bits 15-12 select an extended header
  (`%1000` EH0 ... `%0111` EH7, `%1011` EH6 with the page in bits 11-8) or a
  read request's pixel-in-quad (`%0000 %0010 %1100 %1110`); `%1111` with
  the `G` write bit clear is a line that carries nothing. The switcher's
  normal display uses EH0 lines everywhere, so EH0's control bits (`OBR`,
  the bank select, above all) change within a field: the card takes the
  headers of the field in progress in beam order (`scan_to_beam`, through
  `LiveField::line`) before answering a read, then the completed field
  finishes the lines the scan did not reach.
- A write (`G` bit 15) puts the line's `R|G<<1|B<<2|I<<3` nibbles into
  framestore line `2L + 1` (fields I/III) or `2L` (II/IV), high or low
  nibble, normal or complemented copy, in bank `OBR`. The card's pixel 0 is
  lo-res `$5A`; the switcher's bitmaps start at pixel 12 (quad 3), which
  is what its `TestReadScanLine` self-test compares against.
- A read request labels every quad of the line with the quad to return
  (the `I` line is the label's high nibble, `B` its low nibble; on the wire
  the label is the plain quad number), and the port answers with byte
  `4Q + pixel` of the requested line from bank `!OBR`, for the label ten
  quads (`READ_PIPELINE_PIXELS`) before the beam: fitted so each of the
  `HS.default` table's read positions lands inside its 18-quad label run
  with the CIA access's E-clock slip either way.

The emulated 4.2 switcher passes its read-back self-test and calibration
with this and comes up on its main screen.

#### The video side (`toaster/regs.rs`, `video.rs`, `composite.rs`, `media.rs`)

The extended headers are latched registers (`Regs`), set to the switcher's
own startup values (`VTSetUp`) at power-on. The outputs follow the
switcher's model of the card: one A/B fader. Program = A*(1-k) + B*k with A
the `AM` mux and B the `BM` mux (EH2), Preview = the `PV` mux (EH1; position
7 = a copy of Program). Mux positions 0-3 are the inputs, 4/5 framestore
banks 0/1 played back ("DV1", "DV2"), 6 the encoder (the matte generator
with EH1 `MATTE`, else the Amiga picture), 7 Program/MONO. The fader's k
comes from EH4 `CDS`: the constant `CD` for cuts, fades and the T-bar (the
switcher rewrites CD every field during an AUTO), a luma key on the `LK`
source against EH68's clip, or per-pixel codes in the Amiga's AGA low
nibbles for wipes and alpha keys (`DIB`: b1b0, `DIBGR`: b1b0g1r1 scaled by
CD) and the genlock transparency for `PIXELSW`. The animated wipes
(`LatchAM`/`LatchBM` effects) set EH2's `AMWIPE`/`BMWIPE` with the bus at
7: the bus then takes its source per pixel from the Amiga picture, a
3-bit source number in the low nibbles (b2, r2, r1, the muxes' numbering)
set by each pixel that carries the genlock T bit and held along the line
until the next. The matte colour is EH3's
MA/MB/MP code: the eight BKG colours exactly, others by the generator's
model (luma from (MA+MB)/2, chroma from |MA-MB|, hue 11.25 deg per MP step).

`G` bit 15 on a non-header line is `CERB`, "record this line". In write
mode (EH0 `WERB` set, `ABSE` clear) the line's data is the Amiga's, as
above (EH0 `LUST` clear stores it 16 samples right: the second pass of the
switcher's AA "zipper" write, which scrolls its bitmap 16 hi-res pixels
left, so a framestore or key page loaded from disk lines up with its key); otherwise the card digitizes the `IS` input into bank `OBR`: every
field while live (`ABSE` set), four fields for a grab. Live, bank 0 plays
the input straight through.

Framestore bytes are 4fsc NTSC composite samples on the I and Q axes with a
subcarrier-complemented second copy (`composite.rs`, measured off the
`ColorBars` framestore: blanking 60, black 70, white 200, line-to-line
subcarrier inversion), decoded to RGB by summing and differencing the two
copies. Pictures are 752 x 480 from card pixel 12 and framestore line 1,
the window the switcher's framestore loads use. Inputs are encoded the
same way when digitized, so a grab reads back to the switcher as real
samples.

Inputs come from the host folder (`media.rs`): a worker thread per input
plays the folder's files (stills decoded with the `image` crate, video
through ffmpeg) into an eight-frame channel. Once started, the worker
sends exactly one message per emulated frame, whatever the input holds (a
video frame with its sound, a still again, no signal), and
`InputFeed::advance` waits for it: what an input shows on a given frame is
a count of frames, never of host time, so decoder speed and scheduling do
not reach the card's output or a digitized framestore. A still's hold is
150 frames. Only what is in the folder is read on the host's clock (a
host event, like changing a disk). The next file's ffmpeg is started
while the current one plays, so a change of file does not wait on a
process starting, and a worker that stops answering for five seconds is
given up on (the picture holds, silent). Until the switcher's first extended header (`Toaster::active`) the
workers wait and the card publishes black, silent frames
(`produce_idle_outputs`): the power-on mux settings select inputs nobody
chose, and nothing need be decoded while the machine boots. The card's
render inputs always show every layer (`RenderInput::show_all_layers`):
the debugger's bitplane and sprite toggles hide layers on the host's
display, not in what the card sees. `VideoSlotDevice::settle_outputs`
waits for the compose thread; the control protocol's `toaster.capture`
and `toaster.record` call it first, so a capture or a recording boundary
on a paused machine is that of its emulated instant. The outputs are published per frame into `videoslot::CardOutput`s,
which the window layer shows as monitor windows (`card_monitors.rs`) and
which record themselves (ZMBV AVI, via `recorder.rs`) when asked.

##### The compose thread

Painting the card's view of a field (`render_wide`, about 7 ms on a
2.3 GHz Xeon), reading its headers, decoding framestore banks, keying,
mixing and publishing took 15-30 ms of the emulation thread per frame,
more with a digital effect (another 6 ms a field of composite encoding
for as long as the switcher leaves the digitizer live afterwards), which
is a large part of what made a transition cost more than a cut; the rest
is the switcher's own chip-bus traffic while an effect runs, which the
machine pays as the real one did. `Toaster` is now a handle: the card proper
is a `Card` behind a mutex, shared with a `toaster-compose` thread, and a
finished field reaches it as a job (`Job`: the frame's `RenderInput`, the
beam at the wrap, how many lines the live scan already took, and what the
Flyer did during the field). The thread paints the field, takes its lines
in (`Card::take_field`: the headers, framestore writes and `CERB` lines
from `first_unscanned` on), and on the second field of a frame composes
and publishes the outputs. The emulation thread's part of a field is the
hand-over (`Toaster::submit`, well under a millisecond).

The guest must not be able to tell. The rules that keep the machine
deterministic whatever the host's speed:

- *Order.* Jobs run in order on one thread, so the card's registers and
  framestore go through the same sequence of states as they did when every
  field was taken at once.
- *Joins.* Anything read on the emulation thread -- a parallel-port read
  (`scan_to_beam`, `port_byte`), the control protocol's status, the
  tests' look inside -- goes through `Toaster::card()`, which first waits
  for every job handed over so far (`Pipe::drain`). The switcher reads
  the port only for read-back and calibration, so the wait is rare.
- *Depth.* `Toaster::submit` waits for a job only when the thread is
  `PIPELINE_DEPTH` (two) fields behind, which is the slack the thread has
  before the machine pauses for it (`compose_wait` in the
  `COPPERLINE_DIAG_TOASTER=perf` log).
- *Sound.* A frame's sound is produced on the thread but taken by the bus
  (`take_audio`, right after each field's hand-over) only from jobs known
  finished at that point: with the depth of two, a frame's sound reaches
  Paula's mixer two fields after its own on every run, early or late, so a
  `--audio-wav` capture is the same byte for byte. The ring in Paula
  (`VideoSlotAudioRing`) absorbs the fixed offset as it absorbs the frame
  rate mismatch.
- *The Flyer.* The thread never reads the Flyer's link at its own pace.
  What each channel showed since the last field (`FlyerLink::take_shown`,
  compressed to what the next weave needs by `push_shown`), the routing and
  the sound since the last field are taken on the emulation thread at the
  hand-over and travel with the job; the thread weaves them in order
  (`weave_shown`). The peak of Program's sound (the Flyer's record meters,
  which the guest reads) goes back to the link when the job that produced
  it is joined, not when it finished.

Without a thread (`wasm`, a spawn that failed) jobs run on the calling
thread through the same code, and `field_complete` (the painted-field
entry, which the tests use) hands a copy of the field over and waits for
it, so a card driven that way behaves as it always did.

Three more things cut what the thread does per frame. The framestore
banks' decoded pictures are kept across frames and dropped only when the
bank is written (`Video::invalidate`), so a digital effect flying a still
framestore decodes it once, not every frame. A picture the card digitizes
(`CERB` lines outside a write: a grab, or the live input every field after
a digital effect) is kept as the picture and encoded into the bank only
when something reads it -- the port, a bank decode, a write to the bank
(`Card::settle`): the bank holds the same bytes either way, and a live
input that nothing reads back costs a picture copy per field instead of a
composite encode. And the per-pixel passes reuse their buffers
(`Video::take_picture`), weigh the three guns of a mix two at a time in
16-bit lanes (`video::blend`, exact against the per-gun formula) and apply
a digital effect's map a quad at a time (`DveMap::apply`). A video
file's sound is decoded by a second ffmpeg (stereo s16le at the mixer's
44.1 kHz, 1001/30000 s per frame) and travels with each picture; Program's
sound is the sum of the inputs by how much of each it shows (A*(1-mean(k)) +
B*mean(k), latch wipes by pixel share, a key's `LK` source, a live bank 0 by its
`IS` input; framestores and the matte are silent). It goes to Paula's mixer
as a `videoslot` source and into the Program recording. The emulator counts
colour clocks at the PAL rate for every machine, so an Amiga NTSC frame
lasts 1/29.70 s rather than 1/29.97: each frame's sound is stretched to
the Amiga frame (0.9 %), and the mixer's ring steers its fill by up to 1 %
more, so the sound neither gaps nor drifts. The real card had
no audio; this stands in for the audio-follow-video mixer beside it.

The digital effects (`dve.rs`) run with EH0 `LINP` and `LUT` both off. The
framestore is then addressed per line and per quad by the Amiga picture
itself: each picture line's header carries the source line number L
(`((I>>12)<<4) | (B>>12)`, whatever the header kind), and each quad of its
B/I data lines a source quad number Q (the quad labels of read-back, I high
nibble and B low, first pixel most significant). Picture row y (field line
fl = y+1, parity fl&1, Amiga line 21+(fl>>1)) shows framestore row
2L+parity-1; card pixel p shows sample 4*Q(p>>2) + (p&3). Q below 192
addresses a quad, $E8-$EF are the eight `_BCPalette` colours and the rest
black. The same codes drive `QUAF` (key 0 on $FF, CD elsewhere) and
`TRANSQUAD` (Q >= $F8 with the pixel's bit of Q's low nibble set: CD), so a
digital effect is a frame of quad addresses the switcher builds in chip
RAM, with A on background, B the moved framestore and the key from the
same map. The map applies to every framestore bus except a live bank 0
on `IS`.

Not modelled yet: the LUT (`LUT` on: colour and posterize effects),
PED/GAIN/phase trims, and the blanking interval of digitized lines (the
AutoHue camera test reads the colour burst there).

#### The Video Flyer (`flyer/`)

`[video_slot] flyer = true` adds NewTek's Flyer, a Zorro II board, beside
the Toaster. It is emulated at its command mailbox, not at its 68000: the
board's 256 KB window is its shared SRAM; flyer.library leaves commands in
eight 32-byte slots at `$500` (opcode word written last) and polls them,
and `ops.rs` answers each as the firmware's handler would, inside the
Amiga's write of the opcode word (`mailbox.rs` has the layout and the
opcode and error numbers). A command that runs on (a clip playing) stays
"in progress" until it finishes. The drives are host folders (`drive.rs`:
`Flyer/FA0` is bus A unit 0) given a consistent block address space,
because block numbers leak to the Amiga (`fs.rs`: grips, LOCATE/DIRLIST,
FILEOPEN/READ/SEEK, the field-read path LOCATEFLD/GETCOMPINFO/READ10/CPUDMA
the library's software VTASC uses for thumbnails). Clips are read-only;
other files (the switcher's `.i` crouton icons) can be made, written
(FILEOPEN MODE_OUTPUT, FILEEXTEND + FILEHSWRITE, FILEWRITE), renamed and
deleted.

The field clock (GETCLOCK) steps once per field when the beam passes line
105 (the switcher's `SyncClocks` notes the real one changes about 40 % down
the field), forced to a multiple of four on field I of the colour frame.
Each step plays a field (`play.rs`). Requests become *events*: a video
event shows clip fields on channel A or B from a start time, an audio
event feeds a clip's channels into a pair of the DSP's eight mono
channels, and DSP events set a channel's volume and pan with a linear ramp
over some fields (the firmware's `MakeDSPevents`/`AddDSPevent`, attack at
the start, decay at the end, or AUDEKEY envelope keys). FLYPLAY makes them
for one clip, starting at `GoClock` (or 20 fields from now) rounded down
to a colour frame, sets `cont` to 2 and completes when they end (`cont` 0
aborts to black, `$FF` pauses); NEWSEQ/ADDSEQCLIP/AUDEKEY store a sequence
relative to its start, PLAYSEQ starts it at its base time with both
channels black, and `SharedCtrl.Done` goes to 1 when everything has
played. RESETFLYER stops all. After a clip a channel holds its last field,
or shows black with `CAF_USEMATTE`; an ADDSEQCLIP with no clip name is a
colour frame of black.

The Flyer and the Toaster share a `FlyerLink` (`link.rs`), made in
`build_machine_inner` when both are fitted and handed to each (the board
keeps it out of its save state; a loaded board takes the live one's in
`Bus::adopt_host_resources`, and puts its own held pictures on it in
place of the live session's: the player keeps what makes up each
channel's picture, a matte and the last field of each parity, and
`Player::republish` shows them again from black and drops the queued
sound). TOASTMUX sets which of Toaster inputs 3 and 4
the Flyer has (channel A on 3, B on 4); every field the player says what
each channel shows (a clip field by reference, or a matte) and adds a
field of sound. The Toaster's `source_picture` takes a routed input from
the link instead of its folder (`Toaster::input_into`, also for a live
framestore), weaving the fields shown since its last frame by line parity
into the 752 x 480 picture. Decoding a field (`flyerclip`'s VTASC decoder,
then `composite::decode_single` to colour) costs a few milliseconds, so it
is kept off the emulation thread: every field the player also tells the
link which fields each channel will show over the next eight fields
(`Player::read_ahead`, from the events and any jog frame), and two to four
`flyer-decode` worker threads decode those into a cache of 48 decoded
fields (least recently wanted dropped first). A field the Toaster asks for
is then normally ready; one a worker has in hand is waited for, and one
nobody has started is decoded on the spot, so the picture is the same
whatever the host's speed (headless runs stay reproducible) and a channel
no bus shows costs only its read-ahead. `clip.rs` reads a clip a field at
a time (its CFRM headers once, then each field's video blocks); a colour
frame's sound, all its fields and channels, is one run of blocks, read in
one go (by the workers ahead of time, from the audio events) and kept for
the last 24 frames.

Jog and shuttle are SRCHARGS/DOSEARCH (`acts.c` `SearchArgs`, `DoSearch`;
the library's Begin/Do/EndFindField and FindFieldAudio). SRCHARGS 1 opens a
session on the named clip (counted, if one is open), taking the video
channel as the firmware's channel semaphore does: it waits for a FLYPLAY on
that channel to end, and a FLYPLAY for it waits until the session closes
(fails with CHANINUSE under `CAPF_ERRIFBUSY`; `cont` 0 ends a waiting one).
It gets a DSP pair when it asks for sound. Each DOSEARCH names a field (the
video start, else the audio start) and puts up the colour frame holding
it: it waits until the previous frame has taken, queues its own for the
next colour-frame boundary (the field it is on, if that is one and nothing
of the session's is showing yet), and completes once the previous frame's
level changes have happened, with `LastFieldDone` = the field. Its flags
are trimmed to what the clip has and written back. The channel then shows
the frame's four fields in a loop, and its sound plays through the pair
at the ClipAction's sustain levels and pans (ramped over the attack),
looping with the picture, or once with `APF_AUTOMUTE` (volume 0 four
fields on). That wait is what paces the switcher's shuttle loop
(DoFindField, render, WaitAction) to one frame per colour frame instead of
racing to the end of the clip. SRCHARGS 2 re-allocates the sound for new
flags; SRCHARGS 0 closes once the last frame has taken: the sound goes
quiet and, with `CAF_USEMATTE`, the channel black. Commands the firmware
would wait in (`Outcome::Waiting`) stay in progress and are tried again
after every field (`Firmware::retry_waiting`).

The DSP model mixes its channels at 735 samples a field (44,055.94 Hz,
locked to video): left `s*v*(1-p)`, right `s*v*p`, with `v` the volume
(`$FFFF` = 1) and `p` the pan (the API word with its top bit flipped, 0 =
left), each ramped across the field. The Toaster takes the fields of
sound since its last frame and stretches them to the frame's length in
mixer samples, the same 0.9 % stretch as the inputs' sound, then adds them
to Program's sound: the Flyer's output is the system's audio, whatever
the switcher shows, so it reaches the host's speakers and the Program
recording. The input folders' sound keeps following Program as before (it
stands in for what would reach the Flyer's line inputs); an input the
Flyer has is silent there. CODECCTRL stores the codec's input settings
and its meters read the peak of the Toaster's sound. The cutting room
(NEWCUTLIST, ADDSUBCLIP, MAKESUBCLIPS; `clip.c` `MakeSubClips`) makes
each sub-clip by copying the master's coded colour frames, whole or with
the sound or picture stripped (`flyerclip::cut::sub_clip`), under the
firmware's `_tmp_<ref>` name for flyer.library to rename; a destructive cut
moves the master into `Flyer/Trash`. Not modelled: recording (FLYRECORD,
still capture), SMPTE, the TBC module and the camcorder input on Preview.

The monitor windows (`video/window/card_monitors.rs`) each have a painter
thread of their own, which waits on the output (`CardOutput::
wait_frame_since`) for the next frame, composes it and presents it; the
event loop keeps only the windows' input, and passes resizes and repaint
requests to the painter. Nothing of this is on the emulation thread, so
the windows' size does not set the machine's pace, and a painter that
falls behind the card skips to the latest frame. Composition: each window
size gets a table of every tube pixel's bilinear taps, glass shading and
coverage in fixed point (`Layer::table`), a new frame is one integer pass
over it straight into the surface's buffer, split across up to four
threads above 60,000 tube pixels, and the artwork around the tube is
painted only when the layer or the controls change. The Program
monitor's REC and SETUP buttons and its setup panel are drawn by the
painter over the artwork in the 8x8 overlay font; the event loop hit-tests
them from the same fractions of the artwork. Recordings go through the
card output (`CardOutput`): the lossless AVI recorder runs on publish, and
for an MP4 a thread runs ffmpeg on the AVI when the recording stops
(`recorder::mp4`, scaled to 480 square-pixel lines; the window's own
recordings use the same module).

The front panels (`video/window/monitor_panel.rs`) are hit-tested from
button rectangles measured off the built-in artworks. The event loop
keeps each monitor's settings (and saves them) and passes them to the
painter, which applies them to the frame before the tube table sees it
(`monitor_panel::process`): one pass of a 3x3 fixed-point matrix built in
YIQ (contrast scales Y, I and Q; chroma scales I and Q; phase rotates
them; bright offsets the result), horizontal peaking for APERTURE, the
blue gun alone, and for H-V DELAY a source map that shifts the raster by
half a line and half a field with NTSC-proportioned blanking and sync
between. At the presets the matrix is the identity and the pass is
skipped. UNDER SCAN builds the tube table for a picture smaller than the
glass, its taps outside the raster unlit. Power changes animate through
the same pass (`Beam::at`: a warm-up with a decaying ripple; off, a
collapse to a line, then a dot), and the painter repaints at about 60
Hz while one runs. The sounds (`monitor_sounds.rs`) are synthesized once
(a mains-harmonic degaussing hum, flyback whine, static crackle, switch
clicks) and mixed by `audio::fx` straight into the host's output
callback, after the machine's sound, so they bypass the live lead and
reach no capture. VOL on the Program monitor sets Paula's host-only
`video_slot_volume` (skipped in save states, like the output volume).
(Painted on the
emulation thread, the two windows were the bulk of what a project play
cost the machine on a fast host: 3.5 ms of host time per NTSC frame
idle against 15.5 ms with the outputs changing every frame, past real
time on a Ryzen 9 9950X3D, with the sound stopping and starting.)

## Interlace (`video/deinterlace.rs`)

Interlaced (LACE) content is presented through a motion-adaptive
deinterlacer at double height: each field lands on its parity's output
rows, and opposite-parity rows are filled by weaving the previous field
where content is static and interpolating neighbours where it moved.
Motion is detected on both parities (each field against the previous
field of its own parity, and the woven line against its own
predecessor), and the per-pixel motion mask is dilated one pixel
sideways so dithered moving art bobs as a region instead of weaving and
interpolating on alternate pixels.

Fields are routed by the hardware convention (the long field, LOF=1,
carries the upper output rows), but software that never observes LOF and
simply ping-pongs two per-field images -- a chained pair of Copper lists,
each repointing COP1LC at the other -- lands on an arbitrary pairing
decided by which field happened to be running when its chain started. A
real CRT hides the wrong phase in field-rate flicker; a progressive weave
turns it into a one-line comb through every detail. The deinterlacer
therefore measures both pairings' cross seams against the stored opposite
field each laced push: motion widens both sums about equally and fails
the margin test, but a static picture drawn for the opposite pairing makes
the losing sum carry the comb, and after four consecutive losing fields
the weave phase flips (relabelling the stored field history with it). The
flip and its votes reset whenever the weave history is dropped --
progressive fields, machine swaps, resets, state loads, deinterlace
toggles and scan changes alike -- so a stale phase from one stream never
routes the next stream's fields to the wrong parity. Kang Fu CD32's
laced HAM8 intro screens are the regression example: with the phase
wrong, its thin lettering rendered as "every other line missing".

Native screenshots (`screenshot::render_native`) weave the current field
with the one before it and keep no phase state of their own. The bus
retains the last `WEAVE_FLIP_FIELDS` (four) laced fields before the
captured one (`Bus::native_previous_fields`, reusing the oldest field's
buffers so a wrap still copies one field), and the capture applies the
same cross-seam measurement (`WeaveSeams`) over its playfield crop and
every column to each of the four newest pairs of neighbouring fields.
The short field takes the even rows only when all four pairs put it
there; the LOF order stands otherwise. A single pair is not enough
evidence: a picture scrolling vertically by about a field line per
field between correctly ordered fields measures the wrong order
smoother on every other pair.

Progressive content is line-doubled without history. With phosphor
persistence off, the common progressive path writes those doubled rows
directly into the frontend-owned presentation buffer instead of filling
the deinterlacer's intermediate output and then copying the complete
frame. Interlaced and phosphor-blended frames retain the history buffer.
`[display] deinterlace = false` (or the `COPPERLINE_DEINTERLACE=0` env
override) falls back to plain line doubling; like phosphor, the setting
travels in every render job. The browser starts with both
history-dependent effects off for throughput and exposes live controls
for pages that prefer their CRT presentation; on the desktop,
motion-adaptive deinterlacing is on and phosphor persistence is off by
default.

In the default threaded pipeline the worker owns this history; the
synchronous fallback keeps it on the window `App`. The worker drops its
history whenever the render generation changes (machine swap, reset,
state load), so nothing from the previous presentation stream weaves or
glows into the next one.

The deinterlacer also hosts the optional CRT phosphor-persistence stage
(`[display] phosphor` / `COPPERLINE_PHOSPHOR`, off by default, 0.0 to
0.95; an out-of-range environment value is ignored with a warning): when on, `present_with_phosphor` blends each presented frame over a
retained copy of the previous one, keeping the `phosphor` fraction of the
old value per channel (quantized to 1/256) for an exponential trail. This
is what fuses field-rate flicker
(alternate-field dither transparency, flicker-dithered animation) the way a
real tube does. Like the rest of the deinterlacer it operates on the
presentation buffer only and never touches the emulated framebuffer. The
persistence fraction travels in every render job rather than being fixed at
worker spawn, so a machine started from the launcher applies its configured
value.

## Known display gaps

- **31 kHz horizontal layout** (DblPAL / DblNTSC / Productivity): at
  doubled scan rates the bitmap lands ~16 colour clocks left of the DIW
  window edge, and fetched data draws past the short line's end instead of
  being cut by the line wrap. Pinning the per-line DIW/fetch anchoring
  needs WinUAE / real-hardware reference captures; the image-regression
  suite covers these modes structurally but does not yet assert exact pixel
  positions.
- **Programmable interlaced (FF) weaving** is implemented but untested
  against real software.

## Presentation (`video/present_common.rs`, `video/window.rs`, `video/ui.rs`)

`window.rs` owns the winit `ApplicationHandler` and the `pixels` GPU
surface. Startup `window_scale` multiplies the presentation canvas's logical
dimensions before winit applies host DPI scaling. Canvas snaps and resize
ownership use the same multiple, preserving it across aspect and chrome
changes until a manual resize. `maximized` uses winit's decorated window
maximization; canvas resizes are deferred while maximized or fullscreen and
settled when the window is restored.

The field is presented at a TV-like 4:3 aspect (or with square
pixels under `[display] pixel_aspect = "square"`) above the 44-pixel
status bar, scaling with the window. The GPU surface is fed from
`present_fb`, the post-processed presentation buffer produced by either
the render worker or the synchronous fallback.

Window creation selects its graphics backend before constructing the scaler,
CRT passes, or egui renderer. On Windows, an automatically selected CPU adapter
triggers a second `pixels` build restricted to OpenGL. Each renderer is dropped
before creating another surface for the same native window. A failed or
software-only GL attempt rebuilds the original backend; an error rebuilding
it propagates to the window creator. `WGPU_BACKEND` and
`WGPU_ADAPTER_NAME` opt out of this retry. Other platforms keep their existing
selection policy, including Linux's Vulkan default.

The emulator window is drawn onto the surface by its own scaling pass
(`window/scaler.rs`, replacing the `pixels` crate's built-in scaling
renderer), while the inspectors draw directly with egui. The scaler pass
takes its destination rectangles and filter modes as inputs, so an integer
multiple is not tied to the backing texture's supersample factor. That
factor is planned per window (`plan_present_scaling` in
`window/present.rs`): smooth scaling uses the rounded host DPI factor (at
most 2), and integer scaling uses the planned multiple, capped at
`MAX_INTEGER_TEXTURE_SCALE` (4) to bound the texture and the per-frame
copy; `[display] hidpi_texture = false` keeps the texture at canvas
resolution. A multiple past the cap is still drawn in full. Point sampling
remains exact because the present copy replicates each canvas pixel into
a uniform texel block. Smooth filtering uses a sharp bilinear shader with
texel snapping. `PresentLayout` (`window/present.rs`) is the single source
of truth for display geometry, cursor coordinates, and overlay
positioning.

The scaler draws an opaque black background across the surface before drawing
the picture and chrome. A render-pass clear alone can leave corrupt colour and
alpha values in the letterbox bars on Intel Mac Metal presentation surfaces,
even when the same clear works on an offscreen texture. The background draw
also covers frames with no display rectangles.

`[display] autocrop` samples the active content sub-rectangle of the canvas each
frame (`RenderResult::content_rect`), computed from raster lines containing
fetched bitplane data. Chrome elements (panels and status bar) are drawn
separately in a docked bottom band sized identically to the letterboxed layout.
`AutocropLatch` filters frame-to-frame variations: viewport expansions apply
immediately, while a smaller envelope must hold for
`SHRINK_STABLE_FRAMES` (25) consecutive frames before the crop tightens,
which prevents zoom pumping during transitions. Opening menus or panels
expands the display quad to the full display area so overlays remain
visible. CRT presets render over the cropped area. Programmable multisync
modes (e.g. DblPAL) are cropped through their glass windows, natively
placed under integer scaling.
Autocrop is suspended when a monitor bezel is drawn or an RTG board owns
the display; scheduled captures keep the full aperture.

`Overscan::Smart` leaves the presentation raster unmasked, then applies a
bounded horizontal correction through the same aperture map as manual
centring. `PresentationLatch` estimates the centre from the renderer's
per-line hardware display envelope. An envelope at least 80% of the standard
window's width and 16 woven rows tall can contribute an offset; narrower
windows keep the stock centre. The correction is capped at eight lo-res
pixels and must persist for 25 distinct emulated frames. Repainting a paused
frame does not advance this clock, and border-only frames hold the correction
while cancelling a pending candidate. Reset, state load, RTG entry and
programmable scans clear it. The desktop resolves it for both synchronous
and worker rendering, including exact frame reuse; the browser rebuilds its
cropped buffer when a static frame earns a new correction.

Smart autocrop bypasses the fixed aperture for the live picture and maps the
complete hardware content envelope onto the canvas. The CPU copy, GPU copy,
CRT pass and pointer map use the same resolved source aperture. Its pixel
aspect remains the PAL/NTSC scan's aperture-derived shape: it is independent
of the new source buffer dimensions or crop bounds. The browser carries this
shape separately and shares `buffer_layout_with_par` / `sub_rect_fit_native` with
the native fitting path. Captures still use the configured TV aperture,
and the monitor-bezel path retains its fixed opening. Neither operation
changes chipset output, timing or serialized machine state.

Smart integer autocrop checks the composed display envelope for exact adjacent
column pairs. When every pair matches, it fits in native low-resolution pixel
units, allowing odd horizontal factors such as PAL 5x (1600x1000 for 320x200
content on a 1080p surface). Mixed-resolution playfields, sprites or Copper
effects that distinguish the two columns retain the finer grid. Crop edges
must also align to pairs; they are never moved inward to gain a larger scale.

Both scaling modes present from the unresampled canvas in both TV and square
pixel modes (`video::square_canvas`). In TV mode the scaler pass draws it at
the shape a standard scan has on the 4:3 glass (`glass_par`: about 1.078 for
PAL, 0.854 for NTSC). Integer scaling's `per_axis_fit` chooses horizontal
and vertical integer multipliers independently: the tallest fit whose pixel
shape stays within 10% of that shape. On a 1080p display, 200-line NTSC
content scales to a 4:5 pixel aspect (1280x1000). Monitor bezels retain the
resampled TV canvas, while RTG modes scale uniformly.

A programmable scan's glass is resampled onto the canvas width
(`ColumnMap`), which no whole-number draw can make exact, so integer
scaling draws a native copy of it instead. The render job asks for one
(`RenderJob::native_rows`, the canvas rows) whenever integer scaling is on
without a bezel. Before `post_process_rendered_field` resamples the field
in place, the worker takes `FieldPlacement::native_glass` of the field's
placement: the same glass columns and rows at one buffer column per field
column (at the frame's canvas pitch) and one row per placed row, centred on
a canvas-shaped buffer from a whole hi-res column, with columns outside the
captured line clamped to its edge columns like the resample's taps.
`place_native_glass` builds it and a deinterlacer of its own
(`NativeGlassBuilder`) weaves a laced glass, so the resampled presentation
buffer, which captures use, is byte for byte what it is without the
request. A glass wider or taller than the canvas has no native placement.

The window draws the native buffer (`App::native_display`) through the
ordinary CPU, worker and GPU copies, which replicate it exactly when the
texture factor is a whole multiple of the canvas pitch:
`align_texture_scale` keeps the factor even while a 35 ns glass is drawn
(1x becomes 2x, 3x becomes 4x, past `hidpi_texture`'s cap too).
`native_glass_fit` takes the per-axis fit in native pixels, treating each
canvas row as a line of its own, at the shape that has the glass fill the
aspect's picture (`native_glass_par`: 4:3, or the square canvas's 716:570),
and reports factors in canvas terms. Autocrop smooths the native content
envelope with a latch of its own (`native_autocrop_latch`), and the light
pen and `canvas_to_field_pixel` trace through the native placement. An
open menu, panel or file drag draws in square canvas pixels over the whole
canvas, so it shows the resampled glass while it is open, and the native
copy returns with it closed. Toggling integer scaling or the bezel
re-presents the current frame so a paused machine switches too.

The smooth fit draws the same sub-rect (`App::display_canvas_src`) at the
glass shape with the sharp filter, so the woven rows reach the surface in
one resample. Resampling them onto the 537-row TV canvas first, as the
smooth fit once did, picked whole rows (`screenshot::scaled_source_row`) and
dropped 33 of the 570: a one-line pattern lost half a line about every
eight lines, and the fractional scale onto the surface then beat against
that loss. The window keeps the 4:3 picture's size, so its logical height
(`window_canvas_height`, from `video::display_height`) is the TV canvas's
537 rows plus chrome while the texture carries the square canvas's 570
(`window_present_height`); the chrome band is placed from the window's
letterbox. A smooth RTG frame under the TV aspect, which shows no sub-rect,
draws the whole display region at the window's rows above the chrome band
(`whole_display_src`) instead of the classic single draw. Without
autocrop, a smooth draw whose shape is the glass's (`fills_window_glass`:
the whole canvas, the TV aperture, the whole display region) keeps the
classic letterbox, the picture centred over the chrome, so the status bar
stays under the picture in a window taller than 4:3; autocrop docks the
band to the bottom, as before. Evenness needs surface rows to spare: below the picture's 1x size a
two-row line spans less than two surface rows and blends with its
neighbours whatever the filter.

While a host menu or panel is open, the smooth fit presents the TV canvas
instead (`video::host_ui_shown`, mirrored before each redraw composes by
`App::sync_host_ui_canvas`), as the classic letterbox. Host glyphs are drawn
on the canvas, and the TV aperture sits inside the square canvas between
side pads and, for NTSC, tall bands, so showing the overlay's whole canvas
at the glass shape would shrink the picture by a quarter for NTSC and
squeeze the menu. The texture follows the canvas; the window, sized from
`display_height`, does not move. Integer scaling keeps the square canvas,
and an open menu or panel widens its rect to the whole canvas, pads
included.

Every redraw first re-syncs the surface to the host window's current size
(`resync_surface_size`), rather than trusting the Resized event to have
arrived first. `pixels` rebuilds its swapchain from the size the last
`resize_surface` gave it, so a surface left behind by a resize the app has
not seen yet is rejected by drivers that check the extent against the window
(Mesa's X11 Vulkan WSI and the Windows Vulkan drivers answer
`VK_ERROR_OUT_OF_DATE_KHR`). `pixels` 0.17.2 retried that acquire in a loop
with no bound, so the stale size was a hang rather than a misdraw (issue
#362, fullscreen toggles on X11); Copperline patches in the bounded retry
from parasyte/pixels#462, which gives up after one reconfigure. Both window
kinds record the size their surface was configured with, and all resizes go
through the wrappers that keep that record in step.

Captured desktop mouse motion also inverts `PresentLayout`'s display scale.
Captured deltas are multiplied by the window's DPI scale factor before
inverting the physical picture rectangle: macOS supplies points and Wayland
supplies surface-local motion; for Windows/X11 device counts, this keeps
sensitivity independent of DPI at a fixed logical picture size.
Chipset motion uses the source-canvas extent, including crop and per-axis
scaling. RTG motion instead uses the board's native dimensions divided by the
physical RTG viewport, excluding chrome even in a classic smooth layout. This
preserves equal axis factors for square board pixels drawn at an integer
multiple, independently of the host UI canvas's dimensions.
The result reaches the host sensitivity multiplier and fractional accumulator
before whole counts enter the emulated mouse. Uncaptured cursor positions have
already passed through their inverse canvas layout and are not scaled again.
Scripted and control-protocol counts, gamepad mouse motion, and the emulated
JOYxDAT counter model are independent of this captured-device conversion.

The present worker widens the gap between that check and the acquire: a
frame is planned on the main thread and presented later, and on Windows the
main thread pumps the modal size-move loop while the user drags an edge, so
the window changes size under frames still queued. Before 0.17.2's loop was
bounded this hung the window -- the worker rebuilt the swapchain at the
stale size without end, while the main thread waited in
`PresentWorker::reclaim` to apply the Resized event -- and the swapchain
churn slowed the whole host. Each `PresentJob` therefore carries the surface
size it was planned for, and the worker drops a job whose window has since
changed size (`worker_surface_current`) instead of acquiring for it; the
Resized behind the change reclaims the GPU side and reconfigures it, and the
next frame is planned for the new size. A resize between the worker's check
and the acquire is what the bounded retry is for: that present fails with
an out-of-date surface, which is logged at debug level as a dropped frame
(`log_present_error`). The worker cannot ask winit for the size on macOS
(see above), where the Metal layer never reports a resized surface out of
date.

The frontend-independent half of this pass lives in
`video/present_common.rs`: the post-render pipeline (vertical/horizontal
recentring, the TV bezel mask, programmable-scan presentation) plus the
standard-window and TV-aperture constants and the geometry predicates that
key on them. `window/present.rs` re-exports everything there, so the
desktop path is unchanged; headless consumers -- `cpu.rs`'s debug
screenshots and the [browser (WebAssembly) frontend](../guide/browser.md)
-- present frames through it without the winit stack.

The presentation-only adjustments (none of them alters the emulated
framebuffer):

- **Overscan mask**: `[display] overscan = "tv"` masks deep-overscan
  margins in black like a CRT bezel; `"full"` shows the entire field. The
  default TV mask is presentation-only: horizontally it keeps 24 lo-res
  pixels of consumer-visible overscan beside the standard display and blacks
  only the deeper horizontal margins. TV mode keeps the framebuffer's fixed
  horizontal source origin, matching the way vAmiga and FS-UAE crop from their
  rendered source texture instead of copying the picture sideways. Vertical
  border colour changes remain visible because they are part of the Denise
  output and are often deliberate border effects.
- **TV glass**: normal screenshots and `--dump-frames` in TV mode save the
  same 4:3 glass the live window shows, at 716x540. Horizontally the
  framebuffer's captured aperture (`TV_CAPTURED_*`, 668 columns) contains the
  640-pixel standard display with 14 captured overscan pixels on each side.
  Those real columns are resampled across the 716-pixel glass with an 8.8
  fixed-point blend of the two nearest columns (`tv_glass_sample`), so the
  raster reaches both edges without synthetic black bezel columns. The
  `[display] tv_h_centre`/`tv_v_centre` knobs slide the aperture's source
  window (`tv_centre_source_offset`); glass pushed past the captured raster
  shows black, and captures follow the knobs. Vertically
  the aperture follows the scan the frame actually ran: a 312/313-line (50 Hz)
  field contributes 540 woven rows, while a 262/263-line (60 Hz) field
  contributes 428. The shorter crop is resampled onto the same 540 output rows,
  keeping PAL and NTSC presentation the same shape. True horizontal overscan
  fetches are not cropped to this aperture: they stay on the full-width path
  so intentional border content remains visible. `COPPERLINE_SHOT_RAW=1`
  bypasses presentation and writes the raw 716x570 woven framebuffer. The
  captured-aperture geometry invariants are const-evaluated beside the
  definitions. While a monitor bezel is drawn, the live window widens this
  vertical crop to the *tube aperture* (`TUBE_*_PRESENT_HEIGHT`): the whole
  rendered field -- 570 woven rows on a 50 Hz scan, 470 on a 60 Hz one,
  from woven row 0 -- resampled onto the same glass, because a real 1084's
  visible raster exceeds even the whole captured field. The widening is a
  live-window decision keyed to the bezel style alone (not to the bezel
  *pass*, which an open overlay suspends -- the picture must not jump
  between apertures when a panel opens); captures keep the TV aperture, so
  screenshots stay byte-identical with headless runs whatever front is
  drawn.
- **Full-overscan horizontal recentring**: in `"full"` presentation, a standard
  (non-overscan) display is recentred because the framebuffer captures a deep
  slab of left overscan that would otherwise push the picture right of centre.
  The registers at frame wrap can describe either end of a split display.
  For each captured DMA row, presentation replays window and mode writes
  up to the first BPL1DAT load (the left canvas edge for untimed wide
  fetches). It clips the fetched span, using the captured origin when
  available and the actual word count, to the display window. A wide
  window around a standard fetch still centres, as in Virtual Dreams'
  "Absolute Inebriation". If any visible fetch reaches the horizontal
  overscan, the entire field stays in beam position, including narrower
  bands. With no captured rows, the frame-start registers supply the
  window and fetch geometry.
- **Tint**: `[display] tint` recolours the picture through a 256-entry
  luma-indexed table (`tint_lut` in `window/present.rs`) built by evaluating
  the web frontend's CSS filter chain on grey. The window applies it to the
  display rows of the composed texture after the display copy and before the
  status bar and UI are drawn, so only the emulated picture is tinted and
  interactive screenshots include it. Scheduled captures stay untinted.

Both content-keyed decisions -- the TV aperture crop and the full-overscan
recentring shift -- are latched across border-only frames
(`PresentationLatch` in `present_common.rs`). A frame with no bitplane
content intersecting the window (registers cleared during boot, or the
blank frame or two Intuition emits at every screen change while it rebuilds
the Copper list) carries no evidence about the display's layout, so it
keeps the previous frame's geometry instead of snapping to the full
framebuffer -- the monitor does not move between screens. The power-on
default is the stock standard display (aperture on, standard recentring
shift); a frame that does carry content, including a true-overscan fetch or
a programmable scan, re-latches the decision, so an overscan demo that
blanks between parts stays on full-frame presentation throughout. The latch
resets on presentation discontinuities (machine swap, reset, state load).
Frame dumps and screenshots share the resolved decision, so a TV-mode dump's
PNG dimensions remain 716x540 across a boot.

### RTG scanout (Z3660, Picasso II/II+ and Graffity)

When a fitted `[rtg]` board's guest driver switches the display to RTG,
the presentation path swaps sources: the board's panned framebuffer
(decoded from VRAM in the scanout's pixel format, with its hardware cursor
composited over it) replaces the chipset render. Z3660 implements its FPGA
scanout and sprite in `z3660.rs`; Picasso II/II+ implement the CL-GD5426/5428
scanout, two-plane cursor, and physical pass-through switch in
`picasso2/gd5426.rs`, and the Graffity Zorro II/III boards (`graffity.rs`)
reuse that CL-GD5428 core. The window presents
that frame at its native resolution through a dedicated GPU texture
(`window/rtg_texture.rs`) rather than the 716-wide chipset buffer, uploaded
only once the window surface is acquired so a hidden window queues nothing
([](architecture.md)), and the
TV aperture crop is suppressed -- it is a chipset crop rect, and applying it
would show a sub-rect of the board's screen. The GPU pass always draws the
native RTG texture, including while menus, panels, guest debug overlays or
drop hints are visible. The CPU clears the display rows to transparent and
paints only the UI. `blend_pixel` preserves straight-alpha colours and
accumulates coverage, keeping existing opaque CPU composition unchanged.
Each painted guest/host layer or corner sprite is captured into an atlas
by `rtg_ui::Frame`, then cleared from the CPU display rows. The native RTG
fragment shader samples that byte-encoded atlas and blends in encoded
colour space, matching CPU UI brightness. It premultiplies colours before
filtering to prevent transparent neighbours introducing dark fringes, then
decodes the final colour for the sRGB target. This is one RTG draw, not a
second full-picture blend pass. Empty drawers add no atlas layer; a frame
without UI takes the native-only path without an upload or UI sampling.
Chrome remains part of the initial scaler draw.

Host menus and panels use `main_ui_present_layout`: an independent uniform
fit of the UI canvas above chrome, at a whole multiple when one fits.
Pointer mapping switches to this same fit while host UI is active.
`rtg_corner_dst` places the REC/performance/OSD sprites at board corners
without changing their glyph aspect or scale. The host drawer reports its
scrims so their backdrop extends across board pixels outside the UI fit,
without stretching the menu or panel itself.

Under integer scaling `surface_present_layout` fits the board's native
dimensions against the host surface above a separately drawn chrome band.
It does not inherit the chipset canvas's integer fit, which can restrict a
640x480 board to 1x on a 1080p surface even though its native pixels fit at
2x. The chrome band retains its classic size and docks to the bottom, as
with autocrop. The debugger pane fits the same native dimensions within
its own viewport, without a chrome band. A surface too small for 1x uses
an aspect-preserving fractional fit. Smooth RTG keeps the classic
letterbox; under the TV aspect the display region is drawn into its 4:3
picture band above the chrome.

The native fit fills the board destination; unused host surface around
it remains black. Opening a menu or panel leaves that fit and the native
board texture unchanged, including when the status bar is hidden. If the
board claims the display but its frame does not compose yet (mode set
before the resolution registers), presentation falls back to the chipset
render rather than freezing on a stale frame.

`compose_rtg_present` (`present_common.rs`) also keeps an
`FB_WIDTH`-stride copy of the native frame for the screenshot and CCP
capture paths, which read the shared presentation buffer: one output row
per board row at the board's native height, downsampled horizontally by
sampling each output pixel's source-span centre so the rightmost source
columns survive. Screenshots under RTG are therefore 716 wide at the
board's native row count.

The Cirrus-based boards (Picasso II/II+ and Graffity) remain on native
pass-through after reset. Even after the guest writes the monitor switch,
`rtg_active` requires a running, unblanked sequencer and a plausible CRTC
mode whose visible rows fit in VRAM (`video_valid`). During driver mode
changes this makes presentation fall back to the native chipset frame
instead of exposing stale or out-of-bounds VRAM.

`ui.rs` lays out, hit-tests and draws the pop-up menu (whose rows and
actions are defined in `menu.rs`) and the smaller overlay panels (About,
Shortcuts, Calibration); the status bar is drawn by `window/statusbar.rs`.
Both use the 8x8 `font.rs` glyphs. The menu, the status bar and the
configuration screen are drawn on a `Canvas`, which egui puts on screen
(see below); the overlay panels are still drawn into the texture. The software inspector drawing helpers
in `ui.rs` remain available for tests and rendering comparisons.
`COPPERLINE_UI_PREVIEW=1 cargo test panels_render_into_their_rects`
renders the software panels into `target/ui-preview-*.png`.

The desktop `frontend` feature includes egui. `window/egui_debugger.rs` owns the
shared debugger/Frame Analyzer/Console layout, text input, and GPU drawing.
`egui_debugger/workspace.rs` integrates it into the main window: a transparent
display pane supplies the destination rectangle to `debug_present_layout`,
and the ordinary scaler, RTG, CRT, and bezel passes render there. Egui loads
that same surface afterwards and adds the surrounding controls. The display
never makes a GPU readback or an extra CPU image copy to enter the workspace.
The same `PresentLayout` maps the picture and host cursor, including crop,
integer scaling, and physical-pixel offsets.

The main window retains its device, surface, vsync, and minimized-window guards.
Live inspector snapshots, layout, and tessellation are cached at 20 Hz; input,
stepping, and repaint deadlines invalidate the cache immediately. The display
continues at its usual cadence, composing the cached UI between inspector updates.
Textures retired by egui remain alive while the cached frame can still use
them. They are released when that frame is replaced, before uploading the
next frame's texture updates.

The interface's own surfaces -- the configuration screen (the launcher),
the pop-up menu and the status bar -- are drawn by egui over the presented
frame. Each has one drawing function written against the `Canvas` trait
(`ui/canvas.rs`), whose points are canvas pixels. `FrameCanvas` draws it
into an RGBA frame: the panels still drawn into the texture use it for the
pieces they share, and the tests and the `COPPERLINE_UI_PREVIEW` previews
draw every surface with it. `EguiCanvas` (`ui/configuration/egui_view.rs`)
lays the same calls down as egui shapes at the window's own resolution.
Detail finer than a canvas pixel (the status bar's glyphs and LEDs) is laid
out in device pixels on a whole-number grid, `Canvas::device_scale`: the
texture's supersampling factor, or egui's pixels per point rounded, so the
bar stays sharp at fractional scale factors rather than being filtered.
Text is drawn in a TrueType font built at runtime from the 8x8 bitmap, whose
outlines are the bitmap's pixels as squares; at a whole multiple of 8 px it
renders the bitmap exactly.

Hit-testing and keyboard navigation are the surfaces' own and unchanged:
`launcher_control_at`, `menu_hit`, the status bar's control map and the
probed `nav::map` answer for what egui draws as they did for the texture.
What egui adds is typing. While a value box is being typed in
(`LauncherState::editing`), egui's text field stands in for the edit line,
with its caret, selection, clipboard and IME. The launcher still chooses
the box and decides what the typing means: each frame the text is filtered
through `LauncherState::edit_filtered`, Return, Tab or a click elsewhere
commits it through `edit_commit` (a refused value keeps the keyboard, to be
put right), and Escape cancels. The WHDLoad sign-in and metadata dialogs
keep their own caret editing, so the password never leaves its zeroizing
buffer for an egui string.

`window/egui_overlay.rs` runs two egui contexts on the main thread: the
display canvas (configuration screen and menu, placed by
`main_ui_present_layout`) and the chrome band (status bar, placed where
`main_present_layout` puts the chrome). It tessellates them, caching the
status bar's meshes while nothing it shows changes, and the meshes and
texture updates travel in the frame's `PresentJob` as an `EguiJob`, so the
present worker paints them (`window/egui_paint.rs`) after the scaler, CRT
and bezel passes, without reclaiming the GPU to the main thread. Texture
updates are applied inside the render callback: a present skipped for a
covered window holds them for the next, and the updates of a job the
worker refuses are carried into the next job. Each update moves out of the
job that carried it exactly once (`EguiPaint::receive`); a job reused for an
unchanged status bar copies only its meshes. egui 0.37 asserts in debug
builds that no non-empty `TexturesDelta` is dropped, so a frame whose
updates have nowhere to go (a test that only lays out, a window closing)
clears them explicitly. egui renders into an
`Rgba8Unorm` layer, where its blending works on the encoded colours as the
texture's does. The composite shader reads the same texture view and decodes
sRGB before writing to the sRGB surface. It skips pixels where all four
channels are zero and keeps egui's additive colours. The layer includes the
scrim behind the configuration screen and the veil that egui draws over it
when the menu is open.

GPU tests hold the two canvases together
(`cargo test --release --lib -- --ignored egui_draws`): every
configuration page and dialog, the menu and the status bar in each of its
states draw on egui as they do into the texture, exactly, or within a level
or three where egui's anti-aliasing quantizes stacked translucency
differently.

Headless, browser, and libretro builds omit the desktop frontend and egui.
`egui_debugger/analyzer.rs` supplies the four analyzer views (Beam, Blits,
Memory, Resources), and `egui_debugger/console.rs` supplies the command
field and selectable output.

The inspector context replaces egui's Hack face with the bundled
`assets/egui/hack-slash/HackSlash-Regular.ttf`. Only the zero outline changes,
using Source Foundry's forward-slash alternate; character advances, line
metrics, and the 13-point monospace style remain unchanged. Egui's Unicode
fallbacks and proportional labels retain their default fonts. The asset's
README and build script record how to reproduce it; `THIRD_PARTY_FONTS.txt`
preserves its credits and licences in packaged builds.

The egui versions in Cargo.toml share pixels' wgpu major version (wgpu 30
since egui 0.37; pixels comes from CopperlineHQ's fork until a release
carries that port, see the `[patch.crates-io]` note in Cargo.toml).
Upgrading them requires keeping those device and encoder types compatible.

The view builder supplies side-effect-free snapshots, including structured CPU
registers, disassembly, and memory. Software rendering helpers use fixed-width
text clipping; egui receives complete lines and scrolls them. UI commands are
collected during layout and applied through the existing debugger handlers
after the final egui pass, so a repeated sizing pass cannot execute a command
twice. Commands still dispatch if presentation fails, because their input has
already been consumed. UI state and GPU resources belong to the host window
and never enter save states. Repaint deadlines wake a paused event loop for
caret blinking and interaction without advancing the machine; minimized windows
skip presentation.

Audio rows reserve four detail lines and place each scope beside the text.
Their geometry depends on the viewport and font metrics, so transient pending
flags and changing status text do not move later rows or mute controls. Detail
text scrolls horizontally within its column; the tab header does not wrap.

Logical panels stay independent of the visible Play/Debug layout. Selecting an
inspector opens it lazily and preserves the other panels. Returning to Play
retains those panels and the current run/pause state; explicitly closing a panel
runs its existing cleanup, including profile/heat-map capture ownership. The
last panel closing returns to Play. A native close exits the application.

The workspace starts with input owned by the debugger. A display click transfers
ownership to the guest; the capture shortcut releases it. While the debugger
owns input, text events and raw device qualifiers are kept out of the Amiga.
Transferring input back releases held host keys and buttons, so a swallowed
key-up cannot leave an Amiga qualifier held. Physical gamepads keep their
existing routing. Modal main-window overlays temporarily cover the workspace.

Analyzer address links dispatch host navigation actions: they open the debugger,
select CPU/Memory/Copper, pin the address, and reset the destination scroll.
The captured frame is retained; the destination reads the current machine.
The Console stores its input, output, and history in the existing panel model.
Text edits stay in the panel, and submission becomes a single post-layout
command batch, so paste and repeated sizing passes cannot execute commands.
A `CLOSE` stops that batch. Hidden Console panels still receive guest output.

`egui_debugger/preferences.rs` stores a small TOML file,
`inspector-layout.toml` in the Copperline configuration directory: Debug
layout size, display divider, CPU divider sizes, and tab names. It is
loaded lazily and saved atomically on returning to Play, closing an
inspector, or exiting.
The Play window size and position are kept in host memory while Debug is visible;
position restoration checks that the title bar remains on a connected monitor.
Invalid preferences fall back to defaults and sizes are bounded. Legacy inspector
files retain their pane/tab settings. No egui internals or guest state are stored.
Tests use temporary files; ordinary test App instances never read or write the
user's preferences.

The beam image uses the same pure `AnalyzerTraceView::raster_pixel` sampler as
the software renderer for owner colours, CPU waits, picture blending, and beam
scrub. Egui draws the display/DIW/DDF bounds, markers, and selections above that
texture. Image picks map through the existing 0..1023 beam coordinates and
256x256 memory grid. Diagram sizes come from the visible scroll viewport so
window resizing keeps input and imagery aligned.

The inspector tests run with the ordinary desktop unit suite on macOS, Linux,
and Windows. The macOS **Inspector UI tests** step reuses the default build's
library test binary and fails if the suite is missing. These tests exercise all
tabs, input, navigation, shared lifecycle, and saved layouts without a GPU or
native window, and compare serialized machine state before and after inspection.
The `test_app()` fixture supplies a real emulator instance. For visual review
on a host with a GPU:

```sh
cargo test --release --locked --lib render_debugger_previews -- --ignored --nocapture
cargo test --release --locked --lib render_analyzer_previews -- --ignored --nocapture
cargo test --release --locked --lib render_console_preview -- --ignored --nocapture
```

These write the ten debugger, four analyzer, and Console images to
`target/egui-debugger/`. The similarly invoked
`benchmark_debugger_repaint` test measures alternating, warmed CPU-tab repaints:
legacy software drawing plus texture upload against egui layout, tessellation,
and GPU submission. It excludes machine-data collection, GPU completion waits,
window presentation/vsync, and emulation; its timings describe repaint CPU
cost, not overall emulator performance.

The configuration panel lives in `ui/configuration.rs`, with row drawing and
hit-testing together in `configuration/rows.rs`, library artwork and entries in
`configuration/library.rs`, and modal drawing and hit geometry in
`configuration/dialogs.rs`. Its editable model remains in `launcher.rs`.
`launcher/fields.rs` defines tabs, rows and choices; `launcher/values.rs` owns
labels and edits, sharing a single mapping for ordinary boolean fields.
Boot-priority arrows use the shared boot-field-to-drive mapping, so every
listed drive follows the same stepping and Bootable rules.
Hardware-dependent edits remain explicit. `launcher/setup_config.rs` handles
loading and serialization, with `to_raw` delegating to machine, media, WHDLoad,
presentation, I/O, audio and expansion sections.

Host display selection lives in `config/monitor.rs` (`HostMonitor`) and
`window/monitors.rs`. The latter resolves saved selectors against fresh winit
monitor handles at window creation, launcher Run and fullscreen entry, so
disconnected displays fall back to automatic placement. The launcher keeps
its enumerated labels separately from serialized configuration and saves a
unique name where possible. Window placement accounts for negative monitor
origins and per-display DPI. When moving an existing window, centring uses
its logical size scaled for the destination display, accounting for the
resize caused by the DPI change. macOS uses logical desktop coordinates
when moving between displays. Explicit window coordinates are logical offsets
from the selected monitor origin; other hosts scale the offset into physical
desktop coordinates. With an automatic monitor selector, an explicit offset
uses the primary monitor. Fullscreen passes the selected handle
to winit's borderless mode. Ordinary positioning is unavailable on Wayland.
Monitor preferences and inventories are host presentation state: they do not
enter save states or change headless capture geometry or emulation timing.

### CRT shader pass (`window/crt_shader.rs`)

The optional tube emulation (`[display] shader`, off by default) is a second
pass inside the same `pixels` `render_with` closure the RTG texture uses:
the presentation scaler pass draws the composited buffer first, then
`CrtShader` re-draws the display rectangle through a fragment shader. Its
viewport is the display sub-rect of the letterboxed clip rect -- the clip
rect scaled by `present_height() / window_present_height()`, the same
multiply-then-divide the RTG display rect uses so the two land
identically -- and it samples only the matching `src_rect` of the
presentation texture, so the status bar below is neither read nor
overdrawn. `uniforms_for` builds the uniform block
and that viewport from pure arithmetic, with no GPU state, so the mapping is
unit tested on its own.

One 64-byte uniform block goes to the GPU per presented frame: the display
sub-rect in UV, the viewport size in physical pixels and the source region
in texels, the strength, the scanline count, and the per-preset mask,
curvature and vignette knobs. Four presets (`shaders/scanlines.wgsl`,
`mask.wgsl`, `crt.wgsl`, `tv.wgsl`) are `include_str!`-embedded and compiled
into pipelines at window creation, so switching preset at runtime is a
pipeline selection, not a compile.

`sample_display` clamps the sample half a texel inside `src_rect` rather
than to its edge. On the boundary a linear tap is a 50/50 blend with the
texel on the far side, which along the bottom edge is the status bar's
separator hairline; that reaches the picture whenever the display rect is
magnified (the last fragment row lands past the last texel centre).

The `crt` preset's curvature bows only the face outline, never the
picture: a real monitor's deflection is corrected so the raster is
rectilinear on the curved glass, so the picture (and its scanlines) is
sampled straight and the warped coordinate feeds only the face's signed
distance. What lies outside the bowed outline is the unlit inside of the
tube, opaque black at any strength, and only the *area* of that region
scales with strength (through the warped coordinate, so strength 0 has no
off-face region at all and the no-op invariant holds). Mixing the black
back toward the sample instead would leave the region holding a fraction
of the edge colour the clamp smears there. The boundary is faded to black
over about one pixel, keyed to `fwidth` of the signed distance to the
face, so the curve does not staircase.

The `tv` preset draws that same face -- its `warp`, corner radius and
curvature are pinned to `crt.wgsl`'s by the bezel tests, since both bezels
open to that outline -- over a picture worked the way a domestic set fed
composite video shows it. Nine taps along the line low-pass luma and the
PAL colour-difference signals separately (spreads of 0.63 and 1.9 hi-res
pixels, the 3 MHz and 1 MHz of a set's luma path and decoder), on the
gamma-encoded signal rather than on light. The taps are a hi-res pixel
apart whatever the texture resolution: the presentation texture is
supersampled on high-density screens, so `uniforms_for` is told the canvas
width in hi-res pixels and passes it in `params2.y` (`uniforms_for_rect`
passes the crop's width). Every shader gets that lane, a custom one
included, so a copy of `tv.wgsl` keeps its scale. The scanline beam is a
unit-area Gaussian per channel whose spread grows with that channel's
drive, so widening moves light rather than adding it. It is averaged over
the fragment's height (a difference of error functions per line) rather
than read at the fragment centre: point-sampled, a spot that narrow beats
against the pixel rows once a row covers most of a line, painting wide
bands over a flat field, while the average fades to the flat line mean
as a row reaches a whole line. A slot mask replaces the grille. Halation adds 7% of a
Gaussian-weighted 16-tap golden-angle disc around the fragment, turned per
pixel by interleaved gradient noise so the few taps leave grain rather
than ghost copies of a bright edge.

The scanline count is what the window actually shows, not what the
framebuffer holds (`crt_scanline_count`). The TV-aperture present path
copies the standard scan's aperture crop (`TV_PAL_PRESENT_HEIGHT`, 540
rows, or `TV_NTSC_PRESENT_HEIGHT`, 428) rather than the whole woven
buffer, so its count comes from the aperture -- 270 lines on a 50 Hz scan
and 214 on a 60 Hz one, against 285 for a standard field in `"full"`
overscan, or the tube aperture's 285/235 while a bezel widens the copy --
and is rescaled by the rect/content ratio when the square-pixel canvas pads
the aperture with bezel rows. Interlaced content is deliberately drawn at
field-line pitch over the woven frame: one gap per emulated line, which is
what a 15 kHz set fed an interlaced signal looks like, rather than one per
woven row.

Three classes of frame skip the pass. While a menu or panel is open the CRT
pass would re-draw the UI the compositor just wrote into the buffer, through
a phosphor mask and a curved face, so it is suspended for the same reason
the RTG GPU path above falls back. RTG scanout reaches the surface through
the RTG texture, not the buffer this pass samples. And a programmable
multisync scan (amifb's 31 kHz console, DblPAL, SHRES) has no 15 kHz line
structure to reproduce and no woven fields, so the two-rows-per-line count
would not hold either; `present_programmable` carries that flag out of the
render worker.

A custom shader (`[display] shader = "path.wgsl"`) is checked by naga --
parse, full validation, and a look for the `vs_main`/`fs_main` entry points
-- before any pipeline is built, so a mistake is reported with its WGSL
source location instead of surfacing as a device error later; the file is
size-capped at 1 MiB. It is loaded at window creation, at launcher machine
start, and each time the menu selects `Custom`, which re-reads it from
disk (the live-reload path). A failed load leaves no custom pipeline, and
the selection falls back to `None` with the full diagnostic logged and its
first line shown as an OSD message.

Interactive screenshots render through the same GPU passes as the window.
Scheduled screenshots, frame dumps, video recording, CCP capture and the web
frontend read the CPU presentation buffer and bypass the shader. Strength 0 makes every preset's arithmetic an exact identity, but
the pass is still a resample through a plain linear sampler where the
scaler pass uses a texel-snapped sharp bilinear, so it is marginally
softer at magnification than the pass-through; `ShaderKind::None` skips the
pass entirely and is the only zero-cost path.

### Monitor bezel and sticker passes (`window/bezel.rs`, `window/stickers.rs`)

`[display] bezel` draws a procedural monitor front over the display rect.
Each `BezelStyle` (the 1084 and the classic front) is one
`shaders/bezel_*.wgsl` source plus the rounded opening it leaves
(`opening_rect`); the styles share one pass, uniform block and pipeline
cache, and each style's pipeline is compiled the first time it is drawn.
The pass runs after the scaler pass on the same viewport as the CRT pass
and, like it, samples only the display region of the texture. Without a
CRT preset, the bezel pass draws both the frame and the picture scaled
into the opening. With a preset, the CRT pass draws the picture first,
re-aimed at the opening's bounding box (`CrtUniforms::with_viewport`), and
the bezel follows in frame-only mode, discarding the opening's interior:
the moulding overlaps the tube face as on the real monitor, so its rounded
corners clip the preset's square viewport instead of being buried under
it. The bezel has no strength setting and is not user-replaceable. Unlike
the CRT pass it stays on for programmable scans, since a frame has no line
structure to get wrong; it shares the other two suspensions (an open
overlay, RTG scanout). `corner_inset` computes, from the same aperture
radius and face warp the shaders use, how far overlays must move in so
their corners stay inside the visible picture.

`[display] bezel_stickers` names a folder of PNG decals that the sticker
pass draws onto the front after the bezel pass. Every `*.png` becomes one
sticker; an optional `stickers.toml` places each one, and without it they
line up along the cabinet's top band with a slight alternating tilt.
Placement is in fractions of the monitor front, so a sheet lays out the
same at any window size. The images (at most `MAX_STICKERS`, 16, each
capped at 512 texels on its longest side) are decoded and packed into one
atlas on the CPU at load time, and the pass draws one rotated quad per
sticker with a drop shadow (`shaders/bezel_stickers.wgsl`; the web
player's `try.js` carries a GLSL port that must be kept in step). Stickers
draw only while the bezel does.

Interactive screenshots include the bezel and stickers. Scheduled screenshots,
frame dumps, recordings and headless runs bypass both passes.

## Interactive screenshots (`window/output_capture.rs`)

The camera button and normal screenshot shortcut request a GPU capture on the
next redraw. That redraw reclaims the GPU from the presentation worker and
renders the same composed texture, scaler draws, RTG texture, CRT, bezel and
sticker passes to an offscreen texture in the renderer's format. A cropped
readback saves only the picture viewport, excluding the status bar and window
margins, at physical surface resolution. It handles padded rows and BGRA
surfaces. Resources are allocated only for a requested capture; readback has
a bounded wait and the success overlay follows the save.

Native screenshots use a separate shortcut and `screenshot::render_native`.
The retired button-mode preference is accepted when loading old configurations
but has no effect and is omitted on save. `--native-screenshots` continues to
select native scheduled screenshots and expectations.

## Headless capture (`screenshot.rs`)

`--screenshot-after` and `--dump-frames` render through the identical
pipeline; a capture run with no `--control-gui` or `--gdb-gui` session
creates no window at all (`App::run_headless`), so it works on hosts
without a display connection. PNGs are scaled to the same geometry the
window would present unless `COPPERLINE_SHOT_RAW=1` requests the unscaled
woven framebuffer. The default vertical presentation scale selects whole
source rows rather than blending adjacent Amiga scanlines, matching the
normal unfiltered display path. Because the default render worker may be one
frame behind, these paths wait for the worker result matching the target
emulated frame before writing the PNG. The
[headless debugger](../debugger/headless) `COPPERLINE_DBG_SHOT` hook
(`cpu.rs`) instead renders the last completed frame synchronously at a
breakpoint and saves it through the same `screenshot.rs` vertical scaling,
at full-overscan geometry (without the TV aperture crop).

## Video recording (`recorder.rs`)

The [interactive recording](../guide/ui) shortcut writes an AVI containing
lossless ZMBV video -- the DOSBox capture codec: zlib-deflated intra frames
plus XOR-delta inter frames on a 16x16-block grid, encoded entirely with
the `flate2` crate -- and 16-bit stereo PCM at the 44.1 kHz mixer rate.
`recorder.rs` owns both
the encoder and the AVI muxer, and its unit tests round-trip the stream
through a reference decoder.

Generated recordings claim the AVI path with exclusive creation. For an
MP4, the intermediate AVI holds that name until conversion finishes.
The recorder checks for an existing MP4 after claiming the AVI so that a
conversion finishing at the same time cannot cause a filename collision.

The writer reserves room for a complete video and audio pair, including
word padding, the `idx1` header and every index entry. If the pair or
final audio tail would take the file past the 32-bit size limit, the
writer finalizes the preceding chunks and reports the limit to the caller.
An MP4 capture keeps this finalized AVI.

Each render submission drains Paula's capture tap for that emulated
interval. The frontend matches each render result to its audio by render
generation and emulated frame number. If a generation change discards the
result, the recording holds the displayed picture for that audio interval.
The picture and audio enter an ordered two-slot queue. The recording
worker scales to the capture canvas, encodes ZMBV and writes PCM. A
repeated picture reuses the last scaled image with the new interval's
audio. A full queue applies backpressure. Stopping
drains outstanding renders and writes the final audio tail before the AVI
is closed. Recordings use the whole presentation buffer, including
pair-averaging a 35 ns canvas down to `FB_WIDTH`. The frame size is
fixed when recording starts, from the picture on show: the chipset
capture canvas (`FB_WIDTH` x `capture_height()`), or an RTG board's
native frame, recorded one file pixel per board pixel. RTG is never
resampled onto the chipset canvas, where a non-integer nearest-neighbour
scale would repeat some rows and columns of 1-pixel desktop text and drop
others. A picture whose shape differs from the canvas -- a mode switch
after recording started -- is fitted whole by one scale on both axes,
centred on black (`recording.rs`, `fit_onto`). At
finish the AVI's video rate/scale is patched from the exact
frames-to-audio-samples ratio, so a nominal "50 fps" label never drifts
against PAL's true field rate and warp-speed captures play back at normal
speed. The REC badge and OSD are drawn into the presentation texture after
capture, and the status bar and menus are painted over it on the GPU, so
none of them appear in the file.

An [MP4 recording](../guide/ui.md#recording-mp4) (`recorder/mp4.rs`) is
the same AVI, captured beside the target as `<name>.recording.avi` and
encoded afterwards by the host's ffmpeg (found by `ffmpeg.rs`): there is
no pure-Rust H.264 or AAC encoder, and the C ones would bring a C
toolchain and codec licensing into every build. Capture therefore costs
what an AVI does and stays on the emulated timeline; on Stop the window
starts a `Conversion` (ffmpeg as a child process at nice 10, or
`BELOW_NORMAL_PRIORITY_CLASS` on Windows) and polls it from the frame loop
next to the GIF clip writer, flashing the outcome on the OSD. The filter
doubles the picture with nearest-neighbour sampling, so each source pixel
keeps a chroma sample of its own through 4:2:0 and the TV canvas's odd
537 rows become even (libx264 refuses odd 4:2:0 heights), and converts and
tags BT.709, the matrix players assume at that size. A recording whose
canvas is an RTG board's native frame (`Recording::native`) is encoded at
that size instead (`Mp4Options::native`), padded right and bottom to even
dimensions: doubled, a 2560x1440 board would need H.264 level 6 and
exceed 4K-capped decoders. A conversion only
trades the AVI for the MP4 once ffmpeg has succeeded and the MP4 exists;
dropping a running one (quitting) detaches ffmpeg rather than killing it,
so the MP4 still appears and the AVI stays. The Video Toaster's Program
recordings use the same module with a 480-line Lanczos scale instead.
The writer claims the intermediate AVI with `create_new` and removes
it if setup fails. Automatic recordings retry with a numbered name.
An explicit MP4 start fails if its AVI is still present. When the
size limit ends a take, `CardOutput` retains the finalized AVI path
for the monitor and control protocol until Stop or a new recording.

## GIF clips (`gifclip.rs`)

The window's Save Clip as GIF and the headless `--gif-after` capture share
one module. Presented frames are offered with their emulated timestamp at
the same point the video recorder taps (after the presentation buffer is
applied, before the status bar, OSD and menus are drawn) and pass through
`present_capture_frame`, the picture builder `save_present_frame` uses for
screenshots and frame dumps, so a clip has the same crop, TV aperture,
centring and aspect as a screenshot of the same moment (an RTG frame is
taken at its own row count, as the screenshot path does).

A `FrameSelector` thins the field rate to `[recording] clip_fps` on the
emulated timeline: a frame is taken once its timestamp reaches the next
clip slot, and slots a gap skipped (a warp burst that presented nothing)
are dropped rather than back-filled. Frames are stored as `ClipFrame`s:
an exact first-seen-order palette plus 8-bit indices when the picture
has 256 colours or fewer, the RGBA pixels otherwise. The interactive
`ClipRing` keeps the last `clip_seconds` of those, stores a picture once
however long it stays on screen (the next stored frame ends it), keeps
the frame that was showing when the clip's time window opens, with its time
clamped to the window's start, and evicts the oldest frames past a 256 MiB byte
budget; a timestamp that moves backward (state load, reset) restarts it.

`GifWriter` streams frames through the `gif` crate as a looping GIF89a
with a local colour table per frame; a frame kept as RGBA is reduced with
`color_quant`'s NeuQuant (trained on the frame, mapped through a colour
cache) only when it is written. Delays are centiseconds computed as the
difference of the cumulative rounded timestamps from the clip's origin,
so 3.33 cs frames at 30 fps come out as 3, 4, 3 and the clip's length
stays within half a centisecond of the emulated interval; the last frame
runs to the clip's end (the ring's newest frame plus one period, or the
`--gif-after` window's end). Browsers hold a frame of 0 or 1 cs for
10 cs, so no frame is written shorter than 2 cs: a frame the next one
would replace sooner is dropped and the newer picture takes over its
start, which keeps the cumulative timing (60 fps on 60 Hz fields comes
out as 2, 3, 2, 3 with two frames in three kept). Only the last frame
can be lengthened, by at most a centisecond; a last frame whose slot
rounds to nothing is left out unless it is the clip's only frame. The interactive save clones the ring and
encodes on a background thread, flashing the file name on the OSD when
the write lands; the headless capture writes frames as they are taken,
waiting for the renderer's exact frame like a frame dump, and finishes
when emulated time passes its window. Every step is a pure function of
the frames and their timestamps, so the same run yields a byte-identical
file.

`ApngWriter` (`gifclip/apng.rs`) takes the same frames for an animated PNG,
chosen by `[recording] clip_format` for the interactive save and by a
`.png`/`.apng` path for `--gif-after`; `ClipWriter` puts either writer
behind one push/finish interface. An APNG declares its frame count,
colour type and a single palette in the header, so frames are staged
rather than streamed: each frame's delay is fixed when the next arrives,
the frame is diffed against the canvas the earlier ones left, and only the
changed rectangle is kept (an unchanged frame lengthens the previous
one by its own time), stored as the rectangle's own exact palette plus
indices, or as RGB past 256 colours, and deflated at a fast level. The
deflated data stays in memory up to 64 MiB (`STAGE_MEMORY_BUDGET`); later
frames are appended to an anonymous temporary file and read back when the
file is written, since a headless capture has no ring budget and two
minutes of changing truecolour frames can stage gigabytes (a browser
build, with no host files, keeps everything in memory). `finish` then
picks the format: palette-indexed
with the clip's union of colours (first-seen order) when that is 256 or
fewer, 24-bit RGB otherwise, so nothing is quantized; each staged
rectangle is inflated, mapped to that form and written through the `png`
crate as an fcTL at its offset with dispose NONE and blend SOURCE (the
first frame is the full-canvas default image). Delays are milliseconds by
the same cumulative rounding as the GIF's centiseconds, switching to a
centisecond denominator past the 16-bit numerator's 65.5 s. Browsers show
a frame of 10 ms or less for 100 ms, so no APNG frame is shorter than
11 ms: a frame replaced sooner gives its start to the newer picture, and
a last frame whose slot rounds to nothing is left out unless it is the
clip's only frame.
