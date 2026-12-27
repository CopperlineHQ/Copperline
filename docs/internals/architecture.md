# Architecture overview

This chapter describes the source layout, frame loop, and host boundary.
Related chapters cover the
[timing model](timing.md), the [chipset modules](chipset.md), the
[video pipeline](video.md), the [audio path](audio.md), the
[CPU integration](cpu.md), the [peripherals](peripherals.md),
[netplay](netplay.md), and the [save-state format](savestate.md).
[](../zorro.md) covers the Zorro bus and board plugins, and several
expansion boards have chapters of their own: [Toccata](toccata.md),
[MHI](mhi.md), [copperhf](copperhf.md), [zz9k](zz9k.md),
[Picasso II](picasso2.md), and [Graffity](graffity.md).

## Source layout

```
src/
  main.rs           # native binary: config load, boot, execution-mode selection
  cli.rs            # binary-local command-line parser
  media.rs          # shared file classification for positional startup and drops
  cli/tokens.rs     # option boundaries, inline values, script-token provenance
  startup.rs        # desktop launch markers and fatal error presentation
  bin/              # auxiliary binaries, each behind its own cargo feature:
                    #   bench.rs: copperline-bench headless benchmark (native + wasm32-wasip1)
                    #   copperline-ctl.rs: control-protocol client, MCP server, DAP adapter
                    #   copperline-import-uae.rs + import_uae/: UAE config importer
                    #   copperline-net-helper.rs: Linux bridge-networking helper
                    #   flyerclip.rs: Video Flyer clip converter CLI (ctl-bin)
                    #   flyer-convert.rs: Video Flyer clip batch converter (converter-bin)
  lib.rs            # library entry point shared by native and browser frontends
  config/           # TOML config + validation + machine profiles
                    #   (mod.rs, raw.rs, validate.rs, resolve.rs, about.rs,
                    #    monitor.rs, window_title.rs, tests.rs)
  paths.rs          # host data directories (platform config dir, portable mode)
  pathconf.rs       # [paths]: output locations and media folders
  envcfg.rs         # cached COPPERLINE_* environment-variable snapshot
  emulator.rs       # frame loop driving CPU, chipset, and host I/O (emulator/fastest.rs)
  warpboot.rs       # warp boot: run unpaced until a condition holds, then pace
  runprog.rs        # --run: boot straight into a host executable
  whdload.rs        # --whdload direct boot (package.rs, lha.rs: game packages)
  archive.rs        # shared LHA/ZIP output budgets and bounded streaming I/O
  gamelib/          # WHDLoad game library and OpenRetro database sync
  http.rs           # shared blocking HTTP/TLS client for game-library and update-check
  update.rs         # About-panel Check for updates (update-check feature)
  debugger.rs       # env-driven headless debugger
  waveform.rs       # trigger-based VCD chipset-signal capture (GTKWave)
  disasm.rs         # 68000 + Copper-list disassemblers
  gdbstub/          # GDB remote-protocol stub (transport-free core, headless and windowed drivers)
  control/          # control protocol (JSON-RPC over TCP), its MCP server and DAP adapter (control/dap/)
  debuginfo/        # guest program debug information: hunk symbols, LINE hunks, DWARF, unwinding
  profile.rs        # profile.start capture and export (profile/: samples, lcov, reports)
  coverage.rs       # guest code-coverage histogram and coverage.bin sidecar
  heatmap.rs        # memory heatmap
  regcheck.rs       # custom-register access validator
  smc.rs            # self-modifying-code detector
  diskfault.rs      # deterministic device-level block fault injection (disk.fault.*)
  blitviz.rs        # Frame Analyzer blitter visualization helpers
  cdtrace.rs        # timestamped CD drive command trace
  customregs.rs     # custom-register reference table compiled from docs/reference
  amigaos.rs        # read-only exec.library structure walking for the debugger
                    #   (amigaos/: DOS ABI mirror, text dumps, ROM symbols,
                    #   default keymap)
  uaelib.rs         # WinUAE-compatible uaelib trap at $F0FF60 (uaelib/debug_port.rs)
  cpu.rs            # m68k core wrapper and CPU-visible bus adapter (cpu/: jit.rs, ec030_acu.rs)
  cache.rs          # 68020/030/040/060 on-chip instruction/data cache model
  bus.rs            # shared RAM, ROM, chipset, CIA, RTC, and I/O state
  bus/              # size-split impl Bus continuations + the bus test suite
    custom_regs.rs  #   custom-chip register read/write dispatch
    dma_slots.rs    #   chip-bus slot arbitration + DMA scheduling
    ddf_line.rs     #   per-line DDF sequencer walk for slot planning
    cia_irq.rs      #   CIA/Paula interrupt routing and edge latches
    collisions.rs   #   live (beam-timed) collision accumulation
    frame_capture.rs#   per-frame sprite/bitplane DMA + render capture
    video_slot.rs   #   video-slot tap and genlock sync bridge
    wave.rs         #   waveform-capture signal sampling hooks
  memory.rs         # chip/slow RAM, ROM, extended ROM containers
  romsearch.rs      # locate the bundled AROS boot ROM and open CD32 FMV ROM
  romdb.rs          # Kickstart ROM identification by checksum
  romtags.rs        # cull ROM resident tags before Kickstart initializes them
  zorro.rs          # Zorro II/III autoconfig chain and boards
  zorro_device.rs   # the functional-Zorro-board boundary (ZorroDevice trait, zorro_device/state.rs)
  wasmboard.rs      # WASM plugin boards under wasmtime (wasm-boards feature)
  wasm_manifest.rs  # plugin manifest types shared with wasmtime-less builds
  floppy/           # timed disk DMA controller + disk image decoding
                    #   (mod.rs controller/drive core, formats.rs images,
                    #    transfer.rs netplay disk transfer, tests.rs)
  ipf.rs            # IPF preservation images (native decoder)
  dms.rs            # DMS archive decompression
  gzip.rs           # gzip member loop behind ADZ/HDZ (multi-member, padding-tolerant)
  diskimage.rs      # blank ADF/HDF creation
  fluxbridge/       # real floppy drives through the FluxBridge library
  drive_sounds.rs   # floppy-drive sound effects: synthesized, or a sample set
  drive_sounds/     # sample_set.rs: WinUAE-format drive sample sets
  gary.rs           # Gary motherboard address decode (big-box machines)
  buster.rs         # A2000 Buster / A3000 & A4000 Super Buster expansion-bus arbitration
  ramsey.rs         # Ramsey memory controller registers (A3000/A4000)
  gayle.rs          # A600/A1200 Gayle gate array + IDE
  pcmcia.rs         # the card in the A600/A1200 PCMCIA slot
  ata.rs            # shared ATA task-file/drive model behind Gayle and A4000 IDE
  ide_a4000.rs      # A4000 motherboard IDE at $DD2020
  ide_zorro.rs      # lide.device-compatible Zorro II IDE boards
  a2091.rs          # A2091 SCSI controller board (DMAC + boot ROM)
  a4091.rs          # A4091 Zorro III SCSI-2 controller (NCR 53C710)
  scsi.rs           # WD33C93A SBIC + SCSI-2 disk targets (scsi/: cd.rs, tape.rs)
  copperhf.rs       # virtual hardfile controller with ordered worker-thread I/O
  sdmac.rs          # A3000 Super DMAC fronting the WD33C93
  sf2000sd.rs       # SF2000 accelerator SD card controller (sdcard.rs: the card)
  harddrive.rs      # shared hard-drive image backend (IDE + SCSI; harddrive/:
                    #   chd.rs, vhd.rs, session.rs, mechanics.rs, profiles.rs)
  blockdev/         # physical host disks standing in for hard-drive images
  dirfs.rs          # host directory -> in-memory FFS/OFS partition image
  filesys.rs        # host directories mounted live as AmigaDOS volumes
  clipboard.rs      # host clipboard unit of the services board
  hostsocket.rs     # bundled HostSocket board (bsdsocket.library backed by the host)
  zz9k.rs           # bundled ZZ9000 SDK crypto board
  a2065.rs          # A2065 Zorro II Ethernet board (Am7990 LANCE)
  net/              # loopback, userspace NAT, and host-adapter bridge backends
  picasso2.rs       # Picasso II/II+ RTG boards (picasso2/: CL-GD5426/5428 core)
  graffity.rs       # Graffity RTG boards (Zorro II and III)
  z3660.rs          # Z3660 RTG board
  videoslot.rs      # video-slot device trait (VideoSlotDevice)
  toaster/          # Video Toaster 4000 video-slot card (switcher, DVE, compositor, media)
  flyer/            # NewTek Video Flyer Zorro board (dual-bus SCSI, clip playback, mailbox)
  flyer_convert.rs  # Video Flyer clip import/export shared by flyerclip and MCP
  toccata.rs        # Toccata sound board (toccata/: AD1848 codec)
  mhi.rs            # MHI MPEG audio decoder board
  cartridge.rs      # freezer cartridges (HRTMon, DeMoN II / Action Replay; cartridge/)
  cdrom.rs          # CD images: cue sheets (BINARY/WAVE/MP3), ISO, NRG, CHD (cdrom/)
  cdtv.rs           # CDTV DMAC + Matshita drive model
  akiko.rs          # CD32 Akiko (C2P, NVRAM, Chinon drive)
  cd32_fmv.rs       # CD32 FMV cartridge (CL450 video + L64111 MPEG audio)
  rtc.rs            # MSM6242 and RP5C01 battery RTCs
  serial.rs         # Paula serial sinks (stdout, TCP, pty; serial/device.rs: host port)
  modem/            # Hayes-compatible modem on the serial port
  midi/             # host MIDI serial bridge (CoreMIDI / ALSA / WinMM)
  mt32/             # in-process MT-32 (mt32-rs) as a MIDI output
  csynth/           # Coppersynth General MIDI synthesizer as a MIDI output
  parallel.rs       # Centronics parallel-port peripheral boundary
  sampler.rs        # parallel-port audio sampler
  audio/            # AudioSink outputs, source/stem mux, resamplers, MPEG frame parsing, host fx
  priority.rs       # opt-in realtime-like thread scheduling (pacer + audio)
  gamepad.rs        # gilrs input: database layout + calibration override
  keymap.rs         # host-keyboard mapping: Amiga-key remap and controller bindings
  pointer.rs        # absolute pointer positioning by mouse-motion servo
  typing.rs         # host text to Amiga keystrokes (--type-after)
  screenshot.rs     # PNG export helpers
  expect.rs         # --expect-screenshot comparisons
  gifclip.rs        # animated GIF clip export
  recorder.rs       # video+audio capture (ZMBV/PCM AVI writer)
  recorder/mp4.rs   # MP4 (H.264/AAC) made from that AVI by the host's ffmpeg
  ffmpeg.rs         # finding the host's ffmpeg
  inputrec.rs       # live-input recording to the scripted-input format
  inputsched.rs     # deterministic input replay for reverse debugging
  bytes_serde.rs    # bulk-slice byte serialization for large RAM/VRAM buffers
  hash.rs           # shared FNV-1a and digest helpers
  hostbind.rs       # process-wide tracker of host resources opened by config/state
  savestate.rs      # whole-machine snapshot/restore (savestate/: chunked file format)
  uss.rs            # WinUAE ASF/USS state import
  timetravel.rs     # reverse-debugging snapshot ring + replay
  netplay/          # GGPO-style netplay for two to four players
  terminal/         # interactive --terminal frontend (Kitty graphics + keyboard protocols)
  verdict.rs        # the process exit status of a session
  crashlog.rs       # persistent crash reports from the panic hook
  winconsole.rs     # detects desktop launches and closes their console (Windows)
  timestamp.rs      # compact wall-clock stamps for generated filenames
  timebase.rs       # host clock imports shared with the browser build
  chipset/
    agnus.rs        # beam counters, DMACON, display fetch, arbitration data
    copper.rs       # Copper decode + cycle-stepped execution
    ddf_sequencer.rs#   Agnus DDF comparator/flop model (bitplane fetch gating)
    blitter.rs      # scheduled per-DMA-slot blitter engine
    paula.rs        # interrupts, audio DMA and mixer, serial, disk regs
    denise.rs       # palette + bitplane/sprite control registers
    cia.rs          # 8520 CIA model (CIA-A and CIA-B)
    keyboard.rs     # bit-timed 6500/1 keyboard MCU into CIA-A
  video/
    beam.rs         # beam-position event index for the renderer
    bitplane.rs     # event replay + planar->RGBA renderer
    bitplane/       # size-split renderer submodules + its test suite
                    #   (sprite.rs, fetch.rs, output.rs, diag.rs, tests.rs)
    deinterlace.rs  # motion-adaptive deinterlacer
    present_common.rs # frontend-independent post-processing + TV apertures
    window.rs       # winit ApplicationHandler, render and present workers, window surface
    window/         # size-split App impl blocks + window submodules + its test suite:
                    #   app_*.rs (input, menus, session, display, panels, media,
                    #   launcher, debugger, nav, netplay, states, update), present.rs,
                    #   presenter.rs, adapter.rs, scaler.rs, output_capture.rs, title.rs,
                    #   crt_shader.rs, bezel.rs, stickers.rs, rtg_texture.rs, rtg_ui.rs,
                    #   shaders/ (WGSL passes), card_monitors.rs, monitors.rs,
                    #   monitor_panel.rs, monitor_sounds.rs, egui_debugger.rs +
                    #   egui_debugger/ (Debug workspace), console.rs, control.rs + gdb.rs
                    #   (windowed CCP/GDB drains), terminal.rs, statusbar.rs, host_input.rs,
                    #   kbdpanel.rs, mt32panel.rs, csynthpanel.rs, macos_about.rs,
                    #   macos_documents.rs, native_dialog.rs, key_labels.rs,
                    #   christmas.rs, tests.rs
    ui.rs           # pop-up menu, status-bar widgets, and overlay panels
    ui/             # configuration screen rows/library/dialogs, Load State browser
    menu.rs         # the pop-up menu's shape and actions
    nav.rs          # pointer-free (keyboard/controller) navigation
    about.rs        # the About panel
    resource_preview.rs # previews of guest-registered debug resources
    launcher.rs     # machine-configuration (launcher) editable model
    launcher/       # field metadata, value edits and config conversion
    font.rs         # 8x8 overlay font
crates/copperline-web/      # workspace member: wasm-bindgen browser frontend (WebEmu + page glue)
crates/copperline-libretro/ # workspace member: libretro C ABI frontend
crates/copperline-player/   # workspace member: single-game player (player kit, see guide/publishing.md)
crates/flyerclip/           # path-dep library: VTASC/Video Flyer clip codec + FORMAT.md
crates/cputest-runner/      # standalone crate: WinUAE cputest instruction-suite runner for m68k
crates/hostsocket-plugin/   # standalone crate: bundled HostSocket board's WASM module
crates/zz9k-plugin/         # standalone crate: bundled zz9k board's WASM module
tests/              # self-contained integration tests and ignored local-asset tests
timing-test/        # bootable cross-emulator timing-measurement disk + golden probes
```

