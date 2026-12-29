# Measuring performance

Performance depends on the guest workload, memory placement, CPU model,
execution mode and host. Measure real applications and sustained audio/video
alongside synthetic CPU loops. Keep fixed-clock and paced-fastest results
separate: fixed mode is deterministic, while fastest mode changes guest
throughput with host load.
See [CPU execution](cpu.md#jit-fastest-speed) and
[pacing](timing.md#jit-fastest-pacing) for the scheduling model.

## Establish a comparison

Build both revisions with the same Rust toolchain, target, features and release
profile. Preserve each binary, its source revision, dependency revision and
SHA-256 before starting. Record the host CPU, operating system, power mode and
any enforced frequency limit; a CPU's model string is not a frequency cap.

Alternate baseline and candidate runs, with no compiler or competing benchmark
running on the host. Preserve guest inputs and timestamps. Use several trials
and report medians together with the individual measurements. A single fast
sample, synthetic MIPS result or different host does not establish an
application improvement or parity with another emulator.

Use `--factory` or an explicit configuration so a saved launcher default cannot
change the machine. Pin the RTC with `--rtc-time` and `--rtc-frozen` when guest
software reads it. Keep the ROM, media, memory layout and cache settings equal
between revisions. ROMs, disk images and third-party executables remain local
assets.

## CI AROS performance gate

The `Performance` workflow runs `AROS performance gate` on every PR and on
pushes to `main`, with no path filter. It compares `copperline-bench`
executables built using the same stable Rust toolchain, `--release --locked
--no-default-features --features bench-bin`: once from the full commit SHA in
`tools/performance/baseline.json`, and once from the candidate (the PR merge
commit on a PR). This pins a cumulative comparison point before Bus or
workspace refactoring. It does not move to each PR's parent automatically.
Require **AROS performance gate** in the protected branches' rules to make
the check a mandatory merge gate; adding the workflow does not change those
repository settings.

The baseline cache holds only the executable, keyed by its source SHA,
the complete `rustc -Vv` output and workflow hash, runner OS/architecture
and Ubuntu image family. Workflow changes invalidate the build recipe too.
An exact hit skips baseline compilation; a miss builds it with the same
command. There are no fallback keys. Only pushes to `main` save
shared baseline caches; PRs restore them without saving merge-ref copies.
The candidate is always built. Cache key/hit records accompany the binary
hash and source/toolchain provenance in the performance artifact.

The tracked TOML files specify PAL A500 (68000, 512 KiB chip and slow RAM)
and A1200 (68EC020, 2 MiB chip RAM) cold boots with empty drives. Both use
fixed CPU clocks, interpreter execution, zeroed RAM and a frozen RTC. The
same explicitly named AROS ROM pair is used for both revisions, with its
SHA-256 hashes pinned in the policy. Each machine runs for 30 emulated
seconds both core-only and with CPU rendering, post-processing and
deinterlacing. This covers common CPU/bus/chipset/render paths without
proprietary assets. It does not cover native JIT throughput, disk-heavy
applications, live audio, GPU presentation or every expansion board.

Both compilations finish before timing starts. Each of the four cases gets
one discarded warmup per binary, then five baseline/candidate pairs on the
same runner, reversing order every pair. The gate compares the median of
the paired wall-time-per-emulated-frame ratios and fails above a 10%
slowdown. Improvements in one case cannot offset a regression in another.
The threshold allows some shared-host jitter; absolute milliseconds from
different hosts or workflow runs are not compared.

Missing or malformed output, non-zero exit, a 120-second sample timeout,
incomplete emulated time, or mismatched emulated frame counts/presented
counts/render checksums fails the case. A median absolute deviation above
5% of the median paired ratio also fails, reporting unstable timing instead
of claiming success. This measures noise in the value used for the verdict;
host drift shared by both sides of each pair cancels instead of failing a
comparison with identical ratios. No outlier is removed and no fast retry
is selected. Each binary must repeat its exact emulated stopping time,
frame counts and render checksum across its own warmup and measured trials.

The benchmark checks the target time after each `step_frame` call, which
ends when the CPU exhausts its cycle budget. An instruction timing change
can move that boundary within a PAL frame. Across builds, the gate accepts
a difference of less than 20 ms in the reported emulated time if the
completed and presented frame counts and the render checksum match.
Both builds must still reach the requested duration. A difference of
20 ms or more counts as a changed workload.

The benchmark's existing checksum is a coarse presentation check, not an
image comparison: keep the golden-render and functional suites required
alongside this check. The benchmark's frame-time sample count can exceed
the emulated frame count because a core step may stop at an internal
boundary; throughput uses elapsed wall time and retired emulated frames.

The job summary lists each median, paired percentage change, difference
in emulated time (candidate minus baseline) and result.
When the two internally repeatable workloads differ, the case fails with
**workload changed, baseline refresh needed**. Its medians, paired ratios
and noise measurement are retained in `report.json`, and the summary
marks the percentage change as informational. These numbers describe the
change but cannot establish equal-work performance parity.

The `aros-performance` artifact retains raw warmup/trial logs, all paired
measurements in `report.json`, configuration/ROM/binary hashes, source SHAs,
lockfile hashes, toolchain and host details for 14 days, including failures.
Review these before rerunning a noisy job. A stalled job is bounded to
30 minutes. The Python gate tests explicitly exercise slower candidates,
missing output, timeouts, workload mismatches and unstable samples.

To reproduce locally, first build and preserve the baseline binary in a
separate checkout of the pinned revision, then build the candidate with
the same command, toolchain and target. Print the required baseline SHA
with `python3 tools/check-performance.py --print-baseline`. With no builds
or competing workloads running, invoke:

```sh
python3 tools/check-performance.py \
  --baseline-binary /path/to/baseline/target/release/copperline-bench \
  --candidate-binary target/release/copperline-bench
```

Results go to `target/performance-gate/` (`--output` selects another
directory). The harness strips inherited `COPPERLINE_*` settings, passes
explicit absolute config/ROM paths, and gives each process a fresh working
directory, so local diagnostics, assets and saved launcher defaults cannot
alter the workload. Run its asset-free supervision tests with:

```sh
python3 -m unittest discover -s tools/tests -p test_performance.py -v
```

Update the baseline SHA, ROM hashes or workloads only in an explicit,
reviewed change. Preserve the old and proposed baseline comparisons and
explain any intended emulation or workload changes. Do not refresh the
baseline merely to make a slowdown pass, or copy a developer machine's
absolute timings into the policy. The 10% limit and 5% noise threshold
should be revisited with retained hosted-run evidence if runner variance
changes.

For an intended timing or rendering correction that changes the workload
signature, keep the old baseline during review so the correction's own
cost remains visible. Attach its failed performance artifact and the
functional/golden evidence explaining the intended signature change. If
branch rules require this check, a maintainer can record and approve an
override for that specific PR under the repository's protection policy.
After merging the correction, refresh the pin to its immutable merged
commit in a separate reviewed PR and rerun the gate. Preserve the original
comparison alongside the refresh. Pointing the fix's own PR at itself
would hide the performance effect that required the refresh.

## Profile-guided release builds

The Linux, macOS and Windows release packages use profile-guided
optimisation (PGO). `tools/pgo-build.sh` builds an instrumented emulator
(`-Cprofile-generate`), runs the training set and builds the release
binaries with the merged profile (`-Cprofile-use`). The
[getting-started guide](../guide/getting-started.md#profile-guided-builds)
has the command; `RELEASE.md` lists which packages use it, which workflow
runs take that path, and what has not been run yet.

PGO suits this program. The precise core's host time is spread thinly
across the chip-bus code, with no line above about 1%, so there is no hot
loop to tune by hand. What a profile gives the compiler is which branch of
each of those many small decisions is the usual one, which callee is worth
inlining into which caller, and which blocks to keep out of the way.

### The training set

The profile has to come from runs a hosted runner can make, and ROMs and
disk images are never committed, so `tools/pgo-train.sh` uses only files in
the repository:

- A 20 second cold boot of the bundled AROS ROM on each machine profile
  that can boot it (A500, A500 Plus, A600, A1200, A2000, A3000, A4000,
  CDTV, CD32), an NTSC A500, and an A1200 with a 68040 and fast RAM under
  the JIT. This is the varied 68k code.
- A selection of the `timing-test` probes on an OCS A500 or an AGA A1200,
  some again under the JIT. An AROS boot screen leaves most of the chipset
  idle; a probe holds one piece of it busy: blitter copy, fill and line
  modes, Copper colour changes, sprites, audio DMA, HAM, dual playfield,
  interlace, eight-plane and wide-fetch AGA displays.
- `guest/osbench`, compiled C started with `--run` under AROS on an A1200
  with fast RAM, under the JIT and on the precise 68EC020. Nothing else in
  the set runs compiled code from fast RAM under the JIT.

Every run renders its frames and mixes audio into a WAV file, so the
renderer and the mixer are in the profile. A run that fails stops the
build.

On Windows ARM64 each workload writes its own `.profraw` file. In the
[ARM64 diagnostic run](https://github.com/CopperlineHQ/Copperline/actions/runs/49018896646/job/150775518558)
the second of two serial boots sharing a file crashed after writing its
screenshot. All 50 workloads finished with separate files, but
`llvm-profdata` rejected their symbol names. This matches
[rust-lang/rust#156675](https://github.com/rust-lang/rust/issues/156675).
On Windows ARM64, Rust's bundled `rust-lld` now links the instrumented
executable. In the [next run](https://github.com/CopperlineHQ/Copperline/actions/runs/49032728041/job/150820330731)
`llvm-profdata` merged all 50 profiles and the final build succeeded with
the default MSVC linker. Other targets share a pool of up to eight files
to save disk space.

The instrumented binary runs at about the speed of the machine it emulates
(a plain release build is several times faster), which is what bounds the
set: 50 runs that take about four minutes, four at a time, on the machine
measured below, and just under nine on a hosted Linux runner. The
instrumented build takes one and a half to two times as long as a plain
release build (28 minutes on that runner, where a plain build takes 15)
and the final build a little longer than a plain one, so the whole script
costs about three plain builds.

The final build is longer than a plain one because it links its binaries
two at a time. Under fat LTO each binary's link loads the whole library:
about 8 GB for the emulator and nearly as much for the smallest tool. With
four linking at once a plain build peaks at 17 GB and a profile-guided one
at 21 GB, and a hosted Linux runner has 16 GB and 4 GB of swap: the plain
build fits and the profile-guided one was killed. Two at a time peak at
15 GB, measured inside a 16 GB limit. `PGO_LINK_JOBS` sets how many link
together.

The profile is merged with `llvm-profdata merge --sparse`, which leaves out
functions that never ran. Given a record of all-zero counts, the compiler
marks the function cold: optimised for size and placed out of line. The
training set cannot reach every expansion board, codec and CPU model, and
code it misses should be built as a plain release build builds it, not
worse. Of the 128,000 functions in the instrumented binary the training
set runs about 3,100. Keeping the other records was measured to be worth
0.3% of host cycles on the runs below, which does not pay for making every
untrained path slower. Blocks that never ran inside a function that did are
still laid out as cold.

### What it buys

Host cycles in user mode for a deterministic run of a real title, against
a plain release build of the same source. No title is in the training set.
The last column is the same build trained instead on three of these titles
(State of the Art for 40 seconds, Inside the Machine under the JIT for 20,
Hamazing for 40): the profile a maintainer holding the disks could make and
a hosted runner cannot.

| Run | Plain, 10^9 cycles | Shipped profile | Profile from titles |
|---|---|---|---|
| State of the Art, A500, core only | 85.3 | -24.7% | -27.2% (trained on it) |
| State of the Art, A500, rendered | 105.2 | -22.3% | -24.0% (trained on it) |
| Hamazing, A1200, rendered | 104.7 | -23.7% | -27.0% (trained on it) |
| Inside the Machine, A1200 68040 at 100 MHz, JIT, core only | 129.6 | -13.7% | -26.6% (trained on it) |
| Frontier loading, A1200 68040 at 25 MHz, core only | 26.1 | -25.6% | -25.1% |
| Frontier loading, same machine, rendered | 27.0 | -25.0% | -24.5% |
| Turrican flight-sequence test disk, in game, A1200 68040 at 100 MHz, JIT, core only | 40.1 | -25.5% | -22.7% |
| The same disk, in game, A500, rendered | 85.2 | -10.0% | -12.9% |
| Geometric mean | | -21.5% | -23.9% |

Measured on 2026-11-29 at `main` 44cfd122 with rustc 1.98.1 (LLVM 22.1.8)
on a Core Ultra 5 125H under Fedora, one run at a time pinned to one
P-core, two passes with the builds interleaved, the lower count of the two
taken. The two passes of a build agreed within 1.1%, apart from one sample
that another job on the machine disturbed. Both builds ran the same
emulated work in the JIT rows (equal frame and slice counts). Retired
instructions fell by 8% to 25%, less than cycles: much of the gain is
layout, not fewer instructions.

What the table says:

- On the four runs neither profile was trained on, the two profiles do
  equally well (geometric means of -21.8% and -21.4%). The asset-free
  training set is not costing anything that shows up on an unseen title.
- A profile is 2 to 3 points better on a title it was trained on. Inside the
  Machine is the exception at 13 points, and it is memorisation: 72% of
  that run's host time is in two functions (`step_slice_jit` and the m68k
  core's `execute_physical_mem_op`) executing a pair of two-instruction
  poll loops, and a profile from that title arranges those functions
  around those loops.
- The in-game scene on the A500 gains least, about 10% under either
  profile.

Three variants of the training set priced each part of it, as geometric
means over the same eight runs: the AROS boots alone give -18.9%; the
shipped set gives -21.5%; every probe on three machines (287 runs, over
six times the CPU time) gives -22.9%. Merging the shipped set's profile
without `--sparse` gives -21.8%.

The gain is not particular to Linux. On macOS the same script, training
set and eight runs give a geometric mean of -28.1% on an Apple M5 with
rustc 1.96.0 (between -4% for Inside the Machine and -38% for Frontier)
and -21.5% on an Intel Core i5-1038NG7 with rustc 1.99.1; the Intel build
predates the switch to `--sparse`. On the M5 the script took 24 minutes
where a plain build of the same three binaries took 9.5, and its largest
process was no larger than the plain build's (10.5 GB resident in both).
The x86-64 slice builds the same way on Apple Silicon, cross-compiled with
the instrumented binary training under Rosetta: 26 minutes on the M5,
about three of them training. Neither Windows build has been benchmarked.

### The browser bundle

The bundle published at copperline.dev/try is profiled too, by its own
script, `tools/pgo-build-web.sh`. A desktop profile cannot be reused: the
function names in a profile carry a hash that includes the target. Rust also
has no profiling runtime for `wasm32-unknown-unknown`, which has no files to
write a profile to, so three pieces stand in for it:

- `tools/pgo-web-runtime.rs`, linked into the instrumented bundle only,
  reports where the linker put the counters.
- `tools/pgo-train-web.mjs` runs that bundle under Node, copies the counters
  out of its memory after each workload and writes them in LLVM's raw profile
  format. The format changes between LLVM releases. The script knows
  version 10 (LLVM 22) and version 11 (LLVM 23), and stops with an error on
  any other.
- Value profiling is off, so the profile has block counts but no
  indirect-call targets or copy sizes.

The training set is the desktop one cut to what a page can run: AROS boots on
the models the page offers, and the same probes on an A500 or an A1200, 35
runs in all, stepped one animation frame at a time. There is no JIT in the
browser and no `--run`.

Safari needs one more thing. Its JavaScriptCore engine never gives a function
past about 100 KB its top compiler tier, and `wasm-opt -O3` inlines a
function with a single caller whatever its size. That put the renderer over
the limit in a plain bundle, and `M68kMachine::step_slice` and the m68k
crate's `dispatch_instruction` over it in a profiled one, which lost most of
the gain there. `--one-caller-inline-max-function-size=500` keeps all three
under. `step_slice` is the closest, at 94 KB: if Safari falls behind Chrome
again, look at the function sizes first.

Milliseconds per emulated frame, core and rendering together, for titles that
are not in the training set. "Capped" is a plain build with the `wasm-opt`
limit alone.

| Run | V8 plain | Capped | Profiled, capped | JSC plain | Capped | Profiled, capped |
|---|---|---|---|---|---|---|
| State of the Art, A500 | 5.76 | -2.3% | -30.9% | 6.50 | -15.6% | -37.0% |
| Turrican flight-sequence test disk, A500 | 4.68 | -2.0% | -26.8% | 5.60 | -23.6% | -38.7% |
| Pinball Dreams, A500 | 5.23 | -3.6% | -38.2% | 5.54 | -9.4% | -37.7% |
| Hamazing, A1200 | 9.25 | -1.3% | -26.4% | 9.72 | -11.4% | -29.8% |
| Frontier, A1200 | 4.42 | -2.2% | -30.7% | 4.67 | -9.2% | -31.6% |
| Eon, A1200 | 7.87 | -0.5% | -23.8% | 8.54 | -13.2% | -30.3% |
| Geometric mean | | -2.0% | -29.6% | | -13.9% | -34.3% |

Measured on 2026-12-29 at `main` 51bd5d6a with rustc 1.96.0 (LLVM 22.1.2) and
binaryen 134 on an Apple M5: the least of three interleaved passes, timed by
the bundle's own `last_run_core_ms` and `last_run_render_ms` after the boot.
V8 is Node 26's and JSC is the `jsc` shell of macOS 27.4. Neither a phone nor
Firefox has been measured. Every presented frame and all the audio of the six
runs hashed the same from the plain and the profiled bundle under V8.

The compressed bundle grows by 6%, from 3.05 MB to 3.24 MB. The script takes
about 8 minutes on the M5, where a plain build takes 4, and peaks at 7.5 GB.

### Checking that nothing emulated changed

The core is deterministic, so a PGO build and a plain build of the same
source must produce the same machine state. The check is to run both to
the same emulated instant with `--save-state-after` and
`--dump-frames`, then compare:

```sh
python3 tools/compare-states.py plain.clstate pgo.clstate   # exit status 0
diff -rq plain-frames pgo-frames                            # no output
```

Two such states are not byte-identical: the clear-text `META` chunk holds
the host time the state was written, `saved_at_unix`. Counting the bytes
`cmp` reports is not a check, because one differing byte could as well be
machine state when both saves fall in the same second, and the time itself
differs in several bytes across a carry. `tools/compare-states.py` removes
that one value and compares everything else, lengths included: the header,
the machine descriptor, the rest of the metadata and the compressed machine
body. It prints which part differs and where.

Give both runs the same paths, because a state records the path of an
inserted disk image, and boot without `--run` or a `[[filesys]]` mount,
which put host paths and file times into guest memory. When a run under
the JIT differs, compare the plain build with itself on an idle machine
before blaming the profile; the frame and slice counts in each run's
`emu stats` log line say whether two runs took the same path.

For the build measured above the comparison was made on eight runs: State
of the Art and the flight sequence on the A500, Hamazing, Frontier, Inside
the Machine and the flight sequence under the JIT, and AROS boots on an
A500 and an A1200. Every state matched the plain build's, and all four
dumped frames of each run were byte-identical. The six title runs were
compared the same way between the plain and PGO arm64 builds the script
made on macOS, with the same result.

### Measuring it again

Repeat the measurement when the training set, the Rust toolchain's LLVM or
a large part of the core changes. Build the plain binary and the PGO binary
from the same revision with the same toolchain, then, on an idle machine
and one pinned core, count host cycles and retired instructions over the
same deterministic run of each:

```sh
taskset -c 2 perf stat -x, -e cycles:u,instructions:u -- \
  ./copperline --config machine.toml KICK.ROM disk.adf --noaudio \
  --benchmark-until 60
```

On a hybrid Intel CPU pin to a P-core and name its counters
(`cpu_core/cycles/u`, `cpu_core/instructions/u`); the plain event names
split across core types there. macOS has no `perf`: `/usr/bin/time -l`
prints instructions retired and cycles elapsed for the process.

`--benchmark-until` times the core alone; use `--screenshot-after` instead
to include rendering. Instruction counts repeat to four digits or better
and show what the compiler did; cycles show what it was worth, and move by
tens of percent when another job lands on the same physical core, so take
several passes and discard a pass that disagrees with the rest. For a run
under the JIT, check that both builds log the same frame and slice counts
in `emu stats`, so that they did the same work. Use titles
the training set has never seen, which with an asset-free training set is
every real title. The CI AROS performance gate described above compares
plain release builds and does not see the profile.

## Application throughput

An archive compressor exercises CPU-local loops, OS calls and storage. For an
LhA workload, use A1200, 68040 at 25 MHz, 8 MiB fast RAM, Kickstart 3.1, JIT,
no audio, and a mounted empty read-only ENV volume. The [direct execution
guide](../guide/run.md) describes executable and volume setup. Use the same
`lha_68040` binary for every run.

Generate a deterministic input file:

```python
from pathlib import Path

text = ''.join(
    f'{i:08x} Copperline Motorola 68040 chipset scheduling and direct memory throughput {i*i:016x}\n'
    for i in range(45_000)
)
Path('input.txt').write_bytes(text.encode('ascii'))
```

The input contains 4,500,000 bytes and has SHA-256
`44521e57d459ef06a6714c2ec4bc19bc8b82cb209c1d7d83eda7b13cdc6d99b2`.
Preserve its modification time and use a fresh output directory for each trial.
Launch with `--run lha_68040 --run-args "-q a archive.lha input.txt"
--exit-on-return`, a frozen RTC at `2005-03-18 01:58:29`, and the chosen
`--cpu-speed fixed` or `--cpu-speed fastest` setting.

Set `COPPERLINE_HEADLESS_PACED=1` to exercise the same pacing policy as an
interactive session. Record host elapsed time and guest elapsed time: wall time
includes boot and compression, and guest time reveals a machine falling behind
real time. Require exit status zero and extract every output archive to verify
that its contents hash to the original input. Throughput without correct output
is not an accepted result.

### A build tool's mix (`osbench`)

A build run inside AmigaOS is mostly not a CPU loop: it is short stretches
of compiled code between exec and dos.library calls, small-file traffic and
process launches. `guest/osbench` produces that mix in five phases that can
be run one at a time (its README has the command line and the machine, an
A3000 with Kickstart 3.x and a `copperhf` hardfile it formats itself):
compiled C in fast RAM, exec allocator calls, small files on FFS, and
launches of a command loaded from the volume. It reports the emulated time
each phase took.

Read two numbers from every run, because they bind in different modes. The
process's CPU time is the host cost of the work, which is what limits a
high fixed `clock_mhz` once the host is saturated. The emulated time is
what a session that keeps real time waits for, and at a high clock it is
almost all shared-bus time: chip-RAM reads of `AbsExecBase`, INTENA writes
from `Disable` and `Enable`, CIA and board register accesses. A change can
move either without the other, so report both, per phase, with a bare
format-only run subtracted for the boot.

Things this workload has shown, worth checking again after changes to the
batch path:

- OS code ends a batch every few dozen instructions, so anything done per
  batch start costs like something done per instruction.
- Code that executes in place from an expansion board's ROM is a device
  access per opcode word unless the board declares the ROM plain
  ([the batch execution mode](cpu.md#the-batch-jit-execution-mode)).
- A device register that takes one access per word of data ends a batch per
  word. That was a quarter of the host cost of file work on an A1200 IDE
  hardfile (`DH0: Ff 8`) before the words of a data block shared one.
- Compiled C spends most of its host time in the core's decoded loop, not
  in compiled traces, and about one instruction in eight reaches `CpuBus`
  through the full dispatcher.
- `speed = "fastest"` finishes a fixed amount of work later than a high
  fixed clock run flat out: it holds the machine at real time and leaves
  the host headroom, where an overloaded fixed clock simply lets emulated
  time fall behind. Use a fixed clock to finish a batch job soonest and
  `fastest` to keep the machine responsive while it runs.

## Audio, DMA and rendering

Use a sustained Paula/DMA/rendering workload as well as the CPU-heavy program.
One reproducible example is State of the Art with an A500-shaped machine, 68020
at 14.18 MHz, 512 KiB chip RAM, 512 KiB slow RAM, 8 MiB fast RAM, Kickstart 1.3,
JIT and the disk in DF0. Run with live `--audio` and capture frames at 30, 60 and
90 guest seconds. Enable `COPPERLINE_HEADLESS_PACED=1`,
`COPPERLINE_REAL_PACING_PROFILE=1` and `COPPERLINE_AUDIO_PROFILE=1`.

Report host time for the full guest interval, audio underruns during startup
and steady playback, and screenshots showing that the guest kept progressing.
Count only `audio profile: queue_depth=` records: their underrun counter records
failed reads, not every silent frame while the backend refills. Capture a WAV
separately when checking that the guest actually generated audio. A paced
headless audio run does not validate the window/GPU presentation path.

Use golden-render tests and fresh-machine save/restore comparisons to check
correctness independently of speed. Fastest-mode captures need not be
byte-identical because guest throughput is host-dependent.

## Synthetic loops and profiles

The diagnostic example separates paced throughput, local-memory placement,
chipset cost and bare-core overhead:

```sh
cargo build --release --locked --no-default-features --features frontend,cpu-jit \
  --example jit_throughput
./target/release/examples/jit_throughput 3 paced
./target/release/examples/jit_throughput 3 mem
```

Report instructions per host second for paced tests; instructions per guest
second alone can hide failure to sustain real time. Warm the JIT before timing,
and retain CPU/cache/memory placement details when comparing bare-core loops.

Profile the same workload interval in both binaries. A saved state can skip
boot and loading, but use a matching state for each machine configuration and
record its provenance. Keep profiles separate from timed trials because sampling
adds overhead. Attribute an improvement only after repeating the application
and correctness checks; reducing setup work must preserve device deadlines,
interrupt recognition, cache coherence and fresh-machine restore behaviour.
