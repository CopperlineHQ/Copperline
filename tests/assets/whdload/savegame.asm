; WHDLoad slave that counts how often it has been started, in a file: for
; checking that what a game writes to its disk is kept.
;
; It reads the file "count" (a longword) if there is one, adds one, writes it
; back, and shows the count as the whole frame's colour: COLOR00 = $222 *
; count.
;
; Assemble: vasmm68k_mot -Fhunkexe -nosym -o Save.Slave savegame.asm
;
; Slave structure (whdload.i), ws_Version 10: fields through ws_info.

resload_LoadFile        equ     $08     ; a0 = name, a1 = address
resload_SaveFile        equ     $0c     ; d0 = size, a0 = name, a1 = address
resload_GetFileSize     equ     $24     ; a0 = name; d0 = 0 if there is none

COUNT   equ     $1000

        org     0                       ; RPTRs are relative to _base

_base:
        dc.l    $70FF4E75               ; ws_Security: moveq #-1,d0 / rts
        dc.b    "WHDLOADS"              ; ws_ID
        dc.w    10                      ; ws_Version
        dc.w    0                       ; ws_Flags
        dc.l    $80000                  ; ws_BaseMemSize (512 KiB chip)
        dc.l    0                       ; ws_ExecInstall (must be 0)
        dc.w    _start-_base            ; ws_GameLoader
        dc.w    0                       ; ws_CurrentDir (data files in root)
        dc.w    0                       ; ws_DontCache
        dc.b    0                       ; ws_keydebug (none)
        dc.b    $45                     ; ws_keyexit (Esc)
        dc.l    0                       ; ws_ExpMem
        dc.w    _name-_base             ; ws_name
        dc.w    _copy-_base             ; ws_copy
        dc.w    _info-_base             ; ws_info

_start: move.l  a0,a5                   ; resload base
        move.w  #$7fff,$dff096          ; DMACON: all DMA off
        clr.l   COUNT.w
        lea     _file(pc),a0
        jsr     resload_GetFileSize(a5)
        tst.l   d0
        beq.s   .first
        lea     _file(pc),a0
        lea     COUNT.w,a1
        jsr     resload_LoadFile(a5)
.first: addq.l  #1,COUNT.w
        moveq   #4,d0
        lea     _file(pc),a0
        lea     COUNT.w,a1
        jsr     resload_SaveFile(a5)
        move.l  COUNT.w,d0
        mulu    #$222,d0
        move.w  d0,$dff180              ; COLOR00
.park:  bra.s   .park

_file:  dc.b    "count",0
_name:  dc.b    "Copperline save probe",0
_copy:  dc.b    "2026 Copperline",0
_info:  dc.b    "counts its starts in a file",0
