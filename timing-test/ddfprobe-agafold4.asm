; AGA wide-FMODE scroll-fold probe: a data-arrival boundary PAST the gulp
; (lo-res, 32- and 64-bit fetch).
;
; Denise's reload comparator runs on the absolute hpos gulp grid, and a
; gulp's data is reloadable once its fetch lands: 2*P + 16 lo-res px past
; the floor grid point for a DDFSTRT P colour clocks past the fetch-unit
; grid (ddfprobe-agafold / -agafold2). A tap reloads on the first grid
; cell at or past that arrival. When the arrival lies beyond one whole
; gulp G (2*P + 16 > G), the cell after the floor one is still too early
; for taps below 2*P + 16 - G: those wait one more cell and sit one full
; gulp RIGHT of the taps at or past it. The boundary wraps at the gulp;
; it does not saturate. (-agafold2's phase-28 taps 39/55/56 all sit at or
; past the wrapped boundary 8, so they could not tell the two apart.)
;
; The constellation clones Turrican 2 AGA's playfield (the issue #1024
; right-edge scroll glitch): lo-res, 8 planes in the game (1 here),
; FMODE=$0005 (BPL32|SPR32, 32-px gulps), DDFSTRT $2C (phase 12 cck ->
; arrival 40 px, wrapped boundary 8), DDFSTOP $CC (11 units, 22 words).
; Its scroller steps BPLCON1 2 px a frame over taps 30..0 and moves the
; bitplane pointer one 32-bit fetch on the 8 -> 6 tap step: the wrapped
; boundary keeps that pan smooth, a saturated one throws the picture 32
; px left on taps 6..0 and shows the unfinished buffer column at the
; right edge for 4 of every 16 frames.
;
; 20 bands of 8 lines; every line re-writes DDFSTRT, BPLCON1 and BPL1PT,
; so the mid-row marker x per band IS the placement map. Bands 16-19
; switch FMODE to BPL64 (64-px gulps, 32-cck unit) on their first line
; and keep DDFSTOP $CC. Expected, lo-res px from band 0: 0,+2,+6,+7
; (phase 12 taps 0/2/6/7 below the boundary), -24,-22,-16,-2 (taps
; 8/10/16/30 at or past it), -56,-58 (the game's tap 8 + 4-byte and tap
; 6 + 8-byte pointer pairing: adjacent, 2 px apart), -32,-1 (phase 8,
; arrival exactly one gulp: taps 0/31 linear), +15,-16 (on-grid $30: tap
; 15 linear, tap 16 folded from the pipeline alone), -9,-40 (phase 4, the
; Alien Breed II AGA boundary 24: tap 23 linear, tap 24 folded); BPL64:
; +128,+135 (phase 28 taps 0/7 below its wrapped boundary 8), +72 (tap
; 8), +64 (phase 24, arrival exactly one gulp: tap 0 linear).
;
; vAmiga-verified (5.0b1 A1200_2MB AGA setup, 2026-11-29): every band
; position matches.
CUST   equ $dff000
BMP    equ $40000
CLIST  equ $60000
NBAND32 equ 16
NBAND64 equ 4
        lea CUST,a6
        move.w #$7fff,$9a(a6)
        move.w #$7fff,$9c(a6)
        move.w #$7fff,$96(a6)
        lea BMP,a0
        move.w #$ffff,(a0)+       ; w0: row-start bar
        move.w #$f000,(a0)+       ; w1: tick
        move.w #8-1,d0            ; w2..w9 empty
.z:     clr.w (a0)+
        dbra d0,.z
        move.w #$ff0f,(a0)+       ; w10: mid marker (8px bar + 4px tick)
        move.w #9-1,d0            ; w11..w19 empty
.z1:    clr.w (a0)+
        dbra d0,.z1
        move.w #$ffff,(a0)+       ; w20: row-end bar
        move.w #$ffff,(a0)+       ; w21
        move.w #8192-1,d0
.z2:    clr.w (a0)+
        dbra d0,.z2
        lea CLIST,a1
        move.l #$01001200,(a1)+   ; BPLCON0: 1 plane, lo-res
        move.l #$01020000,(a1)+   ; BPLCON1 = 0
        move.l #$01040024,(a1)+   ; BPLCON2
        move.l #$01060c00,(a1)+   ; BPLCON3
        move.l #$010c0011,(a1)+   ; BPLCON4
        move.l #$01080000,(a1)+   ; BPL1MOD = 0
        move.l #$010a0000,(a1)+   ; BPL2MOD = 0
        move.l #$01800008,(a1)+   ; COLOR00 dark blue
        move.l #$01820fff,(a1)+   ; COLOR01 white
        move.l #$0092002c,(a1)+   ; DDFSTRT (per-band rewrite below)
        move.l #$009400cc,(a1)+   ; DDFSTOP $CC (game value)
        move.l #$008e287b,(a1)+   ; DIWSTRT $7B (into left overscan)
        move.l #$00902dc5,(a1)+   ; DIWSTOP $1C5
        move.l #$01fc0005,(a1)+   ; FMODE = BPL32|SPR32 (game value)
        move.l #$00e00004,(a1)+   ; BPL1PTH
        move.l #$00e20000,(a1)+   ; BPL1PTL
        lea bands(pc),a2
        move.w #$3c00,d3          ; first band line $3C; WAIT hp = $07
        moveq #NBAND32-1,d2
