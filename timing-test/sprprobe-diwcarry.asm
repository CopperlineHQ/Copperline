; Sprite clip by the carried-open horizontal window flip-flop.
;
; Denise clips normal sprites with the horizontal DIW flip-flop, the same
; gate that opens the playfield, not with a DIWSTRT..DIWSTOP range. The
; screen is a solid white 1-plane playfield (DDFSTRT $38, fetch origin
; $81) on a red COLOR00 border, with sprites in front (BPLCON2 $24) and
; DIWSTRT H=$C8. Two manual (DATA-armed, sprite DMA off) 16-px bars sit on
; every line:
;
;   SPR0 (blue, COLOR17):  H=$90, left of DIWSTRT.
;   SPR2 (green, COLOR21): H=$E0, inside the window on every line.
;
; Top band, v=$2C..$90: DIWSTOP H=$E8 decodes to HSTOP $1E8, beyond the
; $1C7 wrap of Denise's horizontal counter, so the flip-flop never clears
; and carries open into every line. The playfield shows white from its
; fetch origin and the blue bar shows over it, left of DIWSTRT.
;
; Bottom band, from v=$91: the Copper writes DIWSTOP H=$C1 (HSTOP $1C1)
; at v=$90. The flip-flop now clears at the end of each line and sets
; again at $C8, so everything left of $C8 is red border: the blue bar
; disappears there, the green bar stays.
;
; A renderer that clips sprites to the register range instead of the
; flip-flop drops the blue bar from the top band too, leaving white
; playfield where the bar should be (issue #1037: Noodle Box's sprite text
; at H $85 under DIWSTRT $2CC1 / DIWSTOP $2CD1). The carried-open window
; itself is ddfprobe-diw1.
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
        dc.w $0090,$2ce8           ; DIWSTOP H=$1E8: never matches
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
        dc.w $9001,$fffe           ; WAIT v=$90
        dc.w $0090,$2cc1           ; DIWSTOP H=$1C1: closes every line
        dc.w $ffff,$fffe