Archive output is bounded by `archive::Budget`, shared by the LHA and ZIP
package paths. Advertised member lengths are checked before allocation or
file creation; a fixed-size copy buffer also counts the actual decoded
bytes, with at most a one-byte over-limit probe. Both memory reads and
streamed disk extraction use that reader and retain end-of-stream checksum
checks. LHA listing walks headers without decoding payloads, and selective
reads skip unrelated members. Failed WHDLoad staging is discarded before
its extraction can be promoted. User limits are documented in
[WHDLoad support](../guide/whdload.md).

Parser fuzzers and stable regression replay share `fuzz/harnesses/`. The
[testing guide](../../tests/README.md) and
[fuzzing instructions](../../fuzz/README.md) describe retained crashes and
scheduled campaigns.

### Desktop file opening

`media::classify` distinguishes ZIP games from floppy archives using member
names and CHD disks from CDs using metadata. Unknown files retain caller-specific
fallbacks: the legacy CLI ROM path or the drop handler's floppy content sniffing.
The CLI collects positional paths before classifying them, detects conflicting
boot targets, and applies image overrides to `RawConfig` before validation.
This keeps the running machine, swap playlist and configuration screen consistent.

Windows shell commands and Linux desktop entries pass files to this CLI path.
On macOS, `window/macos_documents.rs` registers an `aevt/odoc` Apple-event handler
before winit starts pumping events and re-registers at AppKit's will-finish-launch
notification, before initial document delivery. It leaves winit's application delegate intact,
queues file URLs for the main loop, and starts an independent CLI session per
open request. Only the full desktop binary enables this bridge; player frontends
do not. The untouched initial window yields after spawning its document session;
a running guest or an edited launcher stays open. The bridge owns its handler
for the event loop's lifetime and unregisters it when the app is dropped.

