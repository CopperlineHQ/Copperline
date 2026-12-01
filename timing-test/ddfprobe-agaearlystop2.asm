; AGA wide-FMODE DDF run probe: a stop rewritten after the run ended, and a
; start below the hardwired window (lo-res, 64-bit fetch).
;
; Top band ($2C-$9F): DDFSTRT $38 / DDFSTOP $58 fetches two 64-pixel gulps
; (8 words) per line, and BPL1MOD = -16 rewinds every line to the same row.
; On line $60 the Copper writes DDFSTOP $00 at hpos $96, long after the $58
; stop ended the run, and restores $58 at the start of line $61.  A run that
; has stopped is over for the line: the rewrite cannot restart it, even
; though $00 is below DDFSTRT and would run to the hard stop on a fresh
; line.  The band stays straight from top to bottom.  Restarting the fetch at
; the write applies the modulo twice and shears every later line.
;
; Bottom band ($A0-end): DDFSTRT $10 / DDFSTOP $00 with BPL1MOD = -56.  An
; Alice DDFSTRT below $18 only latches BPHSTART, so the run starts at SHW
; ($18) and fetches seven gulps (28 words) to the $D8 hard stop; the stop
; fires before the start and cannot end it.  The -56 modulo keeps the bars
; straight only at that word count.  Counting the run from the raw $10
; gives 32 words and a row that disagrees with what DMA fetched.
;
; Both bands are the follow-up cases from the review of issue #1029's fix.
; Cross-check basis: vAmiga 5.0b1's A1200_2MB AGA setup renders the line-$60
; rewrite identically to an unrewritten control, and DDFSTRT $10 identically
; to $18.
CUST   equ $dff000
ROWA   equ $40000
ROWB   equ $41000
CLIST  equ $60000

        lea CUST,a6
        move.w #$7fff,$9a(a6)
        move.w #$7fff,$9c(a6)
        move.w #$7fff,$96(a6)

        lea ROWA,a0               ; 8-word row, then words a shear exposes
        move.w #$ffff,(a0)+
        move.w #$8001,(a0)+
        move.w #$0ff0,(a0)+
        move.w #$1001,(a0)+
        move.w #$f00f,(a0)+
        move.w #$0180,(a0)+
        move.w #$aaaa,(a0)+
        move.w #$ffff,(a0)+
        move.w #$1234,(a0)+
        move.w #$5678,(a0)+
        move.w #$9abc,(a0)+
        move.w #$def0,(a0)+

        lea ROWB,a0               ; 28-word row: a bar every fourth word
        moveq #28-1,d0
        moveq #0,d1
.w:     move.w d1,d2
        and.w #3,d2
        beq.s .bar
        move.w #$8001,(a0)+
        bra.s .n
.bar:   move.w #$ff00,(a0)+
.n:     addq.w #1,d1
        dbra d0,.w
        move.w #$1234,(a0)+
        move.w #$5678,(a0)+
        move.w #$9abc,(a0)+
        move.w #$def0,(a0)+

        lea CLIST,a1
        move.l #$01001200,(a1)+   ; BPLCON0: 1 plane, lo-res
        move.l #$01020000,(a1)+   ; BPLCON1: no scroll
        move.l #$01040000,(a1)+   ; BPLCON2
        move.l #$01060c00,(a1)+   ; BPLCON3
        move.l #$0108fff0,(a1)+   ; BPL1MOD = -16 bytes (8-word rewind)
        move.l #$010a0000,(a1)+   ; BPL2MOD
        move.l #$01800008,(a1)+   ; COLOR00 dark blue
        move.l #$01820fff,(a1)+   ; COLOR01 white
        move.l #$00920038,(a1)+   ; DDFSTRT $38
        move.l #$00940058,(a1)+   ; DDFSTOP $58 (two gulps)
        move.l #$008e2c81,(a1)+   ; standard DIWSTRT
        move.l #$00902cc1,(a1)+   ; standard DIWSTOP
        move.l #$01fc0003,(a1)+   ; FMODE = BPL64
        move.l #$00e00004,(a1)+   ; BPL1PTH = ROWA
        move.l #$00e20000,(a1)+   ; BPL1PTL
        move.l #$6097fffe,(a1)+   ; WAIT line $60, hpos $96 (run long over)
        move.l #$00940000,(a1)+   ; DDFSTOP $00
        move.l #$6107fffe,(a1)+   ; WAIT line $61, in horizontal blank
        move.l #$00940058,(a1)+   ; DDFSTOP $58 again
        move.l #$9fd5fffe,(a1)+   ; WAIT line $9F, past its run
        move.l #$01820ff0,(a1)+   ; COLOR01 yellow
        move.l #$00e00004,(a1)+   ; BPL1PTH = ROWB
        move.l #$00e21000,(a1)+   ; BPL1PTL
        move.l #$0108ffc8,(a1)+   ; BPL1MOD = -56 bytes (28-word rewind)
        move.l #$00920010,(a1)+   ; DDFSTRT $10 (below SHW)
        move.l #$00940000,(a1)+   ; DDFSTOP $00 (before the start)
        move.l #$fffffffe,(a1)+

        move.l #CLIST,$80(a6)
        move.w d0,$88(a6)         ; COPJMP1
        move.w #$8380,$96(a6)     ; DMAEN|BPLEN|COPEN
.loop: bra.s .loop
