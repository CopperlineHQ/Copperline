; Sprite vertical comparators on the vertical blank's last line.
;
; PAL line $19 (NTSC $14) is the line where sprite DMA fetches each
; channel's first control-word pair of the field, but the vertical
; comparators still count it as vertical blank: a VSTART (or VSTOP) equal
; to that line matches neither when the fetched or written control word
; lands nor at any later line start. The first line a sprite can display
; is the one after, $1A. A channel whose first pair names line $19 fetches
; no data and waits, pointer parked on its next pair, for VSTOP.
;
; Regression example: A.S.S. by Essence runs sprite DMA over a garbage
; sprite list in its transition to the circles part. One pair put VSTART
; on line $19; starting the channel there consumed a whole field of the
; list as sprite data, and the walk reached the frame where the next
; part switches sprite DMA off with seven channels armed, painting a
; full-height bar over the circles (issue #1059).
;
;   SPR0 (colour 17, red), h-byte $70 (HSTART=$E0): first pair VSTART=$19
;     VSTOP=$60, second pair VSTART=$80 VSTOP=$C0, then 64 data lines and a
;     terminator. The first pair must not start the channel: VSTOP $60
;     loads the second pair and the 64 lines show as a block at
;     v=$80..$BF. Starting at $1A instead reads the second pair and the
;     data as sprite lines from the top of the frame (a block at
;     v=$1B..$5A) and nothing at $80.
;   SPR2 (colour 21, green), h-byte $88 (HSTART=$110): VSTART=$1A
;     VSTOP=$F0, a full-height bar: line $1A, the first line after the
;     blank, starts DMA normally.
;   SPR4 (colour 25, cyan), h-byte $A0 (HSTART=$140): the list starts with
;     a $0000/$0000 pair, so the line $19 fetch leaves the channel idle.
;     The Copper then writes SPR4CTL (VSTOP=$1FF, never reached) and
;     SPR4POS (VSTART=$19) on line $19 itself, after the DMA slots. That
;     write is held off too: nothing must appear at x=$140. Starting the
;     channel would paint the 64 data lines from v=$1A.
;
; Expected settled render: the 16-px white ruler, a red block at x=$E0
; from v=$80 to $BF, a green bar at x=$110 from the top of the frame to
; v=$EF, and nothing at x=$140.
;
; vAmiga (tools/vamiga-ref.sh) holds the comparators off for lines
; below $1A (PAL), as does the Minimig sprite DMA engine (its vbl term
; covers line $19).
CUST   equ $dff000
RULER  equ $40000
DESC0  equ $48000
DESC2  equ $48400
DESC4  equ $48800
TERM   equ $48c00
CLIST  equ $60000
FILLW  equ 14336

        lea CUST,a6
        move.w #$7fff,$9a(a6)
        move.w #$7fff,$9c(a6)
        move.w #$7fff,$96(a6)
        lea RULER,a0
        move.w #FILLW-1,d0
.fr:    move.w #$8000,(a0)+       ; 1 white px every 16 lo-res px
        dbra d0,.fr

        ; ---- SPR0: pair on line $19, then the block's pair and data ----
        lea DESC0,a0
        move.w #$1970,(a0)+       ; POS  v=$19 h-byte=$70 (HSTART=$E0)
        move.w #$6000,(a0)+       ; CTL  vstop=$60
        move.w #$8070,(a0)+       ; POS  v=$80 h-byte=$70
        move.w #$c000,(a0)+       ; CTL  vstop=$C0
        moveq #64-1,d0
.s0:    move.w #$ffff,(a0)+       ; DATA -> colour 17
        move.w #$0000,(a0)+       ; DATB
        dbra d0,.s0
        clr.w (a0)+
        clr.w (a0)+

        ; ---- SPR2: full-height bar from line $1A ----
        lea DESC2,a0
        move.w #$1a88,(a0)+       ; POS  v=$1A h-byte=$88 (HSTART=$110)
        move.w #$f000,(a0)+       ; CTL  vstop=$F0
        move.w #$f0-$1a-1,d0
.s2:    move.w #$ffff,(a0)+       ; DATA -> colour 21
        move.w #$0000,(a0)+       ; DATB
        dbra d0,.s2
        clr.w (a0)+
        clr.w (a0)+

        ; ---- SPR4: idle pair, then data a reset-line poke must not use ----
        lea DESC4,a0
        clr.w (a0)+               ; POS  $0000
        clr.w (a0)+               ; CTL  $0000
        moveq #64-1,d0
.s4:    move.w #$ffff,(a0)+       ; DATA -> colour 25
        move.w #$0000,(a0)+       ; DATB
        dbra d0,.s4
        clr.w (a0)+
        clr.w (a0)+

        lea TERM,a0
        clr.w (a0)+
        clr.w (a0)+

        ; ---- copper list ----
        lea CLIST,a1
        move.l #$01001200,(a1)+   ; BPLCON0: 1 plane
        move.l #$01020000,(a1)+   ; BPLCON1
        move.l #$01080000,(a1)+   ; BPL1MOD
        move.l #$00920038,(a1)+   ; DDFSTRT
        move.l #$009400d0,(a1)+   ; DDFSTOP
        move.l #$008e2c81,(a1)+   ; DIWSTRT
        move.l #$00902cc1,(a1)+   ; DIWSTOP
        move.l #$01800113,(a1)+   ; COLOR00 dark blue
        move.l #$01820fff,(a1)+   ; COLOR01 white ruler
        move.l #$01a20f00,(a1)+   ; COLOR17 red   (SPR0)
        move.l #$01aa00f0,(a1)+   ; COLOR21 green (SPR2)
        move.l #$01b200ff,(a1)+   ; COLOR25 cyan  (SPR4)
        move.l #$00e00004,(a1)+   ; BPL1PT = $40000
        move.l #$00e20000,(a1)+
        move.l #$01200004,(a1)+   ; SPR0PT = DESC0
        move.l #$01228000,(a1)+
        move.l #$01240004,(a1)+   ; SPR1PT = TERM
        move.l #$01268c00,(a1)+
        move.l #$01280004,(a1)+   ; SPR2PT = DESC2
        move.l #$012a8400,(a1)+
        move.l #$012c0004,(a1)+   ; SPR3PT = TERM
        move.l #$012e8c00,(a1)+
        move.l #$01300004,(a1)+   ; SPR4PT = DESC4
        move.l #$01328800,(a1)+
        move.l #$01340004,(a1)+   ; SPR5PT = TERM
        move.l #$01368c00,(a1)+
        move.l #$01380004,(a1)+   ; SPR6PT = TERM
        move.l #$013a8c00,(a1)+
        move.l #$013c0004,(a1)+   ; SPR7PT = TERM
        move.l #$013e8c00,(a1)+

        ; Line $19, colour clock $40 (past every sprite DMA slot): start
        ; SPR4 by register writes on the vertical blank's last line.
        move.l #$1941fffe,(a1)+   ; WAIT vp=$19 hp=$40
        move.l #$0162ff02,(a1)+   ; SPR4CTL vstop=$1FF (EV8), unreachable
        move.l #$016019a0,(a1)+   ; SPR4POS vstart=$19 h-byte=$A0

        move.l #$fffffffe,(a1)+
        move.l #CLIST,$80(a6)
        move.w d0,$88(a6)
        move.w #$83a0,$96(a6)     ; DMAEN|BPLEN|COPEN|SPREN
.l:     bra.s .l
