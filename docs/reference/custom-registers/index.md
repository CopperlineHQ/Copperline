# Custom chip registers

These pages document the Amiga custom chip registers relative to `$DFF000` and supply Copperline's IO Map, debugger console, control protocol, DAP adapter, and VS Code register tree. Access directions give the usual CPU-visible mode; individual pages note exceptions such as AGA palette readback. Debugger views can also inspect internal latches behind write-only registers.

Field names follow Amiga Hardware Reference Manual terminology. `(ECS/AGA)` and `(AGA)` mark chipset-specific fields, and `(not emulated)` marks fields or registers that have no effect in Copperline (some remain stored for debugger inspection).

## Common conventions

- **Bit-15 `SET/CLR` writes:** [DMACON](096-DMACON.md), [INTENA](09A-INTENA.md), [INTREQ](09C-INTREQ.md), [ADKCON](09E-ADKCON.md) treat bit 15 as a mode bit: writing bit 15 = `1` sets every other bit that is `1` in the word; writing bit 15 = `0` clears every other bit that is `1` in the word. Bits written as `0` are left unchanged.
- **Read/write register pairs:** Status registers live at separate read offsets from their write strobes -- [DMACONR](002-DMACONR.md)/[DMACON](096-DMACON.md), [INTENAR](01C-INTENAR.md)/[INTENA](09A-INTENA.md), [INTREQR](01E-INTREQR.md)/[INTREQ](09C-INTREQ.md), [ADKCONR](010-ADKCONR.md)/[ADKCON](09E-ADKCON.md), [VPOSR](004-VPOSR.md)/[VPOSW](02A-VPOSW.md), [VHPOSR](006-VHPOSR.md)/[VHPOSW](02C-VHPOSW.md), [POTGOR](016-POTGOR.md)/[POTGO](034-POTGO.md), [SERDATR](018-SERDATR.md)/[SERDAT](030-SERDAT.md), [DSKDATR](008-DSKDATR.md)/[DSKDAT](026-DSKDAT.md).

## Registers by subsystem

| Subsystem | Registers |
|---|---|
| **DMA, interrupts, and chip identification** | [DMACONR](002-DMACONR.md), [DMACON](096-DMACON.md), [INTENAR](01C-INTENAR.md), [INTENA](09A-INTENA.md), [INTREQR](01E-INTREQR.md), [INTREQ](09C-INTREQ.md), [ADKCONR](010-ADKCONR.md), [ADKCON](09E-ADKCON.md), [DENISEID](07C-DENISEID.md), [REFPTR](028-REFPTR.md), [NO-OP](1FE-NO-OP.md) |
| **Beam position and programmable display (ECS/AGA)** | [VPOSR](004-VPOSR.md), [VHPOSR](006-VHPOSR.md), [VPOSW](02A-VPOSW.md), [VHPOSW](02C-VHPOSW.md), [BEAMCON0](1DC-BEAMCON0.md), [HTOTAL](1C0-HTOTAL.md), [HSSTRT](1DE-HSSTRT.md), [HSSTOP](1C2-HSSTOP.md), [HBSTRT](1C4-HBSTRT.md), [HBSTOP](1C6-HBSTOP.md), [HCENTER](1E2-HCENTER.md), [VTOTAL](1C8-VTOTAL.md), [VSSTRT](1E0-VSSTRT.md), [VSSTOP](1CA-VSSTOP.md), [VBSTRT](1CC-VBSTRT.md), [VBSTOP](1CE-VBSTOP.md), [HHPOSW](1D8-HHPOSW.md), [HHPOSR](1DA-HHPOSR.md), [STREQU](038-STREQU.md), [STRVBL](03A-STRVBL.md), [STRHOR](03C-STRHOR.md), [STRLONG](03E-STRLONG.md) |
| **Blitter** | [BLTCON0](040-BLTCON0.md), [BLTCON0L](05A-BLTCON0L.md), [BLTCON1](042-BLTCON1.md), [BLTAFWM](044-BLTAFWM.md), [BLTALWM](046-BLTALWM.md), [BLTSIZE](058-BLTSIZE.md), [BLTSIZV](05C-BLTSIZV.md), [BLTSIZH](05E-BLTSIZH.md), [BLTAPTH](050-BLTAPTH.md), [BLTAPTL](052-BLTAPTL.md), [BLTBPTH](04C-BLTBPTH.md), [BLTBPTL](04E-BLTBPTL.md), [BLTCPTH](048-BLTCPTH.md), [BLTCPTL](04A-BLTCPTL.md), [BLTDPTH](054-BLTDPTH.md), [BLTDPTL](056-BLTDPTL.md), [BLTAMOD](064-BLTAMOD.md), [BLTBMOD](062-BLTBMOD.md), [BLTCMOD](060-BLTCMOD.md), [BLTDMOD](066-BLTDMOD.md), [BLTADAT](074-BLTADAT.md), [BLTBDAT](072-BLTBDAT.md), [BLTCDAT](070-BLTCDAT.md), [BLTDDAT](000-BLTDDAT.md) |
| **Copper** | [COPCON](02E-COPCON.md), [COP1LCH](080-COP1LCH.md), [COP1LCL](082-COP1LCL.md), [COP2LCH](084-COP2LCH.md), [COP2LCL](086-COP2LCL.md), [COPJMP1](088-COPJMP1.md), [COPJMP2](08A-COPJMP2.md), [COPINS](08C-COPINS.md) |
| **Display window, fetch, bitplanes, and collisions** | [DIWSTRT](08E-DIWSTRT.md), [DIWSTOP](090-DIWSTOP.md), [DIWHIGH](1E4-DIWHIGH.md), [DDFSTRT](092-DDFSTRT.md), [DDFSTOP](094-DDFSTOP.md), [FMODE](1FC-FMODE.md), [BPLCON0](100-BPLCON0.md), [BPLCON1](102-BPLCON1.md), [BPLCON2](104-BPLCON2.md), [BPLCON3](106-BPLCON3.md), [BPLCON4](10C-BPLCON4.md), [BPL1MOD](108-BPL1MOD.md), [BPL2MOD](10A-BPL2MOD.md), [CLXCON](098-CLXCON.md), [CLXCON2](10E-CLXCON2.md), [CLXDAT](00E-CLXDAT.md); pointers [BPL1PTH](0E0-BPL1PTH.md)..[BPL8PTL](0FE-BPL8PTL.md); data [BPL1DAT](110-BPL1DAT.md)..[BPL8DAT](11E-BPL8DAT.md); UHRES [BPLHDAT](07A-BPLHDAT.md), [BPLHSTRT](1D4-BPLHSTRT.md), [BPLHSTOP](1D6-BPLHSTOP.md), [BPLHMOD](1E6-BPLHMOD.md), [BPLHPTH](1EC-BPLHPTH.md), [BPLHPTL](1EE-BPLHPTL.md) |
| **Sprites** | Pointers [SPR0PTH](120-SPR0PTH.md)..[SPR7PTL](13E-SPR7PTL.md); position/control/data [SPR0POS](140-SPR0POS.md)..[SPR7DATB](17E-SPR7DATB.md); UHRES [SPRHDAT](078-SPRHDAT.md), [SPRHSTRT](1D0-SPRHSTRT.md), [SPRHSTOP](1D2-SPRHSTOP.md), [SPRHPTH](1E8-SPRHPTH.md), [SPRHPTL](1EA-SPRHPTL.md) |
| **Colour palette** | [COLOR00](180-COLOR00.md)..[COLOR31](1BE-COLOR31.md) (with AGA bank/lo-nibble select in [BPLCON3](106-BPLCON3.md)) |
| **Audio (Paula channels 0-3)** | [AUD0LCH](0A0-AUD0LCH.md)..[AUD0DAT](0AA-AUD0DAT.md), [AUD1LCH](0B0-AUD1LCH.md)..[AUD1DAT](0BA-AUD1DAT.md), [AUD2LCH](0C0-AUD2LCH.md)..[AUD2DAT](0CA-AUD2DAT.md), [AUD3LCH](0D0-AUD3LCH.md)..[AUD3DAT](0DA-AUD3DAT.md) (modulation in [ADKCON](09E-ADKCON.md)) |
| **Floppy disk (Paula)** | [DSKPTH](020-DSKPTH.md), [DSKPTL](022-DSKPTL.md), [DSKLEN](024-DSKLEN.md), [DSKDAT](026-DSKDAT.md), [DSKDATR](008-DSKDATR.md), [DSKBYTR](01A-DSKBYTR.md), [DSKSYNC](07E-DSKSYNC.md), [ADKCON](09E-ADKCON.md) |
| **Controller ports and serial UART** | [JOY0DAT](00A-JOY0DAT.md), [JOY1DAT](00C-JOY1DAT.md), [JOYTEST](036-JOYTEST.md), [POT0DAT](012-POT0DAT.md), [POT1DAT](014-POT1DAT.md), [POTGO](034-POTGO.md), [POTGOR](016-POTGOR.md), [SERDAT](030-SERDAT.md), [SERDATR](018-SERDATR.md), [SERPER](032-SERPER.md) |

