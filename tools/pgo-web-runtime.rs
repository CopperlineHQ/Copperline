// SPDX-License-Identifier: GPL-3.0-or-later
//! The profiling runtime for an instrumented (PGO) browser bundle.
//!
//! Code built with `-Cprofile-generate` counts into sections of its own data
//! and expects LLVM's runtime to write them to a file at exit. Rust ships
//! that runtime for desktop targets and none for `wasm32-unknown-unknown`,
//! which has no files. This takes its place: it defines the symbol the
//! instrumented code refers to and tells the host where the linker put the
//! sections. The host, `tools/pgo-train-web.mjs`, copies them out of linear
//! memory and writes the file.
//!
//! `tools/pgo-build-web.sh` compiles this to an object file and links it into
//! the instrumented bundle only; nothing that ships contains it. It is an
//! object, not a crate, because fat LTO would drop an export that no Rust
//! code calls.
//!
//! LLVM's value-profiling entry points are missing on purpose. The
//! instrumented build turns value profiling off, and one that did not would
//! fail to link here rather than lose its counts silently.

#![allow(non_upper_case_globals)]
#![no_std]

#[no_mangle]
pub static __llvm_profile_runtime: i32 = 0;

// The linker defines the bounds of any section whose name is a C identifier.
extern "C" {
    static __start___llvm_prf_data: u8;
    static __stop___llvm_prf_data: u8;
    static __start___llvm_prf_cnts: u8;
    static __stop___llvm_prf_cnts: u8;
    static __start___llvm_prf_names: u8;
    static __stop___llvm_prf_names: u8;
    static __llvm_profile_raw_version: u64;
}

/// Address of a profile section's start or end: the function records, the
/// counters and the names in that order, then the format version.
#[no_mangle]
pub extern "C" fn copperline_profile_section(which: u32) -> *const u8 {
    match which {
        0 => &raw const __start___llvm_prf_data,
        1 => &raw const __stop___llvm_prf_data,
        2 => &raw const __start___llvm_prf_cnts,
        3 => &raw const __stop___llvm_prf_cnts,
        4 => &raw const __start___llvm_prf_names,
        5 => &raw const __stop___llvm_prf_names,
        _ => (&raw const __llvm_profile_raw_version).cast(),
    }
}
