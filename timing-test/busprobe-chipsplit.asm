; SPDX-License-Identifier: GPL-3.0-or-later
; A1200 or A3000 (68020 or 68030). Run from a cold boot of the probe disk.
; When a longword of chip RAM costs the CPU more than one cycle of its 32-bit
; port, drawn as six bands whose heights are the raster lines 700 passes of a
; loop take, one loop per band from top to bottom:
;
;  1  MOVE.L at A1:A0 = 0        one cycle
;  2  MOVE.L at A1:A0 = 2        two cycles: taller than band 1
;  3  MOVE.W at A1:A0 = 1        one cycle: as tall as band 1
;  4  MOVE.W at A1:A0 = 3        two cycles: as tall as band 2
;  5  NOP, NOP, DBRA             instruction cache on
;  6  the same eight bytes       instruction cache off: taller than band 5
;
; The CPU runs a cycle for each aligned longword an operand touches (MC68020
; User's Manual, Table 5-6; MC68030 User's Manual, Table 7-6). It fetches
; opcodes a longword at a time into one 32-bit holding register, which works
; with the cache off as well (MC68020 User's Manual, 1.6; MC68030 User's
; Manual, 11.2.2): that saves the second word of a longword its cycle, but a
; loop of two longwords has to fetch both again on every pass.
; The loops run from chip RAM. In bands 1 to 5 they stay in the instruction
; cache, so the accesses under test are the only chip bus traffic. The data
; cache is off. Each loop starts at the top of line $21, so the heights do
; not depend on when the probe was entered.
; Real CPUs prefetch past the DBRA, which can add a fetch to each pass of
; band 6; that is not modelled. Not for a 68040 or 68060, which split a
; misaligned operand into aligned bytes and words.
; No emulator reference: vAmiga has no A1200 or A3000.
CUST    equ     $dff000
PASSES  equ     700
CAP     equ     32

        machine 68030
        move.w  296(a6),d7       ; ExecBase AttnFlags
        jsr     -150(a6)         ; exec.library/SuperState
        move.w  #$2700,sr
        lea     $60000,sp
        moveq   #0,d0
        movec   d0,cacr
        btst    #2,d7            ; 68030
        beq.s   .physical
        clr.l   -(sp)
        pmove   (sp),tc
        addq.l  #4,sp
.physical:
        lea     CUST,a6
        move.w  #$7fff,$09a(a6)
        move.w  #$7fff,$09c(a6)
        move.w  #$7fff,$096(a6)
        lea     bands(pc),a5
        lea     scratch(pc),a0
        lea     2(a0),a1
        lea     1(a0),a2
        lea     3(a0),a3
        lea     loops(pc),a4
        moveq   #$09,d0          ; clear and enable the instruction cache
        movec   d0,cacr
        moveq   #5-1,d6
.next:  bsr.s   measure
        lea     16(a4),a4
        dbra    d6,.next
        lea     -16(a4),a4       ; band 5's loop again
        moveq   #$08,d0          ; clear and disable it
        movec   d0,cacr
        bsr.s   measure

        lea     clist(pc),a0
        move.l  a0,$080(a6)
        move.w  d0,$088(a6)
        move.w  #$0200,$100(a6)
        move.w  #$8280,$096(a6)
.hold:  bra.s   .hold

; Runs the loop at (a4) from the top of line $21 and sets the height of the
; band at (a5) to the lines it took, then steps a5 to the next band.
measure:
.l20:   bsr.s   vpos
        cmpi.w  #$20,d1
        bne.s   .l20
.l21:   bsr.s   vpos
        cmpi.w  #$21,d1
        bne.s   .l21
        move.w  #PASSES-1,d0
        jsr     (a4)
        bsr.s   vpos
        subi.w  #$21,d1
        cmpi.w  #CAP,d1
        bls.s   .ok
        moveq   #CAP,d1
.ok:    add.b   d1,8(a5)
        lea     16(a5),a5
        rts

vpos:   move.l  $004(a6),d1
        lsr.l   #8,d1
        andi.w  #$07ff,d1
        rts

; One loop every 16 bytes.
LOOP    macro
        cnop    0,16
.l\@:   \1
        dbra    d0,.l\@
        rts
        endm

        cnop    0,16
loops:
        LOOP    <move.l (a0),d1>
        LOOP    <move.l (a1),d1>
        LOOP    <move.w (a2),d1>
        LOOP    <move.w (a3),d1>
        cnop    0,16
.pair:  nop
        nop
        dbra    d0,.pair
        rts

BAND    macro
        dc.w    (\1<<8)|$07,$fffe,$0180,\2
        dc.w    (\1<<8)|$07,$fffe,$0180,$0000
        endm

        cnop    0,4
clist:  dc.w    $0180,$0000
bands:  BAND    $2c,$0fff
        BAND    $4e,$02c4
        BAND    $70,$0fc2
        BAND    $92,$0f4c
        BAND    $b4,$04cf
        BAND    $d6,$0f82
        dc.w    $ffff,$fffe
        cnop    0,4
scratch: dc.l   0,0
