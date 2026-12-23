// SPDX-License-Identifier: GPL-3.0-or-later

//! Session transport: warp, save states, recordings, screenshots, OSD, power/pause/reset, live audio.

use super::*;

/// Who asked for a warp change: the keyboard/menu, a control-protocol
/// client, or the guest through the uaelib trap (`crate::uaelib`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WarpSource {
    Manual,
    Control,
    Gdb,
    Guest,
}

impl WarpSource {
    /// The wire name (`warp.get` / `event.warp` `source`).
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Control => "control",
            Self::Gdb => "gdb",
            Self::Guest => "guest",
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Control => "control client",
            Self::Gdb => "gdb client",
            Self::Guest => "guest request",
        }
    }
}

/// What a completed run-ahead burst could show from its future field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunAheadFuture {
    /// A field the display had not shown was rendered from the future Bus.
    Presented,
    /// Nothing newer to show: the display already holds the field the burst
    /// ended on (the guest held a field open), or no field has completed
    /// since a reset.
    Unchanged,
    /// A new completed field was there but rendering produced nothing.
    Unrenderable,
}

/// The programmatic warp holds in force, one slot per source that can
/// hold one (`Manual` never does). Each holder releases only its own; the
/// machine re-paces when the last one goes, and the manual toggle or power
/// off clears them all. A control client and a GDB client sharing the
/// window therefore cannot take each other's warp away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct WarpHolds(u8);

impl WarpHolds {
    /// Report order: the wire `source` is the first holder in it.
    const ORDER: [WarpSource; 3] = [WarpSource::Control, WarpSource::Gdb, WarpSource::Guest];

    fn bit(source: WarpSource) -> u8 {
        match source {
            WarpSource::Manual => 0,
            WarpSource::Control => 1,
            WarpSource::Gdb => 2,
            WarpSource::Guest => 4,
        }
    }

    pub(super) fn insert(&mut self, source: WarpSource) {
        self.0 |= Self::bit(source);
    }

    pub(super) fn remove(&mut self, source: WarpSource) {
        self.0 &= !Self::bit(source);
    }

    pub(super) fn clear(&mut self) {
        self.0 = 0;
    }

    pub(super) fn contains(self, source: WarpSource) -> bool {
        let bit = Self::bit(source);
        bit != 0 && self.0 & bit != 0
    }

    pub(super) fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(super) fn iter(self) -> impl Iterator<Item = WarpSource> {
        Self::ORDER.into_iter().filter(move |s| self.contains(*s))
    }

    /// The wire `source`: the first holder in report order.
    #[cfg(feature = "control")]
    pub(super) fn first(self) -> Option<WarpSource> {
        self.iter().next()
    }

    /// The wire names of every holder, in report order.
    #[cfg(feature = "control")]
    pub(super) fn labels(self) -> Vec<&'static str> {
        self.iter().map(WarpSource::label).collect()
    }

    /// "control client and gdb client", for logs, notes and the OSD.
    pub(super) fn describe(self) -> String {
        let parts: Vec<&str> = self.iter().map(WarpSource::describe).collect();
        match parts.len() {
            0 => "nobody".to_string(),
            1 => parts[0].to_string(),
            n => format!("{} and {}", parts[..n - 1].join(", "), parts[n - 1]),
        }
    }
}

/// Who needs the reverse-debug snapshot ring or the PC history. Both cost
/// host time on every emulated frame while they record (a snapshot
/// serializes the whole machine, and the PC history keeps the JIT off), so
/// each is armed while anyone holds it and released when its last holder
/// leaves (`App::hold_time_travel`, `App::hold_pc_history`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaptureSource {
    /// A ring armed from the `COPPERLINE_DBG_RR*` environment before the
    /// window opened, held for the machine Copperline started with.
    Environment,
    /// The user's rewind recording (Emulation Settings -> Rewind).
    Rewind,
    /// The debugger window or the console, while either is open.
    Inspector,
    /// An attached `--gdb-gui` session.
    Gdb,
    /// A `--control-gui` client that has asked for reverse history.
    Control,
}

/// The holders of one capture (the ring, or the PC history), one slot per
/// source, like [`WarpHolds`]: each holder joins and leaves on its own,
/// and the capture is released when the set empties.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CaptureHolds(u8);

impl CaptureHolds {
    /// Precedence for the settings a re-armed ring takes (`first`).
    const ORDER: [CaptureSource; 5] = [
        CaptureSource::Rewind,
        CaptureSource::Inspector,
        CaptureSource::Gdb,
        CaptureSource::Control,
        CaptureSource::Environment,
    ];

    fn bit(source: CaptureSource) -> u8 {
        match source {
            CaptureSource::Environment => 1,
            CaptureSource::Rewind => 2,
            CaptureSource::Inspector => 4,
            CaptureSource::Gdb => 8,
            CaptureSource::Control => 16,
        }
    }

    pub(super) fn insert(&mut self, source: CaptureSource) {
        self.0 |= Self::bit(source);
    }

    pub(super) fn remove(&mut self, source: CaptureSource) {
        self.0 &= !Self::bit(source);
    }

    pub(super) fn contains(self, source: CaptureSource) -> bool {
        self.0 & Self::bit(source) != 0
    }

    pub(super) fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn iter(self) -> impl Iterator<Item = CaptureSource> {
        Self::ORDER.into_iter().filter(move |s| self.contains(*s))
    }

    /// The holder whose settings a re-armed ring takes.
    fn first(self) -> Option<CaptureSource> {
        self.iter().next()
    }
}

/// What `App::set_warp` did: whether pacing actually changed, and why not
/// when a request could not be honoured (or a release left the machine
/// warping for another holder).
pub(super) struct WarpOutcome {
    pub changed: bool,
    /// Read by the remote drivers' replies; the guest path only needs
    /// `changed`.
    #[cfg_attr(not(any(feature = "control", feature = "gdb")), allow(dead_code))]
    pub note: Option<String>,
}

pub(super) const WARP_NOTE_BRIDGED: &str =
    "a bridged physical floppy drive keeps the machine paced";
pub(super) const WARP_NOTE_CAPTURE: &str = "capture run is unpaced end to end; warp is fixed";

impl App {
    /// The budget (MiB) and capture interval (frames) `source` arms the
    /// snapshot ring with when nothing else is recording.
    fn capture_ring_settings(&self, source: CaptureSource) -> (usize, u64) {
        let fallback = (
            crate::debugger::RR_DEFAULT_BUDGET_MB,
            crate::debugger::RR_DEFAULT_INTERVAL_FRAMES,
        );
        match source {
            CaptureSource::Rewind => (self.rewind_budget_mb, self.rewind_interval_frames),
            // A conservative interval keeps the per-snapshot serialize off
            // the critical path of the debugger's own Run and Step Frame.
            CaptureSource::Inspector => (
                crate::debugger::RR_DEFAULT_BUDGET_MB,
                DEBUGGER_REVERSE_INTERVAL_FRAMES,
            ),
            #[cfg(feature = "gdb")]
            CaptureSource::Gdb => self.gdb_ring_settings().unwrap_or(fallback),
            #[cfg(feature = "control")]
            CaptureSource::Control => self.control_ring_settings().unwrap_or(fallback),
            _ => fallback,
        }
    }

    /// `source` joins the snapshot ring's holders. The first holder arms
    /// the ring at its own settings, and a ring already recording keeps
    /// its settings and history -- except that the rewind recording
    /// restarts it at the rewind budget and interval, the interval its
    /// hotkey steps back by. With `anchor`, an empty ring takes its first
    /// snapshot now, so reverse history reaches back to this moment;
    /// callers are between frames or at a stop.
    pub(super) fn hold_time_travel(&mut self, source: CaptureSource, anchor: bool) {
        self.ring_holds.insert(source);
        if source == CaptureSource::Rewind || !self.emu.time_travel_enabled() {
            let (budget_mb, interval_frames) = self.capture_ring_settings(source);
            self.emu.enable_time_travel(budget_mb, interval_frames);
        }
        if anchor {
            if let Err(e) = self.emu.debug_ensure_time_travel_anchor() {
                warn!("reverse ring: could not take the first snapshot: {e:#}");
            }
        }
    }

    /// `source` no longer needs the snapshot ring; the last holder to
    /// leave releases it and its snapshots.
    pub(super) fn release_time_travel(&mut self, source: CaptureSource) {
        if !self.ring_holds.contains(source) {
            return;
        }
        self.ring_holds.remove(source);
        if self.ring_holds.is_empty() {
            self.emu.disable_time_travel();
        }
    }

    /// `source` joins the PC history's holders, the first arming it.
    pub(super) fn hold_pc_history(&mut self, source: CaptureSource) {
        self.pc_history_holds.insert(source);
        if !self.emu.machine.ui_pc_history_enabled() {
            self.emu.machine.ui_set_pc_history_enabled(true);
        }
    }

    /// `source` no longer needs the PC history; the last holder to leave
    /// stops it.
    pub(super) fn release_pc_history(&mut self, source: CaptureSource) {
        if !self.pc_history_holds.contains(source) {
            return;
        }
        self.pc_history_holds.remove(source);
        if self.pc_history_holds.is_empty() {
            self.emu.machine.ui_set_pc_history_enabled(false);
        }
    }

    /// The debugger window and the console hold the ring for their reverse
    /// controls and the PC history for Recent PCs while either is open:
    /// bring their holds in line after one opens or closes. Opening takes
    /// no first snapshot; captures accrue once the machine advances.
    pub(super) fn sync_inspector_capture_holds(&mut self) {
        if self.debugger_panel.is_some() || self.console_panel.is_some() {
            self.hold_time_travel(CaptureSource::Inspector, false);
            self.hold_pc_history(CaptureSource::Inspector);
        } else {
            self.release_time_travel(CaptureSource::Inspector);
            self.release_pc_history(CaptureSource::Inspector);
        }
    }

    /// The machine was replaced by a fresh one, which records neither the
    /// ring nor the PC history: arm them again for the holders still in
    /// place, the ring at the rewind settings when rewind is among them
    /// and otherwise at the first holder's.
    pub(super) fn rearm_capture_holds(&mut self) {
        // The environment armed the ring of the machine Copperline started
        // with, not of the machines built after it.
        self.ring_holds.remove(CaptureSource::Environment);
        let lead = if self.ring_holds.contains(CaptureSource::Rewind) {
            Some(CaptureSource::Rewind)
        } else {
            self.ring_holds.first()
        };
        match lead {
            Some(source) => {
                let (budget_mb, interval_frames) = self.capture_ring_settings(source);
                self.emu.enable_time_travel(budget_mb, interval_frames);
                // Every holder but the inspectors reaches back to the
                // moment it armed; keep that on the new machine.
                if self
                    .ring_holds
                    .iter()
                    .any(|holder| holder != CaptureSource::Inspector)
                {
                    if let Err(e) = self.emu.debug_ensure_time_travel_anchor() {
                        warn!("reverse ring: could not take the first snapshot: {e:#}");
                    }
                }
            }
            None => self.emu.disable_time_travel(),
        }
        self.emu
            .machine
            .ui_set_pc_history_enabled(!self.pc_history_holds.is_empty());
    }

    /// Toggle borderless fullscreen on the main window. Borderless (not
    /// exclusive) keeps the compositor path and the existing Resized-driven
    /// surface rebuild; the presentation already letterboxes any window
    /// shape, so no display-mode change is wanted.
    pub(super) fn toggle_fullscreen(&mut self) {
        if self.render.is_none() {
            return;
        }
        if self.window_fullscreen() {
            self.set_window_fullscreen(None);
            info!("fullscreen off");
            self.show_osd("Fullscreen off");
        } else {
            self.set_window_fullscreen(Some(Fullscreen::Borderless(self.selected_host_monitor())));
            info!("fullscreen on");
            self.show_osd(format!(
                "Fullscreen on ({HOST_SHORTCUT_MODIFIER_LABEL}+F restores)"
            ));
            // Fullscreen leaves no desktop to reach for, so auto mode takes
            // the grab here as well as on focus (and click mode does when
            // the status bar is hidden): entering fullscreen does not
            // itself change the focus, so no Focused event follows.
            self.apply_auto_mouse_capture();
        }
    }

