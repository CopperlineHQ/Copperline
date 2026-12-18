; SPDX-License-Identifier: GPL-3.0-or-later
; PAL A500 stream check. Assemble with vasm -Fhunkexe and boot with exe2adf.
; Takes over the machine until reset. The Copper draws the moving bar so
; the CPU can sleep between fields even on a busy streaming host.

        section code,code
start:
        move.l  4.w,a6
        lea     init(pc),a5
        jsr     -30(a6)                 ; exec.library Supervisor()
init:
        move.w  #$2700,sr
        lea     $dff000,a6
        move.w  #$7fff,$09a(a6)         ; disable interrupts
        move.w  #$7fff,$096(a6)         ; stop OS display DMA
        move.w  #$0200,$100(a6)         ; COLOR00 across the screen
        lea     wave,a0
        move.l  a0,$0a0(a6)
        move.l  a0,$0b0(a6)
        move.w  #8,$0a4(a6)
        move.w  #8,$0b4(a6)
        move.w  #504,$0a6(a6)           ; left, 440 Hz
        move.w  #336,$0b6(a6)           ; right, 660 Hz
        clr.w   $0a8(a6)
        clr.w   $0b8(a6)
        lea     display,a1
        move.l  a1,$080(a6)             ; COP1LC
        addq.l  #4,a1                   ; first moving WAIT
        move.w  #$8283,$096(a6)         ; master, Copper, AUD0 and AUD1
        lea     vblank(pc),a0
        move.l  a0,$6c.w                ; level 3 autovector on the 68000
        move.w  #$7fff,$09c(a6)
        move.w  #$c020,$09a(a6)         ; vertical blank only
        moveq   #0,d4                   ; field in sweep
        moveq   #0,d5                   ; channel

frame:
        stop    #$2000
        move.w  #$0123,d2
        cmp.w   #5,d4
        bhs.s   quiet
        move.w  #$0789,d2               ; flash and tone for five fields
        tst.w   d5
        bne.s   right
        move.w  #24,$0a8(a6)
        bra.s   buttons
right:
        move.w  #24,$0b8(a6)
        bra.s   buttons
quiet:
        clr.w   $0a8(a6)
        clr.w   $0b8(a6)
buttons:
        btst    #6,$bfe001              ; left mouse button
        bne.s   stick
        move.w  #$0c40,d2
stick:
        btst    #7,$bfe001              ; port 2 fire
        bne.s   draw
        move.w  #$00b5,d2
draw:
        move.w  d2,$180(a6)
        move.w  d2,14(a1)
        move.w  d4,d0
        lsl.w   #2,d0
        add.w   #54,d0                  ; top 54..250, bottom before line 256
        move.b  d0,(a1)
        addq.w  #4,d0
        move.b  d0,8(a1)
        addq.w  #1,d4
        cmp.w   #50,d4
        blo.s   frame
        moveq   #0,d4
        eori.w  #1,d5
        bra.s   frame

vblank:
        move.w  #$0020,$09c(a6)
        rte

        section samples,data_c
display:
        dc.w    $2801,$fffe             ; let the CPU patch both WAITs first
        dc.w    $3601,$fffe,$0180,$0fff
        dc.w    $3a01,$fffe,$0180,$0123
        dc.w    $ffff,$fffe
wave:
        dc.b    0,37,68,89,96,89,68,37,0,-37,-68,-89,-96,-89,-68,-37
