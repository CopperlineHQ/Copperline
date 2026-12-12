#!/usr/bin/env bash
# Run the training workloads for a profile-guided (PGO) release build.
#
# usage: tools/pgo-train.sh COPPERLINE_BINARY [PROFILE_DIR]
#
# COPPERLINE_BINARY is a copperline built with -Cprofile-generate. Each run
# below adds its execution counts to the raw profile that build writes (to
# the directory given to -Cprofile-generate, or wherever LLVM_PROFILE_FILE
# points). With PROFILE_DIR, write a separate raw profile for each workload
# in that directory. tools/pgo-build.sh calls this between its two builds; see
# docs/internals/jit-performance.md ("Profile-guided release builds").
#
# Everything here boots from files in this repository: the bundled AROS ROM,
# the timing-test probe programs and one guest test program. No Kickstart
# ROM or disk image is needed, so the release workflows can run it.
#
# The workloads:
#   1. A cold boot of the AROS ROM on each stock machine profile, and once
#      more on an accelerated A1200 under the JIT. This is the varied 68k
#      code: ROM decompression, memory tests, library initialisation.
#   2. A selection of the timing-test probes, each booted on the machine it
#      was written for (an OCS A500 or an AGA A1200) and some again under
#      the JIT. A probe takes over the machine and holds one piece of the
#      chipset busy, which an AROS boot screen does not: the blitter's
#      copy, fill and line modes, Copper-driven colour changes, sprites,
#      audio DMA, HAM, dual playfield, interlace, the AGA fetch modes and
#      eight bitplanes.
#   3. guest/osbench, a compiled C program (tokenising, hashing, a CRC, a
#      recursive walk, then exec allocator calls), started under AROS with
#      --run on an A1200 with fast RAM: once under the JIT, which compiles
#      it to native code, and once on the precise 68EC020. Nothing above
#      runs compiled code from fast RAM, which is where an accelerated
#      machine spends its time.
#
# Every run renders each frame (--screenshot-after) and mixes audio in
# emulated time (--audio-wav), so the renderer and the mixer are profiled
# as well as the core. A run that fails stops the build: a training run
# doubles as a smoke test of the instrumented binary.
#
# The instrumented binary runs at roughly the speed of the machine it
# emulates, so this list is a budget, not a sweep: it is what bought the
# measured gain in docs/internals/jit-performance.md. Code that no run here
# reaches is still built at full optimisation (the merged profile leaves
# unexecuted functions out); it just gets nothing from the profile. Add a
# run when a subsystem none of these touch turns up as a host-time cost,
# and measure again.
#
# Runs under bash on Linux and macOS, and under Git Bash on Windows.
#
# Environment:
#   PGO_TRAIN_JOBS   runs to keep going at once (default: the CPU count)
#   PGO_TRAIN_WORK   directory to keep each invocation's logs, screenshots
#                    and configurations in, one fresh subdirectory per
#                    invocation (default: a temporary directory, removed
#                    afterwards)
set -euo pipefail

