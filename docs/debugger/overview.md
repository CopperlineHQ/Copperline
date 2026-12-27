# Debugging overview

Copperline ships with several debugging interfaces aimed at different workflows,
from inspecting a glitching sprite in a running game to stepping C/assembly in
VS Code or bisecting a chipset regression across two builds.

## Which tool should I use?

| Goal | Best tool | Start here |
|---|---|---|
| Inspect live registers, sprites, Copper lists, blits, DMA slots, and RAM with zero setup | **Debug workspace** (`Cmd+B` / `Alt+B`) | [](window.md) |
| Type monitor commands, set quick breakpoints/watchpoints, poke memory, dump traces | **Debugger console** | [](console.md) |
| Step through common Amiga bugs (sprites, Copper, blitter, memory corruption) | **Worked recipes** | [](workflows.md) |
| Debug C or assembly by source line in VS Code (vasm `LINE`, amiga-gcc DWARF, ELF) | **VS Code + DAP** (`tools/vscode-copperline`) | [](vscode.md), [](dap.md) |
| Visual CPU/DMA profiler, Copper/bitmap/blitter views in Bartman's VS Code extension | **VS Code (Bartman fork) + GDB** | [](vscode-bartman.md), [](gdb.md) |
| Attach `m68k-amigaos-gdb` or another 68k GDB client directly | **GDB remote stub** (`--gdb`) | [](gdb.md) |
| Step backwards from a crash or bad register write | **Reverse execution** | [](reverse.md) |
| Profile hot functions, bus-wait stalls, or measure guest code coverage | **Profiling & coverage** | [](profiling.md) |
| Inspect exact colour-clock chip-bus signals in GTKWave | **VCD waveforms** (`--waveform`) | [](waveform.md) |
| Automate debugging from scripts or AI coding agents (JSON-RPC / MCP) | **Control protocol** (`copperline-ctl`) | [](control.md) |
| Trigger traces, dumps, or screenshots non-interactively during a headless run | **Headless debugger** (`COPPERLINE_DBG_*`) | [](headless.md) |
| Find the exact frame/instruction where two builds or configs diverge | **A/B divergence finder** (`copperline-ctl diverge`) | [](diverge.md) |
| Test guest filesystem recovery against deterministic read/write disk errors | **Disk-fault injection** | [](disk-fault.md) |

## How the debugging tools connect

```text
                           +-------------------------------+
                           |     Copperline core (Bus)     |
                           |  Breakpoints, watches, ring   |
                           |  history, profiler, VCD trace |
                           +---+-----------+-----------+---+
                               |           |           |
          +--------------------+           |           +--------------------+
          v                                v                                v
  Built-in desktop UI               Headless / CLI                  Network / IDE servers
  - Debug workspace (Cmd+B)         - COPPERLINE_DBG_*              - --gdb (GDB stub)
  - Frame Analyzer                  - --waveform out.vcd            - --control / --control-gui
  - Console tab                     - --coverage out.lcov                 |
  - Rewind / Reverse step                                                 v
                                                                   copperline-ctl
                                                                   - CLI & --repl
                                                                   - --dap (VS Code)
                                                                   - --mcp (AI agents)
                                                                   - diverge / profile
```

Every debugging surface sits on the same deterministic core: enabling
breakpoints, traces, profiling, or waveforms never changes the colour-clock
timeline of the emulated machine (except when `[cpu] jit = true` falls back to
precise timing with a log warning).

## Number-base and switch pitfalls

Different debugger interfaces inherit the conventions of their ecosystems (Amiga
monitors, GDB, environment variables). Watch out for these mismatches:

```{warning}
**Numeric bases and boolean switches are NOT uniform across all tools:**

- **Watchpoint / MMIO / dump `LEN`:** **Hex** in the UI `MMIO` pane and console
  `MWATCH` / `COPPERLINE_DBG_RAMDUMP`, **decimal** in `COPPERLINE_DBG_WATCH`,
  and **decimal unless prefixed with `$` or `0x`** in `COPPERLINE_DBG_MMIO`.
- **Copper instruction count:** **Decimal** in the console (`COPPER 16`),
  **hex** in GDB (`monitor copper 40`).
- **Headless debugger switches:** Any `COPPERLINE_DBG_*` switch turns **ON**
  simply by being present in the environment—even `COPPERLINE_DBG_COPPER=0` or
  `=false` enables it! Unset the variable to disable it. By contrast,
  `COPPERLINE_WAIT_SKIP=0` parses boolean values.
- **Reverse execution and memory pokes:** Editing RAM or registers by hand is
  not recorded in the reverse-execution journal; stepping backward across a
  manual poke replays the unmodified timeline.
```

## Security note for remote interfaces

`--gdb`, `--control`, `--control-gui`, and `copperline-ctl --dap-listen` bind
to loopback (`127.0.0.1`) by default. Pass `--allow-remote-debugging` only on a
trusted network: any client that reaches the GDB or DAP port has full control
over the emulated machine and any host paths it can open. See `SECURITY.md`.
