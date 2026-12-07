; Copper WAIT with a sparse horizontal mask on line 255 probe.
;
; The WAIT comparator compares the masked beam position with the masked
; target: (beam & mask) >= (position & mask), with V7 always compared and
; VE/HE giving the other bits. Masking does not keep beam order, so the
; highest masked horizontal value on a line is not always the masked last
; position. With HE = $D6, `WAIT $FFDF,$FFD6` targets $D6: the last
; position $E2 masks to only $C2, but the earlier position $D6 masks to
; $D6, so the WAIT releases on line 255 near the right of the line. It is
; not an unreachable end-of-list WAIT that halts the Copper until the next
; vertical blank.
;
; The list runs on a plain COLOR00 background (no bitplanes, no sprites):
;
;   line $F0   grey      reference band, WAIT $F001
;   line $F8   dark      WAIT $F801
;   line $FF   red       WAIT $FFDF,$FFD6: releases at h=$D6, so red
;                        starts near the right of line 255 and runs to
;                        the bottom of the frame
;
; A model that judges the masked WAIT unreachable (it compared the target
; with $E2 & HE = $C2 alone) halts the Copper there: the background stays
; dark from line $F8 to the bottom, with no red. The Commodore
; A600 dealer demo's lower-panel Copper list carries this WAIT in one of its
; two buffers, and its parts rendered black behind that halt.
;
; vAmiga agrees with the hardware rule: red from the same position on
; line 255 to the bottom.
CUST    equ $dff000
CLIST   equ $60000
DARK    equ $0013
GREY    equ $0333
RED     equ $0f00

        lea CUST,a6
        move.w #$7fff,$09a(a6)
        move.w #$7fff,$09c(a6)
        move.w #$7fff,$096(a6)

        move.w #$0200,$100(a6)    ; BPLCON0: no planes, colour on
        move.w #$0000,$106(a6)    ; BPLCON3: defaults, border shows COLOR00
        move.w #DARK,$180(a6)

        lea CLIST,a1
        lea list(pc),a0
        moveq #(listend-list)/4-1,d0
.copy:  move.l (a0)+,(a1)+
        dbra d0,.copy

        move.l #CLIST,$80(a6)
        move.w d0,$88(a6)
        move.w #$8280,$96(a6)     ; DMAEN|COPEN only
.l:     bra.s .l

list:   dc.w $0100,$0200          ; BPLCON0
        dc.w $0102,$0000          ; BPLCON1
        dc.w $0104,$0000          ; BPLCON2
        dc.w $0106,$0000          ; BPLCON3
        dc.w $0180,DARK
        dc.w $f001,$fffe          ; line $F0: reference band
        dc.w $0180,GREY
        dc.w $f801,$fffe          ; line $F8
        dc.w $0180,DARK
        dc.w $ffdf,$ffd6          ; line 255, HE = $D6: releases at h=$D6
        dc.w $0180,RED
        dc.w $ffff,$fffe
listend:
