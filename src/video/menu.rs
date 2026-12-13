// SPDX-License-Identifier: GPL-3.0-or-later

//! The pop-up menu's shape: what it offers, and what picking a row does.
//!
//! The menu is a tree. Its top level holds the tools and a handful of
//! categories; a category opens a child list beside it, and a setting with
//! more than two values opens a further list of those values with the current
//! one marked. Only the leaves do anything, which keeps the question "what
//! happens when this is chosen" answerable in one place ([`MenuAction`])
//! rather than spread across the drawing code.
//!
//! The tree is rebuilt each time the menu opens, from the machine as it
//! stands: a serial port with nothing on it contributes no rows, and neither
//! does a parallel port, so a category that would be empty is never offered.

use crate::bus::PortDevice;
use crate::config::JoystickInputMode;
use crate::config::{
    AudioFilterMode, BezelStyle, DisplayScaling, MenuScale, Overscan, PixelAspect, ShaderKind,
    Tint, TrackDisplay, TvCentre, WarpSpeed, TV_H_CENTRE_RANGE, TV_V_CENTRE_RANGE,
};

/// What choosing a leaf does. Everything the menu can do is here, so the
/// window's handler is a single match and the tree carries no behaviour.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuAction {
    // Tools.
    OpenMachineConfig,
    OpenDebugger,
    /// Press the freezer cartridge's button (`[cartridge] model`).
    FreezeCartridge,
    OpenInputMapping,
    OpenCalibration,
    OpenShortcuts,
    OpenAbout,
    LoadRom,

    // Audio.
    SetAudioOutput(AudioOutputChoice),
    SetAudioFilter(AudioFilterMode),

    // Video.
    SetOverscan(Overscan),
    SetPixelAspect(PixelAspect),
    SetDisplayScaling(DisplayScaling),
    ToggleAutocrop,
    SetShader(ShaderKind),
    SetTint(Tint),
    SetMenuScale(MenuScale),
    SetBezel(BezelStyle),
    /// Nudge the TV-presentation centring one lo-res pixel/scan line:
    /// `(dh, dv)`, a monitor's H-CENTER/V-CENTER knobs.
    StepTvCentre(i32, i32),
    ResetTvCentre,
    /// Step the CRT shader's strength by one notch, up (+1) or down (-1).
    StepShaderStrength(i8),
    ToggleFullscreen,
    ToggleStatusBar,
    /// What the status bar's floppy counter reads: track, or CYL.SIDE.
    SetTrackDisplay(TrackDisplay),
    TogglePerfOverlay,
    ToggleVsync,

    // Media.
    /// Pick a hard-disk image and push it into the PCMCIA slot as a CF
    /// card (ejecting whatever is there).
    InsertPcmciaCard,
    /// Pull the card out of the PCMCIA slot.
    EjectPcmciaCard,
    /// Put the disc in this host CD/DVD drive (`D:`, `/dev/sr0`) into the
    /// machine's CD drive, ejecting whatever is there.
    InsertHostCd(String),
    /// Take the disc out of the machine's CD drive.
    EjectCd,

    // Input.
    SetPortDevice(usize, PortDevice),
    SetJoystickInput(JoystickInputMode),
    SetAutofire(u8),
    /// Run-ahead input-latency reduction level in frames (0 = off).
    SetRunAhead(u8),
    /// Show or hide the on-screen Amiga keyboard.
    ToggleKeyboardPanel,
    /// Type the host clipboard's text on the emulated keyboard.
    PasteKeystrokes,

    // Serial / parallel, present only when something is on the port.
    /// `None` unplugs the cable: a MIDI interface with nothing connected.
    SetMidiInput(Option<String>),
    SetMidiOutput(Option<String>),
    SetSamplerInput(String),
    /// Show or hide the MT-32's front panel.
    ToggleMt32Panel,
    ToggleCsynthPanel,
    LoadCsynthSoundfont,
    ResetCsynthSoundfont,
    LoadMt32ControlRom,
    LoadMt32PcmRom,
    SetCsynthMt32Mode(&'static str),
    /// How that panel's display is lit.
    SetMt32Lcd(crate::config::Mt32Lcd),
    /// Step the gain by one notch, up (+1) or down (-1).
    StepSamplerGain(i8),

    // Emulation.
    SetFloppySpeed(u16),
    ToggleRewind,
    /// Host <-> guest clipboard sharing (`crate::clipboard`).
    ToggleClipboard,

    // Warp.
    ToggleWarp,
    SetWarpLimit(WarpSpeed),
    /// Whether warp drops to real speed for held keys and clicks.
    ToggleWarpInputYield,

    // Recording.
    ToggleRecord,
    /// What the next Record Video writes.
    SetVideoFormat(crate::config::VideoFormat),
    /// What the next Save Clip writes.
    SetClipFormat(crate::gifclip::ClipFormat),
    ToggleRecordInput,
    /// Start or stop recording the video-slot card's Program output.
    ToggleCardRecord,
    /// Bring the video-slot card's monitor windows back into view.
    ShowCardMonitors,
    SaveClip,
    SaveNativeScreenshot,

    // Save states.
    SaveState,
    LoadState,
    QuickSave(usize),
    QuickLoad(usize),

    // The player build's session rows. The full build reaches pause and
    // reset through the status bar; a player session has none, so the
    // menu is where they live.
    TogglePause,
    ResetMachine,
    // Both builds: the way out that a controller or keyboard walking the
    // menu can reach without a host-side Quit binding or the Cmd/Alt+Q
    // chord.
    Quit,
}

impl MenuAction {
    /// Whether this takes the eye somewhere else -- a window, a panel, a file
    /// dialogue. Those close the menu behind them; changing a setting leaves
    /// it up, so a run of changes costs one open rather than one each.
    pub fn opens_context(&self) -> bool {
        matches!(
            self,
            MenuAction::OpenMachineConfig
                | MenuAction::OpenDebugger
                | MenuAction::OpenInputMapping
                | MenuAction::OpenCalibration
                | MenuAction::OpenShortcuts
                | MenuAction::OpenAbout
                | MenuAction::LoadRom
                | MenuAction::InsertPcmciaCard
                | MenuAction::EjectPcmciaCard
                | MenuAction::InsertHostCd(_)
                | MenuAction::EjectCd
                | MenuAction::SaveState
                | MenuAction::LoadState
                | MenuAction::ResetMachine
                | MenuAction::FreezeCartridge
                | MenuAction::Quit
        )
    }
}

/// Which audio output a row selects. The host's device list is dynamic, so a
/// row names one rather than holding an index that could go stale between the
/// menu being built and a row being chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioOutputChoice {
    /// Whatever the host calls its default.
    Default,
    Named(String),
    /// No output at all.
    Disabled,
}

/// One row of a menu.
///
/// A row is built by naming it and then adding what it needs -- a value to
/// show on the right, or a reason it cannot be picked -- so adding a setting
/// later is one line here and one arm in the window's handler.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuRow {
    pub label: String,
    /// Shown right-aligned: the value in force, so a category says what it is
    /// set to without being opened.
    pub value: Option<String>,
    /// False for a row that is there to be seen but cannot be chosen -- a
    /// shader with no file behind it, say.
    pub enabled: bool,
    pub kind: MenuRowKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MenuRowKind {
    /// Opens a child list. Drawn with a trailing marker.
    Submenu(Vec<MenuRow>),
    /// Does something. Whether the menu closes behind it is the action's
    /// own business -- see [`MenuAction::opens_context`].
    Action(MenuAction),
    /// Flips something in place, drawn as on or off.
    Toggle { action: MenuAction, on: bool },
    /// One value of a setting, marked when it is the one in force.
    Choice { action: MenuAction, selected: bool },
    /// Says what a level is and does nothing. Two levels of numbered slots
    /// look alike until one of them says which it is.
    Caption,
}

impl MenuRow {
    fn new(label: &str, kind: MenuRowKind) -> Self {
        Self {
            label: label.to_string(),
            value: None,
            enabled: true,
            kind,
        }
    }

    fn submenu(label: &str, children: Vec<MenuRow>) -> Self {
        Self::new(label, MenuRowKind::Submenu(children))
    }

    fn action(label: &str, action: MenuAction) -> Self {
        Self::new(label, MenuRowKind::Action(action))
    }

    fn caption(label: &str) -> Self {
        Self {
            enabled: false,
            ..Self::new(label, MenuRowKind::Caption)
        }
    }

    fn toggle(label: &str, action: MenuAction, on: bool) -> Self {
        Self::new(label, MenuRowKind::Toggle { action, on })
    }

    fn choice(label: &str, action: MenuAction, selected: bool) -> Self {
        Self::new(label, MenuRowKind::Choice { action, selected })
    }

    /// Show `value` on the right of the row.
    fn with_value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    /// Leave the row visible but unpickable when `available` is false.
    fn available(mut self, available: bool) -> Self {
        self.enabled = available;
        self
    }

    /// Whether picking this row closes the menu: only the rows that open
    /// something else do.
    pub fn closes_menu(&self) -> bool {
        self.menu_action().is_some_and(MenuAction::opens_context)
    }

    /// The action this row carries, if it does anything itself.
    pub fn menu_action(&self) -> Option<&MenuAction> {
        match &self.kind {
            MenuRowKind::Action(a) => Some(a),
            MenuRowKind::Toggle { action, .. } | MenuRowKind::Choice { action, .. } => Some(action),
            MenuRowKind::Submenu(_) | MenuRowKind::Caption => None,
        }
    }

    /// Whether this row shows the state of a setting: one value of it, or
    /// whether it is on. Those rows carry a tick when the state holds, and a
    /// level holding any of them indents them all to keep the labels in line.
    pub fn marks_state(&self) -> bool {
        matches!(
            self.kind,
            MenuRowKind::Toggle { .. } | MenuRowKind::Choice { .. }
        )
    }

    /// Whether the state this row marks is the one in force.
    pub fn marked(&self) -> bool {
        matches!(
            self.kind,
            MenuRowKind::Toggle { on: true, .. } | MenuRowKind::Choice { selected: true, .. }
        )
    }

    /// Whether this row leads somewhere rather than doing something.
    pub fn is_submenu(&self) -> bool {
        matches!(self.kind, MenuRowKind::Submenu(_))
    }

    pub fn children(&self) -> Option<&[MenuRow]> {
        match &self.kind {
            MenuRowKind::Submenu(rows) => Some(rows),
            _ => None,
        }
    }
}

/// Where the menu is open to, and which row the cursor is on.
///
/// One structure drives both pointers and keys: the mouse moves the cursor by
/// hovering and the keys move it by stepping, and everything downstream --
/// what is drawn, what Return picks -- reads the same place. Levels are held
/// as the row index taken at each depth, so the open path survives the tree
/// being rebuilt under it (a device appearing on a port, a slot being
/// written) as long as the shape has not changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MenuNav {
    /// Row index chosen at each open level, outermost first. Empty means only
    /// the top level is open.
    path: Vec<usize>,
    /// Cursor position within the deepest open level. `None` before the
    /// keyboard or pointer has picked a row.
    cursor: Option<usize>,
}

