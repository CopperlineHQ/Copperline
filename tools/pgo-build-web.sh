#!/usr/bin/env bash
# Build the browser bundle's wasm with profile-guided optimisation (PGO).
#
# usage: tools/pgo-build-web.sh [CARGO_BUILD_ARGS...]
#
# The browser counterpart of tools/pgo-build.sh, with the same three steps:
#   1. An instrumented build of crates/copperline-web (-Cprofile-generate).
#   2. tools/pgo-train-web.mjs runs it under Node through workloads that need
#      nothing outside this repository, and llvm-profdata merges the counts.
#   3. The release build proper (-Cprofile-use), into the place an ordinary
#      release build puts it:
#      target/wasm32-unknown-unknown/release/copperline_web.wasm
# wasm-bindgen and wasm-opt are then run on that as on any other build. The
# measurements are in docs/internals/jit-performance.md ("The browser
# bundle").
#
# A profile from the desktop build cannot be used here: the names in it carry
# a hash that includes the target. Rust has no profiling runtime for this
# target either, so step 1 links the small one in tools/pgo-web-runtime.rs.
#
# Needs, besides the wasm32-unknown-unknown target: Node, the wasm-bindgen
# CLI at the version crates/copperline-web/Cargo.toml pins, and rustc's own
# llvm-profdata (rustup component add llvm-tools; LLVM_PROFDATA overrides).
# To move the output set CARGO_TARGET_DIR. One invocation at a time per
# target directory.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$here/.." && pwd)"
cd "$repo_root"
target=wasm32-unknown-unknown

# These would replace the flags passed below (see tools/pgo-build.sh).
if [ -n "${RUSTFLAGS:-}" ] || [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
  echo "error: RUSTFLAGS or CARGO_ENCODED_RUSTFLAGS is set and would replace" >&2
  echo "the profile flags; unset it" >&2
  exit 1
fi

host="$(rustc -vV | sed -n 's/^host: //p')"
profdata="${LLVM_PROFDATA:-$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata}"
if ! "$profdata" --version >/dev/null 2>&1; then
  echo "error: no working llvm-profdata at $profdata" >&2
  echo "install the one that matches rustc: rustup component add llvm-tools" >&2
  exit 1
fi
want="$(sed -n 's/^wasm-bindgen = "=\(.*\)"$/\1/p' crates/copperline-web/Cargo.toml)"
have="$(wasm-bindgen --version 2>/dev/null | awk '{print $2}')" || true
if [ -z "$want" ] || [ "$have" != "$want" ]; then
  echo "error: wasm-bindgen ${have:-(none)} is installed, crates/copperline-web pins $want" >&2
  exit 1
fi

target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"
mkdir -p "$target_dir"
target_dir="$(cd "$target_dir" && pwd)"
pgo_dir="$target_dir/pgo/$target"
profraw_dir="$pgo_dir/profraw"
merged="$pgo_dir/copperline-web.profdata"

mkdir -p "$pgo_dir"
lock="$pgo_dir/lock"
if ! mkdir "$lock" 2>/dev/null; then
  echo "error: another tools/pgo-build-web.sh is building in $target_dir" >&2
  echo "(if none is, one was killed: remove $lock)" >&2
  exit 1
fi
trap 'rmdir "$lock" 2>/dev/null || true' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# cargo_build FLAGS ARGS...: a locked release build of the web crate. FLAGS
# are the profile's own rustflags, as the inside of a TOML array. simd128 is
# what the published bundle is built with, and has to match between the two
# builds: the profile describes the code as it was compiled. Value profiling
# (which targets an indirect call reached, how long a copy was) is off in
# both, because the runtime here only collects counters.
cargo_build() {
  local flags="$1"
  shift
  cargo build --release --locked -p copperline-web --target "$target" \
    --config "target.$target.rustflags=['-Ctarget-feature=+simd128','-Cllvm-args=-disable-vp',$flags]" "$@"
}

echo "==> Browser PGO 1/3: instrumented build"
rm -rf "$profraw_dir" "$merged" "$pgo_dir/runtime" "$pgo_dir/pkg"
mkdir -p "$profraw_dir" "$pgo_dir/runtime"
# rustc insists on a crate called profiler_builtins, marked with an unstable
# attribute, whenever it instruments. An empty one satisfies it; allowing the
# attribute for this crate alone keeps the emulator on the stable compiler.
printf '%s\n' '#![feature(profiler_runtime)]' '#![allow(internal_features)]' \
  '#![profiler_runtime]' '#![no_std]' |
  RUSTC_BOOTSTRAP=1 rustc --crate-name profiler_builtins --crate-type rlib \
    --target "$target" -O --out-dir "$pgo_dir/runtime" -
rustc --edition 2021 --crate-type lib --emit=obj --target "$target" -O \
  -Ccodegen-units=1 tools/pgo-web-runtime.rs -o "$pgo_dir/runtime/runtime.o"
cargo_build "'-Cprofile-generate','-L$pgo_dir/runtime','-Clink-arg=$pgo_dir/runtime/runtime.o','-Clink-arg=--export=copperline_profile_section'" \
  --target-dir "$pgo_dir/instrumented" "$@"
wasm-bindgen --target web --out-dir "$pgo_dir/pkg" \
  "$pgo_dir/instrumented/$target/release/copperline_web.wasm"

echo "==> Browser PGO 2/3: training"
node tools/pgo-train-web.mjs "$pgo_dir/pkg" "$profraw_dir"
# --sparse for the reason given in tools/pgo-build.sh: code the training did
# not reach is built as a plain release build builds it, not as cold code.
"$profdata" merge --sparse -o "$merged" "$profraw_dir"

echo "==> Browser PGO 3/3: optimised build"
cargo_build "'-Cprofile-use=$merged'" "$@"

echo "==> Browser PGO build done: $target_dir/$target/release/copperline_web.wasm"
