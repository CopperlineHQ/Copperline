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
# Three steps:
#   1. An instrumented build of the emulator (-Cprofile-generate) in its own
#      target directory, target/pgo/instrumented.
#   2. tools/pgo-train.sh runs that binary through the training workloads,
#      which need nothing outside this repository. Its raw profiles are
#      merged into target/pgo/copperline.profdata.
#   3. The release build proper (-Cprofile-use) into target/TRIPLE/release.
#
# TRIPLE defaults to the host. It is always passed to Cargo explicitly, and
# the binaries land in target/TRIPLE/release rather than target/release:
# with an explicit --target Cargo keeps the profile flags away from build
# scripts and proc macros, which run on the host and are not in the profile.
# The instrumented binary has to run here, so TRIPLE must be one this host
# can execute.
#
# CARGO_BUILD_ARGS go to both builds (feature selection, --timings), except
# that --bin / --bins apply to the final build only: the instrumented build
# is always just the emulator, the one binary the training runs. To move the
# output set CARGO_TARGET_DIR, not --target-dir: the instrumented build has
# its own.
#
# Runs on Linux and macOS. Windows is not supported: the paths this script
# hands to rustc are POSIX ones.
#
# Needs the llvm-profdata that matches rustc, from the llvm-tools component:
#   rustup component add llvm-tools
# A distribution's own llvm-profdata will not do unless it is the same LLVM
# release as rustc's: the raw profile format changes between releases and
# the tool rejects one it was not built for. LLVM_PROFDATA overrides the
# lookup for toolchains that keep the tool elsewhere.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$here/.." && pwd)"
cd "$repo_root"

host="$(rustc -vV | sed -n 's/^host: //p')"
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

profdata="${LLVM_PROFDATA:-$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata}"
if ! "$profdata" --version >/dev/null 2>&1; then
  echo "error: no working llvm-profdata at $profdata" >&2
  echo "install the one that matches rustc: rustup component add llvm-tools" >&2
  exit 1
fi

# Absolute, because rustc is handed the profile's path from other directories.
target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"
mkdir -p "$target_dir"
target_dir="$(cd "$target_dir" && pwd)"
pgo_dir="$target_dir/pgo"
profraw_dir="$pgo_dir/profraw"
merged="$pgo_dir/copperline.profdata"
case "$pgo_dir" in
  *"'"*)
    echo "error: the target directory path contains a quote: $pgo_dir" >&2
    exit 1
    ;;
esac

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
cargo_build "-Cprofile-generate=$profraw_dir" \
  --target-dir "$pgo_dir/instrumented" --bin copperline \
  ${shared_args[@]+"${shared_args[@]}"}

echo "==> PGO 2/3: training"
# %m names the file after the binary's signature and lets every run merge
# into it under a lock, where the default pattern would leave one file of
# tens of megabytes per run; the 8 spreads parallel runs over eight files
# so they do not queue on one lock.
LLVM_PROFILE_FILE="$profraw_dir/copperline-%8m.profraw" \
  tools/pgo-train.sh "$pgo_dir/instrumented/$target/release/copperline"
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
cargo_build "-Cprofile-use=$merged" \
  ${shared_args[@]+"${shared_args[@]}"} ${final_args[@]+"${final_args[@]}"}

echo "==> PGO build done: $target_dir/$target/release"