if [ $# -lt 1 ] || [ $# -gt 2 ]; then
  echo "usage: $0 COPPERLINE_BINARY [PROFILE_DIR]" >&2
  exit 2
fi

# Under Git Bash on Windows the emulator is a native program: where bash
# says /d/x/y it needs D:/x/y, in its arguments and in the configuration
# files written below. Bash there takes that form too, so the two roots
# every path here is built from are converted once. Elsewhere there is no
# cygpath and the path is returned as it came.
native_path() {
  if command -v cygpath >/dev/null 2>&1; then
    cygpath -m "$1"
  else
    printf '%s\n' "$1"
  fi
}
if command -v cygpath >/dev/null 2>&1; then
  # Every path handed to the emulator is already in its own form; keep the
  # MSYS runtime from guessing at arguments that only look like paths.
  export MSYS2_ARG_CONV_EXCL='*' MSYS_NO_PATHCONV=1
fi

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(native_path "$(cd "$here/.." && pwd)")"
bin="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
if [ ! -x "$bin" ]; then
  echo "error: $bin is not an executable" >&2
  exit 1
fi
profile_dir=""
if [ $# -eq 2 ]; then
  mkdir -p "$2"
  profile_dir="$(cd "$2" && native_path "$PWD")"
fi

jobs_max="${PGO_TRAIN_JOBS:-$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo "${NUMBER_OF_PROCESSORS:-2}")}"

# A fresh directory for every invocation, so that a screenshot, a guest log
# or a failure marker left by an earlier one can never stand in for this
# one's.
if [ -n "${PGO_TRAIN_WORK:-}" ]; then
  mkdir -p "$PGO_TRAIN_WORK"
  work="$(native_path "$(mktemp -d "$(cd "$PGO_TRAIN_WORK" && pwd)/run.XXXXXX")")"
  echo "==> PGO training: keeping this run's files in $work"
else
  work="$(native_path "$(mktemp -d "${TMPDIR:-/tmp}/copperline-pgo-train.XXXXXX")")"
  trap 'rm -rf "$work"' EXIT
fi

# The machine must be the one named below, not a developer's: drop inherited
# COPPERLINE_* settings (debugger knobs, asset overrides), then point the
# binary at this checkout's AROS ROM so it is found whatever directory the
# binary sits in.
for var in $(env | sed -n 's/^\(COPPERLINE_[A-Za-z0-9_]*\)=.*/\1/p'); do
  unset "$var"
done
export COPPERLINE_AROS_DIR="$repo_root/assets/aros"
export RUST_LOG="${RUST_LOG:-warn}"

# train NAME SECONDS ARGS...: run the binary for SECONDS of emulated time in
# the background, waiting first for a free slot.
train() {
  local name="$1" seconds="$2"
  shift 2
  while [ "$(jobs -rp | wc -l)" -ge "$jobs_max" ]; do
    sleep 0.2
  done
  (
    cd "$work"
    if [ -n "$profile_dir" ]; then
      export LLVM_PROFILE_FILE="$profile_dir/$name.profraw"
    fi
    status=0
    "$bin" "$@" --audio-wav "$name.wav" \
      --screenshot-after "$seconds" "$name.png" >"$name.log" 2>&1 </dev/null || status=$?
    if [ "$status" -ne 0 ]; then
      echo "emulator exited with status $status" >>"$name.log"
      if [ -s "$name.png" ]; then
        echo "screenshot was written before exit" >>"$name.log"
      fi
    elif [ ! -s "$name.png" ]; then
      echo "missing screenshot: $name.png" >>"$name.log"
    elif [ -n "$profile_dir" ] && [ ! -s "$LLVM_PROFILE_FILE" ]; then
      echo "missing profile: $LLVM_PROFILE_FILE" >>"$name.log"
    else
      # Half a minute of audio is about 10 MB, and nothing reads it.
      rm -f "$name.wav"
      exit 0
    fi
    touch "$name.failed"
  ) &
}

echo "==> PGO training: AROS cold boots"
# AROS reaches its boot screen about 11 seconds in and then idles, waiting
# for a disk. The A1000 is left out: it has no ROM of its own to boot from.
boots=0
for model in A500 A500Plus A600 A1200 A2000 A3000 A4000 CDTV CD32; do
  train "boot-$model" 20 --factory --model "$model"
  boots=$((boots + 1))
done
train boot-A500-ntsc 20 --factory --model A500 --video NTSC
train boot-A1200-jit 20 --factory --model A1200 --cpu 68040 --fast 8M --jit
boots=$((boots + 2))

echo "==> PGO training: timing-test probes"
# The machines a probe is booted on. A probe's boot block loads it into chip
# RAM, which the JIT does not compile, so the jit machine exercises the
# batch scheduler around interpreted code, as most games on an accelerated
# machine do.
probe_config() {
  local machine="$1" adf="$2"
  echo 'rom = "<bundled-aros>"'
  case "$machine" in
    ocs)
      printf '[cpu]\nmodel = "68000"\n'
      printf '[memory]\nchip = "512K"\nslow = "512K"\n'
      printf '[chipset]\nrevision = "OCS"\nvideo = "PAL"\n'
      ;;
    aga)
      printf '[machine]\nprofile = "A1200"\n[floppy]\ndrives = 1\n'
      printf '[cpu]\nmodel = "68EC020"\n'
      printf '[memory]\nchip = "2M"\n'
      printf '[chipset]\nrevision = "AGA"\nvideo = "PAL"\n'
      ;;
    jit)
      printf '[machine]\nprofile = "A1200"\n[floppy]\ndrives = 1\n'
      printf '[cpu]\nmodel = "68040"\njit = true\nclock_mhz = 25\n'
      printf '[memory]\nchip = "2M"\nfast = "8M"\n'
      printf '[chipset]\nrevision = "AGA"\nvideo = "PAL"\n'
      ;;
    *)
      echo "error: unknown training machine $machine" >&2
      return 1
      ;;
  esac
  # A TOML literal string, so a path with backslashes or spaces survives.
  printf "[floppy.df0]\npath = '%s'\nwrite_protected = true\n" "$adf"
}