## All registers by offset

| Offset | Register | Access | Chipset | Summary |
|---:|---|---|---|---|
| $000 | [BLTDDAT](000-BLTDDAT.md) | read | OCS/ECS/AGA | Blitter destination-data address, used only by blitter DMA. |
| $002 | [DMACONR](002-DMACONR.md) | read | OCS/ECS/AGA | Reports DMA enable state and blitter status. |
| $004 | [VPOSR](004-VPOSR.md) | read | OCS/ECS/AGA | Reads the long-field and long-line flags, the Agnus identification, and the high bits of the vertical beam position. |
| $006 | [VHPOSR](006-VHPOSR.md) | read | OCS/ECS/AGA | Reads the beam position, or the latched light-pen position when enabled. |
| $008 | [DSKDATR](008-DSKDATR.md) | read | OCS/ECS/AGA | Reads a raw disk data word from the selected ready track. |
| $00A | [JOY0DAT](00A-JOY0DAT.md) | read | OCS/ECS/AGA | Reads controller port 1's quadrature counters or digital joystick directions. |
| $00C | [JOY1DAT](00C-JOY1DAT.md) | read | OCS/ECS/AGA | Reads controller port 2's quadrature counters or digital joystick directions. |
| $00E | [CLXDAT](00E-CLXDAT.md) | read | OCS/ECS/AGA | Reads and clears the accumulated sprite/playfield collision flags. |
| $010 | [ADKCONR](010-ADKCONR.md) | read | OCS/ECS/AGA | Reads the disk, serial-break, and audio-modulation control latches. |
| $012 | [POT0DAT](012-POT0DAT.md) | read | OCS/ECS/AGA | Reads controller port 1's analogue measurement counters. |
| $014 | [POT1DAT](014-POT1DAT.md) | read | OCS/ECS/AGA | Reads controller port 2's analogue measurement counters. |
| $016 | [POTGOR](016-POTGOR.md) | read | OCS/ECS/AGA | Reads potentiometer pin levels and output-enable latches. |
| $018 | [SERDATR](018-SERDATR.md) | read | OCS/ECS/AGA | Reads serial receive data and transmit/receive status. |
| $01A | [DSKBYTR](01A-DSKBYTR.md) | read | OCS/ECS/AGA | Reads the latest disk byte and the disk DMA/sync flags. |
| $01C | [INTENAR](01C-INTENAR.md) | read | OCS/ECS/AGA | Reads interrupt-source enables and the master enable. |
| $01E | [INTREQR](01E-INTREQR.md) | read | OCS/ECS/AGA | Reads pending interrupt requests without acknowledging them. |
| $020 | [DSKPTH](020-DSKPTH.md) | write | OCS/ECS/AGA | Sets the upper word of the disk DMA pointer. |
| $022 | [DSKPTL](022-DSKPTL.md) | write | OCS/ECS/AGA | Sets the lower word of the disk DMA pointer. |
| $024 | [DSKLEN](024-DSKLEN.md) | write | OCS/ECS/AGA | Arms disk DMA, selects transfer direction, and sets the word count. |
| $026 | [DSKDAT](026-DSKDAT.md) | write | OCS/ECS/AGA | Supplies a raw word to the disk write path. |
| $028 | [REFPTR](028-REFPTR.md) | write | OCS/ECS/AGA | Refresh pointer register (not emulated). |
| $02A | [VPOSW](02A-VPOSW.md) | write | OCS/ECS/AGA | Writes the long-field flag and the high bits of the vertical beam counter. |
| $02C | [VHPOSW](02C-VHPOSW.md) | write | OCS/ECS/AGA | Writes the low vertical byte and horizontal beam position. |
| $02E | [COPCON](02E-COPCON.md) | write | OCS/ECS/AGA | Controls the Copper's access to low custom-register addresses. |
| $030 | [SERDAT](030-SERDAT.md) | write | OCS/ECS/AGA | Queues a serial transmit word, including its stop bit. |
| $032 | [SERPER](032-SERPER.md) | write | OCS/ECS/AGA | Sets serial bit timing and word length. |
| $034 | [POTGO](034-POTGO.md) | write | OCS/ECS/AGA | Controls the four potentiometer pins and starts analogue measurement. |
| $036 | [JOYTEST](036-JOYTEST.md) | write | OCS/ECS/AGA | Loads bits 7-2 of all four controller-port quadrature counters for testing. |
| $038 | [STREQU](038-STREQU.md) | write | OCS/ECS/AGA | Equalization-period sync strobe. |
| $03A | [STRVBL](03A-STRVBL.md) | write | OCS/ECS/AGA | Vertical-blank sync strobe. |
| $03C | [STRHOR](03C-STRHOR.md) | write | OCS/ECS/AGA | Horizontal sync strobe. |
| $03E | [STRLONG](03E-STRLONG.md) | write | OCS/ECS/AGA | Long-line sync strobe. |
| $040 | [BLTCON0](040-BLTCON0.md) | write | OCS/ECS/AGA | Selects source A shift, DMA channels, and the blitter minterm. |
| $042 | [BLTCON1](042-BLTCON1.md) | write | OCS/ECS/AGA | Selects area or line mode, source B shift, fill, and direction. |
| $044 | [BLTAFWM](044-BLTAFWM.md) | write | OCS/ECS/AGA | Masks source A on the first word of each blitter row. |
| $046 | [BLTALWM](046-BLTALWM.md) | write | OCS/ECS/AGA | Masks source A on the last word of each blitter row. |
| $048 | [BLTCPTH](048-BLTCPTH.md) | write | OCS/ECS/AGA | Sets the upper word of the blitter channel C DMA pointer. |
| $04A | [BLTCPTL](04A-BLTCPTL.md) | write | OCS/ECS/AGA | Sets the lower word of the blitter channel C DMA pointer. |
| $04C | [BLTBPTH](04C-BLTBPTH.md) | write | OCS/ECS/AGA | Sets the upper word of the blitter channel B DMA pointer. |
| $04E | [BLTBPTL](04E-BLTBPTL.md) | write | OCS/ECS/AGA | Sets the lower word of the blitter channel B DMA pointer. |
| $050 | [BLTAPTH](050-BLTAPTH.md) | write | OCS/ECS/AGA | Sets the upper word of the blitter channel A DMA pointer. |
| $052 | [BLTAPTL](052-BLTAPTL.md) | write | OCS/ECS/AGA | Sets the lower word of the blitter channel A DMA pointer. |
| $054 | [BLTDPTH](054-BLTDPTH.md) | write | OCS/ECS/AGA | Sets the upper word of the blitter channel D DMA pointer. |
| $056 | [BLTDPTL](056-BLTDPTL.md) | write | OCS/ECS/AGA | Sets the lower word of the blitter channel D DMA pointer. |
| $058 | [BLTSIZE](058-BLTSIZE.md) | write | OCS/ECS/AGA | Starts an OCS-compatible blit and supplies its height and width. |
| $05A | [BLTCON0L](05A-BLTCON0L.md) | write | ECS/AGA | Updates the blitter minterm without changing source shift or channel enables. |
| $05C | [BLTSIZV](05C-BLTSIZV.md) | write | ECS/AGA | Latches the extended blitter height for a later BLTSIZH start. |
| $05E | [BLTSIZH](05E-BLTSIZH.md) | write | ECS/AGA | Starts an ECS/AGA blit using the height in BLTSIZV. |
| $060 | [BLTCMOD](060-BLTCMOD.md) | write | OCS/ECS/AGA | Sets the signed row-end address adjustment for blitter channel C. |
| $062 | [BLTBMOD](062-BLTBMOD.md) | write | OCS/ECS/AGA | Sets the signed row-end address adjustment for blitter channel B. |
| $064 | [BLTAMOD](064-BLTAMOD.md) | write | OCS/ECS/AGA | Sets the signed row-end address adjustment for blitter channel A. |
| $066 | [BLTDMOD](066-BLTDMOD.md) | write | OCS/ECS/AGA | Sets the signed row-end address adjustment for blitter channel D. |
| $070 | [BLTCDAT](070-BLTCDAT.md) | write | OCS/ECS/AGA | Holds the source C word used by the blitter. |
| $072 | [BLTBDAT](072-BLTBDAT.md) | write | OCS/ECS/AGA | Holds the source B word used by the blitter. |
| $074 | [BLTADAT](074-BLTADAT.md) | write | OCS/ECS/AGA | Holds the source A word used by the blitter. |
| $078 | [SPRHDAT](078-SPRHDAT.md) | write | ECS/AGA | Latches the ECS UHRES sprite identifier/data word. |
| $07A | [BPLHDAT](07A-BPLHDAT.md) | write | ECS/AGA | UHRES bitplane identifier/data register (not emulated). |
| $07C | [DENISEID](07C-DENISEID.md) | read | ECS/AGA | Identifies ECS Denise or AGA Lisa. |
| $07E | [DSKSYNC](07E-DSKSYNC.md) | write | OCS/ECS/AGA | Sets the disk shifter's sync comparison word. |
| $080 | [COP1LCH](080-COP1LCH.md) | write | OCS/ECS/AGA | Sets the upper word of the Copper list 1 address. |
| $082 | [COP1LCL](082-COP1LCL.md) | write | OCS/ECS/AGA | Sets the lower word of the Copper list 1 address. |
| $084 | [COP2LCH](084-COP2LCH.md) | write | OCS/ECS/AGA | Sets the upper word of the Copper list 2 address. |
| $086 | [COP2LCL](086-COP2LCL.md) | write | OCS/ECS/AGA | Sets the lower word of the Copper list 2 address. |
| $088 | [COPJMP1](088-COPJMP1.md) | write | OCS/ECS/AGA | Restarts the Copper from COP1LC. |
| $08A | [COPJMP2](08A-COPJMP2.md) | write | OCS/ECS/AGA | Restarts the Copper from COP2LC. |
| $08C | [COPINS](08C-COPINS.md) | write | OCS/ECS/AGA | Copper instruction register address (not emulated). |
| $08E | [DIWSTRT](08E-DIWSTRT.md) | write | OCS/ECS/AGA | Sets the display-window start position. |
| $090 | [DIWSTOP](090-DIWSTOP.md) | write | OCS/ECS/AGA | Sets the display-window stop position. |
| $092 | [DDFSTRT](092-DDFSTRT.md) | write | OCS/ECS/AGA | Sets the horizontal bitplane-fetch start comparison. |
| $094 | [DDFSTOP](094-DDFSTOP.md) | write | OCS/ECS/AGA | Sets the horizontal bitplane-fetch stop comparison. |
| $096 | [DMACON](096-DMACON.md) | write | OCS/ECS/AGA | Sets or clears the DMA enables and blitter priority. |
| $098 | [CLXCON](098-CLXCON.md) | write | OCS/ECS/AGA | Selects sprite participation and bitplane matches for collision detection. |
| $09A | [INTENA](09A-INTENA.md) | write | OCS/ECS/AGA | Sets or clears interrupt-source enables and the master enable. |
| $09C | [INTREQ](09C-INTREQ.md) | write | OCS/ECS/AGA | Sets or clears pending interrupt requests. |
| $09E | [ADKCON](09E-ADKCON.md) | write | OCS/ECS/AGA | Sets or clears disk, serial-break, and audio-modulation controls. |
| $0A0 | [AUD0LCH](0A0-AUD0LCH.md) | write | OCS/ECS/AGA | Sets the upper word of audio channel 0's sample pointer. |
| $0A2 | [AUD0LCL](0A2-AUD0LCL.md) | write | OCS/ECS/AGA | Sets the lower word of audio channel 0's sample pointer. |
| $0A4 | [AUD0LEN](0A4-AUD0LEN.md) | write | OCS/ECS/AGA | Sets audio channel 0's DMA block length. |
| $0A6 | [AUD0PER](0A6-AUD0PER.md) | write | OCS/ECS/AGA | Sets audio channel 0's sample playback period. |
| $0A8 | [AUD0VOL](0A8-AUD0VOL.md) | write | OCS/ECS/AGA | Sets audio channel 0's volume latch. |
| $0AA | [AUD0DAT](0AA-AUD0DAT.md) | write | OCS/ECS/AGA | Holds the next two output samples for audio channel 0. |
| $0B0 | [AUD1LCH](0B0-AUD1LCH.md) | write | OCS/ECS/AGA | Sets the upper word of audio channel 1's sample pointer. |
| $0B2 | [AUD1LCL](0B2-AUD1LCL.md) | write | OCS/ECS/AGA | Sets the lower word of audio channel 1's sample pointer. |
| $0B4 | [AUD1LEN](0B4-AUD1LEN.md) | write | OCS/ECS/AGA | Sets audio channel 1's DMA block length. |
| $0B6 | [AUD1PER](0B6-AUD1PER.md) | write | OCS/ECS/AGA | Sets audio channel 1's sample playback period. |
| $0B8 | [AUD1VOL](0B8-AUD1VOL.md) | write | OCS/ECS/AGA | Sets audio channel 1's volume latch. |
| $0BA | [AUD1DAT](0BA-AUD1DAT.md) | write | OCS/ECS/AGA | Holds the next two output samples for audio channel 1. |
| $0C0 | [AUD2LCH](0C0-AUD2LCH.md) | write | OCS/ECS/AGA | Sets the upper word of audio channel 2's sample pointer. |
| $0C2 | [AUD2LCL](0C2-AUD2LCL.md) | write | OCS/ECS/AGA | Sets the lower word of audio channel 2's sample pointer. |
| $0C4 | [AUD2LEN](0C4-AUD2LEN.md) | write | OCS/ECS/AGA | Sets audio channel 2's DMA block length. |
| $0C6 | [AUD2PER](0C6-AUD2PER.md) | write | OCS/ECS/AGA | Sets audio channel 2's sample playback period. |
| $0C8 | [AUD2VOL](0C8-AUD2VOL.md) | write | OCS/ECS/AGA | Sets audio channel 2's volume latch. |
| $0CA | [AUD2DAT](0CA-AUD2DAT.md) | write | OCS/ECS/AGA | Holds the next two output samples for audio channel 2. |
| $0D0 | [AUD3LCH](0D0-AUD3LCH.md) | write | OCS/ECS/AGA | Sets the upper word of audio channel 3's sample pointer. |
| $0D2 | [AUD3LCL](0D2-AUD3LCL.md) | write | OCS/ECS/AGA | Sets the lower word of audio channel 3's sample pointer. |
| $0D4 | [AUD3LEN](0D4-AUD3LEN.md) | write | OCS/ECS/AGA | Sets audio channel 3's DMA block length. |
| $0D6 | [AUD3PER](0D6-AUD3PER.md) | write | OCS/ECS/AGA | Sets audio channel 3's sample playback period. |
| $0D8 | [AUD3VOL](0D8-AUD3VOL.md) | write | OCS/ECS/AGA | Sets audio channel 3's volume latch. |
| $0DA | [AUD3DAT](0DA-AUD3DAT.md) | write | OCS/ECS/AGA | Holds the next two output samples for audio channel 3. |
| $0E0 | [BPL1PTH](0E0-BPL1PTH.md) | write | OCS/ECS/AGA | Sets the upper word of bitplane 1's DMA pointer. |
| $0E2 | [BPL1PTL](0E2-BPL1PTL.md) | write | OCS/ECS/AGA | Sets the lower word of bitplane 1's DMA pointer. |
| $0E4 | [BPL2PTH](0E4-BPL2PTH.md) | write | OCS/ECS/AGA | Sets the upper word of bitplane 2's DMA pointer. |
| $0E6 | [BPL2PTL](0E6-BPL2PTL.md) | write | OCS/ECS/AGA | Sets the lower word of bitplane 2's DMA pointer. |
| $0E8 | [BPL3PTH](0E8-BPL3PTH.md) | write | OCS/ECS/AGA | Sets the upper word of bitplane 3's DMA pointer. |
| $0EA | [BPL3PTL](0EA-BPL3PTL.md) | write | OCS/ECS/AGA | Sets the lower word of bitplane 3's DMA pointer. |
| $0EC | [BPL4PTH](0EC-BPL4PTH.md) | write | OCS/ECS/AGA | Sets the upper word of bitplane 4's DMA pointer. |
| $0EE | [BPL4PTL](0EE-BPL4PTL.md) | write | OCS/ECS/AGA | Sets the lower word of bitplane 4's DMA pointer. |
| $0F0 | [BPL5PTH](0F0-BPL5PTH.md) | write | OCS/ECS/AGA | Sets the upper word of bitplane 5's DMA pointer. |
| $0F2 | [BPL5PTL](0F2-BPL5PTL.md) | write | OCS/ECS/AGA | Sets the lower word of bitplane 5's DMA pointer. |
| $0F4 | [BPL6PTH](0F4-BPL6PTH.md) | write | OCS/ECS/AGA | Sets the upper word of bitplane 6's DMA pointer. |
| $0F6 | [BPL6PTL](0F6-BPL6PTL.md) | write | OCS/ECS/AGA | Sets the lower word of bitplane 6's DMA pointer. |
| $0F8 | [BPL7PTH](0F8-BPL7PTH.md) | write | AGA | Sets the upper word of bitplane 7's DMA pointer. |
| $0FA | [BPL7PTL](0FA-BPL7PTL.md) | write | AGA | Sets the lower word of bitplane 7's DMA pointer. |
| $0FC | [BPL8PTH](0FC-BPL8PTH.md) | write | AGA | Sets the upper word of bitplane 8's DMA pointer. |
| $0FE | [BPL8PTL](0FE-BPL8PTL.md) | write | AGA | Sets the lower word of bitplane 8's DMA pointer. |
| $100 | [BPLCON0](100-BPLCON0.md) | write | OCS/ECS/AGA | Selects resolution, bitplane count, HAM, dual playfields, and beam controls. |
| $102 | [BPLCON1](102-BPLCON1.md) | write | OCS/ECS/AGA | Sets horizontal scroll for odd and even bitplane groups. |
| $104 | [BPLCON2](104-BPLCON2.md) | write | OCS/ECS/AGA | Sets playfield/sprite priorities and extended colour controls. |
| $106 | [BPLCON3](106-BPLCON3.md) | write | ECS/AGA | Controls ECS/AGA borders and blanking, and AGA sprite resolution and palette addressing. |
| $108 | [BPL1MOD](108-BPL1MOD.md) | write | OCS/ECS/AGA | Sets the row-end DMA pointer adjustment for the odd-numbered bitplanes. |
| $10A | [BPL2MOD](10A-BPL2MOD.md) | write | OCS/ECS/AGA | Sets the row-end DMA pointer adjustment for the even-numbered bitplanes. |
| $10C | [BPLCON4](10C-BPLCON4.md) | write | AGA | Applies the AGA bitplane colour XOR mask and sprite palette bases. |
| $10E | [CLXCON2](10E-CLXCON2.md) | write | AGA | Extends AGA collision matching to bitplanes 7 and 8. |
| $110 | [BPL1DAT](110-BPL1DAT.md) | write | OCS/ECS/AGA | Holds display data for bitplane 1. |
| $112 | [BPL2DAT](112-BPL2DAT.md) | write | OCS/ECS/AGA | Holds display data for bitplane 2. |
| $114 | [BPL3DAT](114-BPL3DAT.md) | write | OCS/ECS/AGA | Holds display data for bitplane 3. |
| $116 | [BPL4DAT](116-BPL4DAT.md) | write | OCS/ECS/AGA | Holds display data for bitplane 4. |
| $118 | [BPL5DAT](118-BPL5DAT.md) | write | OCS/ECS/AGA | Holds display data for bitplane 5. |
| $11A | [BPL6DAT](11A-BPL6DAT.md) | write | OCS/ECS/AGA | Holds display data for bitplane 6. |
| $11C | [BPL7DAT](11C-BPL7DAT.md) | write | AGA | Holds display data for bitplane 7. |
| $11E | [BPL8DAT](11E-BPL8DAT.md) | write | AGA | Holds display data for bitplane 8. |
| $120 | [SPR0PTH](120-SPR0PTH.md) | write | OCS/ECS/AGA | Sets the upper word of sprite 0's DMA pointer. |
| $122 | [SPR0PTL](122-SPR0PTL.md) | write | OCS/ECS/AGA | Sets the lower word of sprite 0's DMA pointer. |
| $124 | [SPR1PTH](124-SPR1PTH.md) | write | OCS/ECS/AGA | Sets the upper word of sprite 1's DMA pointer. |
| $126 | [SPR1PTL](126-SPR1PTL.md) | write | OCS/ECS/AGA | Sets the lower word of sprite 1's DMA pointer. |
| $128 | [SPR2PTH](128-SPR2PTH.md) | write | OCS/ECS/AGA | Sets the upper word of sprite 2's DMA pointer. |
| $12A | [SPR2PTL](12A-SPR2PTL.md) | write | OCS/ECS/AGA | Sets the lower word of sprite 2's DMA pointer. |
| $12C | [SPR3PTH](12C-SPR3PTH.md) | write | OCS/ECS/AGA | Sets the upper word of sprite 3's DMA pointer. |
| $12E | [SPR3PTL](12E-SPR3PTL.md) | write | OCS/ECS/AGA | Sets the lower word of sprite 3's DMA pointer. |
| $130 | [SPR4PTH](130-SPR4PTH.md) | write | OCS/ECS/AGA | Sets the upper word of sprite 4's DMA pointer. |
| $132 | [SPR4PTL](132-SPR4PTL.md) | write | OCS/ECS/AGA | Sets the lower word of sprite 4's DMA pointer. |
| $134 | [SPR5PTH](134-SPR5PTH.md) | write | OCS/ECS/AGA | Sets the upper word of sprite 5's DMA pointer. |
| $136 | [SPR5PTL](136-SPR5PTL.md) | write | OCS/ECS/AGA | Sets the lower word of sprite 5's DMA pointer. |
| $138 | [SPR6PTH](138-SPR6PTH.md) | write | OCS/ECS/AGA | Sets the upper word of sprite 6's DMA pointer. |
| $13A | [SPR6PTL](13A-SPR6PTL.md) | write | OCS/ECS/AGA | Sets the lower word of sprite 6's DMA pointer. |
| $13C | [SPR7PTH](13C-SPR7PTH.md) | write | OCS/ECS/AGA | Sets the upper word of sprite 7's DMA pointer. |
| $13E | [SPR7PTL](13E-SPR7PTL.md) | write | OCS/ECS/AGA | Sets the lower word of sprite 7's DMA pointer. |
| $140 | [SPR0POS](140-SPR0POS.md) | write | OCS/ECS/AGA | Sets sprite 0's vertical start and horizontal position. |
| $142 | [SPR0CTL](142-SPR0CTL.md) | write | OCS/ECS/AGA | Sets sprite 0's vertical stop, attachment, and extra position bits. |
| $144 | [SPR0DATA](144-SPR0DATA.md) | write | OCS/ECS/AGA | Holds sprite 0's low pixel bitplane. |
| $146 | [SPR0DATB](146-SPR0DATB.md) | write | OCS/ECS/AGA | Holds sprite 0's high pixel bitplane. |
| $148 | [SPR1POS](148-SPR1POS.md) | write | OCS/ECS/AGA | Sets sprite 1's vertical start and horizontal position. |
| $14A | [SPR1CTL](14A-SPR1CTL.md) | write | OCS/ECS/AGA | Sets sprite 1's vertical stop, attachment, and extra position bits. |
| $14C | [SPR1DATA](14C-SPR1DATA.md) | write | OCS/ECS/AGA | Holds sprite 1's low pixel bitplane. |
| $14E | [SPR1DATB](14E-SPR1DATB.md) | write | OCS/ECS/AGA | Holds sprite 1's high pixel bitplane. |
| $150 | [SPR2POS](150-SPR2POS.md) | write | OCS/ECS/AGA | Sets sprite 2's vertical start and horizontal position. |
| $152 | [SPR2CTL](152-SPR2CTL.md) | write | OCS/ECS/AGA | Sets sprite 2's vertical stop, attachment, and extra position bits. |
| $154 | [SPR2DATA](154-SPR2DATA.md) | write | OCS/ECS/AGA | Holds sprite 2's low pixel bitplane. |
| $156 | [SPR2DATB](156-SPR2DATB.md) | write | OCS/ECS/AGA | Holds sprite 2's high pixel bitplane. |
| $158 | [SPR3POS](158-SPR3POS.md) | write | OCS/ECS/AGA | Sets sprite 3's vertical start and horizontal position. |
| $15A | [SPR3CTL](15A-SPR3CTL.md) | write | OCS/ECS/AGA | Sets sprite 3's vertical stop, attachment, and extra position bits. |
| $15C | [SPR3DATA](15C-SPR3DATA.md) | write | OCS/ECS/AGA | Holds sprite 3's low pixel bitplane. |
| $15E | [SPR3DATB](15E-SPR3DATB.md) | write | OCS/ECS/AGA | Holds sprite 3's high pixel bitplane. |
| $160 | [SPR4POS](160-SPR4POS.md) | write | OCS/ECS/AGA | Sets sprite 4's vertical start and horizontal position. |
| $162 | [SPR4CTL](162-SPR4CTL.md) | write | OCS/ECS/AGA | Sets sprite 4's vertical stop, attachment, and extra position bits. |
| $164 | [SPR4DATA](164-SPR4DATA.md) | write | OCS/ECS/AGA | Holds sprite 4's low pixel bitplane. |
| $166 | [SPR4DATB](166-SPR4DATB.md) | write | OCS/ECS/AGA | Holds sprite 4's high pixel bitplane. |
| $168 | [SPR5POS](168-SPR5POS.md) | write | OCS/ECS/AGA | Sets sprite 5's vertical start and horizontal position. |
| $16A | [SPR5CTL](16A-SPR5CTL.md) | write | OCS/ECS/AGA | Sets sprite 5's vertical stop, attachment, and extra position bits. |
| $16C | [SPR5DATA](16C-SPR5DATA.md) | write | OCS/ECS/AGA | Holds sprite 5's low pixel bitplane. |
| $16E | [SPR5DATB](16E-SPR5DATB.md) | write | OCS/ECS/AGA | Holds sprite 5's high pixel bitplane. |
| $170 | [SPR6POS](170-SPR6POS.md) | write | OCS/ECS/AGA | Sets sprite 6's vertical start and horizontal position. |
| $172 | [SPR6CTL](172-SPR6CTL.md) | write | OCS/ECS/AGA | Sets sprite 6's vertical stop, attachment, and extra position bits. |
| $174 | [SPR6DATA](174-SPR6DATA.md) | write | OCS/ECS/AGA | Holds sprite 6's low pixel bitplane. |
| $176 | [SPR6DATB](176-SPR6DATB.md) | write | OCS/ECS/AGA | Holds sprite 6's high pixel bitplane. |
| $178 | [SPR7POS](178-SPR7POS.md) | write | OCS/ECS/AGA | Sets sprite 7's vertical start and horizontal position. |
| $17A | [SPR7CTL](17A-SPR7CTL.md) | write | OCS/ECS/AGA | Sets sprite 7's vertical stop, attachment, and extra position bits. |
| $17C | [SPR7DATA](17C-SPR7DATA.md) | write | OCS/ECS/AGA | Holds sprite 7's low pixel bitplane. |
| $17E | [SPR7DATB](17E-SPR7DATB.md) | write | OCS/ECS/AGA | Holds sprite 7's high pixel bitplane. |
| $180 | [COLOR00](180-COLOR00.md) | write | OCS/ECS/AGA | Sets colour register 0; AGA uses BPLCON3 banking and nibble selection. |
| $182 | [COLOR01](182-COLOR01.md) | write | OCS/ECS/AGA | Sets colour register 1; AGA uses BPLCON3 banking and nibble selection. |
| $184 | [COLOR02](184-COLOR02.md) | write | OCS/ECS/AGA | Sets colour register 2; AGA uses BPLCON3 banking and nibble selection. |
| $186 | [COLOR03](186-COLOR03.md) | write | OCS/ECS/AGA | Sets colour register 3; AGA uses BPLCON3 banking and nibble selection. |
| $188 | [COLOR04](188-COLOR04.md) | write | OCS/ECS/AGA | Sets colour register 4; AGA uses BPLCON3 banking and nibble selection. |
| $18A | [COLOR05](18A-COLOR05.md) | write | OCS/ECS/AGA | Sets colour register 5; AGA uses BPLCON3 banking and nibble selection. |
| $18C | [COLOR06](18C-COLOR06.md) | write | OCS/ECS/AGA | Sets colour register 6; AGA uses BPLCON3 banking and nibble selection. |
| $18E | [COLOR07](18E-COLOR07.md) | write | OCS/ECS/AGA | Sets colour register 7; AGA uses BPLCON3 banking and nibble selection. |
| $190 | [COLOR08](190-COLOR08.md) | write | OCS/ECS/AGA | Sets colour register 8; AGA uses BPLCON3 banking and nibble selection. |
| $192 | [COLOR09](192-COLOR09.md) | write | OCS/ECS/AGA | Sets colour register 9; AGA uses BPLCON3 banking and nibble selection. |
| $194 | [COLOR10](194-COLOR10.md) | write | OCS/ECS/AGA | Sets colour register 10; AGA uses BPLCON3 banking and nibble selection. |
| $196 | [COLOR11](196-COLOR11.md) | write | OCS/ECS/AGA | Sets colour register 11; AGA uses BPLCON3 banking and nibble selection. |
| $198 | [COLOR12](198-COLOR12.md) | write | OCS/ECS/AGA | Sets colour register 12; AGA uses BPLCON3 banking and nibble selection. |
| $19A | [COLOR13](19A-COLOR13.md) | write | OCS/ECS/AGA | Sets colour register 13; AGA uses BPLCON3 banking and nibble selection. |
| $19C | [COLOR14](19C-COLOR14.md) | write | OCS/ECS/AGA | Sets colour register 14; AGA uses BPLCON3 banking and nibble selection. |
| $19E | [COLOR15](19E-COLOR15.md) | write | OCS/ECS/AGA | Sets colour register 15; AGA uses BPLCON3 banking and nibble selection. |
| $1A0 | [COLOR16](1A0-COLOR16.md) | write | OCS/ECS/AGA | Sets colour register 16; AGA uses BPLCON3 banking and nibble selection. |
| $1A2 | [COLOR17](1A2-COLOR17.md) | write | OCS/ECS/AGA | Sets colour register 17; AGA uses BPLCON3 banking and nibble selection. |
| $1A4 | [COLOR18](1A4-COLOR18.md) | write | OCS/ECS/AGA | Sets colour register 18; AGA uses BPLCON3 banking and nibble selection. |
| $1A6 | [COLOR19](1A6-COLOR19.md) | write | OCS/ECS/AGA | Sets colour register 19; AGA uses BPLCON3 banking and nibble selection. |
| $1A8 | [COLOR20](1A8-COLOR20.md) | write | OCS/ECS/AGA | Sets colour register 20; AGA uses BPLCON3 banking and nibble selection. |
| $1AA | [COLOR21](1AA-COLOR21.md) | write | OCS/ECS/AGA | Sets colour register 21; AGA uses BPLCON3 banking and nibble selection. |
| $1AC | [COLOR22](1AC-COLOR22.md) | write | OCS/ECS/AGA | Sets colour register 22; AGA uses BPLCON3 banking and nibble selection. |
| $1AE | [COLOR23](1AE-COLOR23.md) | write | OCS/ECS/AGA | Sets colour register 23; AGA uses BPLCON3 banking and nibble selection. |
| $1B0 | [COLOR24](1B0-COLOR24.md) | write | OCS/ECS/AGA | Sets colour register 24; AGA uses BPLCON3 banking and nibble selection. |
| $1B2 | [COLOR25](1B2-COLOR25.md) | write | OCS/ECS/AGA | Sets colour register 25; AGA uses BPLCON3 banking and nibble selection. |
| $1B4 | [COLOR26](1B4-COLOR26.md) | write | OCS/ECS/AGA | Sets colour register 26; AGA uses BPLCON3 banking and nibble selection. |
| $1B6 | [COLOR27](1B6-COLOR27.md) | write | OCS/ECS/AGA | Sets colour register 27; AGA uses BPLCON3 banking and nibble selection. |
| $1B8 | [COLOR28](1B8-COLOR28.md) | write | OCS/ECS/AGA | Sets colour register 28; AGA uses BPLCON3 banking and nibble selection. |
| $1BA | [COLOR29](1BA-COLOR29.md) | write | OCS/ECS/AGA | Sets colour register 29; AGA uses BPLCON3 banking and nibble selection. |
| $1BC | [COLOR30](1BC-COLOR30.md) | write | OCS/ECS/AGA | Sets colour register 30; AGA uses BPLCON3 banking and nibble selection. |
| $1BE | [COLOR31](1BE-COLOR31.md) | write | OCS/ECS/AGA | Sets colour register 31; AGA uses BPLCON3 banking and nibble selection. |
| $1C0 | [HTOTAL](1C0-HTOTAL.md) | write | ECS/AGA | Sets the last horizontal colour-clock position of a programmable line. |
| $1C2 | [HSSTOP](1C2-HSSTOP.md) | write | ECS/AGA | Sets the programmable horizontal sync stop. |
| $1C4 | [HBSTRT](1C4-HBSTRT.md) | write | ECS/AGA | Sets the programmable horizontal blanking start. |
| $1C6 | [HBSTOP](1C6-HBSTOP.md) | write | ECS/AGA | Sets the programmable horizontal blanking stop. |
| $1C8 | [VTOTAL](1C8-VTOTAL.md) | write | ECS/AGA | Sets the last vertical line number of a programmable field. |
| $1CA | [VSSTOP](1CA-VSSTOP.md) | write | ECS/AGA | Sets the programmable vertical sync stop. |
| $1CC | [VBSTRT](1CC-VBSTRT.md) | write | ECS/AGA | Sets the programmable vertical blanking start. |
| $1CE | [VBSTOP](1CE-VBSTOP.md) | write | ECS/AGA | Sets the programmable vertical blanking stop. |
| $1D0 | [SPRHSTRT](1D0-SPRHSTRT.md) | write | ECS/AGA | UHRES sprite horizontal start register (not emulated). |
| $1D2 | [SPRHSTOP](1D2-SPRHSTOP.md) | write | ECS/AGA | UHRES sprite horizontal stop register (not emulated). |
| $1D4 | [BPLHSTRT](1D4-BPLHSTRT.md) | write | ECS/AGA | UHRES bitplane horizontal start register (not emulated). |
| $1D6 | [BPLHSTOP](1D6-BPLHSTOP.md) | write | ECS/AGA | UHRES bitplane horizontal stop register (not emulated). |
| $1D8 | [HHPOSW](1D8-HHPOSW.md) | write | ECS/AGA | Writes the UHRES horizontal-position latch. |
| $1DA | [HHPOSR](1DA-HHPOSR.md) | read | ECS/AGA | Reads the UHRES horizontal-position latch. |
| $1DC | [BEAMCON0](1DC-BEAMCON0.md) | write | ECS/AGA | Selects fixed or programmable beam timing and sync/blanking controls. |
| $1DE | [HSSTRT](1DE-HSSTRT.md) | write | ECS/AGA | Sets the programmable horizontal sync start. |
| $1E0 | [VSSTRT](1E0-VSSTRT.md) | write | ECS/AGA | Sets the programmable vertical sync start. |
| $1E2 | [HCENTER](1E2-HCENTER.md) | write | ECS/AGA | Latches the half-line sync position for interlaced timing. |
| $1E4 | [DIWHIGH](1E4-DIWHIGH.md) | write | ECS/AGA | Supplies extended display-window position bits on ECS/AGA. |
| $1E6 | [BPLHMOD](1E6-BPLHMOD.md) | write | ECS/AGA | UHRES bitplane modulo register (not emulated). |
| $1E8 | [SPRHPTH](1E8-SPRHPTH.md) | write | ECS/AGA | UHRES sprite pointer high word (not emulated). |
| $1EA | [SPRHPTL](1EA-SPRHPTL.md) | write | ECS/AGA | UHRES sprite pointer low word (not emulated). |
| $1EC | [BPLHPTH](1EC-BPLHPTH.md) | write | ECS/AGA | UHRES bitplane pointer high word (not emulated). |
| $1EE | [BPLHPTL](1EE-BPLHPTL.md) | write | ECS/AGA | UHRES bitplane pointer low word (not emulated). |
| $1FC | [FMODE](1FC-FMODE.md) | write | AGA | Selects AGA DMA fetch widths and scan doubling. |
| $1FE | [NO-OP](1FE-NO-OP.md) | write | ECS/AGA | Accepts a write without changing custom-chip state. |

## Maintaining this catalogue

`build.rs` compiles the individual register pages into the emulator (skipping this index page). Each register file keeps the same layout: the `# NAME`, `Offset:`, `Access:` and `Chipset:` lines, a one-paragraph summary (shown in the debugger), and a `## Bitfields` section. Individual pages must stay ASCII and sort by offset; validate edits with `cargo test --profile ci --locked --lib custom`.
