// SPDX-License-Identifier: GPL-3.0-or-later

//! Host input dispatch: mouse capture and motion, sensitivity, scripted pointer targets, raw-device and Amiga key transitions, host modifiers, input recording.

use super::*;

impl App {
    /// Consume a middle-button capture-release gesture before UI or guest
    /// dispatch. The matching lift belongs to the same host action, even if
    /// the mouse has been captured again in the meantime.
    pub(super) fn handle_middle_click_release(
        &mut self,
        button: MouseButton,
        state: ElementState,
    ) -> bool {
        if button != MouseButton::Middle {
            return false;
        }
        if self.middle_click_release_held {
            if state == ElementState::Released {
                self.middle_click_release_held = false;
            }
            return true;
        }
        if !self.middle_click_release || !self.mouse_captured || state != ElementState::Pressed {
            return false;
        }
        self.middle_click_release_held = true;
        self.capture_suspended_by_ui = false;
        if self.debug_layout_active {
            self.release_debug_guest_input();
        } else {
            self.set_mouse_captured(false);
        }
        true
    }

    pub(super) fn toggle_mouse_capture(&mut self) {
        if !self.mouse_captured && self.mouse_port().is_none() {
            self.show_osd("No mouse on either port".to_string());
            return;
        }
        // An explicit toggle settles the question either way: whatever the
        // UI borrowed earlier is no longer owed back.
        self.capture_suspended_by_ui = false;
        self.set_mouse_captured(!self.mouse_captured);
    }

    /// Release the mouse on behalf of a panel or tool window that needs the
    /// host cursor, remembering a live capture so
    /// `restore_mouse_capture_after_ui` can hand it back when the last of
    /// them closes. Without that, opening the debugger over a captured
    /// session left the machine uncaptured for good -- most visible in
    /// fullscreen, where there is no desktop to reach for anyway.
    ///
    /// This covers the routes that can be taken *while* captured, which is
    /// the keyboard shortcuts. The menu and status bar are not among them:
    /// their click targets are refused while the mouse is captured, so
    /// reaching them means releasing it by hand first, and that explicit
    /// release is not something to undo afterwards.
    pub(super) fn suspend_mouse_capture_for_ui(&mut self) {
        if self.mouse_captured {
            self.capture_suspended_by_ui = true;
            self.set_mouse_captured(false);
        }
    }

    /// Take the grab if the capture mode takes it without a click (see
    /// `grabs_without_a_click`) and the moment is right for it: the window
    /// holds the focus, nothing else wants the cursor, and there is a mouse
    /// on a port to drive.
    ///
    /// Deliberately driven by discrete events (focus gain, entering
    /// fullscreen, the last panel closing) rather than polled per frame --
    /// a poll would re-take the grab the instant the operator released it
    /// with the shortcut, leaving no way to get the cursor back at all.
    pub(super) fn apply_auto_mouse_capture(&mut self) {
        if !grabs_without_a_click(self.mouse_capture, self.fullscreen_display_is_bare())
            || self.mouse_captured
            || !self.main_window_focused
            || self.ui_wants_cursor()
            || self.mouse_port().is_none()
        {
            return;
        }
        self.set_mouse_captured(true);
        // This hides the host cursor without the operator having done
        // anything to ask for it, so say once how to get it back. Every
        // later focus gain re-grabs silently.
        if self.mouse_captured && !self.auto_capture_hint_shown {
            self.auto_capture_hint_shown = true;
            self.show_osd(format!(
                "Mouse captured ({HOST_SHORTCUT_MODIFIER_LABEL}+G releases)"
            ));
        }
    }

    /// Whether the window is fullscreen with nothing in it but the
    /// display: no status bar, and no keyboard, MT-32 or Coppersynth strip
    /// under it. Every click in such a window lands on the display, so
    /// click mode would take the grab on the first one anyway. Fullscreen
    /// as the window reports it, not as asked: a compositor can refuse the
    /// request, and the pointer must not be taken in a window that stayed
    /// on the desktop (`settle_fullscreen_request` grabs once it is granted).
    pub(super) fn fullscreen_display_is_bare(&self) -> bool {
        self.reported_fullscreen() && window_present_height() == present_height()
    }

    /// The status bar or the last strip under the display has just gone.
    /// If that left a fullscreen window with only the display in it, this
    /// is a moment to take the grab, as entering fullscreen is. Elsewhere
    /// it is not one: auto mode grabs on focus, and taking the grab here
    /// would undo a shortcut release just because the bar was hidden.
    pub(super) fn capture_if_display_left_bare(&mut self) {
        if self.fullscreen_display_is_bare() {
            self.apply_auto_mouse_capture();
        }
    }

    /// Re-take a capture the UI borrowed, once nothing still wants the
    /// cursor. A no-op unless `suspend_mouse_capture_for_ui` recorded one,
    /// so a session that was never captured is never surprised by a grab.
    pub(super) fn restore_mouse_capture_after_ui(&mut self) {
        if !self.capture_suspended_by_ui || self.ui_wants_cursor() {
            return;
        }
        // Same guard the click-to-capture path applies: with no mouse left
        // on either port there is nothing to drive, and grabbing would only
        // trap a hidden cursor. Cheap insurance against a port device that
        // changed while the panel was open -- and the loan is void, not
        // outstanding, because no later event can repay it.
        if self.mouse_port().is_none() {
            self.capture_suspended_by_ui = false;
            return;
        }
        // A grab wants the focus. Closing a tool window hands the focus back
        // to the main window, but the order of that against this call is the
        // window manager's business: attempted too early the grab fails, and
        // clearing the loan on a failed grab would lose the capture for good
        // -- the very thing this mechanism exists to prevent. Leave it
        // outstanding and let the Focused(true) that follows retry.
        if !self.main_window_focused {
            return;
        }
        self.set_mouse_captured(true);
        // Only a grab that actually took discharges the loan.
        if self.mouse_captured {
            self.capture_suspended_by_ui = false;
        }
    }

