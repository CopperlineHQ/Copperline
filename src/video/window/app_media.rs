// SPDX-License-Identifier: GPL-3.0-or-later

//! Removable media: floppy and CD insertion/ejection, dropped files.

use super::*;

impl App {
    /// A Finder launch initially owns only an untouched configuration window.
    /// Its first document replaces that bootstrap; later opens start separate
    /// sessions, preserving the running guest and unsaved launcher edits.
    #[cfg(target_os = "macos")]
    pub fn enable_document_opening(&mut self, initial_launch: bool) {
        self.document_opening_enabled = true;
        self.initial_document_launcher = initial_launch;
    }

    #[cfg(target_os = "macos")]
    pub(super) fn open_macos_documents(&mut self) -> bool {
        let requests = self
            .macos_documents
            .as_ref()
            .map(macos_documents::Handler::take_requests)
            .unwrap_or_default();
        let mut opened = false;
        for files in requests {
            let started = std::env::current_exe().and_then(|exe| {
                std::process::Command::new(exe)
                    .arg("--")
                    .args(files)
                    .spawn()
            });
            match started {
                Ok(mut child) => {
                    // Reap a session that exits while its parent remains open.
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    opened = true;
                }
                Err(error) => {
                    warn!("cannot open Finder documents: {error}");
                    self.show_osd(format!("Cannot open documents: {error}"));
                }
            }
        }
        opened
    }

    /// Pick one or more disk images for a drive. The selection replaces
    /// the drive's swap playlist; the first image is inserted right away
    /// and the rest are queued for the swap button / shortcut.
    pub(super) fn load_drive_disks_from_dialog(&mut self, drive_idx: usize) {
        if let Some(session) = &self.netplay {
            if !session.can_change_disk() || self.netplay_disk_picker.is_some() {
                self.show_osd("Only the host can change disks; wait for the session to be ready");
                return;
            }
            // Keep servicing the peer while the native picker is open.
            self.netplay_disk_picker = Some((
                drive_idx,
                Box::pin(
                    rfd::AsyncFileDialog::new()
                        .set_title(format!("Netplay: load DF{drive_idx} disk image(s)"))
                        .add_filter("Amiga disk images", crate::floppy::IMAGE_EXTENSIONS)
                        .pick_files(),
                ),
            ));
            return;
        }
        // The machine stands still while the picker is up, so wall-clock time
        // advances while emulated time does not. `pick_paths` re-baselines the
        // pacing anchor whether or not a file was chosen, otherwise the
        // pacer would fast-forward to catch up and corrupt pacing for the
        // freshly inserted disk. insert_disk_image -> bus floppy
        // insert_disk_image already asserts the disk-change/eject signal.
        let dialog = PickRequest::files(format!("Load DF{drive_idx} disk image(s)"))
            .filter("Amiga disk images", crate::floppy::IMAGE_EXTENSIONS)
            .remember(PickDir::Floppy);
        self.pick_paths(dialog, move |app, picked| {
            if let Some(paths) = picked {
                app.insert_disk_playlist(drive_idx, paths);
            }
        });
    }

    /// Replace a drive's swap playlist with `paths` and insert the first
    /// image, with the standard OSD. Shared by the load dialog and window
    /// drops.
    pub(super) fn insert_disk_playlist(&mut self, drive_idx: usize, paths: Vec<PathBuf>) -> bool {
        let Some(path) = paths.first().cloned() else {
            return false;
        };
        let count = paths.len();
        let name = display_file_name(&path);
        if self.insert_disk_image(drive_idx, path, self.disk_write_protected[drive_idx]) {
            self.disk_playlists[drive_idx] = paths;
            self.disk_playlist_index[drive_idx] = 0;
            if count > 1 {
                self.show_floppy_osd(format!("DF{drive_idx}: {name} (1/{count})"));
            } else {
                self.show_floppy_osd(format!("DF{drive_idx}: {name}"));
            }
            true
        } else {
            self.show_osd(format!("DF{drive_idx}: load failed (see log)"));
            false
        }
    }