impl MenuNav {
    /// The rows of the deepest open level, and the levels above it.
    pub fn levels<'a>(&self, root: &'a [MenuRow]) -> Vec<&'a [MenuRow]> {
        let mut levels = vec![root];
        let mut rows = root;
        for &i in &self.path {
            match rows.get(i).and_then(MenuRow::children) {
                Some(children) => {
                    levels.push(children);
                    rows = children;
                }
                None => break,
            }
        }
        levels
    }

    /// The rows the cursor is moving within.
    pub fn current<'a>(&self, root: &'a [MenuRow]) -> &'a [MenuRow] {
        self.levels(root).pop().unwrap_or(root)
    }

    pub fn depth(&self) -> usize {
        self.path.len()
    }

    /// The rows open at each level, outermost first.
    pub fn path(&self) -> &[usize] {
        &self.path
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    /// Which row is open at `depth`, so the drawing code can mark the parent
    /// of the level beside it.
    pub fn open_at(&self, depth: usize) -> Option<usize> {
        self.path.get(depth).copied()
    }

    /// Put the cursor on a row of the current level, as hovering does.
    pub fn point_at(&mut self, index: usize) {
        self.cursor = Some(index);
    }

    /// Step the cursor, skipping rows that cannot be picked and wrapping at
    /// both ends. Starting with no cursor, down lands on the first row and up
    /// on the last, so a menu just opened answers either key sensibly.
    /// Step the cursor, wrapping round the level.
    pub fn step(&mut self, root: &[MenuRow], forward: bool) {
        self.walk(root, forward, true);
    }

    /// Step the cursor without wrapping: at the end of the level it
    /// stays where it is and says so, which is how the caller knows the
    /// walk has run out of menu and belongs somewhere else.
    pub fn step_within(&mut self, root: &[MenuRow], forward: bool) -> bool {
        self.walk(root, forward, false)
    }

    fn walk(&mut self, root: &[MenuRow], forward: bool, wrap: bool) -> bool {
        let rows = self.current(root);
        if rows.is_empty() {
            self.cursor = None;
            return false;
        }
        let n = rows.len();
        let start = match self.cursor {
            Some(c) => c,
            None => {
                if forward {
                    n - 1
                } else {
                    0
                }
            }
        };
        for hop in 1..=n {
            let (i, wrapped) = if forward {
                (start + hop, start + hop >= n)
            } else {
                ((start + n - hop % n) % n, hop > start)
            };
            let i = i % n;
            if wrapped && !wrap {
                return false;
            }
            if rows[i].enabled {
                self.cursor = Some(i);
                return true;
            }
        }
        // Nothing on this level can be picked; leave the cursor alone rather
        // than parking it on a row that would refuse.
        false
    }

    /// Open the submenu under the cursor. Returns false when there is none,
    /// so the caller can treat Right on a leaf as "no move" rather than a
    /// selection.
    pub fn descend(&mut self, root: &[MenuRow]) -> bool {
        let Some(cursor) = self.cursor else {
            return false;
        };
        let rows = self.current(root);
        let Some(row) = rows.get(cursor) else {
            return false;
        };
        if !row.enabled || !row.is_submenu() {
            return false;
        }
        self.path.push(cursor);
        self.cursor = None;
        // Land on the first pickable row of the level just opened.
        self.step(root, true);
        true
    }

    /// Close the deepest level, putting the cursor back on the row that
    /// opened it. Returns false at the top level, where the caller closes the
    /// menu instead.
    pub fn ascend(&mut self) -> bool {
        match self.path.pop() {
            Some(parent) => {
                self.cursor = Some(parent);
                true
            }
            None => false,
        }
    }

    /// Open exactly `path`, cursor on its last row. Used by the pointer,
    /// which can enter a level without stepping through its parents.
    pub fn open_path(&mut self, path: Vec<usize>, cursor: Option<usize>) {
        self.path = path;
        self.cursor = cursor;
    }

    /// Forget any open submenu, as closing and reopening the menu does.
    pub fn reset(&mut self) {
        self.path.clear();
        self.cursor = None;
    }
}

/// The machine's state, as far as the menu needs to know it. Gathered once
/// when the menu opens so building the tree touches nothing live.
pub struct MenuState<'a> {
    /// Whether this is the player build's trimmed tree: no tools, no
    /// machine configuration, no recording or debug rows -- the settings an
    /// end user of a shipped game changes, plus Pause, Reset, and Quit.
    pub player: bool,
    /// Whether the player tree offers the quick save/load slots; some
    /// titles treat them as part of the game and some as cheating, so the
    /// game's manifest decides.
    pub player_save_states: bool,
    /// Whether emulation is paused, for the player tree's Pause toggle.
    pub paused: bool,
    /// The fitted freezer cartridge's name, when one is fitted: the Freeze
    /// row is offered greyed out without one.
    pub cartridge: Option<&'a str>,
    pub fullscreen: bool,
    pub status_bar_hidden: bool,
    /// What the status bar's floppy counter reads.
    pub track_display: TrackDisplay,
    /// Which monitor front the bezel pass is drawing, if any.
    pub bezel: BezelStyle,
    pub perf_overlay: bool,
    pub vsync: bool,
    pub warp: bool,
    pub warp_speed: WarpSpeed,
    /// Warp yields to real-time pacing for live input
    /// (`[emulation] warp_input_yield`).
    pub warp_input_yield: bool,
    pub rewind: bool,
    pub recording: bool,
    /// What Record Video writes (`[recording] video_format`).
    pub video_format: crate::config::VideoFormat,
    /// What Save Clip writes (`[recording] clip_format`).
    pub clip_format: crate::gifclip::ClipFormat,
    pub input_recording: bool,
    /// The video-slot card has outputs of its own (the Toaster's monitors),
    /// and whether its Program output is being recorded.
    pub card_outputs: bool,
    pub card_recording: bool,
    pub autofire_hz: u8,
    pub run_ahead_frames: u8,
    pub joystick_input_mode: JoystickInputMode,
    /// Host clipboard sharing is on (`[clipboard] share`).
    pub clipboard_share: bool,
    /// The clipboard unit is fitted, so the toggle can act: the guest
    /// bridge exists only when the machine was built with it.
    pub clipboard_available: bool,
    /// Whether the on-screen Amiga keyboard is up.
    pub keyboard_panel: bool,
    pub port_devices: [PortDevice; 2],
    /// Whether the machine has a PCMCIA slot (A600/A1200), and what is
    /// in it: the category is only offered on a machine with the slot. A
    /// card goes by the name of the file behind it, as the MT-32's ROMs do;
    /// an SRAM card with no file behind it by what it is.
    pub pcmcia_slot: bool,
    pub pcmcia_card: Option<String>,
    /// Whether the machine has a CD drive, whether a disc is in it, the
    /// host drive that disc is in (when it is a real one), and the host's
    /// CD/DVD drives: the CD Drive category is offered only on a machine
    /// with a drive, on a host with one to take discs from.
    pub cd_drive: bool,
    pub cd_disc: bool,
    pub cd_host_drive: Option<&'a str>,
    pub host_cd_drives: &'a [crate::cdrom::host::HostDrive],
    pub pixel_aspect: PixelAspect,
    pub overscan: Overscan,
    pub scaling: DisplayScaling,
    /// Whether the window presentation crops to the programmed display
    /// window ([display] autocrop).
    pub autocrop: bool,
    /// Where the TV presentation centres the picture, and whether the
    /// control applies (it is a TV-aperture nudge, so full overscan has
    /// nothing for it to move).
    pub tv_centre: TvCentre,
    pub tv_centre_applies: bool,
    pub shader: ShaderKind,
    /// How strongly the CRT pass is applied, 0.0 to 1.0.
    pub shader_strength: f32,
    /// Whether a custom shader file is configured. Without one the Custom
    /// row is shown but cannot be chosen.
    pub custom_shader_available: bool,
    pub tint: Tint,
    /// How large the menu itself is drawn.
    pub menu_scale: MenuScale,
    pub floppy_speed: u16,
    /// Whether any fitted bay serves from an image. Drive speed shapes how
    /// fast a track is served from one; a real drive's rate is the disk's own.
    pub floppy_speed_applies: bool,
    pub audio_filter: AudioFilterMode,
    /// The output in force, and every output the host offers.
    pub audio_output: AudioOutputChoice,
    pub audio_devices: &'a [String],
    /// MIDI ports, empty unless the serial port is in MIDI mode.
    pub midi_in: &'a str,
    pub midi_out: &'a str,
    pub midi_inputs: &'a [String],
    pub midi_outputs: &'a [String],
    /// Sampler, empty unless one is on the parallel port.
    /// Whether an MT-32 is compiled in at all, whether it is the chosen
    /// output, whether the unit is actually running (chosen and its ROM
    /// pair loaded), whether its own MIDI OUT is wired back to the
    /// machine, and whether its panel is up.
    pub mt32_available: bool,
    pub mt32_selected: bool,
    pub mt32_attached: bool,
    pub mt32_input: bool,
    pub mt32_panel: bool,
    pub mt32_lcd: crate::config::Mt32Lcd,
    /// The ROM images by file name, for the firmware read-out rows.
    pub mt32_control_rom: Option<String>,
    pub mt32_pcm_rom: Option<String>,
    /// Whether Coppersynth is compiled in at all, whether it is the
    /// selected output, whether its panel is up, and which MT-32 mode
    /// its options name.
    pub csynth_available: bool,
    pub csynth_attached: bool,
    pub csynth_panel: bool,
    pub csynth_mt32_mode: &'a str,
    /// Whether a soundfont other than the bundled default is loaded,
    /// which is what Reset has to undo.
    pub csynth_custom_font: bool,
    pub sampler_input: &'a str,
    pub sampler_inputs: &'a [String],
    pub sampler_gain: f32,
    /// When each save slot was written, `yyyy/mm/dd HH:MM`, or `None` when
    /// the slot is free.
    pub save_slots: &'a [Option<String>; SAVE_SLOTS],
}

/// Row pitch, the inset text keeps from each edge, the gap between a column
/// and its child, and the empty column the menu keeps beneath its rows until
/// a list is long enough to need it. Every one is multiplied by the menu
/// scale, so the whole menu grows together with the font.
pub const MENU_ROW_H: usize = 14;
pub const MENU_TEXT_INSET: usize = 8;
/// How far a child column sits over its parent. A hair of overlap, with
/// every column bevelled, reads as one stack of panels rather than a row of
/// separate boxes -- the same trick the desktop menus use.
pub const MENU_COL_OVERLAP: usize = 2;
pub const MENU_SLACK_H: usize = 28;

/// Numbered quick-save slots, matching the 1-10 keyboard shortcuts.
pub const SAVE_SLOTS: usize = 10;

/// A gain as the on-screen overlay spells it, so the menu and the overlay
/// agree.
fn gain_label(db: f32) -> String {
    if db.abs() < 0.05 {
        "0 dB".to_string()
    } else {
        format!("{db:+.0} dB")
    }
}

/// The centring as its category row shows it: quiet while the picture sits
/// where the aperture puts it, the two figures once it has been nudged.
fn tv_centre_label(centre: TvCentre) -> String {
    if centre == TvCentre::default() {
        "Centred".to_string()
    } else {
        format!("H {:+} V {:+}", centre.h, centre.v)
    }
}

/// How far one Stronger/Softer step moves the CRT shader's strength.
pub const SHADER_STRENGTH_STEP: f32 = 0.1;

