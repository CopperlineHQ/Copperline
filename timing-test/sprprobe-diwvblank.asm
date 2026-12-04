; Horizontal window flip-flop state carried in from above the display.
;
; Vertical sync sets Denise's horizontal DIW flip-flop, and the lines above
; the display then run it through the frame's own register history: a stop
; that matches there clears it, and a later write that moves both edges out
; of the counter's reach leaves it cleared. The screen is a solid white
; 1-plane playfield (DDFSTRT $38) on a red COLOR00 border, with sprites in
; front (BPLCON2 $24). Two manual (DATA-armed, sprite DMA off) 16-px bars
; sit on every line:
;
;   SPR0 (blue, COLOR17):  H=$90, left of DIWSTRT $C8.
;   SPR2 (green, COLOR21): H=$E0, right of it.
;
; Each frame the Copper starts with DIWSTRT H=$C8 / DIWSTOP H=$1C1, both
; reachable, so the flip-flop sets at $C8 and clears at $1C1 on every line
; and ends each line cleared. At v=$10, above the display, it writes
; DIWSTRT H=$01 and DIWSTOP H=$1E8. Neither edge matches: the counter runs
; $24..$1C7 and wraps to 2, and Denise only free-runs past those values on
; lines 0-8. The flip-flop stays cleared.
;
; Top band, v=$2C..$90: the window is closed. Playfield and both bars are
; red border.
;
; Bottom band, from v=$91: the Copper writes DIWSTRT H=$C8 at v=$90. The
; flip-flop sets there, the stop still never matches, so it carries open
; into every following line. The playfield shows white from its fetch
; origin, the blue bar shows over it left of DIWSTRT, and the green bar
; shows.
;
; A renderer that runs the lines above the display on the DIW values they
; end with (start $01, stop $1E8) never clears the flip-flop set at
; vertical sync, so it shows the top band like the bottom one. The carried
; open window itself is ddfprobe-diw1; sprite clipping by it is
; sprprobe-diwcarry.
CUST   equ $dff000
SCREEN equ $40000
FILLW  equ 14336
        lea CUST,a6
        move.w #$7fff,$9a(a6)
        move.w #$7fff,$9c(a6)
        move.w #$7fff,$96(a6)
        lea SCREEN,a0
        move.w #FILLW-1,d0
.f:     move.w #$ffff,(a0)+
        dbra d0,.f
        lea clist(pc),a0
        move.l a0,$80(a6)
        move.w d0,$88(a6)
        move.w #$8380,$96(a6)      ; DMAEN|BPLEN|COPEN (sprite DMA off)
.l:     bra.s .l
        cnop 0,4
clist:
        dc.w $0100,$1200           ; BPLCON0: 1 plane, colour on
        dc.w $0102,$0000
        dc.w $0104,$0024           ; BPLCON2: sprites in front of PF1
        dc.w $0108,$0000
        dc.w $010a,$0000
        dc.w $0180,$0f00           ; COLOR00 = red (border)
        dc.w $0182,$0fff           ; COLOR01 = white (playfield)
        dc.w $01a2,$000f           ; COLOR17 = blue (SPR0 index 1)
        dc.w $01aa,$00a0           ; COLOR21 = green (SPR2 index 1)
        dc.w $0092,$0038           ; DDFSTRT $38
        dc.w $0094,$00d0           ; DDFSTOP $D0
        dc.w $008e,$2cc8           ; DIWSTRT H=$C8
        dc.w $0090,$2cc1           ; DIWSTOP H=$1C1: clears every line
        dc.w $00e0,$0004           ; BPL1PT = $40000
        dc.w $00e2,$0000
        dc.w $0140,$2c48           ; SPR0POS H=$90
        dc.w $0142,$0000           ; SPR0CTL (disarms)
        dc.w $0146,$0000           ; SPR0DATB
        dc.w $0144,$ffff           ; SPR0DATA: arms a 16-px index-1 bar
        dc.w $0150,$2c70           ; SPR2POS H=$E0
        dc.w $0152,$0000           ; SPR2CTL (disarms)
        dc.w $0156,$0000           ; SPR2DATB
        dc.w $0154,$ffff           ; SPR2DATA: arms a 16-px index-1 bar
        dc.w $1001,$fffe           ; WAIT v=$10, above the display
        dc.w $008e,$2c01           ; DIWSTRT H=$01: never matches
        dc.w $0090,$2ce8           ; DIWSTOP H=$1E8: never matches
        dc.w $9001,$fffe           ; WAIT v=$90
        dc.w $008e,$2cc8           ; DIWSTRT H=$C8: sets, carries open
        dc.w $ffff,$fffe
