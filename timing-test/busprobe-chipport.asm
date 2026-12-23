; SPDX-License-Identifier: GPL-3.0-or-later
; A3000/A4000 with motherboard fast RAM. Run from a cold boot of the probe
; disk. Width of the CPU port onto chip RAM, drawn as five bands whose
; heights are the raster lines 1000 passes of a loop take, one loop per band
; from top to bottom:
;
;  1  MOVE.W (chip RAM),Dn       one cycle
;  2  MOVE.L (chip RAM),Dn       one 32-bit cycle: as tall as band 1
;  3  MOVE.W Dn,(chip RAM)       one cycle
;  4  MOVE.L Dn,(chip RAM)       one 32-bit cycle: as tall as band 3
;  5  MOVE.L INTENAR,Dn          two 16-bit cycles
;
; Fat Gary ends a chip RAM cycle with DSACK0 and DSACK1 together, a 32-bit
; port, and a register cycle with DSACK1 alone, a 16-bit one (Fat Gary
; specification, "Chip RAM" and "Chip Registers"). The A3000's chip RAM is
; 32 bits wide behind four 74F646 transceivers onto D31-D0 (schematic
; 313311, chip RAM sheet), so the ECS Agnus on its 16-bit half does not
; narrow the CPU's path. On a 16-bit port bands 2 and 4 would each be a
; cycle a pass taller than bands 1 and 3.
; On real A3000s the word and longword costs are equal as well: bustest
; reads either in 774 ns and writes either in 573 ns.
; The loops run from motherboard RAM with the instruction cache on and the
; data cache off, so the accesses under test are the only chip bus traffic.
; Each loop starts at the top of line $21, so the heights do not depend on
; when the probe was entered.
; No emulator reference: vAmiga has no A3000 or A4000.
CUST    equ     $dff000
PASSES  equ     1000
CAP     equ     36
RAM     equ     $07e00000

        machine 68040
        move.w  296(a6),d7       ; ExecBase AttnFlags
        jsr     -150(a6)         ; exec.library/SuperState
        move.w  #$2700,sr
        lea     $60000,sp
        moveq   #0,d0
        btst    #3,d7            ; 68040
        beq.s   .m030
        cpusha  bc
        movec   d0,cacr
        movec   d0,tc
        move.l  #$00008000,d0    ; instruction cache on, data cache off
        movec   d0,cacr
        bra.s   .physical
.m030:  machine 68030
        movec   d0,cacr
        clr.l   -(sp)
        pmove   (sp),tc
        addq.l  #4,sp
        moveq   #$09,d0          ; clear and enable the instruction cache
        movec   d0,cacr
.physical:
        lea     CUST,a6
        move.w  #$7fff,$09a(a6)
        move.w  #$7fff,$09c(a6)
        move.w  #$7fff,$096(a6)
        lea     loops(pc),a0     ; the loops, to motherboard RAM
        lea     RAM,a2
        move.w  #(loopend-loops)/4-1,d0
.copy:  move.l  (a0)+,(a2)+
        dbra    d0,.copy
        lea     bands(pc),a5
        lea     scratch,a1
        moveq   #0,d2
        lea     RAM,a4
        moveq   #5-1,d6
.next:  bsr.s   measure
        lea     16(a4),a4
        dbra    d6,.next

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
        LOOP    <move.w (a1),d1>
        LOOP    <move.l (a1),d1>
        LOOP    <move.w d2,(a1)>
        LOOP    <move.l d2,(a1)>
        LOOP    <move.l $01c(a6),d1>
        cnop    0,16
loopend:

BAND    macro
        dc.w    (\1<<8)|$07,$fffe,$0180,\2
        dc.w    (\1<<8)|$07,$fffe,$0180,$0000
        endm

clist:  dc.w    $0180,$0000
bands:  BAND    $30,$0fff
        BAND    $58,$02c4
        BAND    $80,$0fc2
        BAND    $a8,$0f4c
        BAND    $d0,$04cf
        dc.w    $ffff,$fffe
        cnop    0,4
scratch: dc.l   0