    /// Advance the disk-swap playlist of the first drive that has more
    /// than one image queued (the disk-swap shortcut). With no multi-disk
    /// drive, just shows a notice.
    pub(super) fn cycle_disk(&mut self) {
        let Some(drive) =
            (0..self.disk_playlists.len()).find(|&idx| self.disk_playlists[idx].len() > 1)
        else {
            self.show_osd("No alternate disk configured");
            return;
        };
        self.swap_drive_disk(drive);
    }

    /// Insert the next disk in a drive's swap playlist, wrapping around,
    /// and flash the new filename on screen.
    pub(super) fn swap_drive_disk(&mut self, drive_idx: usize) {
        let count = self.disk_playlists[drive_idx].len();
        if count < 2 {
            self.show_osd(format!("DF{drive_idx}: no other disk queued"));
            return;
        }
        let next = (self.disk_playlist_index[drive_idx] + 1) % count;
        let path = self.disk_playlists[drive_idx][next].clone();
        let write_protected = self.disk_write_protected[drive_idx];
        let name = display_file_name(&path);
        if self.insert_disk_image(drive_idx, path, write_protected) {
            self.disk_playlist_index[drive_idx] = next;
            self.show_floppy_osd(format!("DF{drive_idx}: {name} ({}/{count})", next + 1));
        } else {
            self.show_osd(format!("DF{drive_idx}: swap failed (see log)"));
        }
    }

    /// Only the mounted disk changes. Keep the configured protection for
    /// subsequent loads and swaps, even when the user unlocks this disk.
    pub(super) fn toggle_disk_write_protection(&mut self, drive_idx: usize) {
        if self.netplay.is_some() || self.drive_is_bridged(drive_idx) {
            return;
        }
        self.suspend_live_audio_for_host_io();
        let result = self
            .emu
            .bus_mut()
            .floppy
            .toggle_disk_image_write_protection(drive_idx);
        self.finish_host_io_pause();
        match result {
            Ok(protected) => {
                self.last_fdd_track = None;
                if self.input_recorder.is_some() {
                    warn!("DF{drive_idx} write-protect changes are omitted from input recordings");
                }
                self.emu
                    .tt_note_input(crate::inputsched::ReplayAction::DiskChange);
                let state = if protected {
                    "protected"
                } else {
                    "unprotected"
                };
                self.show_osd(format!("DF{drive_idx}: floppy {state}"));
            }
            Err(error) => self.show_osd(format!("DF{drive_idx}: {error}")),
        }
    }

    pub(super) fn eject_drive_disk(&mut self, drive_idx: usize) {
        if let Some(session) = &mut self.netplay {
            if let Err(error) = session.change_disk(&self.emu, drive_idx, Vec::new(), false) {
                self.show_osd(format!("DF{drive_idx}: {error}"));
            }
            return;
        }
        if !self.emu.bus().floppy.drive_connected(drive_idx) {
            warn!("floppy.df{drive_idx} eject ignored: drive is not connected");
            self.show_osd(format!("DF{drive_idx}: no drive"));
            return;
        }
        if !self.emu.bus().floppy.disk_inserted(drive_idx) {
            warn!("floppy.df{drive_idx} eject ignored: no disk in the drive");
            self.show_osd(format!("DF{drive_idx}: no disk"));
            return;
        }
        match self.emu.bus_mut().floppy.eject_disk_image(drive_idx) {
            Ok(()) => {
                self.last_fdd_track = None;
                info!("floppy.df{drive_idx} ejected");
                if let Some(rec) = self.input_recorder.as_mut() {
                    rec.record_disk_eject(drive_idx, self.emu.bus().emulated_seconds());
                }
                // Reverse-debug: mark the media change, as for an insert.
                self.emu
                    .tt_note_input(crate::inputsched::ReplayAction::DiskChange);
                self.show_osd(format!("DF{drive_idx}: ejected"));
                self.request_redraw();
            }
            Err(e) => warn!("floppy.df{drive_idx} eject failed: {e:#}"),
        }
    }

