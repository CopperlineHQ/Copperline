; Sprite 7 control-word fetch with the vertical display window closed (AGA,
; lo-res, FMODE=0).
;
; A bitplane fetch run that starts before sprite 7's DMA slot takes that
; slot, but only on lines where bitplane DMA runs at all, inside the
; vertical display window.  Here the Copper arms DDFSTRT $28 / DDFSTOP $00
; at the top of the frame: on a display line that run would start at $28,
; ignore the stop that fired before it, and cover sprite 7's slot.  The
; window only opens at line $2C, though, and the Copper restores the
; standard $38/$D0 fetch on line $2A first.  Sprite 7 fetches its POS/CTL
; words on line $19, in vertical blank, where no bitplane DMA runs, so it
; arms normally and shows as a 32-line yellow block at lines $60-$7F.
; Treating the armed DDF pair as taking the slot regardless of the vertical
; window loses the control words and the sprite with them.
;
; A follow-up case from the review of issue #1029's fix.  Cross-check basis:
; vAmiga 5.0b1's A1200_2MB AGA setup shows all 32 sprite lines.
CUST   equ $dff000
BMP    equ $40000
SPR    equ $50000
CLIST  equ $60000

        lea CUST,a6
        move.w #$7fff,$9a(a6)
        move.w #$7fff,$9c(a6)
        move.w #$7fff,$96(a6)

        lea BMP,a0                ; blank playfield
        move.w #2000-1,d0
.c:     clr.l (a0)+
        dbra d0,.c

        lea SPR,a0
        move.w #$6060,(a0)+       ; SPR7POS: VSTART $60, HSTART $C0
        move.w #$8000,(a0)+       ; SPR7CTL: VSTOP $80
        moveq #32-1,d0
.s:     move.l #$ffffffff,(a0)+   ; colour 3 of the sprite pair
        dbra d0,.s
        clr.l (a0)+               ; end of sprite
        lea SPR+$200,a0           ; null sprite for channels 0-6
        clr.l (a0)+
        clr.l (a0)+

        lea CLIST,a1
        move.l #$01001200,(a1)+   ; BPLCON0: 1 plane, lo-res
        move.l #$01020000,(a1)+   ; BPLCON1
        move.l #$01040024,(a1)+   ; BPLCON2: sprites in front
        move.l #$01060c00,(a1)+   ; BPLCON3
        move.l #$010c0011,(a1)+   ; BPLCON4: sprite colours from 16
        move.l #$01fc0000,(a1)+   ; FMODE = 0
        move.l #$01080000,(a1)+   ; BPL1MOD
        move.l #$01800008,(a1)+   ; COLOR00 dark blue
        move.l #$01820fff,(a1)+   ; COLOR01 white
        move.l #$01be0ff0,(a1)+   ; COLOR31 yellow (sprite 6/7 colour 3)
        move.l #$008e2c81,(a1)+   ; standard DIWSTRT
        move.l #$00902cc1,(a1)+   ; standard DIWSTOP
        move.l #$00e00004,(a1)+   ; BPL1PTH
        move.l #$00e20000,(a1)+   ; BPL1PTL
        move.l #$00920028,(a1)+   ; DDFSTRT $28 (before sprite 7's slot)
        move.l #$00940000,(a1)+   ; DDFSTOP $00 (before the start)
        moveq #7-1,d0             ; sprites 0-6 -> null sprite
        move.w #$0120,d1
.sp:    move.w d1,(a1)+
        move.w #$0005,(a1)+
        addq.w #2,d1
        move.w d1,(a1)+
        move.w #$0200,(a1)+
        addq.w #2,d1
        dbra d0,.sp
        move.l #$013c0005,(a1)+   ; SPR7PTH
        move.l #$013e0000,(a1)+   ; SPR7PTL
        move.l #$2a07fffe,(a1)+   ; WAIT line $2A, before the window opens
        move.l #$00920038,(a1)+   ; standard DDFSTRT
        move.l #$009400d0,(a1)+   ; standard DDFSTOP
        move.l #$fffffffe,(a1)+

        move.l #CLIST,$80(a6)
        move.w d0,$88(a6)         ; COPJMP1
        move.w #$83a0,$96(a6)     ; DMAEN|BPLEN|COPEN|SPREN
.loop: bra.s .loop
