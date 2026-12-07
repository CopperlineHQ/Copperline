; VERTB across a blitter-nasty CPU stall (border-colour stripes).
;
; With BLTPRI set, an A->D copy takes every chip-bus cycle, so a 68000
; running from chip RAM waits on its next instruction fetch until the blit
; ends. Each pass starts such a blit (64 words x 16 lines, about nine
; lines long) at line 304, so the instruction after BLTSIZE stalls across
; the frame wrap. VERTB rises at the wrap and Paula drives the IPL pins from
; then on: when the stalled instruction polls, after the wait, the request
; has long been visible, and the exception follows that instruction before
; the next one runs. That next instruction is a MOVEQ #1,D2 marker; the
; level 3 handler records whether it had already run.
;
; The two passes differ in the stalled instruction:
;
;   pass 1: MOVE.L #imm,BLTDPT  writes a custom register after the wait
;   pass 2: MOVE.L #imm,D1      touches no device at all
;
; Bitplane DMA stays off; once both passes have run, a Copper list shows
; the results in COLOR00:
;
;   lines $40..$4F: white reference stripe
;   lines $50..$7F: pass 1     green   = VERTB followed the stalled
;   lines $80..$AF: pass 2               instruction
;                              red     = the marker ran first
;                              magenta = no VERTB was taken
;   line  $B0:      back to the dark background
;
; Expected: two green stripes. Runs on the 68000 OCS machine in the golden
; suite. vAmiga 4.4 (A500_OCS_1MB) renders two green stripes.
;
; Regression example: Vega's "Automa" (issue #1076) sets up its next blit
; while a blitter-nasty copy runs across the wrap, and relies on its VERTB
; handler's own blits landing before the BLTDPT write that follows.
CUST          equ $dff000
LVOSuperState equ -150
SRC           equ $00050000
DST           equ $00060000

        jsr     LVOSuperState(a6)   ; supervisor mode for good
        move.w  #$2700,sr
        lea     CUST,a6
        move.w  #$7fff,$9a(a6)
        move.w  #$7fff,$9c(a6)
        move.w  #$7fff,$96(a6)
        move.w  #$0113,$180(a6)     ; background
        lea     handler(pc),a0
        move.l  a0,$6c.w            ; level 3 autovector
        lea     stripe1(pc),a4

        bsr.w   arm                 ; pass 1
        move.w  #$0400,$58(a6)      ; BLTSIZE: 16 lines x 64 words
        move.l  #DST,CUST+$54       ; stalls across the wrap
        moveq   #1,d2               ; marker
        bsr.w   settle

        lea     stripe2(pc),a4
        bsr.w   arm                 ; pass 2
        move.w  #$0400,$58(a6)
        move.l  #$12345678,d1       ; stalls across the wrap
        moveq   #1,d2               ; marker
        bsr.w   settle

        lea     list(pc),a0         ; show the results from the Copper
        move.l  a0,$80(a6)
        move.w  d0,$88(a6)
        move.w  #$8280,$96(a6)      ; SET | DMAEN | COPEN
.forever:
        bra.s   .forever

; Reach line 304 of a fresh frame, then load every blitter register but
; BLTSIZE and unmask VERTB alone.
arm:    moveq   #0,d2
.low:   move.l  $04(a6),d0          ; wait for V8 to read low ...
        btst    #16,d0
        bne.s   .low
.high:  move.l  $04(a6),d0          ; ... then high (line 256 on)
        btst    #16,d0
        beq.s   .high
.line:  move.w  $06(a6),d0          ; then for line $130 (304)
        lsr.w   #8,d0
        cmp.b   #$30,d0
        bne.s   .line
        move.w  #$8640,$96(a6)      ; SET | BLTPRI | DMAEN | BLTEN
        move.l  #SRC,$50(a6)        ; BLTAPT
        move.l  #DST,$54(a6)        ; BLTDPT
        move.l  #$09f00000,$40(a6)  ; BLTCON0/1: A -> D copy
        move.l  #-1,$44(a6)         ; BLTAFWM/BLTALWM
        move.l  #0,$64(a6)          ; BLTAMOD/BLTDMOD
        move.w  #$0020,$9c(a6)      ; no stale VERTB
        move.w  #$c020,$9a(a6)      ; master + VERTB
        move.w  #$2000,sr
        rts

; Let the blit finish and any late VERTB arrive, then mask it again.
settle: btst    #6,$02(a6)          ; BBUSY
        bne.s   settle
        move.w  #$0400,$96(a6)      ; BLTPRI off
        move.w  #255,d0
.wait:  dbra    d0,.wait
        move.w  #$2700,sr
        move.w  #$0020,$9a(a6)
        move.w  #$0020,$9c(a6)
        rts

; Level 3: one VERTB per pass. D2 tells whether the marker ran first.
handler:
        move.w  #$0020,CUST+$9a
        move.w  #$0020,CUST+$9c
        tst.w   d2
        bne.s   .late
        move.w  #$00f0,(a4)
        rte
.late:  move.w  #$0f00,(a4)
        rte

list:   dc.w $0180,$0113        ; background
        dc.w $4001,$fffe,$0180,$0fff ; reference stripe
        dc.w $5001,$fffe,$0180
stripe1:
        dc.w $0f0f
        dc.w $8001,$fffe,$0180
stripe2:
        dc.w $0f0f
        dc.w $b001,$fffe,$0180,$0113
        dc.w $ffff,$fffe