    /// Pick a CD image and mount it with the media-change notification,
    /// ejecting any current disc first.
    pub(super) fn load_cd_from_dialog(&mut self) {
        // Pacing is re-baselined after the picker, as for floppies.
        let dialog = PickRequest::file("Load CD image")
            .filter("CD images", &["cue", "iso", "nrg", "chd"])
            .remember(PickDir::Cd);
        self.pick_path(dialog, |app, picked| {
            if let Some(path) = picked {
                app.insert_cd_image_from_path(&path);
            }
        });
    }

    /// Mount a CD image with the media-change notification, ejecting any
    /// current disc first. Shared by the load dialog, window drops, and
    /// scheduled `--insert-cd-after` events.
    pub(super) fn insert_cd_image_from_path(&mut self, path: &std::path::Path) -> bool {
        match crate::cdrom::CdImage::load(path) {
            Ok(image) => {
                info!("cd image: {} ({})", path.display(), image.describe());
                self.emu.bus_mut().cd_insert_disc(image, path);
                self.show_osd(format!("CD: {}", display_file_name(path)));
                self.request_redraw();
                true
            }
            Err(e) => {
                warn!("cd image load failed ({}): {e:#}", path.display());
                self.show_osd("CD: load failed (see log)");
                false
            }
        }
    }

    /// Pick a hard-disk image and push it into the PCMCIA slot as a CF
    /// card, ejecting whatever was there. The menu offers this only on a
    /// machine with the slot.
    pub(super) fn insert_pcmcia_card_from_dialog(&mut self) {
        if !self.emu.bus().pcmcia_slot_present() {
            self.show_osd("PCMCIA: no slot on this machine");
            return;
        }
        let dialog = PickRequest::file("Insert PCMCIA CF card image")
            .filter("Hard-disk images", crate::harddrive::IMAGE_EXTENSIONS)
            .remember(PickDir::HardDrive);
        self.pick_path(dialog, |app, picked| {
            let Some(path) = picked else { return };
            match crate::pcmcia::CfCard::open(&path) {
                Ok(card) => {
                    let card = crate::pcmcia::PcmciaCard::cf(card);
                    info!("pcmcia: {}", card.describe());
                    app.emu.bus_mut().pcmcia_insert(card);
                    app.show_osd(format!("PCMCIA: {}", display_file_name(&path)));
                    app.request_redraw();
                }
                Err(e) => {
                    warn!("pcmcia: card image open failed ({}): {e:#}", path.display());
                    app.show_osd("PCMCIA: card image open failed (see log)");
                }
            }
        });
    }

    /// Pull the card out of the PCMCIA slot; says whether there was one.
    pub(super) fn eject_pcmcia_card(&mut self) -> bool {
        if self.emu.bus_mut().pcmcia_eject().is_none() {
            self.show_osd("PCMCIA: no card");
            return false;
        }
        self.show_osd("PCMCIA: card ejected");
        self.request_redraw();
        true
    }

    pub(super) fn eject_cd(&mut self) {
        if !self.emu.bus().cd_disc_inserted() {
            self.show_osd("CD: no disc");
            return;
        }
        self.emu.bus_mut().cd_eject_disc();
        self.show_osd("CD: ejected");
        self.request_redraw();
    }

    /// A file drag is over the main window: show the drop hint. Hosts
    /// report one hover per file; flag once and redraw once.
    pub(super) fn note_file_drag_hover(&mut self) {
        if !self.drop_hover {
            self.drop_hover = true;
            self.drop_pointer = self.query_drag_pointer();
            self.request_redraw();
        }
    }

    /// The drag left the window without dropping.
    pub(super) fn note_file_drag_cancelled(&mut self) {
        self.drop_hover = false;
        self.drop_pointer = None;
        self.request_redraw();
    }

