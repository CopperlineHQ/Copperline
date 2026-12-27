# WinUAE state import

Copperline can import a supported WinUAE `.uss` AmigaStateFile and profile
its resumed frames. Supply the exact Kickstart used to create it:

```sh
copperline --factory kickstart.rom --load-uss scene.uss --noaudio \
  --screenshot-after 0.1 scene.png
copperline-ctl profile scene.uss --rom kickstart.rom \
  --frames 2 --out out/scene
```

The importer derives the CPU model, chipset and RAM sizes and restores the
saved register values. CPU clocks use Copperline's model defaults; WinUAE
speed and JIT preferences are not carried over. If the ROM's CRC does not
match, the error names the Kickstart the state needs, from Copperline's ROM
database. The importer ignores host paths and any ROM image embedded in the
USS, so supply your own matching ROM. A 256 KiB ROM may be mirrored in
Copperline's 512 KiB ROM window.

Copperline discards one reconstructed video frame automatically. Scheduled
times then follow Copperline's new emulated timeline, which already includes
that frame, not the source emulator's timestamps. `--load-uss` cannot be
combined with `--load-state`, `--run`, `--whdload`, or positional disk images.
An explicit configuration can supply matching disk images and host
preferences, but the USS hardware configuration takes precedence.

`copperline-ctl profile` accepts 1-100 frames and writes a native capture
with screenshots, DMA slots and instruction/register samples. Add
`--format bartman --out scene.profile` for the fixed PAL binary used by
Bartman's `ProfileFile` reader. See [profiling](../debugger/profiling.md).

## Coverage

This is an approximate interchange path for resident code that owns the
chipset, not a way to profile frames of any title. Discarding a warm-up frame
cannot reconstruct missing expansion hardware, media state, or an unfinished
operation.

| USS state | Import behaviour |
|---|---|
| ASF framing, plain/zlib chunks | Length and aggregate limits checked; truncated data and duplicate mandatory chunks rejected. |
| CPU | 68000-68060 registers, SR, USP/ISP/MSP, VBR and cache controls; 68EC020 address width retained. Active MMU, FPU chunks, 24-bit addressing on 68030+, and halted CPUs rejected. Cache contents/prefetch are reconstructed. |
| CHIP, DISK | Compact and full register layouts; custom latches, Copper lists, bitplane pointers, blitter configuration, interrupt/DMA controls and disk pointer/sync. Active blits and disk DMA rejected. |
| CHPX | Validated boot-ROM overlay flags; other emulator-specific machine preferences are not restored. |
| AGAC, SPR0-7, AUD0-3 | 24-bit palette, sprite pointers/position/data/arming, audio pointers/lengths/period/volume and current sample state. Shift pipelines are approximate. |
| CIAA/B | Ports, timer counters/latches, control registers, interrupt state and TOD/alarm/latch; supports older 30-byte and extended chunks. |
| CRAM, BRAM | Chip RAM and slow RAM. |
| FRAM, ZRAM, EXPA | Fixed Zorro II/III RAM mappings from the saved expansion bases. |
| A3K1, A3K2 | Motherboard RAM below and CPU-slot RAM above `$08000000`, within Copperline's supported limits. |
| ROM | One 256/512 KiB Kickstart, verified by size/CRC. Extension/board ROM states rejected. |
| DSK/DSD, input, RTC | Drive position/backing media, keyboard/input and real-time-clock internals are not restored; omitted chunks are reported. |
| CPUX/CPUT, CYCS, CHPD/CHSL, BPLX, BLIT/BLTX | Emulator-specific pipelines/event timing are reconstructed rather than replayed. Programmable beam timing is not restored. |
| FSYS/FSYC/FSYP, BORO, PRAM/ZCRM, DMAC, CD32/CDTV, P96 | Unsupported mounted filesystems, board/RTG RAM, storage and CD hardware states are rejected. |

A short resumed capture may succeed even when the next disk access would
fail. Configure matching disks for continued use, and check the resumed
scene before relying on its profile. The importer neither follows saved
host filesystem paths nor reconstructs filesystem handles.

## What works and known limits

WinUAE `.uss` import is aimed primarily at **frame profiling self-contained
demos and resident Amiga code** that already own the chipset in memory (for
example, feeding a snapshot into `copperline-ctl profile --format bartman` for
Bartman's VS Code profiler).

- **Works well:** Self-contained OCS, ECS, and AGA demo scenes and resident
  code where disk DMA and blits are idle at the snapshot instant.
- **Rejected cleanly at load:** States captured mid-blit or mid-disk-DMA,
  states with active MMU/FPU state, unsupported expansion/board ROMs, or
  mounted host filesystems / RTG / CD32 / CDTV hardware state.
- **Not cycle-identical to WinUAE:** Copperline discards one warm-up frame and
  resumes under its own hardware timing models, so verify the first captured
  frame visually before relying on a profile.

The wire format and field ordering follow
[WinUAE's savestate implementation](https://github.com/BartmanAbyss/WinUAE/blob/master/savestate.cpp)
and its CPU/custom/CIA/audio chunk writers. See
[import internals](../internals/savestate.md#winuae-interchange).