    /// Ask the main window to enter (`Some`) or leave (`None`) fullscreen,
    /// and hold the request until the window reports it.
    pub(super) fn set_window_fullscreen(&mut self, fullscreen: Option<Fullscreen>) {
        let Some(r) = &self.render else {
            return;
        };
        // The report from before the request: on a host that answers at
        // once, the change to the new state is what confirms it.
        let reported = r.window.fullscreen().is_some();
        let on = fullscreen.is_some();
        r.window.set_fullscreen(fullscreen);
        self.fullscreen_request = Some(FullscreenRequest::new(on, reported, Instant::now()));
    }

    /// Whether the main window reports itself fullscreen right now. Use it
    /// for what depends on the window really being fullscreen (taking the
    /// pointer); [`Self::window_fullscreen`] is the user's choice.
    pub(super) fn reported_fullscreen(&self) -> bool {
        self.render
            .as_ref()
            .is_some_and(|r| r.window.fullscreen().is_some())
    }

    /// Whether the main window is fullscreen as the user chose it: what was
    /// last asked of it while it has not caught up, otherwise what it
    /// reports (see [`effective_fullscreen`]). False with no window.
    pub(super) fn window_fullscreen(&self) -> bool {
        self.render.is_some()
            && effective_fullscreen(
                self.reported_fullscreen(),
                self.fullscreen_request,
                Instant::now(),
            )
    }

    /// Drop a fullscreen request once the window has moved to it, or once
    /// it has waited too long for that, so a later change the window
    /// manager makes on its own (a compositor shortcut, the macOS title-bar
    /// button) reads through again. A confirmed entry is when click mode
    /// may take the pointer in a fullscreen window showing only the
    /// display: toggling only asked for fullscreen, and a compositor may
    /// refuse it.
    pub(super) fn settle_fullscreen_request(&mut self) {
        let Some(mut request) = self.fullscreen_request else {
            return;
        };
        match request.observe(self.reported_fullscreen(), Instant::now()) {
            FullscreenReport::Pending => self.fullscreen_request = Some(request),
            FullscreenReport::Expired => self.fullscreen_request = None,
            FullscreenReport::Confirmed => {
                self.fullscreen_request = None;
                if request.fullscreen {
                    self.apply_auto_mouse_capture();
                }
            }
        }
    }

    /// Start the `--run` warp-launch phase: run unpaced with live audio
    /// muted until the guest OS loads the target program
    /// (src/runprog.rs). A machine that refuses to unpace (a bridged
    /// physical drive) still watches for the program, at normal speed
    /// with audio live. One-shot per session.
    pub(super) fn engage_warp_launch(&mut self) {
        let engage = match &self.warp_launch {
            Some(launch) => self.powered_on && !launch.started(),
            None => false,
        };
        if !engage {
            return;
        }
        self.emu.set_paced(false);
        let unpaced = !self.emu.paced();
        let now = self.emu.bus().emulated_seconds();
        let tracker = &mut self.warp_launch_tracker;
        crate::amigaos::with_bus_memory(self.emu.bus(), |os| tracker.arm(os));
        let launch = self.warp_launch.as_mut().expect("checked above");
        launch.engage(now, unpaced);
        if unpaced {
            info!(
                "warp launch: warping until the guest loads {}",
                launch.target()
            );
        } else {
            info!(
                "warp launch: physical floppy drive attached; booting {} at normal speed",
                launch.target()
            );
        }
        self.sync_live_audio_suspension();
        #[cfg(feature = "control")]
        if unpaced {
            self.control_notify_warp("launch");
        }
    }

    /// One warp-launch poll, once per retired emulated frame (inside the
    /// warp burst: at full warp a thousand frames retire per presented
    /// frame, and the gate must not be a thousand frames late). Returns
    /// true when the launch phase just ended, so the burst breaks and
    /// pacing takes effect at this frame.
    pub(super) fn poll_warp_launch(&mut self) -> bool {
        let Some(launch) = &mut self.warp_launch else {
            return false;
        };
        if !launch.started() {
            return false;
        }
        let tracker = &mut self.warp_launch_tracker;
        let loaded = crate::amigaos::with_bus_memory(self.emu.bus(), |os| {
            tracker.observe(os).map(|module| module.name.clone())
        });
        let now = self.emu.bus().emulated_seconds();
        let target = launch.target().to_string();
        match launch.note(now, loaded.as_deref()) {
            crate::runprog::WarpLaunchOutcome::Waiting => false,
            crate::runprog::WarpLaunchOutcome::Loaded => {
                info!("warp launch: {target} loaded; automatic warp phase ends");
                self.finish_warp_launch();
                self.show_osd(format!("Warp launch: {target} running"));
                true
            }
            crate::runprog::WarpLaunchOutcome::Finished => {
                info!("warp launch: {target} already ran to completion; automatic warp phase ends");
                self.finish_warp_launch();
                self.show_osd(format!("Warp launch: {target} finished"));
                true
            }
            crate::runprog::WarpLaunchOutcome::TimedOut => {
                warn!(
                    "warp launch: {target} was not loaded within {:.0} emulated seconds; \
                     ending the automatic warp phase anyway",
                    crate::runprog::WARP_LAUNCH_TIMEOUT_SECS
                );
                self.finish_warp_launch();
                self.show_osd(format!("Warp launch: {target} not seen, warp off"));
                true
            }
        }
    }

    /// End the launch phase: back to real-time pacing (set_paced
    /// re-anchors the pacing clock) and live audio, unless a control
    /// client or the guest holds warp on.
    pub(super) fn finish_warp_launch(&mut self) {
        self.warp_launch = None;
        self.end_gate_warp("warp launch", "launch");
    }

    /// A boot gate's warp phase is over: re-pace unless a programmatic
    /// hold keeps the machine warping, and tell an attached control client.
    fn end_gate_warp(&mut self, what: &str, source: &'static str) {
        let was_paced = self.emu.paced();
        if self.warp_holds.is_empty() {
            self.emu.set_paced(true);
        } else {
            info!(
                "{what}: done; warp stays on for the {}",
                self.warp_holds.describe()
            );
        }
        self.sync_live_audio_suspension();
        #[cfg(feature = "control")]
        if self.emu.paced() != was_paced {
            self.control_notify_warp(source);
        }
        #[cfg(not(feature = "control"))]
        let _ = (was_paced, source);
    }

    /// Start the general warp-boot phase (`--warp-boot`/`--warp-until`,
    /// src/warpboot.rs): run unpaced with live audio muted until the
    /// storage-idle or timestamp condition holds. Same contract as the
    /// `--run` warp launch: a machine that refuses to unpace (a bridged
    /// physical drive) still runs the gate at normal speed with audio
    /// live, and the phase is one-shot per session.
    pub(super) fn engage_warp_boot(&mut self) {
        let engage = match &self.warp_boot {
            Some(gate) => self.powered_on && !gate.started(),
            None => false,
        };
        if !engage {
            return;
        }
        self.emu.set_paced(false);
        let unpaced = !self.emu.paced();
        let now = self.emu.bus().emulated_seconds();
        let gate = self.warp_boot.as_mut().expect("checked above");
        gate.engage(now, unpaced);
        if unpaced {
            info!("warp boot: warping {}", gate.describe());
        } else {
            info!(
                "warp boot: physical floppy drive attached; booting at normal speed ({})",
                gate.describe()
            );
        }
        self.sync_live_audio_suspension();
        #[cfg(feature = "control")]
        if unpaced {
            self.control_notify_warp("boot");
        }
    }

    /// One warp-boot poll, once per retired emulated frame (inside the
    /// warp burst the gate must not lag the condition by a thousand
    /// frames). Returns true when the boot phase just ended, so the
    /// burst breaks and pacing takes effect at this frame.
    pub(super) fn poll_warp_boot(&mut self) -> bool {
        let Some(gate) = &mut self.warp_boot else {
            return false;
        };
        if !gate.started() {
            return false;
        }
        // Storage activity: a selected, spinning floppy drive and the
        // (non-draining, timestamp-latched) HDD LED. Not the floppy LEDs,
        // which burn for as long as a motor stays latched on behind a
        // deselected drive: a loader that leaves its motor running must
        // not hold the warp until the timeout. CD-DA playback is
        // deliberately not activity either -- CD data traffic rides the
        // HDD LED, and a menu's background audio must not hold the warp
        // forever.
        let bus = self.emu.bus();
        let storage_active =
            bus.floppy.selected_drive_spinning() || bus.front_panel_status().hdd_led == Some(true);
        let now = self.emu.bus().emulated_seconds();
        match gate.note(now, storage_active) {
            crate::warpboot::WarpBootOutcome::Waiting => false,
            crate::warpboot::WarpBootOutcome::Done => {
                info!("warp boot: done at {now:.1}s emulated; automatic warp phase ends");
                self.finish_warp_boot();
                self.show_osd("Warp boot: done");
                true
            }
            crate::warpboot::WarpBootOutcome::TimedOut => {
                warn!(
                    "warp boot: storage never settled within {:.0} emulated seconds; \
                     ending the automatic warp phase anyway",
                    crate::warpboot::WARP_BOOT_TIMEOUT_SECS
                );
                self.finish_warp_boot();
                self.show_osd("Warp boot: storage never settled, warp off");
                true
            }
        }
    }

    /// End the warp-boot phase: back to real-time pacing (set_paced
    /// re-anchors the pacing clock) and live audio, unless a control
    /// client or the guest holds warp on.
    pub(super) fn finish_warp_boot(&mut self) {
        self.warp_boot = None;
        self.end_gate_warp("warp boot", "boot");
    }

    /// Whether this is a capture run (`--screenshot-after` / `--dump-frames`):
    /// unpaced end to end, one frame per loop, never re-paced.
    pub(super) fn headless_capture_active(&self) -> bool {
        !self.auto_shot.is_empty() || self.frame_dump.is_some() || !self.gif_captures.is_empty()
    }

    /// Drop a pending or engaged warp launch / warp boot. Returns whether
    /// there was one.
    fn cancel_warp_gates(&mut self, by: &str) -> bool {
        let mut cancelled = false;
        if self.warp_launch.take().is_some() {
            info!("warp launch: cancelled by {by}");
            cancelled = true;
        }
        if self.warp_boot.take().is_some() {
            info!("warp boot: cancelled by {by}");
            cancelled = true;
        }
        cancelled
    }