    /// Files were dropped on the main window. No cancel follows a
    /// successful drop, so the hint is cleared here. winit delivers one
    /// event per file; they are coalesced into a single action in
    /// about_to_wait, landing on whatever the first one was dropped on.
    pub(super) fn note_dropped_files(&mut self, files: Vec<PathBuf>) {
        if self.pending_dropped_files.is_empty() {
            // Picked while the overlay is still up, so against the layout
            // the drag was shown (a drag widens an autocropped picture).
            // The last position the overlay saw stands in if the platform
            // will not answer now.
            let at = self.query_drag_pointer().or(self.drop_pointer);
            self.pending_drop_target = Some(self.drop_target_for(at));
        }
        self.drop_hover = false;
        self.drop_pointer = None;
        self.pending_dropped_files.extend(files);
        self.request_redraw();
    }

    /// Ask the platform where the pointer is during a drag winit delivers.
    /// None on native Wayland, whose receiver reports it in its events.
    pub(super) fn query_drag_pointer(&self) -> Option<winit::dpi::PhysicalPosition<f64>> {
        let render = self.render.as_ref()?;
        self.drag_pointer.as_ref()?.position(&render.window)
    }

    /// Follow the pointer of a drag winit delivers, so the overlay lights
    /// the zone under it; called for every redraw while the drag is over
    /// the window.
    pub(super) fn track_drag_pointer(&mut self) {
        if self.drop_hover && self.drag_pointer.is_some() {
            self.drop_pointer = self.query_drag_pointer();
        }
    }

    /// The pointer of a Wayland drag, from the compositor's logical surface
    /// coordinates to the physical pixels the rest of the window works in.
    fn wayland_drop_pointer(&self, x: f64, y: f64) -> winit::dpi::PhysicalPosition<f64> {
        let scale = self
            .render
            .as_ref()
            .map_or(1.0, |render| render.window.scale_factor());
        winit::dpi::PhysicalPosition::new(x * scale, y * scale)
    }

    /// Act on what the native Wayland drop receiver saw since the last pass.
    pub(super) fn take_wayland_drop_events(&mut self) {
        let Some(receiver) = &self.wayland_data else {
            return;
        };
        let events = receiver.take_events();
        self.apply_wayland_drop_events(events);
    }

    /// Drive the drop hint from the receiver's events, and route each
    /// completed drop as its own batch: a `Dropped` event already carries
    /// a whole drop, so two drops queued in one pass must not merge the way
    /// winit's one-event-per-file drops are coalesced.
    pub(super) fn apply_wayland_drop_events(&mut self, events: Vec<wayland_data::DropEvent>) {
        for event in events {
            match event {
                wayland_data::DropEvent::Hovered { x, y } => {
                    self.note_file_drag_hover();
                    self.drop_pointer = Some(self.wayland_drop_pointer(x, y));
                }
                wayland_data::DropEvent::Moved { x, y } => {
                    if self.drop_hover {
                        self.drop_pointer = Some(self.wayland_drop_pointer(x, y));
                    }
                }
                wayland_data::DropEvent::Cancelled => self.note_file_drag_cancelled(),
                wayland_data::DropEvent::Dropped { files, x, y } => {
                    // Picked before the overlay goes, as for winit's drops.
                    let target = self.drop_target_for(Some(self.wayland_drop_pointer(x, y)));
                    self.drop_hover = false;
                    self.drop_pointer = None;
                    self.handle_dropped_files_at(files, target);
                    self.request_redraw();
                }
            }
        }
    }

    /// Whether the host reports where a drag's pointer is: the platform
    /// query for drags winit delivers, or the Wayland receiver's events.
    fn drop_positions_known(&self) -> bool {
        self.drag_pointer.is_some() || self.wayland_data.is_some()
    }

    /// Whether a drop here can do more than insert: the machine has an
    /// image-backed DF0: or a CD drive to boot from, and is not in a netplay
    /// session (where every drop goes to the first drive and only the host
    /// may make one), on the configuration screen (which takes no disks at
    /// all), or recording input (a script has no way to say the machine was
    /// reset, so a replay would put later input before the insert).
    pub(super) fn drop_zones_apply(&self) -> bool {
        self.netplay.is_none()
            && self.input_recorder.is_none()
            && !matches!(self.ui.panel, Some(Panel::Launcher(_)))
            && (self.df0_takes_images() || self.emu.bus().cd_drive_present())
    }