# A probe disk is what timing-test/make_adf.py builds: the boot block in
# the first 1024 bytes with its checksum at offset 4, the probe after it,
# zeros up to 901120 bytes. Done here with od and printf so that the
# training needs nothing but a shell. The boot block is the same for every
# probe, so its checksum is worked out once.
adf_size=901120
boot_block_size=1024
zeros() {
  # BSD head refuses a count of zero.
  [ "$1" -eq 0 ] || head -c "$1" /dev/zero
}
make_boot_block() {
  local boot="$1" out="$2" size sum=0 i word
  size="$(wc -c <"$boot" | tr -d ' ')"
  if [ "$size" -lt 8 ] || [ "$size" -gt "$boot_block_size" ]; then
    echo "error: $boot is $size bytes, not a boot block" >&2
    return 1
  fi
  { cat "$boot" && zeros $((boot_block_size - size)); } >"$out.padded"
  # The checksum makes the block's big-endian longwords sum to all ones
  # with end-around carry: the complement of the sum of the others.
  local bytes
  read -r -a bytes <<<"$(od -An -v -tx1 "$out.padded" | tr -s ' \n' ' ')"
  for ((i = 0; i < boot_block_size; i += 4)); do
    [ "$i" -eq 4 ] && continue
    word=$((16#${bytes[i]}${bytes[i + 1]}${bytes[i + 2]}${bytes[i + 3]}))
    sum=$((sum + word))
    sum=$(((sum & 0xFFFFFFFF) + (sum >> 32)))
  done
  sum=$((~sum & 0xFFFFFFFF))
  {
    head -c 4 "$out.padded"
    for i in 24 16 8 0; do
      # shellcheck disable=SC2059  # the format is the byte itself
      printf "\\x$(printf '%02x' $(((sum >> i) & 255)))"
    done
    tail -c +9 "$out.padded"
  } >"$out"
  rm -f "$out.padded"
}
make_adf() {
  local program="$1" out="$2" size
  size="$(wc -c <"$program" | tr -d ' ')"
  if [ $((boot_block_size + size)) -gt "$adf_size" ]; then
    echo "error: $program does not fit on a disk" >&2
    return 1
  fi
  { cat "$work/boot-block.bin" "$program" && zeros $((adf_size - boot_block_size - size)); } >"$out"
}
make_boot_block "$repo_root/timing-test/boot.bin" "$work/boot-block.bin"

# PROBE SECONDS MACHINE...: AROS hands over to the boot block about 11
# seconds in and a probe's display has settled by 16; the timing test
# prints its rows until 32.
probes=0
while read -r probe seconds machines; do
  case "$probe" in
    "" | "#"*) continue ;;
  esac
  adf="$work/$probe.adf"
  make_adf "$repo_root/timing-test/$probe.bin" "$adf"
  for machine in $machines; do
    probe_config "$machine" "$adf" >"$work/$probe-$machine.toml"
    train "$probe-$machine" "$seconds" --config "$work/$probe-$machine.toml"
    probes=$((probes + 1))
  done
done <<'PROBES'
# 68000 instruction and chip-bus mix
test                32 ocs
cia-movem-irq       16 ocs
# blitter: copy throughput, the CPU beside it, fill, line
bltbench-disjoint   16 ocs jit
bltprobe-pace       16 ocs
bltprobe-fillasc    16 ocs
bltprobe-linezero   16 ocs
bltprobe-final-d    16 aga
# audio DMA
audprobe-en         16 ocs
# Copper
copprobe-eol        16 ocs
ddfprobe-cc3        16 ocs jit
# display fetch and window, sprites, collisions
ddfprobe            16 ocs
ddfprobe-hscroll    16 ocs
ddfprobe-sprmulti   16 ocs
sprprobe-dpfpri     16 ocs
clxprobe            16 ocs
vdiwprobe-lace      16 ocs
# HAM and extra half-brite
hamprobe-prediw     16 ocs
ehbprobe-kill       16 ocs
# AGA: eight planes, wide fetches, HAM8, dual playfield, sprites
agaplanes           16 aga jit
agafetch-mode       16 aga
agafine-scroll      16 aga
ddfprobe-agafold2   16 aga
hamprobe-ham8       16 aga jit
hamprobe-aga6       16 aga
dpfprobe-aga        16 aga jit
agashres-sprites    16 aga
sprprobe-banks      16 aga
dblpal-hires-lace   16 aga
# 68020 bus and instruction paths, JIT bus ordering
bfprobe             16 aga
rdprobe             16 aga
accelprobe          16 aga
jit-bus-boundary    16 jit
PROBES

echo "==> PGO training: compiled code under AROS"
# osbench writes its log beside itself, so each run gets its own copy
# outside the source tree. It is built for the 68020 and up. The scales are
# chosen to keep the program busy for most of the 40 seconds: the JIT
# machine gets through three rounds of both phases, the precise one through
# most of one round of the first.
osbench_run() {
  local name="$1" phases="$2"
  shift 2
  mkdir -p "$work/$name"
  cp "$repo_root/guest/osbench/osbench" "$work/$name/osbench"
  train "$name" 40 --factory "$@" \
    --run "$work/$name/osbench" --run-args "RunProg: $phases"
}
osbench_run osbench-A1200-jit "cs 3" --model A1200 --cpu 68040 --fast 8M --jit
osbench_run osbench-A1200 "cs 1" --model A1200 --fast 8M
wait

# A guest program that crashes leaves the emulator running happily behind a
# Software Failure requester; the log says whether the work was done.
for name in osbench-A1200-jit osbench-A1200; do
  if ! grep -q '^cpu ticks' "$work/$name/osbench.log" 2>/dev/null &&
    [ ! -e "$work/$name.failed" ]; then
    echo "osbench did not report its first phase" >>"$work/$name.log"
    touch "$work/$name.failed"
  fi
done

failed=0
for marker in "$work"/*.failed; do
  [ -e "$marker" ] || continue
  failed=$((failed + 1))
  name="$(basename "$marker" .failed)"
  echo "error: training run $name failed; last lines of its log:" >&2
  tail -n 12 "$work/$name.log" >&2 || true
done
if [ "$failed" -ne 0 ]; then
  echo "error: $failed training run(s) failed" >&2
  exit 1
fi
echo "==> PGO training done: $boots boots, $probes probe runs, 2 program runs"
