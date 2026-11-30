; AGA wide-FMODE DDFSTOP-before-DDFSTRT probe (lo-res, 64-bit fetch).
;
; A DDFSTOP comparator that fires before the DDFSTRT match on the line finds
; no run to stop: the stop flop only latches while a run is up, so the run
; DDFSTRT then starts ends at the hardwired $D8 stop.  A DDFSTOP above $FF
; aliases below the start through the register mask ($0100 reads as $00).
; Lo-res BPL64 DDFSTRT $38 therefore fetches six 64-pixel gulps (24 words)
; per line whether DDFSTOP is $D8, $0100 or $10.
;
; The bitmap holds one 24-word row and BPL1MOD = -48 rewinds the pointer to
; it only when exactly 24 words were fetched, so the marker bars stand
; straight; any other word count shears them.  Words 20-23 sit past the
; standard DIW stop and stay hidden.
;
; Bands (COLOR01 changes per band, COLOR00 stays dark blue):
;   top    ($2C-$6F)  DDFSTOP $00D8: the explicit hard stop (control), white.
;   middle ($70-$B3)  DDFSTOP $0100: aliases to $00, before the start, yellow.
;   bottom ($B4-end)  DDFSTOP $0010: before the start and SHW ($18), cyan.
; All three bands show the same straight bars.  A model that reads the
; inverted DDF pair as no fetch window leaves the lower two bands empty (the
; Aladdin AGA intro regression class, issue #1029: its 64-bit screens set
; DDFSTOP $0100 and rendered blank).
;
; A DDFSTOP between $18 and DDFSTRT is deliberately absent: on ECS and AGA
; the latched BPHSTART restarts a run at $18 that such a stop ends, so the
; line fetches two runs (vAmigaTS Agnus/DDF/hwstop2, A500 ECS and A1200
; photos), which the wide-FMODE value window does not model yet.
;
; Cross-check basis: the stop-before-start rule is the flop walk Copperline
; uses at FMODE=0 (vAmiga's Sequencer::processSignal).  vAmiga 5.0b1's
; A1200_2MB AGA setup renders this probe exactly (0 of 202628 pixels
; differ, 2026-11-30).
CUST   equ $dff000
BMP    equ $40000
CLIST  equ $60000

        lea CUST,a6
        move.w #$7fff,$9a(a6)
        move.w #$7fff,$9c(a6)
        move.w #$7fff,$96(a6)

        lea BMP,a0
        move.w #$ffff,(a0)+       ; w0: left edge bar
        move.w #$8001,(a0)+       ; w1: inward tick
        moveq #7-1,d0
.zl:    clr.w (a0)+               ; w2-w8
        dbra d0,.zl
        move.w #$00ff,(a0)+       ; w9-w10: centre bar
        move.w #$ff00,(a0)+
        moveq #7-1,d0
.zr:    clr.w (a0)+               ; w11-w17
        dbra d0,.zr
        move.w #$8001,(a0)+       ; w18: inward tick
        move.w #$ffff,(a0)+       ; w19: right edge bar
        move.w #$aaaa,(a0)+       ; w20-w23: sixth gulp, past DIWSTOP
        move.w #$5555,(a0)+
        move.w #$f0f0,(a0)+
        move.w #$0f0f,(a0)+

        lea CLIST,a1
        move.l #$01001200,(a1)+   ; BPLCON0: 1 plane, lo-res
        move.l #$01020000,(a1)+   ; BPLCON1: no scroll
        move.l #$01040000,(a1)+   ; BPLCON2
        move.l #$01060c00,(a1)+   ; BPLCON3
        move.l #$0108ffd0,(a1)+   ; BPL1MOD = -48 bytes (24-word rewind)
        move.l #$010a0000,(a1)+   ; BPL2MOD
        move.l #$01800008,(a1)+   ; COLOR00 dark blue
        move.l #$01820fff,(a1)+   ; COLOR01 white
        move.l #$00920038,(a1)+   ; DDFSTRT $38
        move.l #$009400d8,(a1)+   ; DDFSTOP $D8 (explicit hard stop)
        move.l #$008e2c81,(a1)+   ; standard DIWSTRT
        move.l #$00902cc1,(a1)+   ; standard DIWSTOP
        move.l #$01fc0003,(a1)+   ; FMODE = BPL64
        move.l #$00e00004,(a1)+   ; BPL1PTH
        move.l #$00e20000,(a1)+   ; BPL1PTL
        move.l #$7007fffe,(a1)+   ; WAIT line $70, in horizontal blank
        move.l #$01820ff0,(a1)+   ; COLOR01 yellow
        move.l #$00940100,(a1)+   ; DDFSTOP $0100 (masks to $00)
        move.l #$b407fffe,(a1)+   ; WAIT line $B4, in horizontal blank
        move.l #$018200ff,(a1)+   ; COLOR01 cyan
        move.l #$00940010,(a1)+   ; DDFSTOP $10 (before SHW)
        move.l #$fffffffe,(a1)+

        move.l #CLIST,$80(a6)
        move.w d0,$88(a6)         ; COPJMP1
        move.w #$8380,$96(a6)     ; DMAEN|BPLEN|COPEN
.loop: bra.s .loop