    /// Whether DF0: is a physical drive (`[floppy.df0] bridge`). A machine
    /// that is switched off has let go of the drive (see `power_off`), so
    /// the configuration says so then: an image put in the empty bay would
    /// be thrown out when the power-on takes the drive back.
    fn df0_is_physical(&self) -> bool {
        #[cfg(feature = "fluxbridge")]
        {
            self.emu.bus().floppy.is_bridged(0)
                || self
                    .machine_config
                    .floppy
                    .df0
                    .as_ref()
                    .and_then(|drive| drive.bridge.as_deref())
                    .is_some_and(|bridge| !bridge.trim().eq_ignore_ascii_case("off"))
        }
        #[cfg(not(feature = "fluxbridge"))]
        false
    }

    /// Whether DF0: is wired and takes disk images: what the reset zone
    /// boots a dropped floppy from.
    fn df0_takes_images(&self) -> bool {
        self.emu.bus().floppy.drive_connected(0) && !self.df0_is_physical()
    }

    /// What a drop with its pointer at `phys` (physical window pixels)
    /// does. A drop whose position is unknown, or with no zones to choose
    /// between, inserts.
    pub(super) fn drop_target_for(
        &self,
        phys: Option<winit::dpi::PhysicalPosition<f64>>,
    ) -> DropTarget {
        if !self.drop_positions_known() || !self.drop_zones_apply() {
            return DropTarget::Insert;
        }
        let canvas = phys.and_then(|phys| {
            let render = self.render.as_ref()?;
            main_drop_position(
                render,
                self.display_canvas_src(),
                self.rtg_present_dims,
                phys,
            )
        });
        drop_target_at(canvas, &self.media_bar())
    }

    /// The two-zone overlay for the drag over the window now, or None when
    /// it gets the single hint instead (see [`Self::drop_target_for`]).
    pub(super) fn drop_zones_view(&self, target: DropTarget) -> Option<ui::DropZonesView> {
        if !self.drop_positions_known() || !self.drop_zones_apply() {
            return None;
        }
        let bus = self.emu.bus();
        let drives: Vec<usize> = (0..4)
            .filter(|&drive| bus.floppy.drive_connected(drive))
            .collect();
        let insert_note = match drives.as_slice() {
            [] => "into the CD drive".to_string(),
            [drive] => format!("into DF{drive}:"),
            _ => "then pick the drive".to_string(),
        };
        let reset_note = if self.df0_takes_images() {
            "boots from DF0:"
        } else {
            "boots from the CD"
        };
        Some(ui::DropZonesView {
            insert_note,
            reset_note,
            drive_buttons: !drives.is_empty() && status_bar_height() > 0,
            lit: match target {
                DropTarget::Insert => Some(ui::DropZone::Insert),
                DropTarget::InsertAndReset => Some(ui::DropZone::Reset),
                DropTarget::Drive(_) => None,
            },
        })
    }

    /// Route files dropped on the window as if onto the insert zone: what
    /// a drop does when the host does not report where it landed.
    #[cfg(test)]
    pub(super) fn handle_dropped_files(&mut self, files: Vec<PathBuf>) {
        self.handle_dropped_files_at(files, DropTarget::Insert);
    }

