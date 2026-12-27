# Testing, verification, and internal diagnostics

This chapter collects contributor test suites, integration smoke tests, and
internal emulator-developer diagnostic knobs that live outside everyday user
workflows. For general contribution rules and required pre-PR checks, see
`CONTRIBUTING.md`.

## Unit tests and golden timing probes

```sh
cargo test                          # fast unit suite (no external assets)
cargo test --profile ci --locked    # optimized native suite (golden renders & save-state checks)
cargo test --release -- --ignored   # asset-backed integration tests (see tests/README.md)
```

The `ci` profile inherits release optimization with LTO disabled and parallel
codegen enabled so test binaries compile faster into `target/ci/`. Add
`--timings` to write a build timing report to
`target/cargo-timings/cargo-timing.html`.

### Re-blessing golden renders (`COPPERLINE_BLESS_GOLDEN`)

Bootable chipset probes in `timing-test/` compare their rendered framebuffers
against blessed references in `timing-test/golden/` via `tests/probe_golden.rs`.
When an intentional hardware-model fix alters a probe's reference image,
re-bless **only that probe** and inspect the visual diff before committing:

```sh
COPPERLINE_BLESS_GOLDEN=ddfprobe \
  cargo test --release --test probe_golden golden_ddfprobe -- --exact
```

Replace `ddfprobe` and `golden_ddfprobe` with the probe being updated.

## Automated compatibility suite (vAmigaTS)