/// Build the menu as it stands for this machine.
pub fn build(s: &MenuState) -> Vec<MenuRow> {
    if s.player {
        return player_build(s);
    }
    let mut rows = vec![
        MenuRow::action("Machine Configuration...", MenuAction::OpenMachineConfig),
        MenuRow::action("Debugger...", MenuAction::OpenDebugger),
        MenuRow::action(
            &format!("Freeze ({})", s.cartridge.unwrap_or("HRTMon")),
            MenuAction::FreezeCartridge,
        )
        .available(s.cartridge.is_some()),
        MenuRow::submenu("Emulation Settings", emulation_rows(s)),
        MenuRow::submenu("Audio Settings", audio_rows(s)),
        MenuRow::submenu("Video Settings", video_rows(s)),
        MenuRow::submenu("Input Settings", input_rows(s)),
        MenuRow::submenu("Warp Settings", warp_rows(s)),
    ];

    // A port with nothing on it has nothing to set, so it contributes no
    // category rather than one that opens onto an empty list. The MT-32
    // counts: a machine with no host MIDI devices can still play to it.
    if !s.midi_inputs.is_empty()
        || !s.midi_outputs.is_empty()
        || s.mt32_available
        || s.csynth_available
    {
        rows.push(MenuRow::submenu("Serial Port", serial_rows(s)));
    }
    if !s.sampler_inputs.is_empty() {
        rows.push(MenuRow::submenu("Parallel Port", parallel_rows(s)));
    }

    // Only a machine with the slot has anything to put in it. The floppy
    // and CD controls live on the status bar; the slot has no bar icon,
    // so its insert/eject sit here. No value on the row: a slot is empty
    // most of the time, and the list it opens says what is in it.
    if s.pcmcia_slot {
        rows.push(MenuRow::submenu("PCMCIA Card", pcmcia_rows(s)));
    }
    // Images go in from the status bar's CD button; a disc in one of the
    // host's own drives has no file to pick there, so the drives are here.
    if s.cd_drive && !s.host_cd_drives.is_empty() {
        rows.push(MenuRow::submenu("CD Drive", cd_rows(s)));
    }

    rows.extend([
        MenuRow::submenu("Recording", recording_rows(s)),
        MenuRow::submenu("Save State", save_state_rows(s)),
        MenuRow::action("Load Kickstart ROM...", MenuAction::LoadRom),
        MenuRow::action("Keyboard Shortcuts...", MenuAction::OpenShortcuts),
        MenuRow::action("About...", MenuAction::OpenAbout),
        // Last, under everything else: a pad or keyboard walking the
        // list reaches it on purpose, and walking off the foot of the
        // menu closes the menu rather than landing on it.
        MenuRow::action("Quit", MenuAction::Quit),
    ]);
    rows
}

/// The player build's tree: what an end user of a shipped game changes.
/// Everything here reuses the full build's section builders where the
/// section is already end-user shaped; what is dropped -- tools, machine
/// configuration, warp, recording, ROM loading -- is dropped by never being
/// offered, so no other code changes.
fn player_build(s: &MenuState) -> Vec<MenuRow> {
    let mut rows = vec![
        MenuRow::submenu("Video Settings", player_video_rows(s)),
        MenuRow::submenu("Audio Settings", audio_rows(s)),
        MenuRow::submenu("Input Settings", input_rows(s)),
        MenuRow::toggle("Pause", MenuAction::TogglePause, s.paused),
        MenuRow::action("Reset", MenuAction::ResetMachine),
    ];
    if s.player_save_states {
        rows.push(MenuRow::submenu(
            "Save State",
            vec![
                MenuRow::submenu("Quick Save", quick_slot_rows(s, true)),
                MenuRow::submenu("Quick Load", quick_slot_rows(s, false)),
            ],
        ));
    }
    rows.extend([
        MenuRow::action("About...", MenuAction::OpenAbout),
        MenuRow::action("Quit", MenuAction::Quit),
    ]);
    rows
}

fn audio_rows(s: &MenuState) -> Vec<MenuRow> {
    let mut outputs = vec![MenuRow::choice(
        "Default",
        MenuAction::SetAudioOutput(AudioOutputChoice::Default),
        s.audio_output == AudioOutputChoice::Default,
    )];
    for name in s.audio_devices {
        outputs.push(MenuRow::choice(
            name,
            MenuAction::SetAudioOutput(AudioOutputChoice::Named(name.clone())),
            s.audio_output == AudioOutputChoice::Named(name.clone()),
        ));
    }
    outputs.push(MenuRow::choice(
        "Disabled",
        MenuAction::SetAudioOutput(AudioOutputChoice::Disabled),
        s.audio_output == AudioOutputChoice::Disabled,
    ));

    let filters = [
        AudioFilterMode::Auto,
        AudioFilterMode::On,
        AudioFilterMode::Off,
    ]
    .into_iter()
    .map(|mode| {
        MenuRow::choice(
            mode.menu_label(),
            MenuAction::SetAudioFilter(mode),
            s.audio_filter == mode,
        )
    })
    .collect();

    vec![
        MenuRow::submenu("Audio Output", outputs),
        MenuRow::submenu("Audio Filter", filters),
    ]
}

fn aspect_rows(s: &MenuState) -> Vec<MenuRow> {
    [
        ("TV (4:3)", PixelAspect::Tv),
        ("Square", PixelAspect::Square),
    ]
    .into_iter()
    .map(|(label, a)| MenuRow::choice(label, MenuAction::SetPixelAspect(a), s.pixel_aspect == a))
    .collect()
}

fn scaling_rows(s: &MenuState) -> Vec<MenuRow> {
    DisplayScaling::MENU_ORDER
        .iter()
        .map(|m| {
            MenuRow::choice(
                m.label(),
                MenuAction::SetDisplayScaling(*m),
                s.scaling == *m,
            )
        })
        .collect()
}

fn shader_rows(s: &MenuState) -> Vec<MenuRow> {
    // Custom is listed whether or not a shader file is configured. Greyed,
    // it says the feature is there and wants a file; absent, it says nothing.
    ShaderKind::MENU_ORDER
        .iter()
        .map(|k| {
            MenuRow::choice(k.menu_label(), MenuAction::SetShader(*k), s.shader == *k)
                .available(*k != ShaderKind::Custom || s.custom_shader_available)
        })
        .collect()
}

/// The strength steps, like the centring's, are nudged rather than picked:
/// the rows leave the menu up, and each stops at its end of the knob's
/// travel. Offered as a category with the value on it, greyed while no
/// shader pass runs.
fn shader_strength_row(s: &MenuState) -> MenuRow {
    let steps = vec![
        MenuRow::action("Stronger", MenuAction::StepShaderStrength(1))
            .available(s.shader_strength < 1.0),
        MenuRow::action("Softer", MenuAction::StepShaderStrength(-1))
            .available(s.shader_strength > 0.0),
    ];
    MenuRow::submenu("Shader Strength", steps)
        .with_value(format!("{:.0}%", s.shader_strength * 100.0))
        .available(s.shader != ShaderKind::None)
}

fn tint_rows(s: &MenuState) -> Vec<MenuRow> {
    Tint::MENU_ORDER
        .iter()
        .map(|t| MenuRow::choice(t.menu_label(), MenuAction::SetTint(*t), s.tint == *t))
        .collect()
}

fn bezel_rows(s: &MenuState) -> Vec<MenuRow> {
    BezelStyle::MENU_ORDER
        .iter()
        .map(|b| MenuRow::choice(b.menu_label(), MenuAction::SetBezel(*b), s.bezel == *b))
        .collect()
}

fn centring_rows(s: &MenuState) -> Vec<MenuRow> {
    // The centring steps, like the sampler gain's, are nudged rather than
    // picked: the rows leave the menu up, and each stops at its end of the
    // knob's travel.
    vec![
        MenuRow::action("Picture Left", MenuAction::StepTvCentre(-1, 0))
            .available(s.tv_centre.h > -TV_H_CENTRE_RANGE),
        MenuRow::action("Picture Right", MenuAction::StepTvCentre(1, 0))
            .available(s.tv_centre.h < TV_H_CENTRE_RANGE),
        MenuRow::action("Picture Up", MenuAction::StepTvCentre(0, -1))
            .available(s.tv_centre.v > -TV_V_CENTRE_RANGE),
        MenuRow::action("Picture Down", MenuAction::StepTvCentre(0, 1))
            .available(s.tv_centre.v < TV_V_CENTRE_RANGE),
        MenuRow::action("Reset", MenuAction::ResetTvCentre)
            .available(s.tv_centre != TvCentre::default()),
    ]
}

/// The floppy counter's readout; greyed with the status bar hidden, where
/// there is no counter to change.
fn track_display_row(s: &MenuState) -> MenuRow {
    MenuRow::submenu(
        "Track Display",
        TrackDisplay::MENU_ORDER
            .iter()
            .map(|m| {
                MenuRow::choice(
                    m.menu_label(),
                    MenuAction::SetTrackDisplay(*m),
                    s.track_display == *m,
                )
            })
            .collect(),
    )
    .available(!s.status_bar_hidden)
}

fn menu_size_rows(s: &MenuState) -> Vec<MenuRow> {
    MenuScale::MENU_ORDER
        .iter()
        .map(|m| MenuRow::choice(m.label(), MenuAction::SetMenuScale(*m), s.menu_scale == *m))
        .collect()
}

/// A TV-aperture control: greyed under full overscan, which presents the
/// whole raster and leaves the knob nothing to move.
fn centring_row(s: &MenuState) -> MenuRow {
    MenuRow::submenu("Screen Centring", centring_rows(s))
        .with_value(tv_centre_label(s.tv_centre))
        .available(s.tv_centre_applies)
}

fn framing_row(s: &MenuState) -> MenuRow {
    MenuRow::submenu(
        "Framing",
        Overscan::ALL
            .into_iter()
            .map(|mode| {
                MenuRow::choice(
                    mode.label(),
                    MenuAction::SetOverscan(mode),
                    s.overscan == mode,
                )
            })
            .collect(),
    )
}

fn video_rows(s: &MenuState) -> Vec<MenuRow> {
    vec![
        MenuRow::submenu("Menu Size", menu_size_rows(s)).with_value(s.menu_scale.label()),
        MenuRow::submenu("Pixel Aspect", aspect_rows(s)),
        framing_row(s),
        MenuRow::submenu("Scaling", scaling_rows(s)),
        MenuRow::toggle("Autocrop", MenuAction::ToggleAutocrop, s.autocrop),
        centring_row(s),
        MenuRow::submenu("CRT Shader", shader_rows(s)),
        shader_strength_row(s),
        MenuRow::submenu("Screen Tint", tint_rows(s)),
        MenuRow::toggle("Fullscreen", MenuAction::ToggleFullscreen, s.fullscreen),
        MenuRow::toggle(
            "Status Bar",
            MenuAction::ToggleStatusBar,
            !s.status_bar_hidden,
        ),
        track_display_row(s),
        // No value on the row: the tick in the child list already says
        // which front is on, and naming it here widens every row in the
        // category to fit the longest style name.
        MenuRow::submenu("Monitor Bezel", bezel_rows(s)),
        MenuRow::toggle("Performance", MenuAction::TogglePerfOverlay, s.perf_overlay),
        MenuRow::toggle("VSync", MenuAction::ToggleVsync, s.vsync),
    ]
}