    /// COPPERLINE_DIAG_CURSOR: trace how the most recent click maps from host
    /// physical coordinates through the scaler pass's clip rect into a
    /// canvas/region hit. The tool for diagnosing mouse capture on DPI scale
    /// changes and mixed-scale monitors (see the ScaleFactorChanged handler):
    /// if a status-bar click logs region=display(->capture), the surface and
    /// clip rect have drifted out of agreement.
    pub(super) fn log_cursor_diag(&self, button: MouseButton) {
        if !crate::envcfg::flag("COPPERLINE_DIAG_CURSOR") {
            return;
        }
        let display_src = self.display_canvas_src();
        let Some(r) = self.render.as_ref() else {
            return;
        };
        let scale_factor = r.window.scale_factor();
        let inner = r.window.inner_size();
        let phys = self.last_cursor_phys;
        // The rect the display quad is actually drawn into -- the
        // sub-rect's under autocrop or per-axis scaling, the classic
        // letterbox otherwise -- so the trace shows the same mapping the
        // position below went through.
        let layout = if self.ui.active() {
            main_ui_present_layout(r, display_src, self.rtg_present_dims)
        } else {
            main_present_layout(r, display_src, self.rtg_present_dims)
        };
        let clip = layout.display_dst;
        let texture = (
            texture_width(r.texture_scale) as u32,
            texture_height(r.texture_scale) as u32,
        );
        let pos = phys.and_then(|p| layout.cursor_position(p));
        let region = match pos {
            Some(p) if cursor_in_status_bar(p) => "status_bar",
            Some(p) if cursor_in_display(p) => "display(->capture)",
            Some(_) => "other",
            None => "none",
        };
        info!(
            "[DIAG_CURSOR] button={button:?} phys={phys:?} scale_factor={scale_factor:.4} \
             inner={}x{} texture_scale={} clip_rect={clip:?} texture={}x{} mapped_pos={pos:?} \
             region={region} (present_h={} window_present_h={} fb_w={FB_WIDTH})",
            inner.width,
            inner.height,
            r.texture_scale,
            texture.0,
            texture.1,
            present_height(),
            window_present_height(),
        );
    }

