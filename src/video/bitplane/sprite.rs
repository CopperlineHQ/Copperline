// SPDX-License-Identifier: GPL-3.0-or-later

//! Sprite rendering: captured/manual sprite line collection, the beam
//! sprite state machine, attach/priority/collision decode, and the
//! sprite drawing path. Split out of `bitplane.rs` for size; same
//! module family, full access to the parent's private items.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct SpriteLine {
    pub(super) hstart: i32,
    pub(super) hsub_70ns: bool,
    /// AGA: SPRxCTL bit 3, a further 35 ns of horizontal position.
    pub(super) hsub_35ns: bool,
    pub(super) beam_y: i32,
    pub(super) data: u16,
    pub(super) datb: u16,
    /// AGA FMODE wide-fetch words beyond the first (SPR32/SPAGEM).
    pub(super) data_ext: [u16; 3],
    pub(super) datb_ext: [u16; 3],
    /// Words per channel: 1 (16 px), 2 (32 px), or 4 (64 px).
    pub(super) width_words: u8,
    pub(super) attached: bool,
    pub(super) x_start: usize,
    pub(super) x_stop: usize,
}

impl SpriteLine {
    pub(super) fn width_words(&self) -> usize {
        (self.width_words as usize).max(1)
    }

    pub(super) fn word(&self, w: usize) -> (u16, u16) {
        if w == 0 {
            (self.data, self.datb)
        } else {
            (self.data_ext[w - 1], self.datb_ext[w - 1])
        }
    }
}

pub(super) const SPRITE_LINE_MAX_BITS: usize = 64;
/// 35 ns samples in the framebuffer columns one sprite line can touch: every
/// bit at the lo-res pitch of four, and a half column at either end.
pub(super) const SPRITE_LINE_MAX_SAMPLES: usize = SPRITE_LINE_MAX_BITS * 4 + 2;

pub(super) struct SpriteLineSampler<'a> {
    pub(super) line: &'a SpriteLine,
    /// Bit boundaries in 35 ns samples (two per framebuffer pixel).
    pub(super) bit_stops_subpixels: [i32; SPRITE_LINE_MAX_BITS + 1],
    pub(super) bit_values: [u8; SPRITE_LINE_MAX_BITS],
    pub(super) bit_count: usize,
}

impl<'a> SpriteLineSampler<'a> {
    pub(super) fn new(
        line: &'a SpriteLine,
        base_control: ControlState,
        control_segments: &[ControlSegment],
    ) -> Self {
        let base_x = sprite_base_framebuffer_x_resolved(
            line.hstart,
            line.hsub_70ns,
            base_control,
            control_segments,
        );
        let mut bit_stops_subpixels = [0i32; SPRITE_LINE_MAX_BITS + 1];
        let mut bit_values = [0u8; SPRITE_LINE_MAX_BITS];
        let mut bit_count = 0usize;
        // SPRxCTL's 35 ns bit (Lisa) moves the whole serializer by one
        // sample, below the framebuffer pitch.
        let mut subpixel_cursor = base_x * 2 + i32::from(line.hsub_35ns);
        bit_stops_subpixels[0] = subpixel_cursor;

        for w in 0..line.width_words() {
            let (data, datb) = line.word(w);
            for bit in (0..16).rev() {
                let sample_x = subpixel_cursor
                    .div_euclid(2)
                    .clamp(0, FB_WIDTH.saturating_sub(1) as i32)
                    as usize;
                let sprite_pixel_repeat = control_at_x(base_control, control_segments, sample_x)
                    .sprite_pixel_repeat_subpixels();
                let lo = u8::from(data & (1 << bit) != 0);
                let hi = u8::from(datb & (1 << bit) != 0);
                bit_values[bit_count] = lo | (hi << 1);
                subpixel_cursor += sprite_pixel_repeat;
                bit_count += 1;
                bit_stops_subpixels[bit_count] = subpixel_cursor;
            }
        }

        Self {
            line,
            bit_stops_subpixels,
            bit_values,
            bit_count,
        }
    }

    /// The span of 35 ns samples this line may paint. A line's clip span
    /// is where its serializer runs between two of the sprite's reloads,
    /// so it carries the sprite's own 35 ns offset: when a sprite is
    /// repositioned along a line, each segment ends in the sample where
    /// the next one starts, and no half pixel falls between them.
    fn clip_subpixels(&self) -> (i32, i32) {
        let offset = i32::from(self.line.hsub_35ns);
        (
            self.line.x_start as i32 * 2 + offset,
            self.line.x_stop as i32 * 2 + offset,
        )
    }

    pub(super) fn framebuffer_range(&self) -> Option<(i32, i32)> {
        let (clip_start, clip_stop) = self.clip_subpixels();
        let start = self.bit_stops_subpixels[0]
            .max(clip_start)
            .div_euclid(2)
            .max(0);
        let stop = (self.bit_stops_subpixels[self.bit_count].min(clip_stop) + 1)
            .div_euclid(2)
            .min(FB_WIDTH as i32);
        (start < stop).then_some((start, stop))
    }

    /// The non-transparent bits as `(first, end, value)` runs of 35 ns
    /// samples, clipped to the line's own span and to `start..stop`.
    fn painted_spans(&self, start: i32, stop: i32) -> impl Iterator<Item = (i32, i32, u8)> + '_ {
        let (clip_start, clip_stop) = self.clip_subpixels();
        let (start, stop) = (clip_start.max(start), clip_stop.min(stop));
        self.bit_values[..self.bit_count]
            .iter()
            .zip(self.bit_stops_subpixels.windows(2))
            .filter(|&(&value, _)| value != 0)
            .map(move |(&value, stops)| (stops[0].max(start), stops[1].min(stop), value))
            .filter(|&(first, end, _)| first < end)
    }

    /// `subpixel_bits_at` for each of the zeroed `samples`, from `start` on.
    pub(super) fn sample_from(&self, start: i32, samples: &mut [u8]) {
        for (first, end, value) in self.painted_spans(start, start + samples.len() as i32) {
            samples[(first - start) as usize..(end - start) as usize].fill(value);
        }
    }

    pub(super) fn subpixel_bits_at(&self, subpixel: i32) -> u8 {
        let (clip_start, clip_stop) = self.clip_subpixels();
        if subpixel < clip_start
            || subpixel >= clip_stop
            || subpixel < self.bit_stops_subpixels[0]
            || subpixel >= self.bit_stops_subpixels[self.bit_count]
        {
            return 0;
        }
        let bit_idx =
            self.bit_stops_subpixels[1..=self.bit_count].partition_point(|stop| *stop <= subpixel);
        self.bit_values[bit_idx]
    }

    pub(super) fn pixel_bits_at(&self, x: i32) -> u8 {
        self.subpixel_bits_at(x * 2) | self.subpixel_bits_at(x * 2 + 1)
    }
}

/// Sprite colour entry in the palette store. AGA bases the lookup on the
/// BPLCON4 ESPRM high nibble (even sprites) or OSPRM low nibble (odd
/// sprites, and attached pairs, which display through the odd channel);
/// pre-AGA uses the classic 16..31 block. Attached pairs use the 4-bit
/// pixel index directly; unattached sprites add the pair's 4-colour offset.
pub(super) fn sprite_color_entry(
    control: ControlState,
    sprite: usize,
    idx: u8,
    attached: bool,
) -> usize {
    let offset = if attached {
        idx as usize
    } else {
        (sprite / 2) * 4 + idx as usize
    };
    if control.aga() {
        let nibble = if attached || sprite & 1 == 1 {
            control.bplcon4 & 0x0F
        } else {
            (control.bplcon4 >> 4) & 0x0F
        } as usize;
        (nibble << 4) + offset
    } else {
        16 + offset
    }
}

#[derive(Clone, Copy)]
pub(super) struct SpriteClip {
    pub(super) x_start: usize,
    pub(super) x_stop: usize,
    pub(super) y_start: usize,
    pub(super) y_stop: usize,
}

/// Denise's display gate for normal sprites, per framebuffer row: the
/// horizontal DIW flip-flop AND the line's first BPL1DAT load (see
/// [`sprite_pixel_inside_display_window`]).
#[derive(Clone, Copy)]
pub(super) struct SpriteDisplayGate<'a> {
    /// Column of each row's first BPL1DAT load; `None` is a line with no
    /// load, border across its width. A row past the table is enabled from
    /// the line start (see [`sprite_display_enable_x_for_y`]).
    pub(super) display_enable_x_by_y: &'a [Option<usize>],
    /// The horizontal window flip-flop's open runs, one entry per rendered
    /// row (see [`compute_h_window_rows`]).
    pub(super) h_window_rows: &'a [HWindowRow],
}

impl SpriteDisplayGate<'_> {
    pub(super) fn display_enable_x(&self, y: usize) -> Option<usize> {
        sprite_display_enable_x_for_y(self.display_enable_x_by_y, y)
    }

    /// Whether Denise shows a normal sprite pixel at framebuffer (x, y).
    pub(super) fn open_at(&self, control: ControlState, y: usize, x: usize) -> bool {
        sprite_pixel_inside_display_window(
            control,
            &self.h_window_rows[y],
            x,
            self.display_enable_x(y),
        )
    }

    /// [`Self::open_at`] for each 35 ns half of column x. A Lisa DIWHIGH
    /// H0 edge falls inside a column; on a 35 ns canvas the half on the
    /// closed side of it shows no sprite sample, on every row, whether
    /// bitplane DMA or a manual BPL1DAT write opened the line.
    pub(super) fn open_halves(&self, control: ControlState, y: usize, x: usize) -> [bool; 2] {
        if !self.open_at(control, y, x) {
            return [false; 2];
        }
        let closed_halves = &self.h_window_rows[y].closed_halves;
        if control.border_sprite_enabled() || closed_halves.is_empty() {
            return [true; 2];
        }
        [
            !closed_halves.contains(&(x * 2)),
            !closed_halves.contains(&(x * 2 + 1)),
        ]
    }

    /// Whether the collision detector sees a normal sprite pixel at
    /// framebuffer (x, y). This keeps the DIWSTRT..DIWSTOP register range
    /// that the bus-side live detector clips to
    /// (`live_sprite_pixel_inside_display_window` in bus.rs), so CLXDAT
    /// reads the same whichever path presents the frame.
    // TODO: Model the horizontal window flip-flop in the live collision
    // detector and gate collisions with it here too: a sprite shown left of
    // DIWSTRT under a carried-open window does not yet collide.
    pub(super) fn collision_open_at(&self, control: ControlState, y: usize, x: usize) -> bool {
        sprite_pixel_inside_register_window(control, x, self.display_enable_x(y))
    }
}