    /// Route files dropped on the window at `target`: floppy images to a
    /// drive (the one dropped on, DF0: for the reset zone, else directly
    /// or via the chooser panel when several drives could take them), a
    /// CD image (cue/iso/nrg/chd) to the CD drive, and everything else to
    /// an explanatory notice. A drop on the reset zone power-cycles the
    /// machine once its disk is in.
    pub(super) fn handle_dropped_files_at(&mut self, files: Vec<PathBuf>, target: DropTarget) {
        info!("file drop: {} file(s) onto {target:?}", files.len());
        if self.netplay.is_some() {
            if !self.netplay.as_ref().is_some_and(|s| s.can_change_disk()) {
                self.show_osd("Only the host can change disks; wait for the session to be ready");
                return;
            }
            if files
                .iter()
                .any(|p| classify_dropped_media(p) != DroppedMediaKind::Floppy)
            {
                self.show_osd("During netplay, drop replacement floppy images only");
                return;
            }
            if let Some(drive) = (0..4).find(|&drive| self.emu.bus().floppy.drive_connected(drive))
            {
                self.insert_disk_playlist(drive, files);
            } else {
                self.show_osd("No floppy drive is connected");
            }
            return;
        }
        // The configuration screen runs on a placeholder machine: an insert
        // would target hardware the launcher is about to rebuild, and the
        // chooser would replace the launcher panel and its unsaved state.
        // A WHDLoad package is configuration rather than media, so it lands
        // in the setup's Game field exactly as the WHDLoad page's Browse
        // would.
        if matches!(self.ui.panel, Some(Panel::Launcher(_))) {
            let mut refused = false;
            for path in files {
                if classify_dropped_media(&path) == DroppedMediaKind::WhdloadGame {
                    let path = whdload_game_config_path(path);
                    let name = display_file_name(&path);
                    if let Some(state) = self.launcher_state_mut() {
                        state.edit_cancel();
                        state.setup.set_path(LauncherField::WhdloadGame, path);
                        state.status = Some(StatusMessage::ok(format!("WHDLoad game: {name}")));
                    }
                } else {
                    refused = true;
                }
            }
            if refused {
                self.show_osd("Close the machine screen to drop disks");
            }
            return;
        }
        let mut floppies: Vec<PathBuf> = Vec::new();
        let mut cd: Option<PathBuf> = None;
        let mut whdload: Option<PathBuf> = None;
        let mut notice: Option<&'static str> = None;
        for path in files {
            match classify_dropped_media(&path) {
                DroppedMediaKind::Floppy | DroppedMediaKind::Unknown => floppies.push(path),
                // One disc tray; the first CD image wins.
                DroppedMediaKind::Cd => cd = cd.or(Some(path)),
                // One machine to reboot; the first game wins.
                DroppedMediaKind::WhdloadGame => whdload = whdload.or(Some(path)),
                DroppedMediaKind::HardDisk => {
                    notice = Some("Hard disks are configured in the machine screen");
                }
                DroppedMediaKind::Rom => {
                    notice = Some("Kickstart ROMs are configured in the machine screen");
                }
                DroppedMediaKind::Config => {
                    notice = Some("Load configurations in the machine screen");
                }
            }
        }
        // A package boots a new machine of its own. A floppy dropped
        // alongside it must neither veto that boot nor change its media.
        if let Some(path) = whdload {
            self.boot_whdload_game(whdload_game_config_path(path));
            return;
        }
        // Insertion loads the first floppy. Check every later swap before
        // replacing any media or power-cycling a running guest.
        if target == DropTarget::InsertAndReset && floppies.len() > 1 && self.df0_takes_images() {
            self.suspend_live_audio_for_host_io();
            let checked = floppies[1..].iter().try_for_each(|path| {
                crate::floppy::validate_disk_image(path, self.disk_write_protected[0])
                    .map_err(|error| (path, error))
            });
            self.finish_host_io_pause();
            if let Err((path, error)) = checked {
                warn!(
                    "floppy.df0 playlist load failed ({}): {error:#}",
                    path.display()
                );
                self.show_osd(format!("DF0: failed to load {}", display_file_name(path)));
                return;
            }
        }
        let mut handled = false;
        // The reset zone resets only once every disk it was given is in: a
        // medium that failed would leave the machine booting what was there.
        let mut inserted = false;
        let mut failed = false;
        if !floppies.is_empty() {
            let connected: Vec<usize> = (0..4)
                .filter(|&idx| self.emu.bus().floppy.drive_connected(idx))
                .collect();
            match target {
                DropTarget::Drive(drive) if connected.contains(&drive) => {
                    self.insert_disk_playlist(drive, floppies);
                }
                DropTarget::InsertAndReset if self.df0_takes_images() => {
                    if self.insert_disk_playlist(0, floppies) {
                        inserted = true;
                    } else {
                        failed = true;
                    }
                }
                DropTarget::InsertAndReset => {
                    self.show_osd(if connected.contains(&0) {
                        "DF0: is a physical drive"
                    } else {
                        "No DF0: drive connected"
                    });
                    failed = true;
                }
                _ => match connected.len() {
                    0 => self.show_osd("No floppy drive connected"),
                    1 => {
                        self.insert_disk_playlist(connected[0], floppies);
                    }
                    _ => {
                        // The chooser takes the panel slot; an open menu or an
                        // informational panel (About, Shortcuts...) yields to it.
                        self.ui.menu_open = false;
                        if self.ui.panel.is_some() {
                            self.close_panel();
                        }
                        self.open_drop_chooser(floppies, connected);
                    }
                },
            }
            handled = true;
        }
        // On a reset drop the first floppy is loaded by the insert above.
        // Leave the CD tray alone if that insert failed.
        if let Some(path) = cd.filter(|_| !failed) {
            if self.emu.bus().cd_drive_present() {
                if self.insert_cd_image_from_path(&path) {
                    inserted = true;
                } else {
                    failed = true;
                }
            } else {
                self.show_osd("No CD drive on this machine");
                failed = true;
            }
            handled = true;
        }
        if target == DropTarget::InsertAndReset && inserted && !failed {
            self.power_cycle();
            // The insert's own notice names the disk; say it was booted.
            if let Some(osd) = self.osd.as_mut() {
                osd.text.insert_str(0, RESET_OSD_PREFIX);
                osd.expires_at = Instant::now() + OSD_DURATION;
                self.request_redraw();
            }
        }
        if !handled {
            if let Some(text) = notice {
                self.show_osd(text);
            }
        }
    }

    /// Reboot into a dropped WHDLoad package: stage it against the session's
    /// own configuration (explicit machine, ROM, and memory choices there
    /// still win over the WHDLoad derivation, exactly as on the command
    /// line) and swap the running machine for the staged one, as the
    /// configuration screen's Run does. The dropped game lands in
    /// `[whdload] game` on the remembered config, so a reopened
    /// configuration screen (and a save) carries it, while the derived
    /// machine and mounts stay out of it.
    pub(super) fn boot_whdload_game(&mut self, game: PathBuf) {
        let mut raw = self.machine_config.clone();
        raw.whdload.game = Some(game.to_string_lossy().into_owned());
        let name = display_file_name(&game);
        match self.stage_and_run(raw) {
            Ok(()) => self.show_osd(format!("WHDLoad: {name}")),
            Err(e) => {
                warn!("whdload boot failed ({}): {e:#}", game.display());
                self.show_osd(format!("WHDLoad failed: {}", short_status_error(&e)));
            }
        }
    }

    pub(super) fn mounted_floppy_label(&self, drive: usize) -> Option<String> {
        self.emu
            .bus()
            .floppy
            .inserted_disk_name(drive)
            .map(|name| format!("DF{drive}: {name}"))
    }

    /// Open the modal drive chooser for dropped floppy images. Drive labels
    /// are snapshotted now; the panel is modal, so they cannot go stale
    /// under it.
    pub(super) fn open_drop_chooser(&mut self, disks: Vec<PathBuf>, connected: Vec<usize>) {
        let drives = connected
            .into_iter()
            .map(|drive| {
                let label = self
                    .mounted_floppy_label(drive)
                    .unwrap_or_else(|| format!("DF{drive} (empty)"));
                ui::DropDriveEntry { drive, label }
            })
            .collect();
        let disk_label = display_file_name(&disks[0]);
        self.ui.panel = Some(Panel::DropChooser(ui::DropChooserState {
            disks,
            disk_label,
            drives,
        }));
        self.request_redraw();
    }