/// The player build's video section: the full build's minus the rows a
/// shipped game does not surface (the status bar is permanently hidden and
/// the performance overlay is a diagnostic).
fn player_video_rows(s: &MenuState) -> Vec<MenuRow> {
    vec![
        MenuRow::submenu("Menu Size", menu_size_rows(s)).with_value(s.menu_scale.label()),
        MenuRow::submenu("Pixel Aspect", aspect_rows(s)),
        framing_row(s),
        MenuRow::submenu("Scaling", scaling_rows(s)),
        MenuRow::toggle("Autocrop", MenuAction::ToggleAutocrop, s.autocrop),
        centring_row(s),
        MenuRow::submenu("CRT Shader", shader_rows(s)),
        shader_strength_row(s),
        MenuRow::submenu("Screen Tint", tint_rows(s)),
        MenuRow::toggle("Fullscreen", MenuAction::ToggleFullscreen, s.fullscreen),
        MenuRow::toggle("VSync", MenuAction::ToggleVsync, s.vsync),
        MenuRow::submenu("Monitor Bezel", bezel_rows(s)),
    ]
}

fn input_rows(s: &MenuState) -> Vec<MenuRow> {
    const DEVICES: [PortDevice; 7] = [
        PortDevice::Mouse,
        // A mouse a gamepad can move as well as the hand on the desk,
        // offered on port 1 alone: that is where a mouse belongs.
        PortDevice::GamepadMouse,
        PortDevice::Joystick,
        PortDevice::Cd32Pad,
        PortDevice::Analogue,
        PortDevice::LightPen,
        PortDevice::None,
    ];
    let port = |n: usize| -> Vec<MenuRow> {
        DEVICES
            .iter()
            .filter(|d| n == 0 || **d != PortDevice::GamepadMouse)
            .map(|d| {
                MenuRow::choice(
                    d.menu_label(),
                    MenuAction::SetPortDevice(n, *d),
                    s.port_devices[n] == *d,
                )
            })
            .collect()
    };

    let joystick = [JoystickInputMode::Gamepad, JoystickInputMode::Keyboard]
        .into_iter()
        .map(|m| {
            MenuRow::choice(
                m.menu_label(),
                MenuAction::SetJoystickInput(m),
                s.joystick_input_mode == m,
            )
        })
        .collect();

    let autofire = crate::config::AUTOFIRE_RATES
        .iter()
        .map(|hz| {
            MenuRow::choice(
                &crate::config::autofire_label(*hz),
                MenuAction::SetAutofire(*hz),
                s.autofire_hz == *hz,
            )
        })
        .collect();

    vec![
        MenuRow::submenu("Port 1 Device", port(0)),
        MenuRow::submenu("Port 2 Device", port(1)),
        MenuRow::submenu("Joystick Input", joystick),
        MenuRow::submenu("Autofire", autofire),
        // An Amiga keyboard drawn under the display, for the keys a host
        // keyboard has no equivalent of and for driving a session by mouse.
        MenuRow::toggle(
            "On-Screen Keyboard",
            MenuAction::ToggleKeyboardPanel,
            s.keyboard_panel,
        ),
        // The clipboard typed into the machine, key by key, for text a
        // guest has no other way to receive.
        MenuRow::action("Paste as Keystrokes", MenuAction::PasteKeystrokes),
        // Host <-> guest clipboard text, both ways. Greyed when the machine
        // was built without the clipboard unit: the guest-side bridge is
        // part of the services board's boot, not something to add later.
        MenuRow::toggle(
            "Share Clipboard",
            MenuAction::ToggleClipboard,
            s.clipboard_share,
        )
        .available(s.clipboard_available),
        MenuRow::action("Calibrate Gamepad...", MenuAction::OpenCalibration),
        MenuRow::action("Input Mapping...", MenuAction::OpenInputMapping),
    ]
}

fn serial_rows(s: &MenuState) -> Vec<MenuRow> {
    let mut rows = Vec::new();
    // The MT-32 joins the sources only while it is the destination: it has
    // no keyboard, and what it sends is an answer to what it was sent. That
    // is also the wiring an editor or librarian on the Amiga needs.
    if !s.midi_inputs.is_empty() || s.mt32_attached {
        // None heads the list: an interface with nothing plugged into that
        // socket, which is how a real one spends most of its life.
        let mut inputs = vec![MenuRow::choice(
            "None",
            MenuAction::SetMidiInput(None),
            s.midi_in == "None",
        )];
        inputs.extend(s.midi_inputs.iter().map(|n| {
            MenuRow::choice(n, MenuAction::SetMidiInput(Some(n.clone())), s.midi_in == n)
        }));
        if s.mt32_attached {
            inputs.push(MenuRow::choice(
                MT32_LABEL,
                MenuAction::SetMidiInput(Some(MT32_ENDPOINT.to_string())),
                s.mt32_input,
            ));
        }
        rows.push(MenuRow::submenu("MIDI In", inputs));
    }
    // The MT-32 is one of the outputs whenever it is compiled in -- a
    // machine with no host MIDI devices and no ROMs yet can still choose
    // it, and the submenu below is where the ROMs then come from.
    if !s.midi_outputs.is_empty() || s.mt32_available || s.csynth_available {
        let mut outputs = vec![MenuRow::choice(
            "None",
            MenuAction::SetMidiOutput(None),
            s.midi_out == "None",
        )];
        outputs.extend(s.midi_outputs.iter().map(|n| {
            MenuRow::choice(
                n,
                MenuAction::SetMidiOutput(Some(n.clone())),
                s.midi_out == n,
            )
        }));
        if s.mt32_available {
            outputs.push(MenuRow::choice(
                MT32_LABEL,
                MenuAction::SetMidiOutput(Some(MT32_ENDPOINT.to_string())),
                s.mt32_selected,
            ));
        }
        // Coppersynth needs no hardware and no configuration, so it is
        // always on offer.
        if s.csynth_available {
            outputs.push(MenuRow::choice(
                CSYNTH_LABEL,
                MenuAction::SetMidiOutput(Some(crate::config::MIDI_OUT_CSYNTH.to_string())),
                s.csynth_attached,
            ));
        }
        rows.push(MenuRow::submenu("MIDI Out", outputs));
    }
    // The synth's own settings, once it is the device chosen -- chosen
    // rather than running, because the firmware rows below are how a
    // unit with no ROMs yet becomes one that runs.
    if s.mt32_selected {
        let displays = crate::config::Mt32Lcd::MENU_ORDER
            .iter()
            .map(|d| MenuRow::choice(d.menu_label(), MenuAction::SetMt32Lcd(*d), s.mt32_lcd == *d))
            .collect();
        // A firmware slot: what is loaded (or a dimmed None), then the
        // way to load something else.
        let rom_rows = |name: &Option<String>, load: MenuAction| {
            let named = match name {
                Some(n) => MenuRow::caption(n),
                None => MenuRow::action("None", load.clone()).available(false),
            };
            vec![named, MenuRow::action("Load...", load)]
        };
        rows.push(MenuRow::submenu(
            MT32_LABEL,
            vec![
                MenuRow::toggle("Front Panel", MenuAction::ToggleMt32Panel, s.mt32_panel),
                // The display is the panel's, so it is offered with it.
                // No value on the row: the list it opens marks the one in
                // force, which is the same answer said once.
                MenuRow::submenu("Display", displays).available(s.mt32_panel),
                MenuRow::submenu(
                    "Control ROM",
                    rom_rows(&s.mt32_control_rom, MenuAction::LoadMt32ControlRom),
                ),
                MenuRow::submenu(
                    "PCM ROM",
                    rom_rows(&s.mt32_pcm_rom, MenuAction::LoadMt32PcmRom),
                ),
            ],
        ));
    }
    // Coppersynth's own settings, likewise: the main functions for
    // anyone who does not want the front panel up.
    if s.csynth_attached {
        let modes = ["Auto", "On", "Off"]
            .iter()
            .map(|label| {
                let value = label.to_ascii_lowercase();
                let selected = s.csynth_mt32_mode.eq_ignore_ascii_case(&value);
                let value: &'static str = match *label {
                    "On" => "on",
                    "Off" => "off",
                    _ => "auto",
                };
                MenuRow::choice(label, MenuAction::SetCsynthMt32Mode(value), selected)
            })
            .collect();
        rows.push(MenuRow::submenu(
            CSYNTH_LABEL,
            vec![
                MenuRow::toggle("Front Panel", MenuAction::ToggleCsynthPanel, s.csynth_panel),
                MenuRow::submenu(
                    "SoundFont",
                    vec![
                        MenuRow::action("Load...", MenuAction::LoadCsynthSoundfont),
                        // Nothing to undo while the default is in force.
                        MenuRow::action("Reset", MenuAction::ResetCsynthSoundfont)
                            .available(s.csynth_custom_font),
                    ],
                ),
                MenuRow::submenu("MT-32 Mode", modes),
            ],
        ));
    }
    rows
}

/// What the synth is called in the menu.
const CSYNTH_LABEL: &str = "Coppersynth";

/// What the MT-32 output is called in the menu, and the endpoint name that
/// selects it.
const MT32_LABEL: &str = "MT-32";
const MT32_ENDPOINT: &str = crate::config::MIDI_OUT_MT32;

fn parallel_rows(s: &MenuState) -> Vec<MenuRow> {
    vec![
        MenuRow::submenu(
            "Sampler Input",
            s.sampler_inputs
                .iter()
                .map(|n| {
                    MenuRow::choice(
                        n,
                        MenuAction::SetSamplerInput(n.clone()),
                        s.sampler_input == n,
                    )
                })
                .collect(),
        ),
        // A gain has too many steps to list, and is usually nudged rather
        // than picked: the row carries the figure and opens onto the two
        // steps, which leave the menu up so it can be nudged again.
        MenuRow::submenu(
            "Sampler Gain",
            vec![
                MenuRow::action("Increase", MenuAction::StepSamplerGain(1))
                    .available(s.sampler_gain < crate::sampler::MAX_SAMPLER_GAIN_DB),
                MenuRow::action("Decrease", MenuAction::StepSamplerGain(-1))
                    .available(s.sampler_gain > crate::sampler::MIN_SAMPLER_GAIN_DB),
            ],
        )
        .with_value(gain_label(s.sampler_gain)),
    ]
}

/// The slot, in the shape of the MT-32's firmware slots: what is in it (or
/// a dimmed None), then the ways to change that.
fn pcmcia_rows(s: &MenuState) -> Vec<MenuRow> {
    let insert = MenuRow::action("Insert CF Card Image...", MenuAction::InsertPcmciaCard);
    let eject = MenuRow::action("Eject Card", MenuAction::EjectPcmciaCard)
        .available(s.pcmcia_card.is_some());
    // A level is as wide as its widest row, so an image with a long name
    // would stretch the whole list. The name is cut to the width the two
    // rows under it already give the level.
    let room = insert
        .label
        .chars()
        .count()
        .max(eject.label.chars().count());
    let card = match &s.pcmcia_card {
        Some(name) => MenuRow::caption(&clip_label(name, room)),
        None => MenuRow::action("None", MenuAction::InsertPcmciaCard).available(false),
    };
    vec![card, insert, eject]
}