On a logged-in macOS desktop, run
`python3 packaging/macos/test-document-open.py /path/to/Copperline.app` to verify
cold and warm Finder delivery. It signs a temporary app copy with an isolated
bundle ID, uses intentional ROM-read failures to observe the CLI handoff, checks
that an existing control connection survives, and unregisters its test bundle.
Linux AppImage CI runs `packaging/linux/test-desktop-setup.py` against the actual
package, including Exec quoting, MIME detection, reinstall and removal. Windows
installer lifecycle CI checks both registry hives and unchanged extension defaults.

## The big picture

The native entry point catches fatal errors and returns status 1. Once the
arguments identify an interactive session, a desktop launch also shows a
native error dialog. Windows retains the result of its console-ownership
check; the Linux desktop entry supplies a leading internal `--desktop`
marker, consumed before CLI parsing; LaunchServices sets
`COPPERLINE_DESKTOP_LAUNCH=1` through the macOS bundle's `LSEnvironment`.
The environment marker is read through `envcfg`. Syntax errors, capture and
benchmark runs, headless debugger/control servers, listing commands, and
internal helper actions use stderr only, even with a desktop marker.
Redirected streams alone never enable dialogs. Launcher Run failures keep
their existing status-line recovery path, and guest/expectation exit codes
still come from the session verdict.