    /// The one place warp is switched for any reason other than a boot
    /// gate's own engage/finish: the keyboard and menu, a control-protocol
    /// `warp.set`, and the guest's `warpmode()` all land here.
    ///
    /// Warp off is a complete action whoever asks: it drops a pending
    /// launch/boot gate, releases any programmatic hold, and re-paces.
    /// Warp on from a control client or the guest records a hold, which
    /// mutes live audio like the boot gates do (fast-forward Paula output
    /// is noise) and keeps a gate's finish from re-pacing underneath it;
    /// the manual toggle records no hold and keeps its audible behaviour.
    /// A capture run is never re-paced, and a bridged physical drive keeps
    /// the machine paced (`Emulator::set_paced`), which the outcome's note
    /// reports.
    pub(super) fn set_warp(&mut self, on: bool, source: WarpSource) -> WarpOutcome {
        if self.headless_capture_active() {
            info!(
                "warp: {} request ignored: a capture run is unpaced end to end",
                source.label()
            );
            return WarpOutcome {
                changed: false,
                note: Some(WARP_NOTE_CAPTURE.to_string()),
            };
        }
        let was_paced = self.emu.paced();
        let holds_before = self.warp_holds;
        let mut cancelled = false;
        // The holds still in force after a release that could not re-pace
        // the machine because another holder remains.
        let mut remaining: Option<WarpHolds> = None;
        if on {
            self.emu.set_paced(false);
            let unpaced = !self.emu.paced();
            match source {
                WarpSource::Manual => self.warp_holds.clear(),
                programmatic if unpaced => self.warp_holds.insert(programmatic),
                // A refused request (bridged drive) leaves other holds alone.
                _ => {}
            }
        } else {
            cancelled = self.cancel_warp_gates(source.describe());
            match source {
                WarpSource::Manual => self.warp_holds.clear(),
                programmatic => self.warp_holds.remove(programmatic),
            }
            if self.warp_holds.is_empty() {
                self.emu.set_paced(true);
            } else {
                remaining = Some(self.warp_holds);
            }
        }
        self.sync_live_audio_suspension();
        let paced = self.emu.paced();
        let changed = paced != was_paced;
        let note = if on && paced {
            Some(WARP_NOTE_BRIDGED.to_string())
        } else {
            remaining.map(|holds| format!("warp stays on: held by {}", holds.describe()))
        };
        if on && paced {
            info!(
                "warp: {} request refused: {WARP_NOTE_BRIDGED}",
                source.label()
            );
            self.show_osd("Warp unavailable: physical floppy drive attached");
        } else {
            match (source, on) {
                (WarpSource::Manual, true) => {
                    let limit = self.warp_speed.label();
                    info!("warp speed on (emulation unpaced, limit {limit})");
                    self.show_osd(format!("Warp speed on ({limit})"));
                }
                (WarpSource::Manual, false) => {
                    info!("warp speed off (real-time pacing)");
                    self.show_osd(if cancelled {
                        "Warp off"
                    } else {
                        "Warp speed off"
                    });
                }
                (_, true) if changed => {
                    info!("warp on ({})", source.describe());
                    self.show_osd(format!("Warp on ({})", source.describe()));
                }
                (_, false) if remaining.is_some() => {
                    let holders = remaining.map(|h| h.describe()).unwrap_or_default();
                    info!(
                        "warp off ({}) requested; warp stays on for the {holders}",
                        source.describe()
                    );
                    self.show_osd(format!("Warp stays on ({holders})"));
                }
                (_, false) if changed || cancelled => {
                    info!("warp off ({})", source.describe());
                    self.show_osd(format!("Warp off ({})", source.describe()));
                }
                _ => {}
            }
        }
        // A control client hears of any change it did not make itself:
        // pacing flipping, or the holder set changing under an unchanged
        // pacing (a second holder joining, one of two releasing), so its
        // view of `holders` never goes stale.
        #[cfg(feature = "control")]
        if (changed || self.warp_holds != holds_before) && source != WarpSource::Control {
            self.control_notify_warp(source.label());
        }
        #[cfg(not(feature = "control"))]
        let _ = holds_before;
        self.request_redraw();
        WarpOutcome { changed, note }
    }

    /// Toggle warp speed: emulation runs unpaced (as fast as the host
    /// allows) until switched back, when pacing re-anchors to "now".
    pub(super) fn toggle_warp(&mut self) {
        // A manual warp toggle during a warp launch or warp boot takes
        // the session back: one press means normal-speed, audible
        // emulation -- a complete action, not a second toggle on top. On
        // a machine that refused to unpace (a bridged physical drive)
        // the gate is pending while the emulator is still paced, and
        // falling through would read that press as "warp on". A warp a
        // control client or the guest holds ends the same way.
        let gate_pending = self.warp_launch.is_some() || self.warp_boot.is_some();
        let on = self.emu.paced() && !gate_pending;
        self.set_warp(on, WarpSource::Manual);
    }

    /// Press the freezer cartridge's button (the Freeze menu row, its
    /// shortcut, `--freeze-after`, and the control protocol all land
    /// here): the level-7 interrupt is raised for the next instruction
    /// boundary, and the press is recorded like any other input so a
    /// recorded session replays it at the same emulated instant.
    pub(super) fn freeze_cartridge(&mut self) {
        let Some(cartridge) = self.emu.cartridge() else {
            self.show_osd("No freezer cartridge fitted");
            return;
        };
        let label = cartridge.model().display_name();
        match self.emu.cartridge_freeze() {
            Ok(_) => {
                let secs = self.emu.bus().emulated_seconds();
                if let Some(rec) = self.input_recorder.as_mut() {
                    rec.record_freeze(secs);
                }
                self.show_osd(format!("Freeze ({label})"));
            }
            Err(e) => {
                log::warn!("cartridge freeze failed: {e}");
                self.show_osd(format!("Freeze failed: {e}"));
            }
        }
    }

    /// Drain the core's bounded pending queue into the window's session
    /// scrollback, whether or not the console pane has been opened yet.
    pub(super) fn service_console_lines(&mut self) {
        let lines = self.emu.take_uaelib_console_lines();
        #[cfg(feature = "gdb")]
        self.gdb_log_lines(&lines);
        let has_visible_output = self.console_panel.is_some() && !lines.is_empty();
        for line in lines {
            let line = format!("DBG: {line}");
            if self.console_backlog.len() >= ui::CONSOLE_SCROLLBACK_LINES {
                self.console_backlog.pop_front();
            }
            if let Some(panel) = self.console_panel.as_mut() {
                panel.push_output(line.clone());
            }
            self.console_backlog.push_back(line);
        }
        if has_visible_output {
            // A step or breakpoint can leave the machine paused, with
            // no paced inspector redraw to replace the cached egui frame.
            self.request_redraw();
        }
    }

    /// The guest's `warpmode()` through the uaelib trap, once per retired
    /// frame. Returns true when pacing changed, so the burst can break and
    /// the new pacing takes effect at this frame.
    pub(super) fn service_uaelib(&mut self) -> bool {
        self.service_console_lines();
        match self.emu.take_uaelib_warp_request() {
            Some(on) => self.set_warp(on, WarpSource::Guest).changed,
            None => false,
        }
    }

    /// Host <-> guest clipboard sharing (`crate::clipboard`). Every few
    /// hundred milliseconds: put the text the guest copied on the host
    /// clipboard and, while the window is focused, stage a changed host
    /// clipboard for the guest. Polled rather than evented -- no platform
    /// reports clipboard changes portably -- and slowly, because reading
    /// the host clipboard can be an IPC round trip that has no business
    /// on the frame budget. The board's hash of the last text seen keeps
    /// the two directions from echoing each other.
    pub(super) fn service_clipboard(&mut self) {
        const POLL: std::time::Duration = std::time::Duration::from_millis(300);
        let now = Instant::now();
        if self.clipboard_next_poll.is_some_and(|at| now < at) {
            return;
        }
        self.clipboard_next_poll = Some(now + POLL);
        let Some(board) = self.emu.bus_mut().filesys_board_mut() else {
            return;
        };
        if !board.clipboard_sharing() {
            return;
        }
        // Guest -> host. The board remembers it so the poll below does
        // not stage the guest's own text straight back.
        if let Some(text) = board.take_guest_clipboard() {
            board.clipboard_host_text_changed(&text);
            let text = if cfg!(windows) {
                text.replace('\n', "\r\n")
            } else {
                text
            };
            match self.host_clipboard() {
                Some(clip) => {
                    if let Err(e) = clip.set_text(text) {
                        warn!("clipboard: host clipboard write failed: {e}");
                    }
                }
                None => log::debug!("clipboard: guest clip dropped, no host clipboard"),
            }
            return;
        }
        // Host -> guest, only while the window has the focus: that is when
        // the user is about to paste here, and an unfocused emulator has
        // no call to read what another application is copying.
        if !self.main_window_focused {
            return;
        }
        let Some(clip) = self.host_clipboard() else {
            return;
        };
        // An empty or non-text clipboard is not an error worth logging
        // every poll; a real failure is.
        let text = match clip.get_text() {
            Ok(text) => text,
            Err(arboard::Error::ContentNotAvailable) => return,
            Err(e) => {
                log::debug!("clipboard: host clipboard read failed: {e}");
                return;
            }
        };
        let board = self
            .emu
            .bus_mut()
            .filesys_board_mut()
            .expect("checked above");
        if board.clipboard_host_text_changed(&text) {
            board.stage_host_clipboard(&text);
        }
    }