// Scaffolding for the renderer's sprite unit-test helpers. Sprite DMA is now
// sourced from captured DMA lines (see bus.rs), so the renderer no longer reads
// pointer-refresh state; the helpers keep this shape only to drive tests.
#[cfg(test)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
pub(super) struct SpritePointerRefresh {
    pub(super) refreshed: bool,
    pub(super) ptr: u32,
    pub(super) beam: Option<(u32, u32)>,
}

#[derive(Clone, Copy)]
pub(super) struct BeamSpriteState {
    pub(super) sprpos: [u16; 8],
    pub(super) sprctl: [u16; 8],
    pub(super) sprdata: [u16; 8],
    pub(super) sprdatb: [u16; 8],
    pub(super) spr_armed: [bool; 8],
    pub(super) direct_data_armed: [bool; 8],
    /// Lisa only: FMODE SPR32/SPAGEM widen manual sprites too. A CPU/Copper
    /// SPRxDATA/SPRxDATB write loads the same 16-bit value into every word
    /// of the wide holding register, so a manual wide sprite repeats its
    /// 16-pixel pattern across the 32/64-pixel window (WinUAE model).
    pub(super) aga: bool,
    /// The sprite vertical comparators are ten bits wide (ECS Agnus,
    /// Alice): SPRxCTL SV9/EV9 count in the control words' vertical window.
    pub(super) sprite_v9: bool,
    pub(super) bplcon0: u16,
    pub(super) fmode: u16,
    /// Sprites reused with DMA off (SPREN cleared mid-frame): the bus
    /// established the held pixel data off-screen, and the Copper repositions
    /// them via SPRxPOS. When present the sprite is armed and displays this
    /// held data (with its full wide-fetch words, unlike a manual SPRxDATA
    /// write which only replicates one word) at the current SPRxPOS, clipped
    /// per reposition interval. The held state is captured only after sprite
    /// DMA has already made the channel active; once SPREN is off, the DMA
    /// descriptor's later VSTOP no longer clears that latched display data.
    pub(super) held: [Option<HeldSpriteLine>; 8],
    /// The registers came from the hardware-true latch view: sprite DMA is
    /// idle this frame, so they are exactly what Denise holds and an armed
    /// sprite serializes on every line (Denise has no vertical comparator).
    pub(super) hardware_latch: bool,
}

impl BeamSpriteState {
    /// `use_hardware_latch` picks the register view the replay starts from:
    /// with sprite DMA idle this frame the armed latches follow Denise's own
    /// rules across DMA history, so the hardware-true view (manual writes
    /// AND DMA fetches) is the source; with captured DMA driving the frame
    /// the replay owns only CPU/Copper writes and is calibrated against the
    /// write-shadow view.
    pub(super) fn from_render_state(
        state: &RenderState,
        held: &[Option<HeldSpriteLine>; 8],
        use_hardware_latch: bool,
    ) -> Self {
        let (mut sprpos, mut sprctl, sprdata, sprdatb, mut spr_armed) = if use_hardware_latch {
            (
                state.spr_hw_pos,
                state.spr_hw_ctl,
                state.spr_hw_data,
                state.spr_hw_datb,
                state.spr_hw_armed,
            )
        } else {
            (
                state.sprpos,
                state.sprctl,
                state.sprdata,
                state.sprdatb,
                state.spr_armed,
            )
        };
        for (i, h) in held.iter().enumerate() {
            if let Some(held) = h {
                let (pos, ctl) = sprite_control_words_from_parts(
                    held.vstart,
                    held.vstop,
                    held.line.hstart,
                    held.line.hsub_70ns,
                    held.line.hsub_35ns,
                    held.line.attached,
                );
                sprpos[i] = pos;
                sprctl[i] = ctl;
                spr_armed[i] = true;
            }
        }
        Self {
            sprpos,
            sprctl,
            sprdata,
            sprdatb,
            spr_armed,
            direct_data_armed: [false; 8],
            aga: matches!(state.agnus_revision, AgnusRevision::AgaAlice),
            sprite_v9: state.agnus_revision.sprite_v9(),
            bplcon0: state.bplcon0,
            fmode: state.fmode,
            held: *held,
            hardware_latch: use_hardware_latch,
        }
    }

    fn disarm_nonheld_latched_output(&mut self) {
        for sprite in 0..8 {
            if self.held[sprite].is_none() {
                self.spr_armed[sprite] = false;
                self.direct_data_armed[sprite] = false;
            }
        }
    }

    pub(super) fn apply_write(&mut self, off: u16, val: u16) {
        if off == 0x100 {
            self.bplcon0 = val;
            return;
        }
        if off == 0x1FC {
            if self.aga {
                self.fmode = val & 0xC00F;
            }
            return;
        }
        let idx = ((off - 0x140) / 8) as usize;
        if idx >= 8 {
            return;
        }
        match (off - 0x140) & 0x0006 {
            0x0 => self.sprpos[idx] = val,
            0x2 => {
                self.sprctl[idx] = val;
                self.spr_armed[idx] = false;
                self.direct_data_armed[idx] = false;
            }
            0x4 => {
                self.sprdata[idx] = val;
                self.spr_armed[idx] = true;
                self.direct_data_armed[idx] = true;
            }
            0x6 => self.sprdatb[idx] = val,
            _ => {}
        }
    }

    pub(super) fn line_for_sprite(
        &self,
        sprite: usize,
        beam_y: i32,
        x_start: usize,
        x_stop: usize,
    ) -> Option<SpriteLine> {
        if x_start >= x_stop || !self.spr_armed[sprite] {
            return None;
        }
        let pos = self.sprpos[sprite];
        let ctl = self.sprctl[sprite];
        let held = self.held[sprite];
        let hstart = crate::bus::sprite_hstart_for_fmode(sprite_hstart(pos, ctl), self.fmode);
        let hsub_70ns = sprite_hsub_70ns(ctl);
        let hsub_35ns = self.aga && sprite_hsub_35ns(ctl);
        let base_x =
            sprite_nominal_base_framebuffer_x(pos, ctl, self.bplcon0, self.fmode, self.aga);
        // A held sprite was already active when SPREN was cleared. With no
        // sprite DMA slot running, the DMA descriptor's stop comparator cannot
        // retire the latched data; later SPRxPOS writes simply reposition it.
        if let Some(held) = held {
            return Some(SpriteLine {
                hstart,
                hsub_70ns,
                hsub_35ns,
                beam_y,
                data: held.line.data,
                datb: held.line.datb,
                data_ext: held.line.data_ext,
                datb_ext: held.line.datb_ext,
                width_words: held.line.width_words,
                attached: ctl & 0x0080 != 0,
                x_start,
                x_stop,
            });
        }
        // SPRxDATA/SPRxDATB writes update Denise's data latches, but the
        // serializer only copies those latches when the horizontal sprite
        // comparator fires. A write after that compare is for a later compare,
        // not the remaining pixels of the current word.
        if x_start as i32 > base_x {
            return None;
        }
        // The write-shadow view does not carry what sprite DMA did to the
        // latch, so a latch seeded there is kept to the control words'
        // vertical window. The hardware-true view needs no such limit.
        if !self.direct_data_armed[sprite] && !self.hardware_latch {
            let vstart = sprite_vstart(pos, ctl, self.sprite_v9);
            let vstop = sprite_vstop(ctl, self.sprite_v9);
            // Normal pair: [vstart, vstop). Equal start/stop is an empty window;
            // only a strictly inverted pair wraps through the frame boundary.
            let in_window = if vstop == vstart {
                false
            } else if vstop > vstart {
                beam_y >= vstart && beam_y < vstop
            } else {
                beam_y >= vstart || beam_y < vstop
            };
            if !in_window {
                return None;
            }
        }
        let width_words = if self.aga {
            sprite_width_words_from_fmode(self.fmode)
        } else {
            1
        };
        let data = self.sprdata[sprite];
        let datb = self.sprdatb[sprite];
        let (data_ext, datb_ext) = if width_words > 1 {
            ([data; 3], [datb; 3])
        } else {
            ([0; 3], [0; 3])
        };
        Some(SpriteLine {
            hstart,
            hsub_70ns,
            hsub_35ns,
            beam_y,
            data,
            datb,
            data_ext,
            datb_ext,
            width_words,
            attached: ctl & 0x0080 != 0,
            x_start,
            x_stop,
        })
    }
}