/// The host's CD/DVD drives, each marked when its disc is the one in the
/// machine, then Eject. A drive with no disc in it (or, on macOS, no name
/// until one goes in) is shown but cannot be picked.
fn cd_rows(s: &MenuState) -> Vec<MenuRow> {
    let mut rows: Vec<MenuRow> = s
        .host_cd_drives
        .iter()
        .map(|drive| {
            let name = drive.name.as_deref().unwrap_or("-");
            let label = clip_label(&format!("{name}  {}", drive.label()), 40);
            let selected = drive.name.is_some() && drive.name.as_deref() == s.cd_host_drive;
            MenuRow::choice(&label, MenuAction::InsertHostCd(name.to_string()), selected)
                .available(drive.name.is_some() && drive.disc != Some(false))
        })
        .collect();
    rows.push(MenuRow::action("Eject Disc", MenuAction::EjectCd).available(s.cd_disc));
    rows
}

/// `label` cut to `room` characters, the last of them a `~` when anything
/// was lost -- the mark the launcher's path rows use for the same thing.
fn clip_label(label: &str, room: usize) -> String {
    if label.chars().count() <= room {
        return label.to_string();
    }
    let kept: String = label.chars().take(room.saturating_sub(1)).collect();
    format!("{kept}~")
}

fn emulation_rows(s: &MenuState) -> Vec<MenuRow> {
    let speeds = std::iter::once(crate::floppy::SPEED_TURBO)
        .chain(crate::floppy::SUPPORTED_SPEED_PERCENTS)
        .map(|p| {
            MenuRow::choice(
                &crate::floppy::speed_label(p),
                MenuAction::SetFloppySpeed(p),
                s.floppy_speed == p,
            )
        })
        .collect();
    vec![
        MenuRow::submenu("Floppy Speed", speeds).available(s.floppy_speed_applies),
        MenuRow::toggle("Rewind", MenuAction::ToggleRewind, s.rewind),
        MenuRow::submenu("Run Ahead", run_ahead_rows(s)),
    ]
}

/// Run-ahead levels offered by the menu; 0 is off. Mirrors
/// `RUN_AHEAD_MAX_FRAMES` from the config.
fn run_ahead_rows(s: &MenuState) -> Vec<MenuRow> {
    let label = |n: u8| {
        if n == 0 {
            "Off".to_string()
        } else if n == 1 {
            "1 frame".to_string()
        } else {
            format!("{n} frames")
        }
    };
    (0..=crate::config::RUN_AHEAD_MAX_FRAMES)
        .map(|n| {
            MenuRow::choice(
                &label(n),
                MenuAction::SetRunAhead(n),
                s.run_ahead_frames == n,
            )
        })
        .collect()
}

fn warp_rows(s: &MenuState) -> Vec<MenuRow> {
    let limits = WarpSpeed::MENU_ORDER
        .iter()
        .map(|w| MenuRow::choice(w.label(), MenuAction::SetWarpLimit(*w), s.warp_speed == *w))
        .collect();
    vec![
        MenuRow::toggle("Warp Speed", MenuAction::ToggleWarp, s.warp),
        MenuRow::submenu("Warp Limit", limits),
        MenuRow::toggle(
            "Yield to Input",
            MenuAction::ToggleWarpInputYield,
            s.warp_input_yield,
        ),
    ]
}

fn recording_rows(s: &MenuState) -> Vec<MenuRow> {
    let mut rows = Vec::new();
    if s.card_outputs {
        rows.push(MenuRow::action(
            if s.card_recording {
                "Stop Toaster Program Recording"
            } else {
                "Record Toaster Program"
            },
            MenuAction::ToggleCardRecord,
        ));
        rows.push(MenuRow::action(
            "Show Toaster Monitors",
            MenuAction::ShowCardMonitors,
        ));
    }
    let formats = crate::config::VideoFormat::MENU_ORDER
        .iter()
        .map(|f| {
            MenuRow::choice(
                f.menu_label(),
                MenuAction::SetVideoFormat(*f),
                s.video_format == *f,
            )
        })
        .collect();
    let clip_formats = crate::gifclip::ClipFormat::MENU_ORDER
        .iter()
        .map(|f| {
            MenuRow::choice(
                f.menu_label(),
                MenuAction::SetClipFormat(*f),
                s.clip_format == *f,
            )
        })
        .collect();
    rows.extend(vec![
        MenuRow::action(
            if s.recording {
                "Stop Video Recording"
            } else {
                "Record Video"
            },
            MenuAction::ToggleRecord,
        ),
        MenuRow::submenu("Video Format", formats).with_value(s.video_format.short_label()),
        MenuRow::action(
            if s.input_recording {
                "Stop Input Recording"
            } else {
                "Record Input"
            },
            MenuAction::ToggleRecordInput,
        ),
        MenuRow::action(
            match s.clip_format {
                crate::gifclip::ClipFormat::Gif => "Save Clip as GIF",
                crate::gifclip::ClipFormat::Apng => "Save Clip as APNG",
            },
            MenuAction::SaveClip,
        ),
        MenuRow::submenu("Clip Format", clip_formats).with_value(s.clip_format.short_label()),
        MenuRow::action(
            "Save Native Screenshot (1:1)",
            MenuAction::SaveNativeScreenshot,
        ),
    ]);
    rows
}

/// The numbered slots, for either direction. A slot names what is in it,
/// so a save that would overwrite something says so before it is chosen
/// rather than after.
fn quick_slot_rows(s: &MenuState, save: bool) -> Vec<MenuRow> {
    let caption = if save { "Quick Save" } else { "Quick Load" };
    std::iter::once(MenuRow::caption(caption))
        .chain((0..SAVE_SLOTS).map(|i| {
            let held = s.save_slots[i].as_deref().unwrap_or("empty");
            let label = format!("{}: {held}", i + 1);
            let action = if save {
                MenuAction::QuickSave(i)
            } else {
                MenuAction::QuickLoad(i)
            };
            MenuRow::action(&label, action)
        }))
        .collect()
}

fn save_state_rows(s: &MenuState) -> Vec<MenuRow> {
    vec![
        MenuRow::submenu("Quick Save", quick_slot_rows(s, true)),
        MenuRow::submenu("Quick Load", quick_slot_rows(s, false)),
        MenuRow::action("Save State...", MenuAction::SaveState),
        MenuRow::action("Load State...", MenuAction::LoadState),
    ]
}

/// Geometry for the open menu: one column per open level, laid out from the
/// hamburger button upward.
///
/// The panel palette is drawn at the launcher's own text scale, which is
/// small enough that a column of a dozen rows costs little height -- so the
/// menu is anchored at the bottom, grows upward, and keeps a margin of empty
/// column beneath the rows until a list is long enough to need it.
pub mod layout {
    use super::{MenuRow, MENU_COL_OVERLAP, MENU_ROW_H, MENU_SLACK_H, MENU_TEXT_INSET};
    use crate::video::font;

