#!/usr/bin/env bash
# Build Copperline's release binaries with profile-guided optimisation (PGO).
#
# usage: tools/pgo-build.sh [--target TRIPLE] [CARGO_BUILD_ARGS...]
#
# The compiler lays out and inlines the emulator's hot paths from execution
# counts measured on a real run of it, instead of from static guesses. The
# emulated machine is unchanged: only the host code differs. Measurements
# and the reasoning behind the training set are in
# docs/internals/jit-performance.md ("Profile-guided release builds").
#
# Three steps, all under target/pgo/TRIPLE:
#   1. An instrumented build of the emulator (-Cprofile-generate) in its own
#      target directory, target/pgo/TRIPLE/instrumented.
#   2. tools/pgo-train.sh runs that binary through the training workloads,
#      which need nothing outside this repository. Its raw profiles are
#      merged into target/pgo/TRIPLE/copperline.profdata.
#   3. The release build proper (-Cprofile-use) into target/TRIPLE/release.
#
# TRIPLE defaults to the host. It is always passed to Cargo explicitly, and
# the binaries land in target/TRIPLE/release rather than target/release:
# with an explicit --target Cargo keeps the profile flags away from build
# scripts and proc macros, which run on the host and are not in the profile.
# The instrumented binary has to run here, so TRIPLE must be one this host
# can execute: its own, or x86_64-apple-darwin on Apple Silicon with
# Rosetta installed.
#
# CARGO_BUILD_ARGS go to both builds (feature selection, --timings), except
# that --bin / --bins apply to the final build only: the instrumented build
# is always just the emulator, the one binary the training runs. To move the
# output set CARGO_TARGET_DIR, not --target-dir: the instrumented build has
# its own.
#
# The final build links its binaries two at a time, which keeps its peak
# memory to about 15 GB; PGO_LINK_JOBS changes that (1 for about 8 GB, more
# on a machine with the memory for it).
#
# One invocation at a time per target directory and TRIPLE: a lock directory
# is held from the instrumented build to the end of the final one, because
# Cargo's own lock is released between the builds and a second run would
# mix its counts into this one's profile. Different TRIPLEs can build side
# by side.
#
# Runs under bash on Linux and macOS, and under Git Bash on Windows.
#
# Needs the llvm-profdata that matches rustc, from the llvm-tools component:
#   rustup component add llvm-tools
# A distribution's own llvm-profdata will not do unless it is the same LLVM
# release as rustc's: the raw profile format changes between releases and
# the tool rejects one it was not built for. LLVM_PROFDATA overrides the
# lookup for toolchains that keep the tool elsewhere.
set -euo pipefail

# Under Git Bash on Windows, cargo, rustc and the emulator are native
# programs: where bash says /d/x/y they need D:/x/y. Bash there takes that
# form too, so the directories every path below is built from are converted
# once. Elsewhere there is no cygpath and the path is returned as it came.
native_path() {
  if command -v cygpath >/dev/null 2>&1; then
    cygpath -m "$1"
  else
    printf '%s\n' "$1"
  fi
}
if command -v cygpath >/dev/null 2>&1; then
  # Every path handed to a native program is already in its own form; keep
  # the MSYS runtime from guessing at arguments that only look like paths.
  export MSYS2_ARG_CONV_EXCL='*' MSYS_NO_PATHCONV=1
fi

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(native_path "$(cd "$here/.." && pwd)")"
cd "$repo_root"

host="$(rustc -vV | tr -d '\r' | sed -n 's/^host: //p')"
target="$host"
shared_args=()
final_args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --target)
      target="$2"
      shift 2
      ;;
    --target=*)
      target="${1#--target=}"
      shift
      ;;
    --bin)
      final_args+=("$1" "$2")
      shift 2
      ;;
    --bin=* | --bins)
      final_args+=("$1")
      shift
      ;;
    *)
      shared_args+=("$1")
      shift
      ;;
  esac
done

# Cargo takes rustflags from exactly one place, and these two variables win
# over the per-target configuration this script adds its flag to. Appending
# to them instead would drop the flags .cargo/config.toml sets for a target.
if [ -n "${RUSTFLAGS:-}" ] || [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
  echo "error: RUSTFLAGS or CARGO_ENCODED_RUSTFLAGS is set and would replace" >&2
  echo "the profile flags; unset it, or move its flags into a Cargo config" >&2
  echo "file under [target.$target] rustflags" >&2
  exit 1
fi

# Executables of the host and of the target.
host_exe=""
case "$host" in
  *-windows-*) host_exe=".exe" ;;
esac
target_exe=""
case "$target" in
  *-windows-*) target_exe=".exe" ;;
esac

sysroot="$(native_path "$(rustc --print sysroot | tr -d '\r')")"
profdata="${LLVM_PROFDATA:-$sysroot/lib/rustlib/$host/bin/llvm-profdata$host_exe}"
if ! "$profdata" --version >/dev/null 2>&1; then
  echo "error: no working llvm-profdata at $profdata" >&2
  echo "install the one that matches rustc: rustup component add llvm-tools" >&2
  exit 1