/// FMODE SPR32/SPAGEM (bits 2-3): 16-bit words per sprite channel, i.e. the
/// sprite output width in words (16/32/64 pixels).
pub(super) fn sprite_width_words_from_fmode(fmode: u16) -> u8 {
    match (fmode >> 2) & 0x0003 {
        0 => 1,
        3 => 4,
        _ => 2,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn manual_sprite_lines_from_events(
    initial_state: &RenderState,
    events: &[BeamRegisterWrite],
) -> Vec<Vec<SpriteLine>> {
    manual_sprite_lines_from_events_with_visible_line0(
        initial_state,
        events,
        &[None; 8],
        PAL_VISIBLE_LINE0,
        FB_HEIGHT,
        true,
        true,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ManualSpriteFlushMode {
    ClipAtEnd,
    PreserveStartedOutput,
}

/// `sprite_dma_observed` says whether sprite DMA actually fetched data this
/// frame. The beam replay only sees CPU/Copper register writes; when DMA also
/// drives a channel, Agnus writes POS/CTL/DATA through the same Denise
/// registers without appearing here. The replay therefore starts non-held
/// channels disarmed and lets captured DMA lines own DMA-loaded data, while
/// actual beam-timed SPRxDATA writes still seed the latch for later retiming.
/// With sprite DMA idle Denise's own rules apply unmodified: SPRxDATA arms at
/// any beam position, SPRxCTL disarms, and SPRxPOS never disarms, so an armed
/// sprite serializes on every line (there is no vertical comparator in Denise).
pub(super) fn manual_sprite_lines_from_events_with_visible_line0(
    initial_state: &RenderState,
    events: &[BeamRegisterWrite],
    held: &[Option<HeldSpriteLine>; 8],
    visible_line0: i32,
    rows: usize,
    include_latched_sprite_state: bool,
    sprite_dma_observed: bool,
) -> Vec<Vec<SpriteLine>> {
    let mut regs =
        BeamSpriteState::from_render_state(initial_state, held, include_latched_sprite_state);
    if sprite_dma_observed && !include_latched_sprite_state {
        regs.disarm_nonheld_latched_output();
    }
    let visible_end = visible_line0 + rows as i32;
    let mut next_beam: [(i32, usize); 8] = std::array::from_fn(|sprite| {
        if include_latched_sprite_state || held[sprite].is_some() {
            (visible_line0, 0usize)
        } else {
            (visible_end, 0usize)
        }
    });
    let mut lines = vec![Vec::new(); 8];

    for event in events {
        let off = event.offset & 0x01FE;
        if off == 0x100 {
            // BPLCON0.SHRES controls whether SPRxCTL's 70 ns horizontal
            // sub-position bit participates in the comparator.
            regs.apply_write(off, event.value);
            continue;
        }
        if off == 0x1FC {
            // FMODE changes the manual sprite output width, so flush every
            // sprite's pending span at the old width before applying it.
            let event_beam = manual_sprite_event_beam(event.vpos, event.hpos, visible_line0, rows);
            for sprite in 0..8 {
                flush_manual_sprite_lines(
                    sprite,
                    &regs,
                    next_beam[sprite],
                    event_beam,
                    ManualSpriteFlushMode::ClipAtEnd,
                    &mut lines,
                );
                next_beam[sprite] = event_beam;
            }
            regs.apply_write(off, event.value);
            continue;
        }
        if !(0x140..=0x17F).contains(&off) {
            continue;
        }
        let sprite = ((off - 0x140) / 8) as usize;
        if sprite >= 8 {
            continue;
        }
        let event_beam = manual_sprite_event_beam_for_sprite_write(
            off,
            event.vpos,
            event.hpos,
            visible_line0,
            rows,
            matches!(event.source, BeamWriteSource::Copper),
        );
        flush_manual_sprite_lines(
            sprite,
            &regs,
            next_beam[sprite],
            event_beam,
            ManualSpriteFlushMode::PreserveStartedOutput,
            &mut lines,
        );
        if sprite_dma_observed
            && !include_latched_sprite_state
            && held[sprite].is_none()
            && (off - 0x140) & 0x0006 == 0
            && event.hpos < SPRITE_DMA_PAIR_CAPTURE_HPOS[sprite / 2]
        {
            if regs.direct_data_armed[sprite] {
                regs.spr_armed[sprite] = false;
            }
            regs.direct_data_armed[sprite] = false;
        }
        regs.apply_write(off, event.value);
        if sprite_dma_observed
            && (event.vpos as i32) < visible_line0
            && matches!((off - 0x140) & 0x0006, 0x4 | 0x6)
        {
            regs.direct_data_armed[sprite] = false;
        }
        next_beam[sprite] = event_beam;
    }

    for sprite in 0..8 {
        flush_manual_sprite_lines(
            sprite,
            &regs,
            next_beam[sprite],
            (visible_end, 0),
            ManualSpriteFlushMode::ClipAtEnd,
            &mut lines,
        );
    }

    lines
}

pub(super) fn manual_sprite_lines_from_captured_dma_reuse(
    initial_state: &RenderState,
    events: &[BeamRegisterWrite],
    captured_sprite_lines: &[CapturedSpriteLine],
    visible_line0: i32,
    rows: usize,
) -> Vec<Vec<SpriteLine>> {
    let mut lines = vec![Vec::new(); 8];
    if captured_sprite_lines.is_empty() || events.is_empty() {
        return lines;
    }

    let visible_end = visible_line0 + rows as i32;
    let mut events_by_sprite: [Vec<BeamRegisterWrite>; 8] = std::array::from_fn(|_| Vec::new());
    for event in events {
        let off = event.offset & 0x01FE;
        if !(0x140..=0x17F).contains(&off) {
            continue;
        }
        let sprite = ((off - 0x140) / 8) as usize;
        if sprite < events_by_sprite.len() {
            events_by_sprite[sprite].push(*event);
        }
    }

    for captured in captured_sprite_lines {
        let sprite = captured.sprite;
        if sprite >= 8 || events_by_sprite[sprite].is_empty() {
            continue;
        }
        let beam_y = captured.beam_y;
        if beam_y < visible_line0 || beam_y >= visible_end {
            continue;
        }

        let mut held = [None; 8];
        held[sprite] = Some(HeldSpriteLine {
            line: *captured,
            vstart: beam_y,
            vstop: beam_y + 1,
        });
        let mut regs = BeamSpriteState::from_render_state(initial_state, &held, false);
        let mut next_beam = (visible_end, 0usize);
        let dma_hpos = SPRITE_DMA_PAIR_CAPTURE_HPOS[sprite / 2];

        for event in events_by_sprite[sprite]
            .iter()
            .filter(|event| event.vpos as i32 == beam_y && event.hpos >= dma_hpos)
        {
            let off = event.offset & 0x01FE;
            let event_beam = manual_sprite_event_beam_for_sprite_write(
                off,
                event.vpos,
                event.hpos,
                visible_line0,
                rows,
                matches!(event.source, BeamWriteSource::Copper),
            );

            match (off - 0x140) & 0x0006 {
                // SPRxPOS re-arms the horizontal comparator. If sprite DMA has
                // already loaded this scanline's data, a later POS write can
                // reuse that data without another SPRxDATA write.
                0x0 => {
                    flush_manual_sprite_lines(
                        sprite,
                        &regs,
                        next_beam,
                        event_beam,
                        ManualSpriteFlushMode::PreserveStartedOutput,
                        &mut lines,
                    );
                    regs.apply_write(off, event.value);
                    next_beam = event_beam;
                }
                // DATA/CTL writes leave the DMA-seeded reuse model. The normal
                // beam-timed manual replay handles explicitly written data;
                // CTL disarms output until DATA arms it again. The disarm has
                // to stick in this replay too: it clears Denise's armed latch,
                // so a later SPRxPOS write on the same line cannot serialize
                // the DMA-loaded words either.
                _ => {
                    flush_manual_sprite_lines(
                        sprite,
                        &regs,
                        next_beam,
                        event_beam,
                        ManualSpriteFlushMode::ClipAtEnd,
                        &mut lines,
                    );
                    if (off - 0x140) & 0x0006 == 0x2 {
                        regs.apply_write(off, event.value);
                    }
                    next_beam = (visible_end, 0);
                }
            }
        }

        flush_manual_sprite_lines(
            sprite,
            &regs,
            next_beam,
            (beam_y + 1, 0),
            ManualSpriteFlushMode::ClipAtEnd,
            &mut lines,
        );
    }

    lines
}

/// Sprite DMA lands its fetched words in Denise's data latches and arms the
/// channel, but the serializer only copies those latches when the horizontal
/// comparator fires at HSTART. A SPRxCTL write clears the armed bit, so a CTL
/// write that lands between the fetch slot and the comparator match cancels
/// the fetched line outright: nothing is ever loaded for it. That is how a
/// Copper-multiplexed sprite panel retires its channels on the line below the
/// panel, where sprite DMA is still fetching against a descriptor whose
/// vertical stop never matches. A CTL write *after* the match cannot recall
/// pixels the serializer has already shifted out, and a SPRxDATA write arms
/// the channel again.
///
/// Returns the captured lines that are still armed at any comparator match;
/// a cancelled fetch reaches neither the renderer nor the collision
/// accumulator. HSTART is in lo-res pixels and the beam position in colour
/// clocks, hence the halving.
#[cfg(test)]
pub(super) fn retain_armed_captured_sprite_lines<'a>(
    captured_sprite_lines: &'a [CapturedSpriteLine],
    events: &[BeamRegisterWrite],
    fmode: u16,
) -> Cow<'a, [CapturedSpriteLine]> {
    let timeline = crate::bus::SpriteDmaMatchTimeline::new(fmode, events);
    retain_armed_captured_sprite_lines_with_timeline(captured_sprite_lines, &timeline)
}

pub(super) fn retain_armed_captured_sprite_lines_with_timeline<'a>(
    captured_sprite_lines: &'a [CapturedSpriteLine],
    timeline: &crate::bus::SpriteDmaMatchTimeline,
) -> Cow<'a, [CapturedSpriteLine]> {
    let armed_at_any_match = |line: &CapturedSpriteLine| {
        let matches = timeline.match_hstarts(line);
        // A DMA line with no in-range match can still seed a later SPRxPOS
        // register reuse, so let the regular replay decide whether it draws.
        matches.iter().all(Option::is_none)
            || matches
                .into_iter()
                .flatten()
                .any(|hstart| timeline.armed_at(line, hstart))
    };
    if captured_sprite_lines.iter().all(armed_at_any_match) {
        return Cow::Borrowed(captured_sprite_lines);
    }
    Cow::Owned(
        captured_sprite_lines
            .iter()
            .filter(|line| armed_at_any_match(line))
            .copied()
            .collect(),
    )
}