    /// The host clipboard, opened on first use and kept open: on X11 and
    /// Wayland the owning instance serves the selection, so the handle
    /// must outlive the copy.
    ///
    /// A failure is remembered rather than retried. Nothing about the
    /// session changes to make a second attempt succeed, and the poll runs
    /// three times a second: retrying would walk the clipboard protocols
    /// (and log a warning from inside `arboard`) that often, for the whole
    /// run. Said once, it tells the user why sharing is doing nothing.
    pub(super) fn host_clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.host_clipboard.is_none() && !self.host_clipboard_unavailable {
            match arboard::Clipboard::new() {
                Ok(clip) => self.host_clipboard = Some(clip),
                Err(e) => {
                    self.host_clipboard_unavailable = true;
                    warn!("clipboard: no host clipboard ({e}); sharing is off this session");
                }
            }
        }
        self.host_clipboard.as_mut()
    }

    /// The Input Settings > Share Clipboard toggle.
    pub(super) fn toggle_clipboard_sharing(&mut self) {
        let Some(board) = self
            .emu
            .bus_mut()
            .filesys_board_mut()
            .filter(|b| b.clipboard_fitted())
        else {
            // Off unless asked for: the bridge is part of the services
            // board's boot, and that board changes the guest's memory map,
            // so it is a start-time choice and not one to add mid-session.
            self.show_osd("Clipboard sharing not fitted: start with --clipboard");
            return;
        };
        let on = !board.clipboard_sharing();
        board.set_clipboard_sharing(on);
        info!("clipboard: sharing {}", if on { "on" } else { "off" });
        self.show_osd(if on {
            "Clipboard sharing on"
        } else {
            "Clipboard sharing off"
        });
    }

    /// The run-ahead level in effect for this burst, or zero while the
    /// machine is transiently stopped or has a host-side incompatibility.
    pub(super) fn runahead_effective_frames(&self) -> u8 {
        if self.run_ahead_frames == 0
            || !self.powered_on
            || self.cpu_halted
            || self.paused
            || self.runahead_block_reason().is_some()
        {
            return 0;
        }
        self.run_ahead_frames
    }

    /// Why speculative execution is unsafe for the current session. A
    /// configured level stays selected while blocked, and the menu/log can
    /// surface this reason instead of silently pretending it is active.
    pub(super) fn runahead_block_reason(&self) -> Option<&'static str> {
        if !self.emu.paced() {
            return Some("warp active");
        }
        if self.emu.time_travel_enabled() {
            return Some("rewind/reverse history armed");
        }
        if self.rtg_present_dims.is_some() || self.emu.bus().rtg_active() {
            return Some("RTG display active");
        }
        if self.recorder.is_some() {
            return Some("video recording active");
        }
        if self.serial_is_midi {
            return Some("MIDI device on the serial port");
        }
        if !self.emu.bus().paula.serial.runahead_safe() {
            return Some("live serial host endpoint");
        }
        if self.control_client_attached() {
            return Some("control client attached");
        }
        if let Some(reason) = self.emu.machine.runahead_debug_block_reason() {
            return Some(reason);
        }
        #[cfg(feature = "dap")]
        if let Some(reason) = self.emu.coverage_run_block_reason() {
            return Some(reason);
        }
        self.runahead_machine_block
            .or_else(|| self.emu.bus().runahead_host_block_reason())
    }

    /// Restore the committed boundary after any speculative execution. An
    /// incomplete burst is not presentable and disables run-ahead for the
    /// session, but it is still an abandoned timeline whose host output was
    /// suppressed, so it must never be promoted by skipping the restore.
    pub(super) fn restore_runahead_anchor(
        &mut self,
        anchor_snapshot: Option<&[u8]>,
        burst_complete: bool,
        speculated: bool,
    ) {
        if !speculated {
            return;
        }
        match anchor_snapshot {
            Some(blob) => {
                if let Err(e) = self.emu.runahead_restore(blob) {
                    error!("run-ahead disabled: anchor restore failed: {e:?}");
                    self.drop_run_ahead();
                }
            }
            None => {
                error!("run-ahead disabled: speculative burst has no anchor snapshot");
                self.drop_run_ahead();
            }
        }
        if !burst_complete {
            self.drop_run_ahead();
        }
    }

    /// Run one local (non-netplay) scheduler pass: a committed quantum plus
    /// warp's output frame skip, or under run-ahead a committed field plus
    /// its speculative fields.
    /// Returns `Some(rendered)` when a completed run-ahead burst handled
    /// presentation itself, `rendered` saying whether a new image went up;
    /// the caller must then skip its generic render, which would present
    /// the rewound anchor's older field. `None` leaves rendering to it.
    pub(super) fn step_local_burst(&mut self, headless_capture: bool) -> Option<bool> {
        // Host mouse motion held back by the per-frame limit goes
        // in now that the frame may have moved on.
        self.deliver_host_mouse_motion();
        self.update_warp_input_yield();
        let (total_frames, runahead, time_budget) = self.burst_frames(headless_capture);
        let burst_start = Instant::now();
        let mut frames_done = 0usize;
        let mut anchor_end_seconds: Option<f64> = None;
        let mut anchor_snapshot: Option<Vec<u8>> = None;
        let mut burst_complete = true;
        self.emu.set_runahead_phase(runahead > 0);
        loop {
            let speculative = runahead > 0 && frames_done > 0;
            self.emu.set_runahead_speculative(speculative);
            // Run-ahead steps whole fields, the committed anchor included:
            // the ordinary paced quantum is shorter than a field, so a burst
            // of quanta would neither commit one field per refresh nor look
            // the configured number of fields ahead. Warp and ordinary
            // passes keep the quantum.
            let step = if runahead > 0 {
                self.emu.step_runahead_frame()
            } else {
                #[cfg(feature = "control")]
                {
                    self.control_step_frame().map(|()| true)
                }
                #[cfg(not(feature = "control"))]
                {
                    self.emu.step_frame().map(|()| true)
                }
            };
            let field_ended = match step {
                Ok(ended) => ended,
                Err(e) => {
                    error!("emulator step halted: {e:?}");
                    self.cpu_halted = true;
                    self.sync_live_audio_suspension();
                    burst_complete = false;
                    break;
                }
            };
            #[cfg(feature = "control")]
            if !speculative {
                self.control_emit_events();
            }
            frames_done += 1;
            if runahead > 0 && frames_done == 1 {
                anchor_end_seconds = Some(self.emu.bus().emulated_seconds());
                match self.emu.runahead_snapshot() {
                    Ok(blob) => anchor_snapshot = Some(blob),
                    Err(e) => {
                        warn!("run-ahead disabled: anchor snapshot failed: {e:?}");
                        self.drop_run_ahead();
                        burst_complete = false;
                        break;
                    }
                }
            }
            // Surface a CPU stop before any host gate can end this
            // burst. Otherwise a simultaneous warp transition defers the
            // pending stop until the next pass, which retires one extra
            // instruction before the debugger receives it.
            let stopped = self.surface_debug_stop();
            // Poll even when stopped so automatic warp ends at the same
            // load boundary and stays coherent with the paused target.
            if self.poll_warp_launch() || stopped {
                burst_complete = false;
                break;
            }
            // The warp-boot gate ends its warp the frame its
            // timestamp or storage-idle condition holds.
            if self.poll_warp_boot() {
                burst_complete = false;
                break;
            }
            // The guest's warpmode() through the uaelib trap starts or
            // ends its warp at the frame it was made. Committed frames
            // only: a flip on a speculative frame would abandon the
            // run-ahead anchor mid-burst.
            if !speculative && self.service_uaelib() {
                burst_complete = false;
                break;
            }
            // A remote run_until frame/cck target completes the
            // pending resume and pauses at its boundary.
            #[cfg(feature = "control")]
            if self.control_run_target_reached() {
                burst_complete = false;
                break;
            }
            // A field the guest holds open (VHPOSW/VPOSW writes) does not
            // end: present what the burst has rather than run more capped
            // steps on the window thread.
            if frames_done >= total_frames || !field_ended {
                break;
            }
            if let Some(budget) = time_budget {
                if burst_start.elapsed() >= budget {
                    burst_complete = false;
                    break;
                }
            }
        }
        self.emu.set_runahead_phase(false);
        self.emu.set_runahead_speculative(false);
        if runahead == 0 {
            return None;
        }
        let speculated = frames_done > 1;
        let mut presentation = None;
        if burst_complete && speculated {
            // Rendering must finish while the future Bus is still live.
            // The worker otherwise races the restore and the generic
            // renderer can present the anchor instead.
            match self.present_runahead_future() {
                RunAheadFuture::Presented => presentation = Some(true),
                RunAheadFuture::Unchanged => presentation = Some(false),
                RunAheadFuture::Unrenderable => {
                    error!("run-ahead disabled: speculative frame was not renderable");
                    self.drop_run_ahead();
                    burst_complete = false;
                }
            }
        }
        self.restore_runahead_anchor(anchor_snapshot.as_deref(), burst_complete, speculated);
        // Include snapshot, render, and restore cost in the same
        // display-period budget by pacing last against the anchor.
        if let Some(anchor_end) = anchor_end_seconds {
            self.emu.pace_runahead_burst(anchor_end);
        }
        presentation
    }

    /// Present the field a completed speculative burst ended on, while its
    /// Bus is still live. Each burst commits one field, so it normally ends
    /// on a field the display has not shown. One that ends on the field
    /// already shown (the guest held a field open past the step limit) or
    /// with no completed field since a reset is not a failure: the display
    /// keeps its image, as an ordinary quantum that completes no field
    /// does.
    pub(super) fn present_runahead_future(&mut self) -> RunAheadFuture {
        let target = self.emu.bus().emulated_frames();
        if !self.emu.bus().frame_render_available()
            || self.last_rendered_emulated_frame == Some(target)
        {
            return RunAheadFuture::Unchanged;
        }
        if self.finish_render_for_current_frame() {
            RunAheadFuture::Presented
        } else {
            RunAheadFuture::Unrenderable
        }
    }

    fn control_client_attached(&self) -> bool {
        #[cfg(feature = "control")]
        {
            self.control.as_ref().is_some_and(|c| c.handle.connected())
        }
        #[cfg(not(feature = "control"))]
        {
            false
        }
    }

    /// How many emulated frames to retire before presenting the next frame, and
    /// an optional wall-clock budget that bounds that burst. Warp's output frame
    /// skip applies only while warp is engaged and not doing headless capture;
    /// real-time pacing and headless capture both run one frame per presented
    /// frame. The `Max` level returns a budget so the burst presents regularly
    /// rather than spinning to its frame cap.
    pub(super) fn warp_burst_plan(
        &self,
        headless_capture: bool,
    ) -> (usize, Option<std::time::Duration>) {
        // Warp yielding to the operator's input runs paced, one frame per
        // presented frame, until the hands are off again.
        if self.emu.paced() || headless_capture || self.emu.warp_input_yield() {
            return (1, None);
        }
        (
            self.warp_speed.frame_cap(),
            self.warp_speed
                .time_budget_ms()
                .map(std::time::Duration::from_millis),
        )
    }

    /// Combine warp output-frame skipping with run-ahead without allowing
    /// either policy to collapse the other's frame cap. Scheduled capture is
    /// unthrottled and archives committed frames, so it uses neither.
    pub(super) fn burst_frames(
        &self,
        headless_capture: bool,
    ) -> (usize, u8, Option<std::time::Duration>) {
        let (frame_cap, time_budget) = self.warp_burst_plan(headless_capture);
        let runahead = if frame_cap == 1 && time_budget.is_none() && !headless_capture {
            self.runahead_effective_frames()
        } else {
            0
        };
        (frame_cap + usize::from(runahead), runahead, time_budget)
    }

    /// Cycle the warp/turbo output frame-skip level (2x -> 4x -> 8x -> 16x ->
    /// Max). Takes effect immediately when warp is engaged; otherwise it just
    /// arms the level the next warp toggle will use.
    pub(super) fn cycle_warp_speed(&mut self) {
        self.warp_speed = self.warp_speed.next();
        let limit = self.warp_speed.label();
        info!("warp limit: {limit}");
        let active = !self.emu.paced();
        if active {
            self.show_osd(format!("Warp limit: {limit}"));
        } else {
            self.show_osd(format!("Warp limit: {limit} (warp off)"));
        }
        self.request_redraw();
    }

    /// Interactive shortcut / menu state save: write the whole
    /// emulated machine to an auto-named file in the working directory and
    /// flash the filename on screen. Runs between frames by construction
    /// (the event loop only dispatches input/menu events outside step_frame).
    pub(super) fn save_state_interactive(&mut self) {
        self.suspend_live_audio_for_host_io();
        let path = crate::savestate::auto_filename();
        match self.emu.save_state(&path) {
            Ok(()) => {
                info!("save state written: {}", path.display());
                self.show_osd(format!("Saved {}", display_file_name(&path)));
            }
            Err(e) => {
                warn!("save state failed ({}): {e:#}", path.display());
                self.show_osd("State save failed (see log)");
            }
        }
        self.finish_host_io_pause();
    }

    /// Save to numbered slot `slot` (1-based). Overwrites silently: a quick
    /// save is expected to be instant, and the previous contents of the slot
    /// are what the user is replacing.
    pub(super) fn quick_save_state(&mut self, slot: usize) {
        self.quick_save_state_at(slot, crate::savestate::slot_path(slot));
    }

    /// Test/frontend seam for slot roots that must not touch the host's real
    /// per-user state directory.
    pub(super) fn quick_save_state_at(&mut self, slot: usize, path: Option<PathBuf>) {
        let Some(path) = path else {
            self.show_osd("No per-user directory for save slots");
            return;
        };
        self.suspend_live_audio_for_host_io();
        let result = crate::paths::ensure_parent(&path)
            .map_err(anyhow::Error::from)
            .and_then(|()| self.emu.save_state(&path));
        match result {
            Ok(()) => {
                info!("save state written to slot {slot}: {}", path.display());
                self.show_osd(format!("Slot {slot} saved"));
            }
            Err(e) => {
                warn!("slot {slot} save failed ({}): {e:#}", path.display());
                self.show_osd(format!("Slot {slot} save failed (see log)"));
            }
        }
        self.finish_host_io_pause();
    }

    /// Restore numbered slot `slot` (1-based). An empty slot is reported
    /// rather than treated as an error: the menu and the hotkeys cover all
    /// ten, and most of them are usually unused.
    pub(super) fn quick_load_state(&mut self, slot: usize, event_loop: Option<&ActiveEventLoop>) {
        self.quick_load_state_at(slot, crate::savestate::slot_path(slot), event_loop);
    }

    /// Test/frontend seam paired with [`Self::quick_save_state_at`].
    pub(super) fn quick_load_state_at(
        &mut self,
        slot: usize,
        path: Option<PathBuf>,
        event_loop: Option<&ActiveEventLoop>,
    ) {
        let Some(path) = path else {
            self.show_osd("No per-user directory for save slots");
            return;
        };
        if !path.exists() {
            self.show_osd(format!("Slot {slot} is empty"));
            return;
        }
        self.suspend_live_audio_for_host_io();
        if self.load_state_with_notice(&path, Some(format!("Slot {slot} loaded"))) {
            if let Some(event_loop) = event_loop {
                event_loop.set_control_flow(ControlFlow::Poll);
            }
        }
        self.finish_host_io_pause();
    }

    /// Pick a save-state file and restore it (shortcut / menu). On
    /// success the machine continues from the state's timeline: power is
    /// forced on, any CPU halt is cleared, and the display re-renders from
    /// the restored Bus. On failure the running machine is untouched.
    ///
    /// Nothing here wakes the loop for the restored machine: the answer may
    /// arrive on a later pass than the one that asked (see `native_dialog`),
    /// and `about_to_wait` settles the control flow from the run state after
    /// every pass in any case.
    pub(super) fn load_state_from_dialog(&mut self) {
        // Pacing is re-baselined after the picker, as for floppies; a
        // successful load re-anchors again to the restored timeline inside
        // Emulator::load_state.
        let dialog = PickRequest::file("Load save state")
            .filter("Copperline save states", &["clstate"])
            .remember(PickDir::State);
        self.pick_path(dialog, |app, picked| {
            if let Some(path) = picked {
                app.load_state_from_path(&path);
            }
        });
    }

    pub(super) fn load_state_from_path(&mut self, path: &std::path::Path) -> bool {
        self.load_state_with_notice(path, None)
    }

    pub(super) fn load_state_with_notice(
        &mut self,
        path: &std::path::Path,
        notice: Option<String>,
    ) -> bool {
        // The restored machine carries its own keyboard state, so the
        // strip lets go of its holds against the machine that is still
        // here. Done before the attempt rather than after a success: a
        // release sent into the restored machine would be a key it never
        // saw pressed.
        self.release_keyboard_panel_holds();
        match self.emu.load_state(path) {
            Ok(outcome) => {
                info!(
                    "save state loaded: {} ({})",
                    path.display(),
                    outcome.summary
                );
                // The pre-boot configuration screen runs on a placeholder
                // machine with a silent NullSink (see build_placeholder_machine);
                // a state loaded over it would keep that null sink and play no
                // audio. Detect that case before powering on and give the
                // restored machine a live host output below, mirroring the
                // launcher's Run path. A machine that already has a real sink
                // (any normal running session) is left untouched.
                let restoring_over_placeholder = self.restoring_over_placeholder();
                self.powered_on = true;
                self.cpu_halted = false;
                // A state can carry host-coupled hardware that is unrelated
                // to the session's remembered config. Keep the conservative
                // gate until a freshly resolved machine is launched.
                self.runahead_machine_block = Some("loaded save state");
                // Force a fresh presentation: the restored frame counter
                // may equal (or precede) the last rendered one.
                self.reset_render_pipeline();
                if matches!(self.ui.panel, Some(Panel::Launcher(_))) {
                    self.ui.panel = None;
                }
                if restoring_over_placeholder {
                    self.install_live_audio_after_placeholder_load();
                }
                // The state brings its machine's own settings (port devices,
                // floppy speed), which are not menu choices.
                self.rebaseline_menu_settings();
                if outcome.reconfigured {
                    // The state was built on a different machine; the host
                    // has been reconfigured to match it (see log for the
                    // specifics). The disk-swap playlists are host-side and
                    // describe the previous machine's drives, so drop them
                    // rather than let stale swap affordances show in the
                    // status bar; the restored drives keep whatever disks
                    // the state embedded.
                    self.disk_playlists = std::array::from_fn(|_| Vec::new());
                }
                self.show_restore_osd(notice.unwrap_or_else(|| {
                    let name = display_file_name(path);
                    if outcome.reconfigured {
                        format!("Loaded {name} (reconfigured to {})", outcome.summary)
                    } else {
                        format!("Loaded {name}")
                    }
                }));
                self.refresh_window_title();
                self.request_redraw();
                true
            }
            Err(e) => {
                warn!("save state load failed ({}): {e:#}", path.display());
                self.show_osd("State load failed (see log)");
                false
            }
        }
    }

    /// Pick a Kickstart ROM (and an optional extended ROM) and fit it,
    /// cold-resetting the machine as if the chip had been swapped and the
    /// power cycled (menu "Load Kickstart ROM..."). The main ROM is 512 KiB,
    /// or 256 KiB for a Kickstart 1.x part (mirrored up to the full window);
    /// an extended ROM is 512 KiB ($E00000) or 256 KiB ($F00000).
    /// On any error the running machine keeps its current ROM.
    pub(super) fn load_rom_from_dialog(&mut self) {
        let dialog = PickRequest::file("Load Kickstart ROM (512 or 256 KiB)")
            .filter("Amiga ROM images", &["rom", "bin"])
            .remember(PickDir::Rom);
        self.pick_path(dialog, |app, picked| {
            let Some(main_path) = picked else { return };
            // Offer an optional extended ROM (AROS/CDTV/CD32). Cancelling skips it
            // and removes any extended ROM currently fitted.
            let dialog = PickRequest::file("Load extended ROM (optional; Cancel to skip)")
                .filter("Amiga ROM images", &["rom", "bin"])
                .remember(PickDir::Rom);
            app.pick_path(dialog, move |app, ext_path| {
                app.fit_rom(main_path, ext_path)
            });
        });
    }

    /// Fit the ROM, and the extended ROM if one was chosen, that
    /// `load_rom_from_dialog` was given.
    fn fit_rom(&mut self, main_path: PathBuf, ext_path: Option<PathBuf>) {
        // The identification comes off the bytes already in hand (the
        // image is handed to the machine straight after), so the OSD and
        // the log name the Kickstart without re-reading the file.
        let result = (|| -> anyhow::Result<Option<&'static str>> {
            let rom = std::fs::read(&main_path)
                .map_err(|e| anyhow::anyhow!("reading ROM {}: {e}", main_path.display()))?;
            let ext =
                match &ext_path {
                    Some(p) => Some(std::fs::read(p).map_err(|e| {
                        anyhow::anyhow!("reading extended ROM {}: {e}", p.display())
                    })?),
                    None => None,
                };
            let identified = crate::romdb::describe(&rom).map(|id| id.label());
            self.emu.reload_rom(rom, ext)?;
            Ok(identified)
        })();

        match result {
            Ok(identified) => {
                let name = display_file_name(&main_path);
                // The in-memory identification sees through a Cloanto
                // wrapper; the path-based one names an AROS image's
                // version and revision. Prefer the former, fall back
                // to the latter.
                let line_id = identified
                    .map(str::to_string)
                    .or_else(|| crate::config::about_rom_identification(&main_path));
                let rom_line = crate::config::about_rom_line(&name, line_id.as_deref());
                match identified {
                    Some(id) => info!("boot ROM loaded: {} ({id})", main_path.display()),
                    None => info!("boot ROM loaded: {}", main_path.display()),
                }
                self.show_osd(rom_line.clone());
                // The About panel's machine lines are cached from the
                // configuration; the chip in the machine just changed,
                // so its ROM line has to follow the swap.
                match self
                    .about_machine_lines
                    .iter_mut()
                    .find(|l| l.starts_with("ROM: "))
                {
                    Some(line) => *line = rom_line,
                    None => self.about_machine_lines.push(rom_line),
                }
                // The extended ROM line follows the same swap: updated,
                // added after the boot ROM's line, or dropped to match
                // what is now fitted.
                let ext_line = ext_path.as_deref().map(|p| {
                    crate::config::about_ext_rom_line(
                        &display_file_name(p),
                        crate::config::about_rom_identification(p).as_deref(),
                    )
                });
                let at = self
                    .about_machine_lines
                    .iter()
                    .position(|l| l.starts_with("Extended ROM: "));
                match (at, ext_line) {
                    (Some(i), Some(line)) => self.about_machine_lines[i] = line,
                    (Some(i), None) => {
                        self.about_machine_lines.remove(i);
                    }
                    (None, Some(line)) => {
                        let after_rom = self
                            .about_machine_lines
                            .iter()
                            .position(|l| l.starts_with("ROM: "))
                            .map(|i| i + 1)
                            .unwrap_or(self.about_machine_lines.len());
                        self.about_machine_lines.insert(after_rom, line);
                    }
                    (None, None) => {}
                }
                self.record_rom_title_hint();
                self.refresh_window_title();
                self.powered_on = true;
                self.cpu_halted = false;
                // The cold reset restarts the frame timeline; force a repaint.
                self.reset_render_pipeline();
                self.request_redraw();
            }
            Err(e) => {
                warn!("ROM load failed ({}): {e:#}", main_path.display());
                self.show_osd("ROM load failed (see log)");
            }
        }
    }

    /// Start or stop the video+audio capture (shortcut / menu item).
    pub(super) fn toggle_recording(&mut self) {
        if self.recorder.is_some() {
            self.stop_recording();
        } else {
            self.start_recording();
        }
    }

    /// Start Record Video into a new, time-stamped file in the recordings
    /// folder, in the configured format. An MP4 needs ffmpeg; without one
    /// the recording is an AVI, and says so.
    pub(super) fn start_recording(&mut self) {
        let mut path = crate::recorder::auto_filename();
        let mut no_ffmpeg = false;
        if self.video_format == crate::config::VideoFormat::Mp4 {
            if self.ffmpeg().is_some() {
                path.set_extension("mp4");
            } else {
                warn!(
                    "no ffmpeg found to make an MP4 recording (install it, or set \
                     [recording] ffmpeg); recording an AVI instead"
                );
                no_ffmpeg = true;
            }
        }
        if self.start_recording_to(path) && no_ffmpeg {
            if let Some(rec) = &self.recorder {
                self.show_osd(format!(
                    "Recording {} (no ffmpeg for MP4)",
                    display_file_name(rec.path())
                ));
            }
        }
    }

    /// Start recording with a generated name, adding a suffix on collision.
    pub(super) fn start_recording_to(&mut self, path: PathBuf) -> bool {
        // The capture canvas: a recording is the aspect's own picture,
        // whatever the window is drawing (integer scaling of the tv aspect
        // draws from a square canvas the recording never sees), or the RTG
        // board's native frame when one is on show.
        let rows = crate::video::capture_height();
        let started = match recording::Recording::create(&path, rows, self.rtg_present_dims) {
            Ok((rec, mp4)) => {
                let capture = rec.path();
                let path = mp4.as_deref().unwrap_or(capture);
                // The Paula tap collects the mixed stereo output from this
                // point on. Each submitted render takes its own interval.
                self.emu.bus_mut().paula.set_audio_capture_enabled(true);
                if mp4.is_some() {
                    info!(
                        "recording video+audio to {} (captured into {})",
                        path.display(),
                        capture.display()
                    );
                } else {
                    info!("recording video+audio to {}", path.display());
                }
                self.show_osd(format!("Recording {}", display_file_name(path)));
                self.recorder = Some(rec);
                self.recording_mp4 = mp4;
                true
            }
            Err(e) => {
                warn!("recording start failed: {e:#}");
                self.show_osd("Recording start failed (see log)");
                false
            }
        };
        self.request_redraw();
        started
    }

    pub(super) fn stop_failed_recording(&mut self) {
        if self.recorder.as_ref().is_some_and(|rec| rec.failed) {
            self.stop_recording();
        }
    }

    pub(super) fn stop_recording(&mut self) {
        if let Some(message) = self.finish_recording() {
            self.show_osd(message);
        }
        self.request_redraw();
    }

    /// Stop the active recording and finish its file: an AVI is complete
    /// here; an MP4 recording's AVI is handed to ffmpeg, whose outcome
    /// [`Self::poll_mp4_saves`] reports. The OSD line saying what
    /// happened, or None when nothing was recording.
    pub(super) fn finish_recording(&mut self) -> Option<String> {
        self.drain_recording_renders();
        let rec = self.recorder.take()?;
        let mp4 = self.recording_mp4.take();
        let native = rec.native();
        let samples = self.emu.bus_mut().paula.take_captured_audio();
        self.emu.bus_mut().paula.set_audio_capture_enabled(false);
        let avi = rec.path().to_path_buf();
        let seconds = match rec.finish(&samples) {
            Ok(seconds) => seconds,
            Err(e) if e.is::<crate::recorder::AviSizeLimit>() => {
                warn!("{e}; kept {}", avi.display());
                return Some(format!(
                    "AVI limit (4 GiB), kept {}",
                    display_file_name(&avi)
                ));
            }
            Err(e) => {
                warn!("recording save failed ({}): {e:#}", avi.display());
                return Some("Recording save failed (see log)".into());
            }
        };
        let Some(mp4) = mp4 else {
            info!(
                "recording saved: {} ({seconds:.1}s of emulated time)",
                avi.display()
            );
            return Some(format!("Saved {} ({seconds:.1}s)", display_file_name(&avi)));
        };
        let Some(ffmpeg) = self.ffmpeg() else {
            warn!(
                "no ffmpeg to make {}; the recording stays {} ({seconds:.1}s of emulated time)",
                mp4.display(),
                avi.display()
            );
            return Some(format!(
                "Saved {} (no ffmpeg for MP4)",
                display_file_name(&avi)
            ));
        };
        // A chipset picture is doubled so each hires pixel keeps its own
        // chroma; an RTG board's frame is already a desktop's size, and
        // doubling a large one would put it past what decoders play.
        let options = if native {
            crate::recorder::mp4::Mp4Options::native()
        } else {
            crate::recorder::mp4::Mp4Options::doubled()
        };
        match crate::recorder::mp4::Conversion::start(&ffmpeg, &avi, &mp4, &options) {
            Ok(conversion) => {
                info!(
                    "recording captured ({seconds:.1}s of emulated time); {} is making {}",
                    ffmpeg.display(),
                    mp4.display()
                );
                self.mp4_saves.push((conversion, seconds));
                Some(format!("Saving {}...", display_file_name(&mp4)))
            }
            Err(e) => {
                warn!(
                    "making {}: {e:#}; the recording stays {}",
                    mp4.display(),
                    avi.display()
                );
                Some(format!(
                    "MP4 failed, kept {} (see log)",
                    display_file_name(&avi)
                ))
            }
        }
    }

    /// The ffmpeg MP4 recordings are made with, if there is one.
    pub(super) fn ffmpeg(&self) -> Option<PathBuf> {
        crate::ffmpeg::find(self.ffmpeg_path.as_deref(), &[])
    }

    /// Report the MP4 recordings ffmpeg has finished making since the
    /// last call.
    pub(super) fn poll_mp4_saves(&mut self) {
        let mut i = 0;
        while i < self.mp4_saves.len() {
            let Some(outcome) = self.mp4_saves[i].0.poll() else {
                i += 1;
                continue;
            };
            let (conversion, seconds) = self.mp4_saves.remove(i);
            match outcome {
                Ok(()) => {
                    info!(
                        "recording saved: {} ({seconds:.1}s of emulated time)",
                        conversion.mp4().display()
                    );
                    self.show_osd(format!(
                        "Saved {} ({seconds:.1}s)",
                        display_file_name(conversion.mp4())
                    ));
                }
                Err(e) => {
                    warn!(
                        "making {}: {e:#}; the recording stays {}",
                        conversion.mp4().display(),
                        conversion.avi().display()
                    );
                    self.show_osd(format!(
                        "MP4 failed, kept {} (see log)",
                        display_file_name(conversion.avi())
                    ));
                }
            }
            self.request_redraw();
        }
    }

    pub(super) fn drain_recording_renders(&mut self) {
        while !self.recording_audio.is_empty() && self.render_worker.is_some() {
            self.collect_threaded_render_results(true);
        }
        self.discard_missing_recording_frames();
    }

    pub(super) fn discard_missing_recording_frames(&mut self) {
        if !self.recording_audio.is_empty() {
            warn!("render worker disconnected with recording frames pending");
            self.recording_audio.clear();
            if let Some(rec) = self.recorder.as_mut() {
                rec.failed = true;
            }
        }
    }

    pub(super) fn record_presented_picture(&mut self, samples: Vec<(f32, f32)>) {
        if let Some(rec) = self.recorder.as_mut() {
            rec.submit(self.present_fb_generation, samples, || {
                match self.rtg_present_dims {
                    Some(dims) => recording::Picture::Rtg {
                        pixels: Arc::clone(&self.rtg_fb.native),
                        dims,
                    },
                    None => recording::Picture::Chipset {
                        pixels: self.present_fb[..self.present_width * self.present_rows].to_vec(),
                        width: self.present_width,
                        rows: self.present_rows,
                    },
                }
            });
        }
    }

    /// A framing change can submit the same field again while paused.
    /// Keep that repaint out of the video and retain its audio for the next field.
    pub(super) fn take_recording_frame_audio(&mut self) -> Option<Vec<(f32, f32)>> {
        let rec = self.recorder.as_mut()?;
        rec.begin_frame(self.emu.bus().emulated_frames())
            .then(|| self.emu.bus_mut().paula.take_captured_audio())
    }

    pub(super) fn record_synchronous_frame(&mut self) {
        if let Some(samples) = self.take_recording_frame_audio() {
            self.record_presented_picture(samples);
        }
    }

    /// Build the picture a capture shows -- the presentation buffer
    /// through the same geometry as [`save_screenshot`](Self::save_screenshot)
    /// -- into `clip_fb`, returning its width and height.
    fn presented_capture_frame(&mut self) -> (usize, usize) {
        let src_rows = self.present_rows;
        if let Some(dims) = self.rtg_present_dims {
            // An RTG board's frame already has one presentation row per
            // board row, as the screenshot path saves it.
            let width = self.present_width;
            self.clip_fb.clear();
            self.clip_fb.extend_from_slice(self.rtg_fb.capture(dims));
            return (width, src_rows);
        }
        let mut out = std::mem::take(&mut self.clip_fb);
        let dims = present_capture_frame(
            &self.present_fb,
            src_rows,
            self.present_width,
            self.overscan,
            self.present_tv_centre,
            self.present_tv_aperture_rows,
            &mut out,
        );
        self.clip_fb = out;
        dims
    }

    /// Offer the frame just presented to the clip ring. Called once per
    /// scheduler pass with whether a new emulated frame was applied to
    /// the presentation buffer; the ring thins to the clip rate before
    /// the picture is built, so most passes cost nothing.
    pub(super) fn capture_clip_frame(&mut self, rendered: bool) {
        if !rendered || !self.powered_on || self.clip_settings.seconds == 0 {
            return;
        }
        // A capture run renders for its own scheduled captures; the
        // interactive ring has nobody to save it.
        if self.headless_capture_active() {
            return;
        }
        let t = self.emu.bus().emulated_seconds();
        let ring = self.clip_ring.get_or_insert_with(|| {
            let fps = self
                .clip_settings
                .effective_fps(self.emu.bus().agnus.video_standard());
            crate::gifclip::ClipRing::new(self.clip_settings.seconds, fps)
        });
        if !ring.wants(t) {
            return;
        }
        let source = super::ClipRingSource {
            generation: self.present_fb_generation,
            overscan: self.overscan,
            tv_centre: self.present_tv_centre,
            tv_aperture_rows: self.present_tv_aperture_rows,
            capture_rows: crate::video::capture_height(),
            rtg: self.rtg_present_dims.is_some(),
        };
        // The picture on screen is the one the ring's newest frame already
        // holds: note the repeat without building it. The build is a
        // full-frame crop plus an exact-palette scan, main-thread work on
        // every clip slot otherwise.
        if !ring.is_empty() && self.clip_ring_source == Some(source) {
            ring.repeat(t);
            return;
        }
        let (width, height) = self.presented_capture_frame();
        let ring = self.clip_ring.as_mut().expect("ring built above");
        ring.store(t, width, height, &self.clip_fb);
        self.clip_ring_source = Some(source);
    }

    /// `present_fb` took a new picture: whatever the clip ring last built
    /// from it no longer describes the screen.
    pub(super) fn note_present_fb_changed(&mut self) {
        self.present_fb_generation = self.present_fb_generation.wrapping_add(1);
    }

    /// Save Clip (shortcut / menu item): write the ring's frames to an
    /// auto-named file in the recordings folder, in the configured clip
    /// format, on a background thread and flash the outcome on the OSD
    /// when it lands.
    pub(super) fn save_clip(&mut self) {
        if self.clip_settings.seconds == 0 {
            self.show_osd("Clip ring is off ([recording] clip_seconds = 0)");
            return;
        }
        let Some(ring) = self.clip_ring.as_ref().filter(|ring| !ring.is_empty()) else {
            self.show_osd("No clip yet");
            return;
        };
        if self.clip_save.is_some() {
            self.show_osd("Still saving the previous clip");
            return;
        }
        let (frames, end) = ring.clip();
        let fps = ring.fps();
        let span = ring.span_seconds();
        let path = crate::gifclip::auto_filename(self.clip_format);
        info!(
            "saving clip: {} frames ({span:.1}s at {fps} fps) to {}",
            frames.len(),
            path.display()
        );
        self.show_osd(format!("Saving {}...", display_file_name(&path)));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("clip-writer".into())
            .spawn(move || {
                let result = crate::gifclip::write_clip(&path, &frames, fps, Some(end))
                    .map(|written| (path, written, span));
                // The app may have quit while the file was written; the
                // file is complete either way.
                let _ = tx.send(result);
            })
            .expect("spawning the clip writer thread");
        self.clip_save = Some(rx);
        self.request_redraw();
    }

    /// Write the ring's frames to `path` now, on this thread: the
    /// interactive save without its background thread and auto-named file.
    /// The format follows `path`'s extension.
    #[cfg(test)]
    pub(super) fn save_clip_to(&self, path: &std::path::Path) -> Result<u32> {
        let ring = self
            .clip_ring
            .as_ref()
            .filter(|ring| !ring.is_empty())
            .ok_or_else(|| anyhow!("no clip frames captured yet"))?;
        let (frames, end) = ring.clip();
        crate::gifclip::write_clip(path, &frames, ring.fps(), Some(end))
    }

    /// Collect a finished background clip save, if any.
    pub(super) fn poll_clip_save(&mut self) {
        let Some(rx) = self.clip_save.as_ref() else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.clip_save = None;
                warn!("clip save thread ended without a result");
                self.show_osd("Clip save failed (see log)");
                return;
            }
        };
        self.clip_save = None;
        match outcome {
            Ok((path, frames, span)) => {
                info!(
                    "clip saved: {} ({frames} frames, {span:.1}s of emulated time)",
                    path.display()
                );
                self.show_osd(format!("Saved {} ({span:.1}s)", display_file_name(&path)));
            }
            Err(e) => {
                warn!("clip save failed: {e:#}");
                self.show_osd("Clip save failed (see log)");
            }
        }
    }

    /// Feed every live `--gif-after` capture whose window covers the
    /// current emulated time with the frame just completed, and close the
    /// ones whose window has passed. Returns true once every capture is
    /// finished (the run is complete, like the last screenshot); a capture
    /// waits for its exact frame while the renderer is still on it.
    pub(super) fn fire_gif_captures(&mut self) -> bool {
        if self.gif_captures.is_empty() {
            return false;
        }
        let now = self.emu.bus().emulated_seconds();
        let emulated_frame = self.emu.bus().emulated_frames();
        let wants_frame = self.gif_captures.iter().any(|capture| {
            !capture.finished
                && now >= f64::from(capture.spec.start_secs)
                && now < capture.end_secs()
                && capture.last_captured_emulated_frame != Some(emulated_frame)
        });
        if wants_frame {
            self.finish_render_for_current_frame();
            if self.last_rendered_emulated_frame != Some(emulated_frame) {
                return false;
            }
            let (width, height) = self.presented_capture_frame();
            let mut captures = std::mem::take(&mut self.gif_captures);
            for capture in captures.iter_mut().filter(|capture| {
                !capture.finished
                    && now >= f64::from(capture.spec.start_secs)
                    && now < capture.end_secs()
                    && capture.last_captured_emulated_frame != Some(emulated_frame)
            }) {
                capture.last_captured_emulated_frame = Some(emulated_frame);
                if !capture.selector.take(now) {
                    continue;
                }
                let result = (|| -> Result<()> {
                    if capture.writer.is_none() {
                        let path = &capture.spec.path;
                        crate::paths::ensure_parent(path).with_context(|| {
                            format!("creating the directory for {}", path.display())
                        })?;
                        let file = std::fs::File::create(path)
                            .with_context(|| format!("creating clip {}", path.display()))?;
                        capture.writer = Some(crate::gifclip::ClipWriter::new(
                            crate::gifclip::ClipFormat::for_path(path),
                            std::io::BufWriter::new(file),
                            width,
                            height,
                            capture.selector.fps(),
                        )?);
                    }
                    let frame = crate::gifclip::ClipFrame::new(now, width, height, &self.clip_fb);
                    capture
                        .writer
                        .as_mut()
                        .expect("writer opened above")
                        .push(frame)
                })();
                if let Err(e) = result {
                    warn!(
                        "gif capture failed ({}), stopping it: {e:#}",
                        capture.spec.path.display()
                    );
                    capture.finished = true;
                    capture.writer = None;
                }
            }
            self.gif_captures = captures;
        }
        for capture in self
            .gif_captures
            .iter_mut()
            .filter(|capture| !capture.finished && now >= capture.end_secs())
        {
            let end = capture.end_secs();
            match capture.finish(Some(end)) {
                Ok(0) => warn!(
                    "gif capture: {} covered no presented frames",
                    capture.spec.path.display()
                ),
                Ok(frames) => info!(
                    "gif capture complete: {} ({frames} frames, {:.1}s from {:.1}s)",
                    capture.spec.path.display(),
                    capture.spec.seconds,
                    capture.spec.start_secs
                ),
                Err(e) => warn!(
                    "gif capture failed ({}): {e:#}",
                    capture.spec.path.display()
                ),
            }
        }
        if self.gif_captures.iter().any(|capture| !capture.finished) {
            return false;
        }
        // A clip is one scheduled capture among several: a screenshot still
        // waiting for a later frame keeps the run going, exactly as a
        // pending clip keeps a finished screenshot from ending it.
        // Whichever kind finishes last ends the run.
        if self.other_capture_work_pending() {
            return false;
        }
        self.emu.report_stats();
        self.emu.bus().poll_stats.dump_top("at gif capture");
        true
    }

    /// Scheduled capture work other than the caller's own kind: screenshots
    /// or expectations still armed, a frame dump still running, or a clip
    /// still recording. A capture kind that has emptied its own list ends
    /// the run only when this is false.
    pub(super) fn other_capture_work_pending(&self) -> bool {
        !self.auto_shot.is_empty()
            || !self.auto_expect.is_empty()
            || self.frame_dump.is_some()
            || self.gif_captures.iter().any(|capture| !capture.finished)
    }

    pub(super) fn suspend_live_audio_for_host_io(&mut self) {
        self.emu.set_live_audio_suspended(true);
    }

    /// Whether a state is being loaded over the pre-boot placeholder machine
    /// that hosts the configuration screen: powered off, the launcher panel
    /// open, and the silent NullSink still installed. Only then does a load need
    /// to install a real audio output; every normal running session already has
    /// one. Evaluate this before powering on / dismissing the launcher.
    pub(super) fn restoring_over_placeholder(&self) -> bool {
        !self.powered_on
            && matches!(self.ui.panel, Some(Panel::Launcher(_)))
            && self.emu.bus().paula.audio.is_null_sink()
    }

    /// Replace the placeholder machine's silent NullSink with a live host audio
    /// output after a save state is loaded over the configuration screen. This
    /// mirrors the launcher Run path (`launcher_run`): the configuration screen
    /// itself stays silent, but a machine started from it -- by Run or by a state
    /// load -- gets real sound. On audio-init failure the state stays loaded and
    /// the machine simply runs without sound, exactly as a failed Run does.
    pub(super) fn install_live_audio_after_placeholder_load(&mut self) {
        match crate::audio::open_output_sink(
            crate::priority::requested(self.realtime_priority),
            &self.audio_output,
        ) {
            Ok(sink) => {
                self.emu.bus_mut().paula.audio.set_master(sink);
                // Apply the current suspension state to the freshly installed
                // stream (it should be live now: powered on and not paused).
                self.sync_live_audio_suspension();
            }
            Err(e) => {
                warn!("audio init after state load failed; continuing without sound: {e:#}");
            }
        }
    }

    /// If the live output device was lost mid-run (unplugged, or the system
    /// default switched away), rebuild the sink on the current default output and
    /// reset the session's selected device to Default (so the runtime menu shows
    /// it) so sound continues. The cpal error callback only flags the loss; the
    /// stream is rebuilt here on the main thread, where creating a (macOS
    /// `!Send`) cpal stream is allowed. Falls back to a silent sink if no device
    /// can be opened, so this never spins retrying a dead machine.
    pub(super) fn recover_audio_if_device_lost(&mut self) {
        if !self.emu.bus().paula.audio.device_lost() {
            return;
        }
        warn!("audio: output device lost; falling back to the default output device");
        // The named device is gone, so the session is back on the default; reset
        // the selection so the runtime menu reflects "Default" too. (A disabled
        // sink never reports a lost device, so we can only get here from a device.)
        self.audio_output = crate::audio::AudioOutput::Default;
        // Reopen on the system default, not the previously named device, which
        // is the one that went away.
        match CpalSink::new(crate::priority::requested(self.realtime_priority), None) {
            Ok(sink) => {
                self.emu.bus_mut().paula.audio.set_master(Box::new(sink));
                self.sync_live_audio_suspension();
                self.show_osd("Audio device lost! Switched to Default".to_string());
            }
            Err(e) => {
                warn!("audio: no fallback output device; continuing without sound: {e:#}");
                self.emu
                    .bus_mut()
                    .paula
                    .audio
                    .set_master(Box::new(crate::audio::NullSink));
            }
        }
    }

    pub(super) fn finish_host_io_pause(&mut self) {
        self.emu.reanchor_realtime_clock();
        self.sync_live_audio_suspension();
    }

    pub(super) fn sync_live_audio_suspension(&mut self) {
        // The warp-launch catch-up is silent: unpaced Paula output is
        // fast-forward noise, and the machine snaps back to live audio
        // the moment the launch finishes (or is cancelled).
        // A warp a control client or the guest engaged is silent the same
        // way; the manual toggle is not.
        // A spectator replaying its backlog is fast-forward noise as well.
        let warp_muted = self.warp_launch.as_ref().is_some_and(|l| l.engaged)
            || self.warp_boot.as_ref().is_some_and(|g| g.engaged)
            || !self.warp_holds.is_empty()
            || self.netplay.as_ref().is_some_and(|s| s.catching_up());
        // A machine standing behind a picker sheet is as silent as a paused
        // one, for as long as the sheet is up: `machine_advances` is the
        // run state with the sheet counted in.
        let suspended = !self.machine_advances() || warp_muted;
        self.emu.set_live_audio_suspended(suspended);
    }

    /// The CPU presentation image for scheduled screenshots and expectations.
    ///
    pub(super) fn capture_present_image(&self) -> super::present::PresentImage<'_> {
        self.capture_screenshot_image(self.native_screenshots)
    }

    pub(super) fn capture_screenshot_image(
        &self,
        native: bool,
    ) -> super::present::PresentImage<'_> {
        if native {
            return self.capture_native_image();
        }
        let src_rows = self.present_rows;
        if let Some(dims) = self.rtg_present_dims {
            // An RTG board's frame already has one presentation row per
            // board row: capture it at that height, matching the control
            // protocol's capture, instead of scaling to the chipset glass.
            return super::present::PresentImage {
                pixels: std::borrow::Cow::Borrowed(self.rtg_fb.capture(dims)),
                width: self.present_width as u32,
                height: src_rows as u32,
            };
        }
        super::present::render_present_frame(
            &self.present_fb,
            src_rows,
            self.present_width,
            self.overscan,
            self.present_tv_centre,
            self.present_tv_aperture_rows,
        )
    }

    /// How the scheduled-screenshot capture above frames the rendered
    /// field, for input stated in its pixels (`--mouse-to-after`,
    /// `--pen-after`, recorded pen lines). Always the default capture's
    /// framing, whatever `--native-screenshots` says. `None` before a
    /// frame has been presented, and while an RTG board's frame is what a
    /// screenshot shows.
    pub(super) fn capture_field_map(&self) -> Option<super::present::CaptureFieldMap> {
        capture_field_map_for(CaptureFramingInputs::of(self))
    }

    pub(super) fn save_screenshot(&mut self, path: &std::path::Path) {
        // A card that composes its outputs on a thread of its own finishes
        // the fields of this instant first, so the monitor pictures saved
        // beside the capture are the same on every run.
        self.emu.bus_mut().settle_video_slot_outputs();
        self.save_screenshot_with_mode(path, self.native_screenshots);
    }

    fn save_screenshot_with_mode(&self, path: &std::path::Path, native: bool) {
        let image = self.capture_screenshot_image(native);
        match screenshot::save(path, &image.pixels, image.width, image.height) {
            Ok(()) => info!("screenshot saved: {}", path.display()),
            Err(e) => warn!("screenshot save failed ({}): {e:#}", path.display()),
        }
        self.save_card_monitor_shots(path);
    }

    fn capture_native_image(&self) -> super::present::PresentImage<'static> {
        let (pixels, rows, width) = screenshot::render_native(self.emu.bus());
        super::present::PresentImage {
            pixels: std::borrow::Cow::Owned(pixels),
            width: width as u32,
            height: rows as u32,
        }
    }

    pub(super) fn take_native_screenshot(&mut self) {
        let path = screenshot::auto_filename();
        let image = self.capture_native_image();
        match screenshot::save(&path, &image.pixels, image.width, image.height) {
            Ok(()) => self.show_osd(format!(
                "Saved {} ({}×{})",
                display_file_name(&path),
                image.width,
                image.height
            )),
            Err(e) => {
                warn!("native screenshot save failed ({}): {e:#}", path.display());
                self.show_osd("Screenshot save failed");
            }
        }
    }

    /// Check one `--expect-screenshot` against the frame just rendered,
    /// recording a failure in the run's verdict.
    pub(super) fn check_screenshot_expectation(&mut self, spec: &crate::expect::ExpectShotSpec) {
        let outcome = {
            let image = self.capture_present_image();
            crate::expect::check(spec, &image.pixels, image.width, image.height)
        };
        if !outcome.passed {
            self.verdict.expect_failures += 1;
        }
    }

    /// Save the next displayed picture through the window's GPU passes.
    /// The success message is shown only after capture, so it is excluded.
    pub(super) fn take_screenshot(&mut self) {
        self.pending_output_screenshot = Some(screenshot::auto_filename());
        self.request_main_redraw();
    }

    /// Show a transient overlay message over the display for
    /// [`OSD_DURATION`]. The message is cleared automatically; while it is
    /// visible the event loop keeps redrawing even when paused/idle so it
    /// fades on time.
    pub(super) fn show_osd(&mut self, text: impl Into<String>) {
        self.osd = Some(Osd {
            text: text.into(),
            short: None,
            wrap: false,
            expires_at: Instant::now() + OSD_DURATION,
            warning: false,
        });
        self.request_redraw();
    }

    /// [`Self::show_osd`] with a shorter form of the message for a display
    /// region too narrow for the whole of `text`.
    pub(super) fn show_osd_with_short(&mut self, text: impl Into<String>, short: &str) {
        self.show_osd(text);
        if let Some(osd) = self.osd.as_mut() {
            osd.short = Some(short.to_string());
        }
    }

    /// A restore brings back the saved tabs along with the disks. Keep
    /// writable host files visible even across repeated rewind steps.
    pub(super) fn show_restore_osd(&mut self, text: String) {
        let floppy = &self.emu.bus().floppy;
        let writable = (0..4)
            .filter(|&i| {
                floppy.inserted_disk_path(i).is_some()
                    && floppy.disk_image_write_protected(i) == Some(false)
            })
            .map(|i| format!("DF{i}"))
            .collect::<Vec<_>>();
        if writable.is_empty() {
            self.show_osd(text);
        } else {
            let notice = format!("{} writable", writable.join(", "));
            self.show_osd_with_short(format!("{text} - {notice}"), &notice);
        }
    }

    /// Show a floppy filename at the usual text size, wrapping it to fit.
    pub(super) fn show_floppy_osd(&mut self, text: impl Into<String>) {
        self.show_osd(text);
        if let Some(osd) = self.osd.as_mut() {
            osd.wrap = true;
        }
    }

    /// Say something that did not go as asked, in amber. Otherwise as
    /// [`Self::show_osd`].
    #[cfg(any(feature = "mt32", feature = "coppersynth"))]
    pub(super) fn warn_osd(&mut self, text: impl Into<String>) {
        self.osd = Some(Osd {
            text: text.into(),
            short: None,
            wrap: false,
            expires_at: Instant::now() + OSD_DURATION,
            warning: true,
        });
        self.request_redraw();
    }

    /// Whether an overlay message is on screen now.
    pub(super) fn osd_showing(&self) -> bool {
        self.osd
            .as_ref()
            .is_some_and(|osd| Instant::now() < osd.expires_at)
    }

    /// The overlay text to draw this frame, or None when nothing is
    /// active. Expired overlays are dropped as a side effect.
    pub(super) fn active_osd_text(&mut self) -> Option<(String, bool)> {
        match &self.osd {
            Some(osd) if Instant::now() < osd.expires_at => Some((osd.text.clone(), osd.warning)),
            Some(_) => {
                self.osd = None;
                None
            }
            None => None,
        }
    }

    pub(super) fn dump_frame_if_due(&mut self) -> bool {
        let Some(state) = self.frame_dump.as_ref() else {
            return false;
        };
        if self.emu.bus().emulated_seconds() < state.start_secs as f64 {
            return false;
        }
        let emulated_frame = self.emu.bus().emulated_frames();
        if state.last_saved_emulated_frame == Some(emulated_frame) {
            return false;
        }
        self.finish_render_for_current_frame();
        if self.last_rendered_emulated_frame != Some(emulated_frame) {
            return false;
        }

        let Some(state) = self.frame_dump.as_mut() else {
            return false;
        };
        let path = state.dir.join(format!("frame-{:06}.png", state.dumped));
        if crate::envcfg::flag("COPPERLINE_DUMP_RENDER_META") {
            log_frame_dump_metadata(state.dumped, &self.emu);
        }
        let src_rows = self.present_rows;
        let pixels = self
            .rtg_present_dims
            .map(|dims| self.rtg_fb.capture(dims))
            .unwrap_or(&self.present_fb);
        let result = save_present_frame(
            &path,
            pixels,
            src_rows,
            self.present_width,
            self.overscan,
            self.present_tv_centre,
            self.present_tv_aperture_rows,
        );
        match result {
            Ok(()) => {
                state.last_saved_emulated_frame = Some(emulated_frame);
                state.dumped += 1;
                if state.dumped == 1 || state.dumped == state.count || state.dumped % 25 == 0 {
                    info!(
                        "frame dump: saved {}/{} ({})",
                        state.dumped,
                        state.count,
                        path.display()
                    );
                }
            }
            Err(e) => {
                warn!("frame dump failed ({}): {e:#}", path.display());
                self.frame_dump = None;
                return true;
            }
        }

        if state.dumped >= state.count {
            info!(
                "frame dump complete: saved {} frames to {}",
                state.count,
                state.dir.display()
            );
            self.emu.report_stats();
            self.emu.bus().poll_stats.dump_top("at frame dump");
            self.frame_dump = None;
            true
        } else {
            false
        }
    }

    /// Toggle host power. Powering off cold-resets the machine (clearing
    /// RAM) and parks a test screen on the display; powering on boots the
    /// freshly cold machine. The redraw keeps the status-bar button and
    /// display current.
    pub(super) fn toggle_power(&mut self) {
        if self.powered_on {
            self.power_off();
        } else {
            self.powered_on = true;
            self.sync_live_audio_suspension();
            #[cfg(feature = "fluxbridge")]
            self.attach_configured_bridges();
            // The lent disks powering off gave up, lent again -- the session
            // still holds them, so no permission is asked twice.
            self.attach_configured_host_disks();
            info!("power button: machine powered on (cold boot)");
            // A session that started powered off begins its warp launch
            // (--run) or warp boot at the first power-on.
            self.engage_warp_launch();
            self.engage_warp_boot();
        }
        self.request_redraw();
    }

    /// Power-cycle the machine, as pressing the power button off and on
    /// again would: a cold boot (RAM cleared) from whatever media is in the
    /// drives, which the cold reset leaves where it is. A machine already
    /// off is just switched on.
    pub(super) fn power_cycle(&mut self) {
        if self.powered_on {
            self.power_off();
        }
        self.toggle_power();
    }

    /// Open the real floppy drives this machine's configuration asks for.
    ///
    /// Powering off let go of them, so powering back on has to take them
    /// again. A drive that will not open is logged rather than refused: the
    /// machine comes up with an empty bay, which is what an Amiga with a dead
    /// drive does, and the alternative is a power button that does nothing.
    #[cfg(feature = "fluxbridge")]
    pub(super) fn attach_configured_bridges(&mut self) {
        let raw = self.machine_config.clone();
        let cfg = match crate::config::Config::try_from(raw) {
            Ok(cfg) => cfg,
            Err(e) => {
                warn!("could not re-read the configuration to open the physical drives: {e:#}");
                return;
            }
        };
        if !cfg.floppy.bridges.iter().any(Option::is_some) {
            return;
        }
        let floppy = &mut self.emu.bus_mut().floppy;
        if let Err(e) = crate::emulator::attach_floppy_bridges(floppy, &cfg) {
            warn!("physical floppy drive not available: {e:#}");
        }
    }

    /// Put the real disks back on the machine's cables after a power cycle.
    ///
    /// Powering off hands them to the host, so powering on has to take them
    /// again or the machine comes back up with the slot empty. Nothing is
    /// asked of the user: the disks were taken from the host once and are
    /// still held, so this only puts them back where the guest looks for them.
    pub(super) fn attach_configured_host_disks(&mut self) {
        let raw = self.machine_config.clone();
        let cfg = match crate::config::Config::try_from(raw) {
            Ok(cfg) => cfg,
            Err(e) => {
                warn!("could not re-read the configuration to open the real disks: {e:#}");
                return;
            }
        };
        if cfg.host_disks.is_empty() {
            return;
        }
        let back = self.emu.bus_mut().attach_host_disks(&cfg);
        if back > 0 {
            info!("power button: {back} host disk(s) back on with the machine");
        }
    }

    /// Toggle host-level pause. Pausing freezes the emulator in place
    /// (it stops stepping but stays powered on), so the current frame is
    /// held and emulation resumes from the same point when unpaused.
    pub(super) fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.sync_live_audio_suspension();
        if self.paused {
            info!("pause button: emulation paused");
            // A user pause completes every remote client's pending
            // resume; the clients learn where the machine stopped.
            self.complete_remote_resumes("user_pause", "paused from the window");
        } else {
            info!("pause button: emulation resumed");
        }
        self.request_redraw();
    }

    /// The machine came to a stop for a host-side reason: a user or client
    /// pause, a GDB interrupt or attach, a run_until target, power off, a
    /// double fault. Every remote resume still outstanding is answered here
    /// -- a control-protocol continue/run_until and a GDB continue can both
    /// be pending when both clients share the window -- so neither client
    /// waits on a stop the other one caused. `reason` is the control
    /// protocol's stop reason; `detail` reaches both clients (the control
    /// reply's `detail`, a GDB `O` console line before `T05thread:1;`).
    /// Returns whether any pending resume was completed.
    pub(super) fn complete_remote_resumes(&mut self, reason: &str, detail: &str) -> bool {
        #[allow(unused_mut)]
        let mut completed = false;
        #[cfg(feature = "control")]
        {
            completed |= self.control_complete_pending(reason, detail);
        }
        #[cfg(feature = "gdb")]
        {
            completed |= self.gdb_complete_pending_stop(detail);
        }
        // Only the control reply carries the reason; a build without it
        // (or without either driver) still takes both for one call shape.
        #[cfg(not(feature = "control"))]
        let _ = reason;
        #[cfg(not(any(feature = "control", feature = "gdb")))]
        let _ = detail;
        completed
    }

    /// Whether any remote client's resume is outstanding: the machine is
    /// running on a client's behalf, so nothing may reposition it.
    #[cfg(any(feature = "control", feature = "gdb"))]
    pub(super) fn remote_resume_pending(&self) -> bool {
        #[allow(unused_mut)]
        let mut pending = false;
        #[cfg(feature = "control")]
        {
            pending |= self.control_resume_pending();
        }
        #[cfg(feature = "gdb")]
        {
            pending |= self.gdb_resume_pending();
        }
        pending
    }

    /// Power off: drop into a cold-boot state (RAM cleared) and park the
    /// test screen, so a later power-on comes up as a clean power cycle.
    pub(super) fn power_off(&mut self) {
        // A key held on the on-screen keyboard is let go before the power
        // goes, so the cold-boot machine starts with the caps up and
        // nothing latched against the machine that just stopped.
        self.release_keyboard_panel_holds();
        // A pending warp launch or warp boot dies with the machine; give
        // the pacing back so the next power-on runs at normal speed.
        if let Some(launch) = self.warp_launch.take() {
            if launch.engaged {
                self.emu.set_paced(true);
            }
            info!("warp launch: cancelled by power off");
        }
        if let Some(gate) = self.warp_boot.take() {
            if gate.engaged {
                self.emu.set_paced(true);
            }
            info!("warp boot: cancelled by power off");
        }
        // A warp a control client or the guest holds goes with the machine
        // too: the guest is gone, and a client's warp.set was for it.
        if !self.warp_holds.is_empty() {
            info!(
                "warp: {} hold released by power off",
                self.warp_holds.describe()
            );
            self.warp_holds.clear();
            self.emu.set_paced(true);
            #[cfg(feature = "control")]
            self.control_notify_warp("power_off");
        }
        self.powered_on = false;
        self.paused = false;
        self.sync_live_audio_suspension();
        // A real drive is powered by the machine: with the Amiga off it stops,
        // and the interface belongs to the host again. Holding it open would
        // leave it clicking as though the machine were still running, and
        // nothing else -- including the next machine this window builds --
        // could open it.
        #[cfg(feature = "fluxbridge")]
        self.emu.bus_mut().floppy.release_bridges();
        // A real hard disk is different: the machine only ever borrowed it
        // from the session's own hold, which the launcher still shows as
        // attached. The machine's copies go -- an off machine holds nothing
        // -- but the disk stays taken, so powering back on lends it again
        // without a second permission prompt, and only the launcher's
        // Unmount (or quitting) actually hands it back to the host.
        let released = self.emu.bus_mut().release_host_disks();
        if released > 0 {
            info!("power button: {released} host disk(s) off with the machine, still held for it");
        }
        info!("power button: machine powered off (cold boot state)");
        self.complete_remote_resumes("pause", "power state changed");
        if let Err(e) = self.emu.power_on_reset() {
            error!("cold power-on reset failed: {e:#}");
            self.cpu_halted = true;
            self.sync_live_audio_suspension();
        } else {
            self.cpu_halted = false;
            self.sync_live_audio_suspension();
        }
        self.held_rawkeys = [false; 128];
        self.live_held_rawkeys = [false; 128];
        self.host_key_holds.clear();
        self.reset_render_pipeline();
        self.last_fdd_track = None;
        paint_test_screen(&mut self.fb);
        self.deinterlacer
            .push_field(&self.fb, FB_HEIGHT, FB_WIDTH, false, true, true);
        self.refresh_present_from_deinterlacer();
    }

    pub(super) fn reset_emulator(&mut self, clear_host_keys: bool) {
        // The strip's latches are a host-side affordance: they must not
        // ride through a reset and be re-reported by the MCU's power-up
        // stream, which is what `begin_power_up` does with anything the
        // matrix still shows held.
        self.release_keyboard_panel_holds();
        if let Err(e) = self.emu.keyboard_reset() {
            error!("keyboard reset failed: {e:#}");
            self.cpu_halted = true;
            self.sync_live_audio_suspension();
        } else {
            self.cpu_halted = false;
            self.sync_live_audio_suspension();
            self.reset_render_pipeline();
            self.last_fdd_track = None;
            if clear_host_keys {
                self.held_rawkeys = [false; 128];
                self.live_held_rawkeys = [false; 128];
                self.host_key_holds.clear();
            }
        }
    }
}