    pub(super) fn set_mouse_captured(&mut self, captured: bool) {
        if self.mouse_captured == captured {
            return;
        }
        self.volume_dragging = false;
        self.analyzer_dragging = false;

        if captured {
            let Some(window) = self.render.as_ref().map(|r| r.window.clone()) else {
                return;
            };
            match window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|locked_err| {
                    window
                        .set_cursor_grab(CursorGrabMode::Confined)
                        .map_err(|confined_err| (locked_err, confined_err))
                }) {
                Ok(()) => {
                    self.mouse_captured = true;
                    // The machine has the mouse, and with it the
                    // keyboard: a marker left on the bar would keep
                    // taking the guest's arrow keys and lighting
                    // buttons behind its back.
                    self.nav.clear();
                    self.cursor_pos = None;
                    self.last_display_cursor_pos = None;
                    self.forget_host_mouse_motion();
                    window.set_cursor_visible(false);
                    self.refresh_window_title();
                    info!("mouse captured; press {HOST_SHORTCUT_MODIFIER_LABEL}+G to release");
                }
                Err((locked_err, confined_err)) => {
                    warn!("mouse capture failed (locked: {locked_err}; confined: {confined_err})")
                }
            }
        } else {
            // Release guest input even without a render window (for example
            // while the presentation surface is being replaced).
            self.mouse_captured = false;
            self.cursor_pos = None;
            self.last_display_cursor_pos = None;
            self.forget_host_mouse_motion();
            self.release_mouse_buttons();
            if let Some(r) = self.render.as_ref() {
                if let Err(e) = r.window.set_cursor_grab(CursorGrabMode::None) {
                    warn!("mouse release failed: {e}");
                }
                r.window.set_cursor_visible(true);
            }
            self.refresh_window_title();
            info!("mouse released");
        }
    }

    pub(super) fn release_mouse_buttons(&mut self) {
        // The machine is being told to let go whatever the hand is doing,
        // so the hand no longer holds anything warp should yield for.
        self.live_mouse_buttons = 0;
        if self.netplay.is_some() {
            self.netplay_input.held.mouse_buttons = 0;
            self.netplay_input.mouse_pending = (0, 0);
            return;
        }
        if let Some(port) = self.mouse_port() {
            let input = &mut self.emu.bus_mut().input;
            for index in 0..3 {
                input.set_mouse_button(port, index, false);
            }
        }
    }

    pub(super) fn track_uncaptured_cursor_motion(&mut self, pos: Option<(i32, i32)>) {
        let Some(pos) = pos.filter(|p| cursor_in_display(*p)) else {
            self.last_display_cursor_pos = None;
            return;
        };
        if let Some(prev) = self.last_display_cursor_pos {
            let dx = pos.0 - prev.0;
            let dy = pos.1 - prev.1;
            if dx != 0 || dy != 0 {
                // Cursor positions already invert the display layout; only
                // the sensitivity multiplier remains to be applied.
                self.add_host_mouse_delta(f64::from(dx), f64::from(dy));
            }
        }
        self.last_display_cursor_pos = Some(pos);
    }

    /// Move the mouse with the pad, in Gamepad Mouse mode.
    ///
    /// A stick is proportional where the pad has one: a slight
    /// deflection creeps and a full one crosses the screen, squared so
    /// the slow end has room to be slow in. A d-pad has only on and off,
    /// so it stands in with a hold that gathers speed -- a tap nudges,
    /// and holding a direction ramps up to the same top speed the stick
    /// reaches.
    ///
    /// Both go through the host mouse's own accumulator, so the machine
    /// is given one mouse with two hands on it rather than two mice, and
    /// the mouse-sensitivity setting means the same thing for both.
    pub(super) fn apply_pad_mouse_state(&mut self, port: usize, pad: crate::gamepad::PadState) {
        let now = Instant::now();
        // Against the clock rather than the loop: the pointer must not
        // move faster on a machine that polls more often. A long gap --
        // the loop was asleep, or the machine was paused -- is clamped
        // rather than spent all at once.
        let dt = self
            .pad_mouse_at
            .replace(now)
            .map(|then| now.saturating_duration_since(then))
            .unwrap_or_default()
            .min(PAD_MOUSE_MAX_STEP)
            .as_secs_f64();
        let js = pad.joystick;
        let (mut dx, mut dy) = (0.0, 0.0);
        let (sx, sy) = pad.stick;
        let deflection = (f64::from(sx).powi(2) + f64::from(sy).powi(2)).sqrt();
        if deflection > PAD_MOUSE_DEADZONE {
            // Past the dead zone, and squared: what is left of the throw
            // is spread over the whole speed range, so the first part of
            // it is genuinely slow.
            let travel = ((deflection - PAD_MOUSE_DEADZONE) / (1.0 - PAD_MOUSE_DEADZONE)).min(1.0);
            let speed = PAD_MOUSE_FAST * travel * travel;
            dx = f64::from(sx) / deflection * speed * dt;
            // A stick reads up as positive; the screen reads down as
            // positive.
            dy = -f64::from(sy) / deflection * speed * dt;
            self.pad_mouse_held = None;
        } else {
            let x = f64::from(i8::from(js.right) - i8::from(js.left));
            let y = f64::from(i8::from(js.down) - i8::from(js.up));
            if x != 0.0 || y != 0.0 {
                let held = self
                    .pad_mouse_held
                    .get_or_insert(now)
                    .elapsed()
                    .as_secs_f64();
                let ramp = (held / PAD_MOUSE_RAMP.as_secs_f64()).min(1.0);
                let speed = PAD_MOUSE_SLOW + (PAD_MOUSE_FAST - PAD_MOUSE_SLOW) * ramp;
                // Diagonals travel the same distance as the straights
                // rather than the square's diagonal.
                let length = (x * x + y * y).sqrt();
                dx = x / length * speed * dt;
                dy = y / length * speed * dt;
            } else {
                self.pad_mouse_held = None;
            }
        }
        if dx != 0.0 || dy != 0.0 {
            self.add_host_mouse_delta(dx, dy);
        }
        let input = &mut self.emu.bus_mut().input;
        input.set_mouse_button(port, 0, js.fire);
        input.set_mouse_button(port, 1, js.button2);
        // A pad button held as a mouse button is a hand on the machine like
        // the host mouse's own; this runs every pass, so holding it keeps
        // warp's input yield (see update_warp_input_yield) alive.
        if js.fire || js.button2 {
            self.note_live_input();
        }
    }

    /// Let go of everything the pad was holding on the mouse, and forget
    /// how long it had been held: the UI has taken the pad, or it has
    /// been unplugged, and neither is a reason for a button to stick.
    pub(super) fn release_pad_mouse(&mut self, port: usize) {
        self.pad_mouse_held = None;
        self.pad_mouse_at = None;
        let input = &mut self.emu.bus_mut().input;
        input.set_mouse_button(port, 0, false);
        input.set_mouse_button(port, 1, false);
    }

    /// Captured motion has not passed through the cursor-position map. Remove
    /// logical picture magnification before the shared accumulator; native RTG
    /// dimensions define its mouse grid independently of the host UI canvas.
    pub(super) fn add_captured_mouse_delta(&mut self, dx: f64, dy: f64) {
        let delta =
            self.render.as_ref().map_or(Some((dx, dy)), |r| {
                main_present_layout(r, self.display_canvas_src(), self.rtg_present_dims)
                    .mouse_delta(dx, dy, r.window.scale_factor(), self.rtg_present_dims)
            });
        if let Some((dx, dy)) = delta {
            self.add_host_mouse_delta(dx, dy);
        }
    }

    pub(super) fn add_host_mouse_delta(&mut self, dx: f64, dy: f64) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        // The sensitivity scale is applied to the live host mouse only, here --
        // scripted --mouse-after deltas go through apply_scripted_mouse_delta
        // and stay exact, so the core is deterministic regardless of it.
        let scale = MOUSE_MOTION_SCALE * self.mouse_sensitivity_factor;
        self.mouse_delta_remainder.0 += dx * scale;
        self.mouse_delta_remainder.1 += dy * scale;
        let ix = take_integral_mouse_delta(&mut self.mouse_delta_remainder.0);
        let iy = take_integral_mouse_delta(&mut self.mouse_delta_remainder.1);
        if ix != 0 || iy != 0 {
            self.add_mouse_delta_i32(ix, iy);
        }
    }

    /// Set the host mouse sensitivity (0-100), recomputing the speed factor.
    pub(super) fn set_mouse_sensitivity(&mut self, sensitivity: u8) {
        self.mouse_sensitivity = sensitivity.min(100);
        self.mouse_sensitivity_factor = mouse_sensitivity_factor(self.mouse_sensitivity);
    }

    /// Nudge the mouse sensitivity by one, clamped to 0-100, with an on-screen
    /// readout. Bound to the Cmd/Alt+Shift+> / < shortcuts, which ramp while
    /// held via key repeat. A no-op when no port holds a mouse, since the scale
    /// would have nothing to act on.
    pub(super) fn step_mouse_sensitivity(&mut self, up: bool) {
        if self.mouse_port().is_none() {
            return;
        }
        let next = if up {
            self.mouse_sensitivity.saturating_add(1)
        } else {
            self.mouse_sensitivity.saturating_sub(1)
        };
        self.set_mouse_sensitivity(next);
        self.show_osd(format!(
            "Mouse sensitivity: {}",
            crate::config::mouse_sensitivity_label(self.mouse_sensitivity)
        ));
    }

    pub(super) fn add_mouse_delta_i32(&mut self, dx: i32, dy: i32) {
        if self.mouse_port().is_none() {
            return;
        }
        if self.netplay.is_some() {
            self.netplay_input.add_mouse_delta(dx, dy);
            return;
        }
        self.mouse_pending.0 = self.mouse_pending.0.saturating_add(dx);
        self.mouse_pending.1 = self.mouse_pending.1.saturating_add(dy);
        self.deliver_host_mouse_motion();
    }

    /// Hand pending host-mouse motion to the port's counters, as much as
    /// this emulated frame still has room for under
    /// [`HOST_MOUSE_COUNTS_PER_FRAME`]. Runs on every host motion event and
    /// once per pass, so a remainder held back in one frame lands in the
    /// next even when the hand has stopped. What is still pending beyond one
    /// more frame's worth is dropped rather than queued: a backlog would
    /// keep the pointer coasting after the hand stops.
    pub(super) fn deliver_host_mouse_motion(&mut self) {
        if self.mouse_pending == (0, 0) {
            return;
        }
        let Some(port) = self.mouse_port() else {
            self.mouse_pending = (0, 0);
            return;
        };
        let frame = self.emu.bus().emulated_frames();
        if self.mouse_frame_sent.0 != frame {
            self.mouse_frame_sent = (frame, 0, 0);
        }
        let room_x = HOST_MOUSE_COUNTS_PER_FRAME - self.mouse_frame_sent.1;
        let room_y = HOST_MOUSE_COUNTS_PER_FRAME - self.mouse_frame_sent.2;
        let dx = self.mouse_pending.0.clamp(-room_x, room_x);
        let dy = self.mouse_pending.1.clamp(-room_y, room_y);
        self.mouse_frame_sent.1 += dx.abs();
        self.mouse_frame_sent.2 += dy.abs();
        let carry = HOST_MOUSE_COUNTS_PER_FRAME;
        self.mouse_pending.0 = (self.mouse_pending.0 - dx).clamp(-carry, carry);
        self.mouse_pending.1 = (self.mouse_pending.1 - dy).clamp(-carry, carry);
        if dx != 0 || dy != 0 {
            self.apply_scripted_mouse_delta(port as u8, dx, dy);
        }
    }

    /// Forget host-mouse motion that has not reached the machine yet: the
    /// fractional remainder and any whole counts held back for a later
    /// frame. For a capture change, a lost focus, or a netplay session
    /// taking the mouse over.
    pub(super) fn forget_host_mouse_motion(&mut self) {
        self.mouse_delta_remainder = (0.0, 0.0);
        self.mouse_pending = (0, 0);
    }

    /// Apply quadrature motion to an explicit port: scripted/CCP events
    /// drive the named port's counters whatever device is configured
    /// there, while live host-mouse motion goes through `mouse_port`.
    pub(super) fn apply_scripted_mouse_delta(&mut self, port: u8, dx: i32, dy: i32) {
        self.emu
            .bus_mut()
            .input
            .add_mouse_delta(port as usize, dx, dy);
        // Reverse-debug: note the motion so replay can reproduce it.
        self.emu
            .tt_note_input(crate::inputsched::ReplayAction::MouseMove { port, dx, dy });
    }

    /// Arm one scripted pointer target directly, for tests that do not go
    /// through the CLI.
    #[cfg(test)]
    pub(super) fn arm_scripted_pointer_target(&mut self, secs: f64, x: i32, y: i32, port: u8) {
        self.auto_mouse_to.push((secs, x, y, port));
    }

    /// Whether a scripted pointer servo is currently steering.
    #[cfg(test)]
    pub(super) fn scripted_pointer_target_active(&self) -> bool {
        self.active_mouse_to.is_some()
    }

    /// Advance the scripted `--mouse-to-after` pointer targets: start the
    /// next one that is due when nothing is steering, then let the
    /// running servo look at the display.
    ///
    /// Targets are pixels of a `--screenshot-after` capture, so the servo
    /// steers in those: each poll maps sprite 0's rendered-field origin
    /// through the capture's framing ([`Self::capture_field_map`]). A
    /// target therefore waits for the first presented frame, and one that
    /// falls due while an RTG board's frame is the screenshot is dropped,
    /// since that picture has no sprite pointer.
    ///
    /// This runs on every pass of the frame loop, in the same pass the
    /// other scheduled input fires from. A pass is an instruction budget
    /// rather than a field, so the servo itself decides when there is
    /// something new to see and a correction to make (`ServoStep::Wait`
    /// otherwise).
    pub(super) fn advance_scripted_pointer_targets(&mut self, emu_secs: f64) {
        let due = self.active_mouse_to.is_none()
            && self.auto_mouse_to.iter().any(|&(at, ..)| emu_secs >= at);
        if self.active_mouse_to.is_none() && !due {
            return;
        }
        let Some(map) = self.capture_field_map() else {
            if self.rtg_present_dims.is_some() {
                if self.active_mouse_to.take().is_none() {
                    if let Some(pos) = self
                        .auto_mouse_to
                        .iter()
                        .position(|&(at, ..)| emu_secs >= at)
                    {
                        self.auto_mouse_to.remove(pos);
                    }
                }
                warn!(
                    "auto-mouse-to: the display is an RTG board's frame, which has no sprite \
                     pointer to steer"
                );
            }
            return;
        };
        if due {
            let pos = self
                .auto_mouse_to
                .iter()
                .position(|&(at, ..)| emu_secs >= at)
                .expect("a due target");
            let (_, x, y, port) = self.auto_mouse_to.remove(pos);
            info!(
                "auto-mouse-to: steering the pointer to screenshot pixel ({x}, {y}) on port {}",
                port + 1
            );
            if self.native_screenshots {
                info!(
                    "auto-mouse-to: targets are measured in the default screenshot framing, \
                     not the --native-screenshots crop"
                );
            }
            // Seed the learned ratio in screenshot pixels: a count moves a
            // lo-res pointer two field columns and one field row.
            let (sx, sy) = map.scale();
            self.active_mouse_to = Some(
                crate::pointer::PointerServo::new(
                    port,
                    (x, y),
                    crate::pointer::DEFAULT_TOLERANCE,
                    crate::pointer::DEFAULT_MAX_FRAMES,
                )
                .with_gain((2.0 * sx, sy)),
            );
        }
        let Some(servo) = self.active_mouse_to.as_mut() else {
            return;
        };
        let bus = self.emu.bus();
        let at = crate::pointer::pointer_position(bus).and_then(|field| map.capture_point(field));
        match servo.poll_observed(bus.emulated_frames(), at) {
            crate::pointer::ServoStep::Move { port, dx, dy } => {
                self.apply_scripted_mouse_delta(port, dx, dy);
            }
            crate::pointer::ServoStep::Wait => {}
            crate::pointer::ServoStep::Arrived { x, y, frames } => {
                info!(
                    "auto-mouse-to: pointer at screenshot pixel ({x}, {y}) after {frames} frame(s)"
                );
                self.active_mouse_to = None;
            }
            crate::pointer::ServoStep::Failed(why) => {
                warn!("auto-mouse-to: {why} (screenshot pixels)");
                self.active_mouse_to = None;
            }
        }
    }

    pub(super) fn handle_raw_device_key_event(&mut self, event: RawKeyEvent) {
        if self.debug_layout_active && !self.debug_guest_input {
            return;
        }
        let PhysicalKey::Code(code) = event.physical_key else {
            return;
        };
        if !raw_device_host_key(code) {
            return;
        }
        let pressed = event.state == ElementState::Pressed;
        // A press goes where the map sends the key now, a release where its
        // press went. A host Shift or Alt remapped off the qualifiers is
        // the window's alone.
        let rawkey = if pressed {
            self.amiga_rawkey_for(code)
        } else {
            self.host_key_holds
                .rawkey_of(code)
                .or_else(|| self.amiga_rawkey_for(code))
        };
        let Some(rawkey) = rawkey.filter(|rawkey| raw_device_qualifier(*rawkey)) else {
            return;
        };

        self.raw_device_held_rawkeys[rawkey_index(rawkey)] = pressed;
        if pressed && (!self.main_window_focused || self.modal_ui_active()) {
            return;
        }
        if self.handle_keyboard_joystick_key(code, pressed) {
            return;
        }
        self.handle_host_amiga_key(code, pressed);
    }

    /// The Amiga rawkey a host key types, after the keyboard remap.
    /// Every host-to-Amiga translation goes through here, so a remap
    /// reaches the window, netplay and terminal paths alike.
    pub(super) fn amiga_rawkey_for(&self, code: KeyCode) -> Option<u8> {
        self.keymap.keyboard().rawkey_for(code)
    }

    /// A host key going down or up on its way to the Amiga keyboard. A
    /// press goes through the remap and is recorded; a release goes to the
    /// Amiga key its press went to, and only once no other host key still
    /// holds it (see [`HostKeyHolds`]). A key that types nothing is dropped.
    pub(super) fn handle_host_amiga_key(&mut self, code: KeyCode, pressed: bool) {
        if pressed {
            let Some(rawkey) = self.amiga_rawkey_for(code) else {
                return;
            };
            let down = rawkey_is_held(&self.held_rawkeys, rawkey);
            self.host_key_holds.press(code, rawkey, down);
            self.handle_live_amiga_key_event(rawkey, true);
        } else if let Some(rawkey) = self
            .host_key_holds
            .release(code, self.amiga_rawkey_for(code))
        {
            self.handle_live_amiga_key_event(rawkey, false);
        }
    }

    /// Put a new input map in force. Every key the host keyboard holds is
    /// let go first, as on focus loss: a key held across the change would
    /// otherwise be released under the new map, which may send it to
    /// another Amiga key or controller control than its press went to. The
    /// raw-device listener's qualifier state was recorded under the old map
    /// too, and a release translated by the new one would never clear it.
    pub(super) fn apply_input_map(&mut self, map: crate::keymap::KeyMap) {
        self.release_host_keys_on_focus_loss();
        self.raw_device_held_rawkeys = [false; 128];
        self.keymap = map;
    }

    pub(super) fn update_host_modifiers(&mut self, modifiers: ModifiersState) {
        self.modifiers = modifiers;
        if !modifiers.shift_key()
            && !self
                .qualifier_family_held_elsewhere(AMIGA_RAWKEY_LEFT_SHIFT, AMIGA_RAWKEY_RIGHT_SHIFT)
        {
            self.release_amiga_rawkey_if_held(AMIGA_RAWKEY_LEFT_SHIFT);
            self.release_amiga_rawkey_if_held(AMIGA_RAWKEY_RIGHT_SHIFT);
        }
        if !modifiers.alt_key()
            && !self.qualifier_family_held_elsewhere(AMIGA_RAWKEY_LEFT_ALT, AMIGA_RAWKEY_RIGHT_ALT)
        {
            self.release_amiga_rawkey_if_held(AMIGA_RAWKEY_LEFT_ALT);
            self.release_amiga_rawkey_if_held(AMIGA_RAWKEY_RIGHT_ALT);
        }
    }

    /// Whether a qualifier pair is still held by something `ModifiersState`
    /// does not see: the raw-device listener's side-specific state, or a
    /// host key remapped onto it from outside its family.
    fn qualifier_family_held_elsewhere(&self, left: u8, right: u8) -> bool {
        raw_device_qualifier_family_held(&self.raw_device_held_rawkeys, left, right)
            || self.host_key_holds.iter().any(|(code, rawkey)| {
                (rawkey == left || rawkey == right) && !host_modifiers_follow(code, rawkey)
            })
    }

    pub(super) fn release_amiga_rawkey_if_held(&mut self, rawkey: u8) {
        if rawkey_is_held(&self.held_rawkeys, rawkey) {
            self.handle_amiga_key_event(rawkey, false);
        }
    }

    /// Let go of every key the host keyboard holds, Amiga keys and
    /// keyboard-joystick controls alike, because the window has lost the
    /// focus and their releases will be delivered to some other window.
    ///
    /// X11 and Windows already do this: winit sends a synthetic release for
    /// each held key on focus loss. macOS sends no key releases, only a
    /// `ModifiersChanged` with nothing held, and `update_host_modifiers`
    /// maps that to Shift and Alt only. Cmd-Tab is where it shows: Cmd is
    /// the Left Amiga key, so its press reaches the keyboard MCU, then the
    /// switch takes the focus before the release arrives. Without this the
    /// machine kept Left Amiga down after switching back, and Intuition
    /// reads Left Amiga + select as a screen drag, so clicks on gadgets
    /// stopped working.
    ///
    /// Only keys the operator's hand holds (`live_held_rawkeys`) are let
    /// go. `held_rawkeys` also carries `--key-after`, `--script` and
    /// control-protocol holds, which are timed in emulated time and end at
    /// their own scheduled release whatever the window focus is doing.
    pub(super) fn release_host_keys_on_focus_loss(&mut self) {
        self.host_key_holds.clear();
        let live = self.live_held_rawkeys;
        for (index, held) in live.into_iter().enumerate() {
            if held {
                self.release_amiga_rawkey_if_held(index as u8);
            }
        }
        if self.keyboard_joy_held.iter().any(|held| held.any_held()) {
            self.keyboard_joy_held = Default::default();
            self.pump_joystick_input();
        }
    }

    /// Whether the machine is being told `rawkey` is down -- by the host
    /// keyboard, by the on-screen one, or by both.
    pub(super) fn amiga_rawkey_held(&self, rawkey: u8) -> bool {
        rawkey_is_held(&self.held_rawkeys, rawkey)
            || rawkey_is_held(&self.panel_held_rawkeys, rawkey)
    }

    /// A transition the operator made on the host keyboard, as against a
    /// scheduled or control-protocol key: handled like any other
    /// host-keyboard transition, then noted for warp's input yield. The key
    /// is marked live only once the machine actually holds it; any later
    /// host-keyboard transition of it, from whatever source, clears the
    /// mark again (see [`Self::handle_amiga_key_event_from`]).
    pub(super) fn handle_live_amiga_key_event(&mut self, rawkey: u8, pressed: bool) {
        self.handle_amiga_key_event(rawkey, pressed);
        self.live_held_rawkeys[rawkey_index(rawkey)] =
            pressed && rawkey_is_held(&self.held_rawkeys, rawkey);
        self.note_live_input();
    }

    /// A host mouse button the operator pressed or let go of on the guest's
    /// mouse, noted for warp's input yield.
    pub(super) fn note_live_mouse_button(&mut self, index: u8, pressed: bool) {
        let bit = 1u8 << index.min(7);
        if pressed {
            self.live_mouse_buttons |= bit;
        } else {
            self.live_mouse_buttons &= !bit;
        }
        self.note_live_input();
    }

    /// The operator just touched something the machine sees: keep warp
    /// yielding to real-time pacing for [`WARP_INPUT_YIELD_GRACE`] from now.
    pub(super) fn note_live_input(&mut self) {
        self.warp_input_yield_until = Some(Instant::now() + WARP_INPUT_YIELD_GRACE);
    }

    /// Drop the live mark of every key and mouse button the machine no
    /// longer holds. A mark outlives its key when the machine is made to let
    /// go by something other than the operator's own release -- a reset
    /// clearing the host keys, a button release that went astray -- and left
    /// in place it would turn a later scripted or control-protocol press of
    /// the same key into a "live" hold and pace that input to real time.
    pub(super) fn prune_live_input_marks(&mut self) {
        for (live, held) in self.live_held_rawkeys.iter_mut().zip(&self.held_rawkeys) {
            *live &= *held;
        }
        let held_buttons = self.mouse_port().map_or(0, |port| {
            let p = &self.emu.bus().input.ports[port];
            u8::from(p.fire) | u8::from(p.button2) << 1 | u8::from(p.button3) << 2
        });
        self.live_mouse_buttons &= held_buttons;
    }

    /// Whether the operator is holding down a host key or mouse button the
    /// machine sees (after [`Self::prune_live_input_marks`]).
    pub(super) fn live_input_held(&self) -> bool {
        self.live_mouse_buttons != 0 || self.live_held_rawkeys.iter().any(|live| *live)
    }

    /// Engage or release warp's yield to real-time pacing for this pass
    /// (see [`crate::emulator::Emulator::set_warp_input_yield`]): on while
    /// the operator holds a host key or mouse button down, and for
    /// [`WARP_INPUT_YIELD_GRACE`] after the last one was touched, so a hold
    /// lasts as long in emulated time as it did in the hand and the two
    /// clicks of a double-click land as close together. Only live input
    /// counts: scheduled and control-protocol input is timed in emulated
    /// time already, and pasted keystrokes keep their warp speed. Turned
    /// off (`[emulation] warp_input_yield = false`, or Warp Settings ->
    /// Yield to Input), warp keeps its full speed through live input too.
    pub(super) fn update_warp_input_yield(&mut self) {
        self.prune_live_input_marks();
        if self.live_input_held() {
            self.note_live_input();
        }
        let warping = !self.emu.paced();
        if !warping {
            self.warp_input_yield_hinted = false;
        }
        let yielding = warping
            && self.warp_yields_to_input
            && self
                .warp_input_yield_until
                .is_some_and(|until| Instant::now() < until);
        if yielding != self.emu.warp_input_yield() {
            log::debug!(
                "warp: {} real-time pacing for live input",
                if yielding {
                    "yielding to"
                } else {
                    "resuming after"
                }
            );
        }
        if yielding {
            self.hint_warp_input_yield();
        }
        self.emu.set_warp_input_yield(yielding);
    }

    /// Say once per stretch of warp why it has dropped to real speed: from
    /// the operator's side warp just stopped working when they clicked.
    /// Tried on every yielding pass, not only as the yield begins: a message
    /// already on screen (the warp toggle's own, typically: its shortcut's
    /// Cmd or Alt is itself a held Amiga key) is left alone, and a yield
    /// kept up by a held key or by clicks inside the grace can outlast it.
    fn hint_warp_input_yield(&mut self) {
        if self.warp_input_yield_hinted || self.osd_showing() {
            return;
        }
        self.warp_input_yield_hinted = true;
        self.show_osd_with_short(WARP_INPUT_YIELD_HINT, WARP_INPUT_YIELD_HINT_SHORT);
    }

    /// A transition from the host keyboard.
    pub(super) fn handle_amiga_key_event(&mut self, rawkey: u8, pressed: bool) {
        if self.netplay.is_some() {
            self.netplay_input.held.set_key(rawkey, pressed);
            return;
        }
        self.handle_amiga_key_event_from(KeySource::Host, rawkey, pressed);
    }

    /// A transition from `source`, reaching the machine only when it moves
    /// the aggregate held state (see [`KeySource`]).
    pub(super) fn handle_amiga_key_event_from(
        &mut self,
        source: KeySource,
        rawkey: u8,
        pressed: bool,
    ) {
        let idx = rawkey_index(rawkey);
        let held = match source {
            KeySource::Host => &self.held_rawkeys,
            KeySource::Panel => &self.panel_held_rawkeys,
        };
        // Per-source: a winit auto-repeat re-presses a key this source
        // already has down, and a source can be told to let go of
        // something it never took.
        if rawkey_transition_is_duplicate(held, rawkey, pressed) {
            return;
        }
        let was_held = self.amiga_rawkey_held(rawkey);
        match source {
            KeySource::Host => {
                self.held_rawkeys[idx] = pressed;
                // Whoever moved the key last owns it: a scheduled press or
                // a forced release is not the operator's hand, so the live
                // mark goes (handle_live_amiga_key_event sets it again
                // after a live transition).
                self.live_held_rawkeys[idx] = false;
            }
            KeySource::Panel => self.panel_held_rawkeys[idx] = pressed,
        }
        // The other source is holding the same key, so the aggregate did
        // not move: the machine already believes what this transition
        // would tell it, and a recorded or replayed copy of it would
        // reproduce the second holder rather than the keystroke.
        if was_held == self.amiga_rawkey_held(rawkey) {
            return;
        }

        // Ctrl+Amiga+Amiga is no longer consumed host-side: the chord
        // travels to the keyboard MCU like every other transition, and
        // the MCU runs the authentic $78 reset-warning / 500 ms KCLK
        // reset protocol.
        if let Some(rec) = self.input_recorder.as_mut() {
            rec.record_key(rawkey, pressed, self.emu.bus().emulated_seconds());
        }

        if pressed {
            self.emu.bus_mut().enqueue_key(rawkey);
        } else {
            self.emu.bus_mut().enqueue_key_event(rawkey, false);
        }
        // Reverse-debug: note the transition so replay can reproduce it.
        self.emu
            .tt_note_input(crate::inputsched::ReplayAction::Key { rawkey, pressed });
    }

    /// Type `text` on the emulated keyboard, the first key `delay_ms`
    /// from now, through the same scheduled-key queue `--type-after` and
    /// `--press-after` use (so it is recorded, journaled, and paced on
    /// emulated time like any scripted key). Returns how many keys were
    /// queued and the characters the guest keymap could not type.
    pub(super) fn type_text(&mut self, text: &str, delay_ms: u32) -> (usize, Vec<char>) {
        let (keys, untypable) = match self.guest_keymap() {
            Some(map) => crate::typing::keystrokes_with(text, |ch| map.stroke(ch)),
            None => crate::typing::keystrokes_for_text(text),
        };
        let base = self.emu.bus().emulated_seconds() + f64::from(delay_ms) / 1000.0;
        for key in &keys {
            let press_at = base + f64::from(key.offset_ms) / 1000.0;
            self.auto_keys.push(super::ScheduledKey {
                press_at_emulated_secs: press_at,
                release_at_emulated_secs: press_at + f64::from(key.hold_ms) / 1000.0,
                rawkey: key.rawkey,
                pressed: false,
            });
        }
        (keys.len(), untypable)
    }

    /// Paste as Keystrokes (menu / host shortcut modifier + Shift+V): type
    /// the host clipboard's text into the machine. The typing starts a
    /// moment after the shortcut so the chord's own Shift is up again
    /// before the first typed Shift goes down; a held host key and a
    /// scheduled press of the same key would otherwise merge.
    pub(super) fn paste_as_keystrokes(&mut self) {
        const START_DELAY_MS: u32 = 300;
        let text = match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            Ok(text) => text,
            Err(e) => {
                warn!("paste as keystrokes: clipboard unavailable: {e}");
                self.show_osd("Clipboard unavailable");
                return;
            }
        };
        if text.is_empty() {
            self.show_osd("Clipboard is empty");
            return;
        }
        let (count, untypable) = self.type_text(&text, START_DELAY_MS);
        if count == 0 {
            self.show_osd("Nothing in the clipboard can be typed");
            return;
        }
        let mut message = format!("Typing {count} keys");
        if !untypable.is_empty() {
            let skipped: String = untypable.into_iter().collect();
            info!("paste as keystrokes: no Amiga key for {skipped:?}; skipped");
            message.push_str(" (some characters skipped)");
        }
        info!("paste as keystrokes: {count} keys queued");
        self.show_osd(message);
        self.request_redraw();
    }

    /// Start or stop the input recording (shortcut / menu item). On
    /// stop, the recorded session is written as a scripted-input file
    /// that `--script FILE` replays.
    pub(super) fn toggle_input_recording(&mut self) {
        match self.input_recorder.take() {
            Some(rec) => {
                let events = rec.events_recorded();
                let script = rec.finish();
                let path = crate::inputrec::auto_filename();
                match crate::paths::ensure_parent(&path)
                    .and_then(|()| std::fs::write(&path, script))
                {
                    Ok(()) => {
                        info!(
                            "input recording saved: {} ({events} events)",
                            path.display()
                        );
                        self.show_osd(format!(
                            "Saved {} ({events} events)",
                            display_file_name(&path)
                        ));
                    }
                    Err(e) => {
                        warn!("input recording save failed ({}): {e:#}", path.display());
                        self.show_osd("Input recording save failed (see log)");
                    }
                }
            }
            None => {
                let now = self.emu.bus().emulated_seconds();
                self.input_recorder = Some(crate::inputrec::InputRecorder::new(now));
                info!("input recording started at {now:.3}s emulated time");
                self.show_osd(format!(
                    "Recording input ({HOST_SHORTCUT_MODIFIER_LABEL}+Shift+R to stop)"
                ));
            }
        }
        self.request_redraw();
    }
}

/// Whether `mode` takes the grab by itself at the moments
/// `apply_auto_mouse_capture` is asked (focus gain, entering fullscreen,
/// a menu or panel closing, a machine starting), or waits for a click on
/// the display or the shortcut.
///
/// Click mode waits for the click because the window has other things to
/// click: the status bar and the strips under the display. A fullscreen
/// window that shows only the display (`fullscreen_bare`) has none, so
/// the first click would only take the grab and do nothing else; there
/// click mode grabs as auto mode does, and a session started fullscreen
/// with the status bar hidden does not need a click before the Amiga
/// pointer is the only one on screen.
pub(super) fn grabs_without_a_click(
    mode: crate::config::MouseCapture,
    fullscreen_bare: bool,
) -> bool {
    match mode {
        crate::config::MouseCapture::Auto => true,
        crate::config::MouseCapture::Click => fullscreen_bare,
        crate::config::MouseCapture::Manual => false,
    }
}