Copperline includes an ignored test runner for the
[vAmigaTS](https://github.com/dirkwhoffmann/vAmigaTS) hardware-test suite:

```sh
COPPERLINE_VAMIGATS_DIR=/path/to/vAmigaTS \
COPPERLINE_VAMIGATS_KICK13=/path/to/kick13.rom \
COPPERLINE_VAMIGATS_FILTER=bbusy0 \
cargo test --release --test vamiga_ts -- --ignored --nocapture
```

Each case runs a `.retrosh` RetroShell script, deriving machine profile
(`A500_OCS_1MB`, `A500_ECS_1MB`, `A500_PLUS_1MB`, `A1200_2MB`), CPU, Slow RAM,
NTSC/PAL, floppy connections, and timed inputs automatically, and captures at
the sum of its `wait` lines.

| Variable | Effect |
|---|---|
| `COPPERLINE_VAMIGATS_FILTER=TEXT` | Run only cases whose name contains `TEXT` |
| `COPPERLINE_VAMIGATS_LIMIT=N` | Stop after `N` cases |
| `COPPERLINE_VAMIGATS_JOBS=N` | Parallel worker count (default `1`; deterministic) |
| `COPPERLINE_VAMIGATS_SECONDS=SECS` | Override capture time for all cases (default `9` s if no `wait`) |
| `COPPERLINE_VAMIGATS_OUT=DIR` | Output directory for screenshots and reports |
| `COPPERLINE_VAMIGATS_BASELINE=DIR` | Baseline PNG directory for regression diffs |
| `COPPERLINE_VAMIGATS_SHIPPED_REFS=1` | Score against shipped `<name>.raw` vAmiga dumps (no local vAmiga needed) |
| `COPPERLINE_VAMIGATS_VAMIGA=PATH` | Generate fresh reference dumps using a local `VAHeadless` binary (mutually exclusive with `SHIPPED_REFS`) |
| `COPPERLINE_VAMIGATS_VAMIGA_SETUP=SETUP` | Override vAmiga setup for reference generation |

### Scoring a full sweep

Use `COPPERLINE_SHOT_RAW=1` so captures use the raw 716×570 woven framebuffer
matching vAmiga's 716×285 dumps:

```sh
COPPERLINE_VAMIGATS_DIR=/path/to/vAmigaTS \
COPPERLINE_VAMIGATS_OUT=/path/to/out \
COPPERLINE_VAMIGATS_SHIPPED_REFS=1 COPPERLINE_VAMIGATS_JOBS=8 \
COPPERLINE_SHOT_RAW=1 \
cargo test --release --test vamiga_ts run_vamiga_ts_adf_screenshots -- --ignored --nocapture

python3 tools/vamigats-compare.py /path/to/out          # differing pixels, worst first
python3 tools/vamigats-analyze.py /path/to/out          # grouped by divergence class (numpy + Pillow)
python3 tools/vamigats-diffview.py /path/to/out/Agnus/Copper/lc/lc1 lc1.png lc1_ocs
```

`tools/vamigats_ref.py` masks vAmiga's checkerboard cutout regions and handles
both linear and gamma-encoded vAmiga reference dumps. Remember a score measures
difference against vAmiga, not necessarily real hardware: where vAmigaTS ships
real-hardware photographs (`*_A500_ECS.jpeg`, `*_A1200.jpeg`), the photograph
is authoritative.

### Self-checking CPU tests

```sh
COPPERLINE_VAMIGATS_DIR=/path/to/vAmigaTS \
COPPERLINE_VAMIGATS_OUT=/path/to/out COPPERLINE_VAMIGATS_JOBS=8 \
cargo test --release --test vamiga_ts run_vamiga_ts_cpu_self_checks -- --ignored --nocapture
```

Writes `selfcheck.tsv` (`name<TAB>cpu<TAB>verdict` across 68000, 68010, and
68EC020 with verdicts `pass`, `fail`, `no-exception`, `wrong-exception`). Set
`COPPERLINE_VAMIGATS_SELFCHECK_BASELINE=FILE` to fail on any regression.

## Frontend and netplay smoke checks

- **Desktop netplay:** `python3 tools/check-netplay.py` exercises two- to
  four-player rollback, spectator joins, and synchronized disk swaps locally
  over UDP loopback.
- **Libretro core:** Build and check with:

  ```sh
  cargo fmt --all --check
  cargo clippy -p copperline-libretro --all-targets --locked -- -D warnings
  cargo test -p copperline-libretro --locked
  python3 tools/check-libretro.py
  python3 tools/check-libretro-netplay.py   # requires RetroArch; xvfb-run on headless Linux
  ```

- **Browser & Web Player Kit:** `node tools/check-web-kit.mjs` and
  `node tools/check-web-kit-browser.mjs` verify packed single-HTML web bundles
  and asset integrity; `tools/check-web-netplay*.mjs` run Playwright netplay
  checks.
- **WASI benchmarking:** Build `copperline-bench` for `wasm32-wasip1` and run
  under `wasmtime` via `tools/wasi-bench.mjs` to profile WebAssembly core
  throughput without browser overhead:

  ```sh
  rustup target add wasm32-wasip1
  cargo build --release --no-default-features --features bench-bin \
    --target wasm32-wasip1 --bin copperline-bench
  node tools/wasi-bench.mjs
  ```

(internal-diagnostics)=
## Internal subsystem diagnostic variables (`COPPERLINE_DIAG_*`)

These environment variables log low-level chipset, CPU, bus, and peripheral
internals for emulator development. All `COPPERLINE_*` variables are snapshotted
once at startup via `src/envcfg.rs`.

```{warning}
**Numeric bases differ from the debugger:**
`COPPERLINE_DIAG_CPU_BUS_ADDR`, `COPPERLINE_DIAG_CPU_SYNC_PC`,
`COPPERLINE_DIAG_CAPROW`, and `COPPERLINE_DIAG_PALETTE_ROW` parse **decimal
unless prefixed with `0x`** (write `0xDFF00E`, not `DFF00E` or `$DFF00E`);
unparseable entries are silently dropped and an empty filter matches
everything. Conversely, `COPPERLINE_DUMP_BLITMEM`'s `START` and `END` expect
**bare hex with no prefix** (prefixed values parse as `0`).
```

| Variable | Description |
|---|---|
| `COPPERLINE_DIAG_SLOTMAP` | Dumps the per-colour-clock chip-bus owner map for one frame; `COPPERLINE_DIAG_SLOTMAP_AT=SECS` selects the frame and `COPPERLINE_DIAG_SLOTMAP_RANGE=V0:V1` (decimal) selects lines (default 138–198) |
| `COPPERLINE_DIAG_BLT_SLOTS` | Detailed blitter pipeline slot and bus ownership trace (stderr) |
| `COPPERLINE_DIAG_IPL` | Per-frame split of CPU cycles between main code and interrupt handlers |
| `COPPERLINE_DIAG_PCSAMPLE` | Logs PC and SR every 50 frames to locate CPU hotspots |
| `COPPERLINE_DIAG_PCHIST` | Instruction histogram over a 4 s window (default start 38 s; override with `COPPERLINE_DIAG_PCHIST_START=SECS`) |
| `COPPERLINE_DIAG_COPLEN=SECS` | Measures Copper list length once at `SECS` (default 52 s) |
| `COPPERLINE_DIAG_COP_WRITES` | Logs exact landing colour clock for every Copper MOVE |
| `COPPERLINE_DIAG_CPU_BUS` | Logs CPU chip-bus requests, grants, and waits (`COPPERLINE_DIAG_CPU_BUS_ADDR=ADDR[,LO:HI...]`) |
| `COPPERLINE_DIAG_CPU_READS` / `COPPERLINE_DIAG_CPU_WRITES` | Logs CPU custom-register reads/writes with bus slot and beam position |
| `COPPERLINE_DIAG_CPU_SYNC` | CPU internal cycle trace at sync points (`COPPERLINE_DIAG_CPU_SYNC_PC=PC[,LO:HI...]`) |
| `COPPERLINE_DIAG_CCK` | Compares CPU slice clocks against beam advance |
| `COPPERLINE_DIAG_VBI` | Logs time and beam position of each vertical-blank interrupt |
| `COPPERLINE_DIAG_DISPLAY` / `COPPERLINE_DIAG_BPLPT` / `COPPERLINE_DIAG_AUTOCROP` | Display register changes, bitplane pointer low-word writes, and autocrop rects |
| `COPPERLINE_DIAG_CAPROW[=all\|V\|START:END]` | Per-line bitplane capture state at DDF start |
| `COPPERLINE_DIAG_PALETTE_ROW[=all\|V\|START:END]` / `COPPERLINE_DIAG_PALSTORE` | Beam-timed `COLORxx` and `BPLCON3` writes |
| `COPPERLINE_DIAG_HAM_PIXELS` / `MANUAL_BPL_PIXELS` / `FRAME_PIXELS` | Pixel samplers (`=BEAM_Y,X_START,X_STOP[,STEP]`) |
| `COPPERLINE_DIAG_SPRITES` / `SPRCAP` / `MANUAL_SPRITES` / `SPRITE_PIXELS` | Sprite DMA state (`SPRITES` logs a fixed 44.44–44.52 s window from an earlier investigation), captured lines, manual replay, and non-transparent pixel samples |
| `COPPERLINE_DIAG_BLITREGS[=START[:END]]` | Full blitter register dump at `BLTSIZE`/`BLTSIZH` starts (`=1` starts at 1.0 s; empty = from 0.0 s) |
| `COPPERLINE_TRACE_BLITTER=PATH` | JSON-lines trace of blit starts, completions, and `DMACONR` polls |
| `COPPERLINE_DIAG_POLLSTATS` | Most-read CIA and custom registers on screenshots/dumps |
| `COPPERLINE_DIAG_DISK` / `FLUXBRIDGE` / `STEP` | Floppy DMA transitions, FluxBridge metrics, and step intervals |
| `COPPERLINE_DIAG_HDTIMING` | Hard-drive mechanics per-command timing ([Drive timing](../guide/configuration.md#drive-timing)) |
| `COPPERLINE_DIAG_AUDIO_NOTES` | Paula channel note on/off transitions |
| `COPPERLINE_DIAG_CRASH` | CPU empty-RAM execution and low-memory write context |
| `COPPERLINE_DIAG_GAYLE` / `CDTV` / `A2091` / `A4091` / `LIDE` / `SF2000SD` / `PICASSO` | Storage, CDTV, and RTG register/command traces |
| `COPPERLINE_DIAG_TOASTER=1\|fields\|perf` / `COPPERLINE_DIAG_FLYER` | Video Toaster 4000 video-slot and Video Flyer command traces |
| `COPPERLINE_DIAG_GAMEPAD` / `COPPERLINE_DIAG_CURSOR` | Host gamepad connection/mapping and cursor diagnostics |
| `COPPERLINE_DUMP_BLITMEM=LO:HI:START:END` | Dumps chip RAM `START`–`END` (bare hex) on blit starts between `LO` and `HI` s into `COPPERLINE_DUMP_BLITMEM_DIR` |
| `COPPERLINE_DUMP_BUS_ACCOUNTING` | Per-frame chip-bus slot accounting summary |
| `COPPERLINE_DUMP_RENDER_META` | Render metadata per `--dump-frames` output (`_VERBOSE` adds render-event list) |
| `COPPERLINE_SHOT_RAW=1` | Save screenshots/frame dumps as the raw 716×570 woven framebuffer |

Additional subsystem profiling/debug variables (`COPPERLINE_MIDI_DEBUG`,
`COPPERLINE_MT32_DEBUG`, `COPPERLINE_SAMPLER_DEBUG`, `COPPERLINE_NETPLAY_DEBUG`,
`COPPERLINE_AUDIO_PROFILE`, `COPPERLINE_PRESENT_PROFILE`,
`COPPERLINE_REAL_PACING_PROFILE`, `COPPERLINE_TRACE_DISPLAY_PLAN`) are read
through `src/envcfg.rs`.
