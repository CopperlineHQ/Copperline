; Field length against the long-frame latch (LOF), with and without LACE.
;
; Agnus ends a field after 313 lines (PAL) with LOF set and after 312 with
; it clear. BPLCON0.LACE only makes the latch toggle at every field end;
; outside interlace it holds whatever was written through VPOSW, or
; whatever the last interlaced field left in it, and keeps selecting the
; field length.
;
; The probe measures four states, each in two independent ways: the highest
; line VPOSR:VHPOSR reports over three fields, and the number of lines
; CIA-B's TOD counter, which is clocked by horizontal sync, counts from
; line 200 of one field to line 200 of the eighth field after it. TOD is
; loaded in mid-field, so a counter that is corrected to whole frames at
; the wrap shows as well.
;
;   rows 0-7:      full-width scale reference (20 words)
;   rows 16+40n:   highest line as a 16-bit binary word, 8 rows tall
;   rows 28+40n:   TOD lines over 8 fields as a 16-bit binary word
;
;   n  state                                      highest   lines
;   0  LACE clear, VPOSW sets LOF                 312 $138  2504 $9C8
;   1  LACE clear, VPOSW clears LOF               311 $137  2496 $9C0
;   2  LACE set                                   312 $138  2500 $9C4
;   3  LACE cleared during a short field          311 $137  2496 $9C0
;
; Every number is a property of the field, so the render does not depend on
; where in the frame the ROM starts the probe. vAmiga 4.4 draws the same
; words as A500_OCS_1MB and A500_ECS_1MB.
CUST   equ $dff000
BMP    equ $40000
CLIST  equ $60000
VPOSR  equ $04
VHPOSR equ $06
INTREQR equ $1e
VPOSW  equ $2a
INTREQ equ $9c
BPLCON0 equ $100
CIABTODLO equ $bfd800
CIABTODMID equ $bfd900
CIABTODHI equ $bfda00
CIABCRB equ $bfdf00

        lea    CUST,a6
        move.w #$7fff,$9a(a6)
        move.w #$7fff,INTREQ(a6)
        move.w #$7fff,$96(a6)     ; all DMA off while measuring
        lea    BMP,a0
        move.w #10240-1,d0
.cz:    clr.w  (a0)+
        dbra   d0,.cz
        clr.b  CIABCRB            ; TOD writes load the counter

        moveq  #0,d2
        lea    BMP,a0
        moveq  #8*10-1,d0
.ref:   move.l #$ffffffff,(a0)+
        dbra   d0,.ref

        ; 0: not interlaced, latch written set
        move.w #$0200,BPLCON0(a6)
        bsr    vblank
        move.w #$8000,VPOSW(a6)
        moveq  #16,d2
        bsr    measure

        ; 1: not interlaced, latch written clear
        bsr    vblank
        move.w #$0000,VPOSW(a6)
        moveq  #16+40,d2
        bsr    measure

        ; 2: interlaced
        move.w #$0204,BPLCON0(a6)
        moveq  #16+80,d2
        bsr    measure

        ; 3: interlace switched off during a short field
.short: bsr    vblank
        tst.w  VPOSR(a6)
        bmi.s  .short
        move.w #$0200,BPLCON0(a6)
        move.w #16+120,d2
        bsr    measure

        ; Show the words on an ordinary long-field display.
        bsr    vblank
        move.w #$8000,VPOSW(a6)
        lea    CLIST,a1
        move.l #$01001200,(a1)+   ; BPLCON0: 1 plane lo-res
        move.l #$01020000,(a1)+   ; BPLCON1
        move.l #$01080000,(a1)+   ; BPL1MOD
        move.l #$010a0000,(a1)+   ; BPL2MOD
        move.l #$01800113,(a1)+   ; COLOR00 dark blue
        move.l #$01820fff,(a1)+   ; COLOR01 white
        move.l #$00920038,(a1)+   ; DDFSTRT
        move.l #$009400d0,(a1)+   ; DDFSTOP
        move.l #$008e2c81,(a1)+   ; DIWSTRT
        move.l #$00902cc1,(a1)+   ; DIWSTOP
        move.l #$00e00004,(a1)+   ; BPL1PT = $40000
        move.l #$00e20000,(a1)+
        move.l #$fffffffe,(a1)+
        move.l #CLIST,$80(a6)
        move.w d0,$88(a6)
        move.w #$8380,$96(a6)     ; SET DMAEN|BPLEN|COPEN
.halt:  bra.s  .halt

; Measure the running state and draw both words from bitmap row d2.
measure:
        ; Let the state settle for two fields, then take the highest line
        ; seen over three. The loop samples every line several times. A long
        ; read straddling a counter step pairs the old V8 with the new low
        ; byte, which reads low, never high.
        bsr    vblank
        bsr    vblank
        moveq  #0,d3
        moveq  #3-1,d5
.field: move.l VPOSR(a6),d0       ; VPOSR:VHPOSR
        and.l  #$0001ff00,d0
        cmp.l  d3,d0
        bls.s  .seen
        move.l d0,d3
.seen:  btst   #5,INTREQR+1(a6)   ; VERTB
        beq.s  .field
        move.w #$0020,INTREQ(a6)
        dbra   d5,.field
        lsr.l  #8,d3
        bsr    drawword

        ; Lines over eight fields, by CIA-B TOD.
        bsr.s  line200
        clr.b  CIABTODHI          ; stops the counter
        clr.b  CIABTODMID
        clr.b  CIABTODLO          ; starts it from 0
        moveq  #8-1,d5
.count: bsr.s  vblank
        dbra   d5,.count
        bsr.s  line200
        move.b CIABTODHI,d3       ; latches the counter
        move.b CIABTODMID,d3
        lsl.w  #8,d3
        move.b CIABTODLO,d3       ; releases it
        add.w  #12,d2
        bra    drawword

; Wait for the next vertical blank request and clear it.
vblank: move.w #$0020,INTREQ(a6)
.wait:  btst   #5,INTREQR+1(a6)
        beq.s  .wait
        move.w #$0020,INTREQ(a6)
        rts

; Wait for the middle of line 200. The TOD accesses that follow then stay
; clear of the clock edge, which this model places at the line start and
; vAmiga at colour clock $66.
line200:
        move.l VPOSR(a6),d0
        and.l  #$0001ff00,d0
        cmp.l  #200<<8,d0
        bne.s  line200
.h:     move.w VHPOSR(a6),d0
        cmp.b  #$80,d0
        bcs.s  .h
        rts

; Draw d3 as a 16-bit binary pattern, each bit 16 pixels wide (16 words),
; 8 rows tall, most significant bit left: d2 = first bitmap row.
drawword:
        lea    BMP,a0
        move.w d2,d0
        mulu   #40,d0
        adda.l d0,a0
        moveq  #8-1,d1
.row:   move.l a0,a2
        move.w d3,d5
        moveq  #16-1,d0
.bit:   add.w  d5,d5
        scs    d4
        ext.w  d4
        move.w d4,(a2)+
        dbra   d0,.bit
        lea    40(a0),a0
        dbra   d1,.row
        rts