    /// Chooser click or digit key: insert the pending dropped disks into
    /// the picked drive and close the panel.
    pub(super) fn drop_chooser_route(&mut self, drive_idx: usize) {
        let state = match self.ui.panel.take() {
            Some(Panel::DropChooser(state)) => state,
            other => {
                self.ui.panel = other;
                return;
            }
        };
        self.insert_disk_playlist(drive_idx, state.disks);
        self.request_redraw();
    }

    pub(super) fn insert_disk_image(
        &mut self,
        drive_idx: usize,
        path: PathBuf,
        write_protected: bool,
    ) -> bool {
        if let Some(session) = &mut self.netplay {
            let result = (|| -> anyhow::Result<()> {
                anyhow::ensure!(
                    session.can_change_disk(),
                    "only the host can change disks; wait for the session to be ready"
                );
                use std::io::Read;
                let mut bytes = Vec::new();
                std::fs::File::open(&path)?
                    .take(16 * 1024 * 1024 + 1)
                    .read_to_end(&mut bytes)?;
                anyhow::ensure!(!bytes.is_empty(), "the disk image is empty");
                session.change_disk(&self.emu, drive_idx, bytes, !write_protected)
            })();
            if let Err(error) = result {
                warn!("netplay disk change: {error:#}");
                self.show_osd(format!("DF{drive_idx}: {error}"));
                return false;
            }
            self.show_osd(format!(
                "Sharing replacement DF{drive_idx} with the other player..."
            ));
            return true;
        }
        self.suspend_live_audio_for_host_io();
        let result = match self.emu.bus_mut().floppy.insert_disk_image(
            drive_idx,
            path.clone(),
            write_protected,
        ) {
            Ok(()) => {
                self.last_fdd_track = None;
                info!("floppy.df{} inserted {}", drive_idx, path.display());
                if let Some(rec) = self.input_recorder.as_mut() {
                    rec.record_disk_insert(drive_idx, &path, self.emu.bus().emulated_seconds());
                }
                // Reverse-debug: mark the media change so replay across it warns
                // (the inserted image is host-file state, not in the log).
                self.emu
                    .tt_note_input(crate::inputsched::ReplayAction::DiskChange);
                self.request_redraw();
                true
            }
            Err(e) => {
                warn!(
                    "floppy.df{} insert failed ({}): {e:#}",
                    drive_idx,
                    path.display()
                );
                false
            }
        };
        self.finish_host_io_pause();
        result
    }
}

/// Where a file drag over the main window would land if released now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DropTarget {
    /// The insert zone, and every drop whose position is unknown: floppy
    /// images go to the only connected drive or open the drive chooser.
    Insert,
    /// The reset zone: floppy images go to DF0: (a CD image to the CD
    /// drive) and the machine is power-cycled to boot from them.
    InsertAndReset,
    /// A floppy drive's buttons on the status bar: floppy images go
    /// straight into that drive.
    Drive(usize),
}

/// The target under a drag's pointer at canvas position `pos`: the
/// overlay's zone over the display, a drive's status-bar buttons below it.
/// Anywhere else on the status bar, or nowhere known, inserts.
pub(super) fn drop_target_at(pos: Option<(i32, i32)>, media: &MediaBar) -> DropTarget {
    let Some(pos) = pos else {
        return DropTarget::Insert;
    };
    match ui::drop_zone_at(pos) {
        Some(ui::DropZone::Insert) => return DropTarget::Insert,
        Some(ui::DropZone::Reset) => return DropTarget::InsertAndReset,
        None => {}
    }
    match control_at(pos, &bar_layout(media)) {
        Some(
            BarControl::DriveLoad(drive)
            | BarControl::DriveSwap(drive)
            | BarControl::DriveEject(drive),
        ) => DropTarget::Drive(drive),
        _ => DropTarget::Insert,
    }
}