pub(super) fn merge_dma_seeded_manual_sprite_lines(
    manual_lines: &mut [Vec<SpriteLine>],
    mut dma_seeded_lines: Vec<Vec<SpriteLine>>,
) {
    for (sprite, seeded) in dma_seeded_lines.iter_mut().enumerate() {
        if seeded.is_empty() {
            continue;
        }
        let target = &mut manual_lines[sprite];
        clip_sprite_lines_around_register_lines(seeded, target);
        target.append(seeded);
        target.sort_by_key(|line| (line.beam_y, line.x_start, line.x_stop));
    }
}

pub(super) fn manual_sprite_event_beam_for_sprite_write(
    off: u16,
    vpos: u32,
    hpos: u32,
    visible_line0: i32,
    rows: usize,
    copper: bool,
) -> (i32, usize) {
    match (off - 0x140) & 0x0006 {
        // SPRxPOS re-arms the sprite horizontal comparator. When the
        // write happens before the newly programmed HSTART, the sprite can
        // still begin at HSTART; clipping in the later colour-output register
        // domain delays attached pairs whose even/odd position writes are
        // staggered by the Copper.
        0x0 => manual_sprite_position_event_beam(vpos, hpos, visible_line0, rows, copper),
        // SPRxDATA/SPRxDATB update the latches copied by Denise's horizontal
        // sprite comparator. If the write reaches that path before the
        // comparator fires, the new data belongs to the current scanline.
        0x4 | 0x6 => manual_sprite_data_event_beam(vpos, hpos, visible_line0, rows, copper),
        _ => manual_sprite_event_beam(vpos, hpos, visible_line0, rows),
    }
}

pub(super) fn manual_sprite_event_beam(
    vpos: u32,
    hpos: u32,
    visible_line0: i32,
    rows: usize,
) -> (i32, usize) {
    let visible_end = visible_line0 + rows as i32;
    let vpos = vpos as i32;
    if vpos < visible_line0 {
        return (visible_line0, 0);
    }
    if vpos >= visible_end {
        return (visible_end, 0);
    }
    let (_, x) = beam_to_framebuffer_pos_with_visible_line0(vpos as u32, hpos, visible_line0, rows);
    (vpos, x)
}

pub(super) fn manual_sprite_position_event_beam(
    vpos: u32,
    hpos: u32,
    visible_line0: i32,
    rows: usize,
    copper: bool,
) -> (i32, usize) {
    let visible_end = visible_line0 + rows as i32;
    let vpos = vpos as i32;
    if vpos < visible_line0 {
        return (visible_line0, 0);
    }
    if vpos >= visible_end {
        return (visible_end, 0);
    }
    let x = sprite_position_write_framebuffer_x_from(hpos, copper);
    (vpos, x)
}

pub(super) fn manual_sprite_data_event_beam(
    vpos: u32,
    hpos: u32,
    visible_line0: i32,
    rows: usize,
    copper: bool,
) -> (i32, usize) {
    let visible_end = visible_line0 + rows as i32;
    let vpos = vpos as i32;
    if vpos < visible_line0 {
        return (visible_line0, 0);
    }
    if vpos >= visible_end {
        return (visible_end, 0);
    }
    let x = sprite_data_write_framebuffer_x_from(hpos, copper);
    (vpos, x)
}

/// Reposition pipeline for the writer: the Copper's bus landings carry the
/// WAIT-comparator lookahead, so copper-sourced sprite writes use the shorter
/// [`COPPER_SPRITE_REGISTER_WRITE_PIPELINE_CCK`] to reposition where the demo
/// author (and vAmiga) place them; CPU writes keep the calibrated pipeline.
fn sprite_register_write_pipeline_cck(copper: bool) -> u32 {
    if copper {
        COPPER_SPRITE_REGISTER_WRITE_PIPELINE_CCK
    } else {
        SPRITE_REGISTER_WRITE_PIPELINE_CCK
    }
}