fi

# Absolute, because rustc is handed the profile's path from other directories.
link_jobs="${PGO_LINK_JOBS:-2}"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"
mkdir -p "$target_dir"
target_dir="$(native_path "$(cd "$target_dir" && pwd)")"
# Per target, so that two slices of one checkout (the macOS universal build)
# never share an instrumented binary or a profile.
pgo_dir="$target_dir/pgo/$target"
profraw_dir="$pgo_dir/profraw"
merged="$pgo_dir/copperline.profdata"
case "$pgo_dir" in
  *"'"*)
    echo "error: the target directory path contains a quote: $pgo_dir" >&2
    exit 1
    ;;
esac

# mkdir either makes the lock or fails, with nothing in between for a
# second invocation to slip through.
mkdir -p "$pgo_dir"
lock="$pgo_dir/lock"
if ! mkdir "$lock" 2>/dev/null; then
  echo "error: another tools/pgo-build.sh is building $target in $target_dir" >&2
  echo "(if none is, one was killed: remove $lock)" >&2
  exit 1
fi
trap 'rmdir "$lock" 2>/dev/null || true' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# cargo_build FLAG ARGS...: a locked release build for the target with one
# more rustflag, added to whatever the Cargo configuration already gives the
# target (config arrays are joined, not replaced). The flag is a TOML
# literal string, so backslashes and spaces in a path survive.
cargo_build() {
  local flag="$1"
  shift
  cargo build --release --locked --target "$target" \
    --config "target.$target.rustflags=['$flag']" "$@"
}

echo "==> PGO 1/3: instrumented build ($target)"
# Start from no profiles: counts left by an earlier build of other source
# would be merged in with this one's.
rm -rf "$profraw_dir" "$merged"
mkdir -p "$profraw_dir"
instrument_args=(--target-dir "$pgo_dir/instrumented" --bin copperline)
if [ "$target" = aarch64-pc-windows-msvc ]; then
  # With link.exe even a fresh profile has an unreadable name table
  # (#1123, rust-lang/rust#156675). Try Rust's bundled COFF linker for
  # the instrumented executable only. The final build still uses MSVC.
  echo "==> Linking the ARM64 training binary with rust-lld"
  instrument_args+=(--config "target.$target.linker='rust-lld'")
fi
cargo_build "-Cprofile-generate=$profraw_dir" "${instrument_args[@]}" \
  ${shared_args[@]+"${shared_args[@]}"}

echo "==> PGO 2/3: training"
train_bin="$pgo_dir/instrumented/$target/release/copperline$target_exe"
if [ "$target" = aarch64-pc-windows-msvc ]; then
  # On Windows ARM64 48 of 50 runs crashed with %8m (#1123). Avoid
  # merging at process exit. Give each workload its own file and leave
  # all merging to llvm-profdata below. Windows can reuse process IDs.
  tools/pgo-train.sh "$train_bin" "$profraw_dir"
else
  # %8m lets runs merge under a lock into a pool of up to eight files,
  # saving tens of megabytes per run.
  LLVM_PROFILE_FILE="$profraw_dir/copperline-%8m.profraw" tools/pgo-train.sh "$train_bin"
fi
if ! ls "$profraw_dir"/*.profraw >/dev/null 2>&1; then
  echo "error: the training runs wrote no profile to $profraw_dir" >&2
  exit 1
fi
# --sparse leaves functions that never ran out of the profile. With a record
# of zero counts the compiler marks a function cold: optimised for size and
# moved out of line. Training cannot reach every board, codec and CPU
# model, and code it missed should be built as a plain release build builds
# it, not worse. Blocks that never ran inside functions that did are still
# laid out as cold.
"$profdata" merge --sparse -o "$merged" "$profraw_dir"

echo "==> PGO 3/3: optimised build ($target)"
# In two parts, because of what the links cost. Under fat LTO every binary's
# link loads the whole library: about 8 GB for the emulator and nearly as
# much for the smallest tool. Four of them at once peaked at 21 GB with the
# profile (17 GB without), more than a 16 GB hosted runner and its swap
# have. So first everything that is not a link, on every core: the library
# and its dependencies. Then the binaries, PGO_LINK_JOBS at a time. A -j in
# CARGO_BUILD_ARGS still wins over that for both parts.
cargo_build "-Cprofile-use=$merged" --lib \
  ${shared_args[@]+"${shared_args[@]}"}
CARGO_BUILD_JOBS="$link_jobs" cargo_build "-Cprofile-use=$merged" \
  ${shared_args[@]+"${shared_args[@]}"} ${final_args[@]+"${final_args[@]}"}

echo "==> PGO build done: $target_dir/$target/release"