.b32:   bsr.s band
        dbra d2,.b32
        move.w d3,d0              ; switch to the 64-bit fetch group on the
        or.w #$0007,d0            ; first line of band 16, ahead of its own
        move.w d0,(a1)+           ; per-line writes (WAIT v,$07)
        move.w #$fffe,(a1)+
        move.l #$01fc0003,(a1)+   ; FMODE = BPL64 (DDFSTOP stays $CC)
        moveq #NBAND64-1,d2
.b64:   bsr.s band
        dbra d2,.b64
        move.l #$fffffffe,(a1)+
        move.l #CLIST,$80(a6)
        move.w d0,$88(a6)         ; COPJMP1
        move.w #$8380,$96(a6)     ; DMAEN|BPLEN|COPEN
.l:     bra.s .l
        cnop 0,2
; Emit one band: 8 lines re-writing DDFSTRT, BPLCON1 and BPL1PT at hpos $07.
band:   move.w (a2)+,d6           ; DDFSTRT for this band
        move.w (a2)+,d4           ; BPL1PTL for this band (BMP + offset)
        move.w (a2)+,d7           ; BPLCON1 for this band
        moveq #8-1,d5
.line:  move.w d3,d0
        or.w #$0007,d0
        move.w d0,(a1)+           ; WAIT (v,$07)
        move.w #$fffe,(a1)+
        move.w #$0092,(a1)+       ; DDFSTRT
        move.w d6,(a1)+
        move.w #$0102,(a1)+       ; BPLCON1
        move.w d7,(a1)+
        move.w #$00e0,(a1)+       ; BPL1PTH
        move.w #$0004,(a1)+
        move.w #$00e2,(a1)+       ; BPL1PTL
        move.w d4,(a1)+
        add.w #$0100,d3
        dbra d5,.line
        rts
; Per band: DDFSTRT, BPL1PTL offset, BPLCON1.
; AGA lores raw scroll L both playfields: low byte (L&15)|(L&15)<<4,
; high byte ((L>>4)&3)<<2 | ((L>>4)&3)<<6 (H6-H7 pf1 bits 10-11, pf2
; bits 14-15). BPL32 masks the tap to one 32-px gulp.
bands:
        dc.w $002C,$0000,$0000    ; band  0: phase 12, tap  0 (reference)
        dc.w $002C,$0000,$0022    ; band  1: phase 12, tap  2
        dc.w $002C,$0000,$0066    ; band  2: phase 12, tap  6
        dc.w $002C,$0000,$0077    ; band  3: phase 12, tap  7
        dc.w $002C,$0000,$0088    ; band  4: phase 12, tap  8 (boundary)
        dc.w $002C,$0000,$00AA    ; band  5: phase 12, tap 10
        dc.w $002C,$0000,$4400    ; band  6: phase 12, tap 16
        dc.w $002C,$0000,$44EE    ; band  7: phase 12, tap 30
        dc.w $002C,$0004,$0088    ; band  8: phase 12, tap  8, ptr +4 (game)
        dc.w $002C,$0008,$0066    ; band  9: phase 12, tap  6, ptr +8 (game)
        dc.w $0028,$0000,$0000    ; band 10: phase  8, tap  0
        dc.w $0028,$0000,$44FF    ; band 11: phase  8, tap 31
        dc.w $0030,$0000,$00FF    ; band 12: on-grid,  tap 15
        dc.w $0030,$0000,$4400    ; band 13: on-grid,  tap 16
        dc.w $0024,$0000,$4477    ; band 14: phase  4, tap 23
        dc.w $0024,$0000,$4488    ; band 15: phase  4, tap 24
; 64-bit fetch group (FMODE=3, 64-px gulps, 32-cck unit).
        dc.w $005C,$0000,$0000    ; band 16: phase 28, tap  0
        dc.w $005C,$0000,$0077    ; band 17: phase 28, tap  7
        dc.w $005C,$0000,$0088    ; band 18: phase 28, tap  8 (boundary)
        dc.w $0058,$0000,$0000    ; band 19: phase 24, tap  0