/// The presentation state a screenshot's framing depends on, copied out of
/// the App so the framing can be resolved while another part of it is
/// borrowed (the input recorder maps pen positions through it).
#[derive(Clone, Copy)]
pub(super) struct CaptureFramingInputs {
    rtg: bool,
    placement: Option<super::present::FieldPlacement>,
    present_rows: usize,
    present_width: usize,
    overscan: Overscan,
    tv_centre: crate::config::TvCentre,
    tv_aperture_rows: Option<usize>,
}

impl CaptureFramingInputs {
    pub(super) fn of(app: &App) -> Self {
        Self {
            rtg: app.rtg_present_dims.is_some(),
            placement: app.present_placement,
            present_rows: app.present_rows,
            present_width: app.present_width,
            overscan: app.overscan,
            tv_centre: app.present_tv_centre,
            tv_aperture_rows: app.present_tv_aperture_rows,
        }
    }
}

/// [`App::capture_field_map`] for framing inputs already copied out.
pub(super) fn capture_field_map_for(
    inputs: CaptureFramingInputs,
) -> Option<super::present::CaptureFieldMap> {
    if inputs.rtg {
        return None;
    }
    let placement = inputs.placement?;
    if crate::envcfg::flag("COPPERLINE_SHOT_RAW") {
        // The raw-buffer capture (see `render_present_frame`).
        return Some(super::present::CaptureFieldMap::presentation_buffer(
            placement,
            inputs.present_rows,
            inputs.present_width,
        ));
    }
    Some(super::present::CaptureFieldMap::new(
        placement,
        inputs.present_rows,
        inputs.present_width,
        inputs.overscan,
        inputs.tv_centre,
        inputs.tv_aperture_rows,
    ))
}