pub(super) fn sprite_position_write_framebuffer_x_from(hpos: u32, copper: bool) -> usize {
    let hpos = hpos.saturating_sub(sprite_register_write_pipeline_cck(copper));
    ((hpos as i32 * 2 - diw_hstart_fb0()) * 2).clamp(0, FB_WIDTH as i32) as usize
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn sprite_position_write_framebuffer_x(hpos: u32) -> usize {
    sprite_position_write_framebuffer_x_from(hpos, false)
}

pub(super) fn sprite_data_write_framebuffer_x_from(hpos: u32, copper: bool) -> usize {
    sprite_position_write_framebuffer_x_from(hpos, copper)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn sprite_data_write_framebuffer_x(hpos: u32) -> usize {
    sprite_position_write_framebuffer_x_from(hpos, false)
}

pub(super) fn flush_manual_sprite_lines(
    sprite: usize,
    regs: &BeamSpriteState,
    start_beam: (i32, usize),
    end_beam: (i32, usize),
    mode: ManualSpriteFlushMode,
    lines: &mut [Vec<SpriteLine>],
) {
    let (start_line, start_x) = start_beam;
    let (end_line, end_x) = end_beam;
    if start_line > end_line || (start_line == end_line && start_x >= end_x) {
        return;
    }
    let end_exclusive = if end_x == 0 { end_line } else { end_line + 1 };
    for beam_y in start_line..end_exclusive {
        let x_start = if beam_y == start_line { start_x } else { 0 };
        let mut x_stop = if beam_y == end_line { end_x } else { FB_WIDTH };
        if mode == ManualSpriteFlushMode::PreserveStartedOutput && beam_y == end_line {
            let pos = regs.sprpos[sprite];
            let ctl = regs.sprctl[sprite];
            let base_x =
                sprite_nominal_base_framebuffer_x(pos, ctl, regs.bplcon0, regs.fmode, regs.aga);
            if x_stop as i32 >= base_x {
                x_stop = FB_WIDTH;
            }
        }
        if let Some(line) = regs.line_for_sprite(sprite, beam_y, x_start, x_stop) {
            lines[sprite].push(line);
        }
    }
}

#[cfg(test)]
pub(super) fn render_sprites(
    state: &RenderState,
    ram: &[u8],
    fb: &mut [u32],
    clip: SpriteClip,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    playfield_mask: &[u8],
    collision_pixels: &mut [CollisionPixel],
    sprite_ptr_refreshed: [bool; 8],
    captured_sprite_lines: &[CapturedSpriteLine],
    sprite_dma_observed: bool,
) -> u16 {
    #[cfg(feature = "internal-diagnostics")]
    if crate::envcfg::flag("COPPERLINE_EXP_NO_SPRITE_RENDER") {
        return 0;
    }
    render_sprites_with_manual_lines(
        state,
        ram,
        fb,
        clip,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        playfield_mask,
        collision_pixels,
        sprite_pointer_refreshes_from_mask(sprite_ptr_refreshed),
        captured_sprite_lines,
        sprite_dma_observed,
        None,
    )
}

#[cfg(test)]
pub(super) fn render_sprites_with_manual_lines(
    state: &RenderState,
    ram: &[u8],
    fb: &mut [u32],
    clip: SpriteClip,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    playfield_mask: &[u8],
    collision_pixels: &mut [CollisionPixel],
    // Sprite pointer refreshes are no longer consumed by the renderer (captured
    // sprite DMA is authoritative); kept so existing renderer tests compile.
    _sprite_ptr_refreshes: [SpritePointerRefresh; 8],
    captured_sprite_lines: &[CapturedSpriteLine],
    sprite_dma_observed: bool,
    manual_sprite_lines: Option<&[Vec<SpriteLine>]>,
) -> u16 {
    let sprite_display_enable_x_by_y = sprite_display_enabled_from_line_start();
    render_sprites_with_manual_lines_and_writes(
        state,
        ram,
        fb,
        clip,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        &sprite_display_enable_x_by_y,
        playfield_mask,
        collision_pixels,
        captured_sprite_lines,
        sprite_dma_observed,
        manual_sprite_lines,
        PAL_VISIBLE_LINE0,
    )
}

#[cfg(test)]
pub(super) fn render_sprites_with_manual_lines_and_writes(
    state: &RenderState,
    ram: &[u8],
    fb: &mut [u32],
    clip: SpriteClip,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    sprite_display_enable_x_by_y: &[Option<usize>],
    playfield_mask: &[u8],
    collision_pixels: &mut [CollisionPixel],
    captured_sprite_lines: &[CapturedSpriteLine],
    sprite_dma_observed: bool,
    manual_sprite_lines: Option<&[Vec<SpriteLine>]>,
    visible_line0: i32,
) -> u16 {
    let mut sprite_group_mask = Vec::new();
    let mut sprite_lines = std::array::from_fn(|_| Vec::new());
    let mut attached_beams = std::array::from_fn(|_| Vec::new());
    let mut sprite_subpixels = SpriteSubpixelState::from_collapsed(fb, playfield_mask);
    let h_window_rows = compute_h_window_rows(base_controls, control_segments, visible_line0);
    render_sprites_with_manual_lines_and_writes_reusing_mask(
        state,
        ram,
        fb,
        clip,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        SpriteDisplayGate {
            display_enable_x_by_y: sprite_display_enable_x_by_y,
            h_window_rows: &h_window_rows,
        },
        playfield_mask,
        &mut sprite_subpixels,
        collision_pixels,
        &mut sprite_group_mask,
        &mut sprite_lines,
        &mut attached_beams,
        captured_sprite_lines,
        sprite_dma_observed,
        manual_sprite_lines,
        visible_line0,
        &crate::bus::SpriteDmaMatchTimeline::new(state.fmode, std::iter::empty()),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_sprites_with_manual_lines_and_writes_reusing_mask(
    state: &RenderState,
    ram: &[u8],
    fb: &mut [u32],
    clip: SpriteClip,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    display_gate: SpriteDisplayGate<'_>,
    playfield_mask: &[u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    sprite_group_mask: &mut Vec<u8>,
    sprite_lines: &mut [Vec<SpriteLine>; 8],
    attached_beams: &mut [Vec<i32>; 4],
    captured_sprite_lines: &[CapturedSpriteLine],
    sprite_dma_observed: bool,
    manual_sprite_lines: Option<&[Vec<SpriteLine>]>,
    visible_line0: i32,
    sprite_timeline: &crate::bus::SpriteDmaMatchTimeline,
) -> u16 {
    #[cfg(feature = "internal-diagnostics")]
    if crate::envcfg::flag("COPPERLINE_EXP_NO_SPRITE_RENDER") {
        return 0;
    }

    if ram.is_empty() && !sprite_dma_observed {
        return 0;
    }

    let mut clxdat = 0u16;
    sprite_group_mask.resize(fb.len(), 0);
    sprite_group_mask.fill(0);
    let use_captured_sprite_dma = sprite_dma_observed;
    for (sprite, lines) in sprite_lines.iter_mut().enumerate() {
        collect_sprite_lines_into(
            sprite,
            state,
            captured_sprite_lines,
            use_captured_sprite_dma,
            manual_sprite_lines,
            sprite_timeline,
            lines,
        );
    }

    // Draw low-priority sprite pairs first so lower-numbered pairs
    // overwrite higher-numbered pairs, matching Denise's fixed sprite
    // group priority.
    for pair in (0..4).rev() {
        let even_sprite = pair * 2;
        let odd_sprite = even_sprite + 1;
        let even_lines = &sprite_lines[even_sprite];
        let odd_lines = &sprite_lines[odd_sprite];
        pair_attached_beams_into(even_lines, odd_lines, &mut attached_beams[pair]);
        let pair_attached_beams = &attached_beams[pair];

        clxdat |= render_attached_sprite_pair_lines(
            even_sprite,
            even_lines,
            odd_lines,
            pair_attached_beams,
            fb,
            clip,
            base_palettes,
            palette_segments,
            base_controls,
            control_segments,
            display_gate,
            playfield_mask,
            sprite_subpixels,
            collision_pixels,
            sprite_group_mask,
            visible_line0,
        );
        clxdat |= render_unattached_sprite_pair_lines(
            even_sprite,
            even_lines,
            odd_lines,
            pair_attached_beams,
            fb,
            clip,
            base_palettes,
            palette_segments,
            base_controls,
            control_segments,
            display_gate,
            playfield_mask,
            sprite_subpixels,
            collision_pixels,
            sprite_group_mask,
            visible_line0,
        );
    }
    clxdat
}

/// The sorted, deduplicated beam lines on which this sprite pair has an
/// attached line. Computed once per pair: the per-line attach test is a
/// binary search here instead of a rescan of every line of the pair
/// (quadratic on sprite-multiplexing games, a measured render hot spot).
fn pair_attached_beams_into(
    even_lines: &[SpriteLine],
    odd_lines: &[SpriteLine],
    beams: &mut Vec<i32>,
) {
    beams.clear();
    beams.extend(
        even_lines
            .iter()
            .chain(odd_lines.iter())
            .filter(|line| line.attached)
            .map(|line| line.beam_y),
    );
    beams.sort_unstable();
    beams.dedup();
}

pub(super) fn render_unattached_sprite_pair_lines(
    even_sprite: usize,
    even_lines: &[SpriteLine],
    odd_lines: &[SpriteLine],
    attached_beams: &[i32],
    fb: &mut [u32],
    clip: SpriteClip,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    display_gate: SpriteDisplayGate<'_>,
    playfield_mask: &[u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    sprite_group_mask: &mut [u8],
    visible_line0: i32,
) -> u16 {
    let mut clxdat = 0u16;
    let odd_sprite = even_sprite + 1;
    clxdat |= render_collected_sprite_lines(
        odd_sprite,
        odd_lines,
        |line| attached_beams.binary_search(&line.beam_y).is_err(),
        fb,
        clip,
        base_palettes,
        palette_segments,
        base_controls,
        control_segments,
        display_gate,
        playfield_mask,
        sprite_subpixels,
        collision_pixels,
        sprite_group_mask,
        visible_line0,
    );
    for even in even_lines {
        if attached_beams.binary_search(&even.beam_y).is_ok() {
            continue;
        }
        clxdat |= draw_sprite_line(
            even_sprite,
            even,
            fb,
            clip,
            base_palettes,
            palette_segments,
            base_controls,
            control_segments,
            display_gate,
            playfield_mask,
            sprite_subpixels,
            collision_pixels,
            sprite_group_mask,
            visible_line0,
        );
    }
    clxdat
}

pub(super) fn render_collected_sprite_lines<F>(
    sprite: usize,
    lines: &[SpriteLine],
    mut include_line: F,
    fb: &mut [u32],
    clip: SpriteClip,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    display_gate: SpriteDisplayGate<'_>,
    playfield_mask: &[u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    sprite_group_mask: &mut [u8],
    visible_line0: i32,
) -> u16
where
    F: FnMut(&SpriteLine) -> bool,
{
    let mut clxdat = 0u16;
    for line in lines {
        if !include_line(line) {
            continue;
        }
        clxdat |= draw_sprite_line(
            sprite,
            line,
            fb,
            clip,
            base_palettes,
            palette_segments,
            base_controls,
            control_segments,
            display_gate,
            playfield_mask,
            sprite_subpixels,
            collision_pixels,
            sprite_group_mask,
            visible_line0,
        );
    }
    clxdat
}

/// Expand one attached pair into a zeroed row of 35 ns colour indices.
/// Return the range of framebuffer columns containing the samples.
/// Captured and manual segments may overlap and need not be sorted. The
/// first nonzero sample wins independently in each channel, so a later
/// segment can fill a transparent hole without replacing its partner.
pub(super) fn sample_attached_sprite_row(
    even_lines: &[SpriteLine],
    odd_lines: &[SpriteLine],
    beam_y: i32,
    control: ControlState,
    segments: &[ControlSegment],
    samples: &mut [u8; FB_WIDTH * 2],
) -> std::ops::Range<usize> {
    let mut start = samples.len();
    let mut stop = 0;
    for (lines, shift) in [(even_lines, 0), (odd_lines, 2)] {
        let mask = 3 << shift;
        for line in lines.iter().filter(|line| line.beam_y == beam_y) {
            let sampler = SpriteLineSampler::new(line, control, segments);
            for (left, right, value) in sampler.painted_spans(0, samples.len() as i32) {
                start = start.min(left as usize);
                stop = stop.max(right as usize);
                for sample in &mut samples[left as usize..right as usize] {
                    if *sample & mask == 0 {
                        *sample |= value << shift;
                    }
                }
            }
        }
    }
    start / 2..stop.div_ceil(2)
}

pub(super) fn render_attached_sprite_pair_lines(
    even_sprite: usize,
    even_lines: &[SpriteLine],
    odd_lines: &[SpriteLine],
    attached_beams: &[i32],
    fb: &mut [u32],
    clip: SpriteClip,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    display_gate: SpriteDisplayGate<'_>,
    playfield_mask: &[u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    sprite_group_mask: &mut [u8],
    visible_line0: i32,
) -> u16 {
    let mut clxdat = 0u16;
    for &beam_y in attached_beams {
        let y = beam_y - visible_line0;
        if y < 0 || y >= base_controls.len() as i32 {
            continue;
        }
        let y = y as usize;
        if y < clip.y_start || y >= clip.y_stop {
            continue;
        }

        let mut samples = [0u8; FB_WIDTH * 2];
        let span = sample_attached_sprite_row(
            even_lines,
            odd_lines,
            beam_y,
            base_controls[y],
            &control_segments[y],
            &mut samples,
        );
        for x in span.start.max(clip.x_start)..span.end.min(clip.x_stop) {
            let left = samples[2 * x];
            let right = samples[2 * x + 1];
            let active = left | right;
            if active == 0 {
                continue;
            }
            let control = control_at_x(base_controls[y], &control_segments[y], x);
            let fb_idx = y * FB_WIDTH + x;
            if display_gate.collision_open_at(control, y, x) {
                clxdat |= generated_sprite_pair_collision_bits(
                    even_sprite,
                    fb_idx,
                    control.clxcon,
                    active & 0b0011 != 0,
                    active & 0b1100 != 0,
                    sprite_group_mask,
                    collision_pixels,
                    playfield_mask,
                );
            }
            let [left_open, right_open] = display_gate.open_halves(control, y, x);
            let left_idx = if left_open { left } else { 0 };
            let right_idx = if right_open { right } else { 0 };
            let subpixel_masks = sprite_subpixels.playfield_masks[fb_idx];
            let left_visible =
                left_idx != 0 && sprite_has_priority(even_sprite, subpixel_masks[0], control);
            let right_visible =
                right_idx != 0 && sprite_has_priority(even_sprite, subpixel_masks[1], control);
            if !left_visible && !right_visible {
                continue;
            }
            // Debugger layer isolation: an attached pair's pixels use both
            // channels, so hiding either sprite hides the pair's output.
            // Collisions above are already accumulated from the true data.
            let sprite_mask = super::active_debug_sprite_mask();
            if sprite_mask & (0b11 << even_sprite) != 0b11 << even_sprite {
                continue;
            }
            let bank_controls =
                sprite_bank_controls(base_controls[y], &control_segments[y], x, control);
            let resolve = |idx, half: usize| {
                let color_idx = sprite_color_entry(bank_controls[half], even_sprite, idx, true);
                let entry =
                    palette_entry_at_x(&base_palettes[y], &palette_segments[y], x, color_idx);
                sprite_pixel_rgba(control, entry)
            };
            let same_bank = bank_controls[0].bplcon4 == bank_controls[1].bplcon4;
            let (left, right) =
                if left_visible && right_visible && left_idx == right_idx && same_bank {
                    let pixel = resolve(left_idx, 0);
                    (Some(pixel), Some(pixel))
                } else {
                    (
                        left_visible.then(|| resolve(left_idx, 0)),
                        right_visible.then(|| resolve(right_idx, 1)),
                    )
                };
            let canvas_scale = super::active_canvas_scale();
            let out_base = y * FB_WIDTH * canvas_scale + x * canvas_scale;
            paint_sprite_subpixel_pair(
                fb,
                out_base,
                canvas_scale,
                &mut sprite_subpixels.pixels[fb_idx],
                sprite_subpixels.sources.get_mut(fb_idx),
                even_sprite,
                left,
                right,
            );
        }
    }
    clxdat
}

pub(super) fn sprite_pair_attach_active_for_beam(
    even_lines: &[SpriteLine],
    odd_lines: &[SpriteLine],
    beam_y: i32,
) -> bool {
    even_lines
        .iter()
        .chain(odd_lines.iter())
        .any(|line| line.beam_y == beam_y && line.attached)
}

pub(super) fn sprite_lines_pixel_bits_at(
    lines: &[SpriteLine],
    beam_y: i32,
    y: usize,
    x: i32,
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
) -> u8 {
    lines
        .iter()
        .filter(|line| line.beam_y == beam_y)
        .find_map(|line| {
            let idx = sprite_line_pixel_bits_at(line, x, base_controls[y], &control_segments[y]);
            (idx != 0).then_some(idx)
        })
        .unwrap_or(0)
}

pub(super) fn sprite_line_pixel_bits_at(
    line: &SpriteLine,
    x: i32,
    base_control: ControlState,
    control_segments: &[ControlSegment],
) -> u8 {
    SpriteLineSampler::new(line, base_control, control_segments).pixel_bits_at(x)
}

pub(super) fn clip_sprite_lines_around_register_lines(
    lines: &mut Vec<SpriteLine>,
    register_lines: &[SpriteLine],
) {
    if lines.is_empty() || register_lines.is_empty() {
        return;
    }

    let mut clipped = Vec::with_capacity(lines.len());
    for line in lines.drain(..) {
        let mut segments = vec![(line.x_start, line.x_stop)];
        for register_line in register_lines
            .iter()
            .filter(|register_line| register_line.beam_y == line.beam_y)
        {
            let mask_start = register_line.x_start.max(line.x_start);
            let mask_stop = register_line.x_stop.min(line.x_stop);
            if mask_start >= mask_stop {
                continue;
            }
            let mut next_segments = Vec::new();
            for (start, stop) in segments {
                if start < mask_start {
                    next_segments.push((start, mask_start));
                }
                if mask_stop < stop {
                    next_segments.push((mask_stop, stop));
                }
            }
            segments = next_segments;
            if segments.is_empty() {
                break;
            }
        }
        for (x_start, x_stop) in segments {
            let mut segment = line;
            segment.x_start = x_start;
            segment.x_stop = x_stop;
            clipped.push(segment);
        }
    }
    *lines = clipped;
}

/// The control state whose BPLCON4 selects the sprite colour bank in each
/// 35 ns half of framebuffer pixel `x`.
///
/// On Lisa a BPLCON4 write reaches the sprite colour lookup one 35 ns
/// sample after the framebuffer column the write is placed at: the left
/// half of that column still shows the old bank. Software that switches
/// the bank mid-line under a sprite sets SPRxCTL's 35 ns position bit so
/// the sprite's pixel edges fall on the switch (SANITY's Roots 2.0 does on
/// all eight sprites of its Copper-coloured sprite screen); with the
/// switch on a whole column, each one left a half-pixel of the wrong bank.
fn sprite_bank_controls(
    base_control: ControlState,
    control_segments: &[ControlSegment],
    x: usize,
    control: ControlState,
) -> [ControlState; 2] {
    if !control.aga() || control_segments.is_empty() || x == 0 {
        return [control; 2];
    }
    [control_at_x(base_control, control_segments, x - 1), control]
}

#[inline]
fn paint_sprite_subpixel_pair(
    fb: &mut [u32],
    out_base: usize,
    canvas_scale: usize,
    composite: &mut [u32; 2],
    sources: Option<&mut [u8; 2]>,
    sprite: usize,
    left: Option<u32>,
    right: Option<u32>,
) {
    if let Some(pixel) = left {
        composite[0] = pixel;
    }
    if let Some(pixel) = right {
        composite[1] = pixel;
    }
    if let Some(sources) = sources {
        let source = super::PIXEL_SOURCE_SPRITE0 + sprite.min(7) as u8;
        if left.is_some() {
            sources[0] = source;
        }
        if right.is_some() {
            sources[1] = source;
        }
    }
    if left.is_none() && right.is_none() {
        return;
    }

    if canvas_scale == 2 {
        fb[out_base..out_base + 2].copy_from_slice(composite);
    } else {
        fb[out_base] = rgba8_blend_halves(composite[0], composite[1]);
    }
}

#[inline]
fn sprite_pixel_rgba(control: ControlState, entry: crate::chipset::denise::PaletteEntry) -> u32 {
    let color_latch = entry.latch();
    let transparent = control.genlock_transparent(color_latch, None, false);
    let color = if control.aga() {
        entry.rgb24() & 0x00FF_FFFF
    } else {
        rgb12_to_rgb24(color_rgb12(color_latch))
    };
    rgb24_to_rgba8_alpha(color, !transparent)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_sprite_line(
    sprite: usize,
    line: &SpriteLine,
    fb: &mut [u32],
    clip: SpriteClip,
    base_palettes: &[Palette],
    palette_segments: &[Vec<PaletteSegment>],
    base_controls: &[ControlState],
    control_segments: &[Vec<ControlSegment>],
    display_gate: SpriteDisplayGate<'_>,
    playfield_mask: &[u8],
    sprite_subpixels: &mut SpriteSubpixelState,
    collision_pixels: &mut [CollisionPixel],
    sprite_group_mask: &mut [u8],
    visible_line0: i32,
) -> u16 {
    let y = line.beam_y - visible_line0;
    if y < 0 || y >= base_controls.len() as i32 {
        return 0;
    }
    let y = y as usize;
    if y < clip.y_start || y >= clip.y_stop {
        return 0;
    }
    let sampler = SpriteLineSampler::new(line, base_controls[y], &control_segments[y]);
    let Some((mut x_start, mut x_stop)) = sampler.framebuffer_range() else {
        return 0;
    };
    x_start = x_start.max(clip.x_start as i32);
    x_stop = x_stop.min(clip.x_stop as i32);
    let mut clxdat = 0u16;

    let mut samples = [0u8; SPRITE_LINE_MAX_SAMPLES];
    let samples = &mut samples[..(x_stop - x_start).max(0) as usize * 2];
    sampler.sample_from(x_start * 2, samples);
    for (x, sample) in (x_start..x_stop).zip(samples.chunks_exact(2)) {
        let (left_idx, right_idx) = (sample[0], sample[1]);
        if left_idx == 0 && right_idx == 0 {
            continue;
        }
        let x = x as usize;
        let fb_idx = y * FB_WIDTH + x;
        let control = control_at_x(base_controls[y], &control_segments[y], x);
        if display_gate.collision_open_at(control, y, x) {
            clxdat |= generated_sprite_collision_bits(
                sprite,
                fb_idx,
                control.clxcon,
                sprite_group_mask,
                collision_pixels,
                playfield_mask,
            );
        }
        let [left_open, right_open] = display_gate.open_halves(control, y, x);
        let left_idx = if left_open { left_idx } else { 0 };
        let right_idx = if right_open { right_idx } else { 0 };
        let subpixel_masks = sprite_subpixels.playfield_masks[fb_idx];
        let left_visible = left_idx != 0 && sprite_has_priority(sprite, subpixel_masks[0], control);
        let right_visible =
            right_idx != 0 && sprite_has_priority(sprite, subpixel_masks[1], control);
        if !left_visible && !right_visible {
            continue;
        }
        // Debugger layer isolation: output only, after the collision bits
        // above are accumulated from the true 35 ns samples.
        if super::active_debug_sprite_mask() & (1 << sprite) == 0 {
            continue;
        }
        let bank_controls =
            sprite_bank_controls(base_controls[y], &control_segments[y], x, control);
        let resolve = |idx, half: usize| {
            let color_idx = sprite_color_entry(bank_controls[half], sprite, idx, false);
            let entry = palette_entry_at_x(&base_palettes[y], &palette_segments[y], x, color_idx);
            sprite_pixel_rgba(control, entry)
        };
        let same_bank = bank_controls[0].bplcon4 == bank_controls[1].bplcon4;
        let (left, right) = if left_visible && right_visible && left_idx == right_idx && same_bank {
            let pixel = resolve(left_idx, 0);
            (Some(pixel), Some(pixel))
        } else {
            (
                left_visible.then(|| resolve(left_idx, 0)),
                right_visible.then(|| resolve(right_idx, 1)),
            )
        };
        let canvas_scale = super::active_canvas_scale();
        let out_base = y * FB_WIDTH * canvas_scale + x * canvas_scale;
        paint_sprite_subpixel_pair(
            fb,
            out_base,
            canvas_scale,
            &mut sprite_subpixels.pixels[fb_idx],
            sprite_subpixels.sources.get_mut(fb_idx),
            sprite,
            left,
            right,
        );
    }
    clxdat
}

pub(super) fn collect_sprite_lines(
    sprite: usize,
    state: &RenderState,
    captured_sprite_lines: &[CapturedSpriteLine],
    use_captured_sprite_dma: bool,
    manual_sprite_lines: Option<&[Vec<SpriteLine>]>,
) -> Vec<SpriteLine> {
    let mut lines = Vec::new();
    collect_sprite_lines_into(
        sprite,
        state,
        captured_sprite_lines,
        use_captured_sprite_dma,
        manual_sprite_lines,
        &crate::bus::SpriteDmaMatchTimeline::new(state.fmode, std::iter::empty()),
        &mut lines,
    );
    lines
}

pub(super) fn collect_sprite_lines_into(
    sprite: usize,
    state: &RenderState,
    captured_sprite_lines: &[CapturedSpriteLine],
    use_captured_sprite_dma: bool,
    manual_sprite_lines: Option<&[Vec<SpriteLine>]>,
    sprite_timeline: &crate::bus::SpriteDmaMatchTimeline,
    lines: &mut Vec<SpriteLine>,
) {
    lines.clear();

    // Agnus has already resolved DMA conflicts at each captured slot.
    if use_captured_sprite_dma {
        lines.extend(
            captured_sprite_lines
                .iter()
                .filter(|line| line.sprite == sprite)
                .flat_map(|line| {
                    sprite_timeline
                        .match_hstarts(line)
                        .into_iter()
                        .flatten()
                        .filter(|&hstart| sprite_timeline.armed_at(line, hstart))
                        .map(|hstart| SpriteLine {
                            hstart,
                            hsub_70ns: line.hsub_70ns,
                            hsub_35ns: line.hsub_35ns,
                            beam_y: line.beam_y,
                            data: line.data,
                            datb: line.datb,
                            data_ext: line.data_ext,
                            datb_ext: line.datb_ext,
                            width_words: line.width_words,
                            attached: line.attached,
                            x_start: 0,
                            x_stop: FB_WIDTH,
                        })
                }),
        );
    }

    if let Some(register_lines) = manual_sprite_lines.and_then(|lines| lines.get(sprite)) {
        clip_sprite_lines_around_register_lines(lines, register_lines);
        lines.extend_from_slice(register_lines);
        return;
    }

    // With no captured sprite DMA for this frame, render any armed sprites
    // from their latched registers (CPU-driven sprites); captured DMA is the
    // source whenever Agnus actually fetched sprite data.
    if !use_captured_sprite_dma && state.spr_hw_armed[sprite] {
        let regs = BeamSpriteState::from_render_state(state, &[None; 8], true);
        let pos = regs.sprpos[sprite];
        let ctl = regs.sprctl[sprite];
        let v9 = state.agnus_revision.sprite_v9();
        lines.extend(
            (sprite_vstart(pos, ctl, v9)..sprite_vstop(ctl, v9))
                .filter_map(|beam_y| regs.line_for_sprite(sprite, beam_y, 0, FB_WIDTH)),
        );
    }
}

#[cfg(test)]
pub(super) fn sprite_dma_repeat_remains_armed(
    line: &CapturedSpriteLine,
    repeat_hstart: i32,
    events: &[BeamRegisterWrite],
) -> bool {
    crate::bus::SpriteDmaMatchTimeline::new(0, events).armed_at(line, repeat_hstart)
}

pub(super) fn sprite_has_priority(sprite: usize, playfield: u8, control: ControlState) -> bool {
    // Denise resolves the two playfields against each other first (opacity,
    // then PF2PRI where both are opaque) and holds only the winning field's
    // BPLCON2 code in the depth comparison, so a sprite pixel is tested
    // against that single code: e.g. PF1P=0 with PF2P=4 keeps an opaque PF1
    // in front of a sprite that itself covers PF2 (vAmiga keeps one zPF value
    // per pixel in its z-buffer; cross-checked band by band by
    // timing-test/sprprobe-dpfpri, including the circular programmings where
    // PF2PRI and the sprite codes disagree about the field order).
    let winner = match playfield {
        0 => return true,
        3 if control.pf2_priority() => 2,
        3 => 1,
        pf => pf,
    };
    let group = (sprite / 2) as u8;
    group < control.playfield_priority_code(winner).min(4)
}

#[cfg(test)]
pub(super) fn sprite_base_framebuffer_x(
    hstart: i32,
    hsub_70ns: bool,
    base_control: ControlState,
    control_segments: &[ControlSegment],
) -> i32 {
    sprite_base_framebuffer_x_resolved(
        crate::bus::sprite_hstart_for_fmode(hstart, base_control.fmode),
        hsub_70ns,
        base_control,
        control_segments,
    )
}

fn sprite_base_framebuffer_x_resolved(
    hstart: i32,
    hsub_70ns: bool,
    base_control: ControlState,
    control_segments: &[ControlSegment],
) -> i32 {
    // The serializer's first pixel appears one lo-res pixel after the
    // horizontal comparator match (crate::bus::SPRITE_OUTPUT_DELAY_LORES,
    // ruler-probed against FS-UAE and vAmiga). The anchor carries the
    // active canvas shift like every comparator mapping.
    let base_x = (hstart + crate::bus::SPRITE_OUTPUT_DELAY_LORES - diw_hstart_fb0()
        + active_canvas_shift_h())
        * 2;
    let sample_x = base_x.clamp(0, FB_WIDTH.saturating_sub(1) as i32) as usize;
    let control = control_at_x(base_control, control_segments, sample_x);
    base_x + i32::from(hsub_70ns && sprite_hsub_70ns_applies(control.aga(), control.shres()))
}

/// Whether SPRxCTL's 70 ns position bit moves the sprite. Lisa applies it
/// (and the 35 ns bit below it) in every display mode; on ECS Denise the
/// model applies it in super-hi-res, where sprite pixels are that fine.
pub(super) fn sprite_hsub_70ns_applies(aga: bool, shres: bool) -> bool {
    aga || shres
}

pub(super) fn sprite_nominal_base_framebuffer_x(
    pos: u16,
    ctl: u16,
    bplcon0: u16,
    fmode: u16,
    aga: bool,
) -> i32 {
    let hstart = crate::bus::sprite_hstart_for_fmode(sprite_hstart(pos, ctl), fmode);
    (hstart + crate::bus::SPRITE_OUTPUT_DELAY_LORES - diw_hstart_fb0() + active_canvas_shift_h())
        * 2
        + i32::from(
            sprite_hsub_70ns(ctl) && sprite_hsub_70ns_applies(aga, bplcon0 & BPLCON0_SHRES != 0),
        )
}

/// The display-gate column of row `y` in the render's framebuffer
/// coordinates (see [`super::display_gate_x_by_line`]). A row past the end
/// of the table is treated as enabled from the line start.
pub(super) fn sprite_display_enable_x_for_y(
    display_gate_x_by_y: &[Option<usize>],
    y: usize,
) -> Option<usize> {
    if y < display_gate_x_by_y.len() {
        display_gate_x_by_y[y]
    } else {
        Some(0)
    }
}

/// The bus-recorded first-BPL1DAT column of row `y`, moved into the render's
/// framebuffer coordinates.
pub(super) fn bus_display_enable_x_for_y(
    sprite_display_enable_x_by_y: &[Option<usize>],
    y: usize,
) -> Option<usize> {
    let enable_x = if y < sprite_display_enable_x_by_y.len() {
        sprite_display_enable_x_by_y[y]
    } else {
        Some(0)
    };
    // The capture records the enable column in display-framebuffer
    // coordinates, clamped at the capture's left edge. On an origin-shifted
    // canvas a recorded column maps across exactly; a clamped 0 says only
    // that the enable came at or before the display capture's edge, so it
    // stays "from the canvas start".
    let shift = super::active_canvas_origin_cck() * 4;
    enable_x.map(|x| {
        if x == 0 || shift == 0 {
            x
        } else {
            (x as i32 - shift).max(0) as usize
        }
    })
}

/// The pre-flip-flop sprite clip: the line's BPL1DAT gate and the
/// DIWSTRT..DIWSTOP register range. Only the collision detector uses it
/// (see [`SpriteDisplayGate::collision_open_at`]).
fn sprite_pixel_inside_register_window(
    control: ControlState,
    x: usize,
    display_enable_x: Option<usize>,
) -> bool {
    if control.border_sprite_enabled() {
        return true;
    }
    if display_enable_x.is_none_or(|enable_x| x < enable_x) {
        return false;
    }
    let (x_start, x_stop) = control.display_window_x();
    x >= x_start && x < x_stop
}

pub(super) fn sprite_pixel_inside_display_window(
    control: ControlState,
    h_window: &HWindowRow,
    x: usize,
    display_enable_x: Option<usize>,
) -> bool {
    if control.border_sprite_enabled() {
        return true;
    }
    let Some(enable_x) = display_enable_x else {
        return false;
    };
    if x < enable_x {
        return false;
    }
    // Denise clips normal sprites with the same two-part gate that opens the
    // playfield: the horizontal DIW flip-flop AND the line's first BPL1DAT
    // load. `enable_x` is that load's column, so between DIWSTRT and the
    // first fetched word of a late-DDF line a sprite stays hidden (vAmigaTS
    // Denise/Sprites/clip/diwclip A500 OCS-Denise, A500+ and A1200 photos:
    // the bar's left edge holds at the first data pixel until DIWSTRT passes
    // it). A manual BPL1DAT write opens it too, also on a scanline where the
    // vertical bitplane window is closed.
    //
    // The flip-flop, not the DIWSTRT..DIWSTOP span: a window whose stop
    // never matches (an OCS/ECS DIWSTOP past the counter's $1C7 line end)
    // stays open across the line wrap, so every following line is open
    // from its first pixel, left of DIWSTRT, for sprites as for the
    // playfield.
    h_window.open_at(x)
}

pub(super) fn generated_sprite_collision_bits(
    sprite: usize,
    fb_idx: usize,
    clxcon: u16,
    sprite_group_mask: &mut [u8],
    collision_pixels: &mut [CollisionPixel],
    _playfield_mask: &[u8],
) -> u16 {
    let group = sprite / 2;
    if sprite & 1 != 0 && clxcon & (1 << (12 + group)) == 0 {
        return 0;
    }
    let bit = 1u8 << group;
    let mut clxdat = 0u16;
    let prior_sprites = sprite_group_mask[fb_idx];
    if prior_sprites != 0 {
        for other in 0..4 {
            if prior_sprites & (1 << other) != 0 && other != group {
                clxdat |= sprite_sprite_clx_bit(group, other);
            }
        }
    }
    let collision = collision_pixels[fb_idx];
    if collision.pf1_match() {
        clxdat |= 1 << (group + 1);
    }
    if collision.pf2_match() {
        clxdat |= 1 << (group + 5);
    }
    sprite_group_mask[fb_idx] |= bit;
    clxdat
}

pub(super) fn generated_sprite_pair_collision_bits(
    even_sprite: usize,
    fb_idx: usize,
    clxcon: u16,
    even_opaque: bool,
    odd_opaque: bool,
    sprite_group_mask: &mut [u8],
    collision_pixels: &mut [CollisionPixel],
    _playfield_mask: &[u8],
) -> u16 {
    let group = even_sprite / 2;
    // CLXCON bits 12..15 (ENSP1/3/5/7) gate the odd sprite of each pair
    // into collision detection.
    let odd_collides = odd_opaque && clxcon & (1 << (12 + group)) != 0;
    if !even_opaque && !odd_collides {
        return 0;
    }
    let bit = 1u8 << group;
    let mut clxdat = 0u16;
    let prior_sprites = sprite_group_mask[fb_idx];
    if prior_sprites != 0 {
        for other in 0..4 {
            if prior_sprites & (1 << other) != 0 && other != group {
                clxdat |= sprite_sprite_clx_bit(group, other);
            }
        }
    }
    let collision = collision_pixels[fb_idx];
    if collision.pf1_match() {
        clxdat |= 1 << (group + 1);
    }
    if collision.pf2_match() {
        clxdat |= 1 << (group + 5);
    }
    sprite_group_mask[fb_idx] |= bit;
    clxdat
}

pub(super) fn sprite_sprite_clx_bit(a: usize, b: usize) -> u16 {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    match (lo, hi) {
        (0, 1) => 1 << 9,
        (0, 2) => 1 << 10,
        (0, 3) => 1 << 11,
        (1, 2) => 1 << 12,
        (1, 3) => 1 << 13,
        (2, 3) => 1 << 14,
        _ => 0,
    }
}

/// Vertical start of the control words' window; `v9` adds SPRxCTL's SV9
/// on a chipset whose sprite comparators are ten bits wide.
pub(super) fn sprite_vstart(pos: u16, ctl: u16, v9: bool) -> i32 {
    crate::chipset::agnus::sprite_vstart_from_words(pos, ctl, v9)
}

/// Vertical stop of the control words' window; `v9` adds SPRxCTL's EV9.
pub(super) fn sprite_vstop(ctl: u16, v9: bool) -> i32 {
    crate::chipset::agnus::sprite_vstop_from_ctl(ctl, v9)
}

pub(super) fn sprite_hstart(pos: u16, ctl: u16) -> i32 {
    (((pos & 0x00FF) << 1) | (ctl & 0x0001)) as i32
}

pub(super) fn sprite_hsub_70ns(ctl: u16) -> bool {
    ctl & 0x0010 != 0
}

/// SPRxCTL bit 3: Lisa's 35 ns horizontal position bit.
pub(super) fn sprite_hsub_35ns(ctl: u16) -> bool {
    ctl & 0x0008 != 0
}

pub(super) fn sprite_control_words_from_parts(
    vstart: i32,
    vstop: i32,
    hstart: i32,
    hsub_70ns: bool,
    hsub_35ns: bool,
    attached: bool,
) -> (u16, u16) {
    let vstart = vstart as u16;
    let vstop = vstop as u16;
    let hstart = hstart as u16;
    let pos = ((vstart & 0x00FF) << 8) | ((hstart >> 1) & 0x00FF);
    // Lines past 511 exist only on a programmable ECS/AGA scan, where the
    // tenth bits are SV9 (bit 6) and EV9 (bit 5).
    let mut ctl = ((vstop & 0x00FF) << 8)
        | ((vstart & 0x0100) >> 6)
        | ((vstop & 0x0100) >> 7)
        | ((vstart & 0x0200) >> 3)
        | ((vstop & 0x0200) >> 4)
        | (hstart & 0x0001);
    if hsub_70ns {
        ctl |= 0x0010;
    }
    if hsub_35ns {
        ctl |= 0x0008;
    }
    if attached {
        ctl |= 0x0080;
    }
    (pos, ctl)
}

#[cfg(test)]
mod performance_tests {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    /// Run this same test on both revisions to include each renderer's row
    /// selection and sampler allocations in the measurement. Frame storage
    /// and captured lines are prepared outside the timed region. Compare the
    /// output hashes as well as timings; these are isolated render costs, not
    /// whole-emulator speedups.
    #[test]
    #[ignore = "isolated performance measurement; run release builds with --nocapture"]
    fn bench_attached_sprite_rows() {
        const ROWS: usize = 256;
        const ITERATIONS: usize = 1_000;
        for (name, merged, width_words, odd_only_rows, attached_rows) in [
            ("sorted-16", false, 1, false, ROWS),
            ("merged-16", true, 1, false, ROWS),
            ("odd-only-16", false, 1, true, ROWS),
            ("merged-64", true, 4, false, ROWS),
            ("sparse-one-merged-16", true, 1, false, 1),
            ("sparse-two-merged-16", true, 1, false, 2),
        ] {
            // Sparse calls are much shorter; give them enough repetitions
            // to measure without changing the established dense workloads.
            let iterations = if attached_rows <= 2 {
                100_000
            } else {
                ITERATIONS
            };
            let control = ControlState {
                agnus_revision: if width_words == 4 {
                    AgnusRevision::AgaAlice
                } else {
                    AgnusRevision::Ocs
                },
                bplcon2: 0x24,
                bplcon4: 0x0011,
                clxcon: 1 << 13,
                ..ControlState::default()
            };
            let controls = vec![control; ROWS];
            let control_segments = vec![Vec::new(); ROWS];
            let mut palette = Palette::new();
            for idx in 16..32 {
                palette.write_ocs(idx, (idx as u16 - 15) * 0x111);
            }
            let palettes = vec![palette; ROWS];
            let palette_segments = vec![Vec::new(); ROWS];
            let enable_x = vec![Some(0); ROWS];
            let h_window_rows =
                compute_h_window_rows(&controls, &control_segments, PAL_VISIBLE_LINE0);
            let mut even_lines = Vec::new();
            let mut odd_lines = Vec::new();
            for row in 0..ROWS {
                let line = SpriteLine {
                    hstart: DIW_HSTART_FB0 - crate::bus::SPRITE_OUTPUT_DELAY_LORES,
                    hsub_70ns: false,
                    hsub_35ns: false,
                    beam_y: PAL_VISIBLE_LINE0 + row as i32,
                    data: 0xA55A,
                    datb: 0x3333,
                    data_ext: [0xA55A; 3],
                    datb_ext: [0x3333; 3],
                    width_words,
                    attached: row % (ROWS / attached_rows) == 0,
                    x_start: 0,
                    x_stop: FB_WIDTH,
                };
                odd_lines.push(line);
                if !odd_only_rows || row % 2 == 0 {
                    even_lines.push(SpriteLine {
                        data: 0x5AA5,
                        datb: 0x5555,
                        ..line
                    });
                }
            }
            if merged {
                // Register spans append after captured DMA rows. This keeps
                // the same row order/overlap contract as the real merge.
                for lines in [&mut even_lines, &mut odd_lines] {
                    let captured_count = lines.len();
                    for idx in 0..captured_count {
                        lines.push(SpriteLine {
                            hstart: lines[idx].hstart + 24,
                            x_start: 32,
                            x_stop: 160,
                            ..lines[idx]
                        });
                    }
                }
            }
            let beams: Vec<_> = (0..attached_rows)
                .map(|row| PAL_VISIBLE_LINE0 + (row * ROWS / attached_rows) as i32)
                .collect();
            let len = FB_WIDTH * ROWS;
            let mut fb = vec![rgb12_to_rgba8(0x000F); len];
            let playfield_mask = vec![0; len];
            let mut subpixels = SpriteSubpixelState::from_collapsed(&fb, &playfield_mask);
            let mut collisions = vec![CollisionPixel::new(true, true, true, true); len];
            let mut groups = vec![0b0101; len];
            let mut render = || {
                render_attached_sprite_pair_lines(
                    2,
                    black_box(&even_lines),
                    black_box(&odd_lines),
                    black_box(&beams),
                    black_box(&mut fb),
                    SpriteClip {
                        x_start: 0,
                        x_stop: FB_WIDTH,
                        y_start: 0,
                        y_stop: ROWS,
                    },
                    &palettes,
                    &palette_segments,
                    &controls,
                    &control_segments,
                    SpriteDisplayGate {
                        display_enable_x_by_y: &enable_x,
                        h_window_rows: &h_window_rows,
                    },
                    &playfield_mask,
                    &mut subpixels,
                    &mut collisions,
                    &mut groups,
                    PAL_VISIBLE_LINE0,
                )
            };
            let mut clxdat = 0;
            for _ in 0..10 {
                clxdat |= black_box(render());
            }
            let start = Instant::now();
            for _ in 0..iterations {
                clxdat |= black_box(render());
            }
            let elapsed = start.elapsed();
            assert_ne!(clxdat, 0);
            assert!(fb.iter().any(|&pixel| pixel != rgb12_to_rgba8(0x000F)));
            let mut hash = 0xcbf29ce484222325u64;
            let mut hash_byte = |byte: u8| {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
            };
            for pixel in fb.iter().chain(subpixels.pixels.iter().flatten()) {
                for byte in pixel.to_le_bytes() {
                    hash_byte(byte);
                }
            }
            for &mask in &groups {
                hash_byte(mask);
            }
            for collision in &collisions {
                hash_byte(collision.0);
            }
            for byte in clxdat.to_le_bytes() {
                hash_byte(byte);
            }
            println!(
                "{name}: iterations={iterations} ns_per_render={:.1} output_hash={hash:016x}",
                elapsed.as_nanos() as f64 / iterations as f64,
            );
        }
    }
}