    /// One open level's column.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Column {
        pub x: usize,
        pub y: usize,
        pub w: usize,
        pub h: usize,
        /// Rows drawn in this column. Fewer than the level holds when it has
        /// been trimmed to fit the display.
        pub visible: usize,
        /// Index of the first drawn row.
        pub first: usize,
        /// Row pitch at the scale this column was laid out for.
        pub row_h: usize,
    }

    impl Column {
        /// The rect of the `n`-th drawn row.
        pub fn row_rect(&self, n: usize) -> (usize, usize, usize, usize) {
            (self.x, self.y + n * self.row_h, self.w, self.row_h)
        }

        /// A shared bevel is fine, but opening over the parent's controls
        /// changes what a click means without the pointer having moved.
        pub fn beside(&self, parent: &Self) -> bool {
            let overlap = (self.x + self.w)
                .min(parent.x + parent.w)
                .saturating_sub(self.x.max(parent.x));
            overlap <= MENU_COL_OVERLAP * (self.row_h / MENU_ROW_H)
        }

        /// Project the movement from the open parent row to our near
        /// edge. Stay inside the triangle between the origin and the two
        /// corners, allowing for one pixel of rounding at the edge.
        pub fn approaching(&self, from: (i32, i32), to: (i32, i32)) -> bool {
            let left = self.x as i32;
            let right = (self.x + self.w) as i32;
            let (distance, progress) = if from.0 < left {
                (left - from.0, to.0 - from.0)
            } else if from.0 >= right {
                (from.0 - right + 1, from.0 - to.0)
            } else {
                return false;
            };
            // A one-pixel wobble while walking the parent is not a turn.
            if progress < 2 || progress > distance {
                return false;
            }
            let top = self.y as i32 - 1;
            let bottom = (self.y + self.h) as i32;
            let rise = (to.1 - from.1) * distance;
            (top - from.1) * progress <= rise && rise <= (bottom - from.1) * progress
        }

        /// Which drawn row, if any, contains `(px, py)`.
        pub fn row_at(&self, px: usize, py: usize) -> Option<usize> {
            if px < self.x || px >= self.x + self.w || py < self.y {
                return None;
            }
            let n = (py - self.y) / self.row_h;
            (n < self.visible).then_some(self.first + n)
        }
    }

    /// The width a level needs: its widest row, plus room for the value and
    /// the submenu marker, within the inset either side.
    fn column_width(rows: &[MenuRow], px: usize) -> usize {
        let widest = rows
            .iter()
            .map(|r| {
                let value = r.value.as_ref().map_or(0, |v| v.chars().count() + 2);
                let marker = usize::from(r.is_submenu()) * 2;
                r.label.chars().count() + value + marker
            })
            .max()
            .unwrap_or(0);
        // A tick sits before the label on a level that marks one, so every
        // row on it is indented to keep the labels in a line.
        let tick = usize::from(rows.iter().any(super::MenuRow::marks_state)) * 2;
        (2 * MENU_TEXT_INSET + (widest + tick) * font::GLYPH_W) * px
    }

    /// Lay the open levels out, innermost last.
    ///
    /// `anchor_right` is where the first column's right edge sits (the
    /// hamburger button's right edge), `bottom` the display height the menu
    /// is anchored to, `opened_at` the row of each level that opened the one
    /// after it, so a child can start beside the row it belongs to, and `px`
    /// the menu scale every length is multiplied by.
    pub fn columns(
        levels: &[&[MenuRow]],
        opened_at: &[Option<usize>],
        anchor_right: usize,
        bottom: usize,
        px: usize,
    ) -> Vec<Column> {
        let px = px.max(1);
        let (row_h, overlap, slack_h) = (MENU_ROW_H * px, MENU_COL_OVERLAP * px, MENU_SLACK_H * px);
        let mut out: Vec<Column> = Vec::with_capacity(levels.len());
        for (depth, rows) in levels.iter().enumerate() {
            let w = column_width(rows, px);
            // The first column hangs from the button. Each child sits to the
            // right of its parent, overlapping it by a hair, and falls back
            // to the parent's left when the display runs out.
            let x = match out.last() {
                None => anchor_right.saturating_sub(w),
                Some(prev) => {
                    let right = (prev.x + prev.w).saturating_sub(overlap);
                    if right + w <= super::super::FB_WIDTH {
                        right
                    } else if let Some(left) = (prev.x + overlap).checked_sub(w) {
                        left
                    } else {
                        // Neither side has the room. Sit against the display
                        // edge rather than sliding back across the parent:
                        // the eye keeps travelling the way it set off, and
                        // less of the level behind is buried.
                        super::super::FB_WIDTH.saturating_sub(w)
                    }
                }
            };
            // The menu meets the status bar: its slack is empty panel below
            // the last row, not a gap under the panel. A level long enough to
            // need that room gives it up, and one longer still is trimmed.
            let wanted = rows.len() * row_h;
            let slack = if depth == 0 && wanted + slack_h <= bottom {
                slack_h
            } else {
                0
            };
            let room = bottom.saturating_sub(slack);
            let (visible, rows_h) = if wanted <= room {
                (rows.len(), wanted)
            } else {
                let fits = room / row_h;
                (fits, fits * row_h)
            };
            let h = rows_h + slack;
            // A child starts level with the row that opened it, so the eye
            // follows the row across rather than dropping back to a shared
            // edge. It slides up when that would push it off the bottom.
            let y = match (
                out.last(),
                opened_at.get(depth.wrapping_sub(1)).copied().flatten(),
            ) {
                (Some(prev), Some(parent_row)) => {
                    let (_, row_y, _, _) = prev.row_rect(parent_row.saturating_sub(prev.first));
                    row_y.min(bottom.saturating_sub(h))
                }
                _ => bottom.saturating_sub(h),
            };
            out.push(Column {
                x,
                y,
                w,
                h,
                visible,
                first: rows.len().saturating_sub(visible),
                row_h,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_slots() -> [Option<String>; SAVE_SLOTS] {
        std::array::from_fn(|_| None)
    }

    fn state<'a>(
        audio: &'a [String],
        midi_in: &'a [String],
        midi_out: &'a [String],
        sampler: &'a [String],
        slots: &'a [Option<String>; SAVE_SLOTS],
    ) -> MenuState<'a> {
        MenuState {
            player: false,
            player_save_states: false,
            paused: false,
            cartridge: None,
            fullscreen: false,
            status_bar_hidden: false,
            track_display: TrackDisplay::Track,
            bezel: BezelStyle::None,
            perf_overlay: false,
            vsync: true,
            warp: false,
            warp_speed: WarpSpeed::Max,
            warp_input_yield: true,
            rewind: false,
            recording: false,
            video_format: crate::config::VideoFormat::Avi,
            clip_format: crate::gifclip::ClipFormat::Gif,
            input_recording: false,
            card_outputs: false,
            card_recording: false,
            autofire_hz: 0,
            clipboard_share: false,
            clipboard_available: false,
            run_ahead_frames: 0,
            joystick_input_mode: JoystickInputMode::Gamepad,
            keyboard_panel: false,
            port_devices: [PortDevice::Mouse, PortDevice::Joystick],
            pcmcia_slot: false,
            pcmcia_card: None,
            cd_drive: false,
            cd_disc: false,
            cd_host_drive: None,
            host_cd_drives: &[],
            pixel_aspect: PixelAspect::Tv,
            overscan: Overscan::Tv,
            scaling: DisplayScaling::Smooth,
            autocrop: false,
            tv_centre: TvCentre::default(),
            tv_centre_applies: true,
            shader: ShaderKind::None,
            shader_strength: 1.0,
            custom_shader_available: false,
            tint: Tint::None,
            menu_scale: MenuScale::Normal,
            floppy_speed: 100,
            floppy_speed_applies: true,
            audio_filter: AudioFilterMode::Auto,
            audio_output: AudioOutputChoice::Default,
            audio_devices: audio,
            midi_in: "",
            midi_out: "",
            midi_inputs: midi_in,
            midi_outputs: midi_out,
            mt32_available: false,
            mt32_selected: false,
            mt32_attached: false,
            mt32_input: false,
            mt32_panel: false,
            mt32_control_rom: None,
            mt32_pcm_rom: None,
            csynth_available: false,
            csynth_attached: false,
            csynth_panel: false,
            csynth_mt32_mode: "auto",
            csynth_custom_font: false,
            mt32_lcd: crate::config::Mt32Lcd::Oled,
            sampler_input: "",
            sampler_inputs: sampler,
            sampler_gain: 0.0,
            save_slots: slots,
        }
    }

    fn find<'a>(rows: &'a [MenuRow], label: &str) -> Option<&'a MenuRow> {
        rows.iter().find(|r| r.label == label)
    }

    /// Recording offers both video formats, the one in force marked and
    /// named on the row, and picking one leaves the menu up.
    #[test]
    fn recording_offers_the_video_format() {
        use crate::config::VideoFormat;
        let slots = empty_slots();
        let none: [String; 0] = [];
        for format in VideoFormat::MENU_ORDER {
            let mut s = state(&none, &none, &none, &none, &slots);
            s.video_format = format;
            let rows = build(&s);
            let recording = find(&rows, "Recording")
                .and_then(|r| r.children())
                .expect("recording");
            let row = find(recording, "Video Format").expect("video format");
            assert_eq!(row.value.as_deref(), Some(format.short_label()));
            let choices = row.children().expect("formats");
            assert_eq!(choices.len(), VideoFormat::MENU_ORDER.len());
            for (choice, f) in choices.iter().zip(VideoFormat::MENU_ORDER) {
                assert_eq!(choice.label, f.menu_label());
                assert_eq!(choice.menu_action(), Some(&MenuAction::SetVideoFormat(f)));
                assert_eq!(choice.marked(), f == format, "{}", choice.label);
                assert!(
                    !choice.closes_menu(),
                    "picking {} closed the menu",
                    f.label()
                );
            }
        }
    }

    #[test]
    fn recording_offers_the_clip_format_and_names_it_on_save_clip() {
        use crate::gifclip::ClipFormat;
        let slots = empty_slots();
        let none: [String; 0] = [];
        for (format, save) in [
            (ClipFormat::Gif, "Save Clip as GIF"),
            (ClipFormat::Apng, "Save Clip as APNG"),
        ] {
            let mut s = state(&none, &none, &none, &none, &slots);
            s.clip_format = format;
            let rows = build(&s);
            let recording = find(&rows, "Recording")
                .and_then(|r| r.children())
                .expect("recording");
            let save_row = find(recording, save).expect("save clip row");
            assert_eq!(save_row.menu_action(), Some(&MenuAction::SaveClip));
            let row = find(recording, "Clip Format").expect("clip format");
            assert_eq!(row.value.as_deref(), Some(format.short_label()));
            let choices = row.children().expect("formats");
            assert_eq!(choices.len(), ClipFormat::MENU_ORDER.len());
            for (choice, f) in choices.iter().zip(ClipFormat::MENU_ORDER) {
                assert_eq!(choice.label, f.menu_label());
                assert_eq!(choice.menu_action(), Some(&MenuAction::SetClipFormat(f)));
                assert_eq!(choice.marked(), f == format, "{}", choice.label);
                assert!(
                    !choice.closes_menu(),
                    "picking {} closed the menu",
                    f.label()
                );
            }
        }
    }

    /// A port with nothing on it contributes no category: an empty list is
    /// worse than no row at all.
    #[test]
    fn silent_ports_contribute_no_categories() {
        let slots = empty_slots();
        let none: [String; 0] = [];
        let rows = build(&state(&none, &none, &none, &none, &slots));
        assert!(find(&rows, "Serial Port").is_none());
        assert!(find(&rows, "Parallel Port").is_none());

        let midi = ["IAC Bus 1".to_string()];
        let sampler = ["BlackHole".to_string()];
        let rows = build(&state(&none, &midi, &midi, &sampler, &slots));
        assert!(find(&rows, "Serial Port").is_some());
        assert!(find(&rows, "Parallel Port").is_some());
    }

    /// Quit is the last thing on the list, under About, wherever the
    /// dynamic rows land: a controller walking the menu finds it at the
    /// foot, with nothing below it to pick by mistake.
    #[test]
    fn quit_is_always_last_under_about() {
        let slots = empty_slots();
        let none: [String; 0] = [];
        let midi = ["IAC Bus 1".to_string()];
        for (a, m) in [(&none[..], &none[..]), (&none[..], &midi[..])] {
            let rows = build(&state(a, m, m, &none, &slots));
            let tail: Vec<&str> = rows
                .iter()
                .rev()
                .take(2)
                .map(|r| r.label.as_str())
                .collect();
            assert_eq!(tail, ["Quit", "About..."]);
            assert!(find(&rows, "Quit").expect("quit").closes_menu());
        }
    }

    /// The freezer cartridge's button is a row under Tools: greyed out
    /// with no cartridge fitted, live (and closing the menu, since the
    /// machine runs on into the monitor) with one.
    #[test]
    fn the_freeze_row_is_offered_only_with_a_cartridge_fitted() {
        let slots = empty_slots();
        let none: [String; 0] = [];
        let mut s = state(&none, &none, &none, &none, &slots);
        let rows = build(&s);
        let row = find(&rows, "Freeze (HRTMon)").expect("freeze row");
        assert!(
            !row.enabled,
            "no cartridge: the row is shown but cannot be picked"
        );

        s.cartridge = Some("HRTMon");
        let rows = build(&s);
        let row = find(&rows, "Freeze (HRTMon)").expect("freeze row");
        assert!(row.enabled);
        assert!(matches!(
            row.kind,
            MenuRowKind::Action(MenuAction::FreezeCartridge)
        ));
        assert!(row.closes_menu());
    }

    /// Exactly one value of a setting is marked, and it is the one in force.
    #[test]
    fn the_setting_in_force_is_the_marked_one() {
        let slots = empty_slots();
        let none: [String; 0] = [];
        let mut s = state(&none, &none, &none, &none, &slots);
        s.port_devices[0] = PortDevice::Cd32Pad;
        let rows = build(&s);
        let input = find(&rows, "Input Settings").expect("input");
        let port1 = find(input.children().expect("children"), "Port 1 Device").expect("port 1");
        let choices = port1.children().expect("choices");
        let marked: Vec<&str> = choices
            .iter()
            .filter(|r| matches!(r.kind, MenuRowKind::Choice { selected: true, .. }))
            .map(|r| r.label.as_str())
            .collect();
        assert_eq!(marked, [PortDevice::Cd32Pad.menu_label()]);
    }

    fn nav_rows() -> Vec<MenuRow> {
        vec![
            MenuRow::action("First", MenuAction::OpenAbout),
            MenuRow::action("Blocked", MenuAction::OpenAbout).available(false),
            MenuRow::submenu(
                "Deeper",
                vec![
                    MenuRow::action("Inner one", MenuAction::OpenAbout),
                    MenuRow::action("Inner two", MenuAction::OpenAbout),
                ],
            ),
        ]
    }

    /// Stepping skips what cannot be picked and wraps, and the first step
    /// into a fresh menu lands sensibly whichever key was pressed.
    #[test]
    fn stepping_skips_unpickable_rows_and_wraps() {
        let rows = nav_rows();
        let mut nav = MenuNav::default();
        nav.step(&rows, true);
        assert_eq!(nav.cursor(), Some(0), "down lands on the first row");
        nav.step(&rows, true);
        assert_eq!(nav.cursor(), Some(2), "the blocked row is skipped");
        nav.step(&rows, true);
        assert_eq!(nav.cursor(), Some(0), "and it wraps");

        let mut nav = MenuNav::default();
        nav.step(&rows, false);
        assert_eq!(nav.cursor(), Some(2), "up lands on the last row");
        nav.step(&rows, false);
        assert_eq!(nav.cursor(), Some(0), "skipping the blocked row again");
    }

    /// Descending opens the level and lands on its first row; ascending puts
    /// the cursor back on the row that opened it.
    #[test]
    fn descending_and_ascending_keep_their_place() {
        let rows = nav_rows();
        let mut nav = MenuNav::default();
        nav.point_at(2);
        assert!(nav.descend(&rows));
        assert_eq!(nav.depth(), 1);
        assert_eq!(nav.cursor(), Some(0));
        assert_eq!(nav.current(&rows).len(), 2, "the inner level");

        assert!(nav.ascend());
        assert_eq!(nav.depth(), 0);
        assert_eq!(nav.cursor(), Some(2), "back on the row that opened it");
        assert!(!nav.ascend(), "the top level has nowhere to go");
    }

    /// A leaf, and a row that cannot be picked, do not open anything.
    #[test]
    fn only_a_pickable_submenu_opens() {
        let rows = nav_rows();
        let mut nav = MenuNav::default();
        nav.point_at(0);
        assert!(!nav.descend(&rows), "a leaf has nothing to open");
        nav.point_at(1);
        assert!(!nav.descend(&rows), "nor does a blocked row");
        assert_eq!(nav.depth(), 0);
    }

    /// Columns share a bottom edge, the first keeping its slack, and a child
    /// sits beside its parent.
    #[test]
    fn columns_stack_from_the_bottom_and_cascade_sideways() {
        let root = nav_rows();
        let inner = root[2].children().expect("children").to_vec();
        let cols = layout::columns(&[&root, &inner], &[Some(2)], 600, 400, 1);
        assert_eq!(cols.len(), 2);

        assert_eq!(
            cols[0].y + cols[0].h,
            400,
            "the panel meets the bottom, with its slack inside"
        );
        assert_eq!(
            cols[0].h,
            root.len() * MENU_ROW_H + MENU_SLACK_H,
            "which is empty panel below the last row"
        );
        assert_eq!(cols[0].x + cols[0].w, 600, "hangs from the anchor");

        // The child starts level with the row that opened it (index 2).
        let (_, parent_row_y, _, _) = cols[0].row_rect(2);
        assert_eq!(cols[1].y, parent_row_y, "level with its parent row");
        assert!(
            cols[1].x < cols[0].x + cols[0].w,
            "overlapping its parent by a hair"
        );
        assert!(cols[1].x > cols[0].x, "to the right of it");
    }

    /// A level too tall for the display is trimmed to what fits, keeping its
    /// end -- the rows nearest the button.
    #[test]
    fn a_long_level_is_trimmed_to_the_display() {
        let rows: Vec<MenuRow> = (0..40)
            .map(|i| MenuRow::action(&format!("Row {i}"), MenuAction::OpenAbout))
            .collect();
        let cols = layout::columns(&[&rows], &[], 600, 200, 1);
        assert!(cols[0].visible < rows.len(), "trimmed");
        assert_eq!(
            cols[0].first + cols[0].visible,
            rows.len(),
            "keeping the end of the list"
        );
        assert!(cols[0].y + cols[0].h <= 200);
    }

    /// A pointer lands on the row it is over, and on nothing outside.
    #[test]
    fn a_column_reports_the_row_under_the_pointer() {
        let rows = nav_rows();
        let cols = layout::columns(&[&rows], &[], 600, 400, 1);
        let c = cols[0];
        let (x, y, _, _) = c.row_rect(1);
        assert_eq!(c.row_at(x + 4, y + 2), Some(1));
        assert_eq!(c.row_at(c.x.saturating_sub(4), y + 2), None, "left of it");
        assert_eq!(c.row_at(x + 4, c.y + c.h + 8), None, "below it");
    }

    /// A quick-save slot says what it holds, so an overwrite is visible
    /// before it happens.
    #[test]
    fn quick_save_slots_name_what_they_hold() {
        let mut slots = empty_slots();
        slots[2] = Some("2026/07/31 14:05".to_string());
        let none: [String; 0] = [];
        let rows = build(&state(&none, &none, &none, &none, &slots));
        let save = find(&rows, "Save State").expect("save state");
        let quick = find(save.children().expect("children"), "Quick Save").expect("quick save");
        let rows = quick.children().expect("slots");
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        // The caption says which of the two identical-looking levels this is,
        // and cannot be picked.
        assert_eq!(labels[0], "Quick Save");
        assert!(!rows[0].enabled && rows[0].menu_action().is_none());
        assert_eq!(labels[1], "1: empty");
        assert_eq!(labels[3], "3: 2026/07/31 14:05");
        assert_eq!(labels.len(), SAVE_SLOTS + 1);

        let load = find(save.children().expect("children"), "Quick Load").expect("quick load");
        assert_eq!(load.children().expect("slots")[0].label, "Quick Load");
    }

    #[test]
    fn video_submenu_only_fits_beside_the_parent_at_normal_size() {
        let none: [String; 0] = [];
        let rows = build(&state(&none, &none, &none, &none, &empty_slots()));
        let video = rows
            .iter()
            .position(|r| r.label == "Video Settings")
            .unwrap();
        let levels = [rows.as_slice(), rows[video].children().unwrap()];
        let anchor = crate::video::ui::MENU_BUTTON_X + crate::video::ui::MENU_BUTTON_W;
        for px in [1, 2] {
            let cols = layout::columns(&levels, &[Some(video)], anchor, 537, px);
            assert_eq!(cols[1].beside(&cols[0]), px == 1);
        }
        // The same target can open either way depending on the space available.
        for right in [false, true] {
            let anchor = if right { 300 } else { anchor };
            let cols = layout::columns(&levels, &[Some(video)], anchor, 537, 1);
            let from = (anchor as i32 - 50, cols[1].y as i32);
            let sign = if right { 1 } else { -1 };
            let to = (from.0 + sign * 15, from.1 + 14);
            assert!(cols[1].approaching(from, to));
            assert!(!cols[1].approaching(to, from));
            assert!(!cols[1].approaching(from, (from.0 + sign, from.1 + 14)));
            assert!(!cols[1].approaching(from, (to.0, from.1 - 14)));
            assert!(!cols[1].approaching(from, (from.0 + sign * 2, from.1 + 30)));
        }
    }

    /// The menu scale multiplies every length, so the whole thing grows
    /// together: a row twice as tall under a font twice as large.
    #[test]
    fn the_menu_scale_multiplies_every_length() {
        let none: [String; 0] = [];
        let rows = build(&state(&none, &none, &none, &none, &empty_slots()));
        let levels: Vec<&[MenuRow]> = vec![&rows];

        let small = layout::columns(&levels, &[], 600, 800, 1);
        let large = layout::columns(&levels, &[], 600, 800, 2);
        assert_eq!(large[0].w, small[0].w * 2);
        assert_eq!(large[0].h, small[0].h * 2);
        assert_eq!(large[0].row_h, small[0].row_h * 2);
        // Both fill the same bottom edge, and neither drops a row.
        assert_eq!(small[0].y + small[0].h, large[0].y + large[0].h);
        assert_eq!(small[0].visible, large[0].visible);

        // A row is hit where it is drawn, at either size.
        for cols in [&small, &large] {
            let (x, y, _, h) = cols[0].row_rect(1);
            assert_eq!(cols[0].row_at(x + 2, y + h / 2), Some(1));
        }
    }

    /// A setting that is on is ticked, not just labelled -- the same mark a
    /// chosen value carries, so "on" reads the same way everywhere.
    #[test]
    fn a_setting_that_is_on_is_ticked() {
        let none: [String; 0] = [];
        let slots = empty_slots();
        let mut st = state(&none, &none, &none, &none, &slots);
        st.rewind = true;
        st.warp = false;
        let rows = build(&st);

        let emulation = find(&rows, "Emulation Settings").expect("emulation");
        let rewind = find(emulation.children().expect("children"), "Rewind").expect("rewind");
        assert!(rewind.marks_state() && rewind.marked());

        let warp = find(&rows, "Warp Settings").expect("warp");
        let warp = find(warp.children().expect("children"), "Warp Speed").expect("warp speed");
        assert!(warp.marks_state() && !warp.marked());
    }

    /// Only the rows that put something else on the screen close the menu.
    /// Changing a setting leaves it up, so several can be changed in one go
    /// and the row just picked can be seen to have taken.
    #[test]
    fn only_the_rows_that_open_something_close_the_menu() {
        let none: [String; 0] = [];
        let rows = build(&state(&none, &none, &none, &none, &empty_slots()));

        assert!(find(&rows, "Machine Configuration...")
            .expect("config")
            .closes_menu());
        assert!(find(&rows, "About...").expect("about").closes_menu());

        let video = find(&rows, "Video Settings").expect("video");
        let video = video.children().expect("children");
        assert!(!find(video, "Fullscreen").expect("fullscreen").closes_menu());
        // Every window toggle with a keyboard shortcut is reachable from
        // the menu too: the shortcut is the shortcut, not the only way.
        for label in ["Status Bar", "Performance", "VSync"] {
            let row = find(video, label).unwrap_or_else(|| panic!("{label} missing"));
            assert!(row.marks_state(), "{label} is not a toggle");
            assert!(!row.closes_menu(), "picking {label} closed the menu");
        }
        // The bezel's shortcut is an on-off, but the menu picks the front,
        // so it offers every style with the one in force marked. The row
        // itself shows no value: the tick says it, and a value column here
        // would widen the whole category.
        let bezel = find(video, "Monitor Bezel").expect("monitor bezel");
        assert_eq!(bezel.value, None, "the bezel row widens its category");
        let styles = bezel.children().expect("bezel styles");
        assert_eq!(styles.len(), BezelStyle::MENU_ORDER.len());
        for (row, style) in styles.iter().zip(BezelStyle::MENU_ORDER) {
            assert_eq!(row.label, style.menu_label());
            assert_eq!(row.menu_action(), Some(&MenuAction::SetBezel(style)));
            assert!(!row.closes_menu(), "picking a bezel style closed the menu");
        }
        assert!(styles[0].marked(), "the style in force is not marked");
        let tint = find(video, "Screen Tint").expect("tint");
        for row in tint.children().expect("tints") {
            assert!(!row.closes_menu(), "picking {} closed the menu", row.label);
        }
        // The floppy counter's readout: every mode, the one in force marked.
        let track = find(video, "Track Display").expect("track display");
        assert!(track.enabled);
        let modes = track.children().expect("track display modes");
        assert_eq!(modes.len(), TrackDisplay::MENU_ORDER.len());
        for (row, mode) in modes.iter().zip(TrackDisplay::MENU_ORDER) {
            assert_eq!(row.label, mode.menu_label());
            assert_eq!(row.menu_action(), Some(&MenuAction::SetTrackDisplay(mode)));
            assert!(
                !row.closes_menu(),
                "picking a track display closed the menu"
            );
        }
        assert!(modes[0].marked(), "the mode in force is not marked");

        let save = find(&rows, "Save State").expect("save state");
        let save = save.children().expect("children");
        // Save State writes a file and Load State opens the browser panel:
        // both take the eye elsewhere; a quick slot does not.
        assert!(find(save, "Save State...").expect("save").closes_menu());
        assert!(find(save, "Load State...").expect("load").closes_menu());
        let quick = find(save, "Quick Save").expect("quick save");
        assert!(!quick.children().expect("slots")[0].closes_menu());
    }

    /// The centring steps behave like the monitor knobs they model: they
    /// leave the menu up for the next nudge, each stops at its end of the
    /// travel, and the category row wears the current nudge. Under full
    /// overscan -- the whole raster already presented -- the category is
    /// greyed.
    #[test]
    fn screen_centring_steps_stop_at_the_knobs_travel() {
        let none: [String; 0] = [];
        let slots = empty_slots();
        let video_children = |rows: &[MenuRow]| -> Vec<MenuRow> {
            find(rows, "Video Settings")
                .expect("video")
                .children()
                .expect("children")
                .to_vec()
        };

        let mut st = state(&none, &none, &none, &none, &slots);
        st.tv_centre = TvCentre {
            h: TV_H_CENTRE_RANGE,
            v: 0,
        };
        let rows = build(&st);
        let video = video_children(&rows);
        let centring = find(&video, "Screen Centring").expect("centring");
        assert!(centring.enabled);
        assert_eq!(centring.value.as_deref(), Some("H +16 V +0"));
        let steps = centring.children().expect("steps");
        for row in steps {
            assert!(!row.closes_menu(), "picking {} closed the menu", row.label);
        }
        assert!(
            !find(steps, "Picture Right").expect("right").enabled,
            "the knob stepped past its travel"
        );
        assert!(find(steps, "Picture Left").expect("left").enabled);
        assert!(find(steps, "Reset").expect("reset").enabled);

        // Centred, the category is quiet and Reset has nothing to do.
        let st = state(&none, &none, &none, &none, &slots);
        let rows = build(&st);
        let video = video_children(&rows);
        let centring = find(&video, "Screen Centring").expect("centring");
        assert_eq!(centring.value.as_deref(), Some("Centred"));
        assert!(
            !find(centring.children().expect("steps"), "Reset")
                .expect("reset")
                .enabled
        );

        // Full overscan presents the whole raster: nothing for the knob to
        // move, so the category is greyed.
        let mut st = state(&none, &none, &none, &none, &slots);
        st.tv_centre_applies = false;
        let rows = build(&st);
        let video = video_children(&rows);
        assert!(!find(&video, "Screen Centring").expect("centring").enabled);
    }

    /// The player tree is what a shipped game's user gets: settings,
    /// session rows, About, Quit -- and none of the tools, machine
    /// configuration, or capture rows.
    #[test]
    fn the_player_tree_holds_settings_and_session_rows_only() {
        let slots = empty_slots();
        let none: [String; 0] = [];
        let mut st = state(&none, &none, &none, &none, &slots);
        st.player = true;
        let rows = build(&st);

        for expected in [
            "Video Settings",
            "Audio Settings",
            "Input Settings",
            "Pause",
            "Reset",
            "About...",
            "Quit",
        ] {
            assert!(find(&rows, expected).is_some(), "missing {expected}");
        }
        for dropped in [
            "Machine Configuration...",
            "Frame Analyzer...",
            "Debugger...",
            "Console...",
            "Warp Settings",
            "Recording",
            "Load Kickstart ROM...",
        ] {
            assert!(find(&rows, dropped).is_none(), "{dropped} leaked in");
        }
        // Save states are the manifest's call, off here.
        assert!(find(&rows, "Save State").is_none());

        // The video section drops the status bar (there is none) and the
        // performance overlay (a diagnostic), and keeps the picture rows.
        let video = find(&rows, "Video Settings")
            .and_then(|r| r.children())
            .expect("video section");
        assert!(find(video, "Status Bar").is_none());
        assert!(find(video, "Performance").is_none());
        for kept in [
            "CRT Shader",
            "Shader Strength",
            "Monitor Bezel",
            "Fullscreen",
            "VSync",
        ] {
            assert!(find(video, kept).is_some(), "missing {kept}");
        }
        assert!(find(video, "Native Screenshot Button").is_none());

        st.player_save_states = true;
        let rows = build(&st);
        let saves = find(&rows, "Save State")
            .and_then(|r| r.children())
            .expect("save slots opted in");
        assert!(find(saves, "Quick Save").is_some());
        assert!(find(saves, "Quick Load").is_some());
        // The file dialogs stay out: slots only.
        assert!(find(saves, "Save State...").is_none());
    }

    /// The strength stepper stops at each end of its travel and is greyed
    /// while no shader pass runs (both trees carry it).
    #[test]
    fn shader_strength_steps_within_its_travel() {
        let slots = empty_slots();
        let none: [String; 0] = [];
        let mut st = state(&none, &none, &none, &none, &slots);
        let rows = build(&st);
        let video = find(&rows, "Video Settings")
            .and_then(|r| r.children())
            .expect("video section");
        let strength = find(video, "Shader Strength").expect("strength row");
        assert!(!strength.enabled, "greyed while the shader is off");

        st.shader = ShaderKind::Crt;
        st.shader_strength = 1.0;
        let rows = build(&st);
        let video = find(&rows, "Video Settings")
            .and_then(|r| r.children())
            .expect("video section");
        let strength = find(video, "Shader Strength").expect("strength row");
        assert!(strength.enabled);
        assert_eq!(strength.value.as_deref(), Some("100%"));
        let steps = strength.children().expect("steps");
        assert!(!find(steps, "Stronger").expect("stronger").enabled);
        assert!(find(steps, "Softer").expect("softer").enabled);
    }

    /// The slot says what is in it inside its own list, not on the main
    /// menu, where it would read "empty" nearly every time the menu opened.
    /// An empty slot is a dimmed None with nothing to eject; a fitted one
    /// names its card in a caption -- drawn in the colour a value carries,
    /// as a loaded MT-32 ROM's name is -- and can be ejected.
    #[test]
    fn host_cd_drives_are_offered_on_a_machine_with_a_cd_drive() {
        let none: [String; 0] = [];
        let slots = empty_slots();
        let drives = [
            crate::cdrom::host::HostDrive {
                name: Some("D:".to_string()),
                description: "HL-DT-ST DVDRAM".to_string(),
                disc: Some(true),
            },
            crate::cdrom::host::HostDrive {
                name: Some("E:".to_string()),
                description: String::new(),
                disc: Some(false),
            },
            // A macOS drive with its tray empty has no node to name.
            crate::cdrom::host::HostDrive {
                name: None,
                description: "MATSHITA DVD-R".to_string(),
                disc: Some(false),
            },
        ];
        let mut st = state(&none, &none, &none, &none, &slots);
        st.host_cd_drives = &drives;
        assert!(
            find(&build(&st), "CD Drive").is_none(),
            "no CD drive in the machine"
        );

        st.cd_drive = true;
        let rows = build(&st);
        let list = find(&rows, "CD Drive")
            .expect("category")
            .children()
            .expect("children");
        let labels: Vec<&str> = list.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "D:  HL-DT-ST DVDRAM (disc in)",
                "E:  optical drive (no disc)",
                "-  MATSHITA DVD-R (no disc)",
                "Eject Disc",
            ]
        );
        assert_eq!(
            list[0].menu_action(),
            Some(&MenuAction::InsertHostCd("D:".to_string()))
        );
        assert!(list[0].enabled && !list[1].enabled && !list[2].enabled);
        assert!(!list[0].marked());
        assert!(!list[3].enabled, "nothing to eject");

        st.cd_disc = true;
        st.cd_host_drive = Some("D:");
        let rows = build(&st);
        let list = find(&rows, "CD Drive").unwrap().children().unwrap();
        assert!(list[0].marked());
        assert!(list[3].enabled);

        st.host_cd_drives = &[];
        assert!(
            find(&build(&st), "CD Drive").is_none(),
            "no host drive to take a disc from"
        );
    }

    #[test]
    fn the_pcmcia_list_names_the_card_and_the_main_menu_does_not() {
        let none: [String; 0] = [];
        let slots = empty_slots();
        let mut st = state(&none, &none, &none, &none, &slots);
        assert!(find(&build(&st), "PCMCIA Card").is_none());

        st.pcmcia_slot = true;
        let rows = build(&st);
        let slot = find(&rows, "PCMCIA Card").expect("slot");
        assert_eq!(slot.value, None);
        let list = slot.children().expect("children");
        let labels: Vec<&str> = list.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["None", "Insert CF Card Image...", "Eject Card"]);
        assert!(!list[0].enabled);
        assert!(list[1].enabled);
        assert!(!list[2].enabled);

        st.pcmcia_card = Some("Workbench.hdf".to_string());
        let rows = build(&st);
        let slot = find(&rows, "PCMCIA Card").expect("slot");
        assert_eq!(slot.value, None);
        let list = slot.children().expect("children");
        assert_eq!(list[0].label, "Workbench.hdf");
        assert!(matches!(list[0].kind, MenuRowKind::Caption));
        assert!(list[0].menu_action().is_none());
        assert!(list[2].enabled);
    }

    /// A long image name is cut rather than stretching the list: the level
    /// is exactly as wide with it as with the slot empty.
    #[test]
    fn a_long_card_name_does_not_widen_the_pcmcia_list() {
        let none: [String; 0] = [];
        let slots = empty_slots();
        let mut st = state(&none, &none, &none, &none, &slots);
        st.pcmcia_slot = true;
        let width = |st: &MenuState| {
            let rows = build(st);
            let at = rows
                .iter()
                .position(|r| r.label == "PCMCIA Card")
                .expect("slot");
            let list = rows[at].children().expect("children");
            let levels: Vec<&[MenuRow]> = vec![&rows, list];
            layout::columns(&levels, &[Some(at)], 600, 800, 1)[1].w
        };
        let empty = width(&st);

        let long = "A very long name for a CompactFlash card image indeed.hdf";
        st.pcmcia_card = Some(long.to_string());
        assert_eq!(width(&st), empty);

        let rows = build(&st);
        let list = find(&rows, "PCMCIA Card")
            .and_then(|r| r.children())
            .expect("children");
        let room = "Insert CF Card Image...".chars().count();
        assert_eq!(list[0].label.chars().count(), room);
        assert!(list[0].label.ends_with('~'));
        assert!(long.starts_with(list[0].label.trim_end_matches('~')));

        // A name that fits is left alone, to the character.
        assert_eq!(clip_label("Workbench.hdf", room), "Workbench.hdf");
        assert_eq!(clip_label(&"x".repeat(room), room), "x".repeat(room));
    }

    /// Emulation Settings leads the settings categories and Warp Settings
    /// closes them, ahead of the ports a machine may or may not have.
    #[test]
    fn the_settings_categories_keep_their_order() {
        let slots = empty_slots();
        let devices = ["Interface".to_string()];
        let none: [String; 0] = [];
        let mut st = state(&none, &devices, &devices, &devices, &slots);
        st.pcmcia_slot = true;
        let rows = build(&st);
        let order: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        let at = |label: &str| {
            order
                .iter()
                .position(|l| *l == label)
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let run = [
            "Emulation Settings",
            "Audio Settings",
            "Video Settings",
            "Input Settings",
            "Warp Settings",
        ];
        let first = at(run[0]);
        assert_eq!(order[first..first + run.len()], run);
        for port in ["Serial Port", "Parallel Port", "PCMCIA Card"] {
            assert!(
                at(port) > at("Warp Settings"),
                "{port} before Warp Settings"
            );
            assert!(at(port) < at("Recording"), "{port} after Recording");
        }
    }
}