Copperline's emulated machine runs synchronously on the main thread inside
winit's event loop. There is no emulation thread and no locking between CPU
and chipset: each turn of the loop (`Emulator::step_frame`,
`src/emulator.rs`) advances the deterministic core a frame's worth of
emulated time, cycle-stepping the CPU and the chipset together. By default,
the completed-frame renderer runs one frame behind on a worker thread; set
`COPPERLINE_THREADED_RENDER=0` to use the synchronous renderer for
comparison. A second worker presents the composed frame to the GPU
surface (`COPPERLINE_THREADED_PRESENT=0` presents from the main thread),
so neither the texture upload nor the vsync wait sits in the emulation
loop's turn. With no UI over the picture, the scaler pass samples the
presentation buffer directly rather than a CPU copy of it.

The winit window is only the default frontend. With the default `frontend`
cargo feature disabled, the crate builds as the portable headless core plus
the frontend-independent presentation helpers (`video/present_common.rs`),
with no desktop dependencies. The browser (WebAssembly) frontend in
`crates/copperline-web` wraps that surface ([](../guide/browser.md)), and
CI runs `cargo check --no-default-features` to keep it portable. Native
default builds also enable the `profile-stats` feature for detailed
MMIO-poll and render-phase diagnostics. The browser dependency
deliberately leaves it disabled: browser status still
measures coarse core and render cost at the wrapper boundary, but the
instruction and renderer hot paths do not maintain native-only counters or
sample host clocks.

The [libretro frontend](../guide/libretro.md) builds against that same portable
surface. Its caller supplies pacing and synchronous audio/video/input callbacks.
`Emulator::step_video_frame` advances to the next hardware field using the
precise stepping path shared with netplay, whereas desktop `step_frame` may
end a CPU-budget quantum within a field. `Agnus::nominal_frame_cck` supplies
the mean field length, including alternating interlace fields and NTSC lines,
for frontend refresh reporting. The adapter uses the shared renderer and TV
presentation helpers, keeps floppy writes in memory until eject/unload, and
wraps the shared chunked machine representation with media and pending-input
state. Frontend checkpoints include a separate CPU/Bus rollback-latch chunk
and omit zlib compression, since RetroArch takes a checkpoint every field.
The loader checks the schema and machine before adopting any components.
CD paths are resolved through a thread-scoped mapping of verified immutable
sources. WHDLoad uses fixed-timestamp OFS images with session sector overlays,
so rollback neither accesses a live directory mount nor persists guest writes.

The flow of a frame:

1. The frame loop hands the CPU an instruction budget. The CPU executes
   one instruction at a time through the `m68k` core, and every memory
   access the instruction makes is routed through the bus adapter and
   *billed in colour clocks* (CCK, 3.546895 MHz -- the chip bus clock).
   The experimental `[cpu] jit` runs batches instead, bounded by hardware
   deadlines: up to 4096 instructions of code in fast RAM or ROM, one
   instruction of code in chip RAM. It reads fast RAM and ROM directly, so
   only chip-bus and device accesses take the bus adapter (see
   [](cpu.md)). The precise CPU loop selects its diagnostic-capable or
   branch-free normal form once per slice. Arming a debugger, trace,
   watchpoint, waveform PC trigger or diagnostic recorder selects the
   former; normal and browser runs therefore do not retest every inactive
   hook after every instruction. An instruction-granular control stop
   retains the unfinished budget and its `STOP` fast-forward state in
   `Emulator`; resume completes that same quantum
   before starting another, so a host-side observation cannot move an
   emulated interrupt race by repartitioning the execution loop.
2. Advancing the clock for a CPU access also advances everything else:
   Agnus beam counters, Copper fetches, blitter slots, Paula audio and disk
   DMA, CIA timers. (Devices the CPU can only observe through their
   registers are ticked in batches, flushed before any access that could
   observe them; see
   [deferred timed-device ticks](timing.md#deferred-timed-device-ticks).)
   The chip bus is arbitrated per colour clock, so a CPU chip-RAM access
   that loses arbitration genuinely waits ([](timing)).
3. When the CPU sits in `STOP`, the loop fast-forwards device time to the
   next event (timer underflow, raised interrupt) instead of spinning. A
   CPU polling a flag in fast RAM or its caches, in a loop proven to repeat
   exactly, has that loop's turns retired the same way up to the same event
   ([](cpu.md#skipping-wait-loops)).
4. Render-relevant register writes (by Copper or CPU) are recorded as
   beam-position events. At the frame boundary, the bus turns the completed
   frame's events, chip-RAM snapshot, display geometry, and Agnus blanking
   latches into an owned `RenderInput` envelope. Large immutable RAM and
   bitplane-row snapshots are reference-counted across the handoff; the
   renderer replays that frozen data, never the live chipset state
   ([](video.md)).
5. In the default path `window.rs` sends `RenderInput` to the
   `copperline-render` worker while the main thread advances the next frame.
   The worker paints into a CPU framebuffer, owns the deinterlacer history,
   and returns a presentation buffer tagged with the emulated frame. The
   main thread supplies chrome and overlay state to `copperline-present`.
   That worker handles ordinary chipset and RTG presentation, including
   composing unobstructed CRT, bezel and tinted pictures. The main thread
   reclaims the GPU for surface changes, debugger painting and output
   screenshots. Winit window operations stay on the main thread
   ([](video.md)).
6. A recording pairs mixer samples with completed render results and sends
   them to a bounded encoder queue. For screenshots, frame dumps, debugger
   stepping, and run-to-PC commands, the window code waits for the worker result for the
   exact emulated frame being captured or inspected. For normal interactive
   display, one frame of presentation latency is allowed.
7. For the interactive window the loop sleeps to pace emulated time to
   wall-clock; for headless captures it does not. The emulated result is
   identical either way -- pacing only schedules host work.

Window presentation goes through `window/presenter.rs`. After a successful
draw callback, it calls winit's `pre_present_notify` before pixels submits
and presents the buffer. Native Wayland uses that notification to request
a compositor frame callback for subsequent redraws. A surface acquisition
that times out or reports occlusion does not arm a callback, because no
buffer will be committed. On macOS the present worker skips the call: the
hint is a no-op there, and every winit window method would wait on the
main thread. This schedules host redraws independently of the emulated
clock. `COPPERLINE_PRESENT_PROFILE=1` enables per-attempt CPU timings for
acquisition/upload, draw-command recording, and submission; these do not
measure GPU completion or display scanout.

Every texture upload for a frame (the picture the scaler samples, the RTG
board frame and its UI atlas) runs inside that draw callback, after the
surface has been acquired. A wgpu queue write is staged until the next
submit, and a skipped present has none: macOS reports a covered, minimized
or other-Space window as occluded, and pixels returns that as `Ok(())`
without submitting. Uploading before the acquire left one staged copy of
the frame behind for every frame the window stayed hidden, so an RTG
session in a covered window grew by its board frame size times the refresh
rate (about 95 MB/s at 800x600 16-bit) until the host ran out of memory.
As a backstop, `presenter.rs` submits an empty command list whenever a
present does not reach pixels' own submit, which flushes anything still
staged.

The main presentation path uses the **main thread** (event loop, core,
and pacer), the **`copperline-render`** and **`copperline-present`**
workers, and the **cpal audio callback**. Rendering and presentation pass
owned buffers and immutable shared snapshots; audio passes samples through
a lock-free ring buffer. Enabled devices and services can create
additional workers, including copperhf file I/O and debugger socket
handling. The pacer and the audio callback are
latency-critical and can optionally be given above-normal scheduling priority
(`[emulation] realtime_priority`, `src/priority.rs`); see
[](timing) for what that does per platform.

## The Bus

`Bus` (`src/bus.rs`) owns all shared machine state: chip/slow/fast RAM and
ROM (`Memory`), both CIAs, the RTC, all custom-chip state (Agnus, Copper,
blitter, Paula, Denise), the floppy controller, the Zorro chain, and the
optional Gayle, PCMCIA, Fat Gary/Ramsey/Super DMAC/A4000 IDE, Akiko, CDTV,
uaelib, freezer cartridge, and video-slot subsystems. Everything routes
through it; there is exactly one owner for every register.

The CPU-visible memory map:

| Range | Contents |
|---|---|
| `$000000` - chip top | Chip RAM (256K-2M; ROM overlaid at `$0` after reset until CIA-A releases /OVL) |
| `$200000` - | Zorro II space (fast RAM autoconfig boards) |
| `$BFE001` / `$BFD000` | CIA-A (odd bytes, /LDS) and CIA-B (even bytes, /UDS); mirrored through `$A00000`-`$BFFFFF` on the Gary boards |
| `$B80000` | Akiko (CD32 only) |
| `$C00000` | Slow ("ranger") RAM, up to 512K |
| `$DA0000` / `$DE1000` | Gayle IDE task file / Gayle ID and status (A600/A1200) |
| `$DC0000` | Battery RTC (MSM6242 or RP5C01, according to configuration) |
| `$DD0000` / `$DD2020` | A3000 Super DMAC / A4000 motherboard IDE |
| `$DE0000` | Fat Gary and Ramsey registers (A3000/A4000) |
| `$DFF000` | Custom-chip register window |
| `$E80000` | Zorro autoconfig window (on a CDTV the DMAC is first in the chain) |
| `$E00000` / `$F00000` | Extended ROM (CD32 / CDTV) |
| `$F80000` | Kickstart ROM (512 KiB); mirrored at `$E00000` by Gary and Gayle, and at `$A80000`-`$B7FFFF` by Gayle |
| `$40000000`+ | Zorro III space (32-bit CPUs) |

MMIO stubs cover every "gap" region DiagROM probes during fast-RAM
detection, so probing software sees bus-like behaviour everywhere.

On the small-box machines (A1000/A500/A2000/CDTV), Gary's coarse decode
mirrors the custom-chip registers throughout the chip-register space where
nothing else answers: the ranger space above the fitted slow RAM in
`$C00000`-`$D7FFFF`, the reserved `$D80000`-`$DBFFFF` pages, and
`$DE0000`-`$DFEFFF` (`CpuBus::custom_reg_page_offset`). Kickstart's
slow-RAM sizing depends on this: exec probes each 256K step by writing
INTENA at `$xxF09A` and reading INTENAR at `$xxF01C`, extending RAM until
the mirror answers -- on a floating bus KS 1.2 sizes RAM into unmapped
space and dies on a yellow screen. Gayle does not select these aliases.
Fat Gary selects the custom chips at `$C00000–$CFFFFF` and
`$DFC000–$DFFFFF`. Its separate interrupt-enable latch occupies the four
4 KiB pages immediately below the latter window. Whichever part selects
them, the chips receive only the register address lines RGA8-RGA1, so the
register bank repeats every `$200` inside a selected page: `$DFF200` is
`$DFF000` again.

Gary asserts /VPA for all of `$A00000`-`$BFFFFF` and takes the two CIA chip
selects straight from address lines: CIA-A wherever A12 is low, CIA-B
wherever A13 is low, both where both are, neither where both are high
(A2000 PALEN equation `/VPA = /AS*A23*/A22*A21`). `$BFE001` and `$BFD000`
are the addresses that select exactly one chip. CIA-A is wired to D7-D0 and
CIA-B to D15-D8, and on these boards every cycle in the range keeps those
lanes: a word cycle reads CIA-B in its high byte and CIA-A in its low one
and writes each chip from its own byte; a lane no selected chip drives
floats, and a byte read of that lane reaches no chip, so it has none of a
register read's side effects; a byte write is on both halves of the 68000
data bus and reaches every selected chip. With neither chip selected the
E-clock cycle still runs. A long access is two such word cycles. Gayle and
Fat Gary decode the two 4 KiB pages `$BFE000` and `$BFD000` and nothing
else; their cycles are not yet split by lane.

While OVL is asserted, Gary and Gayle select ROM throughout the low 2 MiB
(Gary specification 2.1.3, Gayle specification 2.0). The 512 KiB ROM
repeats four times, and writes leave the underlying chip RAM intact. On Fat
Gary the overlay ends at `$07FFFF`. Gary takes OVL from CIA-A PA0, so a
program can assert it again. Gayle keeps it in an internal latch that reset
sets and the first write to any CIA-A register clears; nothing but reset
sets it again. (The Gayle specification names CIA1 at `$BFD000` as the chip
whose write clears the latch. Kickstart 2 and 3 open with `CLR.B $BFE001`
while the port is still all inputs and write nothing to `$BFD000` before
they need chip RAM at zero, so the latch has to follow CIA-A.) The first
A2000 boards used discrete PALs whose /ROMEN equation selects the ROM in
the first and last 512 KiB of the bank and nothing in between; no profile
models that board. The A1000 has its own boot ROM and writable control
store.

The same decoders mirror the Kickstart ROM above the expansion space.
Gary selects it at `$E00000`-`$E7FFFF` as well as `$F80000`, and Gayle at
`$E00000`-`$E7FFFF` and `$A80000`-`$B7FFFF`. A second ROM fitted at
`$E00000` takes the place of the mirror there. The A1000, the CDTV and the
Fat Gary boards have no mirror.

The `A2000` profile fits the B2000 Rev 6.x motherboard, with an 8372A
Agnus, OCS Denise, 1 MiB of chip RAM, an MSM6242 clock and the DIP Buster.
Its Gary supplies the small-box decode above. The five Buster request
lines follow physical slot order. The A3000 and A4000 have a Super Buster
bridging their local and expansion buses. CIA-A TOD takes VSYNC and the
A2000 CPU and ISA slots have no independently emulated card. See
[Buster and Super Buster](timing.md#buster-and-super-buster).

A CPU read of an address no region claims floats to the last value the
chip data bus carried (`Bus.data_bus`), as on real Agnus-arbitrated
hardware -- not a fixed all-ones pattern. DMA fetches drive that bus, and
so do a 68000's or 68010's own fetches and writes, because those CPUs share
the 16-bit chip data bus with Agnus (`note_cpu_data_bus` in `src/cpu.rs`);
an unmapped read straight after an instruction fetch therefore floats to
the instruction stream. The 68020 and later run on their own local bus and
do not echo their transfers into it. The difference from a constant
matters: software that chases a pointer off into unmapped space (e.g. a
filesystem walking a corrupted buffer-cache chain) can loop forever on a
fixed value, where the ever-changing floating value lets the chase wander
to a zero terminator as on silicon. Device windows that decode their own
floating bus keep their own values -- e.g. the A2091 board's unpopulated
XT-interface bytes read `$FF` from its own model, not the chip data bus.

A CPU read of an undriven custom-register offset uses the register bus.
On OCS and ECS the model returns `$FFFF` unless display, audio, Copper or
blitter DMA drove a word in the colour clock immediately before the CPU
grant. In that case it returns the DMA word, even when the transfer was
in the tail of the previous CPU cycle. Disk slots reserve bandwidth only.
OCS BLTDDAT (`$000`) retains the shared bus residue. OCS DENISEID
(`$07C`) stays at `$FFFF` to prevent false ECS detection.

This matters for 68000 read-modify-write instructions. With the register
bus idle, `bset #0,$DFF02E` reads `$FF` and writes `$FF` on both byte lanes.
The write sets COPCON bit 1 (CDANG), allowing the Copper to access the
blitter registers. The debugger can inspect the internal latch separately.

AGA keeps the shared bus residue for undriven reads. Each driven word
cycle recharges the bus, so `move.l $DFF01E,d0` can read INTREQR in both
halves. A read of write-only BPLCON3 can pick up a stray LOCT bit and
redirect subsequent palette writes to the low nibbles.

## Direct executable boot support

`runprog.rs` stages `RunBoot:` and mounts the executable directory as
`RunProg:`. The generated Startup-Sequence runs through the guest's normal
CLI and LoadSeg path, which also supplies the debugger's hunk relocation
and entry stop. It includes the relocatable 68000 commands built from
`guest/run-tools/`: `FailAt`, `CD`, `Stack`, `Echo`, `Execute`, and
`Done`. Their checked-in executables are embedded in Copperline and
written into the boot volume's `C` directory, so installations need no
external command archive or compiler.

The commands use Exec/DOS 1.x calls and public Process/CLI fields. They change
the CLI failure threshold and default command stack, acquire the working
directory lock, and write the completion marker through ordinary DOS I/O:
`Done` records the program's return code in `RunBoot:done`, which
`--exit-on-return` reads back as the process exit status.
CLI, DAP, and staging share stack-size validation matching the guest helper,
so the startup script cannot silently ignore an unsupported size.
No ROM identification, host-side state patch, or emulator trap is involved;
newer shells resolve their internal commands normally. The optional detached
path uses the ROM's `Run`/`EndCLI` commands and requires Kickstart 2.0+ or
AROS. The bundled `Execute` hands the generated script to the child CLI;
it rejects nested scripts and does not perform parameter substitution.
See [direct launching](../guide/run.md).

## Determinism and the host boundary

With fixed configuration, media, clock seeds, and timestamped inputs,
the core advances deterministically. Audio is generated in emulated time;
window pacing and render-worker scheduling do not change the guest timeline.
This supports repeatable headless captures and snapshot replay.

Host services can supply additional inputs or retain effects outside a
snapshot:

- A fitted RTC reads the host's local time unless seeded with
  `[machine] rtc_time` / `--rtc-time`. A seed advances in emulated time;
  `--rtc-frozen` holds it constant. `COPPERLINE_RTC_FIXED_SECS` is the
  older fixed-UTC override.
- Live host-directory mounts expose file contents and timestamps, and a
  directory given to an `[ide]`/`[scsi]` drive is built into an image with
  its files' timestamps. In both cases the volume's own date is fixed
  rather than read from the host clock, because a machine without an RTC
  sets its system time from the boot volume
  ([host filesystem service](peripherals.md)). File-backed hard disks and
  physical disks retain writes made after a snapshot.
- Network, serial, MIDI, and sampler input can depend on external devices
  or services. A real host serial port (`[serial] mode = "device"`) is
  live I/O like networking: its bytes and handshake lines arrive on the
  host's clock, the port is never part of a save state (a load reopens
  it and pushes the restored machine's DTR/RTS and line rate onto it),
  and an adapter pulled mid-run reads as an unplugged cable. Physical
  floppy drives also require wall-clock pacing.
- The host clipboard (`[clipboard] share`, `clipboard.rs`) is live host
  state. It reaches the guest only through the windowed session's poll or
  a control-protocol `clipboard.set`, never from the board itself, so a
  headless run never depends on it: a headless run with the bridge fitted
  (`--clipboard`, so a windowed recording replays on the same machine)
  executes the same timeline as one with no host traffic. The bridge is
  off by default and fitted only when the configuration asks for it (never
  under netplay; `Config::resolve_clipboard_share`). It is a unit of the
  services board, and an autoconfig board the guest did not ask for moves
  every Exec allocation behind it, which makes a different machine from
  the one the configuration describes.

Use fixed image files and scripted inputs for deterministic regression
tests. See [save-state boundaries](savestate.md#determinism-boundaries) for
what a restore can reproduce. Some audio decoders also have
[platform-dependent floating-point rounding](mhi.md#copperline-implementation-notes).

### Input scripting and recording (`inputrec.rs`)

Scripted input (`--press-after` and friends, or a `--script` file) fires
at the first frame boundary at-or-after each event's emulated timestamp.
The input recorder (window shortcut / `--record-input`) produces those
scripts from a live session by combining two capture styles: direct
hooks where event identity matters (the keyboard choke point
`handle_amiga_key_event`, floppy inserts, freezer-cartridge button presses)
and a once-per-quantum diff of the live `InputState` for each port's
configured device: mouse buttons and motion, joystick/CD32 controls, or
analogue positions. Wrapped quadrature counter deltas become `mouse-after`
directives. Port-device changes themselves are not recorded, so replay must
use the same port configuration. Two details keep record-then-replay
byte-identical: recorded timestamps are the emulated times the events
were *applied* (frame boundaries, not the wall-clock moment the host
delivered them), and times/holds are floored -- never rounded -- to
milliseconds, because rounding a boundary time up would push the
replayed event one frame late. The end-to-end gate is the same as for
save states: record a scripted run, replay the recording, `cmp` the
screenshots. User-facing usage is in
[Input scripts and recording](../guide/headless.md#input-recording-and-script-files).

## Guest debug information

The debug-information loader maps ELF allocatable sections onto hunks in
elf2hunk's section order. For relocatable ELF (`ET_REL`), whose sections can
all have address zero, it assigns distinct internal 32-bit addresses and
materializes DWARF and call-frame sections with `R_68K_32` / `R_68K_PC32`
relocations applied. Section symbols and ordinary symbols retain their
section identity; references to debug sections remain section offsets.
RELA uses its explicit signed addend, while REL uses the stored big-endian
word. These internal addresses map back to hunk offsets and then to the
runtime bases reported by LoadSeg; guest memory is untouched. Linked ELF
keeps its linker addresses and already-relocated section bytes, including
when `--emit-relocs` retains relocation records. Unsupported relocations
or invalid relocation targets/offsets produce a section-specific diagnostic.
See the [DAP reference](../debugger/dap.md#debug-information) for supported
toolchains and variable-location expressions.

## Debug transport and WASM resource boundaries

The unauthenticated GDB drivers and TCP DAP adapter share
`debugger::bind_debug_listener`: resolve the address once, require every
resolved IP to be loopback unless the caller explicitly enables remote
debugging, then bind those same resolved addresses. The authenticated CCP
transport retains its existing address handling. Control tokens come from
`getrandom`'s OS source with errors propagated to startup, and appear only
in JSON handoff files, never the startup log. Explicit handoff paths are
replaced atomically; automatic paths are owned by the server and removed
when it drops. See the [control protocol](../debugger/control.md).

`WasmRuntime::instantiate` installs a Wasmtime `StoreLimits` limiter before
instantiating each plugin. Its one memory (320 MiB) and one table (65,536
elements) limits also cover reset-created stores and host-initiated memory
growth on restore. The limiter is host state, so this adds no serialized
field or save-state format version. See [WASM boards](../zorro.md#wasm-plugin-boards).

## envcfg: environment variables are startup settings

All `COPPERLINE_*` knobs are read through `src/envcfg.rs`, which snapshots
the entire environment once into a static map on first access. Hot paths
(per-instruction, per-cycle) consult these knobs; a live `std::env::var`
call there would take the process-wide environment lock millions of times a
second and starve the audio thread of the same lock.

Three consequences for contributors:

- Never call `std::env::var*` for a `COPPERLINE_*` knob -- use
  `envcfg::flag` / `envcfg::var`.
- Values cannot change at runtime; every knob is a startup setting.
- On genuinely hot paths (per pixel, per colour clock, per device tick),
  even `envcfg::flag`/`envcfg::var` are too expensive: each call hashes the
  variable name to probe the snapshot map. Cache the value once through a
  `OnceLock` helper next to the call site -- see `dbg_cia_on()` and
  `diag_blt_slots()` in `src/bus.rs` or `clamp_planes_setting()` in
  `src/video/bitplane.rs` for the pattern. (A per-pixel `envcfg::var` call
  in the playfield decoder once cost ~20% of total host CPU.)

The standalone player (`crates/copperline-player`) calls `envcfg::seal()`
before anything reads the environment. The snapshot then omits every
`COPPERLINE_*` variable, so a shipped game exposes no diagnostic or
debugging knobs.
