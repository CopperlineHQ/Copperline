---
abstract: |
  Copperline is an Amiga emulator (OCS, ECS, and AGA) written in Rust.
  This documentation covers running and configuring the emulator, setting up
  machines from the A1000 and A500 to the A4000, CDTV, and CD32, using
  expansion boards, running headless test sessions, debugging Amiga software,
  and understanding the emulator's architecture.
---

# Copperline

```{include} _version.md
```

Copperline is a cycle-driven Commodore Amiga emulator (OCS, ECS, and AGA)
written in Rust. The emulator advances the CPU (68000 through 68060), Agnus,
Denise, Paula, CIAs, floppy subsystem, and chip bus on a unified colour-clock
timeline. Bus arbitration occurs per colour clock, with Copper and blitter DMA
scheduled according to hardware slot sequences.

The project home is [copperline.dev](https://copperline.dev/); the source code
is hosted on [GitHub](https://github.com/CopperlineHQ/Copperline).

```{figure} images/state-of-the-art.png
:alt: Spaceballs' State of the Art running in Copperline
:width: 85%

Spaceballs' *State of the Art* (1992) running in Copperline.
```

## Documentation overview

### Start here

- [](guide/getting-started.md) -- Installation, 60-second quick start, opening
  files, and building from source.
- [](guide/ui.md) -- Window controls, status bar, shortcuts, screenshots,
  video/GIF recording, and save states.
- [](guide/launcher.md) -- The interactive machine configuration screen and
  Create Image workshop.
- [](guide/input.md) -- Controller ports, mouse capture, keyboard joystick mode,
  four-player multitap, gamepad calibration, and key remapping.
- [](guide/troubleshooting.md) -- Common first-hour questions, version matching,
  save-state compatibility, and known emulation limits.

### Playing software & netplay

- [](guide/whdload.md) -- Direct launching and library management for WHDLoad packages.
- [](guide/netplay.md) -- Rollback netplay for two to four players and spectators across desktop and browsers.
- [](guide/browser.md) -- Playing at `copperline.dev/try` and embedding the WebAssembly build.
- [](guide/libretro.md) -- The libretro core for RetroArch and other libretro frontends.

### Configuration & hardware

- [](guide/configuration.md) -- Starter recipes, CLI flags, machine profiles, CPU, memory, and storage reference.
- [](guide/display.md) -- Framing, integer scaling, autocrop, CRT shaders, monitor bezels, and custom WGSL shaders.
- [](guide/networking.md) -- HostSocket (`bsdsocket.library`), A2065 Ethernet, NAT, and bridged LAN setup.
- [](guide/expansion.md) -- RTG cards (Picasso II/II+, Graffity, Z3660), Toccata, MHI, ZZ9000 crypto, and freezer cartridges.
- [](guide/toaster.md) -- NewTek Video Toaster 4000, Video Flyer, `flyerclip`, and `flyer-convert`.

### Real hardware & MIDI

- [](guide/fluxbridge.md) -- Physical floppy drives via Greaseweazle.
- [](guide/host-disks.md) -- Attaching real host disks and CF cards.
- [](guide/host-cd.md) -- Playing original discs from a host CD or DVD drive.
- [](guide/mt32.md) and [](guide/coppersynth.md) -- Built-in Roland MT-32 emulation and General MIDI SoundFont synthesis.
- [](guide/modem.md) -- Hayes-compatible AT modem emulation over TCP with BBS quick-start.

### Development, automation & migration

- [](guide/run.md) -- Booting straight into cross-compiled Amiga executables and `uaelib`.
- [](guide/headless.md) -- Scripted non-interactive runs, captures, and CI testing.
- [](guide/terminal.md) and [](guide/moonlight.md) -- Interactive Kitty-protocol terminal display (including over SSH) and Moonlight streaming.
- [](guide/publishing.md) -- Bundling standalone native and single-file web game players.
- [](guide/import-uae.md) and [](guide/winuae-state.md) -- Converting WinUAE/Amiberry/FS-UAE configs and importing WinUAE save states.

### Debugging, extending & reference

- [](debugger/overview.md) and [](debugger/workflows.md) -- Choosing the right debugger tool, number-base pitfalls, and worked debugging recipes.
- [](debugger/window.md), [](debugger/console.md), [](debugger/reverse.md), [](debugger/profiling.md), and [](debugger/waveform.md) -- Built-in Debug workspace, console, reverse stepping, profiling/coverage, and VCD waveforms.
- [](debugger/vscode.md), [](debugger/vscode-bartman.md), [](debugger/dap.md), and [](debugger/gdb.md) -- Source debugging in VS Code, Bartman's fork, DAP, and GDB.
- [](debugger/control.md), [](debugger/headless.md), [](debugger/diverge.md), and [](debugger/disk-fault.md) -- JSON-RPC control protocol / MCP server, headless debugger, A/B divergence finder, and disk-fault injection.
- [](zorro.md) -- Writing TOML RAM and WebAssembly Zorro II/III expansion board plugins.
- [Custom chip registers](reference/custom-registers/index.md) -- Subsystem-grouped reference for every custom chip register (HTML manual and in-debugger help).

### Internals & release notes

- [](internals/architecture.md), [](internals/timing.md), [](internals/chipset.md), [](internals/video.md), [](internals/audio.md), [](internals/cpu.md), and [](internals/jit-performance.md) -- Architecture, timing model, chipset, video, audio, CPU, and JIT benchmarks.
- [](internals/peripherals.md), [](internals/zorro.md), [](internals/toccata.md), [](internals/mhi.md), [](internals/copperhf.md), [](internals/zz9k.md), [](internals/picasso2.md), and [](internals/graffity.md) -- Expansion hardware models and autoconfig internals.
- [](internals/netplay.md), [](internals/savestate.md), [](internals/testing.md), and [](internals/reference-docs.md) -- Netplay internals, save-state format, contributor test suites/diagnostics, and repository references.
- [Changelog](changelog.md) -- User-visible changes and compatibility notes.

## Core design principles

1. **Hardware-accurate modelling.** Behaviour is implemented according to chip
   specifications rather than application-specific hacks or game title detection.
2. **Determinism.** Given the same configuration, media, clock seed, and timed
   inputs, the core produces the same results in headless and interactive runs.
   Live host services, such as networking and physical drives, have separate
   [replay limits](internals/architecture.md#determinism-and-the-host-boundary).
