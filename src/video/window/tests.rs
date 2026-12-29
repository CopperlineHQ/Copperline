// SPDX-License-Identifier: GPL-3.0-or-later

//! Unit tests for the window/presentation layer: split out of
//! `window.rs` for size, they are the same `window::tests` module
//! and keep full access to the parent's private items via `super::`.

use super::ui::{AnalyzerTab, Panel, UiControl};
use super::{
    bar_layout, cap_texture_scale, center_present_frame_for_visible_start,
    center_present_frame_horizontally, control_at, copperline_icon_image, copperline_logo_image,
    copy_present_frame, copy_tv_aperture_to_window, copy_window_present_frame,
    cursor_position_in_texture, draw_seven_segment_digit, draw_status_bar_into,
    fdd_counter_readout, fdd_track_counter_rect, fdd_track_digit_rect,
    host_shortcut_modifier_pressed, joystick_toggle_rect, kbdpanel, key_event_is_focus_gain_replay,
    keyboard_toggle_rect, led_row_rect, mask_present_frame_to_tv, paint_test_screen,
    parse_amiga_key, pause_button_rect, plan_present_scaling_for, power_button_rect,
    present_height, presentation_pixels_equal, presentation_source_y_offset, raw_device_qualifier,
    raw_device_qualifier_family_held, rawkey_is_held, rawkey_transition_is_duplicate,
    reboot_button_rect, repeated_main_key_should_drop, rgba, short_status_error,
    shorten_status_paths, shot_button_rect, should_render_emulated_frame, standard_window_top_row,
    status_with_latched_fdd_track, take_integral_mouse_delta, texture_height, texture_width,
    tint_display_rows, tint_lut, tint_rows_in_place, track_counter_digit_rect,
    track_counter_layout, tv_aperture_source_row, tv_centre_source_offset, tv_source_h_bounds,
    volume_mute_hit_rect, volume_percent_from_pos, volume_slider_knob_rect,
    volume_slider_track_rect, BarControl, DriveBar, DropTarget, JoystickInputMode, MediaBar,
    PresentationLatch, StatusBarView, ToolPanelKind, AMIGA_RAWKEY_LEFT_ALT,
    AMIGA_RAWKEY_LEFT_SHIFT, AMIGA_RAWKEY_RIGHT_ALT, AMIGA_RAWKEY_RIGHT_SHIFT, BUTTON_GLYPH,
    BUTTON_GLYPH_DISABLED, CD_BODY, CD_LED_OFF, CD_LED_ON, CD_TRACK_SEGMENT_OFF,
    CD_TRACK_SEGMENT_ON, DISK_BODY, DISK_BODY_SHADOW, DISK_LABEL, DISK_LABEL_LIT, FDD_LED_OFF,
    FDD_LED_ON, HDD_LED_OFF, HDD_LED_ON, POWER_GLYPH_OFF, POWER_GLYPH_ON, POWER_LED_BRIGHT,
    POWER_LED_DIM, POWER_LED_OFF, STANDARD_PAL_VISIBLE_LINES, STANDARD_PAL_VISIBLE_START_VPOS,
    STATUS_BG, TRACK_SEGMENT_OFF, TRACK_SEGMENT_ON, TUBE_NTSC_PRESENT_HEIGHT,
    TUBE_PAL_PRESENT_HEIGHT, TV_CAPTURED_SOURCE_X, TV_CAPTURED_WIDTH, TV_LIVE_PAD_X,
    TV_NTSC_PRESENT_HEIGHT, TV_PAL_PRESENT_HEIGHT, TV_PRESENT_SOURCE_Y, VOLUME_FILL,
    VOLUME_GLYPH_X,
};
use crate::audio::{AudioSink, NullSink};
use crate::bus::{FrontPanelStatus, RenderRegisterSnapshot};
use crate::config::{Overscan, Tint, TrackDisplay, WarpSpeed};
use crate::heatmap;
use crate::keymap::positional_rawkey;
use crate::video::{FB_PIXELS, FB_WIDTH};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use winit::event::{ElementState, RawKeyEvent};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

/// A typical session: DF0 connected with a disk in, no CD drive.
fn single_drive_media() -> MediaBar {
    let mut drives = [DriveBar::default(); 4];
    drives[0] = DriveBar {
        connected: true,
        write_protected: Some(false),
        multi: false,
        bridged: false,
    };
    MediaBar { drives, cd: None }
}

pub(super) fn media(connected: usize, cd: Option<bool>) -> MediaBar {
    let mut drives = [DriveBar::default(); 4];
    for drive in drives.iter_mut().take(connected) {
        *drive = DriveBar {
            connected: true,
            write_protected: Some(false),
            multi: false,
            bridged: false,
        };
    }
    MediaBar { drives, cd }
}

pub(super) fn view(status: FrontPanelStatus, powered_on: bool, paused: bool) -> StatusBarView {
    StatusBarView {
        status,
        powered_on,
        paused,
        media: single_drive_media(),
        joystick_input_mode: JoystickInputMode::Gamepad,
        keyboard_panel_shown: false,
        hover: None,
        control_connected: false,
        elf: None,
    }
}

#[test]
fn host_mapping_includes_amiga_modifiers() {
    assert_eq!(positional_rawkey(KeyCode::ControlLeft), Some(0x63));
    assert_eq!(positional_rawkey(KeyCode::AltLeft), Some(0x64));
    assert_eq!(positional_rawkey(KeyCode::AltRight), Some(0x65));
    assert_eq!(positional_rawkey(KeyCode::SuperLeft), Some(0x66));
    assert_eq!(positional_rawkey(KeyCode::SuperRight), Some(0x67));
    // The Amiga has no right Ctrl, so host ControlRight doubles as a
    // Right Amiga ($67) alias for keyboards without a right Super key.
    assert_eq!(positional_rawkey(KeyCode::ControlRight), Some(0x67));
}

#[test]
fn only_an_animated_focus_needs_continuous_ui_redraws() {
    assert!(!super::animated_focus_needs_continuous_redraw(false, true));
    assert!(super::animated_focus_needs_continuous_redraw(true, true));
    assert!(!super::animated_focus_needs_continuous_redraw(true, false));
}

#[test]
fn host_repeat_filter_accepts_unheld_amiga_qualifier_press() {
    let mut held = [false; 128];

    assert!(!repeated_main_key_should_drop(
        &held,
        positional_rawkey(KeyCode::ShiftRight),
        ElementState::Pressed,
        true,
        false
    ));

    held[AMIGA_RAWKEY_RIGHT_SHIFT as usize] = true;
    assert!(repeated_main_key_should_drop(
        &held,
        positional_rawkey(KeyCode::ShiftRight),
        ElementState::Pressed,
        true,
        false
    ));

    assert!(repeated_main_key_should_drop(
        &held,
        positional_rawkey(KeyCode::F12),
        ElementState::Pressed,
        true,
        false
    ));
    assert!(!repeated_main_key_should_drop(
        &held,
        positional_rawkey(KeyCode::ShiftRight),
        ElementState::Pressed,
        false,
        false
    ));
    assert!(!repeated_main_key_should_drop(
        &held,
        positional_rawkey(KeyCode::ArrowRight),
        ElementState::Pressed,
        true,
        true
    ));
}

#[test]
fn focus_gain_replayed_presses_are_dropped_and_focus_loss_releases_kept() {
    // Issue #817: switching to the window by keyboard (Alt+Tab, i3's
    // Mod+N) had winit replay the shortcut's keys as synthetic presses
    // whose releases the window manager kept, leaving the Amiga holding
    // and repeating them.
    assert!(key_event_is_focus_gain_replay(ElementState::Pressed, true));
    assert!(!key_event_is_focus_gain_replay(
        ElementState::Released,
        true
    ));
    assert!(!key_event_is_focus_gain_replay(
        ElementState::Pressed,
        false
    ));
    assert!(!key_event_is_focus_gain_replay(
        ElementState::Released,
        false
    ));

    // With the replayed press dropped, a real release of the same key
    // that does reach the window afterwards tells the keyboard nothing.
    let mut app = test_app();
    app.main_window_focused = true;
    app.input_recorder = Some(crate::inputrec::InputRecorder::new(0.0));
    let rawkey = positional_rawkey(KeyCode::Digit2).expect("Digit2 has an Amiga key");
    app.handle_live_amiga_key_event(rawkey, false);
    assert!(!app.amiga_rawkey_held(rawkey));
    assert_eq!(
        app.input_recorder.as_ref().map(|rec| rec.events_recorded()),
        Some(0)
    );
}

#[test]
fn raw_device_qualifier_filter_is_limited_to_amiga_modifier_lines() {
    for rawkey in [
        AMIGA_RAWKEY_LEFT_SHIFT,
        AMIGA_RAWKEY_RIGHT_SHIFT,
        AMIGA_RAWKEY_LEFT_ALT,
        AMIGA_RAWKEY_RIGHT_ALT,
    ] {
        assert!(raw_device_qualifier(rawkey), "{rawkey:#04x}");
    }
    for code in [KeyCode::KeyS, KeyCode::ArrowRight, KeyCode::ControlLeft] {
        let rawkey = positional_rawkey(code).unwrap();
        assert!(!raw_device_qualifier(rawkey), "{code:?}");
    }
}

#[test]
fn raw_device_qualifier_family_reports_physical_side_state() {
    let mut held = [false; 128];
    assert!(!raw_device_qualifier_family_held(
        &held,
        AMIGA_RAWKEY_LEFT_ALT,
        AMIGA_RAWKEY_RIGHT_ALT
    ));

    held[AMIGA_RAWKEY_LEFT_ALT as usize] = true;
    assert!(raw_device_qualifier_family_held(
        &held,
        AMIGA_RAWKEY_LEFT_ALT,
        AMIGA_RAWKEY_RIGHT_ALT
    ));

    held[AMIGA_RAWKEY_LEFT_ALT as usize] = false;
    held[AMIGA_RAWKEY_RIGHT_ALT as usize] = true;
    assert!(raw_device_qualifier_family_held(
        &held,
        AMIGA_RAWKEY_LEFT_ALT,
        AMIGA_RAWKEY_RIGHT_ALT
    ));
}

#[test]
fn amiga_qualifier_transitions_ignore_duplicate_host_events() {
    let mut held = [false; 128];

    assert!(rawkey_transition_is_duplicate(
        &held,
        AMIGA_RAWKEY_LEFT_SHIFT,
        false
    ));
    assert!(!rawkey_transition_is_duplicate(
        &held,
        AMIGA_RAWKEY_LEFT_SHIFT,
        true
    ));

    held[AMIGA_RAWKEY_LEFT_SHIFT as usize] = true;
    assert!(rawkey_transition_is_duplicate(
        &held,
        AMIGA_RAWKEY_LEFT_SHIFT,
        true
    ));
    assert!(!rawkey_transition_is_duplicate(
        &held,
        AMIGA_RAWKEY_LEFT_SHIFT,
        false
    ));
}

#[test]
fn aggregate_modifier_release_clears_held_amiga_qualifiers() {
    let mut app = test_app();
    for rawkey in [
        AMIGA_RAWKEY_LEFT_SHIFT,
        AMIGA_RAWKEY_RIGHT_SHIFT,
        AMIGA_RAWKEY_LEFT_ALT,
        AMIGA_RAWKEY_RIGHT_ALT,
    ] {
        app.handle_amiga_key_event(rawkey, true);
        assert!(rawkey_is_held(&app.held_rawkeys, rawkey));
    }

    app.update_host_modifiers(ModifiersState::SHIFT);
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_SHIFT));
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_ALT));

    app.update_host_modifiers(ModifiersState::empty());
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_SHIFT));
}

#[test]
fn focus_loss_releases_every_held_host_key() {
    // macOS sends no key releases when the window loses the focus, only a
    // ModifiersChanged with nothing held. Cmd-Tab presses Cmd (Left Amiga)
    // here and releases it in the app switcher, so the machine was left
    // holding Left Amiga, and Intuition took every later click as a screen
    // drag.
    use crate::bus::PortDevice;
    let mut app = test_app();
    app.main_window_focused = true;
    let held = [KeyCode::SuperLeft, KeyCode::ControlLeft, KeyCode::KeyA]
        .map(|code| positional_rawkey(code).expect("the key has an Amiga rawkey"));
    for rawkey in held {
        app.handle_live_amiga_key_event(rawkey, true);
        assert!(app.emu.bus().keyboard.is_held(rawkey));
    }
    app.update_host_modifiers(ModifiersState::empty());
    assert!(
        app.emu.bus().keyboard.is_held(held[0]),
        "an empty ModifiersChanged alone leaves Left Amiga down"
    );

    // A keyboard-joystick control held across the switch is stuck the
    // same way.
    app.emu
        .bus_mut()
        .input
        .set_port_device(0, PortDevice::Joystick);
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, PortDevice::Joystick);
    app.joystick_input_mode = JoystickInputMode::Gamepad;
    app.keyboard_joy_held[0].set(KeyCode::ArrowDown, true);
    app.pump_joystick_input();
    assert!(app.emu.bus().input.ports[1].down);

    app.release_host_keys_on_focus_loss();
    for rawkey in held {
        assert!(!app.amiga_rawkey_held(rawkey), "rawkey {rawkey:#04x} held");
        assert!(
            !app.emu.bus().keyboard.is_held(rawkey),
            "keyboard matrix still holds rawkey {rawkey:#04x}"
        );
    }
    assert!(!app.live_input_held());
    assert!(!app.keyboard_joy_held[0].any_held());
    assert!(!app.emu.bus().input.ports[1].down);
}

#[test]
fn focus_loss_keeps_scheduled_and_control_key_holds() {
    // --key-after, --script and the control protocol's input.key reach the
    // machine through the same host-keyboard entry point as a real key,
    // but they are timed in emulated time: a long press must last until
    // its own scheduled release, not end because the window lost focus.
    let mut app = test_app();
    app.main_window_focused = true;
    let scripted = 0x20; // A
    let live = positional_rawkey(KeyCode::SuperLeft).expect("Cmd is Left Amiga");
    app.handle_amiga_key_event(scripted, true);
    app.handle_live_amiga_key_event(live, true);
    assert!(app.emu.bus().keyboard.is_held(scripted));
    assert!(app.emu.bus().keyboard.is_held(live));

    app.release_host_keys_on_focus_loss();
    assert!(
        app.emu.bus().keyboard.is_held(scripted),
        "a scripted hold outlasts the focus"
    );
    assert!(app.amiga_rawkey_held(scripted));
    assert!(
        !app.emu.bus().keyboard.is_held(live),
        "the operator's own key is let go"
    );

    // The scripted hold still ends where it was scheduled to.
    app.handle_amiga_key_event(scripted, false);
    assert!(!app.emu.bus().keyboard.is_held(scripted));
}

#[test]
fn keyboard_remap_reaches_the_amiga_keyboard() {
    // Caps Lock as Ctrl, the remap a host keymap (xmodmap, an XKB option)
    // cannot make: the host key code is the scancode, not the keysym.
    let mut app = test_app();
    app.main_window_focused = true;
    app.keymap.keyboard_mut().set(KeyCode::CapsLock, Some(0x63));
    assert_eq!(app.amiga_rawkey_for(KeyCode::CapsLock), Some(0x63));

    app.handle_host_amiga_key(KeyCode::CapsLock, true);
    assert!(app.emu.bus().keyboard.is_held(0x63));
    assert!(
        !app.amiga_rawkey_held(0x62),
        "Caps Lock no longer types Caps Lock"
    );
    app.handle_host_amiga_key(KeyCode::CapsLock, false);
    assert!(!app.amiga_rawkey_held(0x63));

    // A key moved to nothing types nothing.
    app.keymap.keyboard_mut().set(KeyCode::KeyA, None);
    app.handle_host_amiga_key(KeyCode::KeyA, true);
    assert!(!app.amiga_rawkey_held(0x20));
    assert!(!app.live_input_held());
}

#[test]
fn a_key_remapped_onto_a_qualifier_outlives_a_modifier_update_blind_to_it() {
    // winit's ModifiersState follows the host's own Shift and Alt keys, so
    // a host key remapped onto an Amiga Shift never shows in it. Without
    // the remap's own bookkeeping, the first ModifiersChanged after the
    // press -- any other modifier going down -- let go of the Shift while
    // the key was still held, on hosts with no raw-device key events.
    let mut app = test_app();
    app.main_window_focused = true;
    app.keymap
        .keyboard_mut()
        .set(KeyCode::CapsLock, Some(AMIGA_RAWKEY_LEFT_SHIFT));
    app.handle_host_amiga_key(KeyCode::CapsLock, true);
    app.update_host_modifiers(ModifiersState::CONTROL);
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));
    app.handle_host_amiga_key(KeyCode::CapsLock, false);
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));

    // Across families too: a host Shift typing Amiga Alt reports Shift,
    // which says nothing about Alt.
    app.keymap
        .keyboard_mut()
        .set(KeyCode::ShiftLeft, Some(AMIGA_RAWKEY_LEFT_ALT));
    app.handle_host_amiga_key(KeyCode::ShiftLeft, true);
    app.update_host_modifiers(ModifiersState::SHIFT);
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));
    app.handle_host_amiga_key(KeyCode::ShiftLeft, false);

    // A host Alt still typing Amiga Alt is followed as before: an update
    // with Alt up lets go of it.
    app.handle_host_amiga_key(KeyCode::AltRight, true);
    app.update_host_modifiers(ModifiersState::empty());
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_ALT));

    // Focus loss forgets the remapped hold with the key itself.
    app.handle_host_amiga_key(KeyCode::CapsLock, true);
    app.release_host_keys_on_focus_loss();
    app.handle_amiga_key_event(AMIGA_RAWKEY_RIGHT_SHIFT, true);
    app.update_host_modifiers(ModifiersState::empty());
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_SHIFT));
}

#[test]
fn raw_device_qualifiers_follow_the_keyboard_remap() {
    let raw = |app: &mut super::App, code: KeyCode, pressed: bool| {
        app.handle_raw_device_key_event(RawKeyEvent {
            physical_key: PhysicalKey::Code(code),
            state: if pressed {
                ElementState::Pressed
            } else {
                ElementState::Released
            },
        });
    };
    let mut app = test_app();
    app.main_window_focused = true;
    // A host Shift moved onto Ctrl is no longer a qualifier to the
    // listener, so it presses no Amiga Shift behind the remap's back.
    app.keymap
        .keyboard_mut()
        .set(KeyCode::ShiftLeft, Some(0x63));
    raw(&mut app, KeyCode::ShiftLeft, true);
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));
    assert!(!rawkey_is_held(&app.held_rawkeys, 0x63));

    // A host Shift moved onto Alt is still the listener's, sides apart.
    app.keymap
        .keyboard_mut()
        .set(KeyCode::ShiftRight, Some(AMIGA_RAWKEY_LEFT_ALT));
    raw(&mut app, KeyCode::ShiftRight, true);
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));
    app.update_host_modifiers(ModifiersState::SHIFT);
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));
    raw(&mut app, KeyCode::ShiftRight, false);
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));
}

#[test]
fn raw_device_events_never_route_an_ordinary_key_remapped_onto_a_qualifier() {
    // With S remapped onto Left Shift, Alt+S is still the window's
    // screenshot shortcut. The raw-device listener sees S go down too;
    // were it to route S by its remap target it would press the guest's
    // Shift for a key the window kept for itself.
    let mut app = test_app();
    app.main_window_focused = true;
    app.keymap
        .keyboard_mut()
        .set(KeyCode::KeyS, Some(AMIGA_RAWKEY_LEFT_SHIFT));
    app.keymap
        .keyboard_mut()
        .set(KeyCode::CapsLock, Some(AMIGA_RAWKEY_RIGHT_ALT));
    for code in [KeyCode::KeyS, KeyCode::CapsLock] {
        app.handle_raw_device_key_event(RawKeyEvent {
            physical_key: PhysicalKey::Code(code),
            state: ElementState::Pressed,
        });
    }
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_ALT));
    assert!(!app.raw_device_held_rawkeys.iter().any(|held| *held));
}

#[test]
fn an_amiga_key_stays_down_until_its_last_host_key_goes_up() {
    let mut app = test_app();
    app.main_window_focused = true;
    // Caps Lock as a second Ctrl, both held, Left Ctrl let go first.
    app.keymap.keyboard_mut().set(KeyCode::CapsLock, Some(0x63));
    app.handle_host_amiga_key(KeyCode::CapsLock, true);
    app.handle_host_amiga_key(KeyCode::ControlLeft, true);
    app.handle_host_amiga_key(KeyCode::ControlLeft, false);
    assert!(
        app.emu.bus().keyboard.is_held(0x63),
        "Caps Lock still holds Ctrl"
    );
    app.handle_host_amiga_key(KeyCode::CapsLock, false);
    assert!(!app.emu.bus().keyboard.is_held(0x63));

    // The built-in aliases share keys the same way: Right Ctrl and Right
    // Super both type Right Amiga.
    app.handle_host_amiga_key(KeyCode::ControlRight, true);
    app.handle_host_amiga_key(KeyCode::SuperRight, true);
    app.handle_host_amiga_key(KeyCode::SuperRight, false);
    assert!(app.emu.bus().keyboard.is_held(0x67));
    app.handle_host_amiga_key(KeyCode::ControlRight, false);
    assert!(!app.emu.bus().keyboard.is_held(0x67));

    // A release goes to the Amiga key its press went to, even if the map
    // moved the host key while it was down.
    app.handle_host_amiga_key(KeyCode::KeyA, true);
    app.keymap.keyboard_mut().set(KeyCode::KeyA, Some(0x5F));
    app.handle_host_amiga_key(KeyCode::KeyA, false);
    assert!(!app.amiga_rawkey_held(0x20));
    assert!(!app.live_input_held());
}

#[test]
fn applying_a_new_map_forgets_raw_qualifier_state_recorded_under_the_old() {
    // Left Shift held on a raw-device host while a map moving it onto Ctrl
    // is applied: its release now translates to Ctrl, so the raw Shift bit
    // set by the press would never clear, and would block modifier-state
    // cleanup of both guest Shifts from then on.
    let mut app = test_app();
    app.main_window_focused = true;
    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::ShiftLeft),
        state: ElementState::Pressed,
    });
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));

    let mut map = app.keymap.clone();
    map.keyboard_mut().set(KeyCode::ShiftLeft, Some(0x63));
    app.apply_input_map(map);
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));
    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::ShiftLeft),
        state: ElementState::Released,
    });
    assert!(!app.raw_device_held_rawkeys.iter().any(|held| *held));

    app.handle_amiga_key_event(AMIGA_RAWKEY_RIGHT_SHIFT, true);
    app.update_host_modifiers(ModifiersState::empty());
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_SHIFT));
}

#[test]
fn host_key_holds_release_on_the_last_holder_and_heal_stale_entries() {
    let mut holds = super::HostKeyHolds::default();
    holds.press(KeyCode::CapsLock, 0x63, false);
    holds.press(KeyCode::ControlLeft, 0x63, true);
    // A second report of the same press (window and raw device) is one hold.
    holds.press(KeyCode::ControlLeft, 0x63, true);
    assert_eq!(holds.release(KeyCode::ControlLeft, Some(0x63)), None);
    assert_eq!(holds.rawkey_of(KeyCode::CapsLock), Some(0x63));
    assert_eq!(holds.release(KeyCode::CapsLock, Some(0x62)), Some(0x63));
    // A release with no press on record falls back to the map.
    assert_eq!(holds.release(KeyCode::KeyA, Some(0x20)), Some(0x20));
    assert_eq!(holds.release(KeyCode::KeyA, None), None);

    // A holder whose release was lost (the machine was reset under it) is
    // dropped by the next press of its key, which finds the key up: it
    // must not keep that key down after the new holder lets go.
    holds.press(KeyCode::CapsLock, 0x63, false);
    holds.press(KeyCode::ControlLeft, 0x63, false);
    assert_eq!(holds.release(KeyCode::ControlLeft, None), Some(0x63));
    assert_eq!(holds.rawkey_of(KeyCode::CapsLock), None);
}

#[test]
fn raw_device_alt_hold_blocks_altgr_aggregate_cleanup() {
    let mut app = test_app();
    app.main_window_focused = true;

    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::AltLeft),
        state: ElementState::Pressed,
    });
    app.update_host_modifiers(ModifiersState::ALT);
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));

    app.update_host_modifiers(ModifiersState::empty());
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));

    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::AltRight),
        state: ElementState::Pressed,
    });
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_ALT));

    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::AltLeft),
        state: ElementState::Released,
    });
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_ALT));
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_ALT));
}

#[test]
fn raw_device_release_clears_one_side_while_aggregate_modifier_remains() {
    let mut app = test_app();
    app.main_window_focused = true;

    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::ShiftLeft),
        state: ElementState::Pressed,
    });
    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::ShiftRight),
        state: ElementState::Pressed,
    });
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_SHIFT));

    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::ShiftLeft),
        state: ElementState::Released,
    });
    app.update_host_modifiers(ModifiersState::SHIFT);
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_LEFT_SHIFT));
    assert!(rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_SHIFT));

    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::ShiftRight),
        state: ElementState::Released,
    });
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_SHIFT));
}

#[test]
fn raw_device_alt_right_respects_keyboard_joystick_ownership() {
    let mut app = test_app();
    app.main_window_focused = true;
    app.set_joystick_input_mode(JoystickInputMode::Keyboard);

    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::AltRight),
        state: ElementState::Pressed,
    });
    assert!(app.keyboard_joy_held[0].is_set(KeyCode::AltRight));
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_ALT));

    app.handle_raw_device_key_event(RawKeyEvent {
        physical_key: PhysicalKey::Code(KeyCode::AltRight),
        state: ElementState::Released,
    });
    assert!(!app.keyboard_joy_held[0].is_set(KeyCode::AltRight));
    assert!(!rawkey_is_held(&app.held_rawkeys, AMIGA_RAWKEY_RIGHT_ALT));
}

#[test]
fn keyboard_joystick_mapping_matches_fsuae_controls() {
    use crate::keymap::JoyControl as C;
    let map = crate::keymap::KeyMap::default();
    // Mapping 0: the FS-UAE-compatible cursor-key layout.
    for (code, control) in [
        (KeyCode::ArrowUp, C::Up),
        (KeyCode::ArrowDown, C::Down),
        (KeyCode::ArrowLeft, C::Left),
        (KeyCode::ArrowRight, C::Right),
        (KeyCode::ControlRight, C::Fire),
        (KeyCode::AltRight, C::Fire),
        (KeyCode::ControlLeft, C::Fire),
        (KeyCode::AltLeft, C::Button2),
        (KeyCode::KeyC, C::Fire),
        (KeyCode::KeyX, C::Button2),
        (KeyCode::KeyD, C::Green),
        (KeyCode::KeyS, C::Yellow),
        (KeyCode::Enter, C::Play),
        (KeyCode::KeyZ, C::Rewind),
        (KeyCode::KeyA, C::Forward),
    ] {
        assert_eq!(map.lookup(code), Some((0, control)), "{code:?}");
    }
    // Mapping 1: the numpad layout for the second controller, collision
    // free against mapping 0's letters.
    for (code, control) in [
        (KeyCode::Numpad8, C::Up),
        (KeyCode::Numpad2, C::Down),
        (KeyCode::Numpad4, C::Left),
        (KeyCode::Numpad6, C::Right),
        (KeyCode::Numpad0, C::Fire),
        (KeyCode::NumpadDecimal, C::Button2),
        (KeyCode::NumpadEnter, C::Play),
    ] {
        assert_eq!(map.lookup(code), Some((1, control)), "{code:?}");
    }
    assert_eq!(map.lookup(KeyCode::Space), None);
}

#[test]
fn keyboard_joystick_fire_aliases_release_independently() {
    let map = crate::keymap::KeyMap::default();
    let mapping = map.mapping(0);
    let mut held = crate::keymap::HeldKeys::default();
    held.set(KeyCode::ControlRight, true);
    held.set(KeyCode::KeyC, true);
    held.set(KeyCode::ControlLeft, true);
    assert!(mapping.joystick_state(&held).fire);

    held.set(KeyCode::ControlRight, false);
    assert!(mapping.joystick_state(&held).fire);

    held.set(KeyCode::KeyC, false);
    assert!(mapping.joystick_state(&held).fire);

    held.set(KeyCode::ControlLeft, false);
    assert!(!mapping.joystick_state(&held).fire);
}

#[test]
fn keyboard_joystick_second_button_aliases_release_independently() {
    let map = crate::keymap::KeyMap::default();
    let mapping = map.mapping(0);
    let mut held = crate::keymap::HeldKeys::default();
    held.set(KeyCode::KeyX, true);
    held.set(KeyCode::AltLeft, true);
    assert!(mapping.joystick_state(&held).button2);

    held.set(KeyCode::KeyX, false);
    assert!(mapping.joystick_state(&held).button2);

    held.set(KeyCode::AltLeft, false);
    assert!(!mapping.joystick_state(&held).button2);
}

#[test]
fn port_devices_have_the_controls_their_pins_carry() {
    use crate::bus::PortDevice as D;
    use crate::keymap::{JoyControl as C, CONTROLS};
    for control in CONTROLS {
        assert!(control.on_device(D::Cd32Pad), "{control:?}");
        let stick = matches!(
            control,
            C::Up | C::Down | C::Left | C::Right | C::Fire | C::Button2
        );
        assert_eq!(control.on_device(D::Joystick), stick, "{control:?}");
        // The key-driven mouse: motion, and its three buttons.
        let mouse = stick || control == C::Green;
        assert_eq!(control.on_device(D::Mouse), mouse, "{control:?}");
        assert_eq!(control.on_device(D::GamepadMouse), mouse, "{control:?}");
        for device in [D::Analogue, D::LightPen, D::None] {
            assert!(!control.on_device(device), "{control:?} on {device:?}");
        }
    }
}

/// The host keyboard as the main window feeds it to the machine: the
/// keyboard joystick first, then the Amiga keyboard.
fn feed_host_key(app: &mut super::App, code: KeyCode, pressed: bool) {
    if !app.handle_keyboard_joystick_key(code, pressed) {
        if let Some(rawkey) = app.amiga_rawkey_for(code) {
            app.handle_live_amiga_key_event(rawkey, pressed);
        }
    }
}

#[test]
fn keyboard_joystick_leaves_cd32_button_keys_typing_on_a_plain_joystick() {
    use crate::bus::PortDevice as D;
    const RETURN: u8 = 0x44;
    let mut app = test_app();
    app.emu.bus_mut().input.set_port_device(0, D::Mouse);
    app.emu.bus_mut().input.set_port_device(1, D::Joystick);
    app.set_joystick_input_mode(JoystickInputMode::Keyboard);
    assert!(app.keyboard_mapping_active(0));

    // Play is a CD32 pad button: a plain joystick has no use for it, so
    // Return stays the Amiga's Return key, as a typed prompt needs.
    feed_host_key(&mut app, KeyCode::Enter, true);
    assert!(app.amiga_rawkey_held(RETURN));
    assert!(!app.keyboard_joy_held[0].is_set(KeyCode::Enter));
    feed_host_key(&mut app, KeyCode::Enter, false);
    assert!(!app.amiga_rawkey_held(RETURN));
    // The joystick's own controls are still the joystick's.
    feed_host_key(&mut app, KeyCode::KeyC, true);
    assert!(app.emu.bus().input.ports[1].fire);
    assert!(!app.amiga_rawkey_held(positional_rawkey(KeyCode::KeyC).unwrap()));
    feed_host_key(&mut app, KeyCode::KeyC, false);
    assert!(!app.emu.bus().input.ports[1].fire);

    // A CD32 pad has Play, so there Return presses it instead.
    app.emu.bus_mut().input.set_port_device(1, D::Cd32Pad);
    feed_host_key(&mut app, KeyCode::Enter, true);
    assert!(!app.amiga_rawkey_held(RETURN));
    assert!(app.keyboard_joystick_state(0).play);
    // A press it took is its to release, whatever the port holds by then.
    app.emu.bus_mut().input.set_port_device(1, D::Joystick);
    assert!(app.handle_keyboard_joystick_key(KeyCode::Enter, false));
    assert!(!app.keyboard_joystick_state(0).play);
    assert!(!app.amiga_rawkey_held(RETURN));

    // A key-driven mouse takes green as its middle button, and nothing
    // else of the pad's.
    app.emu.bus_mut().input.set_port_device(1, D::Mouse);
    assert_eq!(app.host_routing().keyboard, Some(1));
    assert!(app.handle_keyboard_joystick_key(KeyCode::KeyD, true));
    assert!(app.handle_keyboard_joystick_key(KeyCode::KeyD, false));
    feed_host_key(&mut app, KeyCode::Enter, true);
    assert!(app.amiga_rawkey_held(RETURN));
    feed_host_key(&mut app, KeyCode::Enter, false);

    // The numpad mapping's Enter is Play too: numpad Enter on a joystick.
    app.emu.bus_mut().input.set_port_device(0, D::Joystick);
    app.emu.bus_mut().input.set_port_device(1, D::Joystick);
    assert!(app.keyboard_mapping_active(1));
    let enter = positional_rawkey(KeyCode::NumpadEnter).unwrap();
    feed_host_key(&mut app, KeyCode::NumpadEnter, true);
    assert!(app.amiga_rawkey_held(enter));
    feed_host_key(&mut app, KeyCode::NumpadEnter, false);
    assert!(!app.amiga_rawkey_held(enter));
}

#[test]
fn joystick_input_mode_toggles_between_two_explicit_modes() {
    // The toggle flips directly between the two modes; there is no hidden
    // auto-detect state.
    assert_eq!(
        JoystickInputMode::Gamepad.next(),
        JoystickInputMode::Keyboard
    );
    assert_eq!(
        JoystickInputMode::Keyboard.next(),
        JoystickInputMode::Gamepad
    );
}

#[test]
fn host_routing_assigns_sources_by_device_and_mode() {
    use super::HostRouting;
    use crate::bus::PortDevice;
    fn routing(
        mouse: Option<usize>,
        gamepad: Option<usize>,
        keyboard: Option<usize>,
        keyboard2: Option<usize>,
    ) -> HostRouting {
        HostRouting {
            mouse,
            gamepad,
            additional_gamepads: [None; 3],
            gamepad_mouse: None,
            keyboard,
            keyboard2,
        }
    }
    let mut app = test_app();
    let set = |app: &mut super::App, p0: PortDevice, p1: PortDevice| {
        app.emu.bus_mut().input.set_port_device(0, p0);
        app.emu.bus_mut().input.set_port_device(1, p1);
    };

    // Stock wiring (mouse + joystick): the mode picks the single source
    // for port 2 (index 1); the cursor-key mapping owns its keys exactly
    // when some port routes to it.
    set(&mut app, PortDevice::Mouse, PortDevice::Joystick);
    app.joystick_input_mode = JoystickInputMode::Gamepad;
    assert_eq!(app.host_routing(), routing(Some(0), Some(1), None, None));
    assert!(!app.keyboard_mapping_active(0));
    app.joystick_input_mode = JoystickInputMode::Keyboard;
    assert_eq!(app.host_routing(), routing(Some(0), None, Some(1), None));
    assert!(app.keyboard_mapping_active(0));

    // Swapped wiring: the sources follow the devices, wherever they are.
    set(&mut app, PortDevice::Cd32Pad, PortDevice::Mouse);
    app.joystick_input_mode = JoystickInputMode::Gamepad;
    assert_eq!(app.host_routing(), routing(Some(1), Some(0), None, None));
    assert_eq!(app.mouse_port(), Some(1));

    // Two joysticks (two-player): the gamepad -- backed by the numpad
    // mapping -- and the cursor-key mapping drive one each; the mode
    // picks which pair gets the lower-numbered port.
    set(&mut app, PortDevice::Joystick, PortDevice::Joystick);
    let mut two_pads = routing(None, Some(0), Some(1), Some(0));
    two_pads.additional_gamepads[0] = Some(1);
    assert_eq!(app.host_routing(), two_pads);
    assert!(app.keyboard_mapping_active(1));
    app.joystick_input_mode = JoystickInputMode::Keyboard;
    assert_eq!(app.host_routing(), routing(None, Some(1), Some(0), Some(1)));
    assert_eq!(app.mouse_port(), None, "no mouse port in a two-stick setup");

    // Two mice: the host mouse takes port 1; the second mouse is
    // keyboard-driven in Keyboard mode and undriven in Gamepad mode (a
    // pad cannot be a pointer, and the keyboard keeps passing through).
    set(&mut app, PortDevice::Mouse, PortDevice::Mouse);
    assert_eq!(app.host_routing(), routing(Some(0), None, Some(1), None));
    app.joystick_input_mode = JoystickInputMode::Gamepad;
    assert_eq!(app.host_routing(), routing(Some(0), None, None, None));

    // No host-drivable port besides the mouse: neither joystick source
    // engages and the keyboard passes through to the Amiga.
    set(&mut app, PortDevice::Mouse, PortDevice::Analogue);
    app.joystick_input_mode = JoystickInputMode::Keyboard;
    assert_eq!(app.host_routing(), routing(Some(0), None, None, None));
    assert!(!app.keyboard_mapping_active(0));
}

/// A gamepad spent on the mouse is not also a joystick, and the mode it
/// displaces is only displaced while it is chosen.
#[test]
fn a_gamepad_mouse_takes_the_pad_off_the_joystick() {
    use crate::bus::PortDevice;
    use crate::video::window::{host_routing_for, HostRouting};

    let routing = |devices, mode| host_routing_for(devices, mode);
    let devices = [PortDevice::GamepadMouse, PortDevice::Joystick];
    // The pad drives the mouse in port 1; port 2's joystick falls to the
    // keyboard rather than being left with nothing.
    assert_eq!(
        routing(devices, JoystickInputMode::Gamepad),
        HostRouting {
            mouse: Some(0),
            gamepad: None,
            additional_gamepads: [None; 3],
            gamepad_mouse: Some(0),
            keyboard: Some(1),
            keyboard2: None,
        }
    );
    // The mode itself is untouched: it is what the ports go back to the
    // moment the mouse stops being a gamepad's.
    assert_eq!(
        routing(devices, JoystickInputMode::Keyboard),
        routing(devices, JoystickInputMode::Gamepad),
        "with the pad on the mouse, both modes leave the joystick to the keyboard"
    );
    let plain = [PortDevice::Mouse, PortDevice::Joystick];
    assert_eq!(
        routing(plain, JoystickInputMode::Gamepad),
        HostRouting {
            mouse: Some(0),
            gamepad: Some(1),
            additional_gamepads: [None; 3],
            gamepad_mouse: None,
            keyboard: None,
            keyboard2: None,
        },
        "and switching the mouse back hands the pad its joystick again"
    );
}

/// The pad moves the mouse the machine already has: the counters move,
/// and its buttons are the mouse's.
#[test]
fn a_gamepad_mouse_moves_the_mouse_it_is_plugged_into() {
    use crate::bus::PortDevice;
    use crate::gamepad::{JoystickState, PadState};

    let mut app = test_app();
    app.emu
        .bus_mut()
        .input
        .set_port_device(0, PortDevice::GamepadMouse);
    let counters = |app: &super::App| {
        let p = &app.emu.bus().input.ports[0];
        (p.counter_x, p.counter_y)
    };
    let before = counters(&app);

    // A stick held right, for two passes: the first only starts the
    // clock, and the second is the one that has a span to move over.
    let pad = PadState {
        joystick: JoystickState {
            fire: true,
            ..Default::default()
        },
        stick: (1.0, 0.0),
        ..Default::default()
    };
    app.apply_pad_mouse_state(0, pad);
    std::thread::sleep(std::time::Duration::from_millis(20));
    app.apply_pad_mouse_state(0, pad);
    let after = counters(&app);
    assert_ne!(after.0, before.0, "the pointer moved across");
    assert_eq!(after.1, before.1, "and not down");
    assert!(app.emu.bus().input.ports[0].fire, "fire is the left button");

    // Let go, and the button goes with it.
    app.release_pad_mouse(0);
    assert!(!app.emu.bus().input.ports[0].fire);
}

/// A finished calibration hands its own buttons to the pad once the
/// session says a hold has asked for them, and lands on Cancel.
#[test]
fn a_handed_over_calibration_puts_the_marker_on_cancel() {
    use crate::video::nav::NavTarget;
    use crate::video::ui::{Panel, UiControl};

    let mut app = test_app();
    app.ui.panel = Some(Panel::Calibration(
        crate::gamepad::CalibrationSession::finished_for_test(),
    ));
    assert!(
        app.calibration_pad_drives().is_none(),
        "the panel keeps the pad while its bindings are being tested"
    );
    if let Some(Panel::Calibration(session)) = app.ui.panel.as_mut() {
        session.hand_over_for_test();
    }
    assert!(app.calibration_pad_drives().is_some(), "handed over");
    assert_eq!(
        app.nav.focus(),
        Some(NavTarget::Ui(UiControl::CalCancel)),
        "and the marker starts on Cancel"
    );
    // The control that completed the hold is very often Fire. Arriving
    // with it down must not read as a press, or Cancel is chosen the
    // instant the pad is handed the buttons.
    let held = crate::gamepad::JoystickState {
        fire: true,
        ..Default::default()
    };
    app.seed_pad_nav(held);
    app.pad_drives_interface(held, None);
    assert_eq!(
        app.nav.focus(),
        Some(NavTarget::Ui(UiControl::CalCancel)),
        "a control already down does not press on arrival"
    );
    assert!(app.ui.panel.is_some(), "and the panel is still up");
    // Save is a place to stand only once every step is captured, which
    // it is here; Skip never is once there is nothing left to skip.
    assert!(crate::video::ui::control_live(&app.ui, UiControl::CalSave));
    assert!(!crate::video::ui::control_live(&app.ui, UiControl::CalSkip));
}

/// Left off the R/W cell of a disk nobody has ticked returns to the row,
/// there being no attach cell in between to return to.
#[test]
fn left_off_an_unticked_disks_cell_returns_to_its_row() {
    use crate::bus::PortDevice;
    use crate::video::launcher::LauncherTab;
    use crate::video::nav::{Dir, NavTarget};
    use crate::video::ui::UiControl;

    let mut app = test_app();
    app.open_launcher();
    let state = app.launcher_state_mut().expect("the launcher is open");
    state.tab = LauncherTab::HostDisk;
    state.setup.fake_host_disks(4);
    app.emu
        .bus_mut()
        .input
        .set_port_device(0, PortDevice::Mouse);
    app.nav
        .show(Some(NavTarget::Ui(UiControl::LauncherHostDiskWritable(0))));
    app.nav_move(Dir::Left, None);
    assert_eq!(
        app.nav.focus(),
        Some(NavTarget::Ui(UiControl::LauncherHostDiskSelect(0))),
        "and not out of the page altogether"
    );
}

#[test]
fn numpad_mapping_stands_in_for_the_missing_gamepad() {
    use crate::bus::PortDevice;
    let mut app = test_app();
    app.emu
        .bus_mut()
        .input
        .set_port_device(0, PortDevice::Joystick);
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, PortDevice::Joystick);
    app.joystick_input_mode = JoystickInputMode::Gamepad;

    // No physical pad in the test rig: the numpad mapping drives the
    // gamepad port (port 1) while the cursor-key mapping drives port 2,
    // so both players work from one keyboard.
    app.keyboard_joy_held[1].set(KeyCode::Numpad8, true);
    app.keyboard_joy_held[0].set(KeyCode::ArrowDown, true);
    app.keyboard_joy_held[0].set(KeyCode::ControlRight, true);
    app.pump_joystick_input();
    assert!(app.emu.bus().input.ports[0].up, "numpad drives port 1");
    assert!(!app.emu.bus().input.ports[0].down);
    assert!(
        app.emu.bus().input.ports[1].down,
        "cursor keys drive port 2"
    );
    assert!(app.emu.bus().input.ports[1].fire);
}

#[test]
fn gamepad_quit_hotkey_requires_a_sustained_hold() {
    let mut app = test_app();

    // Held: the hold starts and a countdown OSD appears, but no exit is
    // requested before the hold completes.
    app.track_gamepad_quit_hold(true);
    assert!(app.gamepad_quit_hold.is_some());
    assert!(!app.quit_requested);
    assert!(app
        .osd
        .as_ref()
        .is_some_and(|osd| osd.text.starts_with(super::GAMEPAD_QUIT_OSD_PREFIX)));

    // Released early: the hold is cancelled and the countdown withdrawn.
    app.track_gamepad_quit_hold(false);
    assert!(app.gamepad_quit_hold.is_none());
    assert!(app.osd.is_none());
    assert!(!app.quit_requested);

    // A release with no hold in progress leaves an unrelated OSD alone.
    app.show_osd("Input mapping saved");
    app.track_gamepad_quit_hold(false);
    assert!(app.osd.is_some());

    // A hold that has lasted the full duration requests the exit.
    app.gamepad_quit_hold = Some(std::time::Instant::now() - super::GAMEPAD_QUIT_HOLD);
    app.track_gamepad_quit_hold(true);
    assert!(app.quit_requested);
}

#[test]
fn autofire_pulses_a_held_fire_button_and_leaves_the_rest_alone() {
    use crate::bus::PortDevice;
    let mut app = test_app();
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, PortDevice::Joystick);
    app.joystick_input_mode = JoystickInputMode::Keyboard;
    app.keyboard_joy_held[0].set(KeyCode::ControlRight, true);
    app.keyboard_joy_held[0].set(KeyCode::ArrowRight, true);
    app.keyboard_joy_held[0].set(KeyCode::KeyX, true);

    // Off: a held fire button is simply held.
    app.autofire_hz = 0;
    app.pump_joystick_input();
    assert!(app.emu.bus().input.ports[1].fire);

    // On: fire alternates as emulated time passes, while the direction and
    // the second button stay steady -- only fire is gated. At 16 Hz a half
    // period is under two PAL frames, so a handful of frames covers several.
    app.autofire_hz = 16;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..10 {
        app.pump_joystick_input();
        seen.insert(app.emu.bus().input.ports[1].fire);
        assert!(app.emu.bus().input.ports[1].right, "direction is not gated");
        assert!(
            app.emu.bus().input.ports[1].button2,
            "the second button is not gated"
        );
        app.emu.step_frame().expect("frame");
    }
    assert_eq!(
        seen.len(),
        2,
        "autofire should both assert and release the fire line"
    );

    // Releasing fire releases it regardless of the autofire phase.
    app.keyboard_joy_held[0].set(KeyCode::ControlRight, false);
    for _ in 0..6 {
        app.pump_joystick_input();
        assert!(!app.emu.bus().input.ports[1].fire);
        app.emu.step_frame().expect("frame");
    }
}

#[test]
fn autofire_does_not_gate_scripted_joystick_input() {
    use crate::bus::PortDevice;
    // A --joy-after / control-protocol run must replay the events it was
    // given, verbatim: autofire is a live-input convenience only.
    let mut app = test_app();
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, PortDevice::Joystick);
    app.autofire_hz = 16;
    app.auto_joy_held[1].set(super::JoyButtonKind::Red, true);
    app.auto_joy_engaged[1] = true;
    for _ in 0..12 {
        app.apply_auto_joy_state(1);
        assert!(app.emu.bus().input.ports[1].fire);
        app.emu.step_frame().expect("frame");
    }
}

#[test]
fn input_mapping_panel_rebinds_only_on_save() {
    let mut app = test_app();
    app.open_input_mapping();

    let fire_index = crate::keymap::CONTROLS
        .iter()
        .position(|c| *c == crate::keymap::JoyControl::Fire)
        .unwrap();

    // Arming a row and pressing a key binds it in the panel's working copy
    // only; the live map is untouched until Save.
    app.activate_ui_control(UiControl::RemapBind(fire_index));
    assert!(
        app.ui_handle_key(KeyCode::KeyQ, None, None),
        "capture eats the key"
    );
    assert_eq!(
        app.keymap.lookup(KeyCode::KeyQ),
        None,
        "the live map must not change before Save"
    );

    app.activate_ui_control(UiControl::RemapSave);
    assert_eq!(
        app.keymap.lookup(KeyCode::KeyQ),
        Some((0, crate::keymap::JoyControl::Fire))
    );
    assert!(app.ui.panel.is_none(), "Save closes the panel");

    // The new binding drives the port.
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, crate::bus::PortDevice::Joystick);
    app.joystick_input_mode = JoystickInputMode::Keyboard;
    assert!(app.handle_keyboard_joystick_key(KeyCode::KeyQ, true));
    assert!(app.emu.bus().input.ports[1].fire);
    app.handle_keyboard_joystick_key(KeyCode::KeyQ, false);

    // The Amiga Keys tab edits the keyboard remap the same way: in the
    // working copy until Save.
    let ctrl = crate::keymap::AMIGA_KEYS
        .iter()
        .position(|key| key.rawkey == 0x63)
        .unwrap();
    app.open_input_mapping();
    app.activate_ui_control(UiControl::RemapKeysTab);
    app.activate_ui_control(UiControl::RemapKeyBind(ctrl));
    assert!(app.ui_handle_key(KeyCode::CapsLock, None, None));
    assert_eq!(
        app.amiga_rawkey_for(KeyCode::CapsLock),
        Some(0x62),
        "the live remap must not change before Save"
    );
    // A key held when Save lands is let go under the map it went down
    // with, not released later as whatever the new map makes it.
    app.main_window_focused = true;
    app.handle_host_amiga_key(KeyCode::KeyA, true);
    assert!(app.amiga_rawkey_held(0x20));
    app.activate_ui_control(UiControl::RemapSave);
    assert!(!app.amiga_rawkey_held(0x20), "Save lets go of held keys");
    assert_eq!(app.amiga_rawkey_for(KeyCode::CapsLock), Some(0x63));
    let reloaded = crate::keymap::KeyMap::load();
    assert_eq!(
        reloaded.keyboard().rawkey_for(KeyCode::CapsLock),
        Some(0x63)
    );

    app.open_input_mapping();
    app.activate_ui_control(UiControl::RemapKeysTab);
    app.activate_ui_control(UiControl::RemapDefaults);
    app.activate_ui_control(UiControl::RemapSave);
    assert!(app.keymap.keyboard().is_empty());

    // Resetting the controller too restores the complete default map.
    app.open_input_mapping();
    app.activate_ui_control(UiControl::RemapDefaults);
    app.activate_ui_control(UiControl::RemapSave);
    assert_eq!(app.keymap, crate::keymap::KeyMap::default());
    assert_eq!(
        crate::keymap::KeyMap::load(),
        crate::keymap::KeyMap::default()
    );
}

#[test]
fn input_mapping_panel_discards_edits_when_closed() {
    let mut app = test_app();
    let before = app.keymap.clone();
    app.open_input_mapping();
    app.activate_ui_control(UiControl::RemapBind(0));
    app.ui_handle_key(KeyCode::KeyP, None, None);
    // Escape while a row is armed cancels the binding, not the panel.
    app.activate_ui_control(UiControl::RemapBind(0));
    assert!(app.ui_handle_key(KeyCode::Escape, None, None));
    assert!(app.ui.panel.is_some(), "Escape cancelled the capture only");

    app.activate_ui_control(UiControl::PanelClose);
    assert!(app.ui.panel.is_none());
    assert_eq!(app.keymap, before, "closing discards the edits");
}

#[test]
fn input_mapping_amiga_keys_tab_arms_pages_and_resets() {
    let mut app = test_app();
    app.open_input_mapping();
    let panel = |app: &super::App| match app.ui.panel.as_ref() {
        Some(Panel::InputMap(panel)) => panel.map.clone(),
        _ => panic!("panel open"),
    };
    let state = |app: &super::App| match app.ui.panel.as_ref() {
        Some(Panel::InputMap(panel)) => (
            panel.amiga_keys,
            panel.page,
            panel.capturing,
            panel.capturing_key,
        ),
        _ => panic!("panel open"),
    };

    // A controller row armed, then the tab switched: the capture belongs
    // to the tab it was armed on.
    app.activate_ui_control(UiControl::RemapBind(0));
    app.activate_ui_control(UiControl::RemapKeysTab);
    assert_eq!(state(&app), (true, 0, None, None));

    // The pages stop at both ends.
    app.activate_ui_control(UiControl::RemapKeysPage(false));
    assert_eq!(state(&app).1, 0);
    let last = super::ui::input_map_key_pages() - 1;
    for _ in 0..last + 3 {
        app.activate_ui_control(UiControl::RemapKeysPage(true));
    }
    assert_eq!(state(&app).1, last);

    // A key that cannot be remapped leaves the row armed; Escape cancels
    // the capture, not the panel.
    let help = crate::keymap::AMIGA_KEYS
        .iter()
        .position(|key| key.rawkey == 0x5F)
        .unwrap();
    app.activate_ui_control(UiControl::RemapKeyBind(help));
    assert!(app.ui_handle_key(KeyCode::Fn, None, None));
    assert_eq!(state(&app).3, Some(help));
    assert!(app.ui_handle_key(KeyCode::Escape, None, None));
    assert_eq!(state(&app).3, None);
    assert!(app.ui.panel.is_some());

    app.activate_ui_control(UiControl::RemapKeyBind(help));
    app.ui_handle_key(KeyCode::Insert, None, None);
    assert_eq!(
        panel(&app).keyboard().rawkey_for(KeyCode::Insert),
        Some(0x5F)
    );
    app.activate_ui_control(UiControl::RemapKeyReset(help));
    assert!(panel(&app).keyboard().is_empty());

    // Defaults on each kind of tab restores only that half of the map.
    app.activate_ui_control(UiControl::RemapKeyBind(help));
    app.ui_handle_key(KeyCode::Insert, None, None);
    app.activate_ui_control(UiControl::RemapSet(0));
    app.activate_ui_control(UiControl::RemapClear(0));
    app.activate_ui_control(UiControl::RemapKeysTab);
    app.activate_ui_control(UiControl::RemapDefaults);
    assert!(panel(&app).keyboard().is_empty());
    assert_ne!(
        panel(&app).mapping(0),
        crate::keymap::KeyMap::default().mapping(0),
        "the keyboard's Defaults leaves the controller edits"
    );
    app.activate_ui_control(UiControl::RemapKeyBind(help));
    app.ui_handle_key(KeyCode::Insert, None, None);
    app.activate_ui_control(UiControl::RemapSet(0));
    app.activate_ui_control(UiControl::RemapDefaults);
    assert_eq!(
        panel(&app).mapping(0),
        crate::keymap::KeyMap::default().mapping(0)
    );
    assert_eq!(
        panel(&app).keyboard().rawkey_for(KeyCode::Insert),
        Some(0x5F)
    );

    // Closing discards it all.
    let before = app.keymap.clone();
    app.activate_ui_control(UiControl::PanelClose);
    assert_eq!(app.keymap, before);
}

#[test]
fn input_mapping_panel_clears_and_switches_mappings() {
    let mut app = test_app();
    app.open_input_mapping();
    let Some(Panel::InputMap(panel)) = app.ui.panel.as_ref() else {
        panic!("panel open");
    };
    assert_eq!(panel.mapping, 0);

    app.activate_ui_control(UiControl::RemapClear(0));
    let Some(Panel::InputMap(panel)) = app.ui.panel.as_ref() else {
        panic!("panel open");
    };
    assert_eq!(
        panel
            .map
            .mapping(0)
            .binding_text(crate::keymap::CONTROLS[0]),
        "-"
    );

    // Switching mapping leaves the other one's edits alone.
    app.activate_ui_control(UiControl::RemapSet(1));
    let Some(Panel::InputMap(panel)) = app.ui.panel.as_ref() else {
        panic!("panel open");
    };
    assert_eq!(panel.mapping, 1);
    assert!(panel.capturing.is_none(), "switching disarms the capture");
    assert_ne!(
        panel
            .map
            .mapping(1)
            .binding_text(crate::keymap::CONTROLS[0]),
        "-"
    );
}

/// Walk the open menu by label and pick the row at the end of the path.
fn pick_menu(app: &mut super::App, path: &[&str]) {
    let mut rows: &[crate::video::menu::MenuRow] = &app.ui.menu_rows;
    let mut nav_path = Vec::new();
    for (depth, label) in path.iter().enumerate() {
        let index = rows
            .iter()
            .position(|r| r.label == *label)
            .unwrap_or_else(|| panic!("no row {label:?} at depth {depth}"));
        if depth + 1 == path.len() {
            app.ui.menu_nav.open_path(nav_path, Some(index));
            app.activate_menu_row(None);
            return;
        }
        rows = rows[index].children().expect("a level to descend into");
        nav_path.push(index);
    }
}

/// The game page's walk, through the window's own rules rather than
/// the geometry under them: a row is as wide as its box and its tick is
/// drawn inside it, so every step across this page is one the window
/// names, and each of them has been got wrong at least once.
#[test]
#[cfg(feature = "game-library")]
fn the_game_page_walks_from_the_button_that_opens_it() {
    use crate::video::launcher::LauncherTab;
    use crate::video::nav::{Dir, NavTarget};
    use crate::video::ui::UiControl;

    let mut app = test_app();
    app.open_launcher();
    let state = app.launcher_state_mut().expect("the launcher is open");
    state.tab = LauncherTab::WhdloadLibrary;
    state.library.games =
        crate::gamelib::Library::of_titles((0..40).map(|i| format!("Game {i:03}")));
    for i in 0..3 {
        let title = format!("Game {i:03}");
        state.library.db.toggle_favourite(&title, &title);
    }
    app.nav.show(Some(NavTarget::Ui(UiControl::LauncherTab(
        LauncherTab::WhdloadLibrary,
    ))));
    fn walk(app: &mut super::App, dir: Dir) -> Option<NavTarget> {
        // These are individual presses, not one held scroll. Keep the
        // wall-clock accelerator out of the navigation assertions.
        app.launcher_state_mut()
            .unwrap()
            .library
            .scroll_rate
            .reset();
        app.nav_move(dir, None);
        app.nav.focus()
    }
    // Up and down inside a list are the list's own, so they go in by
    // the same door a key does rather than straight to the focus.
    fn press(app: &mut super::App, code: winit::keyboard::KeyCode) {
        app.launcher_state_mut()
            .unwrap()
            .library
            .scroll_rate
            .reset();
        app.ui_handle_key(code, None, None);
    }
    let at = |control| Some(NavTarget::Ui(control));

    // Right off the button opens the page on its letters, not on the
    // row of sibling pages every other page opens on: this page is a
    // list, and the letters are how a list is got about.
    assert_eq!(
        walk(&mut app, Dir::Right),
        at(UiControl::LauncherLibraryJump(0)),
        "right off the button lands on the first letter"
    );
    assert_eq!(
        walk(&mut app, Dir::Down),
        at(UiControl::LauncherLibraryPick(0))
    );
    // Across a row: its tick, and back off the tick to the row.
    assert_eq!(
        walk(&mut app, Dir::Right),
        at(UiControl::LauncherLibraryFavourite(0))
    );
    assert_eq!(
        walk(&mut app, Dir::Left),
        at(UiControl::LauncherLibraryPick(0))
    );
    // And left off the row goes back up to the letters.
    assert_eq!(
        walk(&mut app, Dir::Left),
        at(UiControl::LauncherLibraryJump(0))
    );
    // Down inside the list moves the list's own selection, and the
    // marker goes with it: one chosen row, never two.
    app.nav
        .show(Some(NavTarget::Ui(UiControl::LauncherLibraryPick(0))));
    for _ in 0..5 {
        press(&mut app, winit::keyboard::KeyCode::ArrowDown);
    }
    assert_eq!(
        app.launcher_state().map(|state| state.library.selected),
        Some(5),
        "the list scrolled"
    );
    assert_eq!(
        app.nav.focus(),
        at(UiControl::LauncherLibraryPick(5)),
        "and the marker is on the row it chose"
    );
    // The same step by the other hand: a pad walks the list through the
    // focus, which is where the walk lives, rather than through the
    // keyboard's own handling of it.
    walk(&mut app, Dir::Down);
    assert_eq!(
        app.launcher_state().map(|state| state.library.selected),
        Some(6),
        "the list moves for a pad too"
    );
    assert_eq!(app.nav.focus(), at(UiControl::LauncherLibraryPick(6)));
    walk(&mut app, Dir::Up);
    assert_eq!(
        app.launcher_state().map(|state| state.library.selected),
        Some(5)
    );
    // Marking a game is done from its tick, and hands the focus back to
    // the game: what was being looked at is the row, not the tick.
    assert_eq!(
        walk(&mut app, Dir::Right),
        at(UiControl::LauncherLibraryFavourite(5))
    );
    app.nav_press(None);
    assert_eq!(
        app.nav.focus(),
        at(UiControl::LauncherLibraryPick(5)),
        "marking a favourite leaves the tick"
    );
    assert!(
        app.launcher_state()
            .is_some_and(|state| state.library.db.favourite_count() == 4),
        "and marked it"
    );
    // Right off a tick leaves the list for the buttons under it, and up
    // off those comes back to the list rather than to the scroll arrow
    // in the corner of the box.
    app.nav
        .show(Some(NavTarget::Ui(UiControl::LauncherLibraryFavourite(0))));
    assert_eq!(
        walk(&mut app, Dir::Right),
        at(UiControl::LauncherLibraryRefresh)
    );
    assert!(matches!(
        walk(&mut app, Dir::Up),
        Some(NavTarget::Ui(UiControl::LauncherLibraryPick(_)))
    ));
    // Under the buttons are the favourites, which is the only way down
    // to them, and right off one of those is Run.
    app.nav
        .show(Some(NavTarget::Ui(UiControl::LauncherLibraryRefresh)));
    assert_eq!(
        walk(&mut app, Dir::Down),
        at(UiControl::LauncherLibraryFavouritePick(0))
    );
    assert_eq!(
        walk(&mut app, Dir::Right),
        at(UiControl::LauncherLibraryFavouriteRemove(0))
    );
    assert_eq!(walk(&mut app, Dir::Right), at(UiControl::LauncherRun));
}

/// A list longer than its box scrolls under the focus, and the focus
/// keeps the column it was walking down.
#[test]
fn the_host_disk_list_scrolls_under_the_focus() {
    use crate::video::launcher::LauncherTab;
    use crate::video::nav::{Dir, NavTarget};
    use crate::video::ui::{UiControl, HOST_DISK_VISIBLE_ROWS};

    let mut app = test_app();
    app.open_launcher();
    let state = app.launcher_state_mut().expect("the launcher is open");
    state.tab = LauncherTab::HostDisk;
    state.setup.fake_host_disks(20);
    let last = HOST_DISK_VISIBLE_ROWS - 1;
    app.nav
        .show(Some(NavTarget::Ui(UiControl::LauncherHostDiskSelect(last))));
    // Off the last row it can show: the list moves, not the focus out
    // of it.
    app.nav_move(Dir::Down, None);
    assert_eq!(
        app.nav.focus(),
        Some(NavTarget::Ui(UiControl::LauncherHostDiskSelect(last + 1))),
        "the next disk down"
    );
    assert_eq!(
        app.launcher_state()
            .map(|state| state.setup.host_disk_scroll()),
        Some(1),
        "and the list scrolled to show it"
    );
    // Back up at the top of the window, the same in reverse.
    for _ in 0..HOST_DISK_VISIBLE_ROWS {
        app.nav_move(Dir::Up, None);
    }
    assert_eq!(
        app.nav.focus(),
        Some(NavTarget::Ui(UiControl::LauncherHostDiskSelect(0))),
    );
    assert_eq!(
        app.launcher_state()
            .map(|state| state.setup.host_disk_scroll()),
        Some(0),
        "and the list came back with it"
    );
}

/// A boot order longer than its page scrolls -- under the focus, from its
/// arrows and from the wheel -- and the column the focus walks down is
/// kept as the list moves.
#[test]
fn the_boot_order_scrolls_under_the_focus_its_arrows_and_the_wheel() {
    use crate::config::MachineModel;
    use crate::video::launcher::{LauncherField as F, LauncherTab, BOOTPRI_PAGE_ROWS};
    use crate::video::nav::{Dir, NavTarget};
    use crate::video::ui::panel_control_at;
    use winit::event::MouseScrollDelta;

    let mut app = test_app();
    app.open_launcher();
    let state = app.launcher_state_mut().expect("the launcher is open");
    state.setup.select_model(Some(MachineModel::A1200));
    state.setup.cycle(F::LideBoard, true);
    state.setup.cycle(F::ScsiController, true);
    // Every bay filled but the IDE slave, which is listed all the same --
    // greyed, with nothing on its row to stand on.
    for f in [
        F::IdeMaster,
        F::ScsiUnit0,
        F::ScsiUnit1,
        F::ScsiUnit2,
        F::ScsiUnit3,
        F::ScsiUnit4,
        F::ScsiUnit5,
        F::ScsiUnit6,
        F::LideDrive0,
        F::LideDrive1,
        F::LideDrive2,
        F::LideDrive3,
    ] {
        state
            .setup
            .set_path(f, std::path::PathBuf::from("disk.hdf"));
    }
    state.tab = LauncherTab::BootPriority;
    let drives = state.setup.boot_priority_row_count();
    assert!(drives > BOOTPRI_PAGE_ROWS);
    let scroll = |app: &super::App| app.launcher_state().map(|s| s.setup.boot_scroll());

    // Off the last drive in view: the list moves, not the focus out of it,
    // and the focus stays on the priority it was walking down.
    app.nav.show(Some(NavTarget::Ui(UiControl::LauncherCycle {
        field: F::ScsiUnit6Boot,
        forward: false,
    })));
    app.nav_move(Dir::Down, None);
    assert_eq!(
        app.nav.focus(),
        Some(NavTarget::Ui(UiControl::LauncherCycle {
            field: F::LideDrive0Boot,
            forward: false,
        })),
        "the next drive down"
    );
    assert_eq!(scroll(&app), Some(1), "and the list scrolled to show it");
    // Back up past the top of the window, the same in reverse: the empty
    // slave bay is stepped over, and the master above it scrolled in.
    for _ in 0..8 {
        app.nav_move(Dir::Up, None);
    }
    assert_eq!(
        app.nav.focus(),
        Some(NavTarget::Ui(UiControl::LauncherCycle {
            field: F::IdeMasterBoot,
            forward: false,
        })),
    );
    assert_eq!(scroll(&app), Some(0), "and the list came back with it");
    // With only empty bays above, the walk leaves the list for Back and
    // the list shows its top as it goes.
    app.launcher_state_mut()
        .unwrap()
        .setup
        .clear_path(F::IdeMaster);
    app.activate_ui_control_with_event_loop(UiControl::LauncherBootScroll(1), None);
    app.nav.show(Some(NavTarget::Ui(UiControl::LauncherCycle {
        field: F::ScsiUnit0Boot,
        forward: false,
    })));
    app.nav_move(Dir::Up, None);
    assert_eq!(
        app.nav.focus(),
        Some(NavTarget::Ui(UiControl::LauncherNavTab(
            LauncherTab::Storage
        ))),
    );
    assert_eq!(scroll(&app), Some(0));

    // The arrows: the pointer finds both, and each moves the list a drive.
    let find = |app: &super::App, control| {
        let panel = app.ui.panel.as_ref().expect("the launcher is open");
        (0..present_height() as i32).find_map(|y| {
            (0..FB_WIDTH as i32)
                .find(|&x| panel_control_at(panel, (x, y)) == Some(control))
                .map(|x| (x, y))
        })
    };
    let down = UiControl::LauncherBootScroll(1);
    let up = UiControl::LauncherBootScroll(-1);
    assert!(find(&app, down).is_some(), "a down arrow to press");
    assert!(find(&app, up).is_some(), "and an up one");
    app.activate_ui_control_with_event_loop(down, None);
    assert_eq!(scroll(&app), Some(1));
    app.activate_ui_control_with_event_loop(up, None);
    app.activate_ui_control_with_event_loop(up, None);
    assert_eq!(scroll(&app), Some(0), "the top is as far as it goes");

    // The wheel over the drives scrolls them, three rows a notch, as far
    // as the end of the list.
    let wheel = (0..present_height() as i32)
        .find_map(|y| {
            (0..FB_WIDTH as i32).find_map(|x| {
                (crate::video::ui::launcher_wheel_control(&app.ui, (x, y))
                    == Some(UiControl::LauncherBootScroll(0)))
                .then_some((x, y))
            })
        })
        .expect("the drives take the wheel");
    app.cursor_pos = Some(wheel);
    assert!(app.scroll_launcher_with_wheel(MouseScrollDelta::LineDelta(0.0, -1.0)));
    assert_eq!(scroll(&app), Some(3));
    app.scroll_launcher_with_wheel(MouseScrollDelta::LineDelta(0.0, -10.0));
    assert_eq!(scroll(&app), Some(drives - BOOTPRI_PAGE_ROWS));

    // A boot order that fits its page has no arrows and leaves the wheel.
    let state = app.launcher_state_mut().unwrap();
    for f in [F::LideDrive0, F::LideDrive1, F::LideDrive2, F::LideDrive3] {
        state.setup.clear_path(f);
    }
    assert!(!state.setup.boot_order_scrolls());
    assert_eq!(find(&app, down), None);
    assert!(!app.scroll_launcher_with_wheel(MouseScrollDelta::LineDelta(0.0, -1.0)));
}

#[test]
fn opening_the_menu_builds_it_and_closing_puts_it_away() {
    let mut app = test_app();
    app.set_mouse_captured(true);

    app.activate_bar_control(super::BarControl::Menu);
    assert!(app.ui.menu_open);
    assert!(
        !app.ui.menu_rows.is_empty(),
        "the menu is built as it opens"
    );
    assert_eq!(app.ui.menu_nav.depth(), 0, "each open starts at the top");
    assert!(
        !app.mouse_captured,
        "the pointer has to be able to reach the menu it just opened"
    );

    // Somewhere down a submenu, then closed and opened again: no trace of
    // where it was left.
    app.ui.menu_nav.open_path(vec![4], Some(1));
    app.activate_bar_control(super::BarControl::Menu);
    assert!(!app.ui.menu_open && app.ui.menu_rows.is_empty());
    app.activate_bar_control(super::BarControl::Menu);
    assert_eq!(app.ui.menu_nav.depth(), 0);
    // A fresh open starts at the foot of the list, where the menu hangs
    // from: a hand on the keyboard has somewhere to begin, and walking
    // on down leaves the menu for the bar.
    assert_eq!(
        app.ui.menu_nav.cursor(),
        Some(app.ui.menu_rows.len() - 1),
        "the last row is chosen, not the one left over from before"
    );
}

#[test]
fn menu_hover_keeps_the_path_during_a_crossing_and_obeys_clicks() {
    use crate::video::ui::menu_columns;
    let mut app = test_app();
    app.toggle_menu();
    let video = app
        .ui
        .menu_rows
        .iter()
        .position(|r| r.label == "Video Settings")
        .unwrap();
    let expire = |app: &mut super::App| {
        app.poll_menu_hover(std::time::Instant::now() + std::time::Duration::from_secs(1));
    };
    let root = menu_columns(&[&app.ui.menu_rows], &app.ui.menu_nav)[0];
    let (x, y, w, h) = root.row_rect(video);
    let start = ((x + w / 2) as i32, (y + h / 2) as i32);
    app.cursor_pos = Some(start);
    assert!(app.follow_menu_hover());
    assert_eq!(app.ui.menu_nav.depth(), 0);
    expire(&mut app);
    assert_eq!(app.ui.menu_nav.path(), &[video]);

    let across = (start.0 - 12, start.1 + h as i32);
    app.cursor_pos = Some(across);
    assert!(!app.follow_menu_hover());
    assert_eq!(app.ui.menu_nav.path(), &[video]);
    // Arrive at the child before the deadline. No delayed parent action.
    app.cursor_pos = Some((x as i32 - 8, across.1));
    assert!(app.follow_menu_hover());
    assert_eq!(app.ui.menu_nav.path(), &[video]);
    app.cursor_pos = Some(start);
    app.follow_menu_hover();
    expire(&mut app);
    assert_eq!(app.ui.menu_nav.path(), &[video]);

    // Stopping on the other row eventually changes focus. Clicking there
    // opens it immediately, and cancels the outstanding hover.
    app.cursor_pos = Some(across);
    app.follow_menu_hover();
    expire(&mut app);
    assert_eq!(app.ui.menu_nav.depth(), 0);
    assert_eq!(app.ui.menu_nav.cursor(), Some(video + 1));
    app.activate_ui_control(app.ui.control_at(across).unwrap());
    assert_eq!(app.ui.menu_nav.path(), &[video + 1]);
    expire(&mut app);
    assert_eq!(app.ui.menu_nav.path(), &[video + 1]);
}

#[test]
fn menu_hover_uses_the_whole_diagonal_even_if_the_last_step_is_vertical() {
    let mut app = test_app();
    app.toggle_menu();
    let video = app
        .ui
        .menu_rows
        .iter()
        .position(|r| r.label == "Video Settings")
        .unwrap();
    let root = crate::video::ui::menu_columns(&[&app.ui.menu_rows], &app.ui.menu_nav)[0];
    let (x, y, w, h) = root.row_rect(video);
    let start = ((x + w / 2) as i32, (y + h / 2) as i32);
    let cross = (y + h) as i32;
    let point = |app: &mut super::App, pos| {
        app.cursor_pos = Some(pos);
        app.follow_menu_hover();
    };

    // The same canvas x on consecutive events is common at 2x and 3x.
    point(&mut app, start);
    app.activate_ui_control(app.ui.control_at(start).unwrap());
    for step in 1..=6 {
        point(&mut app, (start.0 - step, start.1 + step));
    }
    point(&mut app, (start.0 - 6, cross));
    assert_eq!(app.ui.menu_nav.path(), &[video]);
    // Turning away leaves the corridor before the timer expires.
    point(&mut app, (start.0 - 6, cross + h as i32));
    assert!(app.ui.menu_nav.path().is_empty());

    // A vertical walk with a little horizontal jitter is not a diagonal.
    point(&mut app, start);
    app.activate_ui_control(app.ui.control_at(start).unwrap());
    point(&mut app, (start.0 - 1, cross));
    assert!(app.ui.menu_nav.path().is_empty());
    assert_eq!(app.ui.menu_nav.cursor(), Some(video + 1));
}

#[test]
fn menu_hover_cannot_cover_the_target_or_override_keyboard_navigation() {
    let mut app = test_app();
    crate::video::set_menu_scale(crate::config::MenuScale::Large);
    app.toggle_menu();
    let video = app
        .ui
        .menu_rows
        .iter()
        .position(|r| r.label == "Video Settings")
        .unwrap();
    let root = crate::video::ui::menu_columns(&[&app.ui.menu_rows], &app.ui.menu_nav)[0];
    let (x, y, w, h) = root.row_rect(video);
    let pos = ((x + w / 2) as i32, (y + h / 2) as i32);
    app.cursor_pos = Some(pos);
    app.follow_menu_hover();
    app.poll_menu_hover(std::time::Instant::now() + std::time::Duration::from_secs(1));
    assert_eq!(app.ui.menu_nav.depth(), 0);
    app.activate_ui_control(app.ui.control_at(pos).unwrap());
    assert_eq!(app.ui.menu_nav.path(), &[video]);
    app.nav_back();
    app.cursor_pos = Some((pos.0, pos.1 + h as i32));
    app.follow_menu_hover();
    assert!(app.menu_hover.is_some());
    app.nav_move(crate::video::nav::Dir::Up, None);
    assert!(app.menu_hover.is_none());
    assert_eq!(app.ui.menu_nav.cursor(), Some(video));
}

#[test]
fn choosing_a_setting_leaves_the_menu_open_and_shows_it_took() {
    let mut app = test_app();
    app.activate_bar_control(super::BarControl::Menu);

    let rate = crate::config::AUTOFIRE_RATES[1];
    pick_menu(
        &mut app,
        &[
            "Input Settings",
            "Autofire",
            &crate::config::autofire_label(rate),
        ],
    );
    assert_eq!(app.autofire_hz, rate);
    assert!(app.ui.menu_open, "a setting does not dismiss the menu");

    // The rebuilt tree marks the rate that is now in force.
    let input = app
        .ui
        .menu_rows
        .iter()
        .find(|r| r.label == "Input Settings")
        .expect("input settings");
    let autofire = input
        .children()
        .expect("children")
        .iter()
        .find(|r| r.label == "Autofire")
        .expect("autofire");
    let marked: Vec<&str> = autofire
        .children()
        .expect("rates")
        .iter()
        .filter(|r| r.marked())
        .map(|r| r.label.as_str())
        .collect();
    assert_eq!(marked, vec![crate::config::autofire_label(rate)]);
}

#[test]
fn smart_framing_reuses_the_capture_and_pointer_aperture() {
    let mut app = test_app();
    app.apply_overscan(Overscan::Smart);
    let envelope = crate::video::bitplane::ContentRect {
        x0: 0,
        x1: 714,
        y0: 2,
        y1: 568,
    };
    for frame in 1..=25 {
        app.presentation_latch
            .resolve_smart_centre(Some(envelope), frame, false);
    }
    app.refresh_tv_centre();
    assert_eq!(app.present_tv_centre.h, 8);
    app.present_placement = Some(crate::video::present_common::FieldPlacement::standard(
        crate::video::FB_HEIGHT,
        0x2C,
        0,
    ));
    let image = app.capture_present_image();
    let reference = super::render_present_frame(
        &app.present_fb,
        app.present_rows,
        app.present_width,
        Overscan::Tv,
        crate::config::TvCentre { h: 8, v: 0 },
        app.present_tv_aperture_rows,
    );
    assert_eq!(image.pixels, reference.pixels);
    assert_eq!(image.width, reference.width);
    assert_eq!(image.height, reference.height);
    // The square canvas's left edge is an off-capture pad: probe the
    // first captured column instead.
    let x = TV_LIVE_PAD_X;
    let (sx, sy) = super::canvas_source_point(
        x,
        100,
        app.present_rows,
        app.present_width,
        Overscan::Tv,
        crate::config::TvCentre { h: 8, v: 0 },
        app.present_tv_aperture_rows,
        present_height(),
    )
    .unwrap();
    assert_eq!(
        app.canvas_to_field_pixel(x, 100),
        app.present_placement
            .unwrap()
            .field_point(sx, sy, app.present_rows)
    );
    app.apply_overscan(Overscan::Tv);
    assert_eq!(app.present_tv_centre, app.tv_centre);
}

#[test]
fn smart_autocrop_preserves_content_outside_the_fixed_aperture() {
    let mut app = test_app();
    app.overscan = Overscan::Smart;
    app.present_content_rect = Some(crate::video::bitplane::ContentRect {
        x0: 0,
        x1: 714,
        y0: 2,
        y1: 566,
    });
    let raw = app.display_canvas_src_for(true, true).unwrap();
    assert_eq!((raw.rect.0, raw.rect.2), (0, 714));
    // Switching autocrop off restores the bounded TV view; captures keep
    // that aperture in either case, rather than inheriting the window crop.
    let fixed = app.display_canvas_src_for(true, false).unwrap();
    assert_eq!(
        fixed.rect,
        super::aperture_canvas_rect(TV_PAL_PRESENT_HEIGHT)
    );
    let capture = app.capture_present_image();
    assert_eq!(capture.height, TV_PAL_PRESENT_HEIGHT as u32);
    assert_eq!(capture.width, FB_WIDTH as u32);
}

#[test]
fn native_screenshots_follow_playfield_resolution_without_tv_borders() {
    for (mode, width) in [(0x1200, 320), (0x9200, 640), (0x1204, 320)] {
        let mut app = test_app();
        let bus = app.emu.bus_mut();
        bus.custom_write(0x08E, 2, 0x2C81);
        bus.custom_write(0x090, 2, 0x2CC1);
        bus.custom_write(0x092, 2, 0x0038);
        bus.custom_write(0x094, 2, 0x00D0);
        bus.custom_write(0x100, 2, mode);
        bus.custom_write(0x096, 2, 0x8300);
        // Capture a completed field whose frame-start snapshot includes
        // the programmed mode, rather than the reset-time blank raster.
        app.emu.step_video_frame().unwrap();
        app.emu.step_video_frame().unwrap();
        app.set_native_screenshots(true);
        let image = app.capture_present_image();
        assert_eq!(
            (image.width, image.height),
            (width, 256),
            "mode {mode:#06x}"
        );
        assert_eq!(image.pixels.len(), width as usize * 256);
    }
}

/// A laced picture is two fields: the native capture weaves the current
/// field with the one before it, long field on the even rows, so a 320x512
/// laced lo-res screen saves at 320x512 rather than as one 320x256 field.
#[test]
fn native_screenshots_weave_both_fields_of_a_laced_picture() {
    let mut app = test_app();
    let bus = app.emu.bus_mut();
    bus.custom_write(0x08E, 2, 0x2C81);
    bus.custom_write(0x090, 2, 0x2CC1);
    bus.custom_write(0x092, 2, 0x0038);
    bus.custom_write(0x094, 2, 0x00D0);
    bus.custom_write(0x100, 2, 0x1204);
    bus.custom_write(0x096, 2, 0x8300);
    // The first field's frame-start snapshot predates the mode.
    app.emu.step_video_frame().unwrap();
    // Paint each laced field its own background so the rows show which
    // field they came from.
    let colours: [u16; 2] = [0x0F00, 0x000F];
    for colour in colours {
        app.emu.bus_mut().custom_write(0x180, 2, colour.into());
        app.emu.step_video_frame().unwrap();
    }
    app.set_native_screenshots(true);
    let image = app.capture_present_image();
    assert_eq!((image.width, image.height), (320, 512));

    let current_is_long = app.emu.bus().frame_render_base().long_field;
    let (long, short) = if current_is_long {
        (colours[1], colours[0])
    } else {
        (colours[0], colours[1])
    };
    let long = crate::chipset::denise::rgb12_to_rgba8(long);
    let short = crate::chipset::denise::rgb12_to_rgba8(short);
    for (y, row) in image.pixels.chunks(320).enumerate() {
        let expected = if y % 2 == 0 { long } else { short };
        assert!(row.iter().all(|px| *px == expected), "row {y}");
    }
}

/// The player writes its menu settings to `settings.toml` and its startup
/// layers that file back over the manifest. Whatever the write records must
/// come back through the merge, or the player forgets the choice on the next
/// launch: the Framing choice was written but never read back, and Autocrop
/// was read back but never written.
#[test]
fn player_settings_written_are_all_read_back_on_the_next_launch() {
    let mut app = test_app();
    app.overscan = Overscan::Smart;
    let written = app.player_prefs();
    assert_eq!(written.display.overscan.as_deref(), Some("smart"));
    assert!(written.display.autocrop.is_some());

    let mut restored = crate::config::RawConfig::default();
    restored.merge_player_settings(&written);
    assert_eq!(
        restored.to_toml_string().unwrap(),
        written.to_toml_string().unwrap()
    );
}

/// winit on Wayland answers `Window::fullscreen` from the compositor's last
/// configure, so straight after the fullscreen hotkey the window still reads
/// the state it is leaving. The write-through then saved the opposite of the
/// user's choice: leaving fullscreen stored `full_screen = true`, and the
/// next WHDLoad drop and the next launch opened fullscreen. The choice is
/// the request until the window catches up, and the window's word again
/// once a request has gone unanswered too long.
#[test]
fn fullscreen_request_stands_in_for_a_lagging_window_report() {
    use super::{effective_fullscreen, FullscreenRequest, FULLSCREEN_REQUEST_TIMEOUT};
    let at = std::time::Instant::now();
    let leave = Some(FullscreenRequest::new(false, true, at));
    let enter = Some(FullscreenRequest::new(true, false, at));
    // Leaving: the window still reports fullscreen.
    assert!(!effective_fullscreen(true, leave, at));
    // Entering: the window still reports windowed.
    assert!(effective_fullscreen(false, enter, at));
    // A request the window has caught up with agrees with it.
    assert!(effective_fullscreen(true, enter, at));
    assert!(!effective_fullscreen(false, leave, at));
    // Nothing asked: the window's report.
    assert!(effective_fullscreen(true, None, at));
    assert!(!effective_fullscreen(false, None, at));
    // A request the window never answered gives way to its report.
    let late = at + FULLSCREEN_REQUEST_TIMEOUT;
    assert!(effective_fullscreen(true, leave, late));
    assert!(!effective_fullscreen(false, enter, late));
}

/// A fullscreen request is answered only by a report that moves to it.
/// Entering and then leaving before the compositor answered either leaves
/// the window reading windowed, which matches the leave; the answer to the
/// enter can still arrive first and must not read as the user's choice, or
/// a menu change made then saves `full_screen = true` again. A refused
/// request expires, and a host that reports at once confirms on the next
/// look.
#[test]
fn fullscreen_request_waits_for_the_window_to_move_to_it() {
    use super::FULLSCREEN_REQUEST_TIMEOUT;
    use super::{effective_fullscreen, FullscreenReport, FullscreenRequest};
    let at = std::time::Instant::now();

    // Windowed; enter is asked, then leave, before any configure arrives.
    let mut leave = FullscreenRequest::new(false, false, at);
    assert_eq!(leave.observe(false, at), FullscreenReport::Pending);
    // The enter's configure arrives first: still leaving, as far as the
    // user's choice goes.
    assert_eq!(leave.observe(true, at), FullscreenReport::Pending);
    assert!(!effective_fullscreen(true, Some(leave), at));
    // Then the leave's.
    assert_eq!(leave.observe(false, at), FullscreenReport::Confirmed);

    // A compositor that refuses: the report never moves, and the request
    // gives way once it has waited long enough.
    let mut refused = FullscreenRequest::new(true, false, at);
    assert_eq!(refused.observe(false, at), FullscreenReport::Pending);
    assert_eq!(
        refused.observe(false, at + FULLSCREEN_REQUEST_TIMEOUT),
        FullscreenReport::Expired
    );

    // X11 and Windows report the request at once.
    let mut immediate = FullscreenRequest::new(true, false, at);
    assert_eq!(immediate.observe(true, at), FullscreenReport::Confirmed);
}

/// Menu changes in the full build are written through to the saved default
/// as they are made -- only the changed keys, over whatever the file holds --
/// and the session's own configuration follows, so the launcher shows and
/// saves them too (rewind and controller settings were reported lost across
/// restarts).
#[test]
fn menu_settings_write_through_to_the_saved_default() {
    use crate::config::RawConfig;
    let path = std::env::temp_dir().join(format!(
        "copperline-menu-settings-{}.toml",
        std::process::id()
    ));
    std::fs::write(&path, "[machine]\nprofile = \"A1200\"\n").unwrap();
    let read_back =
        |path: &std::path::Path| RawConfig::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut app = test_app();
    // The fixture wires port 2 after construction; a real start configures
    // the ports before the session takes its settings baseline.
    app.menu_settings_saved = app.menu_prefs();
    app.set_menu_settings_file(Some(path.clone()));

    app.toggle_rewind();
    app.autofire_hz = 8;
    app.persist_settings();
    let saved = read_back(&path);
    assert_eq!(saved.machine.profile.as_deref(), Some("A1200"));
    assert_eq!(saved.emulation.rewind, Some(true));
    assert_eq!(saved.input.autofire_hz, Some(8));
    // Settings the user left alone stay out of the default every machine
    // starts from.
    assert_eq!(saved.input.port2, None);
    assert_eq!(saved.display.vsync, None);
    assert_eq!(app.machine_config.emulation.rewind, Some(true));
    assert_eq!(app.machine_config.input.autofire_hz, Some(8));

    // Turning a setting back writes it back.
    app.toggle_rewind();
    app.persist_settings();
    let saved = read_back(&path);
    assert_eq!(saved.emulation.rewind, Some(false));
    assert_eq!(saved.input.autofire_hz, Some(8));
    let _ = std::fs::remove_file(&path);
}

/// A write-through that fails leaves its change pending rather than
/// counting it as saved: a default that does not parse is left alone, and
/// once it is fixed the next persist writes the earlier change.
#[test]
fn failed_menu_settings_write_is_retried() {
    use crate::config::RawConfig;
    let path = std::env::temp_dir().join(format!(
        "copperline-menu-settings-retry-{}.toml",
        std::process::id()
    ));
    std::fs::write(&path, "not [toml").unwrap();
    let mut app = test_app();
    app.rebaseline_menu_settings();
    app.set_menu_settings_file(Some(path.clone()));

    app.autofire_hz = 8;
    app.persist_settings();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not [toml");

    std::fs::write(&path, "").unwrap();
    app.persist_settings();
    let saved = RawConfig::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved.input.autofire_hz, Some(8));
    let _ = std::fs::remove_file(&path);
}

/// Whatever the full build's menu write-through records must come back
/// through its merge, or the setting is lost on the next launch.
#[test]
fn menu_settings_written_are_all_read_back() {
    let app = test_app();
    let written = app.menu_prefs();
    assert!(written.emulation.rewind.is_some());
    assert!(written.input.mouse_sensitivity.is_some());

    let mut restored = crate::config::RawConfig::default();
    restored.merge_menu_settings(&written);
    assert_eq!(
        restored.to_toml_string().unwrap(),
        written.to_toml_string().unwrap()
    );
}

#[test]
fn native_scheduled_capture_leaves_interactive_output_capture_unchanged() {
    let mut app = test_app();
    app.set_native_screenshots(true);
    app.take_screenshot();
    assert!(app.pending_output_screenshot.is_some());
    assert!(app.native_screenshots);
}

#[test]
fn native_screenshot_shortcut_is_distinct_from_screenshot_and_save_state() {
    let host = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::ALT
    };
    let extra = if cfg!(target_os = "macos") {
        ModifiersState::ALT
    } else {
        ModifiersState::CONTROL
    };
    assert!(!super::native_screenshot_shortcut_pressed(host));
    assert!(!super::native_screenshot_shortcut_pressed(extra));
    assert!(super::native_screenshot_shortcut_pressed(host | extra));
    assert!(!super::native_screenshot_shortcut_pressed(
        host | extra | ModifiersState::SHIFT
    ));
}

#[cfg(feature = "game-library")]
#[test]
fn library_wheel_scrolls_games_and_favourites_and_accumulates_trackpad_motion() {
    use crate::video::launcher::LauncherTab;
    use winit::{dpi::PhysicalPosition, event::MouseScrollDelta};
    let mut app = test_app();
    app.open_launcher();
    let state = app.launcher_state_mut().unwrap();
    state.tab = LauncherTab::WhdloadLibrary;
    state.library.games =
        crate::gamelib::Library::of_titles((0..80).map(|i| format!("Game {i:03}")));
    for i in 0..80 {
        let title = format!("Game {i:03}");
        state.library.db.toggle_favourite(&title, &title);
    }
    // Find the two actual tables through their public pointer routing.
    let find = |control| {
        (0..present_height() as i32)
            .find_map(|y| {
                (0..FB_WIDTH as i32).find_map(|x| {
                    (crate::video::ui::launcher_wheel_control(&app.ui, (x, y)) == Some(control))
                        .then_some((x, y))
                })
            })
            .unwrap()
    };
    let games = find(UiControl::LauncherLibraryScroll(0));
    let favourites = find(UiControl::LauncherLibraryFavouriteScroll(0));
    app.cursor_pos = Some(games);
    assert!(app.scroll_launcher_with_wheel(MouseScrollDelta::LineDelta(0.0, -1.0)));
    assert_eq!(app.launcher_state().unwrap().library.scroll, 3);
    for _ in 0..3 {
        app.scroll_launcher_with_wheel(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
            0.0, -4.0,
        )));
    }
    assert_eq!(app.launcher_state().unwrap().library.scroll, 3);
    app.scroll_launcher_with_wheel(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
        0.0, -4.0,
    )));
    assert_eq!(app.launcher_state().unwrap().library.scroll, 4);
    app.cursor_pos = Some(favourites);
    app.scroll_launcher_with_wheel(MouseScrollDelta::LineDelta(0.0, -1.0));
    assert_eq!(app.launcher_state().unwrap().library.favourite_scroll, 3);
    assert_eq!(app.launcher_state().unwrap().library.scroll, 4);
    app.scroll_launcher_with_wheel(MouseScrollDelta::LineDelta(0.0, 100.0));
    assert_eq!(app.launcher_state().unwrap().library.favourite_scroll, 0);
    app.cursor_pos = Some((0, 0));
    assert!(!app.scroll_launcher_with_wheel(MouseScrollDelta::LineDelta(0.0, -1.0)));
}

#[test]
fn native_screenshot_sprite_pitch_distinguishes_ecs_from_aga() {
    use crate::chipset::agnus::AgnusRevision;
    use crate::chipset::denise::DeniseRevision;
    // BPLCON3 = SPRES 11 over a lo-res playfield. Lisa serializes 35 ns
    // sprite samples; ECS Denise has no SPRES bits and stays on the
    // playfield's lo-res pitch.
    for (revision, denise, width) in [
        (AgnusRevision::Ecs8372Rev4, DeniseRevision::Ecs8373, 320),
        (AgnusRevision::Ecs8375, DeniseRevision::Ecs8373, 320),
        (AgnusRevision::AgaAlice, DeniseRevision::AgaLisa, 1280),
    ] {
        let mut app = test_app();
        let bus = app.emu.bus_mut();
        bus.set_chipset_revisions(revision, denise);
        for (offset, value) in [
            (0x08E, 0x2C81),
            (0x090, 0x2CC1),
            (0x092, 0x0038),
            (0x094, 0x00D0),
            (0x100, 0x1201),
            (0x106, 0x00C0),
            (0x096, 0x8300),
        ] {
            bus.custom_write(offset, 2, value);
        }
        app.emu.step_video_frame().unwrap();
        app.emu.step_video_frame().unwrap();
        let spres = if denise == DeniseRevision::AgaLisa {
            0xC0
        } else {
            0
        };
        assert_eq!(app.emu.bus().frame_render_base().bplcon3 & 0xC0, spres);
        app.set_native_screenshots(true);
        let image = app.capture_present_image();
        assert_eq!(
            (image.width, image.height),
            (width, 256),
            "revision {revision:?}"
        );
    }
}

#[test]
fn choosing_a_window_closes_the_menu_behind_it() {
    let mut app = test_app();
    app.activate_bar_control(super::BarControl::Menu);
    pick_menu(&mut app, &["Keyboard Shortcuts..."]);
    assert!(!app.ui.menu_open && app.ui.menu_rows.is_empty());
    assert!(matches!(app.ui.panel, Some(super::Panel::Shortcuts)));
}

#[test]
fn a_broken_custom_shader_never_becomes_the_selected_preset() {
    use crate::config::ShaderKind;
    let mut app = test_app();
    // Configured but unloadable: the fixture has no window, so there is no
    // device to compile it against.
    app.custom_shader_path = Some(std::path::PathBuf::from("/nonexistent/nope.wgsl"));
    app.activate_bar_control(super::BarControl::Menu);
    pick_menu(&mut app, &["Video Settings", "CRT Shader", "CRT (1084)"]);
    assert_eq!(app.crt_shader_kind, ShaderKind::Crt);
    // Custom is offered, fails to load, and leaves nothing selected that
    // would draw nothing.
    pick_menu(&mut app, &["Video Settings", "CRT Shader", "Custom"]);
    assert_eq!(app.crt_shader_kind, ShaderKind::None);
}

/// The pass draws one scanline per emulated field line the present copy
/// actually shows, which is not `present_rows / 2` in the default TV
/// presentation: that path crops to the fixed 540-row aperture (270 lines)
/// and stretches it over the whole 537-row rect.
#[test]
fn crt_scanline_count_follows_what_the_present_copy_shows() {
    use super::crt_scanline_count;
    use crate::video::{PRESENT_HEIGHT_SQUARE, PRESENT_HEIGHT_TV};
    let woven = crate::video::deinterlace::OUT_HEIGHT;

    // TV aspect + TV aperture (the out-of-the-box config): 540 aperture rows
    // = 270 lines, filling the rect.
    assert_eq!(
        crt_scanline_count(woven, PRESENT_HEIGHT_TV, Some(TV_PAL_PRESENT_HEIGHT)),
        (TV_PAL_PRESENT_HEIGHT / 2) as f32
    );
    // Full overscan takes the plain copy, which shows every woven row.
    assert_eq!(
        crt_scanline_count(woven, PRESENT_HEIGHT_TV, None),
        (woven / 2) as f32
    );
    // The square canvas is taller than the aperture and pads it with bezel
    // rows, so the same 270 lines cover only 540 of 570 rect rows: the pitch
    // across the whole viewport scales up to match.
    assert_eq!(
        crt_scanline_count(woven, PRESENT_HEIGHT_SQUARE, Some(TV_PAL_PRESENT_HEIGHT)),
        270.0 * PRESENT_HEIGHT_SQUARE as f32 / TV_PAL_PRESENT_HEIGHT as f32
    );
    assert_eq!(
        crt_scanline_count(woven, PRESENT_HEIGHT_SQUARE, Some(TV_PAL_PRESENT_HEIGHT)),
        285.0
    );
    assert_eq!(
        crt_scanline_count(woven, PRESENT_HEIGHT_SQUARE, None),
        (woven / 2) as f32
    );

    // A drawn bezel widens the copy to the tube aperture -- the whole
    // rendered field -- and the line count follows: 285 lines fill the
    // 4:3 rect, and the 60 Hz field's 234 lines cover the square canvas's
    // content rows between its bezel bands.
    assert_eq!(
        crt_scanline_count(woven, PRESENT_HEIGHT_TV, Some(TUBE_PAL_PRESENT_HEIGHT)),
        (TUBE_PAL_PRESENT_HEIGHT / 2) as f32
    );
    assert_eq!(
        crt_scanline_count(woven, PRESENT_HEIGHT_SQUARE, Some(TUBE_PAL_PRESENT_HEIGHT)),
        285.0
    );
    assert_eq!(
        crt_scanline_count(woven, PRESENT_HEIGHT_TV, Some(TUBE_NTSC_PRESENT_HEIGHT)),
        (TUBE_NTSC_PRESENT_HEIGHT / 2) as f32
    );
}

#[test]
fn keyboard_mouse_drives_a_second_mouse_port() {
    use crate::bus::PortDevice;
    let mut app = test_app();
    app.emu
        .bus_mut()
        .input
        .set_port_device(0, PortDevice::Mouse);
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, PortDevice::Mouse);
    app.joystick_input_mode = JoystickInputMode::Keyboard;

    // The cursor-key mapping drives the second mouse: held directions
    // become steady pointer motion, fire the left button, X the right.
    app.keyboard_joy_held[0].set(KeyCode::ArrowRight, true);
    app.keyboard_joy_held[0].set(KeyCode::ControlRight, true);
    app.keyboard_joy_held[0].set(KeyCode::KeyX, true);
    app.pump_joystick_input();
    assert_eq!(
        app.emu.bus().input.ports[1].counter_x,
        super::KEYBOARD_MOUSE_COUNTS_PER_QUANTUM as u8
    );
    assert!(app.emu.bus().input.ports[1].fire, "fire keys = left button");
    assert!(app.emu.bus().input.ports[1].button2, "X = right button");
    assert_eq!(
        app.emu.bus().input.device(1),
        PortDevice::Mouse,
        "stays a mouse"
    );
    // The host-mouse port is untouched.
    assert_eq!(app.emu.bus().input.ports[0].counter_x, 0);
    assert!(!app.emu.bus().input.ports[0].fire);

    // Releasing the keys releases the buttons on the next pump.
    app.keyboard_joy_held[0] = crate::keymap::HeldKeys::default();
    app.pump_joystick_input();
    assert!(!app.emu.bus().input.ports[1].fire);
    assert!(!app.emu.bus().input.ports[1].button2);
}

#[test]
fn hot_plug_drops_scripted_joy_ownership_so_the_new_device_sticks() {
    use crate::bus::PortDevice;
    let mut app = test_app();
    // A --joy-after event has fired and released: the scripted state owns
    // the port until something changes.
    app.auto_joy_engaged[1] = true;
    app.auto_joy_held[1] = super::AutoJoyHeld::default();

    // Hot-plugging a mouse must drop that ownership; otherwise the next
    // input pump would re-assert the scripted state and set_joystick
    // would flip the device straight back to Joystick.
    app.hot_plug_port_device(1, PortDevice::Mouse);
    assert!(!app.auto_joy_engaged[1]);
    app.pump_joystick_input();
    assert_eq!(app.emu.bus().input.device(1), PortDevice::Mouse);
}

#[test]
fn middle_click_releases_capture_and_held_guest_buttons_in_every_mode() {
    use winit::event::MouseButton;
    for mode in [
        crate::config::MouseCapture::Click,
        crate::config::MouseCapture::Auto,
        crate::config::MouseCapture::Manual,
    ] {
        let mut app = test_app();
        app.mouse_capture = mode;
        app.middle_click_release = true;
        app.mouse_captured = true;
        app.capture_suspended_by_ui = true;
        for index in 0..3 {
            app.emu.bus_mut().input.set_mouse_button(0, index, true);
        }
        assert!(app.handle_middle_click_release(MouseButton::Middle, ElementState::Pressed));
        assert!(!app.mouse_captured);
        assert!(!app.capture_suspended_by_ui);
        let port = &app.emu.bus().input.ports[0];
        assert!(!port.fire && !port.button2 && !port.button3);
        assert!(app.handle_middle_click_release(MouseButton::Middle, ElementState::Released));
        assert!(!app.middle_click_release_held);
        // A fresh uncaptured click follows the ordinary input/capture path.
        assert!(!app.handle_middle_click_release(MouseButton::Middle, ElementState::Pressed));
    }
}

#[test]
fn click_capture_grabs_unasked_only_when_fullscreen_shows_just_the_display() {
    // Click mode waits for a click because the status bar and the strips
    // under the display are clickable too. Fullscreen with none of them,
    // every click lands on the display and the first would only take the
    // grab, so the mode grabs as auto does instead.
    use super::app_input::grabs_without_a_click;
    use crate::config::MouseCapture;
    for bare in [false, true] {
        assert!(grabs_without_a_click(MouseCapture::Auto, bare));
        assert!(!grabs_without_a_click(MouseCapture::Manual, bare));
        assert_eq!(grabs_without_a_click(MouseCapture::Click, bare), bare);
    }
}

#[test]
fn click_capture_waits_for_a_click_outside_fullscreen() {
    // The fixture has no window, so it is never fullscreen: asking for the
    // grab at one of auto mode's moments leaves a click-mode session
    // uncaptured and owing nothing.
    let mut app = test_app();
    app.mouse_capture = crate::config::MouseCapture::Click;
    app.main_window_focused = true;
    assert!(
        app.mouse_port().is_some(),
        "the fixture has a mouse on port 1"
    );
    assert!(!app.fullscreen_display_is_bare());
    app.apply_auto_mouse_capture();
    app.capture_if_display_left_bare();
    assert!(!app.mouse_captured);
    assert!(
        !app.auto_capture_hint_shown,
        "no grab, so no hint about releasing one"
    );
}

#[test]
fn middle_click_reaches_normal_dispatch_by_default() {
    use winit::event::MouseButton;
    let mut app = test_app();
    app.mouse_captured = true;
    assert!(!app.middle_click_release);
    assert!(!app.handle_middle_click_release(MouseButton::Middle, ElementState::Pressed));
    assert!(!app.handle_middle_click_release(MouseButton::Middle, ElementState::Released));
    assert!(app.mouse_captured);
    app.middle_click_release = true;
    assert!(!app.handle_middle_click_release(MouseButton::Left, ElementState::Pressed));
    assert!(!app.handle_middle_click_release(MouseButton::Right, ElementState::Pressed));
    assert!(app.mouse_captured);
}

#[test]
fn middle_click_release_gui_control_toggles_the_saved_setting() {
    use crate::video::launcher::LauncherField;
    let mut app = test_app();
    app.open_launcher();
    app.activate_ui_control(UiControl::LauncherCycle {
        field: LauncherField::MiddleClickRelease,
        forward: true,
    });
    assert!(
        app.launcher_state()
            .unwrap()
            .setup
            .build_config()
            .unwrap()
            .middle_click_release
    );
    app.activate_ui_control(UiControl::LauncherCycle {
        field: LauncherField::MiddleClickRelease,
        forward: false,
    });
    assert!(
        !app.launcher_state()
            .unwrap()
            .setup
            .build_config()
            .unwrap()
            .middle_click_release
    );
}

#[test]
fn middle_click_release_in_debug_returns_input_to_the_workspace() {
    use winit::event::MouseButton;
    let mut app = test_app();
    app.middle_click_release = true;
    app.debug_layout_active = true;
    app.debug_guest_input = true;
    app.mouse_captured = true;
    app.handle_amiga_key_event(0x20, true);
    assert!(app.handle_middle_click_release(MouseButton::Middle, ElementState::Pressed));
    assert!(!app.mouse_captured);
    assert!(!app.debug_guest_input);
    assert!(!app.held_rawkeys[0x20]);
}

#[test]
fn middle_click_release_in_netplay_clears_local_buttons_without_changing_the_bus(
) -> anyhow::Result<()> {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| -> anyhow::Result<()> {
            let mut app = test_app();
            app.emu
                .bus_mut()
                .rtc
                .set_seed(Some(crate::netplay::RTC_SEED), false);
            app.emu.bus_mut().paula.serial = Box::new(crate::serial::NullSerialSink);
            let mut cfg = crate::config::Config::try_from(crate::config::RawConfig::default())?;
            cfg.serial.mode = crate::config::SerialMode::Off;
            let options = crate::netplay::Options {
                bind: "127.0.0.1:0".parse()?,
                peers: vec!["127.0.0.1:19732".parse()?],
                player: 0,
                players: 2,
                session: [7; 16],
                input_delay: 0,
                rollback_frames: 8,
                spectators: 0,
            };
            let session = crate::netplay::Session::new(options, &mut app.emu, &cfg)?;
            app.attach_netplay(session);
            app.middle_click_release = true;
            app.mouse_captured = true;
            for index in 0..3 {
                app.netplay_input.held.set_mouse_button(index, true);
            }
            let before = app.emu.netplay_snapshot()?;
            assert!(app.handle_middle_click_release(
                winit::event::MouseButton::Middle,
                ElementState::Pressed,
            ));
            assert!(!app.mouse_captured);
            assert_eq!(app.netplay_input.held.mouse_buttons, 0);
            assert_eq!(app.emu.netplay_snapshot()?, before);
            Ok(())
        })?
        .join()
        .unwrap()
}

#[test]
fn middle_click_release_is_installed_when_a_machine_is_started() {
    for enabled in [true, false] {
        let mut raw = crate::config::RawConfig::default();
        raw.input.middle_click_release = Some(enabled);
        let cfg = crate::config::Config::try_from(raw.clone()).expect("config");
        let mut app = test_app();
        app.middle_click_release = !enabled;
        app.middle_click_release_held = true;
        let emu = test_emulator(Box::new(NullSink), crate::config::CpuModel::M68000, &[]);
        app.run_machine(emu, &cfg, raw);
        assert_eq!(app.middle_click_release, enabled);
        assert!(!app.middle_click_release_held);
    }
}

#[test]
fn mouse_capture_is_refused_with_no_mouse_on_either_port() {
    use crate::bus::PortDevice;
    let mut app = test_app();
    app.emu
        .bus_mut()
        .input
        .set_port_device(0, PortDevice::Joystick);
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, PortDevice::Joystick);
    assert_eq!(app.mouse_port(), None);
    app.toggle_mouse_capture();
    assert!(!app.mouse_captured, "nothing to capture for");
}

/// Uncaptured host motion used to reach the port as raw texture-space
/// pixels, bypassing the sensitivity scale that captured motion goes
/// through -- so the setting silently did nothing until the display was
/// clicked, and the mouse changed feel the moment it was grabbed.
#[test]
fn uncaptured_cursor_motion_honours_the_sensitivity_setting() {
    // The counters are 8-bit quadrature; read the port the host mouse
    // drives before and after to get the applied motion.
    fn drag_x(app: &mut super::App, from: i32, to: i32) -> u8 {
        let port = app.mouse_port().expect("fixture has a mouse in port 1");
        // The first sample only anchors the baseline; the second is the
        // one that produces a delta.
        app.track_uncaptured_cursor_motion(Some((from, 64)));
        let before = app.emu.bus().input.ports[port].counter_x;
        app.track_uncaptured_cursor_motion(Some((to, 64)));
        app.emu.bus().input.ports[port]
            .counter_x
            .wrapping_sub(before)
    }

    // Default sensitivity is the neutral midpoint, where the factor is
    // exactly 1.0: the historical 1:1 tracking is unchanged.
    let mut app = test_app();
    assert_eq!(app.mouse_sensitivity, 50);
    assert_eq!(drag_x(&mut app, 100, 110), 10);

    // Turned up, the same host travel moves the pointer further.
    let mut app = test_app();
    app.set_mouse_sensitivity(100);
    assert_eq!(drag_x(&mut app, 100, 110), 40);

    // Turned down, less -- and the fractional remainder is carried, not
    // dropped, so slow motion still accumulates instead of vanishing.
    let mut app = test_app();
    app.set_mouse_sensitivity(0);
    assert_eq!(drag_x(&mut app, 100, 110), 2);
    assert!(
        app.mouse_delta_remainder.0 > 0.0,
        "the 0.5-count remainder is kept for the next motion"
    );
}

#[test]
fn captured_mouse_motion_preserves_displayed_travel_when_enlarged() {
    for multiple in [1, 2, 4] {
        let (mut app, _) = pointer_machine();
        let before = settle_pointer_machine(&mut app);
        let layout = super::surface_present_layout(
            (
                (FB_WIDTH * multiple) as u32,
                (super::window_present_height() * multiple) as u32,
            ),
            1.0,
            false,
            None,
            None,
        );
        let (dx, dy) = layout.mouse_delta(20.0, 8.0, 1.0, None).unwrap();
        app.add_host_mouse_delta(dx, dy);
        step_fields(&mut app, POINTER_RESPONSE_FIELDS);
        let after = pointer_origin(&app);
        // This guest moves its sprite one comparator unit per mouse count:
        // two rendered columns horizontally, one scan line vertically.
        assert_eq!((after.0 - before.0) * multiple as i32, 40);
        assert_eq!((after.1 - before.1) * multiple as i32, 8);
    }
}

#[test]
fn captured_mouse_motion_matches_the_cropped_cursor_map() {
    use winit::dpi::PhysicalPosition;
    let crop = super::DisplaySrc {
        rect: (40, 20, 320, 200),
        par: (3, 2),
        horizontal_repeat: 1,
        native_pitch: None,
    };
    let cropped = super::display_src_layout((960, 400), true, crop, None);
    assert_eq!(
        cropped.mouse_delta(12.0, -8.0, 1.0, None),
        Some((4.0, -4.0))
    );
    for layout in [
        cropped,
        super::surface_present_layout((1920, 1080), 1.0, false, None, None),
        super::debug_present_layout((30, 40, 1280, 960), true, Some(crop), None),
    ] {
        let (x, y, w, h) = layout.display_dst;
        let from = PhysicalPosition::new(x as f64 + w as f64 / 4.0, y as f64 + h as f64 / 4.0);
        let to = PhysicalPosition::new(from.x + w as f64 / 4.0, from.y + h as f64 / 4.0);
        let a = layout.cursor_position(from).unwrap();
        let b = layout.cursor_position(to).unwrap();
        let (dx, dy) = layout
            .mouse_delta(to.x - from.x, to.y - from.y, 1.0, None)
            .unwrap();
        assert!((dx - f64::from(b.0 - a.0)).abs() < 1.0, "{layout:?}");
        assert!((dy - f64::from(b.1 - a.1)).abs() < 1.0, "{layout:?}");
    }
    let mut empty = cropped;
    empty.display_dst.2 = 0;
    assert!(empty.mouse_delta(1.0, 1.0, 1.0, None).is_none());
    empty.display_dst = (0, 0, 10, 0);
    assert!(empty.mouse_delta(1.0, 1.0, 1.0, None).is_none());
}

#[test]
fn captured_mouse_motion_uses_logical_units_on_hidpi_displays() {
    use winit::dpi::PhysicalPosition;
    let src = super::DisplaySrc {
        rect: (0, 0, 320, 200),
        par: (1, 1),
        horizontal_repeat: 1,
        native_pitch: None,
    };
    for dpi in [1.0, 1.5, 2.0, 3.0] {
        for zoom in [1, 2, 4] {
            let layout = super::display_src_layout(
                (
                    (320.0 * dpi * zoom as f64) as u32,
                    (200.0 * dpi * zoom as f64) as u32,
                ),
                false,
                src,
                None,
            );
            let (dx, dy) = layout.mouse_delta(8.0, -4.0, dpi, None).unwrap();
            assert_eq!((dx, dy), (8.0 / zoom as f64, -4.0 / zoom as f64));
            // CursorMoved uses physical pixels; one captured logical unit
            // covers dpi physical pixels at the same presentation scale.
            let from = PhysicalPosition::new(80.0 * dpi, 40.0 * dpi);
            let to = PhysicalPosition::new(from.x + 8.0 * dpi, from.y - 4.0 * dpi);
            let a = layout.cursor_position(from).unwrap();
            let b = layout.cursor_position(to).unwrap();
            assert_eq!((dx, dy), (f64::from(b.0 - a.0), f64::from(b.1 - a.1)));
        }
    }
}

#[test]
fn captured_rtg_mouse_motion_uses_native_pixels_for_each_mode() {
    for native in [(640, 480), (1280, 720), (1920, 1080), (1280, 1024)] {
        for multiple in [1, 2, 4] {
            let layout = super::integer_rtg_present_layout(
                (0, 0, native.0 * multiple, native.1 * multiple),
                native,
                None,
            );
            for dpi in [1.0, 1.5, 2.0] {
                let (dx, dy) = layout.mouse_delta(12.0, 12.0, dpi, Some(native)).unwrap();
                assert_eq!(dx, dy, "{native:?}, {multiple}x, DPI {dpi}");
                assert_eq!(dx, 12.0 * dpi / f64::from(multiple));
            }
        }
    }
    // Smooth layouts include chrome below the board. It must not reduce
    // the vertical pointer speed, even when that band is very tall.
    let ph = super::present_height();
    let layout = super::PresentLayout {
        src_canvas: (0, 0, FB_WIDTH, ph + 200),
        display_dst: (10, 20, 1280, ((ph + 200) * 2) as u32),
        filter: super::scaler::ScaleFilter::SharpBilinear,
        chrome_dst: None,
        factors: None,
    };
    assert_eq!(
        layout.mouse_delta(12.0, 12.0, 1.0, Some((640, ph as u32))),
        Some((6.0, 6.0))
    );
}

#[test]
fn captured_mouse_motion_without_a_render_keeps_the_input_path_usable() {
    let mut app = test_app();
    assert!(app.render.is_none());
    let port = app.mouse_port().unwrap();
    let before = app.emu.bus().input.ports[port];
    app.set_mouse_sensitivity(0);
    for _ in 0..4 {
        app.add_captured_mouse_delta(1.0, -1.0);
    }
    let after = app.emu.bus().input.ports[port];
    assert_eq!(after.counter_x.wrapping_sub(before.counter_x), 1);
    assert_eq!(before.counter_y.wrapping_sub(after.counter_y), 1);
}

#[test]
fn scaled_mouse_motion_keeps_fractions_and_scripted_counts_remain_exact() {
    let mut app = test_app();
    app.set_mouse_sensitivity(0);
    let layout = super::surface_present_layout(
        (
            FB_WIDTH as u32 * 4,
            super::window_present_height() as u32 * 4,
        ),
        1.0,
        false,
        None,
        None,
    );
    let port = app.mouse_port().unwrap();
    let before = app.emu.bus().input.ports[port];
    for _ in 0..16 {
        let (dx, dy) = layout.mouse_delta(1.0, -1.0, 1.0, None).unwrap();
        app.add_host_mouse_delta(dx, dy);
    }
    let after = app.emu.bus().input.ports[port];
    assert_eq!(after.counter_x.wrapping_sub(before.counter_x), 1);
    assert_eq!(before.counter_y.wrapping_sub(after.counter_y), 1);
    app.apply_scripted_mouse_delta(port as u8, 20, -10);
    let scripted = app.emu.bus().input.ports[port];
    assert_eq!(scripted.counter_x.wrapping_sub(after.counter_x), 20);
    assert_eq!(after.counter_y.wrapping_sub(scripted.counter_y), 10);
}

/// A tool window borrows the host cursor while it is open. It used to
/// release the capture outright and never give it back, so every trip to
/// the debugger left the machine uncaptured for good -- worst in
/// fullscreen, where there is no desktop to reach for anyway.
#[test]
fn a_tool_panel_hands_the_mouse_capture_back_when_it_closes() {
    let mut app = test_app();
    // The windowless fixture cannot take a real grab -- set_mouse_captured
    // needs a window to call set_cursor_grab on -- so stage the captured
    // state the shortcut would have found. What is under test is the
    // bookkeeping that decides whether to re-grab, not winit's grab.
    app.mouse_captured = true;
    app.main_window_focused = true;

    app.open_debugger();
    assert!(
        app.capture_suspended_by_ui,
        "the panel noted that it borrowed a live capture"
    );

    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(
        app.capture_suspended_by_ui,
        "a windowless fixture cannot re-grab, so the loan remains outstanding"
    );
}

#[test]
fn the_capture_stays_suspended_while_another_panel_wants_the_cursor() {
    let mut app = test_app();
    app.mouse_captured = true;
    app.main_window_focused = true;

    app.open_debugger();
    app.open_frame_analyzer();
    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(
        app.capture_suspended_by_ui,
        "the analyzer still needs the cursor"
    );

    app.close_tool_panel(ToolPanelKind::FrameAnalyzer);
    assert!(
        app.capture_suspended_by_ui,
        "the last panel permits a re-grab, but the fixture has no window"
    );
}

/// The restore is owed only to a capture the UI actually took: a session
/// that was never captured must not find the cursor grabbed because it
/// happened to open the debugger.
#[test]
fn closing_a_panel_does_not_grab_a_mouse_that_was_never_captured() {
    let mut app = test_app();
    assert!(!app.mouse_captured);

    app.open_debugger();
    assert!(!app.capture_suspended_by_ui, "nothing was borrowed");

    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(!app.mouse_captured, "so nothing is handed back");
}

/// Closing a tool window hands the focus back to the main window, but the
/// order of that against the close is the window manager's business. A grab
/// attempted while the focus is still elsewhere fails, and discharging the
/// loan on a failed grab would lose the capture for good -- the exact bug
/// this mechanism exists to prevent. The loan stays outstanding until a
/// focused moment can repay it.
#[test]
fn a_capture_loan_outlives_a_panel_that_closed_while_unfocused() {
    let mut app = test_app();
    app.mouse_captured = true;
    app.main_window_focused = true;
    app.open_debugger();
    assert!(app.capture_suspended_by_ui);

    // The tool window still holds the focus as the panel goes away.
    app.main_window_focused = false;
    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(
        app.capture_suspended_by_ui,
        "the loan survives a close that could not repay it"
    );

    // Focus gain retries, but this fixture has no window to grab.
    app.main_window_focused = true;
    app.restore_mouse_capture_after_ui();
    assert!(
        app.capture_suspended_by_ui,
        "the loan is discharged only when a grab succeeds"
    );
}

/// A loan no later event could repay is void rather than outstanding: with
/// no mouse left on a port there is nothing to capture for.
#[test]
fn a_capture_loan_is_dropped_when_no_port_holds_a_mouse() {
    use crate::bus::PortDevice;
    let mut app = test_app();
    app.mouse_captured = true;
    app.main_window_focused = true;
    app.open_debugger();
    assert!(app.capture_suspended_by_ui);

    app.emu
        .bus_mut()
        .input
        .set_port_device(0, PortDevice::Joystick);
    assert_eq!(app.mouse_port(), None);

    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(
        !app.capture_suspended_by_ui,
        "nothing to drive, so the loan is void rather than held forever"
    );
}

/// An explicit Cmd/Alt+G settles the question: the operator asked for the
/// capture to be off, and a panel closing later must not overrule that.
#[test]
fn an_explicit_toggle_clears_a_pending_ui_suspension() {
    let mut app = test_app();
    app.mouse_captured = true;
    app.main_window_focused = true;
    app.open_console();
    assert!(app.capture_suspended_by_ui);

    // The console does not count as modal UI, so the shortcut still
    // reaches the toggle while it is open.
    app.mouse_captured = false;
    app.toggle_mouse_capture();
    assert!(
        !app.capture_suspended_by_ui,
        "the operator's own toggle wins over the borrowed capture"
    );

    app.close_tool_panel(ToolPanelKind::Console);
    assert!(!app.mouse_captured, "closing the panel does not re-grab");
}

#[test]
fn swapping_a_port_device_releases_the_lines_it_was_holding() {
    use crate::bus::PortDevice;
    let mut app = test_app();
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, PortDevice::Joystick);
    app.emu
        .bus_mut()
        .input
        .set_joystick(1, true, false, false, false, true, false);

    // Swapping the device releases the lines the old one was holding: a
    // fire button held as the plug comes out must not stay down forever.
    app.hot_plug_port_device(1, PortDevice::Cd32Pad);
    assert_eq!(app.emu.bus().input.device(1), PortDevice::Cd32Pad);
    assert!(!app.emu.bus().input.ports[1].fire, "hot-plug released fire");
    assert!(!app.emu.bus().input.ports[1].up);

    for device in [PortDevice::Analogue, PortDevice::None, PortDevice::Mouse] {
        app.hot_plug_port_device(1, device);
        assert_eq!(app.emu.bus().input.device(1), device);
    }
}

#[test]
fn joystick_toggle_clears_worst_case_media() {
    // The toggle sits at a fixed x just left of the volume glyph. The
    // widest media layout (four floppies plus a CD) must not reach it, and
    // it must stay left of the volume control's hit area.
    let toggle = joystick_toggle_rect();
    let layout = bar_layout(&media(4, Some(true)));
    let media_right = layout
        .cd_eject
        .into_iter()
        .chain(layout.drive_eject.into_iter().flatten())
        .map(|r| r.x + r.w)
        .max()
        .unwrap();
    assert!(
        media_right <= toggle.x,
        "media right edge {media_right} overlaps joystick toggle at {}",
        toggle.x
    );
    assert!(toggle.x + toggle.w <= VOLUME_GLYPH_X);
}

#[test]
fn keyboard_toggle_clears_worst_case_media() {
    // It shares the joystick toggle's slot, one button further left, so it
    // is the one the widest media layout (four floppies plus a CD) reaches
    // first -- and it must not.
    let toggle = keyboard_toggle_rect();
    let joystick = joystick_toggle_rect();
    let layout = bar_layout(&media(4, Some(true)));
    let media_right = layout
        .cd_eject
        .into_iter()
        .chain(layout.drive_eject.into_iter().flatten())
        .map(|r| r.x + r.w)
        .max()
        .unwrap();
    assert!(
        media_right <= toggle.x,
        "media right edge {media_right} overlaps keyboard toggle at {}",
        toggle.x
    );
    assert!(
        toggle.x + toggle.w <= joystick.x,
        "the two toggles overlap each other"
    );
    // And it answers to a click in the middle of it.
    let layout = bar_layout(&single_drive_media());
    let center = (
        (toggle.x + toggle.w / 2) as i32,
        (toggle.y + toggle.h / 2) as i32,
    );
    assert_eq!(control_at(center, &layout), Some(BarControl::Keyboard));
}

/// Puts the on-screen keyboard up for the length of a test and takes it
/// down again however the test ends. The flag is this thread's own in a
/// test build (see `crate::video::set_keyboard_panel_shown`), so it costs
/// no other test anything -- but a test that left it set would still
/// mislead the next one to run on the same thread.
struct KeyboardUp;

impl KeyboardUp {
    fn shown() -> Self {
        crate::video::set_keyboard_panel_shown(true);
        Self
    }

    /// The strip explicitly down, for a test that does its own showing and
    /// hiding and wants to start from a known state.
    fn hidden() -> Self {
        crate::video::set_keyboard_panel_shown(false);
        Self
    }
}

impl Drop for KeyboardUp {
    fn drop(&mut self) {
        crate::video::set_keyboard_panel_shown(false);
    }
}

/// Where the strip sits. Its geometry does not depend on the strip being
/// up, so a test that only clicks caps needs neither the shown flag nor
/// the lock that serialises it.
fn keyboard_panel_rect() -> super::Rect {
    kbdpanel::panel_rect(super::keyboard_panel_top())
}

/// Where on the canvas the cap carrying `rawkey` is.
fn keycap_center(rawkey: u8) -> (i32, i32) {
    let panel = keyboard_panel_rect();
    for y in panel.y..panel.y + panel.h {
        for x in panel.x..panel.x + panel.w {
            if kbdpanel::control_at(panel, (x as i32, y as i32))
                == Some(kbdpanel::KbdControl::Key(rawkey))
            {
                return (x as i32 + 4, y as i32 + 4);
            }
        }
    }
    panic!("no cap for rawkey {rawkey:#04x}");
}

/// Click a cap the way the window event does: press on the way down,
/// release on the way up.
fn click_keycap(app: &mut super::App, rawkey: u8) {
    let panel = keyboard_panel_rect();
    let control = kbdpanel::control_at(panel, keycap_center(rawkey)).expect("a cap is there");
    app.press_keyboard_panel_control(control);
    app.release_keyboard_panel_key();
}

/// Showing the keyboard grows the canvas by exactly the strip, and hiding
/// it gives the height back. The picture itself never changes size.
#[test]
fn the_keyboard_toggle_grows_and_shrinks_the_canvas() {
    let _guard = KeyboardUp::hidden();
    let mut app = test_app();
    let closed = super::window_present_height();
    assert!(!crate::video::keyboard_panel_shown());

    app.activate_bar_control(BarControl::Keyboard);
    assert!(crate::video::keyboard_panel_shown());
    assert_eq!(
        super::window_present_height(),
        closed + kbdpanel::KBD_PANEL_HEIGHT,
        "the canvas gained exactly the strip"
    );
    // The display keeps its own height; the strip came out of the window.
    assert_eq!(super::status_bar_top(), present_height() + KBD_HEIGHT);

    app.activate_bar_control(BarControl::Keyboard);
    assert!(!crate::video::keyboard_panel_shown());
    assert_eq!(super::window_present_height(), closed);
}

const KBD_HEIGHT: usize = kbdpanel::KBD_PANEL_HEIGHT;

/// Clicking a cap presses the Amiga key on the way down and releases it on
/// the way up, through the same door a host keystroke uses.
#[test]
fn clicking_a_cap_types_its_rawkey() {
    let mut app = test_app();
    let panel = keyboard_panel_rect();
    let control = kbdpanel::control_at(panel, keycap_center(0x20)).expect("the A cap");
    assert_eq!(control, kbdpanel::KbdControl::Key(0x20));

    app.press_keyboard_panel_control(control);
    assert!(app.amiga_rawkey_held(0x20), "A went down");
    assert!(
        app.emu.bus().keyboard.is_held(0x20),
        "and the matrix saw it"
    );
    // The host keyboard is not holding it: the strip is its own source.
    assert!(!rawkey_is_held(&app.held_rawkeys, 0x20));

    assert!(app.release_keyboard_panel_key(), "the lift was the strip's");
    assert!(!app.amiga_rawkey_held(0x20), "and came back up");
    assert!(!app.emu.bus().keyboard.is_held(0x20));
    // With nothing held, a lift belongs to whoever else wants it.
    assert!(!app.release_keyboard_panel_key());
}

/// Caps Lock is an ordinary key with a lamp: the strip sends the press and
/// release pair a real cap sends, and the MCU -- which owns the latch --
/// toggles the lamp on the press and discards the release. The cap reads
/// the lamp back from the MCU rather than mirroring the clicks.
#[test]
fn the_caps_cap_types_and_follows_the_mcus_lamp() {
    let mut app = test_app();
    assert!(!app.emu.bus().keyboard.caps_lock_led());

    click_keycap(&mut app, 0x62);
    assert!(app.emu.bus().keyboard.caps_lock_led(), "the lamp came on");
    assert!(app.keyboard_panel_view().caps_lit, "and the cap shows it");
    // A second click puts it out again: the release the strip sends in
    // between changes nothing, so the lamp toggles once per click.
    click_keycap(&mut app, 0x62);
    assert!(!app.emu.bus().keyboard.caps_lock_led());
    assert!(!app.keyboard_panel_view().caps_lit);
}

/// A qualifier clicked on its own is held for the next keystroke and let
/// go with it, which is how a one-button mouse types a shifted character.
#[test]
fn a_latched_qualifier_is_released_with_the_key_it_qualified() {
    let mut app = test_app();

    click_keycap(&mut app, AMIGA_RAWKEY_LEFT_SHIFT);
    assert!(
        app.amiga_rawkey_held(AMIGA_RAWKEY_LEFT_SHIFT),
        "Shift stayed down after the click"
    );

    let panel = keyboard_panel_rect();
    let a = kbdpanel::control_at(panel, keycap_center(0x20)).unwrap();
    app.press_keyboard_panel_control(a);
    assert!(
        app.amiga_rawkey_held(AMIGA_RAWKEY_LEFT_SHIFT),
        "still down across the keystroke"
    );
    app.release_keyboard_panel_key();
    assert!(!app.amiga_rawkey_held(0x20));
    assert!(
        !app.amiga_rawkey_held(AMIGA_RAWKEY_LEFT_SHIFT),
        "and came up with it"
    );
}

/// Ctrl+Amiga+Amiga starts the MCU's reset flow, and the strip lets go of
/// all three: latched qualifiers would be reported held through the
/// power-up stream and reset the machine again on the next keystroke.
#[test]
fn the_reset_chord_lets_go_of_every_latched_qualifier() {
    let mut app = test_app();
    const CTRL: u8 = 0x63;
    const LEFT_AMIGA: u8 = 0x66;
    const RIGHT_AMIGA: u8 = 0x67;

    click_keycap(&mut app, CTRL);
    click_keycap(&mut app, LEFT_AMIGA);
    assert!(app.amiga_rawkey_held(CTRL));
    assert!(app.amiga_rawkey_held(LEFT_AMIGA));

    // The third completes the chord, and the strip comes off the keyboard.
    let panel = keyboard_panel_rect();
    let ramiga = kbdpanel::control_at(panel, keycap_center(RIGHT_AMIGA)).unwrap();
    app.press_keyboard_panel_control(ramiga);
    for raw in [CTRL, LEFT_AMIGA, RIGHT_AMIGA] {
        assert!(!app.amiga_rawkey_held(raw), "{raw:#04x} was let go");
    }
    let view = app.keyboard_panel_view();
    for raw in [CTRL, LEFT_AMIGA, RIGHT_AMIGA] {
        assert_eq!(view.latch[usize::from(raw)], kbdpanel::Latch::None);
        assert!(!view.down[usize::from(raw)]);
    }
}

/// A key the host and the strip are both holding stays down for the
/// machine until the last of the two lets go. Neither source can cut the
/// other short, which is what a single de-duplicating table would do: the
/// second press would be swallowed and the first release believed.
#[test]
fn a_key_held_by_both_sources_stays_down_until_both_let_go() {
    let mut app = test_app();

    // The host takes A first.
    app.handle_amiga_key_event(0x20, true);
    assert!(app.emu.bus().keyboard.is_held(0x20));

    // Then the same cap is clicked. The machine already believes A is
    // down, so nothing new reaches it -- and nothing is recorded either.
    let panel = keyboard_panel_rect();
    let a = kbdpanel::control_at(panel, keycap_center(0x20)).unwrap();
    app.press_keyboard_panel_control(a);
    assert!(app.emu.bus().keyboard.is_held(0x20));

    // The cap comes up: the host still has it, so the key stays down.
    app.release_keyboard_panel_key();
    assert!(
        app.emu.bus().keyboard.is_held(0x20),
        "the host is still holding A"
    );
    assert!(app.amiga_rawkey_held(0x20));

    // Only the last holder's release reaches the machine.
    app.handle_amiga_key_event(0x20, false);
    assert!(!app.emu.bus().keyboard.is_held(0x20), "and now it is up");
    assert!(!app.amiga_rawkey_held(0x20));
}

/// The other way round: a qualifier latched on the strip survives a host
/// tap of the same key, and the machine sees one continuous hold rather
/// than the host's release cutting the latch short.
#[test]
fn a_latched_qualifier_survives_a_host_tap_of_the_same_key() {
    let mut app = test_app();
    const SHIFT: u8 = AMIGA_RAWKEY_LEFT_SHIFT;

    click_keycap(&mut app, SHIFT); // latched down by the strip
    assert!(app.emu.bus().keyboard.is_held(SHIFT));

    // A host press and release of the same qualifier while it is latched.
    app.handle_amiga_key_event(SHIFT, true);
    app.handle_amiga_key_event(SHIFT, false);
    assert!(
        app.emu.bus().keyboard.is_held(SHIFT),
        "the strip still has it latched"
    );

    // And the drawn latch agrees with the machine throughout: the panel
    // shows it locked down for exactly as long as the machine holds it.
    assert!(
        app.keyboard_panel_view().down[usize::from(SHIFT)] || {
            app.keyboard_panel_view().latch[usize::from(SHIFT)] != kbdpanel::Latch::None
        }
    );

    // The keystroke the latch was armed for takes it with it.
    click_keycap(&mut app, 0x20);
    assert!(!app.emu.bus().keyboard.is_held(SHIFT), "the latch cleared");
    assert!(!app.amiga_rawkey_held(SHIFT));
    let view = app.keyboard_panel_view();
    assert_eq!(view.latch[usize::from(SHIFT)], kbdpanel::Latch::None);
    assert!(!view.down[usize::from(SHIFT)]);
}

/// What the strip draws is what the machine believes, even when the host
/// had the same key first: the qualifier's press is swallowed as a
/// duplicate transition, but the strip's own hold is still recorded, so
/// its latch is not left over a machine that never heard of it.
#[test]
fn the_drawn_latch_matches_what_the_machine_holds() {
    let mut app = test_app();
    const SHIFT: u8 = AMIGA_RAWKEY_LEFT_SHIFT;

    app.handle_amiga_key_event(SHIFT, true); // the host has it first
    click_keycap(&mut app, SHIFT); // and the cap latches it
    let view = app.keyboard_panel_view();
    assert_eq!(view.latch[usize::from(SHIFT)], kbdpanel::Latch::OneShot);
    assert!(
        app.emu.bus().keyboard.is_held(SHIFT),
        "drawn latched, and really down"
    );

    // The host lets go. The strip's latch is still there, so the machine
    // must still have the key -- the host's release is not the last one.
    app.handle_amiga_key_event(SHIFT, false);
    assert_eq!(
        app.keyboard_panel_view().latch[usize::from(SHIFT)],
        kbdpanel::Latch::OneShot
    );
    assert!(
        app.emu.bus().keyboard.is_held(SHIFT),
        "the drawn latch is not a lie"
    );

    // And when the latch goes, so does the key.
    click_keycap(&mut app, 0x20);
    assert!(!app.emu.bus().keyboard.is_held(SHIFT));
    assert_eq!(
        app.keyboard_panel_view().latch[usize::from(SHIFT)],
        kbdpanel::Latch::None
    );
}

/// The inspectors are host state and outlive the machine they were opened
/// on, but everything they capture with is armed on the bus and the CPU. A
/// machine built by the launcher's Run comes up with none of it, so the swap
/// has to re-arm whatever is still open. Otherwise the Frame Analyzer sits
/// dead on the new machine until its own Run happens to re-arm it (a pause
/// and run, which looks like the pane rather than the machine having
/// stopped), and Recent PCs, the reverse controls and the heat map stay dead
/// with it.
#[test]
fn running_a_new_machine_rearms_the_open_inspectors() {
    let mut app = test_app();
    app.open_frame_analyzer();
    app.frame_analyzer_set_tab(AnalyzerTab::Memory);
    app.open_debugger();
    assert!(app.emu.bus().frame_analyzer_full());
    assert!(app.emu.bus().heat_map().is_some());
    assert!(app.emu.time_travel_enabled());

    let raw = crate::config::RawConfig::default();
    let cfg = crate::config::Config::try_from(raw.clone()).expect("default config");
    let emu = test_emulator(Box::new(NullSink), crate::config::CpuModel::M68000, &[]);
    app.run_machine(emu, &cfg, raw);

    // The panes are still open, so they must still be capturing.
    assert!(app.frame_analyzer_panel.is_some());
    assert!(app.debugger_panel.is_some());
    assert!(
        app.emu.bus().frame_analyzer_full(),
        "the analyzer captures the new machine without needing a pause and run"
    );
    assert!(
        app.emu.bus().heat_map().is_some(),
        "the Memory tab's map records the new machine"
    );
    assert!(
        app.emu.time_travel_enabled(),
        "the reverse controls work on the new machine"
    );
    app.debugger_step();
    app.debugger_step();
    assert!(
        !app.emu.machine.ui_pc_history().is_empty(),
        "Recent PCs records the new machine"
    );
}

/// What the beam diagram is laid out against has to come from Agnus, not
/// from the parity of the captured field.
///
/// An interlaced signal alternates a long field and a short field one line
/// shorter, so the capture's own line count moves every frame. Agnus reckons
/// the frame height that capture belongs to, and a programmable VARBEAMEN
/// total -- which overrides interlace and can be any value, odd or even --
/// is that height as it stands. Reading "short field" out of an even line
/// count would lay a 200-line programmable frame out as 201.
#[test]
fn the_capture_carries_the_frame_height_agnus_reckons() {
    let mut app = test_app();
    app.open_frame_analyzer();
    app.emu.bus_mut().custom_write(0x100, 2, 0x0004); // BPLCON0 LACE
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..6 {
        app.emu.step_frame().expect("frame");
        let trace = app.emu.bus().frame_bus_trace().expect("an armed capture");
        seen.insert((trace.rows, trace.nominal_rows));
    }
    let nominals: std::collections::BTreeSet<_> = seen.iter().map(|(_, n)| *n).collect();
    assert_eq!(
        nominals.len(),
        1,
        "the frame height holds still while the fields alternate, got {seen:?}"
    );
    let long = *nominals.iter().next().unwrap();
    assert!(
        seen.iter().all(|(rows, _)| *rows <= long),
        "a field is never longer than the frame it belongs to, got {seen:?}"
    );

    // A programmable total drives the beam entirely and overrides interlace,
    // so it is the layout height whether it is odd or even. VTOTAL and
    // BEAMCON0 are ECS registers, so this half needs an ECS Agnus.
    let mut raw = crate::config::RawConfig::default();
    raw.chipset.revision = Some("ECS".into());
    let cfg = crate::config::Config::try_from(raw.clone()).expect("ECS config");
    let emu = crate::emulator::build_machine(&cfg, Box::new(NullSink), false, true)
        .expect("bundled boot ROM");
    app.run_machine(emu, &cfg, raw);
    app.open_frame_analyzer();
    let bus = app.emu.bus_mut();
    bus.custom_write(0x1C8, 2, 199); // VTOTAL: last line 199 -> 200 lines
    bus.custom_write(0x1DC, 2, 1 << 5 | 1 << 7); // BEAMCON0 PAL | VARBEAMEN
    app.emu.step_frame().expect("frame");
    app.emu.step_frame().expect("frame");
    let trace = app.emu.bus().frame_bus_trace().expect("an armed capture");
    assert_eq!(
        (trace.rows, trace.nominal_rows),
        (200, 200),
        "a programmable total is the layout height as it stands"
    );
}

/// Running a new machine (the launcher's Run) lets go of the strip's
/// holds against the machine being replaced, so neither it nor the new one
/// is left with a key down that nothing will lift.
#[test]
fn running_a_new_machine_lets_go_of_the_strips_keys() {
    let mut app = test_app();
    click_keycap(&mut app, 0x63); // Ctrl, latched
    assert!(app.emu.bus().keyboard.is_held(0x63));

    let raw = crate::config::RawConfig::default();
    let cfg = crate::config::Config::try_from(raw.clone()).expect("default config");
    let emu = test_emulator(Box::new(NullSink), crate::config::CpuModel::M68000, &[]);
    app.run_machine(emu, &cfg, raw);

    assert!(
        !app.amiga_rawkey_held(0x63),
        "the latch went with the machine"
    );
    assert!(
        !app.emu.bus().keyboard.is_held(0x63),
        "and the new machine never saw it"
    );
    let view = app.keyboard_panel_view();
    assert_eq!(view.latch[0x63], kbdpanel::Latch::None);
    assert!(!view.down[0x63]);
}

/// Powering off does the same: the cold-boot machine comes up with the
/// caps drawn up and nothing latched against the machine that stopped.
#[test]
fn powering_off_lets_go_of_the_strips_keys() {
    let mut app = test_app();
    click_keycap(&mut app, 0x63);
    assert!(app.emu.bus().keyboard.is_held(0x63));

    app.toggle_power();
    assert!(!app.powered_on);
    assert!(!app.amiga_rawkey_held(0x63), "handed back with the power");
    assert!(!app.emu.bus().keyboard.is_held(0x63));
    assert_eq!(app.keyboard_panel_view().latch[0x63], kbdpanel::Latch::None);
}

/// And a reboot: a latch that rode through would be re-reported by the
/// MCU's power-up stream, which is exactly what starts the reset again.
#[test]
fn rebooting_lets_go_of_the_strips_keys() {
    let mut app = test_app();
    click_keycap(&mut app, 0x63);
    assert!(app.emu.bus().keyboard.is_held(0x63));

    app.activate_bar_control(BarControl::Reboot);
    assert!(!app.amiga_rawkey_held(0x63));
    assert!(!app.emu.bus().keyboard.is_held(0x63));
    assert_eq!(app.keyboard_panel_view().latch[0x63], kbdpanel::Latch::None);
}

/// Hiding the keyboard with a key still down on it hands that key back:
/// the strip is gone, so nothing is left to release it.
#[test]
fn hiding_the_keyboard_releases_what_it_was_holding() {
    let _guard = KeyboardUp::shown();
    let mut app = test_app();
    click_keycap(&mut app, 0x63); // Ctrl, latched
    assert!(app.amiga_rawkey_held(0x63));

    app.set_keyboard_panel_shown(false);
    assert!(!app.amiga_rawkey_held(0x63), "handed back");
    assert!(!app.emu.bus().keyboard.is_held(0x63));
}

#[test]
fn joystick_toggle_is_hit_tested_and_draws_each_mode() {
    let layout = bar_layout(&single_drive_media());
    let toggle = joystick_toggle_rect();
    let center = (
        (toggle.x + toggle.w / 2) as i32,
        (toggle.y + toggle.h / 2) as i32,
    );
    assert_eq!(control_at(center, &layout), Some(BarControl::Joystick));

    // Each mode lights the green glyph somewhere in the button (gamepad
    // body vs. keyboard keys), so the two states are visually distinct.
    let scale = 1;
    for mode in [JoystickInputMode::Gamepad, JoystickInputMode::Keyboard] {
        let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
        let mut v = view(FrontPanelStatus::default(), true, false);
        v.joystick_input_mode = mode;
        draw_status_bar_into(&mut frame, &v, scale);
        let lit = (toggle.y..toggle.y + toggle.h).any(|y| {
            (toggle.x..toggle.x + toggle.w)
                .any(|x| pixel(&frame, x, y, scale) == BUTTON_GLYPH.to_le_bytes())
        });
        assert!(lit, "joystick toggle drew no glyph for {mode:?}");
    }
}

#[test]
fn host_shortcut_modifier_uses_platform_convention() {
    #[cfg(target_os = "macos")]
    {
        assert!(host_shortcut_modifier_pressed(ModifiersState::SUPER));
        assert!(!host_shortcut_modifier_pressed(ModifiersState::ALT));
    }

    #[cfg(not(target_os = "macos"))]
    {
        assert!(host_shortcut_modifier_pressed(ModifiersState::ALT));
        assert!(!host_shortcut_modifier_pressed(ModifiersState::SUPER));
    }
}

#[test]
fn named_key_parser_accepts_modifiers_and_raw_codes() {
    assert_eq!(parse_amiga_key("ctrl"), Some(0x63));
    assert_eq!(parse_amiga_key("left-alt"), Some(0x64));
    assert_eq!(parse_amiga_key("ralt"), Some(0x65));
    assert_eq!(parse_amiga_key("lami"), Some(0x66));
    assert_eq!(parse_amiga_key("right-amiga"), Some(0x67));
    assert_eq!(parse_amiga_key("0x04"), Some(0x04));
    assert_eq!(parse_amiga_key("$04"), Some(0x04));
    assert_eq!(parse_amiga_key("unknown-key"), None);
}

#[test]
fn digit_key_names_press_the_digit_keys() {
    // 1-9 share their raw codes, but the zero key is $0A: raw code 0 is the
    // backtick key, so a bare 0 must not be read as a number.
    for (name, raw) in [
        ("1", 0x01),
        ("2", 0x02),
        ("5", 0x05),
        ("9", 0x09),
        ("0", 0x0A),
        (" 0 ", 0x0A),
    ] {
        assert_eq!(parse_amiga_key(name), Some(raw), "{name:?}");
    }
    // The raw code stays reachable in its hex forms, and other decimal
    // codes are untouched.
    assert_eq!(parse_amiga_key("0x00"), Some(0x00));
    assert_eq!(parse_amiga_key("$00"), Some(0x00));
    assert_eq!(parse_amiga_key("10"), Some(10));
    assert_eq!(parse_amiga_key("00"), Some(0x00));
}

#[test]
fn renderer_runs_once_per_emulated_frame() {
    assert!(should_render_emulated_frame(None, 0));
    assert!(!should_render_emulated_frame(Some(12), 12));
    assert!(should_render_emulated_frame(Some(12), 13));
}

#[test]
fn warp_burst_decouples_emulation_from_the_vsync_present() {
    let mut app = test_app();
    // test_app builds an unpaced (warp) emulator. Default warp level is
    // Max: retire many frames per presented frame, bounded by a wall-clock
    // budget so the loop still presents at vsync.
    app.warp_speed = WarpSpeed::Max;
    let (cap, budget) = app.warp_burst_plan(false);
    assert!(cap > 1, "warp Max must skip output frames, got cap {cap}");
    assert!(budget.is_some(), "Max bounds the burst by wall-clock time");

    // A fixed level retires exactly its multiplier in frames, with no time
    // bound -- predictable speed = level x refresh rate.
    app.warp_speed = WarpSpeed::X4;
    assert_eq!(app.warp_burst_plan(false), (4, None));

    // Headless capture renders every frame, so the burst must not engage
    // even though the core is unpaced.
    assert_eq!(app.warp_burst_plan(true), (1, None));

    // Real-time pacing presents one frame per loop regardless of level.
    app.emu.set_paced(true);
    assert_eq!(app.warp_burst_plan(false), (1, None));
}

/// Under warp a hand on the machine used to be stretched by the warp
/// factor: a tenth-of-a-second key tap was held for seconds of emulated
/// time (input.device repeated it) and two clicks landed too far apart to
/// be a double-click. A live key or mouse button now holds warp to
/// real-time pacing while it is down and for a grace period after, without
/// switching warp itself off.
#[test]
fn warp_yields_to_real_time_while_a_live_key_or_button_is_held() {
    let mut app = test_app();
    // test_app builds an unpaced (warp) emulator.
    app.warp_speed = WarpSpeed::X4;
    app.update_warp_input_yield();
    assert!(!app.emu.warp_input_yield(), "nothing touched yet");
    assert_eq!(app.warp_burst_plan(false), (4, None));

    // A host key goes down: real-time pacing, one frame per present, warp
    // still engaged as far as the toggle and the status bar are concerned.
    app.handle_live_amiga_key_event(0x20, true);
    app.update_warp_input_yield();
    assert!(app.emu.warp_input_yield());
    assert!(!app.emu.paced(), "warp itself stays on");
    assert_eq!(app.warp_burst_plan(false), (1, None));

    // Released, it keeps yielding through the grace period, so the next
    // press of a double-click is not flung seconds ahead...
    app.handle_live_amiga_key_event(0x20, false);
    app.update_warp_input_yield();
    assert!(app.emu.warp_input_yield(), "within the grace period");
    // ...and once the grace has run out, warp picks up again.
    app.warp_input_yield_until = Some(std::time::Instant::now());
    app.update_warp_input_yield();
    assert!(!app.emu.warp_input_yield());
    assert_eq!(app.warp_burst_plan(false), (4, None));

    // A mouse button on the guest's mouse does the same, held past any
    // grace: the hold itself keeps the yield up.
    let port = app.mouse_port().expect("fixture has a mouse in port 1");
    app.emu.bus_mut().input.set_mouse_button(port, 0, true);
    app.note_live_mouse_button(0, true);
    app.warp_input_yield_until = Some(std::time::Instant::now());
    app.update_warp_input_yield();
    assert!(app.emu.warp_input_yield(), "a held button keeps yielding");

    // Should the release go astray (capture dropped, focus lost), the
    // machine letting go of the button is enough to end it.
    app.release_mouse_buttons();
    app.warp_input_yield_until = Some(std::time::Instant::now());
    app.update_warp_input_yield();
    assert!(!app.emu.warp_input_yield());

    // Out of warp there is nothing to yield.
    app.handle_live_amiga_key_event(0x20, true);
    app.emu.set_paced(true);
    app.update_warp_input_yield();
    assert!(!app.emu.warp_input_yield());
}

/// When the machine is made to let go of a live key or button by something
/// other than the operator's release (a debugger hand-back, a capture
/// release, a scripted release), the live mark has to go with it.
/// Otherwise a later scripted or control-protocol press of the same key or
/// button revives it, and warp paces that scripted input to real time.
#[test]
fn a_forced_release_leaves_no_live_mark_for_scripted_input() {
    fn expire_grace_and_update(app: &mut super::App) -> bool {
        app.warp_input_yield_until = Some(std::time::Instant::now());
        app.update_warp_input_yield();
        app.emu.warp_input_yield()
    }
    let mut app = test_app();
    let port = app.mouse_port().expect("fixture has a mouse in port 1");

    // A live key whose physical release never arrives, released by force
    // (the debugger hand-back path), then pressed again by a script.
    app.handle_live_amiga_key_event(0x20, true);
    app.release_amiga_rawkey_if_held(0x20);
    app.handle_amiga_key_event(0x20, true);
    assert!(app.amiga_rawkey_held(0x20), "the script holds the key");
    assert!(!expire_grace_and_update(&mut app), "a scripted key hold");
    app.handle_amiga_key_event(0x20, false);

    // The same for a live button let go by a capture release.
    app.emu.bus_mut().input.set_mouse_button(port, 0, true);
    app.note_live_mouse_button(0, true);
    app.release_mouse_buttons();
    app.emu.bus_mut().input.set_mouse_button(port, 0, true);
    assert!(!expire_grace_and_update(&mut app), "a scripted button hold");
    app.emu.bus_mut().input.set_mouse_button(port, 0, false);

    // And for one a script let go of: the next pass drops the mark, so a
    // later scripted press cannot pick it back up.
    app.emu.bus_mut().input.set_mouse_button(port, 1, true);
    app.note_live_mouse_button(1, true);
    app.emu.bus_mut().input.set_mouse_button(port, 1, false);
    assert!(!expire_grace_and_update(&mut app));
    app.emu.bus_mut().input.set_mouse_button(port, 1, true);
    assert!(!expire_grace_and_update(&mut app), "a scripted button hold");
}

/// Scheduled and control-protocol keys are timed in emulated time already,
/// so warp has nothing to correct for them: a long paste typed as
/// keystrokes keeps its warp speed.
#[test]
fn warp_does_not_yield_to_scripted_keys() {
    let mut app = test_app();
    app.handle_amiga_key_event(0x20, true);
    assert!(app.amiga_rawkey_held(0x20), "the machine has the key down");
    app.update_warp_input_yield();
    assert!(!app.emu.warp_input_yield());
}

/// The yield can be turned off (`[emulation] warp_input_yield = false`,
/// Warp Settings -> Yield to Input) by an operator who would rather keep
/// full warp through their clicks and key presses than have held keys and
/// double-clicks behave. Off, a live key leaves warp at full speed, and
/// turning it off while a yield is in force ends that yield at once rather
/// than after its grace.
#[test]
fn warp_input_yield_can_be_turned_off() {
    use crate::video::menu::MenuAction;
    let mut app = test_app();
    app.warp_speed = WarpSpeed::X4;
    assert!(app.warp_yields_to_input, "on by default");

    app.handle_live_amiga_key_event(0x20, true);
    app.update_warp_input_yield();
    assert!(app.emu.warp_input_yield());

    app.run_menu_action(MenuAction::ToggleWarpInputYield, None);
    assert!(!app.warp_yields_to_input);
    assert!(!app.emu.warp_input_yield(), "off ends the yield in force");
    assert!(!app.emu.paced(), "warp itself stays on");
    assert_eq!(app.warp_burst_plan(false), (4, None));
    assert_eq!(
        app.machine_config.emulation.warp_input_yield,
        Some(false),
        "kept for the next launch like the other warp settings"
    );

    app.handle_live_amiga_key_event(0x20, false);
    app.handle_live_amiga_key_event(0x21, true);
    app.update_warp_input_yield();
    assert!(
        !app.emu.warp_input_yield(),
        "a live key no longer slows warp"
    );

    app.run_menu_action(MenuAction::ToggleWarpInputYield, None);
    assert!(app.emu.warp_input_yield(), "back on, the held key yields");
}

/// From the operator's side warp yielding to their input looks like warp
/// breaking (reported as such). The first yield after warp is engaged says
/// what is happening on screen: once per stretch of warp, so it does not
/// come back on every click, and never over a message already showing --
/// the warp toggle's own, typically, since its shortcut's Cmd or Alt is a
/// held Amiga key -- in which case it waits for the next yield.
#[test]
fn warp_input_yield_is_named_once_per_stretch_of_warp() {
    fn yield_again(app: &mut super::App) {
        app.warp_input_yield_until = Some(std::time::Instant::now());
        app.update_warp_input_yield();
        assert!(!app.emu.warp_input_yield());
        app.note_live_input();
        app.update_warp_input_yield();
        assert!(app.emu.warp_input_yield());
    }
    fn osd(app: &mut super::App) -> Option<String> {
        app.active_osd_text().map(|(text, _)| text)
    }
    let mut app = test_app();
    app.osd = None;
    yield_again(&mut app);
    assert_eq!(osd(&mut app).as_deref(), Some(super::WARP_INPUT_YIELD_HINT));

    app.osd = None;
    yield_again(&mut app);
    assert_eq!(osd(&mut app), None, "once per stretch of warp");

    // Warp off and on again starts a new stretch, but the message already
    // up keeps the screen and the hint waits for the next yield.
    app.emu.set_paced(true);
    app.update_warp_input_yield();
    app.emu.set_paced(false);
    app.show_osd("Warp speed on (Max)");
    yield_again(&mut app);
    assert_eq!(osd(&mut app).as_deref(), Some("Warp speed on (Max)"));
    app.osd = None;
    yield_again(&mut app);
    assert_eq!(osd(&mut app).as_deref(), Some(super::WARP_INPUT_YIELD_HINT));

    // A yield that outlasts the message in its way -- the toggle's Alt
    // still held, or clicks landing inside the grace -- names itself as
    // soon as that message has gone, without waiting for a fresh yield.
    app.emu.set_paced(true);
    app.update_warp_input_yield();
    app.emu.set_paced(false);
    app.show_osd("Warp speed on (Max)");
    app.handle_live_amiga_key_event(0x20, true);
    app.update_warp_input_yield();
    assert!(app.emu.warp_input_yield());
    assert_eq!(osd(&mut app).as_deref(), Some("Warp speed on (Max)"));
    app.osd.as_mut().expect("message up").expires_at = std::time::Instant::now();
    app.update_warp_input_yield();
    assert!(app.emu.warp_input_yield(), "the held key keeps the yield");
    assert_eq!(osd(&mut app).as_deref(), Some(super::WARP_INPUT_YIELD_HINT));
}

/// The message box does not wrap, and autocrop anchors it to the guest's
/// playfield, two canvas pixels per lores pixel. The hint's whole line fits
/// a 320-pixel playfield; on a 256-pixel one it would run 45 pixels out of
/// the crop, so the short form is drawn there instead, and that still fits
/// a 192-pixel playfield.
#[test]
fn warp_input_yield_hint_stays_inside_narrow_cropped_playfields() {
    use super::{WARP_INPUT_YIELD_HINT as FULL, WARP_INPUT_YIELD_HINT_SHORT as SHORT};
    for scale in [1, 2] {
        for (lores_width, expected) in [(320, FULL), (256, SHORT), (192, SHORT)] {
            let anchor = (40, 20, 2 * lores_width, 200);
            let text = super::osd_fitted_text(FULL, Some(SHORT), scale, 0, anchor);
            assert_eq!(text, expected, "{lores_width} lores pixels at {scale}x");
            let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
            let rect = super::draw_osd(&mut frame, text, false, scale, 0, anchor);
            assert!(
                rect.x + rect.w <= (anchor.0 + anchor.2) * scale,
                "{text:?} runs out of a {lores_width}-pixel crop at {scale}x"
            );
        }
    }
    // A message with no short form is drawn whole, however narrow.
    let narrow = (40, 20, 2 * 192, 200);
    assert_eq!(super::osd_fitted_text(FULL, None, 1, 0, narrow), FULL);
}

#[test]
fn floppy_hover_name_fits_the_cropped_osd() {
    let full = "DF0: A very long demo filename that cannot fit across the playfield.adf";
    for scale in [1, 2] {
        let crop = (40, 20, 384, 200);
        let corner = 4 * scale;
        let fitted = super::osd_fitted_disk_name(full, scale, corner, crop);
        assert!(fitted.starts_with("DF0: A"));
        assert!(fitted.contains("..."));
        assert!(fitted.ends_with("field.adf"));
        let width = crate::video::font::text_width(&fitted, 2 * scale);
        assert!(width <= (crop.2 - 24) * scale - corner);
        assert_eq!(
            super::osd_fitted_disk_name("DF1: Demo.adf", scale, corner, crop),
            "DF1: Demo.adf"
        );
        let narrow = (40, 20, 76, 200);
        assert_eq!(
            super::osd_fitted_disk_name(full, scale, corner, narrow),
            "DF0"
        );
        assert_eq!(
            super::osd_fitted_disk_name("Reset with DF1: Demo.adf", scale, corner, narrow),
            "DF1"
        );
    }
}

#[test]
fn cycle_warp_speed_walks_the_levels() {
    let mut app = test_app();
    app.warp_speed = WarpSpeed::X8;
    app.cycle_warp_speed();
    assert_eq!(app.warp_speed, WarpSpeed::X16);
    app.cycle_warp_speed();
    assert_eq!(app.warp_speed, WarpSpeed::Max);
    app.cycle_warp_speed();
    assert_eq!(app.warp_speed, WarpSpeed::X2);
}

#[test]
fn burst_frames_preserves_warp_and_runahead_frame_counts() {
    let mut app = test_app();
    app.warp_speed = WarpSpeed::X4;
    assert_eq!(app.burst_frames(false), (4, 0, None));

    app.emu.set_paced(true);
    app.emu.bus_mut().set_rtc_present(false);
    app.run_ahead_frames = 2;
    assert_eq!(app.runahead_block_reason(), None);
    assert_eq!(app.burst_frames(false), (3, 2, None));
    assert_eq!(
        app.burst_frames(true),
        (1, 0, None),
        "scheduled capture uses committed frames only"
    );
}

#[test]
fn armed_debugger_stop_blocks_runahead() {
    let mut app = test_app();
    app.emu.set_paced(true);
    app.emu.bus_mut().set_rtc_present(false);
    app.run_ahead_frames = 1;
    assert_eq!(app.runahead_effective_frames(), 1);

    app.emu.machine.ui_set_breakpoint(0x00FC_0000, None, 0);
    assert_eq!(app.runahead_effective_frames(), 0);
    assert_eq!(
        app.runahead_block_reason(),
        Some("debugger stop conditions armed")
    );
}

#[test]
fn transient_debug_observers_block_runahead() {
    let mut app = test_app();
    app.emu.set_paced(true);
    app.emu.bus_mut().set_rtc_present(false);
    app.run_ahead_frames = 1;

    app.emu
        .bus_mut()
        .inject_bus_fault(crate::bus::FaultInjection {
            start: 0x1000,
            end: 0x1001,
            on_read: true,
            on_write: false,
            remaining: Some(1),
            hits: 0,
        });
    assert_eq!(
        app.runahead_block_reason(),
        Some("injected bus fault armed")
    );
    app.emu.bus_mut().clear_injected_bus_faults();

    app.emu.bus_mut().set_chipset_validation(true);
    assert_eq!(
        app.runahead_block_reason(),
        Some("chipset validation armed")
    );
    app.emu.bus_mut().set_chipset_validation(false);

    app.emu.bus_mut().set_smc_detection(true);
    assert_eq!(app.runahead_block_reason(), Some("SMC detection armed"));
    app.emu.bus_mut().set_smc_detection(false);

    app.emu.bus_mut().set_heat_map(Some((0, 0x10000)));
    assert_eq!(app.runahead_block_reason(), Some("memory heat map armed"));
    app.emu.bus_mut().set_heat_map(None);

    app.emu.bus_mut().set_frame_analyzer_enabled(true);
    assert_eq!(app.runahead_block_reason(), Some("frame analyzer armed"));
    app.emu.bus_mut().set_frame_analyzer_enabled(false);

    app.emu.machine.ui_set_pc_history_enabled(true);
    assert_eq!(
        app.runahead_block_reason(),
        Some("debugger PC history active")
    );
}

/// Run-ahead used to count CPU-budget quanta (shorter than a field) as
/// frames and to restore its anchor the way a save-state load does, which
/// blocks the field in progress. Within a few refreshes a burst ended with
/// no completed field to present, or on the field already shown, and
/// run-ahead turned itself off: "speculative frame was not renderable"
/// (#1065). Every burst now commits one field and looks whole fields
/// ahead, so every refresh presents a new future field, rendered from the
/// newest input, once and in order, and run-ahead stays on. A refresh that
/// kept its picture would show a future computed from older input.
#[test]
fn runahead_bursts_present_each_future_field_once_and_stay_enabled() {
    for level in [1u8, 2, 4] {
        let mut app = test_app();
        app.emu.set_paced(true);
        app.emu.bus_mut().set_rtc_present(false);
        app.run_ahead_frames = level;
        assert_eq!(app.runahead_effective_frames(), level);

        let mut presented = Vec::new();
        for pass in 0..12 {
            assert_eq!(
                app.step_local_burst(false),
                Some(true),
                "level {level}, pass {pass}: every refresh presents a new future field"
            );
            presented.push(app.last_rendered_emulated_frame.unwrap());
            assert_eq!(app.run_ahead_frames, level, "run-ahead stays enabled");
            assert_eq!(
                app.last_rendered_emulated_frame,
                Some(app.emu.bus().emulated_frames() + u64::from(level)),
                "level {level}, pass {pass}: the display is that many fields ahead of the \
                 committed machine"
            );
        }
        assert!(
            presented.windows(2).all(|pair| pair[1] == pair[0] + 1),
            "level {level}: each future field is presented once, in order: {presented:?}"
        );
    }
}

/// A burst can end on the field the display already shows (the guest held
/// a field open), and right after a reset no field has completed yet.
/// Neither is a rendering failure that should disable run-ahead; the
/// display just keeps its image.
#[test]
fn runahead_future_with_nothing_new_is_unchanged_not_unrenderable() {
    use super::app_session::RunAheadFuture;
    let mut app = test_app();
    assert!(!app.emu.bus().frame_render_available());
    assert_eq!(app.present_runahead_future(), RunAheadFuture::Unchanged);

    assert!(app.emu.step_runahead_frame().unwrap());
    assert_eq!(app.present_runahead_future(), RunAheadFuture::Presented);
    assert_eq!(app.present_runahead_future(), RunAheadFuture::Unchanged);
}

/// The guest can hold the beam back with VHPOSW writes, so a field need not
/// end. A run-ahead step that waited for the field to end never returned
/// and hung the window thread; it now gives up after a bounded emulated
/// time, the burst ends without speculating, and run-ahead stays on.
#[test]
fn runahead_burst_returns_when_the_guest_holds_the_field_open() {
    // start: move.w #0,$dff02c.l ; bra.s start
    let mut app = test_app_with_audio_cpu_and_program(
        Box::new(NullSink),
        crate::config::CpuModel::M68000,
        &[0x33fc, 0x0000, 0x00df, 0xf02c, 0x60f6],
    );
    app.emu.set_paced(true);
    app.emu.bus_mut().set_rtc_present(false);
    app.run_ahead_frames = 2;
    assert_eq!(app.runahead_effective_frames(), 2);
    for pass in 0..3 {
        let start = app.emu.bus().emulated_cck();
        assert_eq!(
            app.step_local_burst(false),
            None,
            "pass {pass}: no speculation past a field that does not end"
        );
        assert!(
            app.emu.bus().emulated_cck() > start,
            "the machine still runs"
        );
        assert_eq!(
            app.emu.bus().emulated_frames(),
            0,
            "the guest holds field 0 open"
        );
        assert_eq!(app.run_ahead_frames, 2, "run-ahead stays enabled");
    }
}

#[test]
fn incomplete_speculative_burst_restores_anchor_before_disabling_runahead() {
    let mut app = test_app();
    app.run_ahead_frames = 2;
    app.emu.bus_mut().mem.chip_ram[0x2000] = 0x12;
    let anchor = app.emu.runahead_snapshot().unwrap();

    app.emu.bus_mut().mem.chip_ram[0x2000] = 0xAB;
    app.restore_runahead_anchor(Some(&anchor), false, true);

    assert_eq!(app.emu.bus().mem.chip_ram[0x2000], 0x12);
    assert_eq!(app.run_ahead_frames, 0);
}

#[test]
fn mouse_delta_integrator_keeps_fractional_remainder() {
    let mut delta = 0.75;
    assert_eq!(take_integral_mouse_delta(&mut delta), 0);
    assert_eq!(delta, 0.75);

    delta += 0.5;
    assert_eq!(take_integral_mouse_delta(&mut delta), 1);
    assert_eq!(delta, 0.25);

    delta -= 1.5;
    assert_eq!(take_integral_mouse_delta(&mut delta), -1);
    assert_eq!(delta, -0.25);
}

/// A brisk flick of a high-resolution host mouse (X11 reports raw device
/// counts) used to land in the 8-bit JOYxDAT counters in one piece: 200
/// counts right read back as 56 counts left, and the pointer jumped the
/// wrong way. Host motion now reaches the counters at most
/// HOST_MOUSE_COUNTS_PER_FRAME per axis per emulated frame, with one more
/// frame's worth carried and the rest dropped.
#[test]
fn a_fast_host_mouse_never_wraps_the_quadrature_counters() {
    use super::HOST_MOUSE_COUNTS_PER_FRAME as PER_FRAME;
    fn next_frame(app: &mut super::App) {
        let frame = app.emu.bus().emulated_frames();
        while app.emu.bus().emulated_frames() == frame {
            app.emu.step_frame().expect("frame");
        }
    }
    let mut app = test_app();
    let port = app.mouse_port().expect("fixture has a mouse in port 1");
    let counters = |app: &super::App| {
        let p = &app.emu.bus().input.ports[port];
        (p.counter_x, p.counter_y)
    };
    let mut last = counters(&app);
    let mut moved = |app: &super::App| {
        let now = counters(app);
        let delta = (
            now.0.wrapping_sub(last.0) as i8,
            now.1.wrapping_sub(last.1) as i8,
        );
        last = now;
        delta
    };

    app.add_host_mouse_delta(200.0, -200.0);
    assert_eq!(
        moved(&app),
        (PER_FRAME as i8, -PER_FRAME as i8),
        "a frame's worth goes in, each axis the way the hand went"
    );
    app.add_host_mouse_delta(30.0, 0.0);
    assert_eq!(moved(&app), (0, 0), "this frame has had its share");

    next_frame(&mut app);
    app.deliver_host_mouse_motion();
    assert_eq!(
        moved(&app),
        (PER_FRAME as i8, -PER_FRAME as i8),
        "one more frame's worth was carried"
    );
    next_frame(&mut app);
    app.deliver_host_mouse_motion();
    assert_eq!(
        moved(&app),
        (0, 0),
        "the rest of the flick was dropped, so the pointer stops with the hand"
    );

    // Ordinary motion is untouched: it arrives whole and at once.
    app.add_host_mouse_delta(12.0, 5.0);
    assert_eq!(moved(&app), (12, 5));
}

#[test]
fn canvas_sized_check_tolerates_rounding_but_not_a_resize() {
    use super::{logical_size_is_canvas, FB_WIDTH};
    let canvas_h = 600;
    // Exact and sub-pixel-off both count as canvas-sized.
    assert!(logical_size_is_canvas(
        FB_WIDTH as f64,
        canvas_h as f64,
        canvas_h,
        1.0
    ));
    assert!(logical_size_is_canvas(
        FB_WIDTH as f64 + 1.0,
        canvas_h as f64 - 1.0,
        canvas_h,
        1.0
    ));
    // A real resize in either dimension does not.
    assert!(!logical_size_is_canvas(
        FB_WIDTH as f64 + 40.0,
        canvas_h as f64,
        canvas_h,
        1.0
    ));
    assert!(!logical_size_is_canvas(
        FB_WIDTH as f64,
        canvas_h as f64 + 40.0,
        canvas_h,
        1.0
    ));
}

#[test]
fn scaled_canvas_size_keeps_ownership_when_height_changes() {
    use super::{canvas_window_size, logical_size_is_canvas};

    let with_bar = canvas_window_size(600, 2.0);
    let without_bar = canvas_window_size(540, 2.0);
    assert_eq!(with_bar.width, (FB_WIDTH * 2) as f64);
    assert_eq!(with_bar.height, 1200.0);
    assert_eq!(without_bar.width, with_bar.width);
    assert_eq!(with_bar.height - without_bar.height, 120.0);
    assert!(logical_size_is_canvas(
        with_bar.width + 1.0,
        with_bar.height - 1.0,
        600,
        2.0,
    ));
    assert!(!logical_size_is_canvas(
        with_bar.width,
        with_bar.height,
        600,
        1.0,
    ));
    assert!(!logical_size_is_canvas(
        with_bar.width + 40.0,
        with_bar.height,
        600,
        2.0,
    ));
}

#[test]
fn asynchronous_canvas_snap_owns_the_platform_clamped_resize_once() {
    use super::resize_is_canvas_owned;
    use std::time::{Duration, Instant};

    let now = Instant::now();
    let mut deadline = Some(now + Duration::from_secs(1));
    assert!(resize_is_canvas_owned(
        &mut deadline,
        now,
        640.0,
        480.0,
        600,
        2.0
    ));
    assert!(deadline.is_none(), "the asynchronous response is consumed");

    // The same off-canvas dimensions later are a user resize, not a standing
    // exemption left behind by the snap request.
    assert!(!resize_is_canvas_owned(
        &mut deadline,
        now,
        640.0,
        480.0,
        600,
        2.0
    ));
}

#[test]
fn ignored_canvas_snap_expires_before_a_later_user_resize() {
    use super::resize_is_canvas_owned;
    use std::time::{Duration, Instant};

    let now = Instant::now();
    let mut deadline = Some(now);
    assert!(!resize_is_canvas_owned(
        &mut deadline,
        now + Duration::from_millis(1),
        640.0,
        480.0,
        600,
        2.0
    ));
    assert!(deadline.is_none(), "the expired request is discarded");
}

#[test]
fn status_bar_draws_hdd_led_only_on_ide_machines() {
    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    // Row 2 of 3 is where the HDD LED sits on an IDE machine.
    let hdd = led_row_rect(2, 3);

    // No IDE port: the HDD row stays status-bar background.
    draw_status_bar_into(
        &mut frame,
        &view(FrontPanelStatus::default(), true, false),
        scale,
    );
    assert_eq!(
        pixel(&frame, hdd.x + hdd.w / 2, hdd.y + hdd.h / 2, scale),
        STATUS_BG.to_le_bytes()
    );

    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                hdd_led: Some(false),
                ..FrontPanelStatus::default()
            },
            true,
            false,
        ),
        scale,
    );
    assert_eq!(
        pixel(&frame, hdd.x + hdd.w / 2, hdd.y + hdd.h / 2, scale),
        HDD_LED_OFF.to_le_bytes()
    );

    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                hdd_led: Some(true),
                ..FrontPanelStatus::default()
            },
            true,
            false,
        ),
        scale,
    );
    assert_eq!(
        pixel(&frame, hdd.x + hdd.w / 2, hdd.y + hdd.h / 2, scale),
        HDD_LED_ON.to_le_bytes()
    );
}

#[test]
fn status_bar_draws_power_and_fdd_led_states() {
    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                power_led_bright: true,
                fdd_led_on: false,
                fdd_drive_leds: [false; 4],
                fdd_track: Some(5),
                hdd_led: None,
                cd_led: None,
                cd_track: None,
                output_volume_percent: 100,
            },
            true,
            false,
        ),
        scale,
    );

    let power = led_row_rect(0, 2);
    let fdd = led_row_rect(1, 2);
    assert_eq!(
        pixel(&frame, power.x + power.w / 2, power.y + power.h / 2, scale),
        POWER_LED_BRIGHT.to_le_bytes()
    );
    assert_eq!(
        pixel(&frame, fdd.x + fdd.w / 2, fdd.y + fdd.h / 2, scale),
        FDD_LED_OFF.to_le_bytes()
    );
    let hundreds = fdd_track_digit_rect(0);
    let ones = fdd_track_digit_rect(2);
    assert_eq!(
        pixel(
            &frame,
            hundreds.x + hundreds.w / 2,
            hundreds.y + hundreds.h / 2,
            scale
        ),
        TRACK_SEGMENT_OFF.to_le_bytes()
    );
    assert_eq!(
        pixel(&frame, ones.x + ones.w / 2, ones.y + ones.h / 2, scale),
        TRACK_SEGMENT_ON.to_le_bytes()
    );

    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                power_led_bright: false,
                fdd_led_on: true,
                fdd_drive_leds: [true, false, false, false],
                fdd_track: Some(42),
                hdd_led: None,
                cd_led: None,
                cd_track: None,
                output_volume_percent: 100,
            },
            true,
            false,
        ),
        scale,
    );
    assert_eq!(
        pixel(&frame, fdd.x + fdd.w / 2, fdd.y + fdd.h / 2, scale),
        FDD_LED_ON.to_le_bytes()
    );
}

#[test]
fn power_led_is_bright_dim_or_off_by_the_led_line() {
    let scale = 1;
    let power = led_row_rect(0, 2);
    let center = |frame: &[u8]| pixel(frame, power.x + power.w / 2, power.y + power.h / 2, scale);
    let render = |led_engaged: bool, powered: bool| {
        let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
        draw_status_bar_into(
            &mut frame,
            &view(
                FrontPanelStatus {
                    power_led_bright: led_engaged,
                    fdd_led_on: false,
                    fdd_drive_leds: [false; 4],
                    fdd_track: Some(0),
                    hdd_led: None,
                    cd_led: None,
                    cd_track: None,
                    output_volume_percent: 100,
                },
                powered,
                false,
            ),
            scale,
        );
        center(&frame)
    };
    // Powered: full brightness while the guest holds /LED engaged, dimmed
    // -- still lit -- once it releases it, as on A500 rev 6+ boards.
    assert_eq!(render(true, true), POWER_LED_BRIGHT.to_le_bytes());
    assert_eq!(render(false, true), POWER_LED_DIM.to_le_bytes());
    // Unpowered: dark regardless of the /LED line.
    assert_eq!(render(true, false), POWER_LED_OFF.to_le_bytes());
}

#[test]
fn status_bar_extinguishes_power_led_when_host_power_is_off() {
    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                power_led_bright: true,
                fdd_led_on: false,
                fdd_drive_leds: [false; 4],
                fdd_track: Some(0),
                hdd_led: None,
                cd_led: None,
                cd_track: None,
                output_volume_percent: 100,
            },
            false,
            false,
        ),
        scale,
    );

    let power = led_row_rect(0, 2);
    assert_eq!(
        pixel(&frame, power.x + power.w / 2, power.y + power.h / 2, scale),
        POWER_LED_OFF.to_le_bytes()
    );
}

#[test]
fn status_bar_stacks_fdd_led_under_power_led() {
    let power = led_row_rect(0, 2);
    let fdd = led_row_rect(1, 2);
    let track = fdd_track_counter_rect();
    let layout = bar_layout(&single_drive_media());

    assert_eq!(fdd.x, power.x);
    assert_eq!(fdd.w, power.w);
    assert!(fdd.y >= power.y + power.h);
    assert!(track.x >= power.x + power.w);
    assert!(layout.drive_load[0].unwrap().x >= track.x + track.w);
}

#[test]
fn status_bar_power_button_glyph_tracks_power_state() {
    let scale = 1;
    let button = power_button_rect();
    // A pixel squarely on the glyph's vertical bar (button centre
    // column, a few rows above centre), where line coverage is full.
    let gx = button.x + button.w / 2;
    let gy = button.y + button.h / 2 - 3;

    for (powered_on, expected) in [(true, POWER_GLYPH_ON), (false, POWER_GLYPH_OFF)] {
        let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
        draw_status_bar_into(
            &mut frame,
            &view(
                FrontPanelStatus {
                    power_led_bright: powered_on,
                    fdd_led_on: false,
                    fdd_drive_leds: [false; 4],
                    fdd_track: Some(0),
                    hdd_led: None,
                    cd_led: None,
                    cd_track: None,
                    output_volume_percent: 100,
                },
                powered_on,
                false,
            ),
            scale,
        );
        assert_eq!(pixel(&frame, gx, gy, scale), expected.to_le_bytes());
    }
}

#[test]
fn test_screen_paints_colour_bars_over_a_grey_wedge() {
    use crate::video::{FB_HEIGHT, FB_PIXELS, FB_WIDTH};
    let mut fb = vec![0u32; FB_PIXELS];
    paint_test_screen(&mut fb);

    // Top region: leftmost bar is grey, rightmost is blue, and the
    // pattern extends to the capture edges (the region left of the
    // glass keeps the first bar's colour).
    assert_eq!(fb[0], rgba(192, 192, 192));
    assert_eq!(fb[TV_CAPTURED_SOURCE_X - 1], rgba(192, 192, 192));
    assert_eq!(fb[FB_WIDTH - 1], rgba(0, 0, 192));

    // The bars are laid out on the glass: the first bar boundary sits a
    // seventh of the captured aperture in from its start, so the card
    // reads centred through the TV presentation.
    let bar_w = TV_CAPTURED_WIDTH.div_ceil(7);
    assert_eq!(
        fb[TV_CAPTURED_SOURCE_X + bar_w - 1],
        rgba(192, 192, 192),
        "last column of the first bar"
    );
    assert_eq!(
        fb[TV_CAPTURED_SOURCE_X + bar_w],
        rgba(192, 192, 0),
        "first column of the second bar"
    );

    // Bottom region: grey wedge runs from black at the left to white
    // at the right.
    let bottom = (FB_HEIGHT - 1) * FB_WIDTH;
    assert_eq!(fb[bottom], rgba(0, 0, 0));
    assert_eq!(fb[bottom + FB_WIDTH - 1], rgba(255, 255, 255));
}

#[test]
fn embedded_brand_assets_decode_with_transparent_edges() {
    let logo = copperline_logo_image().expect("embedded logo PNG");
    assert_eq!((logo.width, logo.height), (620, 128));
    assert_eq!(logo.rgba[3], 0);
    assert!(logo.rgba.chunks_exact(4).any(|px| px[3] == 0xFF));

    let icon = copperline_icon_image().expect("embedded icon PNG");
    assert_eq!((icon.width, icon.height), (256, 256));
    assert_eq!(icon.rgba[3], 0);
    assert!(icon.rgba.chunks_exact(4).any(|px| px[3] == 0xFF));
}

#[test]
fn test_screen_blits_copperline_logo_over_colour_bars() {
    let mut fb = vec![0u32; FB_PIXELS];
    paint_test_screen(&mut fb);

    let logo = copperline_logo_image().expect("embedded logo PNG");
    let (idx, px) = logo
        .rgba
        .chunks_exact(4)
        .enumerate()
        .find(|(_, px)| px[3] == 0xFF)
        .expect("opaque logo pixel");
    // Centred on the glass: the captured aperture's columns, and the
    // aperture's field-row window above the wedge.
    let glass_top = TV_PRESENT_SOURCE_Y / 2;
    let bars_h = glass_top + TV_PAL_PRESENT_HEIGHT / 2 * 4 / 5;
    let x =
        TV_CAPTURED_SOURCE_X + TV_CAPTURED_WIDTH.saturating_sub(logo.width) / 2 + idx % logo.width;
    let y = glass_top + (bars_h - glass_top).saturating_sub(logo.height) / 2 + idx / logo.width;

    assert_eq!(
        fb[y * FB_WIDTH + x],
        rgba(px[0] as u32, px[1] as u32, px[2] as u32)
    );
}

#[test]
fn power_button_sits_left_of_reboot_without_overlap() {
    let power = power_button_rect();
    let reboot = reboot_button_rect();
    let volume = volume_slider_track_rect();
    assert!(power.x + power.w <= reboot.x);
    assert!(power.x >= volume.x + volume.w);
    assert_eq!(power.y, reboot.y);
    assert_eq!(power.h, reboot.h);
}

#[test]
fn pause_button_sits_left_of_power_without_overlap() {
    let pause = pause_button_rect();
    let power = power_button_rect();
    let volume = volume_slider_track_rect();
    assert!(pause.x + pause.w <= power.x);
    assert!(pause.x >= volume.x + volume.w);
    assert_eq!(pause.y, power.y);
    assert_eq!(pause.h, power.h);
}

#[test]
fn status_bar_pause_button_glyph_tracks_pause_state() {
    let scale = 1;
    let button = pause_button_rect();
    // Centre column, a few rows above centre: on the play triangle's
    // body when paused and between the pause bars when running.
    let cx = button.x + button.w / 2;
    let cy = button.y + button.h / 2;

    // Paused: a play triangle fills the centre column.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                power_led_bright: true,
                fdd_led_on: false,
                fdd_drive_leds: [false; 4],
                fdd_track: Some(0),
                hdd_led: None,
                cd_led: None,
                cd_track: None,
                output_volume_percent: 100,
            },
            true,
            true,
        ),
        scale,
    );
    assert_eq!(pixel(&frame, cx, cy, scale), BUTTON_GLYPH.to_le_bytes());

    // Running: the gap between the two pause bars leaves the centre
    // column on the button face.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                power_led_bright: true,
                fdd_led_on: false,
                fdd_drive_leds: [false; 4],
                fdd_track: Some(0),
                hdd_led: None,
                cd_led: None,
                cd_track: None,
                output_volume_percent: 100,
            },
            true,
            false,
        ),
        scale,
    );
    assert_ne!(pixel(&frame, cx, cy, scale), BUTTON_GLYPH.to_le_bytes());
}

#[test]
fn status_bar_draws_disk_image_button_next_to_track_counter() {
    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                power_led_bright: true,
                fdd_led_on: false,
                fdd_drive_leds: [false; 4],
                fdd_track: Some(5),
                hdd_led: None,
                cd_led: None,
                cd_track: None,
                output_volume_percent: 50,
            },
            true,
            false,
        ),
        scale,
    );

    let layout = bar_layout(&single_drive_media());
    let button = layout.drive_load[0].unwrap();
    let track = fdd_track_counter_rect();
    assert!(button.x >= track.x + track.w);
    assert_eq!(
        pixel(&frame, button.x + 5, button.y + 11, scale),
        DISK_BODY.to_le_bytes()
    );
    assert_eq!(
        pixel(&frame, button.x + button.w / 2, button.y + 15, scale),
        DISK_LABEL.to_le_bytes()
    );
    // The drive number 0 is written on the disk label (top-left of
    // the 3x5 digit).
    assert_eq!(
        pixel(&frame, button.x + 12, button.y + 12, scale),
        DISK_BODY_SHADOW.to_le_bytes()
    );
}

#[test]
fn status_bar_lights_each_drive_label_from_its_own_led() {
    // Each disk button's label is that drive's activity LED: amber only
    // behind the drives whose motors run, with the drive number still
    // printed on it, while the case LED shows any of them.
    for (scale, media_bar) in [(1, media(2, None)), (2, media(4, Some(true)))] {
        let layout = bar_layout(&media_bar);
        let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
        let mut v = view(
            FrontPanelStatus {
                fdd_led_on: true,
                fdd_drive_leds: [false, true, false, false],
                ..FrontPanelStatus::default()
            },
            true,
            false,
        );
        v.media = media_bar;
        v.media.drives[1].write_protected = Some(true);
        draw_status_bar_into(&mut frame, &v, scale);

        let connected = (0..4).filter(|&idx| media_bar.drives[idx].connected);
        for idx in connected {
            let button = layout.drive_load[idx].unwrap();
            // The 16px disk body is centred vertically in the button. Its
            // label spans body rows 9-14 from 6px into the button, and the
            // 3x5 drive number's bottom row (solid for every digit) is
            // body row 13 from 12px in.
            let body_y = button.y + (button.h - 16) / 2;
            let at = |x: usize, y: usize| pixel(&frame, x * scale, y * scale, scale);
            let label = at(button.x + 7, body_y + 10);
            let digit = at(button.x + 12, body_y + 13);
            assert_eq!(
                at(button.x + 14, body_y + 6) == super::DISK_LOCK.to_le_bytes(),
                idx == 1,
                "DF{idx} lock, scale {scale}"
            );
            let expected = if idx == 1 { DISK_LABEL_LIT } else { DISK_LABEL };
            assert_eq!(
                label,
                expected.to_le_bytes(),
                "DF{idx} label, scale {scale}"
            );
            assert_eq!(
                digit,
                DISK_BODY_SHADOW.to_le_bytes(),
                "DF{idx} number, scale {scale}"
            );
        }
        // PWR and FDD only: the view reports no CD LED.
        let fdd = led_row_rect(1, 2);
        assert_eq!(
            pixel(
                &frame,
                (fdd.x + fdd.w / 2) * scale,
                (fdd.y + fdd.h / 2) * scale,
                scale
            ),
            FDD_LED_ON.to_le_bytes()
        );
    }
}

#[test]
fn status_bar_greys_swap_and_eject_on_a_bridged_drive() {
    // A real drive's disk is loaded and ejected by hand, so the buttons stay
    // drawn -- the drive is still visibly there, and numbered -- but dim,
    // because there is nothing here for them to do.
    let scale = 1;
    let mut bar = single_drive_media();
    bar.drives[0].multi = true;
    bar.drives[0].write_protected = Some(false);
    bar.drives[0].bridged = true;
    let layout = bar_layout(&bar);
    let swap = layout.drive_swap[0].expect("a bridged drive still shows its buttons");
    let eject = layout.drive_eject[0].expect("a bridged drive still shows its buttons");
    assert!(
        layout.drive_load[0].is_some(),
        "the disk icon stays, so the drive reads as present"
    );

    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let mut v = view(FrontPanelStatus::default(), true, false);
    v.media = bar;
    draw_status_bar_into(&mut frame, &v, scale);
    assert_eq!(
        pixel(&frame, swap.x + 5, swap.y + 8, scale),
        BUTTON_GLYPH_DISABLED.to_le_bytes(),
        "swap is dim on a bridged drive even with a playlist"
    );
    assert_eq!(
        pixel(&frame, eject.x + 5, eject.y + 15, scale),
        BUTTON_GLYPH_DISABLED.to_le_bytes(),
        "eject is dim on a bridged drive even with a disk in"
    );
}

#[test]
fn status_bar_draws_swap_and_eject_buttons_with_enable_states() {
    let scale = 1;
    let mut bar = single_drive_media();
    let layout = bar_layout(&bar);
    let swap = layout.drive_swap[0].unwrap();
    let eject = layout.drive_eject[0].unwrap();
    assert!(swap.x >= layout.drive_load[0].unwrap().x + 22);
    assert!(eject.x >= swap.x + swap.w);

    // Single disk, inserted: swap is dim, eject is live.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let mut v = view(FrontPanelStatus::default(), true, false);
    draw_status_bar_into(&mut frame, &v, scale);
    assert_eq!(
        pixel(&frame, swap.x + 5, swap.y + 8, scale),
        BUTTON_GLYPH_DISABLED.to_le_bytes()
    );
    assert_eq!(
        pixel(&frame, eject.x + 5, eject.y + 15, scale),
        BUTTON_GLYPH.to_le_bytes()
    );

    // Playlist queued, no disk in: swap is live, eject is dim.
    bar.drives[0].multi = true;
    bar.drives[0].write_protected = None;
    v.media = bar;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(&mut frame, &v, scale);
    assert_eq!(
        pixel(&frame, swap.x + 5, swap.y + 8, scale),
        BUTTON_GLYPH.to_le_bytes()
    );
    assert_eq!(
        pixel(&frame, eject.x + 5, eject.y + 15, scale),
        BUTTON_GLYPH_DISABLED.to_le_bytes()
    );
}

#[test]
fn status_bar_draws_cd_buttons_only_on_cd_machines() {
    assert!(bar_layout(&media(1, None)).cd_load.is_none());
    assert!(bar_layout(&media(1, None)).cd_eject.is_none());

    let bar = media(1, Some(true));
    let layout = bar_layout(&bar);
    let cd_load = layout.cd_load.unwrap();
    let cd_eject = layout.cd_eject.unwrap();
    assert!(cd_load.x >= layout.drive_eject[0].unwrap().x + 16);
    assert!(cd_eject.x >= cd_load.x + cd_load.w);

    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let v = StatusBarView {
        status: FrontPanelStatus::default(),
        powered_on: true,
        paused: false,
        media: bar,
        joystick_input_mode: JoystickInputMode::Gamepad,
        keyboard_panel_shown: false,
        hover: None,
        control_connected: false,
        elf: None,
    };
    draw_status_bar_into(&mut frame, &v, scale);
    // The disc body below the hub.
    assert_eq!(
        pixel(&frame, cd_load.x + 11, cd_load.y + 17, scale),
        CD_BODY.to_le_bytes()
    );
    assert_eq!(
        pixel(&frame, cd_eject.x + 5, cd_eject.y + 15, scale),
        BUTTON_GLYPH.to_le_bytes()
    );
}

#[test]
fn status_bar_adapts_track_counters_to_connected_drives() {
    let empty = track_counter_layout(&media(0, None));
    assert!(empty.fdd.is_none());
    assert!(empty.cd.is_none());

    let floppy_only = track_counter_layout(&media(1, None));
    assert_eq!(floppy_only.fdd.unwrap().rect, fdd_track_counter_rect());
    assert!(floppy_only.cd.is_none());

    // A physical CDTV/CD32 layout has no meaningless FDD display: the CD
    // track gets the original full-size counter bay instead.
    let cd_only_media = media(0, Some(true));
    let cd_only = track_counter_layout(&cd_only_media);
    assert!(cd_only.fdd.is_none());
    assert_eq!(cd_only.cd.unwrap().rect, fdd_track_counter_rect());

    // Expansion CD-ROM machines may have both kinds of drive. Two shallow
    // three-digit displays stack in the same fixed-width bay and still clear
    // the media controls.
    let both = track_counter_layout(&media(1, Some(true)));
    let fdd = both.fdd.unwrap();
    let cd = both.cd.unwrap();
    assert_eq!(fdd.rect.x, cd.rect.x);
    assert!(fdd.rect.y + fdd.rect.h < cd.rect.y);
    assert!(cd.rect.y + cd.rect.h <= super::status_bar_top() + super::STATUS_BAR_HEIGHT);
    assert!(cd.rect.x + cd.rect.w <= super::MEDIA_CLUSTER_X);

    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let mut v = view(
        FrontPanelStatus {
            cd_led: Some(false),
            cd_track: Some(12),
            ..FrontPanelStatus::default()
        },
        true,
        false,
    );
    v.media = cd_only_media;
    draw_status_bar_into(&mut frame, &v, scale);

    let counter = cd_only.cd.unwrap();
    let hundreds = track_counter_digit_rect(counter, 0);
    let ones = track_counter_digit_rect(counter, 2);
    assert_eq!(
        pixel(
            &frame,
            hundreds.x + hundreds.w / 2,
            hundreds.y + hundreds.h / 2,
            scale,
        ),
        CD_TRACK_SEGMENT_OFF.to_le_bytes()
    );
    assert_eq!(
        pixel(&frame, ones.x + ones.w / 2, ones.y + ones.h / 2, scale,),
        CD_TRACK_SEGMENT_ON.to_le_bytes()
    );

    // With neither kind of drive, the counter bay is untouched status-bar
    // background rather than an orphaned FDD "---" display.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    v.media = media(0, None);
    draw_status_bar_into(&mut frame, &v, scale);
    let bay = fdd_track_counter_rect();
    assert_eq!(
        pixel(&frame, bay.x + 1, bay.y + 1, scale),
        STATUS_BG.to_le_bytes()
    );
}

#[test]
fn fdd_counter_splits_track_into_cylinder_and_side() {
    // Track = cylinder * 2 + side: track 81 is the upper head on
    // cylinder 40.
    let readout = fdd_counter_readout(Some(81), TrackDisplay::Cylinder);
    assert_eq!(&readout.glyphs, b"401");
    assert_eq!(readout.point_after, Some(1));
    let readout = fdd_counter_readout(Some(80), TrackDisplay::Cylinder);
    assert_eq!(&readout.glyphs, b"400");
    // Single-digit cylinders keep their leading zero, as the track
    // readout keeps its leading zeros.
    assert_eq!(
        &fdd_counter_readout(Some(11), TrackDisplay::Cylinder).glyphs,
        b"051"
    );
    // The last cylinder of an 80-cylinder mechanism.
    assert_eq!(
        &fdd_counter_readout(Some(159), TrackDisplay::Cylinder).glyphs,
        b"791"
    );
    // No drive selected yet: dashes, still in CYL.SIDE shape.
    let readout = fdd_counter_readout(None, TrackDisplay::Cylinder);
    assert_eq!(&readout.glyphs, b"---");
    assert_eq!(readout.point_after, Some(1));
    // The default mode is unchanged: the plain track number, no point.
    let readout = fdd_counter_readout(Some(81), TrackDisplay::Track);
    assert_eq!(&readout.glyphs, b"081");
    assert_eq!(readout.point_after, None);
}

#[test]
fn status_bar_cylinder_mode_lights_the_point_after_the_cylinder() {
    let scale = 1;
    let status = FrontPanelStatus {
        power_led_bright: true,
        fdd_led_on: true,
        fdd_drive_leds: [true, false, false, false],
        fdd_track: Some(81),
        hdd_led: None,
        cd_led: None,
        cd_track: None,
        output_volume_percent: 100,
    };
    // The point sits in the gap after the second digit, on the bottom
    // segment's line.
    let tens = fdd_track_digit_rect(1);
    let point = (tens.x + tens.w + 1, tens.y + tens.h - 1);

    crate::video::set_track_display(TrackDisplay::Track);
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(&mut frame, &view(status, true, false), scale);
    assert_ne!(
        pixel(&frame, point.0, point.1, scale),
        TRACK_SEGMENT_ON.to_le_bytes(),
        "track mode drew a decimal point"
    );

    crate::video::set_track_display(TrackDisplay::Cylinder);
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(&mut frame, &view(status, true, false), scale);
    crate::video::set_track_display(TrackDisplay::Track);
    assert_eq!(
        pixel(&frame, point.0, point.1, scale),
        TRACK_SEGMENT_ON.to_le_bytes(),
        "cylinder mode left the decimal point dark"
    );
    // "40.1": the side digit is a 1, so its left-hand strokes stay dark
    // while its right-hand ones light.
    let side = fdd_track_digit_rect(2);
    assert_eq!(
        pixel(&frame, side.x, side.y + side.h / 4, scale),
        TRACK_SEGMENT_OFF.to_le_bytes()
    );
    assert_eq!(
        pixel(&frame, side.x + side.w - 1, side.y + side.h / 4, scale),
        TRACK_SEGMENT_ON.to_le_bytes()
    );
}

#[test]
fn narrow_seven_segment_digits_leave_right_corners_open() {
    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let digit = super::Rect {
        x: 20,
        y: 20,
        w: 10,
        h: 16,
    };
    draw_seven_segment_digit(
        &mut frame,
        digit,
        '0',
        (
            TRACK_SEGMENT_ON,
            TRACK_SEGMENT_OFF,
            super::TRACK_SEGMENT_HIGHLIGHT,
        ),
        scale,
    );

    // The top and bottom horizontal strokes end before the two right-hand
    // vertical columns. Those corner pixels therefore remain untouched.
    assert_eq!(pixel(&frame, digit.x + 9, digit.y + 1, scale), [0; 4]);
    assert_eq!(pixel(&frame, digit.x + 9, digit.y + 14, scale), [0; 4]);
}

#[test]
fn status_bar_draws_cd_led_on_cd_machines() {
    let scale = 1;

    // CDTV/CD32 without IDE: rows are PWR, FDD, CD at the classic
    // three-row spacing.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let mut v = view(
        FrontPanelStatus {
            cd_led: Some(true),
            ..FrontPanelStatus::default()
        },
        true,
        false,
    );
    v.media = media(1, Some(true));
    draw_status_bar_into(&mut frame, &v, scale);
    let cd = led_row_rect(2, 3);
    assert_eq!(
        pixel(&frame, cd.x + cd.w / 2, cd.y + cd.h / 2, scale),
        CD_LED_ON.to_le_bytes()
    );

    // With IDE as well, all four rows pack tighter and the CD LED is
    // the last row, still inside the bar.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let mut v = view(
        FrontPanelStatus {
            hdd_led: Some(false),
            cd_led: Some(false),
            ..FrontPanelStatus::default()
        },
        true,
        false,
    );
    v.media = media(1, Some(true));
    draw_status_bar_into(&mut frame, &v, scale);
    let cd = led_row_rect(3, 4);
    assert!(cd.y + cd.h <= super::status_bar_top() + super::STATUS_BAR_HEIGHT);
    assert_eq!(
        pixel(&frame, cd.x + cd.w / 2, cd.y + cd.h / 2, scale),
        CD_LED_OFF.to_le_bytes()
    );

    // No CD drive: the CD row is absent and that area stays bar
    // background.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(
        &mut frame,
        &view(FrontPanelStatus::default(), true, false),
        scale,
    );
    let cd = led_row_rect(2, 3);
    assert_eq!(
        pixel(&frame, cd.x + cd.w / 2, cd.y + cd.h / 2, scale),
        STATUS_BG.to_le_bytes()
    );
}

#[test]
fn bar_layout_stacks_three_or_more_drives_two_up() {
    // One or two drives sit in a single full-height row.
    let flat = bar_layout(&media(2, Some(true)));
    let df0 = flat.drive_load[0].unwrap();
    let df1 = flat.drive_load[1].unwrap();
    assert_eq!(df0.y, df1.y);
    assert_eq!(df0.h, super::STATUS_CONTROL_H);

    // Three or four drives stack in a two-column grid: DF2 sits
    // below DF0 in shorter buttons.
    let stacked = bar_layout(&media(4, Some(true)));
    let df0 = stacked.drive_load[0].unwrap();
    let df1 = stacked.drive_load[1].unwrap();
    let df2 = stacked.drive_load[2].unwrap();
    let df3 = stacked.drive_load[3].unwrap();
    assert_eq!(df0.y, df1.y);
    assert_eq!(df2.y, df3.y);
    assert_eq!(df0.x, df2.x);
    assert_eq!(df1.x, df3.x);
    assert!(df2.y >= df0.y + df0.h);
    assert!(df0.h < super::STATUS_CONTROL_H);
    // The grid clears the track counter on the left and the volume
    // control on the right, CD cluster included.
    assert!(df0.x >= fdd_track_counter_rect().x + fdd_track_counter_rect().w);
    let cd_eject = stacked.cd_eject.unwrap();
    assert!(cd_eject.x + cd_eject.w <= VOLUME_GLYPH_X);
    // Stacked buttons stay inside the same status-bar origin used to build
    // this layout; another parallel test may change the global pixel aspect.
    let layout_bar_top = df0.y - super::MEDIA_STACKED_ROW0_Y;
    assert!(df2.y + df2.h <= layout_bar_top + super::STATUS_BAR_HEIGHT);
}

#[test]
fn control_at_maps_media_and_screenshot_buttons() {
    let layout = bar_layout(&media(2, Some(false)));
    let centre = |r: super::Rect| ((r.x + r.w / 2) as i32, (r.y + r.h / 2) as i32);

    assert_eq!(
        control_at(centre(layout.drive_load[0].unwrap()), &layout),
        Some(BarControl::DriveLoad(0))
    );
    assert_eq!(
        control_at(centre(layout.drive_swap[1].unwrap()), &layout),
        Some(BarControl::DriveSwap(1))
    );
    assert_eq!(
        control_at(centre(layout.drive_eject[1].unwrap()), &layout),
        Some(BarControl::DriveEject(1))
    );
    assert_eq!(
        control_at(centre(layout.cd_load.unwrap()), &layout),
        Some(BarControl::CdLoad)
    );
    assert_eq!(
        control_at(centre(layout.cd_eject.unwrap()), &layout),
        Some(BarControl::CdEject)
    );
    assert_eq!(
        control_at(centre(shot_button_rect()), &layout),
        Some(BarControl::Screenshot)
    );
    assert_eq!(
        control_at(centre(pause_button_rect()), &layout),
        Some(BarControl::Pause)
    );
    // No drive 2 connected: the space right of its would-be cluster
    // is empty bar.
    assert_eq!(control_at((2, 2), &layout), None);
}

#[test]
fn status_bar_draws_volume_control_and_maps_pointer_position() {
    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                power_led_bright: true,
                fdd_led_on: true,
                fdd_drive_leds: [true, false, false, false],
                fdd_track: Some(5),
                hdd_led: None,
                cd_led: None,
                cd_track: None,
                output_volume_percent: 50,
            },
            true,
            false,
        ),
        scale,
    );

    let track = volume_slider_track_rect();
    assert_eq!(volume_percent_from_pos((track.x as i32, track.y as i32)), 0);
    assert_eq!(
        volume_percent_from_pos(((track.x + track.w - 1) as i32, track.y as i32)),
        100
    );
    assert_eq!(
        pixel(&frame, track.x + track.w / 4, track.y + track.h / 2, scale),
        VOLUME_FILL.to_le_bytes()
    );

    // The speaker cone, not just its sound arcs, is the mute button.
    let cone = ((VOLUME_GLYPH_X + 6) as i32, (track.y + track.h / 2) as i32);
    let layout = bar_layout(&MediaBar {
        drives: Default::default(),
        cd: None,
    });
    assert_eq!(control_at(cone, &layout), Some(BarControl::Volume));
    assert!(volume_mute_hit_rect().contains(cone));
    // The mute area ends before the knob at 0% begins.
    let mute = volume_mute_hit_rect();
    assert!(mute.x + mute.w <= volume_slider_knob_rect(0).x);
}

#[test]
fn speaker_click_mutes_and_restores_the_volume() {
    let mut app = test_app();
    let track = volume_slider_track_rect();
    let at = |percent: usize| {
        (
            (track.x + (track.w - 1) * percent / 100) as i32,
            track.y as i32,
        )
    };
    let volume = |app: &super::App| app.emu.bus().output_volume_percent();

    app.set_output_volume_from_pos(at(60));
    let high = volume(&app);
    assert!(high > 0);
    app.toggle_output_mute();
    assert_eq!(volume(&app), 0);
    app.toggle_output_mute();
    assert_eq!(volume(&app), high);

    // A slider click while muted unmutes to where it landed, and the next
    // mute saves that value instead.
    app.toggle_output_mute();
    app.set_output_volume_from_pos(at(30));
    let low = volume(&app);
    assert!(low > 0 && low != high);
    app.toggle_output_mute();
    assert_eq!(volume(&app), 0);
    app.toggle_output_mute();
    assert_eq!(volume(&app), low);
}

#[test]
fn speaker_click_follows_volume_changed_outside_the_app() {
    let mut app = test_app();
    let volume = |app: &super::App| app.emu.bus().output_volume_percent();

    // A state load while muted brings the volume back: the next click
    // mutes rather than restoring the stale saved value.
    app.emu.bus_mut().set_output_volume_percent(40);
    app.toggle_output_mute();
    assert_eq!(volume(&app), 0);
    app.emu.bus_mut().set_output_volume_percent(80);
    app.toggle_output_mute();
    assert_eq!(volume(&app), 0);
    app.toggle_output_mute();
    assert_eq!(volume(&app), 80);

    // Slider dragged to 0%: the click has nothing to restore and comes
    // back at full volume.
    let track = volume_slider_track_rect();
    app.set_output_volume_from_pos((track.x as i32, track.y as i32));
    assert_eq!(volume(&app), 0);
    app.toggle_output_mute();
    assert_eq!(volume(&app), 100);
}

#[test]
fn status_bar_latches_fdd_track_when_no_drive_is_selected() {
    let mut last_fdd_track = None;
    let status = status_with_latched_fdd_track(
        FrontPanelStatus {
            power_led_bright: true,
            fdd_led_on: true,
            fdd_drive_leds: [true, false, false, false],
            fdd_track: Some(42),
            hdd_led: None,
            cd_led: None,
            cd_track: None,
            output_volume_percent: 100,
        },
        &mut last_fdd_track,
    );
    assert_eq!(status.fdd_track, Some(42));
    assert_eq!(last_fdd_track, Some(42));

    let status = status_with_latched_fdd_track(
        FrontPanelStatus {
            power_led_bright: true,
            fdd_led_on: false,
            fdd_drive_leds: [false; 4],
            fdd_track: None,
            hdd_led: None,
            cd_led: None,
            cd_track: None,
            output_volume_percent: 100,
        },
        &mut last_fdd_track,
    );
    assert_eq!(status.fdd_track, Some(42));
}

#[test]
fn status_bar_draws_at_hidpi_texture_scale() {
    let scale = 2;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];

    draw_status_bar_into(
        &mut frame,
        &view(
            FrontPanelStatus {
                power_led_bright: true,
                fdd_led_on: true,
                fdd_drive_leds: [true, false, false, false],
                fdd_track: Some(159),
                hdd_led: None,
                cd_led: None,
                cd_track: None,
                output_volume_percent: 100,
            },
            true,
            true,
        ),
        scale,
    );

    let power = led_row_rect(0, 2);
    assert_eq!(
        pixel(
            &frame,
            (power.x + power.w / 2) * scale,
            (power.y + power.h / 2) * scale,
            scale
        ),
        POWER_LED_BRIGHT.to_le_bytes()
    );
    let ones = fdd_track_digit_rect(2);
    assert_eq!(
        pixel(
            &frame,
            (ones.x + ones.w / 2) * scale,
            (ones.y + ones.h / 2) * scale,
            scale
        ),
        TRACK_SEGMENT_ON.to_le_bytes()
    );
}

/// `[display] hidpi_texture = false` pins the backing texture to canvas
/// resolution and leaves everything else of the plan alone: the integer
/// multiple still draws its blocks from the 1x texture.
#[test]
fn hidpi_texture_off_caps_the_texture_scale_only() {
    let smooth = plan_present_scaling_for(false, 2.0, (1432, 1074), (716, 537));
    assert_eq!(smooth.texture_scale, 2);
    let capped = cap_texture_scale(smooth, false);
    assert_eq!(capped.texture_scale, 1);
    assert_eq!(capped.multiple, None);
    assert_eq!(cap_texture_scale(smooth, true), smooth);

    let integer = plan_present_scaling_for(true, 2.0, (2560, 1600), (716, 537));
    assert_eq!(integer.multiple, Some(2));
    let capped = cap_texture_scale(integer, false);
    assert_eq!(capped.texture_scale, 1);
    assert_eq!(capped.multiple, Some(2));
}

#[test]
fn present_frame_copy_scales_texture_rows_at_hidpi() {
    use crate::video::deinterlace::{OUT_HEIGHT, OUT_PIXELS};
    let scale = 2;
    let mut src = vec![0u32; OUT_PIXELS];
    src[0] = 0x1122_3344;
    src[1] = 0x5566_7788;
    src[(OUT_HEIGHT - 1) * FB_WIDTH] = 0xAABB_CCDD;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];

    copy_present_frame(
        &src,
        OUT_HEIGHT,
        FB_WIDTH,
        &mut frame,
        scale,
        present_height(),
    );

    // The top output row samples the top source row exactly (the
    // centre-aligned position clamps at the edge), and horizontal
    // duplication carries each source pixel across the HiDPI pair.
    assert_eq!(pixel(&frame, 0, 0, scale), src[0].to_le_bytes());
    assert_eq!(pixel(&frame, 1, 0, scale), src[0].to_le_bytes());
    assert_eq!(pixel(&frame, 2, 0, scale), src[1].to_le_bytes());
    // The bottom output row resolves to the last woven source line.
    assert_eq!(
        pixel(&frame, 0, present_height() * scale - 1, scale),
        src[(OUT_HEIGHT - 1) * FB_WIDTH].to_le_bytes()
    );
}

#[test]
fn exact_presentation_repeat_ignores_unused_capacity_but_not_pixels_or_geometry() {
    let current = vec![1, 2, 3, 4, 0xAAAA, 0xBBBB];
    let mut next = vec![1, 2, 3, 4, 0xCCCC, 0xDDDD];
    assert!(presentation_pixels_equal(&current, 2, 2, &next, 2, 2));

    next[3] ^= 1;
    assert!(!presentation_pixels_equal(&current, 2, 2, &next, 2, 2));
    assert!(!presentation_pixels_equal(&current, 2, 2, &current, 1, 4));
    assert!(!presentation_pixels_equal(&current, 2, 2, &current, 2, 3));
    assert!(!presentation_pixels_equal(
        &current[..3],
        2,
        2,
        &next[..3],
        2,
        2
    ));
}

#[test]
fn present_frame_copy_passes_35ns_canvas_through_on_matching_hidpi_texture() {
    // A double-width (35 ns) canvas whose row equals the HiDPI texture row
    // copies 1:1: adjacent SHRES pixels stay distinct on the glass.
    let scale = 2;
    let src_width = FB_WIDTH * 2;
    let rows = 400usize;
    let mut src = vec![0u32; src_width * rows];
    src[0] = 0x1122_3344;
    src[1] = 0x5566_7788;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];

    copy_present_frame(&src, rows, src_width, &mut frame, scale, present_height());

    assert_eq!(pixel(&frame, 0, 0, 1), src[0].to_le_bytes());
    assert_eq!(pixel(&frame, 1, 0, 1), src[1].to_le_bytes());
}

#[test]
fn present_frame_copy_downmaps_35ns_canvas_on_single_scale_texture() {
    // The same canvas on a non-HiDPI texture maps nearest: each texture
    // pixel samples one of its pair.
    let scale = 1;
    let src_width = FB_WIDTH * 2;
    let rows = 400usize;
    let mut src = vec![0u32; src_width * rows];
    src[0] = 0x1122_3344;
    src[2] = 0x5566_7788;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];

    copy_present_frame(&src, rows, src_width, &mut frame, scale, present_height());

    assert_eq!(pixel(&frame, 0, 0, 1), src[0].to_le_bytes());
    assert_eq!(pixel(&frame, 1, 0, 1), src[2].to_le_bytes());
}

#[test]
fn tint_off_builds_no_lut() {
    assert!(tint_lut(Tint::None).is_none());
}

#[test]
fn bw_tint_lut_is_the_identity_on_grey() {
    let lut = tint_lut(Tint::Bw).unwrap();
    for level in 0..=255u32 {
        assert_eq!(lut[level as usize], rgba(level, level, level));
    }
}

/// Every tint is a phosphor-style ramp: black stays black, the top end is
/// bright, alpha stays opaque, and no channel dips along the way (beyond
/// the one-step wobble the CSS chain's inter-stage clamping can produce).
#[test]
fn tint_luts_ramp_from_black_to_bright() {
    for tint in [Tint::Bw, Tint::Green, Tint::Amber, Tint::Sepia] {
        let lut = tint_lut(tint).unwrap();
        assert_eq!(lut[0], rgba(0, 0, 0), "{tint:?} must map black to black");
        let mut prev = [0u8; 4];
        for (level, px) in lut.iter().enumerate() {
            let cur = px.to_le_bytes();
            assert_eq!(cur[3], 0xFF, "{tint:?} level {level} must stay opaque");
            for c in 0..3 {
                assert!(
                    cur[c].saturating_add(2) >= prev[c],
                    "{tint:?} channel {c} dips at level {level}: {} -> {}",
                    prev[c],
                    cur[c]
                );
            }
            prev = cur;
        }
        let top = lut[255].to_le_bytes();
        assert!(
            top[..3].iter().any(|&v| v >= 200),
            "{tint:?} top of the ramp is dim: {top:?}"
        );
    }
}

/// Each tint's mid-grey lands on its nominal hue: green phosphor is
/// green-dominant, amber and sepia run warm (r > g > b).
#[test]
fn tint_luts_favour_their_phosphor_colour() {
    let mid = |tint| tint_lut(tint).unwrap()[128].to_le_bytes();

    let [r, g, b, _] = mid(Tint::Green);
    assert!(
        g > r.saturating_add(50) && g > b.saturating_add(50),
        "green mid: {r} {g} {b}"
    );

    let [r, g, b, _] = mid(Tint::Amber);
    assert!(
        r > g.saturating_add(50) && g > b.saturating_add(50),
        "amber mid: {r} {g} {b}"
    );

    let [r, g, b, _] = mid(Tint::Sepia);
    assert!(r > g && g > b, "sepia mid: {r} {g} {b}");
}

/// The per-pixel step collapses a colour to its luma and takes the ramp
/// entry: a pure-green pixel and the grey of its luma tint identically,
/// and the alpha byte passes through.
#[test]
fn tint_rows_collapse_colour_to_luma() {
    let lut = tint_lut(Tint::Green).unwrap();
    let luma_of_green = 182u8; // (183 * 255) >> 8: the green weight on a full channel
    let mut px = [
        rgba(0, 255, 0).to_le_bytes(),
        rgba(
            u32::from(luma_of_green),
            u32::from(luma_of_green),
            u32::from(luma_of_green),
        )
        .to_le_bytes(),
    ]
    .concat();
    tint_rows_in_place(&mut px, &lut);
    let expected = lut[usize::from(luma_of_green)].to_le_bytes();
    assert_eq!(&px[0..4], &expected);
    assert_eq!(&px[4..8], &expected);
}

/// The in-place pass covers exactly the display region of the composited
/// frame: the status-bar rows below it keep their pixels.
#[test]
fn tint_display_rows_leave_the_status_bar_alone() {
    let scale = 1;
    let lut = tint_lut(Tint::Bw).unwrap();
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let saturated = rgba(255, 0, 0).to_le_bytes();
    for px in frame.chunks_exact_mut(4) {
        px.copy_from_slice(&saturated);
    }
    tint_display_rows(&mut frame, scale, &lut);
    let display_bytes = present_height() * scale * texture_width(scale) * 4;
    let grey_red = lut[usize::from(53u8)].to_le_bytes(); // (54 * 255) >> 8
    for px in frame[..display_bytes].chunks_exact(4) {
        assert_eq!(px, grey_red, "display pixel left untinted");
    }
    for px in frame[display_bytes..].chunks_exact(4) {
        assert_eq!(px, saturated, "status-bar pixel was tinted");
    }
}

/// The live copies resolve the glass column map once per frame and copy
/// texture rows that repeat a source row -- bookkeeping that must not
/// change a pixel. Against a per-pixel reference walking
/// `tv_glass_sample`, `tv_aperture_source_row` and `scaled_source_row`
/// directly, every texture pixel is identical: on both canvases, at
/// every texture scale, with the picture nudged off centre so unscanned
/// glass and clamped edge samples are exercised too.
#[test]
fn window_copies_match_a_per_pixel_reference() {
    use crate::video::deinterlace::{OUT_HEIGHT, OUT_PIXELS};
    // A pseudo-random picture: every column and row distinct, so a wrong
    // source column, row or blend weight shows.
    let mut seed = 0x1234_5678u32;
    let mut src = vec![0u32; OUT_PIXELS];
    for px in src.iter_mut() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *px = seed | 0xFF00_0000;
    }
    let black = rgba(0, 0, 0);
    let at = |frame: &[u8], stride: usize, x: usize, y: usize| -> u32 {
        u32::from_le_bytes(frame[(y * stride + x) * 4..][..4].try_into().unwrap())
    };
    for scale in 1..=3 {
        let stride = texture_width(scale);
        for &(present_rows, offset) in &[
            (crate::video::PRESENT_HEIGHT_TV, (0i32, 0i32)),
            (crate::video::PRESENT_HEIGHT_TV, (5, -3)),
            (crate::video::PRESENT_HEIGHT_SQUARE, (0, 0)),
            (crate::video::PRESENT_HEIGHT_SQUARE, (-7, 4)),
        ] {
            let out_rows = present_rows * scale;
            let mut frame = vec![0u8; stride * out_rows * 4];
            copy_tv_aperture_to_window(
                &src,
                OUT_HEIGHT,
                &mut frame,
                scale,
                TV_PAL_PRESENT_HEIGHT,
                present_rows,
                TV_PRESENT_SOURCE_Y,
                offset,
            );
            let square = present_rows == crate::video::PRESENT_HEIGHT_SQUARE;
            for y in 0..out_rows {
                let src_y = tv_aperture_source_row(y, present_rows, scale, TV_PAL_PRESENT_HEIGHT)
                    .map(|crop| (TV_PRESENT_SOURCE_Y + crop).min(OUT_HEIGHT - 1) as i32 + offset.1)
                    .filter(|sy| (0..OUT_HEIGHT as i32).contains(sy));
                for x in 0..stride {
                    let out_x = x / scale;
                    let expected = match src_y {
                        None => black,
                        Some(sy) => {
                            let row = &src[sy as usize * FB_WIDTH..(sy as usize + 1) * FB_WIDTH];
                            if !square {
                                crate::video::present_common::tv_glass_sample(row, out_x, offset.0)
                            } else if (TV_LIVE_PAD_X..TV_LIVE_PAD_X + TV_CAPTURED_WIDTH)
                                .contains(&out_x)
                            {
                                let sx = TV_CAPTURED_SOURCE_X as i32
                                    + offset.0
                                    + (out_x - TV_LIVE_PAD_X) as i32;
                                if (0..FB_WIDTH as i32).contains(&sx) {
                                    row[sx as usize]
                                } else {
                                    black
                                }
                            } else {
                                black
                            }
                        }
                    };
                    assert_eq!(
                        at(&frame, stride, x, y),
                        expected,
                        "tv copy scale {scale} rows {present_rows} offset {offset:?} at ({x}, {y})"
                    );
                }
            }
        }

        // The full-overscan copy: centre-aligned row selection, columns
        // duplicated across the texture scale.
        let out_rows = present_height() * scale;
        let mut frame = vec![0u8; stride * texture_height(scale) * 4];
        copy_present_frame(
            &src,
            OUT_HEIGHT,
            FB_WIDTH,
            &mut frame,
            scale,
            present_height(),
        );
        for y in 0..out_rows {
            let src_y = crate::screenshot::scaled_source_row(y, OUT_HEIGHT, out_rows);
            for x in 0..stride {
                assert_eq!(
                    at(&frame, stride, x, y),
                    src[src_y * FB_WIDTH + x / scale],
                    "full copy scale {scale} at ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn worker_composes_display_rows_before_tint_and_badge_and_preserves_chrome() {
    use super::{compose_worker_texture, draw_record_badge, DisplayCopy, PictureFrame};
    let scale = 2;
    let display_rows = crate::video::PRESENT_HEIGHT_SQUARE;
    let stride = texture_width(scale) * 4;
    let rows = 570;
    let fb: Vec<_> = (0..FB_WIDTH * rows)
        .map(|i| 0xff00_0000 | i as u32)
        .collect();
    let frame = vec![0x75; (display_rows * scale + 8) * stride];
    let centre = crate::config::TvCentre { h: 2, v: -2 };
    let lut = tint_lut(Tint::Green).unwrap();
    let anchor = (6, 3, FB_WIDTH - 12, display_rows - 6);
    let mut expected = frame.clone();
    copy_window_present_frame(
        &fb,
        rows,
        FB_WIDTH,
        &mut expected,
        scale,
        Overscan::Tv,
        centre,
        Some(TV_NTSC_PRESENT_HEIGHT),
        true,
        display_rows,
    );
    tint_rows_in_place(&mut expected[..stride * display_rows * scale], &lut);
    draw_record_badge(&mut expected, scale, 5, anchor);
    let picture = PictureFrame {
        fb,
        rows: rows as u32,
        width: FB_WIDTH as u32,
        copy: Some(DisplayCopy {
            scale,
            display_rows,
            overscan: Overscan::Tv,
            centre,
            aperture: Some(TV_NTSC_PRESENT_HEIGHT),
            tube: true,
            tint: Some(lut),
            badge: Some((5, anchor)),
        }),
    };
    let mut actual = vec![0; frame.len()];
    compose_worker_texture(&mut actual, &frame, Some(&picture));
    assert!(actual == expected);
}

#[test]
fn tv_window_copy_fills_the_glass_from_the_captured_aperture() {
    use crate::video::deinterlace::{OUT_HEIGHT, OUT_PIXELS};
    let scale = 1;
    let mut src = vec![0u32; OUT_PIXELS];
    let row_y = TV_PRESENT_SOURCE_Y;
    let standard_left = crate::video::bitplane::STANDARD_VISIBLE_X0;
    let standard_right = standard_left + 320 * 2;
    let margin = rgba(40, 40, 40);
    let window = rgba(200, 120, 40);

    // Border colour across the captured aperture and its neighbouring
    // rendered overscan (the resample's first sample reaches one column
    // left of the aperture, which holds rendered border in production),
    // with the standard window painted a second colour on top.
    for x in TV_CAPTURED_SOURCE_X - 1..FB_WIDTH {
        src[row_y * FB_WIDTH + x] = margin;
    }
    for x in standard_left..standard_right {
        src[row_y * FB_WIDTH + x] = window;
    }

    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    copy_tv_aperture_to_window(
        &src,
        OUT_HEIGHT,
        &mut frame,
        scale,
        TV_PAL_PRESENT_HEIGHT,
        crate::video::PRESENT_HEIGHT_TV,
        TV_PRESENT_SOURCE_Y,
        (0, 0),
    );

    // On the 4:3 glass the aperture fills the full texture width: the
    // border colour reaches both glass edges and no column is padded
    // black -- the raster meets the glass edge like a real overscanned
    // picture.
    assert_eq!(pixel(&frame, 0, 0, scale), margin.to_le_bytes());
    assert_eq!(pixel(&frame, FB_WIDTH - 1, 0, scale), margin.to_le_bytes());
    let black = rgba(0, 0, 0).to_le_bytes();
    for x in 0..FB_WIDTH {
        assert_ne!(
            pixel(&frame, x, 0, scale),
            black,
            "glass column {x} padded black"
        );
    }

    // The standard window stays exactly centred: its first and last
    // purely-window-coloured glass columns mirror around the centre
    // (boundary columns blend with the border and are neither colour).
    let is_window = |x: usize| pixel(&frame, x, 0, scale) == window.to_le_bytes();
    let first = (0..FB_WIDTH).find(|&x| is_window(x)).expect("window");
    let last = (0..FB_WIDTH).rev().find(|&x| is_window(x)).expect("window");
    let mirror = FB_WIDTH - 1 - last;
    assert!(
        first.abs_diff(mirror) <= 1,
        "standard window off-centre on the glass: first {first}, last {last}"
    );
}

#[test]
fn tv_window_copy_black_pads_never_replicate_edge_columns() {
    use crate::video::deinterlace::{OUT_HEIGHT, OUT_PIXELS};
    // Square-pixel presentation keeps unit columns, so there the pads
    // beside the captured aperture are off-capture bezel. A display
    // fetching or parking sprites in the deepest overscan fills the
    // crop's edge columns; the pads must stay black instead of
    // replicating those columns into horizontal streaks (Gen-X logo
    // slide-in).
    let black = rgba(0, 0, 0).to_le_bytes();
    for scale in 1..=3 {
        let mut src = vec![0u32; OUT_PIXELS];
        let row_y = TV_PRESENT_SOURCE_Y;
        let left_edge = 0x99AA_BBCCu32;
        let right_edge = 0xDDEE_FF00u32;
        src[row_y * FB_WIDTH + TV_CAPTURED_SOURCE_X] = left_edge;
        src[row_y * FB_WIDTH + FB_WIDTH - 1] = right_edge;

        let rows = crate::video::PRESENT_HEIGHT_SQUARE;
        let mut frame = vec![0u8; texture_width(scale) * rows * scale * 4];
        copy_tv_aperture_to_window(
            &src,
            OUT_HEIGHT,
            &mut frame,
            scale,
            TV_PAL_PRESENT_HEIGHT,
            rows,
            TV_PRESENT_SOURCE_Y,
            (0, 0),
        );

        // The square canvas centres the aperture rows between vertical
        // bands: the marker row is the first content row.
        let y = (rows - TV_PAL_PRESENT_HEIGHT) / 2 * scale;
        let dst_crop_left = TV_LIVE_PAD_X;
        let dst_crop_right = TV_LIVE_PAD_X + (FB_WIDTH - 1 - TV_CAPTURED_SOURCE_X);
        assert_eq!(
            pixel(&frame, dst_crop_left * scale, y, scale),
            left_edge.to_le_bytes(),
            "scale {scale}: crop's first column should stay visible"
        );
        assert_eq!(
            pixel(&frame, dst_crop_right * scale, y, scale),
            right_edge.to_le_bytes(),
            "scale {scale}: framebuffer edge column should stay visible"
        );
        for x in 0..dst_crop_left * scale {
            assert_eq!(
                pixel(&frame, x, y, scale),
                black,
                "scale {scale}: left pad must be black at {x}"
            );
        }
        for x in (dst_crop_right + 1) * scale..FB_WIDTH * scale {
            assert_eq!(
                pixel(&frame, x, y, scale),
                black,
                "scale {scale}: right pad must be black at {x}"
            );
        }
    }
}

#[test]
fn tv_window_copy_centring_slides_the_crop_and_blacks_unscanned_glass() {
    use crate::video::deinterlace::{OUT_HEIGHT, OUT_PIXELS};
    let scale = 1;
    let black = rgba(0, 0, 0).to_le_bytes();

    // H-centring on the square canvas. A right-nudged picture (source
    // window moved left) shows the column left of the default aperture
    // and drops the framebuffer's edge columns off the window's right
    // end; a left-nudged picture slides the window past the framebuffer,
    // where the glass is unscanned -- black, never the edge column
    // repeated.
    let mut src = vec![0u32; OUT_PIXELS];
    let row_y = TV_PRESENT_SOURCE_Y;
    let revealed = 0x99AA_BBCCu32;
    let fb_edge = 0xDDEE_FF00u32;
    src[row_y * FB_WIDTH + TV_CAPTURED_SOURCE_X - 2] = revealed;
    src[row_y * FB_WIDTH + FB_WIDTH - 1] = fb_edge;
    let rows = crate::video::PRESENT_HEIGHT_SQUARE;
    let mut frame = vec![0u8; texture_width(scale) * rows * scale * 4];
    copy_tv_aperture_to_window(
        &src,
        OUT_HEIGHT,
        &mut frame,
        scale,
        TV_PAL_PRESENT_HEIGHT,
        rows,
        TV_PRESENT_SOURCE_Y,
        tv_centre_source_offset(crate::config::TvCentre { h: 1, v: 0 }),
    );
    let y = (rows - TV_PAL_PRESENT_HEIGHT) / 2 * scale;
    assert_eq!(
        pixel(&frame, TV_LIVE_PAD_X, y, scale),
        revealed.to_le_bytes(),
        "right nudge should reveal the column left of the aperture"
    );

    let mut frame = vec![0u8; texture_width(scale) * rows * scale * 4];
    copy_tv_aperture_to_window(
        &src,
        OUT_HEIGHT,
        &mut frame,
        scale,
        TV_PAL_PRESENT_HEIGHT,
        rows,
        TV_PRESENT_SOURCE_Y,
        tv_centre_source_offset(crate::config::TvCentre { h: -1, v: 0 }),
    );
    // Window columns now sample fb 50..718: the framebuffer's edge lands
    // two columns before the window's end, and the two columns past it
    // are unscanned glass.
    let window_end = TV_LIVE_PAD_X + TV_CAPTURED_WIDTH;
    assert_eq!(
        pixel(&frame, window_end - 3, y, scale),
        fb_edge.to_le_bytes(),
        "the framebuffer edge column should follow the nudge"
    );
    for x in window_end - 2..window_end {
        assert_eq!(
            pixel(&frame, x, y, scale),
            black,
            "glass past the framebuffer edge must be black at {x}"
        );
    }

    // V-centring: a picture nudged up (source window moved down) pulls
    // the bottom captured rows onto the glass and leaves the rows past
    // the capture black.
    let mut src = vec![0u32; OUT_PIXELS];
    let bottom = rgba(30, 30, 200);
    src[(OUT_HEIGHT - 1) * FB_WIDTH..].fill(bottom);
    let present_rows = crate::video::PRESENT_HEIGHT_TV;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    copy_tv_aperture_to_window(
        &src,
        OUT_HEIGHT,
        &mut frame,
        scale,
        TV_PAL_PRESENT_HEIGHT,
        present_rows,
        TV_PRESENT_SOURCE_Y,
        tv_centre_source_offset(crate::config::TvCentre { h: 0, v: -8 }),
    );
    // The default aperture ends at woven row 558; nudged 16 rows down it
    // spans 34..574, so the field's last row (569) is on the glass and
    // the four rows past the capture are black. Find the last woven
    // row's colour and check nothing but black follows it.
    let last_content = (0..present_rows)
        .rev()
        .find(|&out_y| pixel(&frame, FB_WIDTH / 2, out_y, scale) == bottom.to_le_bytes())
        .expect("the field's last row should reach the glass on an up-nudge");
    for out_y in last_content + 1..present_rows {
        assert_eq!(
            pixel(&frame, FB_WIDTH / 2, out_y, scale),
            black,
            "glass past the captured field must be black at row {out_y}"
        );
    }
}

#[test]
fn tv_window_copy_preserves_true_overscan_fetches() {
    use crate::video::deinterlace::{OUT_HEIGHT, OUT_PIXELS};
    let scale = 1;
    let mut src = vec![0u32; OUT_PIXELS];
    let left_overscan = 0x1122_3344u32;
    let standard_crop_edge = 0x5566_7788u32;

    src[0] = left_overscan;
    src[TV_CAPTURED_SOURCE_X] = standard_crop_edge;

    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    copy_window_present_frame(
        &src,
        OUT_HEIGHT,
        FB_WIDTH,
        &mut frame,
        scale,
        Overscan::Tv,
        crate::config::TvCentre::default(),
        None,
        false,
        present_height(),
    );

    assert_eq!(pixel(&frame, 0, 0, scale), left_overscan.to_le_bytes());
    assert_ne!(pixel(&frame, 0, 0, scale), standard_crop_edge.to_le_bytes());
}

#[test]
fn tube_window_copy_shows_the_whole_field_when_a_bezel_is_drawn() {
    use crate::video::deinterlace::{OUT_HEIGHT, OUT_PIXELS};
    let scale = 1;
    // Markers on the first and last woven rows, both outside the TV
    // aperture (rows 18..558): the tube aperture starts at row 0 and
    // spans the whole field, so both must reach the glass; the plain TV
    // copy must show neither.
    let mut src = vec![rgba(40, 40, 40); OUT_PIXELS];
    let top = rgba(200, 30, 30);
    let bottom = rgba(30, 30, 200);
    src[..FB_WIDTH].fill(top);
    src[(OUT_HEIGHT - 1) * FB_WIDTH..].fill(bottom);

    let (tube, rows) = tube_glass_copy(&src, TV_PAL_PRESENT_HEIGHT, scale);
    assert_eq!(pixel(&tube, FB_WIDTH / 2, 0, scale), top.to_le_bytes());
    assert_eq!(
        pixel(&tube, FB_WIDTH / 2, rows - 1, scale),
        bottom.to_le_bytes()
    );

    let mut tv = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    copy_window_present_frame(
        &src,
        OUT_HEIGHT,
        FB_WIDTH,
        &mut tv,
        scale,
        Overscan::Tv,
        crate::config::TvCentre::default(),
        Some(TV_PAL_PRESENT_HEIGHT),
        false,
        present_height(),
    );
    assert_ne!(pixel(&tv, FB_WIDTH / 2, 0, scale), top.to_le_bytes());
    assert_ne!(
        pixel(&tv, FB_WIDTH / 2, rows - 1, scale),
        bottom.to_le_bytes()
    );
}

#[test]
fn tube_window_copy_stops_at_the_rendered_ntsc_field() {
    use crate::video::deinterlace::OUT_PIXELS;
    let scale = 1;
    // A 60 Hz field renders TUBE_NTSC_PRESENT_HEIGHT woven rows; the
    // buffer rows below them are stale history and must never reach the
    // glass, while the field's own first and last rows must.
    let mut src = vec![rgba(40, 40, 40); OUT_PIXELS];
    let top = rgba(200, 30, 30);
    let bottom = rgba(30, 30, 200);
    let stale = rgba(200, 0, 200);
    src[..FB_WIDTH].fill(top);
    src[(TUBE_NTSC_PRESENT_HEIGHT - 1) * FB_WIDTH..TUBE_NTSC_PRESENT_HEIGHT * FB_WIDTH]
        .fill(bottom);
    src[TUBE_NTSC_PRESENT_HEIGHT * FB_WIDTH..].fill(stale);

    let (tube, rows) = tube_glass_copy(&src, TV_NTSC_PRESENT_HEIGHT, scale);
    assert_eq!(pixel(&tube, FB_WIDTH / 2, 0, scale), top.to_le_bytes());
    assert_eq!(
        pixel(&tube, FB_WIDTH / 2, rows - 1, scale),
        bottom.to_le_bytes()
    );
    for y in 0..rows {
        assert_ne!(
            pixel(&tube, FB_WIDTH / 2, y, scale),
            stale.to_le_bytes(),
            "stale post-field row reached the glass at output row {y}"
        );
    }
}

#[test]
fn square_pixel_canvas_maps_woven_rows_one_to_one() {
    use crate::video::deinterlace::OUT_HEIGHT;
    use crate::video::PRESENT_HEIGHT_SQUARE;
    // The square-pixel canvas is exactly the woven field: every
    // scanline is one output row, so a standard 320x256 PAL display
    // occupies precisely 640x512 output pixels.
    assert_eq!(PRESENT_HEIGHT_SQUARE, OUT_HEIGHT);
    for y in 0..OUT_HEIGHT {
        assert_eq!(
            crate::screenshot::scaled_source_row(y, OUT_HEIGHT, PRESENT_HEIGHT_SQUARE),
            y
        );
    }
}

#[test]
fn tv_aperture_row_mapping_pads_square_bezel_and_covers_43() {
    use crate::video::{PRESENT_HEIGHT_SQUARE, PRESENT_HEIGHT_TV};
    // 4:3 canvas: no bezel rows; the 540 aperture rows map onto all
    // 537 output rows exactly as before the square-pixel option.
    assert_eq!(
        tv_aperture_source_row(0, PRESENT_HEIGHT_TV, 1, TV_PAL_PRESENT_HEIGHT),
        Some(0)
    );
    assert_eq!(
        tv_aperture_source_row(
            PRESENT_HEIGHT_TV - 1,
            PRESENT_HEIGHT_TV,
            1,
            TV_PAL_PRESENT_HEIGHT
        ),
        Some(TV_PAL_PRESENT_HEIGHT - 1)
    );
    // Square canvas: black bezel bands centre the aperture and its
    // rows map 1:1.
    let pad = (PRESENT_HEIGHT_SQUARE - TV_PAL_PRESENT_HEIGHT) / 2;
    assert_eq!(
        tv_aperture_source_row(0, PRESENT_HEIGHT_SQUARE, 1, TV_PAL_PRESENT_HEIGHT),
        None
    );
    assert_eq!(
        tv_aperture_source_row(pad - 1, PRESENT_HEIGHT_SQUARE, 1, TV_PAL_PRESENT_HEIGHT),
        None
    );
    assert_eq!(
        tv_aperture_source_row(pad, PRESENT_HEIGHT_SQUARE, 1, TV_PAL_PRESENT_HEIGHT),
        Some(0)
    );
    assert_eq!(
        tv_aperture_source_row(
            pad + TV_PAL_PRESENT_HEIGHT - 1,
            PRESENT_HEIGHT_SQUARE,
            1,
            TV_PAL_PRESENT_HEIGHT
        ),
        Some(TV_PAL_PRESENT_HEIGHT - 1)
    );
    assert_eq!(
        tv_aperture_source_row(
            pad + TV_PAL_PRESENT_HEIGHT,
            PRESENT_HEIGHT_SQUARE,
            1,
            TV_PAL_PRESENT_HEIGHT
        ),
        None
    );
    // HiDPI: bezel and 1:1 mapping scale with the texture factor.
    assert_eq!(
        tv_aperture_source_row(2 * pad - 1, PRESENT_HEIGHT_SQUARE, 2, TV_PAL_PRESENT_HEIGHT),
        None
    );
    assert_eq!(
        tv_aperture_source_row(2 * pad, PRESENT_HEIGHT_SQUARE, 2, TV_PAL_PRESENT_HEIGHT),
        Some(0)
    );
    assert_eq!(
        tv_aperture_source_row(2 * pad + 1, PRESENT_HEIGHT_SQUARE, 2, TV_PAL_PRESENT_HEIGHT),
        Some(0)
    );
    assert_eq!(
        tv_aperture_source_row(2 * pad + 2, PRESENT_HEIGHT_SQUARE, 2, TV_PAL_PRESENT_HEIGHT),
        Some(1)
    );
}

#[test]
fn ntsc_tv_aperture_row_mapping_stretches_43_and_pads_square() {
    use crate::video::present_common::TV_NTSC_PRESENT_HEIGHT;
    use crate::video::{PRESENT_HEIGHT_SQUARE, PRESENT_HEIGHT_TV};
    // The 4:3 canvas is the glass, which a 60 Hz scan's aperture fills
    // like a 50 Hz one: its 428 rows stretch onto all output rows, with
    // no bezel bands (the lines of a 200-line display are taller on the
    // same screen).
    assert_eq!(
        tv_aperture_source_row(0, PRESENT_HEIGHT_TV, 1, TV_NTSC_PRESENT_HEIGHT),
        Some(0)
    );
    assert_eq!(
        tv_aperture_source_row(
            PRESENT_HEIGHT_TV - 1,
            PRESENT_HEIGHT_TV,
            1,
            TV_NTSC_PRESENT_HEIGHT
        ),
        Some(TV_NTSC_PRESENT_HEIGHT - 1)
    );
    // The square-pixel canvas maps woven rows 1:1, so the shorter 60 Hz
    // aperture is centred between black bezel bands.
    let pad = (PRESENT_HEIGHT_SQUARE - TV_NTSC_PRESENT_HEIGHT) / 2;
    assert_eq!(
        tv_aperture_source_row(pad - 1, PRESENT_HEIGHT_SQUARE, 1, TV_NTSC_PRESENT_HEIGHT),
        None
    );
    assert_eq!(
        tv_aperture_source_row(pad, PRESENT_HEIGHT_SQUARE, 1, TV_NTSC_PRESENT_HEIGHT),
        Some(0)
    );
    assert_eq!(
        tv_aperture_source_row(
            pad + TV_NTSC_PRESENT_HEIGHT - 1,
            PRESENT_HEIGHT_SQUARE,
            1,
            TV_NTSC_PRESENT_HEIGHT
        ),
        Some(TV_NTSC_PRESENT_HEIGHT - 1)
    );
    assert_eq!(
        tv_aperture_source_row(
            pad + TV_NTSC_PRESENT_HEIGHT,
            PRESENT_HEIGHT_SQUARE,
            1,
            TV_NTSC_PRESENT_HEIGHT
        ),
        None
    );
    // The CRT pass follows the same geometry: 214 beam lines fill the 4:3
    // rect, and on the square canvas the bezel padding scales the pitch
    // back to the uniform woven-row spacing.
    use super::crt_scanline_count;
    assert_eq!(
        crt_scanline_count(
            crate::video::deinterlace::OUT_HEIGHT,
            PRESENT_HEIGHT_TV,
            Some(TV_NTSC_PRESENT_HEIGHT)
        ),
        (TV_NTSC_PRESENT_HEIGHT / 2) as f32
    );
    assert_eq!(
        crt_scanline_count(
            crate::video::deinterlace::OUT_HEIGHT,
            PRESENT_HEIGHT_SQUARE,
            Some(TV_NTSC_PRESENT_HEIGHT)
        ),
        (TV_NTSC_PRESENT_HEIGHT / 2) as f32 * PRESENT_HEIGHT_SQUARE as f32
            / TV_NTSC_PRESENT_HEIGHT as f32
    );
}

#[test]
fn present_row_selection_covers_every_source_line_at_hidpi() {
    use crate::video::deinterlace::OUT_HEIGHT;
    // The live window writes a HiDPI texture before the OS compositor
    // scales it. At that output size, every woven source row should be
    // represented by one or more whole texture rows without mixing
    // neighbouring Amiga scanlines.
    let out_rows = present_height() * 2;
    let mut hits = vec![0usize; OUT_HEIGHT];
    let mut prev = 0usize;
    for y in 0..out_rows {
        let src_y = crate::screenshot::scaled_source_row(y, OUT_HEIGHT, out_rows);
        assert!(src_y < OUT_HEIGHT);
        assert!(src_y >= prev);
        hits[src_y] += 1;
        prev = src_y;
    }
    for (y, count) in hits.iter().enumerate() {
        assert!(
            *count > 0,
            "source row {y} dropped from the presentation entirely"
        );
        assert!(
            *count <= 2,
            "source row {y} has unexpectedly thick presentation coverage: {count}"
        );
    }
}

#[test]
fn standard_pal_frames_get_vertical_presentation_margin() {
    let standard_offset = presentation_source_y_offset(STANDARD_PAL_VISIBLE_START_VPOS);

    assert!(standard_offset > 0);
    assert_eq!(
        presentation_source_y_offset(STANDARD_PAL_VISIBLE_START_VPOS - standard_offset as u32),
        0
    );
}

#[test]
fn horizontal_centering_shifts_left_and_blacks_the_right() {
    let mut fb = vec![rgba(0, 0, 0); FB_PIXELS];
    let marker = rgba(0x12, 0x34, 0x56);
    // A marker 30px in on the first row, and one at the right edge.
    fb[30] = marker;
    fb[FB_WIDTH - 1] = rgba(0x99, 0x88, 0x77);

    center_present_frame_horizontally(&mut fb, 26);

    // Content moved left by 26: x=30 -> x=4.
    assert_eq!(fb[4], marker);
    assert_eq!(fb[30], rgba(0, 0, 0));
    // The right 26 columns are blacked out.
    for x in (FB_WIDTH - 26)..FB_WIDTH {
        assert_eq!(fb[x], rgba(0, 0, 0));
    }
}

#[test]
fn horizontal_centering_is_a_noop_for_zero_shift() {
    let mut fb = vec![rgba(0, 0, 0); FB_PIXELS];
    let marker = rgba(1, 2, 3);
    fb[100] = marker;
    center_present_frame_horizontally(&mut fb, 0);
    assert_eq!(fb[100], marker);
}

#[test]
fn tv_presentation_keeps_standard_hires_framebuffer_origin() {
    let snapshot = RenderRegisterSnapshot {
        bplcon0: 0x0200,
        diwstrt: 0x0581,
        diwstop: 0x40C1,
        ddfstrt: 0x003C,
        ddfstop: 0x00D0,
        ..RenderRegisterSnapshot::default()
    };

    assert_eq!(
        PresentationLatch::default().presentation_h_shift(&snapshot, Overscan::Tv),
        0
    );
}

#[test]
fn tv_pal_crop_centres_standard_display_in_aperture() {
    let standard_left = crate::video::bitplane::STANDARD_VISIBLE_X0;
    let standard_right = standard_left + 640;

    assert_eq!(TV_CAPTURED_WIDTH, 668);
    assert_eq!(TV_PAL_PRESENT_HEIGHT, 540);
    assert_eq!(standard_left - TV_CAPTURED_SOURCE_X, 14);
    assert_eq!(
        TV_CAPTURED_WIDTH - (standard_right - TV_CAPTURED_SOURCE_X),
        14
    );
    assert_eq!(TV_PRESENT_SOURCE_Y, 18);

    // The glass resample keeps the centring: the symmetric captured
    // margins place the standard window's edges at exactly mirrored
    // positions, so their glass mappings mirror too (scaled by the same
    // FB_WIDTH / TV_CAPTURED_WIDTH factor about the same centre).
    assert_eq!(
        standard_left - TV_CAPTURED_SOURCE_X,
        TV_CAPTURED_SOURCE_X + TV_CAPTURED_WIDTH - standard_right
    );
}

#[test]
fn standard_pal_frame_centering_preserves_horizontal_margin() {
    let offset = presentation_source_y_offset(STANDARD_PAL_VISIBLE_START_VPOS);
    let mut fb = vec![rgba(0, 0, 0); FB_PIXELS];
    let marker = rgba(0x12, 0x34, 0x56);
    fb[32] = marker;

    center_present_frame_for_visible_start(&mut fb, STANDARD_PAL_VISIBLE_START_VPOS);

    assert_eq!(fb[0], rgba(0, 0, 0));
    assert_eq!(fb[(offset * FB_WIDTH) + 31], rgba(0, 0, 0));
    assert_eq!(fb[(offset * FB_WIDTH) + 32], marker);
}

#[test]
fn tv_overscan_mask_blacks_margins_and_keeps_the_tv_window() {
    let marker = rgba(0x12, 0x34, 0x56);
    let mut fb = vec![marker; FB_PIXELS];

    // A standard screen after vertical presentation: window top at
    // framebuffer row 14 (the standard centring offset), with the TV
    // aperture anchored to the emulated framebuffer.
    let std_top = standard_window_top_row(STANDARD_PAL_VISIBLE_START_VPOS);
    let shift = 0;
    mask_present_frame_to_tv(&mut fb, shift, std_top);

    let (source_left, source_right) = tv_source_h_bounds();
    let left = source_left - shift;
    let right = source_right - shift;
    let mid_row = std_top + 100;
    assert_eq!(right, FB_WIDTH);
    assert_eq!(fb[mid_row * FB_WIDTH + left - 1], rgba(0, 0, 0));
    assert_eq!(fb[mid_row * FB_WIDTH + left], marker);
    assert_eq!(fb[mid_row * FB_WIDTH + right - 1], marker);
    assert_eq!(fb[mid_row * FB_WIDTH + FB_WIDTH - 1], marker);
    // The deep left overscan margin stays hidden.
    assert_eq!(fb[mid_row * FB_WIDTH], rgba(0, 0, 0));
    // Vertical border rows remain visible; the TV mask only hides the
    // deep horizontal margins.
    assert_eq!(fb[(std_top - 1) * FB_WIDTH + left - 1], rgba(0, 0, 0));
    assert_eq!(fb[(std_top - 1) * FB_WIDTH + left], marker);
    let bottom = std_top + STANDARD_PAL_VISIBLE_LINES - 1;
    assert_eq!(fb[bottom * FB_WIDTH + left - 1], rgba(0, 0, 0));
    assert_eq!(fb[bottom * FB_WIDTH + left], marker);
}

#[test]
fn tv_mask_preserves_visible_left_overscan_margin_without_shifting() {
    let std_top = standard_window_top_row(STANDARD_PAL_VISIBLE_START_VPOS);
    let mid_row = std_top + 100;
    let (source_left, _) = tv_source_h_bounds();
    let marker = rgba(0x12, 0x34, 0x56);
    let hidden_marker = rgba(0x98, 0x76, 0x54);
    let mut fb = vec![rgba(0, 0, 0); FB_PIXELS];

    fb[mid_row * FB_WIDTH + source_left - 1] = hidden_marker;
    fb[mid_row * FB_WIDTH + source_left] = marker;

    mask_present_frame_to_tv(&mut fb, 0, std_top);

    assert_eq!(fb[mid_row * FB_WIDTH + source_left - 1], rgba(0, 0, 0));
    assert_eq!(fb[mid_row * FB_WIDTH + source_left], marker);
}

#[test]
fn tv_overscan_mask_tracks_the_centering_shift() {
    let marker = rgba(0x12, 0x34, 0x56);
    let mut fb = vec![marker; FB_PIXELS];

    // A standard display shifted left 8px for centring: the bezel
    // moves with it, so the window's left edge is not clipped. (The shift
    // must stay below the source-left bound, 14px with the hardware
    // window edge at 62, for the unmasked strip to remain in-frame.)
    let std_top = standard_window_top_row(STANDARD_PAL_VISIBLE_START_VPOS);
    mask_present_frame_to_tv(&mut fb, 8, std_top);

    let (source_left, source_right) = tv_source_h_bounds();
    let left = source_left - 8;
    let right = source_right - 8;
    let mid_row = std_top + 100;
    assert_eq!(fb[mid_row * FB_WIDTH + left - 1], rgba(0, 0, 0));
    assert_eq!(fb[mid_row * FB_WIDTH + left], marker);
    assert_eq!(fb[mid_row * FB_WIDTH + right - 1], marker);
    assert_eq!(fb[mid_row * FB_WIDTH + right], rgba(0, 0, 0));
    assert_eq!(fb[mid_row * FB_WIDTH + FB_WIDTH - 1], rgba(0, 0, 0));
}

#[test]
fn tv_overscan_mask_preserves_vertical_border_rows() {
    let marker = rgba(0x12, 0x34, 0x56);
    let mut fb = vec![marker; FB_PIXELS];
    let std_top = standard_window_top_row(STANDARD_PAL_VISIBLE_START_VPOS);
    let shift = 0;
    let (source_left, source_right) = tv_source_h_bounds();
    let left = source_left - shift;
    let right = source_right - shift;
    let bottom = std_top + STANDARD_PAL_VISIBLE_LINES - 1;

    mask_present_frame_to_tv(&mut fb, shift, std_top);

    assert_eq!(right, FB_WIDTH);
    assert_eq!(fb[bottom * FB_WIDTH + left - 1], rgba(0, 0, 0));
    assert_eq!(fb[bottom * FB_WIDTH + left], marker);
    assert_eq!(fb[bottom * FB_WIDTH + right - 1], marker);
}

#[test]
fn tv_overscan_mask_tracks_overscan_visible_starts() {
    // A deep-overscan frame (visible start above the standard window):
    // the centring shift is consumed, the standard window sits lower in
    // the framebuffer, and the TV window follows it down.
    let visible_start = STANDARD_PAL_VISIBLE_START_VPOS - 16;
    let std_top = standard_window_top_row(visible_start);
    assert_eq!(std_top, 16);

    let marker = rgba(0x12, 0x34, 0x56);
    let mut fb = vec![marker; FB_PIXELS];
    mask_present_frame_to_tv(&mut fb, 0, std_top);

    let (left, _) = tv_source_h_bounds();
    assert_eq!(
        fb[std_top.saturating_sub(1) * FB_WIDTH + left - 1],
        rgba(0, 0, 0)
    );
    assert_eq!(fb[std_top.saturating_sub(1) * FB_WIDTH + left], marker);
    let bottom = std_top + STANDARD_PAL_VISIBLE_LINES - 1;
    assert_eq!(fb[bottom * FB_WIDTH + left - 1], rgba(0, 0, 0));
    assert_eq!(fb[bottom * FB_WIDTH + left], marker);
}

#[test]
fn reboot_button_hit_rect_is_bounded_to_status_bar_button() {
    let button = reboot_button_rect();

    assert!(button.contains(((button.x + 1) as i32, (button.y + 1) as i32)));
    assert!(button.contains((
        (button.x + button.w - 1) as i32,
        (button.y + button.h - 1) as i32
    )));
    assert!(!button.contains(((button.x - 1) as i32, button.y as i32)));
    assert!(!button.contains((button.x as i32, (button.y - 1) as i32)));
}

/// The window copy a monitor bezel presents: the tube aperture of the
/// standard whose TV aperture has `tv_aperture_rows` rows, on the tv
/// canvas the bezel keeps (`video::square_canvas`), as
/// `copy_window_present_frame` draws it with the bezel shown. Returns the
/// texture and its canvas rows.
fn tube_glass_copy(src: &[u32], tv_aperture_rows: usize, scale: usize) -> (Vec<u8>, usize) {
    use crate::video::deinterlace::OUT_HEIGHT;
    use crate::video::PRESENT_HEIGHT_TV;
    let mut frame = vec![0u8; texture_width(scale) * PRESENT_HEIGHT_TV * scale * 4];
    copy_tv_aperture_to_window(
        src,
        OUT_HEIGHT,
        &mut frame,
        scale,
        crate::video::present_common::tube_aperture_rows(tv_aperture_rows),
        PRESENT_HEIGHT_TV,
        0,
        (0, 0),
    );
    (frame, PRESENT_HEIGHT_TV)
}

fn pixel(frame: &[u8], x: usize, y: usize, scale: usize) -> [u8; 4] {
    frame[(y * texture_width(scale) + x) * 4..(y * texture_width(scale) + x) * 4 + 4]
        .try_into()
        .unwrap()
}

/// An interactive App around a minimal machine: a NOP-sled ROM with
/// reset vectors pointing into it, no audio, unpaced. Lets the
/// debugger window's actions and view builders run against the real
/// emulator without a host window.
pub(super) fn test_app() -> super::App {
    let mut app = test_app_with_audio(Box::new(NullSink));
    // The stock wiring the config layer applies on a real machine: mouse
    // in port 1, joystick in port 2.
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, crate::bus::PortDevice::Joystick);
    app
}

fn test_app_with_audio(audio: Box<dyn AudioSink>) -> super::App {
    test_app_with_audio_and_cpu(audio, crate::config::CpuModel::M68000)
}

/// The same fixture on a chosen CPU model. Fast-RAM banks past the 24-bit
/// space are fitted by the caller through `bus_mut().mem`, since only a
/// 32-bit model reaches them.
fn test_app_with_audio_and_cpu(
    audio: Box<dyn AudioSink>,
    cpu: crate::config::CpuModel,
) -> super::App {
    test_app_with_audio_cpu_and_program(audio, cpu, &[])
}

/// The same fixture running a guest program: `program` (big-endian 68000
/// words) is laid down at the reset PC, replacing the head of the NOP
/// sled. An empty program leaves the plain sled.
/// The emulator the fixtures run: a NOP-sled ROM with reset vectors
/// pointing into it, half a meg of chip RAM, unpaced. Built on its own so a
/// test can make a second machine and hand it to `run_machine`, which is
/// what the launcher's Run does.
fn test_emulator(
    audio: Box<dyn AudioSink>,
    cpu: crate::config::CpuModel,
    program: &[u16],
) -> crate::emulator::Emulator {
    use crate::chipset::paula::Paula;
    use crate::config::PacingBudget;
    use crate::emulator::Emulator;
    use crate::floppy::FloppyController;
    use crate::memory::{Memory, ROM_BASE, ROM_SIZE};
    use crate::serial::StdoutSink;

    let mut rom = vec![0u8; ROM_SIZE];
    let pc = ROM_BASE as u32 + 8;
    rom[0..4].copy_from_slice(&0x0007_FFFEu32.to_be_bytes());
    rom[4..8].copy_from_slice(&pc.to_be_bytes());
    // NOP sled for the rest of the test program.
    for word in rom[8..4096].chunks_exact_mut(2) {
        word.copy_from_slice(&0x4E71u16.to_be_bytes());
    }
    // The rest of the ROM runs as ORI.B #0,D0. Jump back to the start at its
    // end: past it the CPU would execute the vector table, take an address
    // error through an odd vector and halt after about seven frames.
    rom[ROM_SIZE - 8..ROM_SIZE - 6].copy_from_slice(&0x4EF9u16.to_be_bytes());
    rom[ROM_SIZE - 6..ROM_SIZE - 2].copy_from_slice(&pc.to_be_bytes());
    for (idx, word) in program.iter().enumerate() {
        let at = 8 + idx * 2;
        rom[at..at + 2].copy_from_slice(&word.to_be_bytes());
    }
    let mem = Memory {
        chip_ram: vec![0u8; 512 * 1024],
        slow_ram: Vec::new(),
        mb_ram: Vec::new(),
        accel_ram: Vec::new(),
        rom,
        overlay: true,
        zorro: crate::zorro::ZorroChain::default(),
        extended_rom: Vec::new(),
        extended_rom_base: 0,
        wcs: Vec::new(),
        wcs_write_protected: false,
    };
    let bus = crate::bus::Bus::new(
        mem,
        Paula::new(Box::new(StdoutSink::new()), audio),
        FloppyController::default(),
    );
    Emulator::new(
        bus,
        cpu,
        false,
        Default::default(),
        PacingBudget::Cycles,
        2,
        false,
    )
    .expect("test emulator")
}

fn test_app_with_audio_cpu_and_program(
    audio: Box<dyn AudioSink>,
    cpu: crate::config::CpuModel,
    program: &[u16],
) -> super::App {
    let emu = test_emulator(audio, cpu, program);
    super::App::new(
        emu,
        true,
        Vec::new(),
        Vec::new(),
        None,
        Vec::new(),
        crate::gifclip::ClipSettings::default(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        None,
        None,
        std::array::from_fn(|_| Vec::new()),
        [true; 4],
        crate::config::Overscan::Full,
        crate::config::TvCentre::default(),
        true,
        0.0,
        crate::config::ShaderMode::None,
        1.0,
        crate::config::BezelStyle::None,
        None,
        false,
        true,
        crate::config::Tint::None,
        false,
        false,
        crate::config::HostMonitor::Auto,
        None,
        1.0,
        false,
        crate::config::WarpSpeed::Max,
        crate::config::JoystickInputMode::Gamepad,
        50,
        crate::config::MouseCapture::Click,
        false,
        vec!["Machine: test".to_string()],
        true,
        crate::config::RawConfig::default(),
        None,
        true,
        crate::sampler::SamplerRequest::default(),
    )
}

/// A 256 KiB bare hardfile: the smallest image the shared harddrive layer
/// accepts (mirrors `tests/copperhf_machine.rs`'s `temp_hardfile`).
fn copperhf_temp_hardfile(name: &str) -> PathBuf {
    static UNIQUE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = UNIQUE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "copperline-window-copperhf-test-{}-{unique}-{name}",
        std::process::id()
    ));
    std::fs::write(&path, vec![0u8; 256 * 1024]).unwrap();
    path
}

#[test]
fn vsync_menu_toggle_preserves_guest_pacing_and_configuration_choice() {
    use crate::video::menu::MenuAction;
    use pixels::wgpu::PresentMode;

    let mut app = test_app();
    app.emu.set_paced(true);
    let frame = app.emu.bus().emulated_frames();
    let pc = app.emu.machine.pc();
    assert!(app.vsync);
    assert_eq!(super::window_present_mode(app.vsync), PresentMode::Fifo);

    app.run_menu_action(MenuAction::ToggleVsync, None);
    assert!(!app.vsync);
    assert_eq!(
        super::window_present_mode(app.vsync),
        PresentMode::AutoNoVsync
    );
    assert!(app.emu.paced());
    assert_eq!(app.emu.bus().emulated_frames(), frame);
    assert_eq!(app.emu.machine.pc(), pc);
    app.open_launcher();
    let saved = app.launcher_state().unwrap().setup.to_raw();
    assert!(!crate::config::Config::try_from(saved).unwrap().vsync);

    // Re-enabling while in warp must not turn normal emulation pacing on.
    app.emu.set_paced(false);
    app.run_menu_action(MenuAction::ToggleVsync, None);
    assert!(app.vsync);
    assert_eq!(super::window_present_mode(app.vsync), PresentMode::Fifo);
    assert!(!app.emu.paced());
    app.open_launcher();
    let saved = app.launcher_state().unwrap().setup.to_raw();
    assert!(crate::config::Config::try_from(saved).unwrap().vsync);
}

/// The Recording menu and the configuration screen's Recording page are two
/// ways to the same `[recording]` choices: the page opens on what the menu
/// last chose, and the machine its Run starts records the way the page
/// says.
#[test]
fn the_recording_page_follows_the_menu_and_reaches_the_session() {
    use crate::config::VideoFormat;
    use crate::gifclip::ClipFormat;
    use crate::video::launcher::LauncherField as F;
    use crate::video::menu::MenuAction;

    let mut app = test_app();
    app.run_menu_action(MenuAction::SetClipFormat(ClipFormat::Apng), None);
    app.run_menu_action(MenuAction::SetVideoFormat(VideoFormat::Mp4), None);
    app.open_launcher();
    let setup = &app.launcher_state().unwrap().setup;
    assert_eq!(setup.value_label(F::RecordingClipFormat), "APNG (lossless)");
    assert_eq!(setup.value_label(F::RecordingVideoFormat), "MP4 (H.264)");

    let setup = &mut app.launcher_state_mut().unwrap().setup;
    setup.cycle(F::RecordingClipFormat, true);
    setup.cycle(F::RecordingClipSeconds, true);
    let raw = setup.to_raw();
    let cfg = crate::config::Config::try_from(raw.clone()).expect("config");
    let emu = test_emulator(Box::new(NullSink), crate::config::CpuModel::M68000, &[]);
    app.run_machine(emu, &cfg, raw);
    assert_eq!(app.clip_format, ClipFormat::Gif);
    assert_eq!(app.video_format, VideoFormat::Mp4);
    assert_eq!(app.clip_settings.seconds, 15);
}

/// An interactive App around a real machine with one or more `[copperhf]`
/// units configured, built over the bundled AROS ROM the way
/// `tests/copperhf_machine.rs` does (the NOP-sled `test_app` fixture has no
/// Zorro chain, so it cannot carry a `BoardDevice::Copperhf`). `units` is
/// `(unit number, image path)` pairs; each attaches at boot like a real
/// `[copperhf] unitN = "..."` config line.
fn test_app_with_copperhf_units(units: &[(usize, PathBuf)]) -> super::App {
    let mut toml = String::from("[copperhf]\n");
    for (unit, path) in units {
        toml.push_str(&format!("unit{unit} = {:?}\n", path.to_string_lossy()));
    }
    let raw: crate::config::RawConfig = toml::from_str(&toml).expect("copperhf test config");
    let mut cfg = crate::config::Config::try_from(raw.clone()).expect("config validates");
    crate::config::resolve_bundled_rom(&mut cfg).expect("bundled AROS ROM resolves");
    let emu = crate::emulator::build_machine(&cfg, Box::new(NullSink), false, false)
        .expect("machine with [copperhf] builds");
    super::App::new(
        emu,
        true,
        Vec::new(),
        Vec::new(),
        None,
        Vec::new(),
        crate::gifclip::ClipSettings::default(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        None,
        None,
        std::array::from_fn(|_| Vec::new()),
        [true; 4],
        crate::config::Overscan::Full,
        crate::config::TvCentre::default(),
        true,
        0.0,
        crate::config::ShaderMode::None,
        1.0,
        crate::config::BezelStyle::None,
        None,
        false,
        true,
        crate::config::Tint::None,
        false,
        false,
        crate::config::HostMonitor::Auto,
        None,
        1.0,
        false,
        crate::config::WarpSpeed::Max,
        crate::config::JoystickInputMode::Gamepad,
        50,
        crate::config::MouseCapture::Click,
        false,
        vec!["Machine: test".to_string()],
        true,
        raw,
        None,
        true,
        crate::sampler::SamplerRequest::default(),
    )
}

#[test]
fn copperhf_test_fixture_builds_a_machine_with_the_configured_unit() {
    let image = copperhf_temp_hardfile("smoke");
    let mut app = test_app_with_copperhf_units(&[(0, image.clone())]);
    assert!(app.emu.bus_mut().copperhf_board_mut().is_some());
    let _ = std::fs::remove_file(&image);
}

/// A windowed session builds the machine its configuration describes: the
/// services board carrying the clipboard unit goes on the Zorro chain only
/// where it was asked for. Binding a board a real Amiga does not have moves
/// every Exec allocation behind it, which moves a program's buffers, and a
/// program that lets the Copper run over a list it has not written yet
/// reads a different word (Lotus Esprit Turbo Challenge hangs on one that
/// decodes as a MOVE to INTENA).
#[test]
fn clipboard_unit_is_fitted_only_where_the_configuration_asked_for_it() {
    fn board_fitted(toml: &str) -> bool {
        let raw: crate::config::RawConfig = toml::from_str(toml).expect("test config");
        let mut cfg = crate::config::Config::try_from(raw).expect("config validates");
        cfg.resolve_clipboard_share(false);
        crate::config::resolve_bundled_rom(&mut cfg).expect("bundled AROS ROM resolves");
        crate::emulator::build_machine(&cfg, Box::new(NullSink), false, false)
            .expect("machine builds")
            .bus()
            .filesys_board()
            .is_some()
    }

    assert!(!board_fitted(""), "an unset config fits no services board");
    assert!(
        !board_fitted("[clipboard]\nshare = false\n"),
        "share = false fits no services board"
    );
    assert!(
        board_fitted("[clipboard]\nshare = true\n"),
        "share = true fits the board carrying the clipboard unit"
    );
}

// ---------------------------------------------------------------------
// A test machine that draws a hardware pointer.
//
// `crate::pointer` observes the guest's pointer the way a person looking
// at the screen does: it reads where the hardware painted sprite 0. So
// anything that servos the pointer can only be tested against a machine
// that really runs a sprite-0 pointer, which is what the fixture below
// builds out of the plain NOP-sled test machine.
//
// Two pieces of chip behaviour dictate its shape:
//
//   * Agnus never reloads SPRxPT. A field's sprite DMA walks the channel
//     list from wherever the pointer was left, so after one field it
//     sits past the list's null control word and the channel stays dark
//     (`begin_new_beam_frame` carries that DMA frontier across the field
//     boundary deliberately; see src/bus/frame_capture.rs). Software
//     reloads SPRxPT once per field, essentially always from the Copper
//     list, and so does this fixture. That Copper rewrite is the
//     mechanism, not a workaround for one.
//
//   * A sprite's position is not a register the CPU can poke once:
//     SPRxPOS/SPRxCTL are re-fetched by DMA from chip RAM every field.
//     Moving the pointer means rewriting those control words, which the
//     guest program does in vertical blank. VERTB is asserted at the
//     frame wrap (vpos 0) and the channel's control-word DMA slot is
//     ~25 lines later (PAL_SPRITE_DMA_FIRST_ACTIVE_VPOS = $19), so the
//     new position takes effect in the same field it was written.

/// Chip-RAM address of the fixture's Copper list.
const POINTER_COPPER_LIST: u32 = 0x0000_2000;
/// Chip-RAM address of sprite 0's DMA list: control words, then one
/// DATA/DATB pair per line, then the null control word.
const POINTER_SPRITE_LIST: u32 = 0x0000_3000;
/// Chip-RAM address of the fixture's blank playfield: one lo-res plane
/// of zeros, which chip RAM already holds.
const POINTER_PLAYFIELD: u32 = 0x0001_0000;
/// Lines of sprite data in that list, and so the pointer's height.
const POINTER_SPRITE_LINES: u16 = 8;

/// Where the pointer starts, in the sprite comparators' own units:
/// HSTART counts lo-res pixels (two columns of the presented canvas) and
/// VSTART counts scan lines.
const POINTER_START_HSTART: u16 = 0x0080;
const POINTER_START_VSTART: u16 = 0x0060;

/// Travel limits the guest program clamps to.
///
/// HSTART is nine bits (H8-H1 in SPRxPOS, H0 in SPRxCTL bit 0), so it
/// has to stay under $200; this narrower range also keeps the painted
/// origin inside the 716-column presented canvas at both ends.
const POINTER_MIN_HSTART: u16 = 0x0070;
const POINTER_MAX_HSTART: u16 = 0x0170;
/// VSTART stays below the bottom of the scanned field and above the
/// unprogrammed display window's first line (vpos $2C), so every fetched
/// line lands in the field's live sprite-DMA pass; VSTART + the sprite's
/// height stays under 256, which keeps VSTART8/VSTOP8 (SPRxCTL bits 2-1)
/// clear so the control words the program builds are complete.
const POINTER_MIN_VSTART: u16 = 0x0040;
const POINTER_MAX_VSTART: u16 = 0x00D0;

/// Fields between injecting quadrature counts and reading the resulting
/// motion back. The guest samples the counters in vertical blank and the
/// observation is of the last *completed* field's sprite DMA, so counts
/// that land part-way through a field are consumed by the next field's
/// blank and show up in the field after that.
const POINTER_RESPONSE_FIELDS: u64 = 2;

/// Fields the fixture needs before the pointer is observable: the frame
/// geometry and the channel's vertical comparators settle over the first
/// few fields, and the guest has to reach its first vertical blank.
const POINTER_SETTLE_FIELDS: u64 = 8;

/// Addresses inside a machine built by [`pointer_machine`].
struct PointerFixture {
    /// PC of the per-field update loop's first instruction (the INTREQR
    /// poll). A breakpoint here fires once every frame.
    mainloop_pc: u32,
    /// Chip-RAM address of sprite 0's DMA control words.
    sprite_list: u32,
}

/// Resolve a placeholder 8-bit branch at word index `slot` to word index
/// `target`. The 68000 measures the displacement from the word after the
/// opcode.
fn patch_short_branch(code: &mut [u16], slot: usize, target: usize) {
    let disp = (target as i32 - slot as i32 - 1) * 2;
    let disp = i8::try_from(disp).expect("short branch out of range");
    code[slot] |= u16::from(disp as u8);
}

/// The fixture's guest program, hand-assembled into 68000 words: it runs
/// a sprite-0 pointer steered by port 1's quadrature counters. Returns
/// the words and the word index of the per-field update loop.
fn pointer_program() -> (Vec<u16>, usize) {
    let mut code: Vec<u16> = Vec::new();

    // Hand the low address space back to chip RAM, so the program's
    // control-word stores reach the memory Agnus fetches from. CIA-A
    // PRA bit 0 is /OVL and bit 1 the power LED.
    code.extend_from_slice(&[0x13FC, 0x0003, 0x00BF, 0xE201]); // move.b #$03,$BFE201 (DDRA)
    code.extend_from_slice(&[0x13FC, 0x0002, 0x00BF, 0xE001]); // move.b #$02,$BFE001 (PRA)

    code.extend_from_slice(&[0x4BF9, 0x00DF, 0xF000]); // lea $DFF000,a5

    // Point the Copper at the list that reloads SPR0PT, start it there
    // once, then enable Copper and sprite DMA. Every later field
    // restarts the Copper from COP1LC on its own.
    let list_high = (POINTER_COPPER_LIST >> 16) as u16;
    let list_low = POINTER_COPPER_LIST as u16;
    code.extend_from_slice(&[0x3B7C, list_high, 0x0080]); // move.w #high,COP1LCH(a5)
    code.extend_from_slice(&[0x3B7C, list_low, 0x0082]); // move.w #low,COP1LCL(a5)
    code.extend_from_slice(&[0x3B7C, 0x0000, 0x0088]); // move.w #0,COPJMP1(a5)
    code.extend_from_slice(&[0x3B7C, 0x82A0, 0x0096]); // move.w #SET|DMAEN|COPEN|SPREN,DMACON(a5)

    // d2/d3 hold the pointer position in comparator units, d4 the
    // previous JOY0DAT sample.
    code.extend_from_slice(&[0x343C, POINTER_START_HSTART]); // move.w #hstart,d2
    code.extend_from_slice(&[0x363C, POINTER_START_VSTART]); // move.w #vstart,d3
    code.extend_from_slice(&[0x382D, 0x000A]); // move.w JOY0DAT(a5),d4

    let mainloop = code.len();
    // Wait for VERTB (INTREQ bit 5) and clear it. Writing INTREQ with
    // bit 15 clear clears the named bits.
    code.extend_from_slice(&[0x302D, 0x001E]); // move.w INTREQR(a5),d0
    code.extend_from_slice(&[0x0800, 0x0005]); // btst #5,d0
    let wait_branch = code.len();
    code.push(0x6700); // beq.s mainloop
    patch_short_branch(&mut code, wait_branch, mainloop);
    code.extend_from_slice(&[0x3B7C, 0x0020, 0x009C]); // move.w #$0020,INTREQ(a5)

    // The mouse is a quadrature encoder: JOY0DAT's low byte is the X
    // counter and its high byte the Y counter, and motion is the signed
    // 8-bit difference from the last sample. One count moves the pointer
    // one comparator unit, so the guest applies no acceleration of its
    // own.
    code.extend_from_slice(&[0x302D, 0x000A]); // move.w JOY0DAT(a5),d0
    code.push(0x3200); // move.w d0,d1
    code.push(0x9004); // sub.b d4,d0
    code.push(0x4880); // ext.w d0        (dx)
    code.push(0x3A01); // move.w d1,d5
    code.push(0xE04D); // lsr.w #8,d5     (Y counter now)
    code.push(0x3C04); // move.w d4,d6
    code.push(0xE04E); // lsr.w #8,d6     (Y counter last field)
    code.push(0x9A06); // sub.b d6,d5
    code.push(0x4885); // ext.w d5        (dy)
    code.push(0x3801); // move.w d1,d4    (this field becomes the baseline)
    code.push(0xD440); // add.w d0,d2
    code.push(0xD645); // add.w d5,d3

    // Clamp to the travel limits above.
    code.extend_from_slice(&[0x0C42, POINTER_MIN_HSTART]); // cmp.w #min,d2
    let clamp = code.len();
    code.push(0x6C00); // bge.s +
    code.extend_from_slice(&[0x343C, POINTER_MIN_HSTART]); // move.w #min,d2
    let after = code.len();
    patch_short_branch(&mut code, clamp, after);
    code.extend_from_slice(&[0x0C42, POINTER_MAX_HSTART]); // cmp.w #max,d2
    let clamp = code.len();
    code.push(0x6F00); // ble.s +
    code.extend_from_slice(&[0x343C, POINTER_MAX_HSTART]); // move.w #max,d2
    let after = code.len();
    patch_short_branch(&mut code, clamp, after);
    code.extend_from_slice(&[0x0C43, POINTER_MIN_VSTART]); // cmp.w #min,d3
    let clamp = code.len();
    code.push(0x6C00); // bge.s +
    code.extend_from_slice(&[0x363C, POINTER_MIN_VSTART]); // move.w #min,d3
    let after = code.len();
    patch_short_branch(&mut code, clamp, after);
    code.extend_from_slice(&[0x0C43, POINTER_MAX_VSTART]); // cmp.w #max,d3
    let clamp = code.len();
    code.push(0x6F00); // ble.s +
    code.extend_from_slice(&[0x363C, POINTER_MAX_VSTART]); // move.w #max,d3
    let after = code.len();
    patch_short_branch(&mut code, clamp, after);

    // Rebuild sprite 0's control words in chip RAM. SPRxPOS carries
    // VSTART in bits 15-8 and HSTART bits 8-1 in bits 7-0; SPRxCTL
    // carries VSTOP in bits 15-8 and HSTART bit 0 in bit 0.
    let pos_high = (POINTER_SPRITE_LIST >> 16) as u16;
    let pos_low = POINTER_SPRITE_LIST as u16;
    let ctl_high = ((POINTER_SPRITE_LIST + 2) >> 16) as u16;
    let ctl_low = (POINTER_SPRITE_LIST + 2) as u16;
    code.push(0x3003); // move.w d3,d0
    code.push(0xE148); // lsl.w #8,d0
    code.push(0x3202); // move.w d2,d1
    code.push(0xE249); // lsr.w #1,d1
    code.extend_from_slice(&[0x0241, 0x00FF]); // and.w #$00FF,d1
    code.push(0x8041); // or.w d1,d0
    code.extend_from_slice(&[0x33C0, pos_high, pos_low]); // move.w d0,SPR0POS
    code.push(0x3003); // move.w d3,d0
    code.push(0x5040); // addq.w #8,d0   (VSTOP = VSTART + height)
    code.push(0xE148); // lsl.w #8,d0
    code.push(0x3202); // move.w d2,d1
    code.extend_from_slice(&[0x0241, 0x0001]); // and.w #$0001,d1
    code.push(0x8041); // or.w d1,d0
    code.extend_from_slice(&[0x33C0, ctl_high, ctl_low]); // move.w d0,SPR0CTL

    // bra.w back to the vertical-blank wait. The word displacement
    // keeps the loop free to grow past a short branch's reach.
    let back = code.len();
    code.push(0x6000);
    let disp = (mainloop as i32 - back as i32 - 1) * 2;
    let disp = i16::try_from(disp).expect("loop branch out of range");
    code.push(disp as u16);

    (code, mainloop)
}

/// Write big-endian words into chip RAM directly. Pokes are unaffected
/// by the CPU's boot-time ROM overlay, and Agnus always fetches from
/// chip RAM, so this seeds the DMA lists before the guest runs.
fn poke_chip_words(chip_ram: &mut [u8], addr: u32, words: &[u16]) {
    for (idx, word) in words.iter().enumerate() {
        let at = addr as usize + idx * 2;
        chip_ram[at..at + 2].copy_from_slice(&word.to_be_bytes());
    }
}

/// A test machine running a sprite-0 pointer: a Copper list that reloads
/// SPR0PT every field, sprite 0's DMA list in chip RAM, and a guest
/// program that moves the pointer by the mouse counters in vertical
/// blank. Port 1 is a mouse and port 2 a joystick, as on the stock
/// fixture.
fn pointer_machine() -> (super::App, PointerFixture) {
    let (program, mainloop) = pointer_program();
    let mut app = test_app_with_audio_cpu_and_program(
        Box::new(NullSink),
        crate::config::CpuModel::M68000,
        &program,
    );
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, crate::bus::PortDevice::Joystick);

    // The Copper list: reload SPR0PT for this field, then park. Without
    // it the channel would fetch from wherever the previous field's DMA
    // left the pointer. It also runs a blank one-plane lo-res playfield
    // in the standard display window -- Denise only shows sprites on
    // lines bitplane DMA has opened the display on -- and paints the
    // pointer (sprite colour 17) white on black, so a capture shows it.
    let copper_list = [
        0x0120, // MOVE SPR0PTH
        (POINTER_SPRITE_LIST >> 16) as u16,
        0x0122, // MOVE SPR0PTL
        POINTER_SPRITE_LIST as u16,
        0x008E, // MOVE DIWSTRT
        0x2C81,
        0x0090, // MOVE DIWSTOP
        0x2CC1,
        0x0092, // MOVE DDFSTRT
        0x0038,
        0x0094, // MOVE DDFSTOP
        0x00D0,
        0x0100, // MOVE BPLCON0: one plane, colour
        0x1200,
        0x0108, // MOVE BPL1MOD
        0x0000,
        0x00E0, // MOVE BPL1PTH
        (POINTER_PLAYFIELD >> 16) as u16,
        0x00E2, // MOVE BPL1PTL
        POINTER_PLAYFIELD as u16,
        0x0096, // MOVE DMACON: SET|BPLEN
        0x8100,
        0x0180, // MOVE COLOR00
        0x0000,
        0x01A2, // MOVE COLOR17
        0x0FFF,
        0xFFFF, // WAIT for a beam position that never comes: end of list
        0xFFFE,
    ];
    let mut sprite_list = vec![
        (POINTER_START_VSTART << 8) | ((POINTER_START_HSTART >> 1) & 0x00FF),
        ((POINTER_START_VSTART + POINTER_SPRITE_LINES) << 8) | (POINTER_START_HSTART & 1),
    ];
    for _ in 0..POINTER_SPRITE_LINES {
        sprite_list.push(0xFFFF); // SPRxDATA: a solid run of colour 1
        sprite_list.push(0x0000); // SPRxDATB
    }
    // The null control word an armed channel fetches on its VSTOP line:
    // VSTART and VSTOP of 0 leave it disabled for the rest of the field.
    sprite_list.push(0x0000);
    sprite_list.push(0x0000);

    let chip_ram = &mut app.emu.bus_mut().mem.chip_ram;
    poke_chip_words(chip_ram, POINTER_COPPER_LIST, &copper_list);
    poke_chip_words(chip_ram, POINTER_SPRITE_LIST, &sprite_list);

    let fixture = PointerFixture {
        mainloop_pc: crate::memory::ROM_BASE as u32 + 8 + 2 * mainloop as u32,
        sprite_list: POINTER_SPRITE_LIST,
    };
    (app, fixture)
}

/// Advance the machine by `fields` complete emulated fields.
/// `Emulator::step_frame` spends a fixed instruction budget rather than
/// running to a beam wrap, so a guest whose instructions are cheaper than
/// the pacing average covers less than a field per call. Anything timed
/// against the beam counts fields off Agnus instead.
fn step_fields(app: &mut super::App, fields: u64) {
    let target = app.emu.bus().emulated_frames() + fields;
    while app.emu.bus().emulated_frames() < target {
        app.emu.step_frame().expect("the pointer machine runs");
    }
}

/// Run the fixture until the hardware is painting sprite 0, and report
/// where, in rendered-field coordinates (the control protocol's servo
/// works in these; the scripted one in screenshot pixels).
fn settle_pointer_machine(app: &mut super::App) -> (i32, i32) {
    step_fields(app, POINTER_SETTLE_FIELDS);
    crate::pointer::pointer_position(app.emu.bus())
        .expect("the fixture's Copper list re-arms sprite 0 every field")
}

/// Sprite 0's origin on the last completed field, in rendered-field
/// coordinates (the control protocol's `capture.screenshot`).
fn pointer_origin(app: &super::App) -> (i32, i32) {
    crate::pointer::pointer_position(app.emu.bus()).expect("sprite 0 is being drawn")
}

/// One pass of the headless frame loop: a `step_frame` quantum, that
/// quantum's presentation, then the scheduled-input pass.
fn frame_loop_pass(app: &mut super::App) {
    app.emu.step_frame().expect("the pointer machine runs");
    app.render_emulated_frame_if_needed();
    app.fire_scheduled_events();
}

/// Present the last completed field, so a screenshot shows it.
fn present_pointer_frame(app: &mut super::App) {
    app.finish_render_for_current_frame();
    assert!(
        app.present_placement.is_some(),
        "the field has been presented"
    );
}

/// Sprite 0's origin in the pixels of a `--screenshot-after` capture of
/// the presented frame: what `--mouse-to-after` steers.
fn pointer_in_screenshot(app: &super::App) -> (i32, i32) {
    app.capture_field_map()
        .expect("a frame has been presented")
        .capture_point(pointer_origin(app))
        .expect("the capture shows the field")
}

/// The top-left of the white pointer in a scheduled capture of the
/// presented frame, found by looking at the picture. The TV glass blends
/// neighbouring columns, so a pixel counts as pointer when it is more
/// white than black -- the column whose nearer tap is the sprite.
fn pointer_drawn_in_screenshot(app: &super::App) -> (i32, i32) {
    let image = app.capture_present_image();
    let width = image.width as usize;
    let lit: Vec<usize> = image
        .pixels
        .iter()
        .enumerate()
        .filter(|(_, px)| ((**px >> 8) & 0xFF) >= 0x80)
        .map(|(i, _)| i)
        .collect();
    let x = lit.iter().map(|i| i % width).min();
    let y = lit.iter().map(|i| i / width).min();
    let (Some(x), Some(y)) = (x, y) else {
        panic!("the capture shows no pointer");
    };
    (x as i32, y as i32)
}

/// The screenshot framings the pointer tests run under: the whole field,
/// the TV aperture (the default), and the aperture nudged by the H/V
/// centre controls.
fn screenshot_framings() -> [crate::video::present_common::ScreenshotFraming; 3] {
    use crate::config::{Overscan, TvCentre};
    use crate::video::present_common::ScreenshotFraming;
    [
        ScreenshotFraming {
            overscan: Overscan::Full,
            tv_centre: TvCentre::default(),
        },
        ScreenshotFraming {
            overscan: Overscan::Tv,
            tv_centre: TvCentre::default(),
        },
        ScreenshotFraming {
            overscan: Overscan::Tv,
            tv_centre: TvCentre { h: 3, v: -2 },
        },
    ]
}

/// Present under `framing`, as the window would after the user (or the
/// config) chose it.
fn apply_screenshot_framing(
    app: &mut super::App,
    framing: crate::video::present_common::ScreenshotFraming,
) {
    app.apply_overscan(framing.overscan);
    app.tv_centre = framing.tv_centre;
    app.refresh_tv_centre();
    present_pointer_frame(app);
}

#[test]
fn the_pointer_servo_sees_the_pointer_where_a_screenshot_shows_it() {
    // `--mouse-to-after` targets are read off `--screenshot-after`
    // captures, which frame the rendered field through the TV aperture:
    // rows doubled and cropped, columns resampled onto the glass. The
    // servo's observation has to come through that same framing, or it
    // steers somewhere other than where the picture says.
    for framing in screenshot_framings() {
        let (mut app, _fixture) = pointer_machine();
        settle_pointer_machine(&mut app);
        apply_screenshot_framing(&mut app, framing);
        // Moves that keep the pointer inside the display window: Denise
        // clips sprites to it, so a pointer left of DIWSTRT draws nothing.
        for (dx, dy) in [(0, 0), (37, 21), (-20, 45), (100, -30)] {
            app.emu.bus_mut().input.add_mouse_delta(0, dx, dy);
            step_fields(&mut app, POINTER_RESPONSE_FIELDS);
            present_pointer_frame(&mut app);
            assert_eq!(
                pointer_in_screenshot(&app),
                pointer_drawn_in_screenshot(&app),
                "{framing:?}, rendered-field origin {:?}",
                pointer_origin(&app)
            );
            // And back: the screenshot pixel names the field pixel it shows.
            let map = app.capture_field_map().unwrap();
            let (x, y) = pointer_in_screenshot(&app);
            assert_eq!(
                map.field_point(x, y),
                Some(pointer_origin(&app)),
                "{framing:?}"
            );
        }
    }
}

#[test]
fn a_window_without_a_presentation_pipeline_frames_the_screenshot_the_same_way() {
    // The headless control server records light-pen lines in screenshot
    // pixels without presenting anything; its framing, decided from the
    // field and the configured settings, must match the window's.
    for framing in screenshot_framings() {
        let (mut app, _fixture) = pointer_machine();
        settle_pointer_machine(&mut app);
        apply_screenshot_framing(&mut app, framing);
        assert_eq!(
            crate::video::present_common::CaptureFieldMap::for_bus(app.emu.bus(), framing),
            app.capture_field_map(),
            "{framing:?}"
        );
    }
}

#[test]
fn sprite_pointer_fixture_redraws_each_frame_via_copper_pointer_rewrite() {
    let (mut app, fixture) = pointer_machine();
    let origin = settle_pointer_machine(&mut app);

    // Agnus does not reload SPRxPT at vertical blank, so a channel whose
    // pointer is not rewritten walks off the end of its list after one
    // field and goes dark. Thirty further fields is far past that: what
    // keeps the pointer alive is the Copper list's per-field reload.
    step_fields(&mut app, 30);
    assert_eq!(
        pointer_origin(&app),
        origin,
        "an idle mouse leaves the pointer where it was"
    );

    // Ten quadrature counts right and six down. A count is one
    // comparator unit here: HSTART counts lo-res pixels, which are two
    // columns of the presented canvas, and VSTART counts scan lines.
    app.emu.bus_mut().input.add_mouse_delta(0, 10, 6);
    step_fields(&mut app, POINTER_RESPONSE_FIELDS);
    assert_eq!(
        pointer_origin(&app),
        (origin.0 + 20, origin.1 + 6),
        "one count is one lo-res pixel across and one line down"
    );

    // And it moved by rewriting the DMA control words, which is the only
    // way a sprite's position can change: SPRxPOS/SPRxCTL are re-fetched
    // from chip RAM every field.
    let hstart = POINTER_START_HSTART + 10;
    let vstart = POINTER_START_VSTART + 6;
    let chip_ram = &app.emu.bus().mem.chip_ram;
    let at = fixture.sprite_list as usize;
    let pos = u16::from_be_bytes([chip_ram[at], chip_ram[at + 1]]);
    let ctl = u16::from_be_bytes([chip_ram[at + 2], chip_ram[at + 3]]);
    assert_eq!(pos, (vstart << 8) | ((hstart >> 1) & 0x00FF), "SPR0POS");
    assert_eq!(
        ctl,
        ((vstart + POINTER_SPRITE_LINES) << 8) | (hstart & 1),
        "SPR0CTL"
    );

    // The loop address the fixture advertises really is the per-field
    // update loop, so a breakpoint planted there stops the machine.
    app.emu
        .machine
        .ui_set_breakpoint(fixture.mainloop_pc, None, 0);
    app.emu.step_frame().expect("the pointer machine runs");
    assert!(
        app.emu.machine.ui_debug_stop_pending(),
        "the guest reaches mainloop_pc every field"
    );
}

#[test]
fn scripted_mouse_deltas_defer_to_a_steering_pointer_servo() {
    let (mut app, _fixture) = pointer_machine();
    settle_pointer_machine(&mut app);
    present_pointer_frame(&mut app);
    let (x0, y0) = pointer_in_screenshot(&app);

    // A --mouse-to-after target and a --mouse-after delta both due now.
    // The servo measures the pointer's response to its own counts to
    // learn the guest's acceleration, so the delta has to be held back
    // until it finishes. The target is far enough out that the servo's
    // per-field count limit makes it several corrections' work, so the
    // deferral is observed over several fields rather than one.
    let target = (x0 + 400, y0 + 24);
    app.arm_scripted_pointer_target(0.0, target.0, target.1, 0);
    app.auto_mouse.push((0.0, 20, 0, 0));

    let mut corrections = 0;
    loop {
        // The servo has to see what its previous delta did before
        // choosing the next, so the scheduled-event pass runs at the
        // fixture's response cadence, on a presented frame as the frame
        // loop runs it.
        step_fields(&mut app, POINTER_RESPONSE_FIELDS);
        present_pointer_frame(&mut app);
        app.fire_scheduled_events();
        if !app.scripted_pointer_target_active() {
            break;
        }
        assert!(
            !app.auto_mouse.is_empty(),
            "a scripted delta must stay queued while the servo is steering"
        );
        corrections += 1;
        assert!(
            corrections < crate::pointer::DEFAULT_MAX_FRAMES,
            "the servo should finish inside its own frame budget"
        );
    }
    assert!(
        corrections > 1,
        "the deferral should have been exercised over several corrections"
    );

    // The servo arrived rather than being knocked off course, and the
    // pass it finished on released the deltas again.
    let arrived = pointer_in_screenshot(&app);
    assert!(
        (arrived.0 - target.0).abs() <= crate::pointer::DEFAULT_TOLERANCE
            && (arrived.1 - target.1).abs() <= crate::pointer::DEFAULT_TOLERANCE,
        "servo stopped at {arrived:?}, wanted {target:?}"
    );
    assert!(
        app.auto_mouse.is_empty(),
        "the delta is released on the field the servo finishes"
    );

    // The held-back delta then lands intact: 20 counts is 20 lo-res
    // pixels, 40 columns of the rendered field.
    let arrived = pointer_origin(&app);
    step_fields(&mut app, POINTER_RESPONSE_FIELDS);
    assert_eq!(
        pointer_origin(&app),
        (arrived.0 + 40, arrived.1),
        "the deferred delta is applied, not dropped"
    );
}

/// A scripted pointer target driven the way the headless frame loop
/// drives it: one `step_frame` quantum, its presentation, then the
/// scheduled-input pass. A quantum is an instruction budget rather than a
/// field, so the servo is polled more or less often than once per field,
/// and the guest only samples the counters at its next vertical blank --
/// counts injected part-way through a field reach the display in the
/// field after it. Reading that latency as a pointer that refused to move
/// made the servo stack a second delta into the same field (wrapping the
/// 8-bit counter) and give up after a couple of fields. The target is a
/// screenshot pixel, under each framing a screenshot can have.
#[test]
fn scripted_pointer_target_converges_at_the_frame_loop_cadence() {
    for framing in screenshot_framings() {
        let (mut app, _fixture) = pointer_machine();
        settle_pointer_machine(&mut app);
        apply_screenshot_framing(&mut app, framing);
        let (x0, y0) = pointer_in_screenshot(&app);
        let target = (x0 + 300, y0 + 40);
        app.arm_scripted_pointer_target(0.0, target.0, target.1, 0);

        let start = app.emu.bus().emulated_frames();
        loop {
            frame_loop_pass(&mut app);
            if !app.scripted_pointer_target_active() {
                break;
            }
            assert!(
                app.emu.bus().emulated_frames() - start
                    <= u64::from(crate::pointer::DEFAULT_MAX_FRAMES),
                "{framing:?}: the servo should finish inside its own frame budget"
            );
        }
        present_pointer_frame(&mut app);
        let arrived = pointer_in_screenshot(&app);
        assert!(
            (arrived.0 - target.0).abs() <= crate::pointer::DEFAULT_TOLERANCE
                && (arrived.1 - target.1).abs() <= crate::pointer::DEFAULT_TOLERANCE,
            "{framing:?}: servo stopped at {arrived:?}, wanted {target:?}"
        );
        // Where the picture shows it, not only where the map says.
        assert_eq!(pointer_drawn_in_screenshot(&app), arrived, "{framing:?}");
    }
}

#[test]
fn a_scheduled_pen_position_is_a_screenshot_pixel() {
    for framing in screenshot_framings() {
        let (mut app, _fixture) = pointer_machine();
        app.emu
            .bus_mut()
            .input
            .set_port_device(1, crate::bus::PortDevice::LightPen);
        settle_pointer_machine(&mut app);
        apply_screenshot_framing(&mut app, framing);
        let map = app.capture_field_map().expect("a frame has been presented");
        app.auto_pens.push((0.0, 200, 150, None));
        app.fire_scheduled_events();
        let held = app.emu.bus().input.light_pen.position;
        assert!(held.is_some(), "{framing:?}: the pixel shows the field");
        assert_eq!(held, map.field_point(200, 150), "{framing:?}");
        // A negative coordinate lifts the pen off the glass.
        app.auto_pens.push((0.0, -1, -1, None));
        app.fire_scheduled_events();
        assert_eq!(app.emu.bus().input.light_pen.position, None);
    }
}

#[test]
fn a_window_without_a_presentation_pipeline_settles_smart_centring_the_same_way() {
    // Smart framing trims the glass toward an off-centre playfield once
    // its envelope has held for the latch's settling window. The headless
    // control server presents nothing, so it settles the trim on the one
    // field it renders; on a steady display that is the window's trim.
    use crate::config::{Overscan, TvCentre};
    use crate::video::present_common::{CaptureFieldMap, ScreenshotFraming};
    let (mut app, _fixture) = pointer_machine();
    // Move the playfield 16 lo-res pixels right of the standard window:
    // the fixture's Copper list rewrites DIWSTRT, DIWSTOP, DDFSTRT and
    // DDFSTOP (its words 5, 7, 9 and 11) every field.
    let chip_ram = &mut app.emu.bus_mut().mem.chip_ram;
    poke_chip_words(chip_ram, POINTER_COPPER_LIST + 10, &[0x2C91]);
    poke_chip_words(chip_ram, POINTER_COPPER_LIST + 14, &[0x2CD1]);
    poke_chip_words(chip_ram, POINTER_COPPER_LIST + 18, &[0x0040]);
    poke_chip_words(chip_ram, POINTER_COPPER_LIST + 22, &[0x00D8]);
    settle_pointer_machine(&mut app);
    let framing = ScreenshotFraming {
        overscan: Overscan::Smart,
        tv_centre: TvCentre::default(),
    };
    apply_screenshot_framing(&mut app, framing);
    // The window advances its latch once per presented field.
    for _ in 0..30 {
        step_fields(&mut app, 1);
        present_pointer_frame(&mut app);
    }
    assert_ne!(
        app.present_tv_centre,
        TvCentre::default(),
        "the off-centre playfield earns an automatic trim"
    );
    assert_eq!(
        CaptureFieldMap::for_bus(app.emu.bus(), framing),
        app.capture_field_map()
    );
}

#[test]
fn deferred_pen_events_apply_in_time_order() {
    // Positions wait for a presented frame; a lift must wait with them,
    // or a later lift would overtake an earlier placement and leave the
    // pen down. Several due at once apply in time order whatever order
    // they were scheduled in.
    let (mut app, _fixture) = pointer_machine();
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, crate::bus::PortDevice::LightPen);
    app.auto_pens.push((0.0, 200, 150, None));
    app.auto_pens.push((0.0, -1, -1, None));
    app.auto_pens.push((0.02, 120, 100, None));
    app.auto_pens.push((0.01, -1, -1, None));
    app.fire_scheduled_events();
    assert_eq!(app.auto_pens.len(), 4, "everything waits for a frame");
    settle_pointer_machine(&mut app);
    present_pointer_frame(&mut app);
    app.fire_scheduled_events();
    assert!(app.auto_pens.is_empty());
    let last = app.capture_field_map().unwrap().field_point(120, 100);
    assert!(last.is_some());
    assert_eq!(
        app.emu.bus().input.light_pen.position,
        last,
        "the latest event, the placement at 0.02 s, wins"
    );
}

#[test]
fn a_scheduled_pen_position_waits_for_a_presented_frame() {
    // A screenshot pixel means nothing before there is a screenshot; the
    // position is held, not dropped or applied in the wrong space.
    let (mut app, _fixture) = pointer_machine();
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, crate::bus::PortDevice::LightPen);
    app.auto_pens.push((0.0, 200, 150, None));
    app.fire_scheduled_events();
    assert_eq!(app.auto_pens.len(), 1, "held until a frame is presented");
    assert_eq!(app.emu.bus().input.light_pen.position, None);
    settle_pointer_machine(&mut app);
    present_pointer_frame(&mut app);
    app.fire_scheduled_events();
    assert!(app.auto_pens.is_empty());
    assert!(app.emu.bus().input.light_pen.position.is_some());
}

#[test]
fn recorded_pen_lines_name_screenshot_pixels() {
    let (mut app, _fixture) = pointer_machine();
    app.emu
        .bus_mut()
        .input
        .set_port_device(1, crate::bus::PortDevice::LightPen);
    settle_pointer_machine(&mut app);
    apply_screenshot_framing(&mut app, screenshot_framings()[1]);
    app.input_recorder = Some(crate::inputrec::InputRecorder::new(
        app.emu.bus().emulated_seconds(),
    ));
    app.fire_scheduled_events();
    let field = (300, 120);
    app.emu.bus_mut().input.set_light_pen_position(Some(field));
    app.fire_scheduled_events();
    let (x, y) = app
        .capture_field_map()
        .unwrap()
        .capture_point(field)
        .unwrap();
    let script = app.input_recorder.take().unwrap().finish();
    assert!(
        script.contains(&format!(" {x} {y} 2\n")),
        "pen at field {field:?} should record as screenshot ({x}, {y}): {script}"
    );
    // Replayed, that line puts the pen back on the same field pixel.
    assert_eq!(
        app.capture_field_map().unwrap().field_point(x, y),
        Some(field)
    );
}

/// The CCP `input.mouse_to` loop at its own cadence (one `step_frame` per
/// step) against the same vertical-blank-sampling guest.
#[cfg(feature = "control")]
#[test]
fn ccp_pointer_servo_converges_on_a_guest_that_answers_in_vertical_blank() {
    let (mut app, _fixture) = pointer_machine();
    let (x0, y0) = settle_pointer_machine(&mut app);
    let target = (x0 + 200, y0 - 20);

    let reply = crate::control::exec::mouse_to(
        &mut app.emu,
        0,
        target,
        crate::pointer::DEFAULT_TOLERANCE,
        crate::pointer::DEFAULT_MAX_FRAMES,
        |emu, action| {
            if let crate::control::session::InputAction::MouseMove { port, dx, dy } = action {
                emu.bus_mut().input.add_mouse_delta(port as usize, dx, dy);
            }
        },
    )
    .unwrap_or_else(|err| panic!("the servo should converge: {}", err.message));
    let landed = (
        reply["x"].as_i64().expect("x") as i32,
        reply["y"].as_i64().expect("y") as i32,
    );
    assert!(
        (landed.0 - target.0).abs() <= crate::pointer::DEFAULT_TOLERANCE
            && (landed.1 - target.1).abs() <= crate::pointer::DEFAULT_TOLERANCE,
        "servo reported {landed:?}, wanted {target:?}"
    );
    assert_eq!(
        pointer_origin(&app),
        landed,
        "the reply is where the hardware is drawing the pointer"
    );
}

/// The CCP `input.mouse_to` servo steps frames itself, and `step_frame`
/// reports success even when it ended early on a breakpoint. Without the
/// check under test the servo would keep stepping and swallow the stop.
#[cfg(feature = "control")]
#[test]
fn pointer_servo_yields_to_a_pending_debugger_stop() {
    let (mut app, fixture) = pointer_machine();
    let (x0, y0) = settle_pointer_machine(&mut app);
    app.emu
        .machine
        .ui_set_breakpoint(fixture.mainloop_pc, None, 0);

    let err = crate::control::exec::mouse_to(
        &mut app.emu,
        0,
        (x0 + 200, y0),
        crate::pointer::DEFAULT_TOLERANCE,
        crate::pointer::DEFAULT_MAX_FRAMES,
        |emu, action| {
            if let crate::control::session::InputAction::MouseMove { port, dx, dy } = action {
                emu.bus_mut().input.add_mouse_delta(port as usize, dx, dy);
            }
        },
    )
    .expect_err("the breakpoint must interrupt the servo");
    assert!(
        err.message
            .contains("debugger stop interrupted the pointer servo"),
        "{}",
        err.message
    );

    // The stop was left pending, so the window's normal path still
    // surfaces it: yielding must not consume the hit.
    assert!(
        app.surface_debug_stop(),
        "the interrupted servo must leave the stop for the normal path"
    );
    assert!(app.paused, "surfacing a debugger stop pauses the machine");
}

#[test]
fn mouse_sensitivity_factor_hits_the_anchors_and_is_monotonic() {
    use super::mouse_sensitivity_factor as f;
    // 0 quarter speed, 50 exactly 1:1 (today's speed), 100 quadruple.
    assert!((f(0) - 0.25).abs() < 1e-9);
    assert!((f(50) - 1.0).abs() < 1e-9);
    assert!((f(100) - 4.0).abs() < 1e-9);
    assert!(f(25) < f(50) && f(50) < f(75));
    // Out-of-range clamps to 100.
    assert!((f(200) - 4.0).abs() < 1e-9);
}

#[test]
fn launcher_panel_edits_machine_setup() {
    use crate::config::MachineModel;
    use crate::video::launcher::{LauncherField, LauncherTab};

    let mut app = test_app();
    app.open_launcher();
    assert!(matches!(app.ui.panel, Some(Panel::Launcher(_))));

    // Pick a machine, switch tabs, and flip a toggle through the same
    // control dispatch the mouse uses.
    app.activate_ui_control(UiControl::LauncherModel(MachineModel::A1200));
    app.activate_ui_control(UiControl::LauncherTab(LauncherTab::Cpu));
    app.activate_ui_control(UiControl::LauncherCycle {
        field: LauncherField::Fpu,
        forward: true,
    });

    let state = match &app.ui.panel {
        Some(Panel::Launcher(state)) => state,
        _ => panic!("launcher closed unexpectedly"),
    };
    assert_eq!(state.setup.model(), Some(MachineModel::A1200));
    assert_eq!(state.tab, LauncherTab::Cpu);
    // The A1200's profile defaults (AGA, EC020, 2M chip) plus the FPU we
    // toggled on are what a save would emit.
    let raw = state.setup.to_raw();
    assert_eq!(raw.machine.profile.as_deref(), Some("A1200"));
    assert_eq!(raw.cpu.fpu, Some(true));
    assert!(state.setup.build_config().is_ok());
}

/// A value the commit refuses keeps the focus AND blocks the click that
/// interrupted the typing: cycling the serial mode away would hide the very
/// box being fixed, and Save/Run would quietly act on the previous value.
#[cfg(feature = "midi")]
#[test]
fn a_rejected_serial_address_blocks_the_control_it_interrupted() {
    use crate::config::SerialMode;
    use crate::video::launcher::{EditTarget, LauncherField};

    let mut app = test_app();
    app.open_launcher();
    // Dial the serial port out and type a port no run can take.
    match app.ui.panel.as_mut() {
        Some(Panel::Launcher(state)) => {
            while state.setup.serial_mode() != SerialMode::TcpConnect {
                state.setup.cycle(LauncherField::SerialMode, true);
            }
            state.begin_edit_serial_addr(LauncherField::SerialConnect, true);
            state.edit_push('0');
        }
        _ => panic!("launcher did not open"),
    }
    // The mode-cycle click commits the box first; the refusal wins.
    app.activate_ui_control(UiControl::LauncherCycle {
        field: LauncherField::SerialMode,
        forward: true,
    });
    match &app.ui.panel {
        Some(Panel::Launcher(state)) => {
            assert_eq!(state.setup.serial_mode(), SerialMode::TcpConnect);
            assert_eq!(
                state.editing(),
                Some(EditTarget::SerialPort(LauncherField::SerialConnect))
            );
            assert!(state.status.is_some(), "the rejection is explained");
        }
        _ => panic!("launcher closed unexpectedly"),
    }
}

#[test]
fn auto_launch_runs_only_when_the_config_asks() {
    use crate::video::launcher::LauncherField;

    // Off (the default): opening the launcher and asking leaves it open,
    // exactly as today.
    let mut app = test_app();
    app.powered_on = false;
    app.open_launcher();
    app.auto_launch_if_asked();
    assert!(
        matches!(&app.ui.panel, Some(Panel::Launcher(_))),
        "an ordinary config must still show the configuration screen"
    );
    assert!(!app.powered_on);

    // On: the ask runs the machine at once. The test machine's config
    // fails validation the same way a bad Run click would, which is the
    // observable half we can assert headlessly: the run was *attempted*
    // (an error status appears) rather than the screen simply sitting.
    let mut app = test_app();
    app.powered_on = false;
    app.open_launcher();
    if let Some(Panel::Launcher(state)) = app.ui.panel.as_mut() {
        state.setup.cycle(LauncherField::AutoLaunch, true);
        state
            .setup
            .set_path(LauncherField::Df0Image, PathBuf::from("/no/such/disk.adf"));
    }
    app.auto_launch_if_asked();
    if let Some(Panel::Launcher(state)) = &app.ui.panel {
        assert!(
            state.status.as_ref().is_some(),
            "auto_launch should have attempted the run"
        );
    }
    assert!(
        !app.run_honors_power_on,
        "the one-shot intent must not leak into a later manual Run"
    );
}

#[test]
fn automatic_run_retains_window_modes_and_host_monitor_before_window_creation() {
    // Auto-launch replaces the placeholder before resumed creates a host
    // window. Both mode fields must describe that new configuration.
    for (fullscreen, maximized) in [(false, true), (true, false), (true, true), (false, false)] {
        let mut raw = crate::config::RawConfig::default();
        raw.display.full_screen = Some(fullscreen);
        raw.display.maximized = Some(maximized);
        raw.display.window_scale = Some(2.0);
        raw.display.monitor = Some("2".into());
        let cfg = crate::config::Config::try_from(raw.clone()).expect("config");
        let mut app = test_app();
        app.run_honors_power_on = true;
        let emu = test_emulator(Box::new(NullSink), crate::config::CpuModel::M68000, &[]);
        app.run_machine(emu, &cfg, raw);
        assert!(app.render.is_none());
        assert_eq!(app.start_fullscreen, fullscreen);
        assert_eq!(app.start_maximized, maximized && !fullscreen);
        assert_eq!(app.host_monitor, crate::config::HostMonitor::Index(2));
        assert_eq!(app.window_scale, 2.0);
    }
}

#[test]
fn running_a_new_window_scale_in_debug_defers_canvas_sizing() {
    let mut raw = crate::config::RawConfig::default();
    raw.display.window_scale = Some(2.0);
    let cfg = crate::config::Config::try_from(raw.clone()).expect("config");
    let mut app = test_app();
    app.enter_debug_workspace();
    let emu = test_emulator(Box::new(NullSink), crate::config::CpuModel::M68000, &[]);
    app.run_machine(emu, &cfg, raw);
    assert!(app.debug_layout_active, "Run must keep the workspace open");
    assert_eq!(app.window_scale, 2.0);
    assert_eq!(app.pending_canvas_follow, Some(super::CanvasFollow::Snap));
    app.resync_surface_size();
    assert_eq!(app.pending_canvas_follow, Some(super::CanvasFollow::Snap));
    app.leave_debug_workspace();
    assert!(!app.debug_layout_active);
    // The deferred request survives until a host window is available in Play.
    assert_eq!(app.pending_canvas_follow, Some(super::CanvasFollow::Snap));
}

#[test]
fn an_automatic_run_keeps_the_configured_power_state() {
    // Exercised at run_machine, below the staging that needs a live audio
    // device (which CI has none of): the launcher's two automatic paths
    // set `run_honors_power_on` around launcher_run, and run_machine is
    // where the flag lands.
    let mut raw = crate::config::RawConfig::default();
    raw.emulation.power_on = Some(false);
    raw.emulation.warp_boot = Some(true);
    let cfg = crate::config::Config::try_from(raw.clone()).expect("config");

    // An automatic run keeps power_on = false: the machine sits at the
    // test screen -- the state a command-line start of the same file gives
    // -- with the warp-boot gate armed for the power button, not engaged.
    let mut app = test_app();
    let emu = test_emulator(Box::new(NullSink), crate::config::CpuModel::M68000, &[]);
    app.run_honors_power_on = true;
    app.run_machine(emu, &cfg, raw.clone());
    assert!(!app.powered_on, "power_on = false was overridden");
    let gate = app.warp_boot.as_ref().expect("warp-boot gate constructed");
    assert!(
        !gate.engaged,
        "the gate belongs to the first power-on, not to a powered-off machine"
    );

    // The manual Run button keeps its meaning: pressing it IS the power-on,
    // and the gate engages with the machine it starts.
    let mut app = test_app();
    let emu = test_emulator(Box::new(NullSink), crate::config::CpuModel::M68000, &[]);
    app.run_machine(emu, &cfg, raw);
    assert!(app.powered_on, "the Run button powers on regardless");
    assert!(app.warp_boot.as_ref().is_some_and(|g| g.engaged));
}

#[test]
fn launcher_run_keeps_panel_open_on_error() {
    use crate::video::launcher::LauncherField;

    let mut app = test_app();
    app.powered_on = false;
    app.open_launcher();
    // A floppy image that does not exist fails config validation.
    if let Some(Panel::Launcher(state)) = app.ui.panel.as_mut() {
        state
            .setup
            .set_path(LauncherField::Df0Image, PathBuf::from("/no/such/disk.adf"));
    }
    app.launcher_run();
    match &app.ui.panel {
        Some(Panel::Launcher(state)) => assert!(
            state
                .status
                .as_ref()
                .is_some_and(|s| s.kind == crate::video::launcher::StatusKind::Error),
            "expected an error status to keep the user in the launcher"
        ),
        _ => panic!("launcher should stay open on a validation error"),
    }
    assert!(
        !app.powered_on,
        "a failed Run must not power the machine on"
    );
}

#[test]
fn state_load_closes_launcher_and_powers_restored_machine() {
    let path = std::env::temp_dir().join(format!(
        "copperline-launcher-state-load-{}.clstate",
        std::process::id()
    ));
    let mut app = test_app();
    app.emu.save_state(&path).expect("save test state");

    app.power_off();
    let parked_present = app.present_fb.clone();
    app.open_launcher();
    app.about_machine_lines = vec![crate::config::ABOUT_PLACEHOLDER_LINE.to_string()];
    assert!(matches!(app.ui.panel, Some(Panel::Launcher(_))));
    assert_eq!(app.base_window_title(), super::window_title());

    assert!(app.load_state_from_path(&path));
    assert!(app.ui.panel.is_none(), "state load should dismiss launcher");
    assert!(app.powered_on);
    assert!(app.base_window_title().contains("A500"));
    assert!(app.base_window_title().contains("ROM"));
    assert_ne!(app.base_window_title(), super::window_title());
    assert!(!app.cpu_halted);
    assert!(
        app.present_fb == parked_present,
        "load itself should not invent a rendered frame"
    );

    for _ in 0..3 {
        app.emu.step_frame().expect("step restored frame");
        if app.finish_render_for_current_frame() {
            break;
        }
    }
    assert_ne!(
        app.present_fb, parked_present,
        "restored machine should render over the parked test screen"
    );

    let _ = std::fs::remove_file(&path);
}

struct SuspensionSink {
    states: Rc<RefCell<Vec<bool>>>,
}

impl AudioSink for SuspensionSink {
    fn push(&mut self, _left: f32, _right: f32) {}

    fn flush(&mut self) {}

    fn set_live_output_suspended(&mut self, suspended: bool) {
        self.states.borrow_mut().push(suspended);
    }
}

#[test]
fn host_pause_states_suspend_live_audio_output() {
    let states = Rc::new(RefCell::new(Vec::new()));
    let mut app = test_app_with_audio(Box::new(SuspensionSink {
        states: Rc::clone(&states),
    }));

    app.toggle_pause();
    assert_eq!(states.borrow().last(), Some(&true));
    app.toggle_pause();
    assert_eq!(states.borrow().last(), Some(&false));

    app.power_off();
    assert_eq!(states.borrow().last(), Some(&true));
    app.toggle_power();
    assert_eq!(states.borrow().last(), Some(&false));

    app.open_debugger();
    assert_eq!(states.borrow().last(), Some(&true));
    app.debugger_toggle_run();
    assert_eq!(states.borrow().last(), Some(&false));
}

#[test]
fn host_io_audio_suspension_restores_current_run_state() {
    let states = Rc::new(RefCell::new(Vec::new()));
    let mut app = test_app_with_audio(Box::new(SuspensionSink {
        states: Rc::clone(&states),
    }));

    app.suspend_live_audio_for_host_io();
    app.finish_host_io_pause();
    assert_eq!(states.borrow().as_slice(), &[true, false]);

    app.toggle_pause();
    app.suspend_live_audio_for_host_io();
    app.finish_host_io_pause();
    assert_eq!(states.borrow().last(), Some(&true));
}

/// A picker sheet's mute has to outlive every later synchronisation, not
/// just be set once: a control client or a debugger changing the run state
/// while the sheet is up re-reads the predicate, and on a running machine
/// that used to come out as "not suspended" and bring the sink back before
/// the sheet had closed.
#[test]
fn a_picker_sheet_keeps_live_audio_suspended_across_later_synchronisation() {
    let states = Rc::new(RefCell::new(Vec::new()));
    let mut app = test_app_with_audio(Box::new(SuspensionSink {
        states: Rc::clone(&states),
    }));
    app.powered_on = true;
    app.sync_live_audio_suspension();
    assert_eq!(states.borrow().last(), Some(&false));

    let answer = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&answer);
    let picked: super::native_dialog::PickFuture =
        Box::pin(std::future::poll_fn(move |_| {
            match slot.borrow_mut().take() {
                Some(answer) => std::task::Poll::Ready(answer),
                None => std::task::Poll::Pending,
            }
        }));
    app.open_deferred_pick(picked, Box::new(|_, _| {}));
    assert_eq!(states.borrow().last(), Some(&true), "the sheet mutes");

    // What a CCP or GDB run-state change does while the sheet is up.
    app.sync_live_audio_suspension();
    assert_eq!(states.borrow().last(), Some(&true), "and stays muted");
    app.toggle_pause();
    app.toggle_pause();
    assert_eq!(
        states.borrow().last(),
        Some(&true),
        "through a pause and back"
    );

    *answer.borrow_mut() = Some(None);
    app.poll_native_pick();
    assert_eq!(states.borrow().last(), Some(&false), "until it closes");
}

#[test]
fn restoring_over_placeholder_detected_only_for_the_silent_config_screen() {
    // The exact configuration-screen placeholder: powered off, launcher
    // open, NullSink installed (as build_placeholder_machine produces).
    let mut app = test_app();
    app.power_off();
    app.open_launcher();
    assert!(
        app.restoring_over_placeholder(),
        "powered-off launcher with a null sink is the placeholder"
    );

    // A live (non-null) sink behind the launcher is a real running session
    // re-opening the config screen: its audio must not be torn out.
    let states = Rc::new(RefCell::new(Vec::new()));
    let mut live = test_app_with_audio(Box::new(SuspensionSink {
        states: Rc::clone(&states),
    }));
    live.power_off();
    live.open_launcher();
    assert!(
        !live.restoring_over_placeholder(),
        "a real audio sink behind the launcher is not the placeholder"
    );

    // A null sink but powered on, or with no launcher open, is not the
    // pre-boot placeholder either.
    let mut powered = test_app();
    powered.open_launcher();
    assert!(powered.powered_on);
    assert!(!powered.restoring_over_placeholder());

    let mut no_launcher = test_app();
    no_launcher.power_off();
    assert!(no_launcher.ui.panel.is_none());
    assert!(!no_launcher.restoring_over_placeholder());
}

#[test]
fn state_load_over_running_session_keeps_its_live_audio_sink() {
    // Re-opening the config screen over a running machine and loading a
    // state must not replace the live audio sink (the regression guard for
    // the placeholder-upgrade path). Uses a probe sink so no real audio
    // device is touched.
    let path = std::env::temp_dir().join(format!(
        "copperline-running-state-load-{}.clstate",
        std::process::id()
    ));
    let states = Rc::new(RefCell::new(Vec::new()));
    let mut app = test_app_with_audio(Box::new(SuspensionSink {
        states: Rc::clone(&states),
    }));
    app.emu.save_state(&path).expect("save test state");
    app.open_launcher();
    assert!(app.powered_on);
    assert!(!app.restoring_over_placeholder());

    assert!(app.load_state_from_path(&path));

    // The probe sink is still the installed one: a suspension toggle still
    // reaches it. (A replacement CpalSink would have dropped the probe.)
    states.borrow_mut().clear();
    app.suspend_live_audio_for_host_io();
    app.finish_host_io_pause();
    assert_eq!(
        states.borrow().as_slice(),
        &[true, false],
        "live audio sink should survive a state load over a running session"
    );

    let _ = std::fs::remove_file(&path);
}

/// End-to-end recording through the app: start, run emulated frames
/// through the same render/capture path as the event loop, stop, and
/// check the resulting AVI carries the frames and matching audio.
/// COPPERLINE_RECORDER_KEEP=1 keeps the file for playback checks.
#[test]
fn recording_captures_emulated_frames_with_audio() {
    let mut app = test_app();
    let path = std::env::temp_dir().join(format!(
        "copperline-app-recording-{}.avi",
        std::process::id()
    ));
    for warmup_step in 0..4 {
        app.emu.step_frame().expect("step frame");
        let rendered = if app.render_worker.is_some() {
            app.finish_render_for_current_frame()
        } else {
            app.render_emulated_frame_if_needed()
        };
        if rendered {
            break;
        }
        assert!(
            warmup_step < 3,
            "fixture should produce an initial renderable frame"
        );
    }

    app.start_recording_to(path.clone());
    assert!(app.recorder.is_some(), "recorder should be active");

    let frames_to_record = 5;
    let mut rendered_frames = 0;
    let mut step_quanta = 0;
    while rendered_frames < frames_to_record {
        app.emu.step_frame().expect("step frame");
        let previous = app.last_submitted_render_frame;
        app.render_emulated_frame_if_needed();
        if previous != app.last_submitted_render_frame {
            rendered_frames += 1;
        }
        step_quanta += 1;
        assert!(
            step_quanta <= frames_to_record * 2,
            "fixture should keep producing renderable frames"
        );
    }
    app.stop_recording();
    assert!(app.recorder.is_none());
    // Stopping again is a no-op, and Paula's tap is off.
    app.stop_recording();
    assert!(app.emu.bus_mut().paula.take_captured_audio().is_empty());

    let data = std::fs::read(&path).expect("recording file exists");
    if crate::envcfg::flag("COPPERLINE_RECORDER_KEEP") {
        eprintln!("kept {}", path.display());
    } else {
        std::fs::remove_file(&path).unwrap();
    }
    assert_eq!(&data[0..4], b"RIFF");
    assert_eq!(&data[8..12], b"AVI ");
    assert_eq!(&data[112..116], b"ZMBV");
    // avih dwTotalFrames at offset 48 (see recorder::build_header).
    let frames = u32::from_le_bytes(data[48..52].try_into().unwrap());
    assert_eq!(frames, frames_to_record);
    // Audio stream length (samples) at offset 264 should cover the
    // same emulated interval: ~882 mixer samples per PAL frame or
    // ~735 per NTSC frame (the fixture machine's standard).
    let audio_len = u32::from_le_bytes(data[264..268].try_into().unwrap());
    let per_frame = audio_len as f64 / frames_to_record as f64;
    assert!(
        (700.0..=920.0).contains(&per_frame),
        "audio samples per frame {per_frame}"
    );
}

// A scheduler quantum can end before the beam crosses a field boundary.
fn step_to_next_video_frame(app: &mut super::App) {
    let frame = app.emu.bus().emulated_frames();
    for _ in 0..4 {
        app.emu.step_frame().unwrap();
        if app.emu.bus().emulated_frames() != frame {
            return;
        }
    }
    panic!("beam did not advance to the next field");
}

#[test]
fn recording_keeps_moving_frames_in_order_across_render_modes() {
    fn record(path: &std::path::Path, threaded: bool) {
        // JOY0DAT -> COLOR00. The same mouse pulses paint distinct frames.
        let program = [0x33f9, 0x00df, 0xf00a, 0x00df, 0xf180, 0x60f4];
        let mut app = test_app_with_audio_cpu_and_program(
            Box::new(NullSink),
            crate::config::CpuModel::M68000,
            &program,
        );
        app.render_worker = threaded.then(super::RenderWorker::new);
        app.emu
            .bus_mut()
            .input
            .set_port_device(0, crate::bus::PortDevice::Mouse);
        while app.last_rendered_emulated_frame.is_none() {
            app.emu.step_frame().unwrap();
            app.finish_render_for_current_frame();
        }
        assert!(app.start_recording_to(path.to_owned()));
        let initial = app.present_fb_generation;
        for dx in [3, 0, 0, 7, 2, 0, 5, 0] {
            app.emu.bus_mut().input.add_mouse_delta(0, dx, 0);
            if dx != 0 {
                app.emu
                    .bus_mut()
                    .paula
                    .drive_sounds_mut()
                    .step_pulse(0, dx as u8);
            }
            step_to_next_video_frame(&mut app);
            app.render_emulated_frame_if_needed();
        }
        // A framing change can force a repaint of this same guest field.
        app.reset_render_pipeline();
        app.render_emulated_frame_if_needed();
        app.stop_recording();
        assert!(app.present_fb_generation > initial + 1);
    }
    let dir = tempfile::tempdir().unwrap();
    let inline = dir.path().join("inline.avi");
    let threaded = dir.path().join("threaded.avi");
    record(&inline, false);
    record(&threaded, true);
    let reference = std::fs::read(inline).unwrap();
    assert_eq!(u32::from_le_bytes(reference[48..52].try_into().unwrap()), 8);
    // The first MOVI video chunk is followed by this field's PCM.
    let video = reference.windows(4).position(|w| w == b"movi").unwrap() + 4;
    let chunk_len = |at| u32::from_le_bytes(reference[at + 4..at + 8].try_into().unwrap()) as usize;
    let audio = video + 8 + chunk_len(video).next_multiple_of(2);
    assert_eq!(&reference[audio..audio + 4], b"01wb");
    assert!(reference[audio + 8..audio + 8 + chunk_len(audio)]
        .iter()
        .any(|&b| b != 0));
    assert!(
        std::fs::read(threaded).unwrap() == reference,
        "recordings differ"
    );
}

// Interpose a channel so the test controls when the App sees each real
// worker completion, independently of the scheduler on the test host.
fn hold_render_results(
    app: &mut super::App,
) -> (
    std::sync::mpsc::Receiver<super::RenderWorkerResult>,
    std::sync::mpsc::Sender<super::RenderWorkerResult>,
) {
    let mut worker = super::RenderWorker::new();
    let (deliver, results) = std::sync::mpsc::channel();
    let ready = std::mem::replace(&mut worker.result_rx, results);
    app.render_worker = Some(worker);
    (ready, deliver)
}

#[test]
fn recording_retires_stale_jobs_with_their_own_audio() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stale.avi");
    let mut app = test_app();
    step_recorded_frames(&mut app, 0);
    let (ready, deliver) = hold_render_results(&mut app);
    let completed = || {
        ready
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
    };

    // An unrecorded job and the first recorded job have the same guest
    // frame number on either side of a presentation discontinuity.
    step_to_next_video_frame(&mut app);
    app.render_emulated_frame_threaded();
    let unrecorded = completed();
    app.render_generation += 1;
    app.last_submitted_render_frame = None;
    assert!(app.start_recording_to(path.clone()));
    app.render_emulated_frame_threaded();
    let first = completed();
    assert_eq!(unrecorded.emulated_frame, first.emulated_frame);
    deliver.send(unrecorded).unwrap();
    assert!(!app.collect_threaded_render_results(false));
    assert_eq!(app.recording_audio.len(), 1);
    deliver.send(first).unwrap();
    assert!(app.collect_threaded_render_results(false));

    // Discard the next picture after it was submitted for recording.
    // Its PCM belongs to the interval for which the first picture held.
    let mut samples = 0;
    for stale in [true, false] {
        step_to_next_video_frame(&mut app);
        app.render_emulated_frame_threaded();
        let result = completed();
        let interval = app.recording_audio.front().unwrap().samples.len();
        assert!(interval > 0);
        samples += interval;
        if stale {
            app.render_generation += 1;
        }
        deliver.send(result).unwrap();
        assert_eq!(app.collect_threaded_render_results(false), !stale);
        assert!(app.recording_audio.is_empty());
    }

    assert!(app.finish_recording().unwrap().starts_with("Saved "));
    let data = std::fs::read(path).unwrap();
    assert_eq!(u32::from_le_bytes(data[48..52].try_into().unwrap()), 3);
    assert_eq!(
        u32::from_le_bytes(data[264..268].try_into().unwrap()) as usize,
        samples
    );
}

#[test]
fn recording_reports_render_worker_disconnect_with_audio_pending() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app();
    step_recorded_frames(&mut app, 0);
    let (_ready, deliver) = hold_render_results(&mut app);
    assert!(app.start_recording_to(dir.path().join("lost.avi")));
    step_to_next_video_frame(&mut app);
    app.render_emulated_frame_threaded();
    assert_eq!(app.recording_audio.len(), 1);
    drop(deliver);

    // Stop blocks for the outstanding picture and sees the disconnect.
    app.stop_recording();
    assert_eq!(
        app.osd.as_ref().unwrap().text,
        "Recording save failed (see log)"
    );
    assert!(app.recorder.is_none());
    assert!(app.render_worker.is_none());
    assert!(app.recording_audio.is_empty());
    step_to_next_video_frame(&mut app);
    assert!(app.emu.bus_mut().paula.take_captured_audio().is_empty());
}

#[test]
fn unchanged_board_reuses_scanout_and_capture_until_a_guest_write() {
    use crate::zorro_device::{BoardDevice, DeviceHost, ZorroDevice};
    let mut app = test_app();
    let mut board = crate::z3660::Z3660::new();
    let mut host = DeviceHost::new(&mut app.emu.bus_mut().mem);
    board.write(0x18c, 4, (4 << 16) | 2, &mut host); // ORIG_RES
    board.write(0x100, 4, 0x216, &mut host); // 32-bit colour
    app.emu.bus_mut().devices.push(BoardDevice::Z3660(board));
    assert_eq!(app.render_rtg_frame_if_active(), Some(true));
    assert!(app.rtg_fb.capture.get().is_none());
    let first = app.rtg_fb.native.clone(); // queued for presentation
    let first_capture = app.capture_screenshot_image(false).pixels.into_owned();
    let generation = app.present_fb_generation;
    step_to_next_video_frame(&mut app);
    app.main_presentation_dirty = false;
    assert_eq!(app.render_rtg_frame_if_active(), Some(true));
    assert_eq!(app.present_fb_generation, generation);
    assert!(!app.main_presentation_dirty);
    assert!(std::sync::Arc::ptr_eq(&first, &app.rtg_fb.native));

    let bus = app.emu.bus_mut();
    bus.devices.last_mut().unwrap().write(
        0x0020_0000,
        4,
        0x2040_80ff,
        &mut DeviceHost::new(&mut bus.mem),
    );
    step_to_next_video_frame(&mut app);
    assert_eq!(app.render_rtg_frame_if_active(), Some(true));
    assert!(app.rtg_fb.capture.get().is_none());
    assert_ne!(app.present_fb_generation, generation);
    assert_ne!(first[0], app.rtg_fb.native[0]);
    // The board stays active while the guest programs a zero-width mode.
    // A screenshot before chipset fallback must still see the last frame,
    // even when scanout reuses the native buffer in place.
    assert!(std::sync::Arc::get_mut(&mut app.rtg_fb.native).is_some());
    let bus = app.emu.bus_mut();
    bus.devices
        .last_mut()
        .unwrap()
        .write(0x18c, 4, 2, &mut DeviceHost::new(&mut bus.mem));
    step_to_next_video_frame(&mut app);
    assert!(app.emu.bus().rtg_active());
    assert_eq!(app.render_rtg_frame_if_active(), None);
    assert!(!app.rtg_fb.valid);
    assert!(app.rtg_fb.capture.get().is_none());
    let capture = app.capture_screenshot_image(false);
    assert_eq!(first_capture[0], first[0]);
    assert_eq!(capture.pixels[0], 0xff20_4080);
    assert_eq!((capture.width, capture.height), (FB_WIDTH as u32, 2));
}

/// A recording started on an RTG screen is the board's frame at its own
/// resolution, pixel for pixel, not resampled onto the chipset canvas.
#[test]
fn recording_under_rtg_is_the_boards_native_frame() {
    use crate::zorro_device::{BoardDevice, DeviceHost, ZorroDevice};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rtg.avi");
    let mut app = test_app();
    let mut board = crate::z3660::Z3660::new();
    let mut host = DeviceHost::new(&mut app.emu.bus_mut().mem);
    board.write(0x18c, 4, (4 << 16) | 2, &mut host); // ORIG_RES
    board.write(0x100, 4, 0x216, &mut host); // 32-bit colour
    board.write(0x0020_0000, 4, 0x2040_80ff, &mut host);
    app.emu.bus_mut().devices.push(BoardDevice::Z3660(board));
    assert_eq!(app.render_rtg_frame_if_active(), Some(true));
    let native = app.rtg_fb.native[..4 * 2].to_vec();
    assert_eq!(native[0], 0xff20_4080);

    assert!(app.start_recording_to(path.clone()));
    for _ in 0..2 {
        step_to_next_video_frame(&mut app);
        assert_eq!(app.render_rtg_frame_if_active(), Some(true));
    }
    assert!(app.finish_recording().unwrap().starts_with("Saved "));

    let data = std::fs::read(path).unwrap();
    let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    assert_eq!((word(64), word(68)), (4, 2)); // avih dwWidth, dwHeight
    assert_eq!(word(48), 2);
    // The first video chunk is an intra frame: a 7-byte header, then the
    // zlib-deflated BGR0 picture.
    let chunk = data.windows(4).position(|w| w == b"movi").unwrap() + 4;
    assert_eq!(&data[chunk..chunk + 4], b"00dc");
    let payload = &data[chunk + 8..chunk + 8 + word(chunk + 4) as usize];
    assert_eq!(payload[0], 0x01);
    let mut bgr0 = Vec::with_capacity(4 * 2 * 4);
    flate2::Decompress::new(true)
        .decompress_vec(&payload[7..], &mut bgr0, flate2::FlushDecompress::Sync)
        .unwrap();
    let expected: Vec<u8> = native
        .iter()
        .flat_map(|px| {
            let [r, g, b, _] = px.to_le_bytes();
            [b, g, r, 0]
        })
        .collect();
    assert_eq!(bgr0, expected);
}

/// Step the fixture until it has rendered `frames` emulated frames,
/// feeding the active recording (none are fed while `frames` is 0: that
/// only waits for the first renderable frame).
fn step_recorded_frames(app: &mut super::App, frames: u32) {
    let mut rendered_frames = 0;
    for _ in 0..(frames.max(1) * 2 + 4) {
        app.emu.step_frame().expect("step frame");
        let rendered = if app.render_worker.is_some() {
            app.finish_render_for_current_frame()
        } else {
            app.render_emulated_frame_if_needed()
        };
        if frames == 0 {
            if rendered {
                return;
            }
            continue;
        }
        rendered_frames += u32::from(rendered);
        if rendered_frames == frames {
            return;
        }
    }
    panic!("the fixture stopped producing renderable frames");
}

/// Poll the app's MP4 conversions until none is left running.
fn wait_for_mp4_saves(app: &mut super::App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !app.mp4_saves.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "ffmpeg never finished"
        );
        app.poll_mp4_saves();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn restarting_a_recording_with_the_same_name_preserves_both_takes() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app();
    let path = dir.path().join("take.avi");
    for frames in [3, 1] {
        assert!(app.start_recording_to(path.clone()));
        for _ in 0..frames {
            app.record_presented_picture(vec![(0., 0.); 882]);
        }
        app.stop_recording();
    }
    for (file, count) in [("take.avi", 3), ("take-1.avi", 1)] {
        let data = std::fs::read(dir.path().join(file)).unwrap();
        assert_eq!(u32::from_le_bytes(data[48..52].try_into().unwrap()), count);
    }
}

#[cfg(unix)]
#[test]
fn pending_mp4_conversion_cannot_remove_the_next_recording() {
    if crate::envcfg::var_os("COPPERLINE_FFMPEG").is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app();
    app.ffmpeg_path = Some(crate::recorder::mp4::fake_ffmpeg(
        dir.path(),
        "for last; do :; done; echo mp4 > \"$last\"",
    ));
    let path = dir.path().join("take.mp4");
    assert!(app.start_recording_to(path.clone()));
    app.record_presented_picture(vec![(0., 0.); 882]);
    app.stop_recording();
    assert_eq!(app.mp4_saves.len(), 1);
    assert!(app.start_recording_to(path.clone()));
    let next = dir.path().join("take-1.mp4");
    assert_eq!(app.recording_mp4.as_ref(), Some(&next));
    wait_for_mp4_saves(&mut app);
    assert!(path.is_file());
    assert!(crate::recorder::mp4::avi_beside(&next).is_file());
    app.record_presented_picture(vec![(0., 0.); 882]);
    app.stop_recording();
    wait_for_mp4_saves(&mut app);
    assert!(next.is_file());
}

/// An MP4 recording is captured into an AVI beside it, and on Stop the
/// host's ffmpeg makes the MP4 from it in the background: H.264 at twice
/// the captured picture (even rows, as 4:2:0 needs, from the TV aspect's
/// odd 537), with the AVI removed once it is there.
#[test]
fn mp4_recording_is_made_from_its_avi_when_it_stops() {
    let Some(ffmpeg) = crate::ffmpeg::find(None, &[]) else {
        eprintln!("no ffmpeg on this host; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app();
    app.ffmpeg_path = Some(ffmpeg);
    step_recorded_frames(&mut app, 0);
    let mp4 = dir.path().join("rec.mp4");
    let avi = crate::recorder::mp4::avi_beside(&mp4);
    assert!(app.start_recording_to(mp4.clone()));
    assert_eq!(app.recorder.as_ref().map(|r| r.path()), Some(avi.as_path()));
    step_recorded_frames(&mut app, 5);
    app.stop_recording();
    assert!(app.recorder.is_none());
    assert!(app.recording_mp4.is_none());
    assert_eq!(app.mp4_saves.len(), 1, "ffmpeg is making the MP4");
    assert!(
        app.collecting_background_work(),
        "the event loop keeps polling until the MP4's outcome is collected"
    );
    assert_eq!(
        app.active_osd_text().map(|(text, _)| text).as_deref(),
        Some("Saving rec.mp4...")
    );
    wait_for_mp4_saves(&mut app);
    let osd = app.active_osd_text().map(|(text, _)| text).unwrap();
    if osd.starts_with("MP4 failed") && avi.is_file() {
        // An ffmpeg without libx264 cannot make one: the host's, not this.
        eprintln!("this host's ffmpeg made no MP4; skipping the file checks");
        return;
    }
    assert!(osd.starts_with("Saved rec.mp4 ("), "{osd}");
    let bytes = std::fs::read(&mp4).unwrap();
    assert_eq!(&bytes[4..8], b"ftyp");
    assert_eq!(
        crate::recorder::mp4::h264_dimensions(&bytes),
        Some((
            2 * FB_WIDTH as u16,
            2 * crate::video::capture_height() as u16
        ))
    );
    assert!(!avi.exists(), "the AVI goes once the MP4 is there");
}

/// An MP4 recording started on an RTG screen keeps the board's own size,
/// padded to even dimensions for 4:2:0, rather than doubling it: a large
/// desktop doubled would be past what 4K-capped decoders play.
#[test]
fn rtg_mp4_recording_keeps_the_boards_size() {
    use crate::zorro_device::{BoardDevice, DeviceHost, ZorroDevice};
    let Some(ffmpeg) = crate::ffmpeg::find(None, &[]) else {
        eprintln!("no ffmpeg on this host; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app();
    app.ffmpeg_path = Some(ffmpeg);
    let mut board = crate::z3660::Z3660::new();
    let mut host = DeviceHost::new(&mut app.emu.bus_mut().mem);
    board.write(0x18c, 4, (5 << 16) | 3, &mut host); // ORIG_RES
    board.write(0x100, 4, 0x216, &mut host); // 32-bit colour
    app.emu.bus_mut().devices.push(BoardDevice::Z3660(board));
    assert_eq!(app.render_rtg_frame_if_active(), Some(true));

    let mp4 = dir.path().join("rtg.mp4");
    assert!(app.start_recording_to(mp4.clone()));
    for _ in 0..5 {
        step_to_next_video_frame(&mut app);
        assert_eq!(app.render_rtg_frame_if_active(), Some(true));
    }
    app.stop_recording();
    wait_for_mp4_saves(&mut app);
    let osd = app.active_osd_text().map(|(text, _)| text).unwrap();
    if osd.starts_with("MP4 failed") {
        eprintln!("this host's ffmpeg made no MP4; skipping the file checks");
        return;
    }
    assert!(osd.starts_with("Saved rtg.mp4 ("), "{osd}");
    let bytes = std::fs::read(&mp4).unwrap();
    assert_eq!(crate::recorder::mp4::h264_dimensions(&bytes), Some((6, 4)));
}

/// A GIF clip is written on a thread that wakes nothing when it is done:
/// until its outcome is collected the event loop keeps polling, paused or
/// not, so the "Saved" notice arrives with the file rather than with the
/// next key press.
#[test]
fn a_gif_clip_being_written_keeps_the_event_loop_polling() {
    let mut app = test_app();
    app.paused = true;
    assert!(!app.collecting_background_work());
    let (tx, rx) = std::sync::mpsc::channel();
    app.clip_save = Some(rx);
    assert!(app.collecting_background_work());
    app.poll_clip_save();
    assert!(
        app.collecting_background_work(),
        "the clip is still being written"
    );
    tx.send(Ok((std::path::PathBuf::from("clip.gif"), 10, 1.0)))
        .unwrap();
    app.poll_clip_save();
    assert!(!app.collecting_background_work());
    assert_eq!(
        app.active_osd_text().map(|(text, _)| text).as_deref(),
        Some("Saved clip.gif (1.0s)")
    );
}

/// When ffmpeg fails, the recording is not lost: the AVI stays, the OSD
/// says so, and nothing half-made is left under the MP4's name.
#[cfg(unix)]
#[test]
fn a_failed_mp4_conversion_keeps_the_avi() {
    if crate::envcfg::var_os("COPPERLINE_FFMPEG").is_some() {
        return; // it would outrank the stand-in
    }
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app();
    app.ffmpeg_path = Some(crate::recorder::mp4::fake_ffmpeg(
        dir.path(),
        "for last; do :; done; echo partial > \"$last\"; echo 'no libx264' >&2; exit 1",
    ));
    step_recorded_frames(&mut app, 0);
    let mp4 = dir.path().join("rec.mp4");
    assert!(app.start_recording_to(mp4.clone()));
    step_recorded_frames(&mut app, 3);
    app.stop_recording();
    // ffmpeg wakes nothing when it exits, so until its outcome is
    // collected the event loop must keep polling, paused or not.
    app.paused = true;
    assert!(app.collecting_background_work());
    wait_for_mp4_saves(&mut app);
    assert!(!app.collecting_background_work());
    assert_eq!(
        app.active_osd_text().map(|(text, _)| text).as_deref(),
        Some("MP4 failed, kept rec.recording.avi (see log)")
    );
    assert!(crate::recorder::mp4::avi_beside(&mp4).is_file());
    assert!(!mp4.exists());
}

/// Quitting while recording finishes the recording as Stop would, and the
/// ffmpeg making its MP4 carries on after the session is gone.
#[cfg(unix)]
#[test]
fn quitting_while_recording_still_makes_the_mp4() {
    if crate::envcfg::var_os("COPPERLINE_FFMPEG").is_some() {
        return; // it would outrank the stand-in
    }
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app();
    // The stand-in notes how far it got (and any signal that ended it),
    // so a missing MP4 says whether ffmpeg ran at all.
    let log = dir.path().join("ffmpeg.log");
    app.ffmpeg_path = Some(crate::recorder::mp4::fake_ffmpeg(
        dir.path(),
        &format!(
            "log='{}'\n\
             for s in HUP INT QUIT PIPE TERM USR1 USR2; do trap \"echo signal $s >> '$log'; exit 1\" $s; done\n\
             echo \"started: $*\" >> \"$log\"\n\
             sleep 0.2\n\
             for last; do :; done\n\
             echo mp4 > \"$last\" || echo \"write failed: $last\" >> \"$log\"\n\
             echo done >> \"$log\"",
            log.display()
        ),
    ));
    step_recorded_frames(&mut app, 0);
    let mp4 = dir.path().join("rec.mp4");
    assert!(app.start_recording_to(mp4.clone()));
    assert_eq!(app.recording_mp4.as_deref(), Some(mp4.as_path()));
    step_recorded_frames(&mut app, 3);
    assert!(
        app.recorder.is_some(),
        "still recording when the session ends"
    );
    assert!(app.ffmpeg().is_some());
    drop(app);
    let avi = crate::recorder::mp4::avi_beside(&mp4);
    let data = std::fs::read(&avi).expect("the recording was finished");
    assert_eq!(&data[0..4], b"RIFF");
    assert_ne!(
        u32::from_le_bytes(data[48..52].try_into().unwrap()),
        0,
        "the AVI holds the frames recorded"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !mp4.is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "ffmpeg did not outlive the session; its log: {:?}; files left: {:?}",
            std::fs::read_to_string(&log).unwrap_or_else(|e| format!("none ({e})")),
            std::fs::read_dir(dir.path())
                .map(|d| d
                    .filter_map(|e| e.ok().map(|e| e.file_name()))
                    .collect::<Vec<_>>())
                .unwrap_or_default()
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let noted = std::fs::read_to_string(&log).unwrap();
    assert!(noted.starts_with("started: "), "{noted:?}");
}

#[test]
fn debug_layout_pauses_on_first_open_and_preserves_state_in_play() {
    let mut app = test_app();
    assert!(!app.paused);

    // Opening pauses; the memory view starts at the PC's page.
    app.toggle_debugger();
    assert!(app.paused);
    let pc_before = app.emu.machine.pc();
    match app.debugger_panel.as_ref() {
        Some(panel) => {
            assert_eq!(panel.mem_addr, pc_before & 0x00FF_FFF0);
        }
        _ => panic!("debugger panel should be open"),
    }

    // Step executes exactly one instruction (a 2-byte NOP).
    app.debugger_step();
    assert_eq!(app.emu.machine.pc(), pc_before.wrapping_add(2));

    // Run to a nearby address lands exactly there.
    let target = pc_before.wrapping_add(10);
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry = format!("{target:X}");
    }
    app.debugger_run_to();
    assert_eq!(app.emu.machine.pc() & 0x00FF_FFFF, target & 0x00FF_FFFF);

    // Step Frame advances emulated time by one whole frame.
    let frame_before = app.emu.bus().emulated_frames();
    app.debugger_step_frame();
    assert!(app.emu.bus().emulated_frames() > frame_before);

    // Returning to Play retains the inspector and its current pause state.
    app.toggle_debugger();
    assert!(app.debugger_panel.is_some());
    assert!(!app.debug_layout_active);
    assert!(app.paused);

    // Run pressed inside the debugger survives closing it.
    app.toggle_debugger();
    assert!(app.paused);
    app.debugger_toggle_run();
    assert!(!app.paused);
    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(!app.paused);
}

/// Every tool-window kind has to appear in `ToolPanelKind::ALL`, because
/// that is what `request_redraw` iterates. The panels that pause the machine
/// (debugger, console) stop the frame loop, and the frame loop is the only
/// other thing that repaints tool windows -- so a kind missing from `ALL` is
/// a window frozen on whatever it last drew. That was issue #236: the console
/// opened blank and stayed blank until a click happened to expose it, and
/// typed characters did not show up until something else forced a repaint.
#[test]
fn every_tool_panel_kind_is_in_the_redraw_pass() {
    for kind in [
        ToolPanelKind::Debugger,
        ToolPanelKind::FrameAnalyzer,
        ToolPanelKind::Console,
    ] {
        // Exhaustive on purpose: a new kind stops compiling here, which is
        // the prompt to add it to the list above and to ALL.
        match kind {
            ToolPanelKind::Debugger | ToolPanelKind::FrameAnalyzer | ToolPanelKind::Console => {}
        }
        assert!(
            ToolPanelKind::ALL.contains(&kind),
            "{kind:?} is not in ToolPanelKind::ALL, so its window never repaints"
        );
    }
}

/// The console pauses the machine, which is what makes the redraw pass the
/// only thing that can repaint its window.
#[test]
fn opening_the_console_pauses_the_machine() {
    let mut app = test_app();
    assert!(!app.paused);
    app.open_console();
    assert!(app.paused);
    app.close_tool_panel(ToolPanelKind::Console);
    assert!(!app.paused);
}

#[test]
fn debugger_and_frame_analyzer_can_stay_open_together() {
    let mut app = test_app();
    assert!(!app.paused);

    app.open_debugger();
    assert!(app.paused);
    assert!(app.debugger_panel.is_some());
    assert!(app.frame_analyzer_panel.is_none());

    app.open_frame_analyzer();
    assert!(app.paused);
    assert!(app.debugger_panel.is_some());
    assert!(app.frame_analyzer_panel.is_some());

    app.close_tool_panel(ToolPanelKind::FrameAnalyzer);
    assert!(app.paused, "debugger should keep the machine paused");
    assert!(app.debugger_panel.is_some());
    assert!(app.frame_analyzer_panel.is_none());

    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(!app.paused);
    assert!(app.debugger_panel.is_none());

    let mut app = test_app();
    app.open_frame_analyzer();
    assert!(app.paused);
    app.open_debugger();
    assert!(app.debugger_panel.is_some());
    assert!(app.frame_analyzer_panel.is_some());

    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(app.paused, "analyzer should keep the machine paused");
    assert!(app.debugger_panel.is_none());
    assert!(app.frame_analyzer_panel.is_some());

    app.close_tool_panel(ToolPanelKind::FrameAnalyzer);
    assert!(!app.paused);
    assert!(app.frame_analyzer_panel.is_none());
}

#[test]
fn cpu_memory_pane_wraps_row_labels_at_the_machine_address_limit() {
    for cpu in [
        crate::config::CpuModel::M68000,
        crate::config::CpuModel::M68020,
    ] {
        let app = test_app_with_audio_and_cpu(Box::new(NullSink), cpu);
        let mask = app.emu.machine.ui_addr_mask();
        let mut panel = super::ui::DebuggerPanel::new();
        panel.mem_addr = mask & !0xf;
        let view = app.build_debugger_view_with_clipping(&panel, false);
        let memory = &view.cpu.unwrap().memory;
        assert_eq!(memory.len(), 16);
        assert!(memory[0].text.starts_with(&format!("{:06X}:", mask & !0xf)));
        assert!(memory[1].text.starts_with("000000:"));
        assert!(memory[15].text.starts_with("0000E0:"));
    }
}

#[test]
fn debugger_views_reflect_machine_state() {
    let mut app = test_app();
    app.open_debugger();

    let pc = app.emu.machine.pc();
    for tab in super::ui::DEBUG_TABS {
        if let Some(panel) = app.debugger_panel.as_mut() {
            panel.tab = tab;
        }
        let Some(panel) = app.debugger_panel.as_ref() else {
            unreachable!()
        };
        let view = app.build_debugger_view(panel);
        // The Video tab draws a custom layout from its structured view;
        // every other tab renders text lines.
        if tab != super::ui::DebugTab::Video {
            assert!(!view.lines.is_empty());
        }
        match tab {
            super::ui::DebugTab::Cpu => {
                assert!(view.lines[0].text.contains(&format!("PC {pc:08X}")));
                // The disassembly cursor line is highlighted and decodes
                // the NOP sled.
                let cursor = view
                    .lines
                    .iter()
                    .find(|line| line.highlight)
                    .expect("a highlighted PC line");
                assert!(cursor.text.contains("NOP"), "{}", cursor.text);
            }
            super::ui::DebugTab::Chipset => {
                assert!(view.lines.iter().any(|l| l.text.starts_with("DMACON")));
                assert!(view.lines.iter().any(|l| l.text.starts_with("INTENA")));
                assert!(view.lines.iter().any(|l| l.text.contains("COLOR00")));
            }
            super::ui::DebugTab::Copper => {
                // The first content lines are blank (the CBreak/CStep
                // button row); the register header follows.
                assert!(view.lines.iter().any(|l| l.text.contains("COP1LC")));
            }
            super::ui::DebugTab::Audio => {
                // Text is mirrored into `lines` for the fallback/invariant.
                assert!(view.lines[0].text.starts_with("DMACON"));
                assert!(view.lines[0].text.contains("ADKCON"));
                assert!(view.lines.iter().any(|l| l.text.starts_with("AUD0")));
                assert!(view.lines.iter().any(|l| l.text.starts_with("AUD3")));
                // The structured view drives the graphical layout: four
                // Paula channels plus the line-mixed source rows. The
                // test machine has no synth, Toccata, or MHI fitted, so
                // CD-DA is the only extra row.
                let audio = view.audio.as_ref().expect("audio scope view");
                assert!(audio.header.starts_with("DMACON"));
                assert_eq!(audio.channels.len(), 4);
                assert!(audio.channels[0].text[0].text.starts_with("AUD0"));
                assert_eq!(audio.extras.len(), 1);
                assert_eq!(audio.extras[0].kind, super::ui::AudioExtraKind::Cd);
                assert!(audio.extras[0].row.text[0].text.contains("CD-DA"));
            }
            super::ui::DebugTab::Memory => {
                // The hex dump shows the NOP sled at the PC's ROM page.
                assert!(view.lines.iter().any(|l| l.text.contains("4E 71")));
            }
            super::ui::DebugTab::Video => {
                let video = view.video.as_ref().expect("video view");
                assert!(video.header.starts_with("BPLCON0"), "{}", video.header);
                assert_eq!(video.sprites.len(), 8);
                // test_app is an OCS machine: the classic 32-entry palette.
                assert_eq!(video.palette.len(), 32);
                assert_eq!(video.plane_mask, 0xFF);
                assert_eq!(video.sprite_mask, 0xFF);
            }
            super::ui::DebugTab::IoMap => {
                // The register grid names DMACON with a live value and
                // the selection pane decodes it.
                assert!(
                    view.lines.iter().any(|l| l.text.contains("DMACON")),
                    "IO map missing DMACON"
                );
                assert!(view
                    .lines
                    .iter()
                    .any(|l| l.highlight && l.text.starts_with("$096")));
            }
            super::ui::DebugTab::Break => {
                assert!(view.lines.iter().any(|l| l.text == "Breakpoints:"));
                assert!(view.lines.iter().any(|l| l.text == "  (none)"));
            }
            super::ui::DebugTab::Waveform => {
                assert!(view.lines.iter().any(|l| l.text == "No waveform capture."));
                assert!(view
                    .lines
                    .iter()
                    .any(|l| l.text.starts_with("Trigger:  NOW")));
            }
            super::ui::DebugTab::Cd => {
                // test_app is not a CD32: the tab says why it is empty.
                assert!(view
                    .lines
                    .iter()
                    .any(|l| l.text.starts_with("No traced CD drive")));
            }
        }
    }
}

#[test]
fn waveform_tab_buttons_arm_and_stop_through_dispatch() {
    let mut app = test_app();
    app.open_debugger();
    let path = std::env::temp_dir().join(format!("copperline-wave-tab-{}.vcd", std::process::id()));
    let _ = std::fs::remove_file(&path);
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Waveform;
        panel.entry = format!("{} 200CCK", path.display());
    }
    app.activate_ui_control(super::ui::UiControl::DebugWaveArm);
    let status = app.emu.machine.ui_wave_status().expect("armed capture");
    assert_eq!(status.state, "capturing");
    assert_eq!(status.path, path);
    app.activate_ui_control(super::ui::UiControl::DebugWaveStop);
    assert!(app.emu.machine.ui_wave_status().is_none());
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("$enddefinitions $end"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn audio_tab_mute_buttons_toggle_paula_mutes() {
    let mut app = test_app();
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Audio;
    }
    // Clicking a channel's mute button toggles that Paula channel's mute
    // through the full dispatch path.
    assert!(!app.emu.bus().paula.channel_muted(1));
    app.activate_ui_control(super::ui::UiControl::DebugAudioMute(1));
    assert!(app.emu.bus().paula.channel_muted(1));
    app.activate_ui_control(super::ui::UiControl::DebugAudioMute(1));
    assert!(!app.emu.bus().paula.channel_muted(1));
    // Index 4 is the CD-DA mute (the first line-mixed source row).
    assert!(!app.emu.bus().paula.cd_muted());
    app.activate_ui_control(super::ui::UiControl::DebugAudioMute(4));
    assert!(app.emu.bus().paula.cd_muted());
    // With no synth, Toccata, or MHI fitted there is no row 5: the click
    // lands on dead space and toggles nothing.
    app.activate_ui_control(super::ui::UiControl::DebugAudioMute(5));
    assert!(!app.emu.bus().paula.synth_muted());
    assert!(!app.emu.bus().paula.toccata_muted());
    assert!(!app.emu.bus().paula.mhi_muted());
}

#[test]
fn audio_tab_lists_and_mutes_fitted_board_rows() {
    let mut app = test_app();
    // Fit a Toccata and (feature permitting) an MHI board; the Audio tab
    // grows one row per board, in CD -> Toccata -> MHI order, and the
    // mute clicks map through the same order.
    let mut devices = vec![crate::zorro_device::BoardDevice::Toccata(Box::default())];
    #[cfg(feature = "mhi")]
    devices.push(crate::zorro_device::BoardDevice::Mhi(Box::default()));
    app.emu.bus_mut().attach_devices(devices);
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Audio;
    }
    if let Some(panel) = app.debugger_panel.as_ref() {
        let view = app.build_debugger_view(panel);
        let audio = view.audio.as_ref().expect("audio scope view");
        assert_eq!(audio.extras[0].kind, super::ui::AudioExtraKind::Cd);
        assert_eq!(audio.extras[1].kind, super::ui::AudioExtraKind::Toccata);
        assert!(audio.extras[1].row.text[0].text.contains("Toccata"));
        assert!(audio.extras[1].row.text[1].text.contains("FIFO"));
        #[cfg(feature = "mhi")]
        {
            assert_eq!(audio.extras[2].kind, super::ui::AudioExtraKind::Mhi);
            assert!(audio.extras[2].row.text[0].text.contains("MHI"));
            assert!(audio.extras[2].row.text[0].text.contains("stopped"));
        }
    }
    // Row 5 is the Toccata row here.
    assert!(!app.emu.bus().paula.toccata_muted());
    app.activate_ui_control(super::ui::UiControl::DebugAudioMute(5));
    assert!(app.emu.bus().paula.toccata_muted());
    assert!(!app.emu.bus().paula.cd_muted());
    #[cfg(feature = "mhi")]
    {
        assert!(!app.emu.bus().paula.mhi_muted());
        app.activate_ui_control(super::ui::UiControl::DebugAudioMute(6));
        assert!(app.emu.bus().paula.mhi_muted());
    }
}

#[test]
fn interactive_breakpoint_pauses_and_reopens_the_debugger() {
    let mut app = test_app();
    app.open_debugger();

    // Toggle a breakpoint a few instructions ahead via the entry box.
    let target = app.emu.machine.pc().wrapping_add(8) & 0x00FF_FFFF;
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Break;
        panel.entry = format!("{target:X}");
    }
    app.activate_ui_control(super::ui::UiControl::DebugBreakToggle);
    assert!(app.emu.machine.ui_breaks().is_breakpoint(target));

    // The Break tab lists it.
    if let Some(panel) = app.debugger_panel.as_ref() {
        let view = app.build_debugger_view(panel);
        assert!(view
            .lines
            .iter()
            .any(|l| l.text.contains(&format!("${target:06X}"))));
    }

    // Close the panel (machine resumes) and run a frame: the hit
    // pauses the machine at the breakpoint, before it executes.
    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(!app.paused);
    app.emu.step_frame().expect("frame");
    assert!(app.surface_debug_stop());
    assert!(app.paused);
    assert_eq!(app.emu.machine.pc() & 0x00FF_FFFF, target);
    assert!(app.debugger_panel.is_some());
    assert!(app
        .last_debug_stop
        .as_deref()
        .is_some_and(|s| s.contains("Breakpoint")));

    // Resuming does not immediately re-trip the same breakpoint.
    app.debugger_toggle_run();
    assert!(app.last_debug_stop.is_none());
    app.emu.step_frame().expect("frame");
    assert_ne!(app.emu.machine.pc() & 0x00FF_FFFF, target);

    // Toggling the same address again removes the breakpoint.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry = format!("{target:X}");
    }
    app.activate_ui_control(super::ui::UiControl::DebugBreakToggle);
    assert!(!app.emu.machine.ui_breaks().is_breakpoint(target));
}

#[test]
fn opening_the_debugger_arms_reverse_and_step_reconstructs() {
    let mut app = test_app();
    // Opening the debugger auto-arms the reverse snapshot ring.
    app.open_debugger();
    assert!(app.emu.time_travel_enabled());
    if let Some(panel) = app.debugger_panel.as_ref() {
        assert!(
            app.build_debugger_view(panel).reverse_available,
            "reverse controls should be enabled once armed"
        );
    }

    // Advance enough frames that several snapshots accrue.
    for _ in 0..16 {
        app.debugger_step_frame();
    }
    let pos_before = app.emu.retired_instructions();
    let pc_before = app.emu.machine.pc();
    assert!(pos_before > 0, "the NOP sled retired instructions");

    // Reverse Step moves the position strictly backward.
    app.activate_ui_control(super::ui::UiControl::DebugReverseStep);
    let pos_after = app.emu.retired_instructions();
    assert_eq!(pos_after, pos_before - 1, "stepped back exactly one");

    // Replaying forward to the original position reconstructs the PC.
    for _ in 0..16 {
        app.debugger_step_frame();
    }
    assert!(app.emu.retired_instructions() >= pos_before);
    let frame_before = app.emu.bus().emulated_frames();
    let pos_before_frame = app.emu.retired_instructions();
    assert!(frame_before > 0, "frame history should have advanced");

    // Reverse Frame moves to the previous Agnus frame counter value.
    app.activate_ui_control(super::ui::UiControl::DebugReverseFrame);
    assert_eq!(
        app.emu.bus().emulated_frames(),
        frame_before - 1,
        "stepped back exactly one emulated video frame"
    );
    assert!(
        app.emu.retired_instructions() < pos_before_frame,
        "reverse frame should move to an earlier instruction boundary"
    );

    // And reverse-continue with no breakpoints is a no-op (reports, does
    // not move): position is unchanged afterward.
    let pos = app.emu.retired_instructions();
    app.activate_ui_control(super::ui::UiControl::DebugReverseRun);
    assert_eq!(app.emu.retired_instructions(), pos);
    let _ = pc_before;
}

#[test]
fn quick_save_slots_round_trip_and_report_empty_slots() {
    struct TempSlotDir(PathBuf);

    impl TempSlotDir {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static UNIQUE: AtomicU64 = AtomicU64::new(0);
            let unique = UNIQUE.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock after Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "copperline-quick-save-test-{}-{nanos}-{unique}",
                std::process::id(),
            ));
            std::fs::create_dir(&path).expect("create isolated quick-save root");
            Self(path)
        }
    }

    impl Drop for TempSlotDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let root = TempSlotDir::new();
    let path = crate::savestate::slot_path_in(&root.0, 7).expect("valid slot");

    let mut app = test_app();
    // An unwritten slot reports rather than failing the load.
    app.quick_load_state_at(7, Some(path.clone()), None);
    assert_eq!(app.emu.bus().emulated_frames(), 0, "nothing was restored");

    for _ in 0..6 {
        app.emu.step_frame().expect("frame");
    }
    let saved_frame = app.emu.bus().emulated_frames();
    let saved_pc = app.emu.machine.pc();
    app.quick_save_state_at(7, Some(path.clone()));
    assert!(path.exists(), "slot 7 written to {}", path.display());

    // Run on, then load the slot back: the machine returns to the saved point.
    for _ in 0..6 {
        app.emu.step_frame().expect("frame");
    }
    assert!(app.emu.bus().emulated_frames() > saved_frame);
    app.quick_load_state_at(7, Some(path), None);
    assert_eq!(app.emu.bus().emulated_frames(), saved_frame);
    assert_eq!(app.emu.machine.pc(), saved_pc);
}

/// The Load State browser against a real machine: a quick save lands in
/// the list with its thumbnail and media, the keyboard walks to it and
/// loads it, Delete asks and then removes it, and a state taken on another
/// machine is flagged.
#[test]
fn state_browser_lists_loads_flags_and_deletes_states() {
    use winit::keyboard::KeyCode;
    let root = std::env::temp_dir().join(format!(
        "copperline-state-browser-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("create isolated states root");
    let slot7 = crate::savestate::slot_path_in(&root, 7).expect("valid slot");

    let mut app = test_app();
    for _ in 0..6 {
        app.emu.step_frame().expect("frame");
    }
    let saved_frame = app.emu.bus().emulated_frames();
    app.quick_save_state_at(7, Some(slot7.clone()));
    assert!(slot7.exists());
    // A named state from a different machine: the same bytes with a
    // different descriptor stamped on, which is what a load compares.
    let other = root.join("copperline-state-20260101000000.clstate");
    {
        let mut descriptor = app.emu.machine_descriptor().clone();
        descriptor.chipset = crate::config::Chipset::Aga;
        descriptor.machine = Some(crate::config::MachineModel::A1200);
        let meta = app.emu.state_meta();
        crate::savestate::save(&app.emu.machine, &descriptor, Some(&meta), &other).unwrap();
    }
    std::fs::write(root.join("stray.clstate"), b"not a state").unwrap();

    // The saved metadata describes the machine as the window sees it.
    let peeked = crate::savestate::peek_path(&slot7).unwrap();
    let meta = peeked.meta.expect("the window's save carries metadata");
    assert_eq!(meta.emulated_frames, saved_frame);
    assert_eq!(
        (meta.thumbnail_width, meta.thumbnail_height),
        (
            crate::savestate::THUMBNAIL_WIDTH as u32,
            crate::savestate::THUMBNAIL_HEIGHT as u32
        )
    );
    assert!(meta.thumbnail_pixels().unwrap().is_some());
    assert_eq!(meta.machine, app.emu.machine_descriptor().short_summary());
    assert_eq!(meta.media.floppies.len(), 1, "the fixture has one drive");
    assert_eq!(meta.media.floppies[0].drive, 0);

    for _ in 0..6 {
        app.emu.step_frame().expect("frame");
    }
    assert!(app.emu.bus().emulated_frames() > saved_frame);

    app.open_states_browser_at(&root);
    let panel = match app.ui.panel.as_ref() {
        Some(Panel::States(panel)) => panel,
        other => panic!("expected the states browser, got {}", other.is_some()),
    };
    assert_eq!(
        panel.entries.len(),
        crate::savestate::SLOT_COUNT + 2,
        "ten slots plus two named files"
    );
    let slot = &panel.entries[6];
    assert_eq!(slot.label, "Slot 7");
    assert!(!slot.empty && slot.loadable());
    assert!(slot.thumbnail.is_some());
    assert_eq!(slot.emulated_seconds, Some(meta.emulated_seconds));
    assert!(slot.mismatch.is_none());
    assert!(slot.media.starts_with("DF0: "));
    assert!(panel.entries[0].empty);
    // The two named files sort by save time, which the fixture writes
    // within a second of each other, so find them by name rather than
    // betting on which side of a second boundary each one landed.
    let entry = |label: &str| {
        panel
            .entries
            .iter()
            .find(|e| e.label == label)
            .unwrap_or_else(|| panic!("{label} is missing from the browser"))
    };
    let named = entry("copperline-state-20260101000000.clstate");
    assert!(named.thumbnail.is_some());
    let flag = named
        .mismatch
        .as_deref()
        .expect("flagged as another machine");
    assert!(flag.contains("Aga"), "{flag}");
    let stray = entry("stray.clstate");
    assert!(stray.error.is_some());
    assert!(!stray.loadable() && stray.deletable());

    // Walk down to slot 7 and load it: the machine returns to the saved
    // frame and the browser closes.
    for _ in 0..6 {
        assert!(app.ui_handle_key(KeyCode::ArrowDown, None, None));
    }
    if let Some(Panel::States(panel)) = app.ui.panel.as_ref() {
        assert_eq!(panel.selected, 6);
    }
    assert!(app.ui_handle_key(KeyCode::Enter, None, None));
    assert!(app.ui.panel.is_none(), "a load closes the browser");
    assert_eq!(app.emu.bus().emulated_frames(), saved_frame);

    // Delete asks, Escape keeps, a second Delete removes; the slot then
    // shows as empty and the file is gone.
    app.open_states_browser_at(&root);
    for _ in 0..6 {
        app.ui_handle_key(KeyCode::ArrowDown, None, None);
    }
    assert!(app.ui_handle_key(KeyCode::Delete, None, None));
    if let Some(Panel::States(panel)) = app.ui.panel.as_ref() {
        assert!(panel.confirm_delete);
    }
    assert!(app.ui_handle_key(KeyCode::Escape, None, None));
    assert!(
        matches!(app.ui.panel.as_ref(), Some(Panel::States(panel)) if !panel.confirm_delete),
        "Escape withdraws the question, not the browser"
    );
    assert!(slot7.exists());
    app.ui_handle_key(KeyCode::Delete, None, None);
    assert!(app.ui_handle_key(KeyCode::Delete, None, None));
    assert!(!slot7.exists(), "slot 7 removed");
    if let Some(Panel::States(panel)) = app.ui.panel.as_ref() {
        assert!(panel.entries[6].empty);
        assert_eq!(panel.status.as_deref(), Some("Deleted Slot 7"));
    } else {
        panic!("the browser stays open after a deletion");
    }
    // Escape with no question up closes the browser.
    assert!(app.ui_handle_key(KeyCode::Escape, None, None));
    assert!(app.ui.panel.is_none());

    // The pad walks the same list: down onto the button row, along it,
    // and its second button steps out.
    app.open_states_browser_at(&root);
    use crate::video::nav::Dir;
    for _ in 0..(crate::savestate::SLOT_COUNT + 2) {
        assert!(app.nav_move(Dir::Down, None));
    }
    if let Some(Panel::States(panel)) = app.ui.panel.as_ref() {
        assert_eq!(panel.focus, crate::video::ui::StatesFocus::Button(0));
    }
    assert!(app.nav_move(Dir::Right, None));
    if let Some(Panel::States(panel)) = app.ui.panel.as_ref() {
        assert_eq!(panel.focus, crate::video::ui::StatesFocus::Button(1));
    }
    app.nav_back();
    assert!(app.ui.panel.is_none());

    // Loading the other machine's state reconfigures, as any load does,
    // and the OSD names what was loaded. The named rows follow save time,
    // so find its row by name for the same reason as above.
    app.open_states_browser_at(&root);
    let other_row = match app.ui.panel.as_ref() {
        Some(Panel::States(panel)) => panel
            .entries
            .iter()
            .position(|e| e.label == "copperline-state-20260101000000.clstate")
            .expect("the named state is listed"),
        other => panic!("expected the states browser, got {}", other.is_some()),
    };
    app.activate_ui_control_with_event_loop(UiControl::StateRow(other_row), None);
    assert!(app.ui.panel.is_none());
    assert_eq!(
        app.emu.machine_descriptor().chipset,
        crate::config::Chipset::Aga
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn every_slot_addresses_a_file_of_its_own() {
    // The menu and the hotkeys both name a slot outright, so all ten have to
    // resolve, and to ten different files.
    let root = std::path::Path::new("isolated-state-slots");
    let paths: Vec<_> = (1..=crate::savestate::SLOT_COUNT)
        .map(|slot| crate::savestate::slot_path_in(root, slot))
        .collect();
    let mut unique = paths.clone();
    unique.dedup();
    assert_eq!(unique.len(), paths.len());
    assert!(crate::savestate::slot_path_in(root, 0).is_none());
    assert!(crate::savestate::slot_path_in(root, crate::savestate::SLOT_COUNT + 1).is_none());
}

#[test]
fn number_row_keys_map_onto_the_ten_slots_in_printed_order() {
    use winit::keyboard::KeyCode;
    assert_eq!(super::save_slot_for_key(KeyCode::Digit1), Some(1));
    assert_eq!(super::save_slot_for_key(KeyCode::Digit9), Some(9));
    assert_eq!(
        super::save_slot_for_key(KeyCode::Digit0),
        Some(crate::savestate::SLOT_COUNT),
        "0 sits after 9 on the row, so it is the tenth slot"
    );
    assert_eq!(super::save_slot_for_key(KeyCode::KeyA), None);
    // The numpad keeps driving the emulated machine (it is the port-2
    // joystick mapping), so it must not be swallowed as a slot shortcut.
    assert_eq!(super::save_slot_for_key(KeyCode::Numpad0), None);
}

#[test]
fn the_rewind_off_notice_names_the_real_menu_row() {
    let mut app = test_app();
    assert!(!app.emu.time_travel_enabled());
    app.rewind_one_step();
    let (text, _) = app
        .active_osd_text()
        .expect("the hotkey reports that rewind is off");
    assert!(text.contains("Emulation Settings > Rewind"), "{text}");
}

#[test]
fn rewind_toggle_arms_the_ring_and_steps_back_a_capture_point() {
    let mut app = test_app();
    // Off by default: the hotkey reports rather than silently doing nothing.
    assert!(!app.rewind_armed);
    assert!(!app.emu.time_travel_enabled());
    app.rewind_one_step();
    assert_eq!(app.emu.retired_instructions(), 0, "nothing to rewind to");

    // Two frames per capture keeps the test short.
    app.rewind_interval_frames = 2;
    app.toggle_rewind();
    assert!(app.rewind_armed && app.emu.time_travel_enabled());

    for _ in 0..12 {
        app.emu.step_frame().expect("frame");
    }
    let pos_before = app.emu.retired_instructions();
    let frame_before = app.emu.bus().emulated_frames();
    assert!(pos_before > 0);

    app.rewind_one_step();
    assert!(
        app.emu.retired_instructions() < pos_before,
        "rewind moves the position backward"
    );
    assert!(
        app.emu.bus().emulated_frames() < frame_before,
        "rewind moves emulated time backward"
    );
    // A rewind step lands exactly on a capture point, so no replay is needed.
    assert_eq!(
        app.emu.retired_instructions(),
        app.emu
            .time_travel_ring()
            .and_then(|r| r.newest_pos())
            .expect("a retained anchor"),
    );

    // Repeated steps keep walking back until history runs out, and running
    // off the end leaves the machine parked on the oldest anchor rather than
    // failing.
    for _ in 0..20 {
        app.rewind_one_step();
    }
    let oldest = app
        .emu
        .time_travel_ring()
        .and_then(|r| r.oldest_pos())
        .expect("the arming anchor");
    assert_eq!(app.emu.retired_instructions(), oldest);
    assert_eq!(oldest, 0, "arming takes an anchor immediately, at power-on");
}

#[test]
fn rewinding_then_running_forward_recaptures_and_can_rewind_again() {
    // The regression: a snapshot taken on the abandoned timeline must not
    // survive a rewind, and the capture interval must be re-baselined so the
    // re-run frames are captured again instead of being suppressed.
    let mut app = test_app();
    app.rewind_interval_frames = 2;
    app.toggle_rewind();
    for _ in 0..12 {
        app.emu.step_frame().expect("frame");
    }
    let snaps_before = app.emu.time_travel_ring().map(|r| r.len()).unwrap();
    assert!(snaps_before > 2);

    app.rewind_one_step();
    app.rewind_one_step();
    let pos_rewound = app.emu.retired_instructions();
    let ring = app.emu.time_travel_ring().unwrap();
    assert!(ring.len() < snaps_before, "the abandoned future is dropped");
    assert_eq!(
        ring.newest_pos(),
        Some(pos_rewound),
        "no snapshot survives past the rewound position"
    );

    // Run forward again: captures resume immediately rather than waiting out
    // an interval measured against the abandoned timeline's frame counter.
    for _ in 0..4 {
        app.emu.step_frame().expect("frame");
    }
    let ring = app.emu.time_travel_ring().unwrap();
    assert!(
        ring.newest_pos().is_some_and(|p| p > pos_rewound),
        "the re-run interval was captured"
    );

    // And rewind still works from the re-run timeline.
    let pos_now = app.emu.retired_instructions();
    app.rewind_one_step();
    assert!(app.emu.retired_instructions() < pos_now);
}

#[test]
fn turning_rewind_off_releases_the_ring_unless_the_debugger_needs_it() {
    let mut app = test_app();
    app.toggle_rewind();
    assert!(app.emu.time_travel_enabled());
    app.toggle_rewind();
    assert!(
        !app.emu.time_travel_enabled(),
        "the snapshot memory is the cost; turning it off must release it"
    );

    // With the debugger open the ring stays armed for its reverse controls.
    app.toggle_rewind();
    app.open_debugger();
    app.toggle_rewind();
    assert!(!app.rewind_armed);
    assert!(
        app.emu.time_travel_enabled(),
        "the debugger's reverse controls still need the ring"
    );
}

#[test]
fn interactive_watchpoint_stops_when_the_word_changes() {
    let mut app = test_app();
    // Map chip RAM at $0 so the watched word is real memory.
    app.emu.machine.disable_overlay();
    let addr = 0x0000_1000u32;
    assert!(app.emu.machine.ui_toggle_watch(addr));

    // Unchanged memory: a full frame runs without stopping.
    app.emu.step_frame().expect("frame");
    assert!(!app.surface_debug_stop());

    // Change the watched word (as any non-CPU bus master would); the
    // next executed instruction notices and stops the machine.
    app.emu.bus_mut().mem.chip_ram[addr as usize] = 0xAB;
    app.emu.step_frame().expect("frame");
    assert!(app.surface_debug_stop());
    assert!(app.paused);
    assert!(app
        .last_debug_stop
        .as_deref()
        .is_some_and(|s| s.contains("Watch $001000")));
}

#[test]
fn chipset_register_watch_stops_on_a_cpu_write() {
    let mut app = test_app();
    // Replace part of the NOP sled with MOVE.W #$8020,$DFF096
    // (DMACON), a few instructions ahead of the PC so the already
    // prefetched words are not affected.
    let pc = app.emu.machine.pc();
    let off = (pc as usize & 0x7FFFF) + 8;
    let mov: [u16; 4] = [0x33FC, 0x8020, 0x00DF, 0xF096];
    for (k, word) in mov.iter().enumerate() {
        app.emu.bus_mut().mem.rom[off + k * 2..off + k * 2 + 2]
            .copy_from_slice(&word.to_be_bytes());
    }

    // Watch DMACON via the entry box, accepting the full address form.
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Break;
        panel.entry = "DFF096".to_string();
    }
    app.activate_ui_control(super::ui::UiControl::DebugRegToggle);
    assert_eq!(app.emu.machine.ui_breaks().reg_watches, [0x096]);
    app.debugger_toggle_run();
    app.close_tool_panel(ToolPanelKind::Debugger);

    app.emu.step_frame().expect("frame");
    assert!(app.surface_debug_stop());
    assert!(app.paused);
    let stop = app.last_debug_stop.as_deref().unwrap();
    assert!(stop.contains("DMACON"), "{stop}");
    assert!(stop.contains("8020"), "{stop}");
    assert!(stop.contains("cpu write"), "{stop}");
}

#[test]
fn modal_panel_swallows_amiga_key_presses() {
    let mut app = test_app();
    app.ui.panel = Some(Panel::About);

    // Escape closes the panel.
    assert!(app.ui_handle_key(KeyCode::Escape, None, None));
    assert!(app.ui.panel.is_none());

    // Hex entry arrives through the debugger's own tool window: digits
    // accumulate, Enter commits to the memory view.
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry_active = true;
        panel.tab = super::ui::DebugTab::Memory;
    }
    for key in [
        KeyCode::KeyC,
        KeyCode::Digit0,
        KeyCode::Digit0,
        KeyCode::Digit1,
    ] {
        assert!(app.ui_handle_debugger_key(key));
    }
    assert!(app.ui_handle_debugger_key(KeyCode::Enter));
    match app.debugger_panel.as_ref() {
        Some(panel) => {
            assert_eq!(panel.entry, "C001");
            assert_eq!(panel.mem_addr, 0xC000);
            assert!(!panel.entry_active);
        }
        _ => panic!("debugger panel should be open"),
    }
}

/// The debugger and frame analyzer live in their own tool windows, so an
/// open one must not swallow the main window's input: keys, pointer
/// motion, and clicks keep driving the Amiga while the machine runs
/// under them. Each window's own Escape closes it; a main-window Escape
/// belongs to the Amiga.
#[test]
fn tool_windows_are_not_modal_over_the_main_window() {
    let mut app = test_app();
    app.open_debugger();
    app.open_frame_analyzer();
    assert!(
        !app.modal_ui_active(),
        "tool panels must not gate main-window Amiga input"
    );
    assert!(
        !app.ui_handle_key(KeyCode::KeyS, None, None),
        "a main-window key is not claimed by a tool panel"
    );
    assert!(
        !app.ui_handle_key(KeyCode::Escape, None, None),
        "a main-window Escape reaches the Amiga"
    );
    assert!(app.debugger_panel.is_some());
    assert!(app.frame_analyzer_panel.is_some());

    // Both windows still borrow the cursor: an automatic re-grab while
    // one is open would trap the pointer its controls need.
    assert!(app.ui_wants_cursor());

    app.close_tool_panel(ToolPanelKind::FrameAnalyzer);
    assert!(app.frame_analyzer_panel.is_none());
    app.close_tool_panel(ToolPanelKind::Debugger);
    assert!(app.debugger_panel.is_none());
    assert!(!app.ui_wants_cursor());
}

#[test]
fn frame_analyzer_cursor_keys_move_selected_slot() {
    let mut app = test_app();
    app.open_frame_analyzer();
    app.frame_analyzer_step_frame();
    assert!(app.emu.bus().frame_bus_trace().is_some());
    assert!(app.ui_key_accepts_repeat(Some(ToolPanelKind::FrameAnalyzer), KeyCode::ArrowRight));
    assert!(!app.ui_key_accepts_repeat(Some(ToolPanelKind::FrameAnalyzer), KeyCode::KeyR));

    let (start_hpos, start_vpos) = match app.frame_analyzer_panel.as_ref() {
        Some(panel) => (panel.selected_hpos, panel.selected_vpos),
        _ => panic!("frame analyzer panel should be open"),
    };

    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowRight));
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowDown));
    match app.frame_analyzer_panel.as_ref() {
        Some(panel) => {
            assert_eq!(panel.selected_hpos, start_hpos + 1);
            assert_eq!(panel.selected_vpos, start_vpos + 1);
        }
        _ => panic!("frame analyzer panel should be open"),
    }

    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowLeft));
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowUp));
    match app.frame_analyzer_panel.as_ref() {
        Some(panel) => {
            assert_eq!(panel.selected_hpos, start_hpos);
            assert_eq!(panel.selected_vpos, start_vpos);
        }
        _ => panic!("frame analyzer panel should be open"),
    }

    if let Some(panel) = app.frame_analyzer_panel.as_mut() {
        panel.selected_hpos = 0;
        panel.selected_vpos = 0;
    }
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowLeft));
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowUp));
    match app.frame_analyzer_panel.as_ref() {
        Some(panel) => {
            assert_eq!(panel.selected_hpos, 0);
            assert_eq!(panel.selected_vpos, 0);
        }
        _ => panic!("frame analyzer panel should be open"),
    }

    let (max_hpos, max_vpos) = app
        .emu
        .bus()
        .frame_bus_trace()
        .map(|trace| {
            (
                trace.cols.saturating_sub(1).min(u16::MAX as usize) as u16,
                trace.rows.saturating_sub(1).min(u16::MAX as usize) as u16,
            )
        })
        .unwrap();
    if let Some(panel) = app.frame_analyzer_panel.as_mut() {
        panel.selected_hpos = max_hpos;
        panel.selected_vpos = max_vpos;
    }
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowRight));
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowDown));
    match app.frame_analyzer_panel.as_ref() {
        Some(panel) => {
            assert_eq!(panel.selected_hpos, max_hpos);
            assert_eq!(panel.selected_vpos, max_vpos);
        }
        _ => panic!("frame analyzer panel should be open"),
    }
}

#[test]
fn frame_analyzer_underlay_toggles_and_renders() {
    let mut app = test_app();
    app.open_frame_analyzer();
    app.frame_analyzer_step_frame();
    assert!(app.emu.bus().frame_bus_trace().is_some());

    // Off by default: no underlay is rendered or attached to the view.
    app.ensure_analyzer_underlay();
    assert_eq!(app.analyzer_underlay_rows, 0);
    let panel = app.frame_analyzer_panel.clone().unwrap();
    assert!(app.build_frame_analyzer_view(&panel).underlay.is_none());

    // The U key ticks the checkbox on.
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::KeyU));
    assert!(app
        .frame_analyzer_panel
        .as_ref()
        .is_some_and(|panel| panel.show_underlay));

    // With the box ticked a beam-space frame render is captured and
    // handed to the view, sized to the traced frame's scan.
    app.ensure_analyzer_underlay();
    assert!(app.analyzer_underlay_rows > 0);
    let panel = app.frame_analyzer_panel.clone().unwrap();
    let view = app.build_frame_analyzer_view(&panel);
    let underlay = view.underlay.expect("underlay attached to view");
    assert_eq!(underlay.rows, app.analyzer_underlay_rows);
    assert!(underlay.fb.len() >= FB_WIDTH * underlay.rows);

    // The render must not perturb emulated state: peeking the same frame
    // twice leaves the underlay cache keyed to the same traced frame.
    let frame = app.analyzer_underlay_frame;
    app.ensure_analyzer_underlay();
    assert_eq!(app.analyzer_underlay_frame, frame);

    // Toggling off via the control drops it from the view again.
    app.activate_ui_control(UiControl::AnalyzerUnderlay);
    let panel = app.frame_analyzer_panel.clone().unwrap();
    assert!(app.build_frame_analyzer_view(&panel).underlay.is_none());

    // Closing the analyzer releases the underlay buffers.
    app.close_tool_panel(ToolPanelKind::FrameAnalyzer);
    assert_eq!(app.analyzer_underlay_rows, 0);
    assert!(app.analyzer_underlay_input.is_none());
}

#[test]
fn frame_analyzer_cpu_wait_toggles_and_renders() {
    let mut app = test_app();
    app.open_frame_analyzer();
    app.frame_analyzer_step_frame();
    assert!(app.emu.bus().frame_bus_trace().is_some());

    // Off by default; the W key ticks the checkbox on.
    assert!(app
        .frame_analyzer_panel
        .as_ref()
        .is_some_and(|panel| !panel.show_cpu_wait));
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::KeyW));
    assert!(app
        .frame_analyzer_panel
        .as_ref()
        .is_some_and(|panel| panel.show_cpu_wait));

    // The view carries a wait grid the size of the owner grid, and every
    // waited clock in the grid is counted once in each breakdown.
    let panel = app.frame_analyzer_panel.clone().unwrap();
    let view = app.build_frame_analyzer_view(&panel);
    let trace = view.trace.expect("trace attached to view");
    assert_eq!(trace.cpu_waits.len(), trace.owners.len());
    let waited = trace.cpu_waits.iter().filter(|&&code| code != b'.').count() as u64;
    assert_eq!(waited, trace.cpu_wait_cck);
    assert_eq!(
        trace.cpu_wait_by_class.iter().sum::<u64>(),
        trace.cpu_wait_cck
    );
    assert_eq!(
        trace.cpu_wait_by_kind.iter().sum::<u64>(),
        trace.cpu_wait_cck
    );
    // A waited slot is never one the CPU owned.
    for (owner, wait) in trace.owners.iter().zip(trace.cpu_waits.iter()) {
        assert!(!(*owner == b'P' && *wait != b'.'));
    }
    // Toggling off via the control.
    app.activate_ui_control(UiControl::AnalyzerCpuWait);
    assert!(app
        .frame_analyzer_panel
        .as_ref()
        .is_some_and(|panel| !panel.show_cpu_wait));
}

#[test]
fn frame_analyzer_scrub_enable_snaps_predisplay_selection_to_frame_end() {
    let mut app = test_app();
    app.open_frame_analyzer();

    // Program a standard PAL display window. The analyzer reads the
    // frame-start register snapshot, so run two frames: the first ends
    // with a pre-write snapshot, the second starts after the writes.
    {
        let bus = app.emu.bus_mut();
        bus.custom_write(0x08E, 2, 0x2C81); // DIWSTRT
        bus.custom_write(0x090, 2, 0x2CC1); // DIWSTOP
    }
    app.frame_analyzer_step_frame();
    app.frame_analyzer_step_frame();
    let (max_vpos, max_hpos) = app
        .emu
        .bus()
        .frame_bus_trace()
        .map(|trace| (trace.rows as u16 - 1, trace.cols as u16 - 1))
        .expect("frame trace armed");

    // A fresh panel's selection sits at the DIW top-left corner, where the
    // CRT has drawn nothing: enabling scrub there would ghost the whole
    // picture, so the selection snaps to the end of the traced frame.
    let panel = app.frame_analyzer_panel.as_ref().unwrap();
    assert_eq!((panel.selected_vpos, panel.selected_hpos), (0x2C, 0x28));
    app.activate_ui_control(UiControl::AnalyzerScrub);
    let panel = app.frame_analyzer_panel.as_ref().unwrap();
    assert!(panel.show_scrub);
    assert_eq!(
        (panel.selected_vpos, panel.selected_hpos),
        (max_vpos, max_hpos)
    );

    // A selection inside the display window is a deliberate scrub point
    // and survives re-enabling scrub.
    app.activate_ui_control(UiControl::AnalyzerScrub);
    if let Some(panel) = app.frame_analyzer_panel.as_mut() {
        panel.selected_vpos = 100;
        panel.selected_hpos = 0x80;
    }
    app.activate_ui_control(UiControl::AnalyzerScrub);
    let panel = app.frame_analyzer_panel.as_ref().unwrap();
    assert!(panel.show_scrub);
    assert_eq!((panel.selected_vpos, panel.selected_hpos), (100, 0x80));
}

#[test]
fn frame_analyzer_scrub_enable_without_display_window_keeps_selection() {
    // No DIWSTRT/DIWSTOP programmed: there is no picture to reveal, so
    // enabling scrub leaves the selection alone.
    let mut app = test_app();
    app.open_frame_analyzer();
    app.frame_analyzer_step_frame();
    app.activate_ui_control(UiControl::AnalyzerScrub);
    let panel = app.frame_analyzer_panel.as_ref().unwrap();
    assert!(panel.show_scrub);
    assert_eq!((panel.selected_vpos, panel.selected_hpos), (0x2C, 0x28));
}

#[test]
fn mmio_watch_button_stops_on_a_device_register_write() {
    let mut app = test_app();
    // MOVE.W #$8020,$DFF096 (DMACON) a few instructions ahead of the PC.
    let pc = app.emu.machine.pc();
    let off = (pc as usize & 0x7FFFF) + 8;
    let mov: [u16; 4] = [0x33FC, 0x8020, 0x00DF, 0xF096];
    for (k, word) in mov.iter().enumerate() {
        app.emu.bus_mut().mem.rom[off + k * 2..off + k * 2 + 2]
            .copy_from_slice(&word.to_be_bytes());
    }

    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Break;
        panel.entry = "DFF096 write".to_string();
    }
    app.activate_ui_control(super::ui::UiControl::DebugMmioToggle);
    assert_eq!(
        app.emu.machine.ui_breaks().mmio_watches,
        [crate::debugger::MmioWatch::new(
            0xDF_F096,
            2,
            crate::debugger::WatchAccess::Write
        )]
    );
    let panel = app.debugger_panel.as_ref().unwrap();
    let view = app.build_debugger_view(panel);
    assert!(
        view.lines
            .iter()
            .any(|l| l.text == "  $DFF096-$DFF097 write"),
        "the Break tab lists the watch"
    );
    app.debugger_toggle_run();
    app.close_tool_panel(ToolPanelKind::Debugger);

    app.emu.step_frame().expect("frame");
    assert!(app.surface_debug_stop());
    assert!(app.paused);
    let stop = app.last_debug_stop.as_deref().unwrap();
    assert!(stop.starts_with("MMIO write $DFF096.W = $8020"), "{stop}");
}

#[test]
fn console_mwatch_toggles_and_lists_and_cdtrace_needs_a_cd32() {
    let mut app = test_app();
    app.open_console();
    let out = console_run(&mut app, "MWATCH B80000:40 read");
    assert_eq!(out, ["mmio watch $B80000-$B8003F read set"]);
    let out = console_run(&mut app, "BREAKS");
    assert!(
        out.iter().any(|l| l == "mwatch $B80000-$B8003F read"),
        "{out:?}"
    );
    let out = console_run(&mut app, "MW B80000:40");
    assert_eq!(out, ["mmio watch $B80000-$B8003F access removed"]);
    let out = console_run(&mut app, "MWATCH");
    assert!(out[0].starts_with('!'), "{out:?}");
    let out = console_run(&mut app, "CDTRACE");
    assert!(
        out[0].starts_with('!') && out[0].contains("Akiko"),
        "{out:?}"
    );
}

/// Type a command into the open console and return the lines it printed.
fn console_run(app: &mut super::App, cmd: &str) -> Vec<String> {
    if let Some(panel) = app.console_panel.as_mut() {
        panel.input = cmd.to_string();
    }
    let before = app
        .console_panel
        .as_ref()
        .map(|panel| panel.output.len() + 1) // +1 skips the echoed command
        .unwrap_or(0);
    app.console_submit();
    app.console_panel
        .as_ref()
        .map(|panel| panel.output.iter().skip(before).cloned().collect())
        .unwrap_or_default()
}

/// Lay a minimal exec world into chip RAM: ExecBase with a valid
/// ChkBase, a scheduled task, one ready task, and one library.
fn plant_exec_world(app: &mut super::App) {
    let bus = app.emu.bus_mut();
    bus.mem.overlay = false;
    let put32 = |ram: &mut [u8], addr: usize, v: u32| {
        ram[addr..addr + 4].copy_from_slice(&v.to_be_bytes());
    };
    let put_str = |ram: &mut [u8], addr: usize, s: &str| {
        ram[addr..addr + s.len()].copy_from_slice(s.as_bytes());
        ram[addr + s.len()] = 0;
    };
    let ram = &mut bus.mem.chip_ram;
    let base = 0x1000usize;
    put32(ram, 4, base as u32);
    put32(ram, base + 0x26, !(base as u32)); // ChkBase complement
                                             // ThisTask -> task at $2000 named "boot.task", state run.
    put32(ram, base + 0x114, 0x2000);
    put32(ram, 0x2000 + 10, 0x3000);
    put_str(ram, 0x3000, "boot.task");
    ram[0x2000 + 9] = 10; // pri
    ram[0x2000 + 15] = 2; // run
                          // TaskReady: one task named "helper" (list head at base+0x196).
    put32(ram, base + 0x196, 0x2100);
    put32(ram, 0x2100, (base + 0x196 + 4) as u32); // succ -> lh_Tail
    put32(ram, base + 0x196 + 4, 0);
    put32(ram, 0x2100 + 10, 0x3100);
    put_str(ram, 0x3100, "helper");
    ram[0x2100 + 15] = 3; // ready
                          // LibList: one library "exec.library" v40.10.
    put32(ram, base + 0x17A, 0x2200);
    put32(ram, 0x2200, (base + 0x17A + 4) as u32);
    put32(ram, base + 0x17A + 4, 0);
    put32(ram, 0x2200 + 10, 0x3200);
    put_str(ram, 0x3200, "exec.library");
    put32(ram, 0x2200 + 20, 0x0028_000A); // v40 r10
}

#[test]
fn console_watch_refuses_a_pc_qualifier_on_a_dma_class() {
    let mut app = test_app();
    app.open_console();
    // A DMA engine's access has no instruction behind it, so this pair
    // could only ever install a watch that never fires.
    let out = console_run(&mut app, "WATCH 20000 SPR3 PC=F80010");
    assert!(
        out.iter()
            .any(|l| l.contains("only qualifies CPU accesses")),
        "{out:?}"
    );
    assert!(app.emu.machine.ui_breaks().watches.is_empty());
    // A repeated qualifier is a typo, not a last-one-wins override.
    for cmd in ["WATCH 20010 CPU BLITTER", "WATCH 20010 PC=F80010 PC=F80020"] {
        let out = console_run(&mut app, cmd);
        assert!(
            out.iter().any(|l| l.contains("more than once")),
            "{cmd}: {out:?}"
        );
    }
    assert!(app.emu.machine.ui_breaks().watches.is_empty());
    // Either qualifier alone, and the CPU pairing, are accepted.
    for cmd in [
        "WATCH 20000 SPR3",
        "WATCH 20002 PC=F80010",
        "WATCH 20004 CPU PC=F80010",
    ] {
        let out = console_run(&mut app, cmd);
        assert!(out.iter().any(|l| l.contains("set")), "{cmd}: {out:?}");
    }
    assert_eq!(app.emu.machine.ui_breaks().watches.len(), 3);
}

#[test]
fn console_segments_walks_the_cli_module() {
    let mut app = test_app();
    app.open_console();
    plant_exec_world(&mut app);
    // Make ThisTask ($2000) a CLI process: NT_PROCESS, pr_CLI -> $4000
    // whose cli_Module is a two-hunk seglist at $8000 -> $9000.
    {
        let ram = &mut app.emu.bus_mut().mem.chip_ram;
        let put32 = |ram: &mut [u8], addr: usize, v: u32| {
            ram[addr..addr + 4].copy_from_slice(&v.to_be_bytes());
        };
        ram[0x2000 + 8] = 13; // NT_PROCESS
        put32(ram, 0x2000 + 0xAC, 0x4000 >> 2);
        put32(ram, 0x4000 + 0x3C, 0x8000 >> 2);
        put32(ram, 0x8000 - 4, 0x100);
        put32(ram, 0x8000, 0x9000 >> 2);
        put32(ram, 0x9000 - 4, 0x40);
        put32(ram, 0x9000, 0);
    }
    let out = console_run(&mut app, "SEGMENTS");
    assert!(
        out.iter().any(|l| l.contains("hunk 0: $008004..$0080FC")),
        "{out:?}"
    );
    assert!(
        out.iter().any(|l| l.contains("hunk 1: $009004..$00903C")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|l| l.contains("add-symbol-file") && l.contains("0x8004")),
        "{out:?}"
    );
}

#[test]
fn console_os_introspection_and_task_catch() {
    let mut app = test_app();
    app.open_console();
    plant_exec_world(&mut app);

    let out = console_run(&mut app, "TASKS");
    assert!(
        out.iter()
            .any(|l| l.starts_with('>') && l.contains("boot.task")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|l| l.contains("ready") && l.contains("helper")),
        "{out:?}"
    );
    let out = console_run(&mut app, "LIBS");
    assert!(
        out.iter()
            .any(|l| l.contains("v40.10") && l.contains("exec.library")),
        "{out:?}"
    );
    // An empty exec list reads as empty, not garbage.
    let out = console_run(&mut app, "PORTS");
    assert!(out.iter().any(|l| l.contains("empty")), "{out:?}");

    // Arm the task catch, then reschedule to a matching task: the stop
    // fires with the task's name on the next executed instruction.
    console_run(&mut app, "CATCHTASK HELPER");
    {
        let bus = app.emu.bus_mut();
        let addr = 0x1000 + 0x114;
        bus.mem.chip_ram[addr..addr + 4].copy_from_slice(&0x2100u32.to_be_bytes());
    }
    let out = console_run(&mut app, "S 1");
    assert!(
        out.iter().any(|l| l.contains("Task scheduled: helper")),
        "{out:?}"
    );
    // Clearing disarms it.
    console_run(&mut app, "CATCHTASK");
    assert!(app.emu.machine.ui_breaks().task_catch.is_none());
}

#[test]
fn console_who_accepts_a_rom_address() {
    let mut app = test_app();
    app.open_console();
    let out = console_run(&mut app, "WHO F80010");
    assert!(out.iter().any(|line| line.contains("$00F80010")), "{out:?}");
    assert!(!out.iter().any(|line| line.contains("usage:")), "{out:?}");
}

#[test]
fn console_execbase_dumps_the_scheduler_state() {
    let mut app = test_app();
    app.open_console();
    plant_exec_world(&mut app);
    {
        let ram = &mut app.emu.bus_mut().mem.chip_ram;
        let put32 = |ram: &mut [u8], addr: usize, v: u32| {
            ram[addr..addr + 4].copy_from_slice(&v.to_be_bytes());
        };
        let put16 = |ram: &mut [u8], addr: usize, v: u16| {
            ram[addr..addr + 2].copy_from_slice(&v.to_be_bytes());
        };
        let base = 0x1000usize;
        put32(ram, base + 0x118, 4242); // IdleCount
        put32(ram, base + 0x11C, 999); // DispCount
        put16(ram, base + 0x120, 4); // Quantum
        put16(ram, base + 0x124, 0x4000); // SysFlags: TQE
        ram[base + 0x126] = 0xFF; // IDNestCnt -1
        ram[base + 0x127] = 0x00; // TDNestCnt 0: one Forbid()
        put16(ram, base + 0x128, 0x0007); // AttnFlags: 68010/20/30
        put32(ram, base + 0x202, 0x8100_0009); // LastAlert
    }
    let out = console_run(&mut app, "EXECBASE");
    assert!(out[0].contains("ExecBase $001000"), "{out:?}");
    assert!(
        out.iter()
            .any(|l| l.contains("IdleCount 4242") && l.contains("DispCount 999")),
        "{out:?}"
    );
    assert!(
        out.iter().any(|l| l.contains("SysFlags $4000 (TQE)")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|l| l.contains("IDNestCnt -1 (interrupts enabled)")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|l| l.contains("TDNestCnt 0 (Forbid()den, nesting 1)")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|l| l.contains("AttnFlags $0007 (68010 68020 68030)")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|l| l.contains("ThisTask $002000  boot.task")),
        "{out:?}"
    );
    // The stored alert code comes back decoded, not just in hex.
    assert!(
        out.iter()
            .any(|l| l.starts_with("alert  $81000009") && l.contains("DEADEND")),
        "{out:?}"
    );

    // Exec's own "nothing has alerted" sentinel is -1, which reads as
    // such; a zeroed field is neither that sentinel nor a decodable
    // code, so it is reported raw.
    for (stored, expected) in [
        (0xFFFF_FFFFu32, "alert  none since reset"),
        (0, "alert  LastAlert $00000000"),
    ] {
        app.emu.bus_mut().mem.chip_ram[0x1202..0x1206].copy_from_slice(&stored.to_be_bytes());
        let out = console_run(&mut app, "EXECBASE");
        assert!(out.iter().any(|l| l == expected), "{stored:08X}: {out:?}");
    }

    // Before the OS is up the command says so rather than printing junk.
    app.emu.bus_mut().mem.chip_ram[4..8].copy_from_slice(&0u32.to_be_bytes());
    let out = console_run(&mut app, "EXEC");
    assert!(out[0].starts_with("!no ExecBase"), "{out:?}");
}

#[test]
fn console_task_dumps_one_task_by_default_address_or_name() {
    let mut app = test_app();
    app.open_console();
    plant_exec_world(&mut app);
    // ThisTask ($2000) is a CLI process with a one-hunk command loaded.
    {
        let ram = &mut app.emu.bus_mut().mem.chip_ram;
        let put32 = |ram: &mut [u8], addr: usize, v: u32| {
            ram[addr..addr + 4].copy_from_slice(&v.to_be_bytes());
        };
        ram[0x2000 + 8] = 13; // NT_PROCESS
        ram[0x2000 + 14] = 0x40; // tc_Flags: SWITCH
        put32(ram, 0x2000 + 0x12, 0x0000_FFFF); // tc_SigAlloc
        put32(ram, 0x2000 + 0x16, 0x0000_1000); // tc_SigWait
        put32(ram, 0x2000 + 0x36, 0x0000_7F00); // tc_SPReg
        put32(ram, 0x2000 + 0x3A, 0x0000_7000); // tc_SPLower
        put32(ram, 0x2000 + 0x3E, 0x0000_8000); // tc_SPUpper
        put32(ram, 0x2000 + 0x84, 4096); // pr_StackSize
        put32(ram, 0x2000 + 0x8C, 3); // pr_TaskNum
        put32(ram, 0x2000 + 0xAC, 0x4000 >> 2); // pr_CLI
        put32(ram, 0x4000 + 0x10, 0x4100 >> 2); // cli_CommandName
        ram[0x4100] = 11;
        ram[0x4101..0x410C].copy_from_slice(b"dh0:c/hello");
        put32(ram, 0x4000 + 0x3C, 0x8000 >> 2); // cli_Module
        put32(ram, 0x8000 - 4, 0x100);
        put32(ram, 0x8000, 0);
    }
    // Park the CPU's A7 in the task's stack: the running task's live
    // stack pointer is what the dump must measure against.
    app.emu.machine.debug_set_register(15, 0x0000_7C00);

    let out = console_run(&mut app, "TASK");
    assert!(
        out[0].contains("task $002000  boot.task  (process)")
            && out[0].contains("pri 10")
            && out[0].contains("state run"),
        "{out:?}"
    );
    assert!(out.iter().any(|l| l.contains("$40 (SWITCH)")), "{out:?}");
    assert!(
        out.iter()
            .any(|l| l.contains("alloc $0000FFFF") && l.contains("wait $00001000")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|l| l.contains("$007000-$008000 (4096 bytes)")
                && l.contains("sp $007C00 (live A7), 1024 used")),
        "{out:?}"
    );
    assert!(
        out.iter().any(|l| l.contains("CLI 3")
            && l.contains("\"hello\"")
            && l.contains("StackSize 4096")),
        "{out:?}"
    );
    assert!(
        out.iter().any(|l| l.contains("hunk 0  $008004..$0080FC")),
        "{out:?}"
    );

    // By name (case-insensitive) and by explicit address, and a
    // non-process task stops after the exec half.
    let by_name = console_run(&mut app, "TASK HELP");
    assert!(by_name[0].contains("task $002100  helper"), "{by_name:?}");
    assert!(
        !by_name.iter().any(|l| l.contains("proc ")),
        "a plain task has no process half: {by_name:?}"
    );
    // tc_SPReg is what a task exec has switched away from is measured by.
    assert!(by_name.iter().any(|l| l.contains("SPReg")), "{by_name:?}");
    let by_addr = console_run(&mut app, "TASK $2100");
    assert_eq!(by_addr[0], by_name[0]);
    let missing = console_run(&mut app, "TASK nosuchtask");
    assert!(missing[0].starts_with("!no task matches"), "{missing:?}");

    // An ambiguous name lists the candidates instead of guessing.
    {
        let ram = &mut app.emu.bus_mut().mem.chip_ram;
        ram[0x3000..0x3007].copy_from_slice(b"helper2");
        ram[0x3007] = 0;
    }
    let both = console_run(&mut app, "TASK helper");
    assert!(both[0].contains("matches several tasks"), "{both:?}");
    assert_eq!(both.len(), 4, "{both:?}");
}

#[test]
fn console_memlist_summarizes_exec_memory() {
    let mut app = test_app();
    app.open_console();
    plant_exec_world(&mut app);
    {
        let ram = &mut app.emu.bus_mut().mem.chip_ram;
        let put32 = |ram: &mut [u8], addr: usize, v: u32| {
            ram[addr..addr + 4].copy_from_slice(&v.to_be_bytes());
        };
        let put16 = |ram: &mut [u8], addr: usize, v: u16| {
            ram[addr..addr + 2].copy_from_slice(&v.to_be_bytes());
        };
        // One MemHeader at $5000 covering chip RAM, two free chunks.
        put32(ram, 0x1000 + 0x142, 0x5000); // MemList lh_Head
        put32(ram, 0x5000, 0x1000 + 0x142 + 4); // succ -> lh_Tail
        put32(ram, 0x1000 + 0x142 + 4, 0);
        put32(ram, 0x5000 + 10, 0x5100); // ln_Name
        ram[0x5100..0x5104].copy_from_slice(b"chip");
        ram[0x5104] = 0;
        ram[0x5000 + 9] = (-10i8) as u8; // ln_Pri
        put16(ram, 0x5000 + 0x0E, 0x0003); // PUBLIC | CHIP
        put32(ram, 0x5000 + 0x10, 0x6000); // mh_First
        put32(ram, 0x5000 + 0x14, 0x0000_0400); // mh_Lower
        put32(ram, 0x5000 + 0x18, 0x0008_0000); // mh_Upper
        put32(ram, 0x5000 + 0x1C, 0x0004_0000); // mh_Free
        put32(ram, 0x6000, 0x7000); // mc_Next
        put32(ram, 0x6004, 0x0001_0000); // mc_Bytes
        put32(ram, 0x7000, 0);
        put32(ram, 0x7004, 0x0003_0000);
    }
    let out = console_run(&mut app, "MEMLIST");
    assert!(
        out[0].contains("$000400-$080000")
            && out[0].contains("pri  -10")
            && out[0].ends_with("chip"),
        "{out:?}"
    );
    assert!(
        out[1].contains("PUBLIC CHIP")
            && out[1].contains("largest 196608")
            && out[1].contains("chunks 2"),
        "{out:?}"
    );
    assert!(
        out.last().unwrap().contains("free of") && out.last().unwrap().contains("1 region"),
        "{out:?}"
    );
}

#[test]
fn iomap_tab_navigation_and_jump() {
    let mut app = test_app();
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::IoMap;
    }
    assert_eq!(app.debugger_panel.as_ref().unwrap().iomap_sel, 0x096);
    app.debugger_iomap_move(1);
    assert_eq!(app.debugger_panel.as_ref().unwrap().iomap_sel, 0x098);
    app.debugger_iomap_move(-300); // clamps at the bank start
    assert_eq!(app.debugger_panel.as_ref().unwrap().iomap_sel, 0x000);

    // The $ box jumps by offset or full address.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry = "DFF180".to_string();
        panel.entry_active = true;
    }
    assert!(app.ui_handle_debugger_key(KeyCode::Enter));
    assert_eq!(app.debugger_panel.as_ref().unwrap().iomap_sel, 0x180);

    let panel = app.debugger_panel.clone().unwrap();
    let view = app.build_debugger_view(&panel);
    assert!(view
        .lines
        .iter()
        .any(|l| l.highlight && l.text.starts_with("$180 COLOR00")));
}

#[test]
fn console_blits_lists_frame_blit_records() {
    let mut app = test_app();
    app.open_console();
    app.open_frame_analyzer(); // arms the frame trace

    // Run a 2x2 D-only blit with blitter DMA enabled, then finish the
    // frame so the trace (with its blit record) becomes current.
    {
        let bus = app.emu.bus_mut();
        bus.mem.overlay = false;
        bus.custom_write(0x096, 2, 0x8240); // DMACON SET DMAEN|BLTEN
        bus.custom_write(0x040, 2, 0x01F0); // BLTCON0: USED, LF=$F0
        bus.custom_write(0x042, 2, 0x0000);
        bus.custom_write(0x044, 2, 0xFFFF);
        bus.custom_write(0x046, 2, 0xFFFF);
        bus.custom_write(0x074, 2, 0xBEEF); // BLTADAT
        bus.custom_write(0x066, 2, 0x0000); // BLTDMOD
        bus.custom_write(0x054, 4, 0x0006_0000); // BLTDPT
        bus.custom_write(0x058, 2, 0x0082); // BLTSIZE: 2 rows x 2 words
    }
    app.frame_analyzer_step_frame();

    let out = console_run(&mut app, "BLITS");
    assert!(out[0].contains("blit(s) in frame"), "{out:?}");
    assert!(
        out.iter()
            .any(|l| l.contains("2x2") && l.contains("con0 01F0")),
        "{out:?}"
    );
    assert!(out.iter().any(|l| l.contains("D $060000")), "{out:?}");
    // The record completed within the frame.
    assert!(
        out.iter()
            .any(|l| l.contains("->") && !l.contains("running")),
        "{out:?}"
    );

    // Selecting a slot inside the blit's beam span annotates it.
    let trace_blit = app
        .emu
        .bus()
        .frame_bus_trace()
        .and_then(|t| t.blits.first().cloned())
        .expect("a recorded blit");
    if let Some(panel) = app.frame_analyzer_panel.as_mut() {
        panel.selected_vpos = trace_blit.start.0;
        panel.selected_hpos = trace_blit.start.1;
    }
    let panel = app.frame_analyzer_panel.clone().unwrap();
    let view = app.build_frame_analyzer_view(&panel);
    let annotated = view.trace.unwrap().selected_blit.expect("blit annotation");
    assert!(annotated.contains("in blit #0"), "{annotated}");
}

#[test]
fn console_hunt_narrows_to_the_changed_word() {
    let mut app = test_app();
    app.open_console();
    app.emu.bus_mut().mem.overlay = false;

    // Plant a "lives counter" and snapshot.
    {
        let ram = &mut app.emu.bus_mut().mem.chip_ram;
        ram[0x60000..0x60002].copy_from_slice(&0x0003u16.to_be_bytes());
    }
    let out = console_run(&mut app, "HUNT START");
    assert!(out[0].contains("hunting 16-bit"), "{out:?}");

    // First filter: everything equal to 3 (the counter plus noise).
    let out = console_run(&mut app, "HUNT EQ 3");
    assert!(out[0].contains("candidate(s) remain"), "{out:?}");

    // "Lose a life", then narrow to values now equal to 2 -- only the
    // counter both was 3 and became 2.
    {
        let ram = &mut app.emu.bus_mut().mem.chip_ram;
        ram[0x60000..0x60002].copy_from_slice(&0x0002u16.to_be_bytes());
    }
    let out = console_run(&mut app, "HUNT EQ 2");
    assert!(out[0].starts_with("1 candidate(s) remain"), "{out:?}");
    let out = console_run(&mut app, "HUNT LIST");
    assert!(out.iter().any(|l| l.contains("$060000 = 0002")), "{out:?}");

    // SAME keeps it (nothing changed since the last filter); DIFF drops it.
    let out = console_run(&mut app, "HUNT SAME");
    assert!(out[0].starts_with("1 candidate"), "{out:?}");
    let out = console_run(&mut app, "HUNT DIFF");
    assert!(out[0].starts_with("0 candidate"), "{out:?}");
    console_run(&mut app, "HUNT OFF");
    assert!(app.hunt.is_none());
}

#[test]
fn console_trace_writes_disassembled_lines() {
    let mut app = test_app();
    app.open_console();
    let path = std::env::temp_dir().join(format!(
        "copperline-console-trace-{}.txt",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);

    let out = console_run(&mut app, &format!("TRACE START {}", path.display()));
    assert!(out[0].contains("tracing to"), "{out:?}");
    console_run(&mut app, "S 4");
    let out = console_run(&mut app, "TRACE");
    assert!(out[0].contains("lines so far"), "{out:?}");
    let out = console_run(&mut app, "TRACE STOP");
    assert!(out[0].contains("trace stopped: 4 lines"), "{out:?}");

    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    // Disassembled NOP sled with beam annotations.
    assert!(lines[0].contains("NOP") && lines[0].contains('['), "{text}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn console_wave_arms_captures_and_stops() {
    let mut app = test_app();
    app.open_console();
    let path = std::env::temp_dir().join(format!(
        "copperline-console-wave-{}.vcd",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);

    let out = console_run(&mut app, "WAVE");
    assert!(out[0].contains("no waveform capture"), "{out:?}");
    // Arm with order-free arguments: path, immediate trigger, a short
    // window, two signal groups.
    let out = console_run(
        &mut app,
        &format!("WAVE START {} NOW 300CCK BEAM,BUS", path.display()),
    );
    assert!(out[0].contains("waveform armed"), "{out:?}");
    assert!(out[0].contains("beam,bus"), "{out:?}");
    let out = console_run(&mut app, "WAVE");
    assert!(out[0].contains("waveform capturing"), "{out:?}");
    // A malformed trigger is rejected, not treated as a path.
    let out = console_run(&mut app, "WAVE START PC=ZZ");
    assert!(out[0].contains("bad trigger"), "{out:?}");

    // Stepping instructions advances the chipset past the 300 cck window.
    console_run(&mut app, "S 400");
    let out = console_run(&mut app, "WAVE");
    assert!(out[0].contains("waveform done"), "{out:?}");
    let out = console_run(&mut app, "WAVE STOP");
    assert!(out[0].contains("waveform stopped"), "{out:?}");

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("$enddefinitions $end"), "{text}");
    // Only the requested groups are declared.
    assert!(text.contains("$scope module beam $end"));
    assert!(text.contains("$scope module bus $end"));
    assert!(!text.contains("$scope module copper $end"));
    let _ = std::fs::remove_file(&path);

    // A pc= trigger stays armed until the CPU retires the instruction at
    // that address (a few NOPs ahead on the test machine's sled).
    let target = app.emu.machine.pc() + 16;
    let out = console_run(
        &mut app,
        &format!("WAVE START {} PC={target:X} 100CCK", path.display()),
    );
    assert!(out[0].contains("waveform armed"), "{out:?}");
    let out = console_run(&mut app, "WAVE");
    assert!(out[0].contains("waveform armed"), "{out:?}");
    console_run(&mut app, "S 20");
    let out = console_run(&mut app, "WAVE");
    assert!(
        out[0].contains("capturing") || out[0].contains("done"),
        "pc trigger did not fire: {out:?}"
    );
    console_run(&mut app, "WAVE STOP");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn double_fault_halt_surfaces_once() {
    let mut app = test_app();
    app.open_console();
    assert!(!app.surface_debug_stop());
    app.emu.machine.test_force_double_fault();
    // First poll reports and pauses; repeat polls stay quiet.
    assert!(app.surface_debug_stop());
    assert!(app.paused);
    assert!(app
        .last_debug_stop
        .as_deref()
        .is_some_and(|m| m.contains("double fault")));
    assert!(app
        .console_panel
        .as_ref()
        .is_some_and(|panel| panel.output.iter().any(|l| l.contains("double fault"))));
    assert!(!app.surface_debug_stop());
}

#[test]
fn console_catchalert_and_guru_decode() {
    let mut app = test_app();
    app.open_console();
    plant_exec_world(&mut app);

    // CATCHALERT toggles a breakpoint at ExecBase - 108 (Alert's LVO).
    let out = console_run(&mut app, "CATCHALERT");
    assert!(out[0].contains("exec Alert()"), "{out:?}");
    let lvo = 0x1000u32 - 108;
    assert!(app.emu.machine.ui_breaks().is_breakpoint(lvo));
    let out = console_run(&mut app, "CATCHALERT");
    assert!(out[0].contains("removed"), "{out:?}");
    assert!(!app.emu.machine.ui_breaks().is_breakpoint(lvo));

    // GURU decodes an explicit code and defaults to D7.
    let out = console_run(&mut app, "GURU 81000005");
    assert!(out[0].contains("DEADEND exec.library"), "{out:?}");
    console_run(&mut app, "SETREG D7 80000003");
    let out = console_run(&mut app, "GURU");
    assert!(out[0].contains("Address error"), "{out:?}");
}

#[test]
fn console_history_and_stack_walk() {
    let mut app = test_app();
    app.open_console();

    // Stepping with a debug window open records the retired PCs.
    let pc0 = app.emu.machine.pc();
    console_run(&mut app, "S 3");
    let out = console_run(&mut app, "HISTORY 4");
    assert!(
        out.iter()
            .any(|l| l.contains(&format!("{pc0:06X}")) && l.contains("NOP")),
        "{out:?}"
    );
    // The CPU tab mirrors a compact trail.
    app.open_debugger();
    let panel = app.debugger_panel.clone().unwrap();
    let view = app.build_debugger_view(&panel);
    assert!(
        view.lines.iter().any(|l| l.text.starts_with("recent ")),
        "recent-PC line missing"
    );

    // Stack walk: plant a BSR.S and a stack slot holding its return
    // address, then point A7 at it.
    {
        let bus = app.emu.bus_mut();
        bus.mem.overlay = false;
        bus.mem.chip_ram[0x8000..0x8002].copy_from_slice(&0x6104u16.to_be_bytes());
        bus.mem.chip_ram[0x9000..0x9004].copy_from_slice(&0x0000_8002u32.to_be_bytes());
    }
    console_run(&mut app, "SETREG A7 9000");
    let out = console_run(&mut app, "STACK");
    assert!(out[0].starts_with("#0 pc $"), "{out:?}");
    assert!(out.iter().any(|l| l.contains("#1 ret $008002")), "{out:?}");
}

#[test]
fn console_cpuwait_summarises_the_traced_frame() {
    let mut app = test_app();
    app.open_console();

    // Listed by HELP, and honest about needing a trace.
    let out = console_run(&mut app, "HELP");
    assert!(out.iter().any(|l| l.contains("cpuwait")), "{out:?}");
    let out = console_run(&mut app, "CPUWAIT");
    assert!(out[0].contains("no frame trace"), "{out:?}");

    // With a traced frame: the headline, and every listed class and PC
    // accounts for a share of the waited clocks.
    app.open_frame_analyzer();
    app.frame_analyzer_step_frame();
    let trace = app.emu.bus().frame_bus_trace().expect("traced frame");
    let (frame, waited) = (trace.frame, trace.cpu_wait_cck);
    let out = console_run(&mut app, "CPUWAIT");
    assert!(
        out[0].starts_with(&format!("frame {frame}: cpu waited {waited} cck")),
        "{out:?}"
    );
    let classes = out
        .iter()
        .filter(|l| {
            crate::bus::CPU_WAIT_CLASS_NAMES
                .iter()
                .any(|name| l.trim_start().starts_with(name))
        })
        .count();
    let pcs = out
        .iter()
        .filter(|l| l.trim_start().starts_with('$'))
        .count();
    if waited == 0 {
        assert_eq!((classes, pcs), (0, 0), "{out:?}");
    } else {
        assert!(classes >= 1 && pcs >= 1, "{out:?}");
    }
}

#[test]
fn console_inspection_and_stop_commands() {
    let mut app = test_app();
    app.open_console();
    assert!(app.paused, "opening the console pauses the machine");

    let out = console_run(&mut app, "HELP");
    assert!(out.iter().any(|l| l.contains("execution:")));

    // Stepping advances the PC through the ROM NOP sled.
    let pc0 = app.emu.machine.pc();
    let out = console_run(&mut app, "S 2");
    assert_eq!(app.emu.machine.pc(), pc0 + 4);
    assert!(out.last().unwrap().contains("pc $"), "{out:?}");

    let out = console_run(&mut app, "R");
    assert!(out.iter().any(|l| l.starts_with("D0-D7")));
    let out = console_run(&mut app, "D");
    assert!(out.iter().any(|l| l.contains("NOP")), "{out:?}");
    let out = console_run(&mut app, "M 0 20");
    assert_eq!(out.len(), 2, "{out:?}");
    let out = console_run(&mut app, "COPPER");
    assert!(out[0].contains("COP1LC"), "{out:?}");

    // Every stop kind toggles on, lists, and clears.
    console_run(&mut app, "B C01000");
    console_run(&mut app, "W C09580");
    console_run(&mut app, "RWATCH DMACON");
    console_run(&mut app, "BTRAP 100 40");
    console_run(&mut app, "CATCH TRAP 0");
    console_run(&mut app, "CBREAK C02000");
    let out = console_run(&mut app, "BREAKS");
    assert!(out.iter().any(|l| l.contains("break  $C01000")), "{out:?}");
    assert!(out.iter().any(|l| l.contains("watch  $C09580")), "{out:?}");
    assert!(out.iter().any(|l| l.contains("DMACON")), "{out:?}");
    assert!(out.iter().any(|l| l.contains("btrap  v100 h40")), "{out:?}");
    assert!(out.iter().any(|l| l.contains("TRAP #0")), "{out:?}");
    assert!(out.iter().any(|l| l.contains("cbreak $C02000")), "{out:?}");
    console_run(&mut app, "CLEARBREAKS");
    let out = console_run(&mut app, "BREAKS");
    assert!(out.iter().any(|l| l.contains("no breakpoints")), "{out:?}");

    // Errors come back prefixed for the accent colour.
    let out = console_run(&mut app, "BOGUS");
    assert!(out[0].starts_with('!'), "{out:?}");
}

#[test]
fn console_poke_takes_size_suffixes_and_byte_sequences() {
    let mut app = test_app();
    app.open_console();
    app.emu.bus_mut().mem.overlay = false;

    // The original word form, unchanged; an odd address is rounded down.
    let out = console_run(&mut app, "POKE 60001 BEEF");
    assert_eq!(out, ["poked BE EF -> $060000"]);
    assert_eq!(app.emu.bus().peek_word_any(0x60000), 0xBEEF);
    // Several values without a suffix are a byte sequence, at any address.
    let out = console_run(&mut app, "POKE 60011 12 34 56");
    assert_eq!(out, ["poked 12 34 56 -> $060011"]);
    assert_eq!(
        app.emu.machine.debug_read_memory(0x60010, 5),
        [0x00, 0x12, 0x34, 0x56, 0x00]
    );
    console_run(&mut app, "POKE.B 60021 $AB");
    assert_eq!(app.emu.machine.debug_read_memory(0x60021, 1), [0xAB]);
    console_run(&mut app, "poke.w 60030 1 CAFE");
    assert_eq!(app.emu.bus().peek_word_any(0x60030), 0x0001);
    assert_eq!(app.emu.bus().peek_word_any(0x60032), 0xCAFE);
    console_run(&mut app, "POKE.L 60041 DEADBEEF");
    assert_eq!(app.emu.bus().peek_word_any(0x60040), 0xDEAD);
    assert_eq!(app.emu.bus().peek_word_any(0x60042), 0xBEEF);

    // Values wider than the size, and ROM, are refused rather than truncated.
    let out = console_run(&mut app, "POKE 60050 123456");
    assert!(out[0].starts_with('!'), "{out:?}");
    assert_eq!(app.emu.bus().peek_word_any(0x60050), 0);
    let out = console_run(&mut app, "POKE.B 60050 123");
    assert!(out[0].starts_with('!'), "{out:?}");
    let out = console_run(&mut app, "POKE 60050 1 2 3G");
    assert!(out[0].starts_with('!'), "{out:?}");
    let out = console_run(&mut app, "POKE F80000 4E71");
    assert_eq!(out, ["!$F80000 is not writable RAM"]);
    let out = console_run(&mut app, "POKE");
    assert!(out[0].starts_with("!usage: POKE[.B|.W|.L]"), "{out:?}");

    // Like the control protocol's mem.write, a poke rebaselines the word
    // watches so it does not stop the machine itself.
    app.emu.machine.ui_toggle_watch(0x60060);
    console_run(&mut app, "POKE.B 60060 7F");
    assert_eq!(app.emu.machine.ui_breaks().watches[0].last, 0x7F00);
}

#[test]
fn console_modify_search_and_transport_commands() {
    let mut app = test_app();
    app.open_console();

    console_run(&mut app, "SETREG D3 CAFE");
    assert_eq!(app.emu.machine.d(3), 0xCAFE);

    // Drop the boot overlay so chip RAM is CPU-visible, then poke and
    // find the word back.
    app.emu.bus_mut().mem.overlay = false;
    console_run(&mut app, "POKE 60000 BEEF");
    assert_eq!(app.emu.bus().peek_word_any(0x60000), 0xBEEF);
    let out = console_run(&mut app, "FIND BEEF 50000");
    assert!(out[0].contains("found at $060000"), "{out:?}");

    // A START is taken through the machine's address bus, so on this
    // 24-bit fixture $2050000 sweeps from $050000 and reports the hit
    // above it. Unmasked it would name no region at all and restart from
    // the bottom of the map, reporting the earlier copy instead.
    console_run(&mut app, "POKE 40000 BEEF");
    let out = console_run(&mut app, "FIND BEEF 2050000");
    assert!(out[0].contains("found at $060000"), "{out:?}");
    let out = console_run(&mut app, "FIND BEEF 0");
    assert!(out[0].contains("found at $040000"), "{out:?}");

    // Run to an exact beam slot; the one-shot trap reports its position.
    let out = console_run(&mut app, "TOSLOT 50 30");
    assert!(
        out.iter().any(|l| l.contains("Beam trap at v50 h30")),
        "{out:?}"
    );

    // run/pause flip the host pause state.
    console_run(&mut app, "RUN");
    assert!(!app.paused);
    console_run(&mut app, "PAUSE");
    assert!(app.paused);

    // History recall, clear, and close.
    if let Some(panel) = app.console_panel.as_mut() {
        panel.history_step(-1);
        assert_eq!(panel.input, "PAUSE");
        panel.history_step(-1);
        assert_eq!(panel.input, "RUN");
        panel.history_step(1);
        assert_eq!(panel.input, "PAUSE");
        panel.history_step(1);
        assert_eq!(panel.input, "");
    }
    console_run(&mut app, "CLEAR");
    assert!(app
        .console_panel
        .as_ref()
        .is_some_and(|panel| panel.output.is_empty()));
    console_run(&mut app, "CLOSE");
    assert!(app.console_panel.is_none());
}

#[test]
fn beam_scrub_rides_the_underlay() {
    let mut app = test_app();
    app.open_frame_analyzer();
    app.frame_analyzer_step_frame();

    // Enabling scrub alone activates the underlay render and flags the
    // view for the up-to-the-beam crop.
    app.activate_ui_control(UiControl::AnalyzerScrub);
    assert!(app
        .frame_analyzer_panel
        .as_ref()
        .is_some_and(|panel| panel.show_scrub && panel.underlay_active()));
    app.ensure_analyzer_underlay();
    assert!(app.analyzer_underlay_rows > 0);
    let panel = app.frame_analyzer_panel.clone().unwrap();
    let view = app.build_frame_analyzer_view(&panel);
    assert!(view.scrub);
    assert!(view.underlay.is_some());

    // Turning the underlay off ends the scrub with it.
    app.activate_ui_control(UiControl::AnalyzerUnderlay);
    app.activate_ui_control(UiControl::AnalyzerUnderlay);
    assert!(app
        .frame_analyzer_panel
        .as_ref()
        .is_some_and(|panel| !panel.show_scrub && !panel.underlay_active()));
}

#[test]
fn beam_trap_gui_toggle_line_step_and_run_to_slot() {
    let mut app = test_app();
    app.open_debugger();

    // Break tab: a decimal "VPOS HPOS" entry toggles a beam trap.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Break;
        panel.entry = "100 40".to_string();
    }
    app.activate_ui_control(UiControl::DebugBeamToggle);
    assert_eq!(
        app.emu.bus().ui_beam_traps(),
        &[crate::bus::BeamTrap {
            vpos: 100,
            hpos: Some(40),
            once: false,
        }]
    );
    app.activate_ui_control(UiControl::DebugBeamToggle);
    assert!(app.emu.bus().ui_beam_traps().is_empty());

    // Line: run to the start of the next scanline. The stop reason
    // reports the exact beam position of the one-shot trap.
    let vpos_before = app.emu.bus().agnus.vpos;
    let frame_lines = app.emu.bus().agnus.current_frame_lines();
    app.activate_ui_control(UiControl::DebugRunLine);
    let expected = (vpos_before + 1) % frame_lines;
    assert_eq!(
        app.last_debug_stop.as_deref(),
        Some(format!("Beam trap at v{expected} h0").as_str())
    );
    assert!(app.emu.bus().ui_beam_traps().is_empty());

    // Analyzer: To slot runs until the beam reaches the selected slot.
    app.open_frame_analyzer();
    let (target_v, target_h) = {
        let bus = app.emu.bus();
        ((((bus.agnus.vpos + 2) % frame_lines) as u16), 30u16)
    };
    if let Some(panel) = app.frame_analyzer_panel.as_mut() {
        panel.selected_vpos = target_v;
        panel.selected_hpos = target_h;
    }
    app.activate_ui_control(UiControl::AnalyzerRunTo);
    assert_eq!(
        app.last_debug_stop.as_deref(),
        Some(format!("Beam trap at v{target_v} h{target_h}").as_str())
    );
}

#[test]
fn memory_tab_find_scroll_and_bitmap_toggle() {
    let mut app = test_app();
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Memory;
        panel.mem_addr = 0;
    }
    // Plant a pattern in chip RAM and find it from page zero. The boot
    // overlay would shadow chip RAM with ROM, so drop it like the
    // Kickstart boot path does.
    {
        let bus = app.emu.bus_mut();
        bus.mem.overlay = false;
        bus.mem.chip_ram[0x60000..0x60004].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    }
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry = "DEADBEEF".to_string();
    }
    app.activate_ui_control(UiControl::DebugMemFind);
    {
        let panel = app.debugger_panel.as_ref().unwrap();
        assert_eq!(panel.mem_last_find, Some(0x60000));
        assert_eq!(panel.mem_addr, 0x60000);
    }
    // Find again continues past the hit. The pattern is CPU-visible again
    // at each Agnus image repeat of the 512 KiB chip RAM (OCS Agnus decodes
    // only A1-A18, so the image recurs every $80000 across the $000000-
    // $1FFFFF chip window), then the search wraps back to the original.
    for expected in [0xE0000, 0x160000, 0x1E0000, 0x60000] {
        app.activate_ui_control(UiControl::DebugMemFind);
        assert_eq!(
            app.debugger_panel.as_ref().unwrap().mem_last_find,
            Some(expected)
        );
    }

    // Scrolling moves by 16-byte hex rows.
    app.debugger_mem_scroll(2);
    assert_eq!(app.debugger_panel.as_ref().unwrap().mem_addr, 0x60020);

    // Bits toggles the bitmap view; a decimal entry sets the stride.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry = "40".to_string();
    }
    app.activate_ui_control(UiControl::DebugMemBits);
    let panel = app.debugger_panel.clone().unwrap();
    assert!(panel.mem_view_bits);
    assert_eq!(panel.mem_bitmap_stride, 40);
    let view = app.build_debugger_view(&panel);
    let bitmap = view.bitmap.expect("bitmap view in Bits mode");
    assert_eq!(bitmap.stride, 40);
    assert_eq!(bitmap.rows, super::ui::mem_bitmap_rows());
    assert_eq!(bitmap.data.len(), 40 * bitmap.rows);

    // Bitmap-mode scrolling steps by the stride; toggling back restores
    // the hex view (and its 16-byte scroll step).
    let before = app.debugger_panel.as_ref().unwrap().mem_addr;
    app.debugger_mem_scroll(1);
    assert_eq!(app.debugger_panel.as_ref().unwrap().mem_addr, before + 40);
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry.clear();
    }
    app.activate_ui_control(UiControl::DebugMemBits);
    assert!(!app.debugger_panel.as_ref().unwrap().mem_view_bits);
}

/// Find sweeps the decoded memory map, so on a 32-bit CPU it reaches the
/// RAM banks past the 24-bit space -- here the CPU-slot accelerator bank at
/// $08000000. A search of a fixed 16 MiB span could never see them.
#[test]
fn memory_tab_find_reaches_ram_above_the_24_bit_space() {
    let mut app = test_app_with_audio_and_cpu(Box::new(NullSink), crate::config::CpuModel::M68030);
    app.emu.bus_mut().mem.fit_accel_ram(1024 * 1024);
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Memory;
        panel.mem_addr = 0;
    }
    app.emu.bus_mut().mem.accel_ram[0x4_0000..0x4_0004].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry = "DEADBEEF".to_string();
    }
    app.activate_ui_control(UiControl::DebugMemFind);
    let panel = app.debugger_panel.as_ref().unwrap();
    assert_eq!(
        panel.mem_last_find,
        Some(crate::memory::ACCEL_RAM_BASE as u32 + 0x4_0000)
    );
    assert_eq!(
        panel.mem_addr,
        crate::memory::ACCEL_RAM_BASE as u32 + 0x4_0000
    );
}

/// A full motherboard bank ends at $08000000, exactly where the CPU-slot
/// bank begins, so the two abut in the decoded map. The per-span reads run
/// one pattern short of a chunk past their span end precisely so a match
/// straddling that seam is still found, anchored in the bank it starts in.
#[test]
fn memory_tab_find_spans_two_abutting_ram_banks() {
    let mut app = test_app_with_audio_and_cpu(Box::new(NullSink), crate::config::CpuModel::M68030);
    {
        let mem = &mut app.emu.bus_mut().mem;
        mem.fit_mb_ram(4 * 1024 * 1024);
        mem.fit_accel_ram(1024 * 1024);
        assert_eq!(mem.mb_ram_base(), 0x07C0_0000);
        // DE AD in the last two bytes of the motherboard bank, BE EF in
        // the first two of the CPU-slot bank.
        let top = mem.mb_ram.len();
        mem.mb_ram[top - 2..].copy_from_slice(&[0xDE, 0xAD]);
        mem.accel_ram[..2].copy_from_slice(&[0xBE, 0xEF]);
    }
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Memory;
        panel.mem_addr = 0;
        panel.entry = "DEADBEEF".to_string();
    }
    app.activate_ui_control(UiControl::DebugMemFind);
    assert_eq!(
        app.debugger_panel.as_ref().unwrap().mem_last_find,
        Some(0x07FF_FFFE)
    );
}

#[test]
fn video_tab_layer_toggles_flip_bus_masks() {
    let mut app = test_app();
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Video;
    }
    assert_eq!(app.emu.bus().ui_layer_masks().planes, 0xFF);
    app.activate_ui_control(UiControl::DebugPlaneToggle(0));
    assert_eq!(app.emu.bus().ui_layer_masks().planes, 0xFE);
    app.activate_ui_control(UiControl::DebugSpriteToggle(3));
    assert_eq!(app.emu.bus().ui_layer_masks().sprites, 0xF7);

    // The Video view mirrors the masks for the toggle-row display.
    let panel = app.debugger_panel.clone().unwrap();
    let view = app.build_debugger_view(&panel);
    let video = view.video.expect("video view");
    assert_eq!(video.plane_mask, 0xFE);
    assert_eq!(video.sprite_mask, 0xF7);

    // Toggling back restores everything-visible.
    app.activate_ui_control(UiControl::DebugPlaneToggle(0));
    app.activate_ui_control(UiControl::DebugSpriteToggle(3));
    assert_eq!(
        app.emu.bus().ui_layer_masks(),
        crate::bus::UiLayerMasks::default()
    );
}

#[test]
fn exception_catchpoint_toggle_from_the_break_tab() {
    let mut app = test_app();
    app.open_debugger();
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Break;
        panel.entry = "trap 0".to_string();
    }
    app.activate_ui_control(UiControl::DebugCatchToggle);
    assert_eq!(app.emu.machine.ui_breaks().catches, vec![32]);

    // The Break tab lists it by name.
    let panel = app.debugger_panel.clone().unwrap();
    let view = app.build_debugger_view(&panel);
    assert!(view.lines.iter().any(|l| l.text.contains("TRAP #0")));

    // Toggling again removes it; Clear all also clears catches.
    app.activate_ui_control(UiControl::DebugCatchToggle);
    assert!(app.emu.machine.ui_breaks().catches.is_empty());
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry = "irq 3".to_string();
    }
    app.activate_ui_control(UiControl::DebugCatchToggle);
    assert_eq!(app.emu.machine.ui_breaks().catches, vec![27]);
    app.activate_ui_control(UiControl::DebugBreaksClear);
    assert!(app.emu.machine.ui_breaks().catches.is_empty());
}

#[test]
fn copper_breakpoint_toggle_and_copper_step_from_the_gui() {
    let mut app = test_app();
    app.open_debugger();

    // Copper tab: the entry address toggles a Copper breakpoint, and the
    // Break tab lists it.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Copper;
        panel.entry = "C01000".to_string();
    }
    app.activate_ui_control(UiControl::DebugCopperBreakToggle);
    assert_eq!(app.emu.bus().ui_copper_breaks(), &[0x00C0_1000]);
    app.activate_ui_control(UiControl::DebugCopperBreakToggle);
    assert!(app.emu.bus().ui_copper_breaks().is_empty());

    // CStep with an armed Copper list advances the retired count.
    {
        let bus = app.emu.bus_mut();
        let cop1 = 0x0400usize;
        let words: [u16; 6] = [0x0180, 0x0111, 0x0182, 0x0222, 0xFFFF, 0xFFFE];
        for (idx, word) in words.iter().enumerate() {
            bus.mem.chip_ram[cop1 + idx * 2..cop1 + idx * 2 + 2]
                .copy_from_slice(&word.to_be_bytes());
        }
        bus.agnus.dmacon |= 0x0280; // DMAEN | COPEN
        bus.copper.jump(cop1 as u32);
    }
    let before = app.emu.bus().copper_instructions_retired();
    app.activate_ui_control(UiControl::DebugCopperStep);
    assert!(app.emu.bus().copper_instructions_retired() > before);

    // The Copper tab view lists the register header and the live list.
    let panel = app.debugger_panel.clone().unwrap();
    let view = app.build_debugger_view(&panel);
    assert!(view.lines.iter().any(|l| l.text.contains("COP1LC")));
    assert!(view
        .lines
        .iter()
        .any(|l| l.text.contains("MOVE") || l.text.contains("WAIT") || l.text.contains("SKIP")));
}

#[test]
fn debugger_keys_step_and_pin_disassembly() {
    let mut app = test_app();
    app.open_debugger();

    // S steps one instruction while the entry box is unfocused.
    let pc_before = app.emu.machine.pc();
    assert!(app.ui_handle_debugger_key(KeyCode::KeyS));
    assert_eq!(app.emu.machine.pc(), pc_before.wrapping_add(2));

    // R toggles run; the explicit choice survives closing the panel.
    assert!(app.paused);
    assert!(app.ui_handle_debugger_key(KeyCode::KeyR));
    assert!(!app.paused);
    assert!(app.ui_handle_debugger_key(KeyCode::KeyR));
    assert!(app.paused);

    // On the CPU tab, Enter pins the disassembly origin to the typed
    // address; an empty box follows the PC again.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry_active = true;
        panel.entry = "FC0010".to_string();
    }
    assert!(app.ui_handle_debugger_key(KeyCode::Enter));
    match app.debugger_panel.as_ref() {
        Some(panel) => {
            assert_eq!(panel.disasm_addr, Some(0xFC0010));
            let view = app.build_debugger_view(panel);
            // Each disasm line carries a one-char breakpoint marker prefix.
            assert!(view.lines.iter().any(|l| l.text.contains("00FC0010")));
        }
        _ => panic!("debugger panel should be open"),
    }
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry_active = true;
        panel.entry.clear();
    }
    assert!(app.ui_handle_debugger_key(KeyCode::Enter));
    match app.debugger_panel.as_ref() {
        Some(panel) => assert_eq!(panel.disasm_addr, None),
        _ => panic!("debugger panel should be open"),
    }

    // While the entry box is focused, S types the register-name letter
    // 'S' (for SR/SP) into the box instead of stepping.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.entry_active = true;
        panel.entry.clear();
    }
    let pc_before = app.emu.machine.pc();
    assert!(app.ui_handle_debugger_key(KeyCode::KeyS));
    assert_eq!(app.emu.machine.pc(), pc_before);
    assert_eq!(
        app.debugger_panel.as_ref().map(|p| p.entry.as_str()),
        Some("S")
    );
}

#[test]
fn debugger_poke_writes_memory_and_registers() {
    let mut app = test_app();
    app.open_debugger();
    // Map chip RAM at $0 so the low test address is writable RAM, not the
    // boot ROM overlay.
    app.emu.machine.disable_overlay();

    // Memory tab: "ADDR VALUE" writes a word into chip RAM.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Memory;
        panel.entry = "2000 BEEF".to_string();
    }
    app.debugger_poke();
    assert_eq!(
        app.emu.machine.debug_read_memory(0x2000, 2),
        vec![0xBE, 0xEF]
    );

    // CPU tab: "REG VALUE" sets a register.
    if let Some(panel) = app.debugger_panel.as_mut() {
        panel.tab = super::ui::DebugTab::Cpu;
        panel.entry = "D3 12345678".to_string();
    }
    app.debugger_poke();
    assert_eq!(app.emu.machine.d(3), 0x1234_5678);
}

// --- dropped disk images -------------------------------------------------

fn temp_drop_path(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("copperline-drop-test-{nanos}-{counter}-{name}"))
}

/// A blank standard ADF written to a unique temp path (floppy inserts read
/// from the filesystem). Callers remove it when done.
fn temp_adf(name: &str) -> PathBuf {
    let path = temp_drop_path(name);
    std::fs::write(&path, vec![0u8; crate::floppy::ADF_SIZE]).unwrap();
    path
}

fn temp_drop_zip(name: &str, members: &[(&str, &[u8])]) -> PathBuf {
    use std::io::Write;
    let path = temp_drop_path(name);
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in members {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    path
}

#[test]
fn dropped_media_classifies_by_extension() {
    use super::{classify_dropped_media, DroppedMediaKind};
    let kind = |name: &str| classify_dropped_media(std::path::Path::new(name));
    assert_eq!(kind("game.adf"), DroppedMediaKind::Floppy);
    assert_eq!(kind("game.ADZ"), DroppedMediaKind::Floppy);
    assert_eq!(kind("game.dms"), DroppedMediaKind::Floppy);
    assert_eq!(kind("dump.scp"), DroppedMediaKind::Floppy);
    assert_eq!(kind("game.adf.gz"), DroppedMediaKind::Floppy);
    assert_eq!(kind("mystery"), DroppedMediaKind::Floppy);
    assert_eq!(kind("game.CUE"), DroppedMediaKind::Cd);
    assert_eq!(kind("game.iso"), DroppedMediaKind::Cd);
    assert_eq!(kind("game.NRG"), DroppedMediaKind::Cd);
    // A .chd that cannot be read is a CD, as it always was; one whose
    // metadata says hard disk goes where hard disks go.
    assert_eq!(kind("game.chd"), DroppedMediaKind::Cd);
    let chd = crate::harddrive::chd::tests::temp_path("drop.chd");
    crate::harddrive::chd::tests::write_hard_disk(&chd, 4, [3; 20]);
    assert_eq!(classify_dropped_media(&chd), DroppedMediaKind::HardDisk);
    let _ = std::fs::remove_file(&chd);
    assert_eq!(kind("disk.hdf"), DroppedMediaKind::HardDisk);
    assert_eq!(kind("disk.HDZ"), DroppedMediaKind::HardDisk);
    // A WinUAE VHD, which used to go to the floppy bay.
    assert_eq!(kind("Disk.VHD"), DroppedMediaKind::HardDisk);
    assert_eq!(kind("disk.img"), DroppedMediaKind::HardDisk);
    assert_eq!(kind("kick31.rom"), DroppedMediaKind::Rom);
    // ZIPs need an actual slave member to select WHDLoad; unreadable or
    // missing archives fall through to the floppy loader's error handling.
    assert_eq!(kind("game.lha"), DroppedMediaKind::WhdloadGame);
    assert_eq!(kind("Game.LHA"), DroppedMediaKind::WhdloadGame);
    assert_eq!(kind("game.lzh"), DroppedMediaKind::WhdloadGame);
    assert_eq!(kind("game.zip"), DroppedMediaKind::Floppy);
    assert_eq!(kind("game.ZIP"), DroppedMediaKind::Floppy);
    assert_eq!(kind("x.slave"), DroppedMediaKind::WhdloadGame);
    assert_eq!(kind("x.slav"), DroppedMediaKind::WhdloadGame);
}

#[test]
fn whdload_game_config_path_stores_a_slave_as_its_directory() {
    use super::whdload_game_config_path;
    // A bare .slave means the extracted package around it; archives and
    // directories are stored as given.
    assert_eq!(
        whdload_game_config_path(PathBuf::from("/games/Turrican/Turrican.slave")),
        PathBuf::from("/games/Turrican")
    );
    assert_eq!(
        whdload_game_config_path(PathBuf::from("/games/Turrican.lha")),
        PathBuf::from("/games/Turrican.lha")
    );
    assert_eq!(
        whdload_game_config_path(PathBuf::from("Turrican.slave")),
        PathBuf::from(".")
    );
}

#[test]
fn dropped_floppy_with_single_drive_inserts_directly() {
    let mut app = test_app();
    let adf = temp_adf("single.adf");
    app.handle_dropped_files(vec![adf.clone()]);
    assert!(app.emu.bus().floppy.disk_inserted(0));
    assert_eq!(app.disk_playlists[0], vec![adf.clone()]);
    assert!(app.ui.panel.is_none());
    assert!(app.osd.as_ref().unwrap().text.starts_with("DF0:"));
    std::fs::remove_file(&adf).unwrap();
}

#[test]
fn scheduled_disk_changes_apply_in_time_order_whatever_the_flag_order() {
    // `--insert-disk-after 0.02 df1 B --eject-disk-after 0.01 df1`: both
    // come due in the same step, and the eject must land first or it would
    // throw out the disk just inserted.
    let mut app = test_app();
    app.emu
        .bus_mut()
        .floppy
        .set_connected_drives([true, true, false, false]);
    let first = temp_adf("first.adf");
    let second = temp_adf("second.adf");
    app.emu
        .bus_mut()
        .floppy
        .insert_disk_image(1, first.clone(), true)
        .unwrap();
    app.pending_auto_disk_changes = vec![
        super::DiskChangeSpec {
            secs: 0.02,
            drive_idx: 1,
            change: super::DiskChange::Insert {
                path: second.clone(),
                write_protected: true,
            },
        },
        super::DiskChangeSpec {
            secs: 0.01,
            drive_idx: 1,
            change: super::DiskChange::Eject,
        },
    ];
    app.arm_scheduled_events();
    // Armed in time order, so the one-change-per-step netplay path takes
    // them in that order too.
    assert_eq!(app.auto_disk_changes[0].change, super::DiskChange::Eject);

    while app.emu.bus().emulated_seconds() < 0.03 {
        app.emu.step_frame().expect("frame");
    }
    app.fire_scheduled_events();
    assert!(app.auto_disk_changes.is_empty());
    let name = app.emu.bus().floppy.inserted_disk_name(1).unwrap();
    assert!(name.contains("second.adf"), "df1 holds {name}");
    std::fs::remove_file(&first).unwrap();
    std::fs::remove_file(&second).unwrap();
}

#[test]
fn scheduled_disk_eject_empties_the_drive_and_records_only_real_ejects() {
    let mut app = test_app();
    let adf = temp_adf("eject.adf");
    app.emu
        .bus_mut()
        .floppy
        .insert_disk_image(0, adf.clone(), true)
        .unwrap();
    app.input_recorder = Some(crate::inputrec::InputRecorder::new(0.0));
    // The second eject finds the drive already empty: a warning, nothing
    // recorded, and the drive stays empty.
    for _ in 0..2 {
        app.auto_disk_changes.push(super::ScheduledDiskChange {
            change_at_emulated_secs: 0.0,
            drive_idx: 0,
            change: super::DiskChange::Eject,
        });
    }
    app.fire_scheduled_events();
    assert!(app.auto_disk_changes.is_empty());
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    let script = app.input_recorder.take().unwrap().finish();
    assert_eq!(
        script.matches("eject-disk-after").count(),
        1,
        "only the real eject is recorded: {script}"
    );
    std::fs::remove_file(&adf).unwrap();
}

#[test]
fn dropped_zipped_adf_with_single_drive_inserts_directly() {
    let adf = vec![0x5a; crate::floppy::ADF_SIZE];
    for name in ["disk.zip", "disk.ZIP", "disk.adz"] {
        let mut app = test_app();
        let path = temp_drop_zip(name, &[("disk.adf", &adf)]);
        app.handle_dropped_files(vec![path.clone()]);
        assert!(app.emu.bus().floppy.disk_inserted(0), "{name}");
        assert_eq!(app.emu.bus().floppy.export_disk_image(0).unwrap(), adf);
        assert_eq!(app.disk_playlists[0], vec![path.clone()]);
        assert!(app.ui.panel.is_none());
        assert!(app.osd.as_ref().unwrap().text.starts_with("DF0:"));
        assert!(app.machine_config.whdload.game.is_none());
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn dropped_zip_ignores_macos_slave_metadata() {
    use super::{classify_dropped_media, DroppedMediaKind};
    let path = temp_drop_zip(
        "disk.zip",
        &[
            ("disk.adf", &vec![0; crate::floppy::ADF_SIZE]),
            ("__MACOSX/._Game.slave", b"resource fork"),
            ("._Game.slave", b"resource fork"),
        ],
    );
    assert_eq!(classify_dropped_media(&path), DroppedMediaKind::Floppy);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn dropped_zip_with_a_slave_remains_a_whdload_package() {
    use super::{classify_dropped_media, DroppedMediaKind};
    use crate::video::launcher::LauncherField;
    let path = temp_drop_zip(
        "package.ZIP",
        &[
            ("Disk.1", &vec![0; crate::floppy::ADF_SIZE]),
            ("Game/Game.SlAv", b"slave"),
        ],
    );
    assert_eq!(classify_dropped_media(&path), DroppedMediaKind::WhdloadGame);
    let mut app = test_app();
    app.open_launcher();
    app.handle_dropped_files(vec![path.clone()]);
    assert_eq!(
        app.launcher_state_mut()
            .unwrap()
            .setup
            .path(LauncherField::WhdloadGame),
        Some(path.as_path())
    );
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn dropped_floppies_with_multiple_drives_open_chooser() {
    let mut app = test_app();
    app.emu
        .bus_mut()
        .floppy
        .set_connected_drives([true, true, false, false]);
    let disks = vec![PathBuf::from("disk1.adf"), PathBuf::from("disk2.adf")];
    app.handle_dropped_files(disks.clone());
    // Nothing inserted yet; the chooser lists exactly the connected drives.
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    match &app.ui.panel {
        Some(Panel::DropChooser(state)) => {
            assert_eq!(state.disks, disks);
            assert_eq!(state.disk_label, "disk1.adf");
            let drives: Vec<usize> = state.drives.iter().map(|e| e.drive).collect();
            assert_eq!(drives, vec![0, 1]);
            assert_eq!(state.drives[0].label, "DF0 (empty)");
        }
        _ => panic!("drop chooser should be open"),
    }
}

#[test]
fn status_bar_right_click_toggles_only_the_mounted_floppy() {
    use winit::event::MouseButton;

    let mut app = test_app();
    app.emu.bus_mut().floppy.set_connected_drives([true; 4]);
    let first = temp_adf("first.adf");
    let second = temp_adf("second.adf");
    assert!(app.insert_disk_playlist(3, vec![first.clone(), second.clone()]));
    let layout = bar_layout(&app.media_bar());
    let centre = |r: super::Rect| ((r.x + r.w / 2) as i32, (r.y + r.h / 2) as i32);
    let disk = centre(layout.drive_load[3].unwrap());
    let swap = centre(layout.drive_swap[3].unwrap());
    let eject = centre(layout.drive_eject[3].unwrap());
    assert_eq!(app.media_bar().drives[3].write_protected, Some(true));
    app.press_status_bar(MouseButton::Right, disk);
    assert_eq!(app.media_bar().drives[3].write_protected, Some(false));
    assert_eq!(app.osd.as_ref().unwrap().text, "DF3: floppy unprotected");
    app.press_status_bar(MouseButton::Right, swap);
    app.press_status_bar(MouseButton::Right, eject);
    assert_eq!(app.disk_playlist_index[3], 0);
    assert_eq!(app.media_bar().drives[3].write_protected, Some(false));
    app.press_status_bar(MouseButton::Right, disk);
    assert_eq!(app.media_bar().drives[3].write_protected, Some(true));
    assert_eq!(app.osd.as_ref().unwrap().text, "DF3: floppy protected");

    app.press_status_bar(MouseButton::Right, disk);
    app.press_status_bar(MouseButton::Left, swap);
    assert_eq!(app.disk_playlist_index[3], 1);
    assert_eq!(app.media_bar().drives[3].write_protected, Some(true));
    app.press_status_bar(MouseButton::Left, eject);
    app.press_status_bar(MouseButton::Right, disk);
    assert_eq!(app.media_bar().drives[3].write_protected, None);
    assert_eq!(app.osd.as_ref().unwrap().text, "DF3: no disk");
    std::fs::remove_file(first).unwrap();
    std::fs::remove_file(second).unwrap();
}

#[test]
fn rewind_and_state_load_report_restored_writable_floppies() {
    let mut app = test_app();
    let disk = temp_adf("restore.adf");
    let state = temp_drop_path("restore.clstate");
    app.disk_write_protected[0] = false;
    assert!(app.insert_disk_playlist(0, vec![disk.clone()]));
    app.quick_save_state_at(7, Some(state.clone()));
    app.rewind_interval_frames = 2;
    app.toggle_rewind();
    for _ in 0..3 {
        app.emu.step_frame().unwrap();
    }

    app.toggle_disk_write_protection(0);
    assert_eq!(app.media_bar().drives[0].write_protected, Some(true));
    app.rewind_one_step();
    assert_eq!(app.media_bar().drives[0].write_protected, Some(false));
    let osd = app.osd.as_ref().unwrap();
    assert!(osd.text.starts_with("Rewind"));
    assert!(osd.text.contains("DF0 writable"));
    assert_eq!(osd.short.as_deref(), Some("DF0 writable"));

    app.toggle_disk_write_protection(0);
    app.quick_load_state_at(7, Some(state.clone()), None);
    assert_eq!(app.media_bar().drives[0].write_protected, Some(false));
    assert_eq!(
        app.osd.as_ref().unwrap().text,
        "Slot 7 loaded - DF0 writable"
    );
    std::fs::remove_file(state).unwrap();
    std::fs::remove_file(disk).unwrap();
}

#[test]
fn status_bar_cannot_unlock_an_archive_even_when_named_adf() {
    let mut app = test_app();
    let path = temp_drop_zip(
        "packed.adf",
        &[("disk.adf", &vec![0; crate::floppy::ADF_SIZE])],
    );
    app.disk_write_protected[0] = false;
    assert!(app.insert_disk_playlist(0, vec![path.clone()]));
    app.toggle_disk_write_protection(0);
    assert_eq!(app.osd.as_ref().unwrap().text, "DF0: read-only image");
    assert_eq!(app.media_bar().drives[0].write_protected, Some(true));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn drop_chooser_click_routes_playlist_to_drive() {
    let mut app = test_app();
    app.emu
        .bus_mut()
        .floppy
        .set_connected_drives([true, true, false, false]);
    let disk1 = temp_adf("multi1.adf");
    let disk2 = temp_adf("multi2.adf");
    app.handle_dropped_files(vec![disk1.clone(), disk2.clone()]);
    assert!(matches!(app.ui.panel, Some(Panel::DropChooser(_))));

    app.activate_ui_control(UiControl::DropDrive(1));
    assert!(app.ui.panel.is_none());
    assert!(app.emu.bus().floppy.disk_inserted(1));
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    assert_eq!(app.disk_playlists[1], vec![disk1.clone(), disk2.clone()]);
    assert_eq!(app.disk_playlist_index[1], 0);
    let osd = app.osd.as_ref().unwrap();
    assert!(osd.text.contains("(1/2)"));
    assert!(osd.wrap, "a floppy insert notice wraps long filenames");
    assert_eq!(
        app.mounted_floppy_label(1).unwrap(),
        format!("DF1: {}", disk1.file_name().unwrap().to_string_lossy())
    );
    app.swap_drive_disk(1);
    let osd = app.osd.as_ref().unwrap();
    assert!(osd.text.contains("(2/2)"));
    assert!(osd.wrap, "a floppy swap notice wraps long filenames");
    assert_eq!(
        app.mounted_floppy_label(1).unwrap(),
        format!("DF1: {}", disk2.file_name().unwrap().to_string_lossy())
    );
    std::fs::remove_file(&disk1).unwrap();
    std::fs::remove_file(&disk2).unwrap();
}

#[test]
fn drop_chooser_escape_cancels_without_insert() {
    let mut app = test_app();
    app.emu
        .bus_mut()
        .floppy
        .set_connected_drives([true, true, false, false]);
    app.handle_dropped_files(vec![PathBuf::from("disk.adf")]);
    assert!(matches!(app.ui.panel, Some(Panel::DropChooser(_))));

    assert!(app.ui_handle_key(KeyCode::Escape, None, None));
    assert!(app.ui.panel.is_none());
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    assert!(!app.emu.bus().floppy.disk_inserted(1));
}

#[test]
fn drop_chooser_digit_selects_listed_drive() {
    let mut app = test_app();
    // DF0 and DF2 connected: digit 2 must pick the second LISTED drive
    // (DF2), not literal DF1.
    app.emu
        .bus_mut()
        .floppy
        .set_connected_drives([true, false, true, false]);
    let adf = temp_adf("digit.adf");
    app.handle_dropped_files(vec![adf.clone()]);
    assert!(matches!(app.ui.panel, Some(Panel::DropChooser(_))));

    assert!(app.ui_handle_key(KeyCode::Digit2, None, None));
    assert!(app.ui.panel.is_none());
    assert!(app.emu.bus().floppy.disk_inserted(2));
    std::fs::remove_file(&adf).unwrap();
}

#[test]
fn dropped_hard_disk_shows_notice_only() {
    let mut app = test_app();
    app.handle_dropped_files(vec![PathBuf::from("system.hdf")]);
    assert!(app.ui.panel.is_none());
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    assert!(app.osd.as_ref().unwrap().text.contains("machine screen"));
}

#[test]
fn dropped_cue_without_cd_drive_shows_notice() {
    let mut app = test_app();
    app.handle_dropped_files(vec![PathBuf::from("game.cue")]);
    assert!(app.ui.panel.is_none());
    assert_eq!(
        app.osd.as_ref().map(|osd| osd.text.as_str()),
        Some("No CD drive on this machine")
    );
}

#[test]
fn drop_on_launcher_screen_is_refused() {
    let mut app = test_app();
    app.open_launcher();
    app.handle_dropped_files(vec![PathBuf::from("disk.adf")]);
    // The launcher (and its unsaved state) survives; nothing was inserted.
    assert!(matches!(app.ui.panel, Some(Panel::Launcher(_))));
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    assert!(app.osd.as_ref().unwrap().text.contains("machine screen"));
}

#[test]
fn whdload_package_dropped_on_launcher_fills_the_game_field() {
    use crate::video::launcher::LauncherField;
    let mut app = test_app();
    app.open_launcher();
    // A package plus a disk in one drop: the package lands in the setup
    // like a Browse would, the disk is still refused with the notice.
    app.handle_dropped_files(vec![
        PathBuf::from("/games/Turrican.lha"),
        PathBuf::from("disk.adf"),
    ]);
    match &app.ui.panel {
        Some(Panel::Launcher(state)) => {
            assert_eq!(
                state.setup.path(LauncherField::WhdloadGame),
                Some(std::path::Path::new("/games/Turrican.lha"))
            );
            assert!(state
                .status
                .as_ref()
                .is_some_and(|s| s.kind != crate::video::launcher::StatusKind::Error));
        }
        _ => panic!("launcher should stay open"),
    }
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    assert!(app.osd.as_ref().unwrap().text.contains("machine screen"));
}

#[test]
fn whdload_package_dropped_on_running_machine_reports_stage_failure() {
    let mut app = test_app();
    // Staging a package that does not exist fails before any machine is
    // touched: the session keeps running and the OSD reports the failure.
    app.handle_dropped_files(vec![PathBuf::from("/no/such/game.lha")]);
    assert!(app.ui.panel.is_none());
    let osd = app.osd.as_ref().expect("a failure lands on the OSD");
    assert!(osd.text.starts_with("WHDLoad failed:"), "{}", osd.text);
    assert!(
        app.machine_config.whdload.game.is_none(),
        "a failed boot must not store the game in the session config"
    );
}

#[test]
fn reset_drop_routes_whdload_before_checking_floppy_swaps() {
    let mut app = test_app();
    app.handle_dropped_files_at(
        vec![
            "/no/such/game.lha".into(),
            "one.adf".into(),
            "missing.adf".into(),
        ],
        DropTarget::InsertAndReset,
    );
    assert!(app
        .osd
        .as_ref()
        .unwrap()
        .text
        .starts_with("WHDLoad failed:"));
    assert!(!app.emu.bus().floppy.disk_inserted(0));
}

#[test]
fn dropped_files_coalesce_across_events() {
    let mut app = test_app();
    // One DroppedFile event per file lands in the pending list; the batch
    // is then handled as a single action.
    let first = temp_adf("batch-a.adf");
    let second = temp_adf("batch-b.adf");
    app.pending_dropped_files.push(first.clone());
    app.pending_dropped_files.push(second.clone());
    let files = std::mem::take(&mut app.pending_dropped_files);
    app.handle_dropped_files(files);
    // Single drive connected: both disks become DF0's playlist.
    assert_eq!(app.disk_playlists[0], [first.clone(), second.clone()]);
    std::fs::remove_file(first).unwrap();
    std::fs::remove_file(second).unwrap();
}

#[test]
fn native_wayland_drops_queued_together_stay_separate() {
    use super::wayland_data::DropEvent;
    let mut app = test_app();
    // Two whole drops completed before the main loop drained the receiver:
    // each is its own action, so the second replaces DF0's disk rather
    // than joining the first as one two-disk batch.
    let first = temp_adf("wayland-a.adf");
    let second = temp_adf("wayland-b.adf");
    let dropped = |path: &std::path::Path| DropEvent::Dropped {
        files: vec![path.to_owned()],
        x: 10.0,
        y: 10.0,
    };
    app.apply_wayland_drop_events(vec![
        DropEvent::Hovered { x: 10.0, y: 10.0 },
        dropped(&first),
        DropEvent::Hovered { x: 10.0, y: 10.0 },
        dropped(&second),
    ]);
    assert_eq!(app.disk_playlists[0], std::slice::from_ref(&second));
    std::fs::remove_file(first).unwrap();
    std::fs::remove_file(second).unwrap();
    assert!(app.pending_dropped_files.is_empty());
    assert!(!app.drop_hover);
}

#[test]
fn native_wayland_drag_hint_follows_hover_and_cancel() {
    use super::wayland_data::DropEvent;
    let mut app = test_app();
    app.apply_wayland_drop_events(vec![DropEvent::Hovered { x: 4.0, y: 5.0 }]);
    assert!(app.drop_hover);
    app.apply_wayland_drop_events(vec![DropEvent::Cancelled]);
    assert!(!app.drop_hover);
}

#[test]
fn native_wayland_drag_position_follows_the_pointer() {
    use super::wayland_data::DropEvent;
    let mut app = test_app();
    // No window here, so the logical surface position is taken at scale 1.
    app.apply_wayland_drop_events(vec![DropEvent::Hovered { x: 4.0, y: 5.0 }]);
    assert_eq!(
        app.drop_pointer,
        Some(winit::dpi::PhysicalPosition::new(4.0, 5.0))
    );
    app.apply_wayland_drop_events(vec![
        DropEvent::Moved { x: 6.0, y: 7.0 },
        DropEvent::Moved { x: 8.0, y: 9.0 },
    ]);
    assert_eq!(
        app.drop_pointer,
        Some(winit::dpi::PhysicalPosition::new(8.0, 9.0))
    );
    app.apply_wayland_drop_events(vec![DropEvent::Cancelled]);
    assert_eq!(app.drop_pointer, None);
    // A motion after the drag is gone steers nothing.
    app.apply_wayland_drop_events(vec![DropEvent::Moved { x: 1.0, y: 1.0 }]);
    assert_eq!(app.drop_pointer, None);
}

#[test]
fn drop_target_follows_the_zones_and_the_drive_buttons() {
    use super::app_media::drop_target_at;
    let mut media = test_app().media_bar();
    media.drives[1].connected = true;
    let height = present_height() as i32;
    assert_eq!(drop_target_at(None, &media), DropTarget::Insert);
    assert_eq!(drop_target_at(Some((10, 10)), &media), DropTarget::Insert);
    // The two halves of the display meet at its middle, margins included.
    assert_eq!(
        drop_target_at(Some((10, height / 2 - 1)), &media),
        DropTarget::Insert
    );
    assert_eq!(
        drop_target_at(Some((10, height / 2)), &media),
        DropTarget::InsertAndReset
    );
    assert_eq!(
        drop_target_at(Some((10, height - 1)), &media),
        DropTarget::InsertAndReset
    );
    // Below the display, each connected drive's buttons take its own drop.
    let layout = bar_layout(&media);
    for drive in 0..2 {
        for rect in [
            layout.drive_load[drive],
            layout.drive_swap[drive],
            layout.drive_eject[drive],
        ] {
            let rect = rect.expect("a connected drive has buttons");
            let centre = ((rect.x + rect.w / 2) as i32, (rect.y + rect.h / 2) as i32);
            assert_eq!(
                drop_target_at(Some(centre), &media),
                DropTarget::Drive(drive)
            );
        }
    }
    // The rest of the status bar inserts as usual.
    let power = power_button_rect();
    let centre = (
        (power.x + power.w / 2) as i32,
        (power.y + power.h / 2) as i32,
    );
    assert_eq!(drop_target_at(Some(centre), &media), DropTarget::Insert);
}

#[test]
fn dropped_floppy_on_the_reset_zone_boots_it_from_df0() {
    let mut app = test_app();
    app.emu
        .bus_mut()
        .floppy
        .set_connected_drives([true, true, false, false]);
    for _ in 0..3 {
        app.emu.step_frame().expect("frame");
    }
    // A cold boot clears chip RAM; a warm keyboard reset would not.
    app.emu.bus_mut().mem.chip_ram[0x4000..0x4004].copy_from_slice(b"CPLN");
    let adf = temp_adf("reset-zone.adf");
    app.handle_dropped_files_at(vec![adf.clone()], DropTarget::InsertAndReset);
    // DF0 even with a second drive: no chooser.
    assert!(app.ui.panel.is_none());
    assert!(app.emu.bus().floppy.disk_inserted(0));
    assert!(!app.emu.bus().floppy.disk_inserted(1));
    assert_eq!(app.disk_playlists[0], vec![adf.clone()]);
    assert!(app.powered_on);
    assert_eq!(app.emu.stats.frames, 0, "the machine starts over");
    assert_ne!(&app.emu.bus().mem.chip_ram[0x4000..0x4004], b"CPLN");
    let osd = &app.osd.as_ref().unwrap().text;
    assert!(osd.starts_with("Reset with DF0:"), "{osd}");
    std::fs::remove_file(&adf).unwrap();
}

#[test]
fn dropped_floppy_that_fails_to_load_on_the_reset_zone_does_not_reset() {
    let mut app = test_app();
    for _ in 0..3 {
        app.emu.step_frame().expect("frame");
    }
    app.handle_dropped_files_at(
        vec![PathBuf::from("/no/such/disk.adf")],
        DropTarget::InsertAndReset,
    );
    assert!(
        app.emu.stats.frames > 0,
        "the running machine is left alone"
    );
    assert!(app.osd.as_ref().unwrap().text.contains("load failed"));
}

#[test]
fn reset_zone_rejects_a_bad_floppy_anywhere_without_replacing_the_playlist() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.adf");
    let second = dir.path().join("second.adf");
    let bad = dir.path().join("broken.adf");
    for path in [&first, &second] {
        std::fs::write(path, vec![0u8; crate::floppy::ADF_SIZE]).unwrap();
    }
    std::fs::write(&bad, b"bad").unwrap();
    let mut app = test_app();
    let original = vec![first.clone(), second];
    app.handle_dropped_files_at(original.clone(), DropTarget::InsertAndReset);
    app.cycle_disk();
    app.emu.bus_mut().mem.chip_ram[0x4000] = 0x55;
    for paths in [vec![bad.clone()], vec![first, bad]] {
        app.handle_dropped_files_at(paths, DropTarget::InsertAndReset);
        assert_eq!(app.emu.bus().mem.chip_ram[0x4000], 0x55);
        assert_eq!(app.disk_playlists[0], original);
        assert_eq!(app.disk_playlist_index[0], 1);
        assert_eq!(
            app.emu.bus().floppy.inserted_disk_name(0).unwrap(),
            "second.adf"
        );
    }
    app.cycle_disk();
    assert_eq!(
        app.emu.bus().floppy.inserted_disk_name(0).unwrap(),
        "first.adf"
    );
}

#[test]
fn bad_first_floppy_does_not_mount_a_cd_from_the_same_reset_drop() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad.adf");
    let iso = dir.path().join("new.iso");
    std::fs::write(&bad, b"bad").unwrap();
    std::fs::write(&iso, vec![0; 32 * crate::cdrom::DATA_SECTOR_BYTES]).unwrap();
    let mut app = test_app();
    app.emu.bus_mut().akiko = Some(crate::akiko::Akiko::new());
    assert!(crate::cdrom::CdImage::load(&iso).is_ok());
    app.handle_dropped_files_at(vec![iso, bad], DropTarget::InsertAndReset);
    assert!(!app.emu.bus().cd_disc_inserted());
}

#[test]
fn failed_swap_retries_the_same_playlist_entry() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.adf");
    let next = dir.path().join("next.adf");
    std::fs::write(&first, vec![0; crate::floppy::ADF_SIZE]).unwrap();
    let mut app = test_app();
    assert!(app.insert_disk_playlist(0, vec![first, next.clone()]));
    app.cycle_disk();
    assert_eq!(app.disk_playlist_index[0], 0);
    std::fs::write(&next, vec![0; crate::floppy::ADF_SIZE]).unwrap();
    app.cycle_disk();
    assert_eq!(app.disk_playlist_index[0], 1);
    assert_eq!(
        app.emu.bus().floppy.inserted_disk_name(0).unwrap(),
        "next.adf"
    );
}

#[test]
fn reset_zone_switches_on_a_machine_that_is_off() {
    let mut app = test_app();
    app.power_off();
    assert!(!app.powered_on);
    let adf = temp_adf("reset-zone-off.adf");
    app.handle_dropped_files_at(vec![adf.clone()], DropTarget::InsertAndReset);
    assert!(app.powered_on);
    assert!(app.emu.bus().floppy.disk_inserted(0));
    std::fs::remove_file(&adf).unwrap();
}

#[test]
fn dropped_floppies_on_a_drive_button_skip_the_chooser() {
    let mut app = test_app();
    app.emu
        .bus_mut()
        .floppy
        .set_connected_drives([true, true, false, false]);
    let first = temp_adf("drive-button-1.adf");
    let second = temp_adf("drive-button-2.adf");
    app.handle_dropped_files_at(vec![first.clone(), second.clone()], DropTarget::Drive(1));
    assert!(app.ui.panel.is_none());
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    assert!(app.emu.bus().floppy.disk_inserted(1));
    assert_eq!(app.disk_playlists[1], vec![first.clone(), second.clone()]);
    std::fs::remove_file(&first).unwrap();
    std::fs::remove_file(&second).unwrap();
}

#[test]
fn reset_zone_leaves_the_machine_running_when_any_disk_fails() {
    // A floppy that loads and a CD the machine has no drive for: the reset
    // would boot without the CD, so there is none.
    let mut app = test_app();
    for _ in 0..3 {
        app.emu.step_frame().expect("frame");
    }
    let adf = temp_adf("reset-zone-mixed.adf");
    app.handle_dropped_files_at(
        vec![adf.clone(), PathBuf::from("game.cue")],
        DropTarget::InsertAndReset,
    );
    assert!(
        app.emu.bus().floppy.disk_inserted(0),
        "the floppy still goes in"
    );
    assert!(
        app.emu.stats.frames > 0,
        "the running machine is left alone"
    );
    std::fs::remove_file(&adf).unwrap();
}

#[cfg(feature = "fluxbridge")]
#[test]
fn reset_zone_refuses_a_configured_physical_df0_on_a_machine_that_is_off() {
    // Powered off, the machine has let go of the drive, so the bay is
    // empty; the power-on would take the drive back and throw the image
    // out. The drop is refused instead of booting nothing.
    let mut app = test_app();
    app.machine_config.floppy.df0 = Some(crate::config::RawFloppyDrive {
        bridge: Some("greaseweazle".to_string()),
        ..Default::default()
    });
    app.power_off();
    let adf = temp_adf("reset-zone-physical.adf");
    app.handle_dropped_files_at(vec![adf.clone()], DropTarget::InsertAndReset);
    assert!(!app.powered_on, "the machine stays off");
    assert!(!app.emu.bus().floppy.disk_inserted(0));
    assert_eq!(app.osd.as_ref().unwrap().text, "DF0: is a physical drive");
    // `off` hands the bay back to images.
    app.machine_config.floppy.df0.as_mut().unwrap().bridge = Some("off".to_string());
    app.handle_dropped_files_at(vec![adf.clone()], DropTarget::InsertAndReset);
    assert!(app.powered_on);
    assert!(app.emu.bus().floppy.disk_inserted(0));
    std::fs::remove_file(&adf).unwrap();
}

#[test]
fn drops_over_the_debugger_panels_land_on_no_zone() {
    use super::present::drop_position_on_layout;
    let pane = (100, 50, 800, 600);
    let layout = super::debug_present_layout(pane, false, None, None);
    let (dx, dy, dw, dh) = layout.display_dst;
    let at = |x: u32, y: u32| winit::dpi::PhysicalPosition::new(f64::from(x), f64::from(y));
    // Inside the display's pane, even beside the picture, a drop lands.
    assert!(drop_position_on_layout(&layout, Some(pane), at(dx + dw / 2, dy + dh / 2)).is_some());
    assert!(drop_position_on_layout(&layout, Some(pane), at(pane.0, dy + 1)).is_some());
    // Over the panels round the pane it lands nowhere, rather than being
    // pulled onto the display.
    assert_eq!(
        drop_position_on_layout(&layout, Some(pane), at(dx + dw / 2, pane.1 + pane.3 + 10)),
        None
    );
    assert_eq!(
        drop_position_on_layout(&layout, Some(pane), at(pane.0 + pane.2 + 10, dy + 1)),
        None
    );
    // Without a pane (the ordinary window) the letterbox is pulled in.
    assert!(drop_position_on_layout(&layout, None, at(dx + dw / 2, dy + dh + 10)).is_some());
}

#[test]
fn drop_zones_need_a_boot_drive_and_no_netplay() {
    let mut app = test_app();
    assert!(app.drop_zones_apply());
    app.emu
        .bus_mut()
        .floppy
        .set_connected_drives([false, true, false, false]);
    // Nothing to boot from without DF0: or a CD drive: drops just insert.
    assert!(!app.drop_zones_apply());
}

#[test]
fn drop_zones_are_off_while_input_is_recorded() {
    // A recorded script cannot say the machine was reset, so its replay
    // would put later input before the insert.
    let mut app = test_app();
    app.input_recorder = Some(crate::inputrec::InputRecorder::new(0.0));
    assert!(!app.drop_zones_apply());
}

/// Windowed control-protocol drain tests: a synthetic ControlHandle
/// (channel pair, no sockets) feeds commands straight into the same
/// drain `about_to_wait` runs, against the real App and emulator.
#[cfg(feature = "control")]
mod control_drain {
    use super::test_app;
    use crate::control::exec::parse_method;
    use crate::control::windowed::{ControlHandle, CtlMsg};
    use serde_json::{json, Value};
    use std::sync::mpsc::{Receiver, Sender};

    fn attached_app() -> (super::super::App, Sender<CtlMsg>, Receiver<String>) {
        let mut app = test_app();
        let (handle, cmd_tx, reply_rx) = ControlHandle::test_pair();
        app.attach_control(handle, &crate::control::Config::new(":0".into()));
        (app, cmd_tx, reply_rx)
    }

    pub(super) fn push(cmd_tx: &Sender<CtlMsg>, id: u64, method: &str, params: Value) {
        let req = parse_method(method, &params).expect("request should parse");
        cmd_tx.send(CtlMsg::Request { id: json!(id), req }).unwrap();
    }

    pub(super) fn reply(reply_rx: &Receiver<String>) -> Value {
        serde_json::from_str(&reply_rx.try_recv().expect("a reply should be queued"))
            .expect("replies are JSON")
    }

    #[test]
    fn drain_executes_core_ops_and_replies() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        push(&cmd_tx, 1, "regs.get", Value::Null);
        app.drain_control();
        let msg = reply(&reply_rx);
        assert_eq!(msg["id"], 1);
        assert_eq!(msg["result"]["pc"], app.emu.machine.pc());
    }

    #[test]
    fn ui_show_opens_each_native_tool_window() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        for (id, window) in [(1, "debugger"), (2, "console"), (3, "analyzer")] {
            push(&cmd_tx, id, "ui.show", json!({"window": window}));
            app.drain_control();
            let response = reply(&reply_rx);
            assert_eq!(response["result"]["window"], window);
            assert_eq!(response["result"]["shown"], true);
        }
        assert!(app.debugger_panel.is_some());
        assert!(app.console_panel.is_some());
        assert!(app.frame_analyzer_panel.is_some());
    }

    #[test]
    fn a_control_heatmap_request_takes_the_map_over_from_the_pane() {
        use crate::video::ui::{AnalyzerTab, UiControl};

        let (mut app, cmd_tx, reply_rx) = attached_app();
        app.open_frame_analyzer();
        app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
        assert!(
            app.heatmap_armed_by_panel,
            "entering the tab on an unarmed machine arms the map"
        );

        // A memory.heatmap request re-windows the map: the last window
        // request wins, and the map's lifecycle goes with it, so the pane
        // no longer releases the map when it closes.
        push(
            &cmd_tx,
            1,
            "memory.heatmap",
            json!({"enabled": true, "base": 1048576, "span": 1048576}),
        );
        app.drain_control();
        assert_eq!(reply(&reply_rx)["result"]["armed"], true);
        assert!(
            !app.heatmap_armed_by_panel,
            "the protocol owns the map after any memory.heatmap request"
        );
        app.close_tool_panel(super::super::ToolPanelKind::FrameAnalyzer);
        match app.emu.bus().heat_map() {
            Some(map) => assert_eq!(map.base(), 1048576),
            None => panic!("a protocol-owned map keeps recording after the pane closes"),
        }

        // Once the protocol disarms it, a preset click is an arming of an
        // unarmed map, and that arming is the pane's own to release.
        push(&cmd_tx, 2, "memory.heatmap", json!({"enabled": false}));
        app.drain_control();
        assert_eq!(reply(&reply_rx)["id"], 2);
        assert!(app.emu.bus().heat_map().is_none());
        // Entering the tab arms the map again (the pane's arming); the
        // protocol disarms once more, leaving the Memory tab open on an
        // unarmed map, which is the state the preset row exists to
        // recover from.
        app.open_frame_analyzer();
        app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
        push(&cmd_tx, 3, "memory.heatmap", json!({"enabled": false}));
        app.drain_control();
        assert_eq!(reply(&reply_rx)["id"], 3);
        assert!(app.emu.bus().heat_map().is_none());
        assert!(!app.heatmap_armed_by_panel);
        let chip = super::heat_preset_index(&app, "Chip");
        app.activate_ui_control(UiControl::AnalyzerHeatPreset(chip));
        assert!(
            app.heatmap_armed_by_panel,
            "arming an unarmed map from the preset row is the pane's arming"
        );
        assert_eq!(
            app.emu.bus().heat_map().map(|map| map.base()),
            Some(crate::memory::CHIP_RAM_BASE as u32)
        );
        app.close_tool_panel(super::super::ToolPanelKind::FrameAnalyzer);
        assert!(
            app.emu.bus().heat_map().is_none(),
            "the pane releases the arming it made"
        );
    }

    #[test]
    fn continue_completes_on_breakpoint_without_opening_the_debugger() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        let target = app.emu.machine.pc() + 16; // ahead in the NOP sled
        push(
            &cmd_tx,
            1,
            "break.add",
            json!({"kind": "pc", "addr": target}),
        );
        push(&cmd_tx, 2, "continue", json!({}));
        app.drain_control();
        assert_eq!(reply(&reply_rx)["result"]["id"], 1);
        assert!(!app.paused, "continue unpaused the machine");

        // Mimic the about_to_wait burst: step frames, surface stops.
        let mut stopped = false;
        for _ in 0..3 {
            app.emu.step_frame().unwrap();
            if app.surface_debug_stop() {
                stopped = true;
                break;
            }
        }
        assert!(stopped, "the planted breakpoint should stop the run");
        assert!(app.paused, "a remote stop pauses the machine");
        assert!(
            app.debugger_panel.is_none(),
            "a remote-driven stop must not commandeer the debugger window"
        );
        let stop = reply(&reply_rx);
        assert_eq!(stop["id"], 2);
        assert_eq!(stop["result"]["reason"], "breakpoint");
        assert_eq!(stop["result"]["pc"], target);
    }

    #[test]
    fn run_until_frame_target_completes_in_the_burst_check() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        let target = app.emu.bus().emulated_frames() + 2;
        push(&cmd_tx, 1, "run_until", json!({"frame": target}));
        app.drain_control();
        assert!(!app.paused);
        let mut completed = false;
        for _ in 0..4 {
            app.emu.step_frame().unwrap();
            if app.surface_debug_stop() {
                break;
            }
            if app.control_run_target_reached() {
                completed = true;
                break;
            }
        }
        assert!(completed, "the frame target should complete the run");
        assert!(app.paused);
        let stop = reply(&reply_rx);
        assert_eq!(stop["result"]["reason"], "target");
        assert!(stop["result"]["frame"].as_u64().unwrap() >= target);
    }

    #[test]
    fn a_scripted_pointer_target_gives_up_when_no_sprite_pointer_exists() {
        let (mut app, _cmd_tx, _reply_rx) = attached_app();
        app.arm_scripted_pointer_target(0.0, 300, 120, 0);
        // The target is a screenshot pixel, so it waits for a presented
        // frame. The NOP sled draws no sprites, so the first poll after
        // that has nothing to observe. It must clear the servo rather than
        // steering blind or retrying every frame for the rest of the run.
        for _ in 0..8 {
            app.emu.step_frame().unwrap();
            app.finish_render_for_current_frame();
            if app.present_placement.is_some() {
                break;
            }
        }
        assert!(app.present_placement.is_some(), "the sled presents a frame");
        app.fire_scheduled_events();
        assert!(
            !app.scripted_pointer_target_active() && app.auto_mouse_to.is_empty(),
            "a pointerless guest must not leave a servo armed"
        );
    }

    #[test]
    fn run_until_stable_frames_completes_in_the_burst_check() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        push(&cmd_tx, 1, "run_until", json!({"stable_frames": 2}));
        app.drain_control();
        assert!(!app.paused);
        let mut completed = false;
        for _ in 0..4 {
            app.emu.step_frame().unwrap();
            if app.surface_debug_stop() {
                break;
            }
            if app.control_run_target_reached() {
                completed = true;
                break;
            }
        }
        assert!(completed, "the NOP sled's still display should settle");
        assert!(app.paused);
        let stop = reply(&reply_rx);
        assert_eq!(stop["result"]["reason"], "target");
        assert!(
            stop["result"]["detail"]
                .as_str()
                .unwrap()
                .contains("stable for 2"),
            "{}",
            stop["result"]["detail"]
        );
    }

    #[test]
    fn user_pause_completes_a_pending_resume() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        push(&cmd_tx, 1, "continue", json!({}));
        app.drain_control();
        assert!(!app.paused);
        app.toggle_pause();
        assert!(app.paused);
        let stop = reply(&reply_rx);
        assert_eq!(stop["id"], 1);
        assert_eq!(stop["result"]["reason"], "user_pause");
    }

    #[test]
    fn injected_key_reaches_the_app_recorder() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        app.input_recorder = Some(crate::inputrec::InputRecorder::new(0.0));
        push(
            &cmd_tx,
            1,
            "input.key",
            json!({"rawkey": 0x45, "action": "press"}),
        );
        app.drain_control();
        let msg = reply(&reply_rx);
        assert!(msg["result"]["applied_at_seconds"].is_number());
        let recorder = app.input_recorder.take().unwrap();
        assert!(
            recorder.events_recorded() > 0,
            "the App recorder journals control-injected input"
        );
    }

    #[test]
    fn scheduled_tap_survives_windowed_connection_turnover() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        app.drain_control();
        push(
            &cmd_tx,
            1,
            "input.key",
            json!({"rawkey": 0x12, "action": "tap", "hold_ms": 80}),
        );
        app.drain_control();
        assert_eq!(reply(&reply_rx)["result"]["scheduled"], 1);
        assert!(app.emu.bus().keyboard.is_held(0x12));

        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        app.drain_control();

        for _ in 0..6 {
            app.emu.step_frame().unwrap();
            app.drain_control();
        }
        assert!(
            !app.emu.bus().keyboard.is_held(0x12),
            "the replacement connection must deliver the deferred release"
        );
    }

    #[test]
    fn windowed_reset_clears_future_input() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        push(
            &cmd_tx,
            1,
            "input.key",
            json!({"rawkey": 0x23, "action": "press", "at_seconds": 0.04}),
        );
        app.drain_control();
        assert_eq!(reply(&reply_rx)["result"]["scheduled"], 1);
        push(&cmd_tx, 2, "machine.reset", json!({"kind": "warm"}));
        app.drain_control();
        assert_eq!(reply(&reply_rx)["id"], 2);

        for _ in 0..6 {
            app.emu.step_frame().unwrap();
            app.drain_control();
        }
        assert!(
            !app.emu.bus().keyboard.is_held(0x23),
            "reset must discard input aimed at the old timeline"
        );
    }

    #[test]
    fn windowed_reset_still_ends_holds_whose_release_was_queued() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        let requests = [
            ("input.mouse", json!({"left": true, "middle": true})),
            ("input.mouse", json!({"left": false, "at_seconds": 0.1})),
            ("input.joy", json!({"port": 2, "up": true, "red": true})),
            (
                "input.joy",
                json!({"port": 2, "red": true, "at_seconds": 0.1}),
            ),
            ("machine.reset", json!({"kind": "warm"})),
        ];
        for (id, (method, params)) in (1..).zip(requests) {
            push(&cmd_tx, id, method, params);
            app.drain_control();
            assert_eq!(reply(&reply_rx)["id"], id);
        }

        for _ in 0..6 {
            app.emu.step_frame().unwrap();
            app.drain_control();
        }
        let ports = &app.emu.bus().input.ports;
        assert!(
            !ports[0].fire,
            "the queued left release landed at the reset"
        );
        assert!(ports[0].button3, "middle, never released, stays held");
        assert!(!ports[1].up, "the queued joystick state let go of up");
        assert!(ports[1].fire, "fire, held in every state, stays held");
        // The input pump re-asserts the scripted set every quantum, so the
        // release has to reach it as well as the port.
        assert!(!app.auto_joy_held[1].up);
        assert!(app.auto_joy_held[1].red);
    }

    #[test]
    fn windowed_state_load_clears_future_input() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        let path = std::env::temp_dir().join(format!(
            "copperline-control-scheduled-{}.clstate",
            std::process::id()
        ));
        push(
            &cmd_tx,
            1,
            "state.save",
            json!({"path": path.display().to_string()}),
        );
        app.drain_control();
        assert_eq!(reply(&reply_rx)["id"], 1);
        push(
            &cmd_tx,
            2,
            "input.key",
            json!({"rawkey": 0x24, "action": "press", "at_seconds": 0.04}),
        );
        app.drain_control();
        assert_eq!(reply(&reply_rx)["result"]["scheduled"], 1);
        push(
            &cmd_tx,
            3,
            "state.load",
            json!({"path": path.display().to_string()}),
        );
        app.drain_control();
        assert_eq!(reply(&reply_rx)["id"], 3);

        for _ in 0..6 {
            app.emu.step_frame().unwrap();
            app.drain_control();
        }
        std::fs::remove_file(path).ok();
        assert!(
            !app.emu.bus().keyboard.is_held(0x24),
            "state load must discard input aimed at the old timeline"
        );
    }

    #[test]
    fn connecting_arms_nothing_and_shutdown_requests_exit() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        app.drain_control();
        assert!(
            !app.emu.time_travel_enabled(),
            "connecting does not arm the reverse ring"
        );
        assert!(
            !app.emu.machine.ui_pc_history_enabled(),
            "connecting does not arm the PC history"
        );
        // Inspection, input and capture leave it that way.
        push(&cmd_tx, 1, "status", Value::Null);
        push(&cmd_tx, 2, "regs.get", Value::Null);
        push(&cmd_tx, 3, "capture.digest", Value::Null);
        app.drain_control();
        assert_eq!(reply(&reply_rx)["result"]["tt_armed"], false);
        assert!(!app.emu.time_travel_enabled());
        assert!(!app.emu.machine.ui_pc_history_enabled());

        cmd_tx.send(CtlMsg::Shutdown { id: json!(9) }).unwrap();
        app.drain_control();
        assert!(app.control_exit_requested());
        let msg = loop {
            let msg = reply(&reply_rx);
            if msg["id"] == 9 {
                break msg;
            }
        };
        assert_eq!(msg["id"], 9);
    }

    /// The reverse ring's identity, as far as a test can see it: its
    /// capture interval and the positions it has retained.
    fn ring_shape(app: &super::super::App) -> Option<(u64, usize, Option<u64>)> {
        app.emu
            .time_travel_ring()
            .map(|ring| (ring.interval_frames(), ring.len(), ring.oldest_pos()))
    }

    /// The reply to `id`, skipping anything queued before it.
    fn reply_to(reply_rx: &Receiver<String>, id: u64) -> Value {
        loop {
            let msg = reply(reply_rx);
            if msg["id"] == id {
                return msg;
            }
        }
    }

    #[test]
    fn the_first_break_add_arms_the_capture_and_disconnect_releases_it() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        let target = app.emu.machine.pc().wrapping_add(8) & 0x00FF_FFFF;
        push(
            &cmd_tx,
            1,
            "break.add",
            json!({"kind": "pc", "addr": target}),
        );
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 1)["result"]["id"], 1);
        assert!(app.emu.time_travel_enabled(), "break.add arms the ring");
        assert!(
            app.emu.machine.ui_pc_history_enabled(),
            "break.add arms the PC history"
        );
        assert_eq!(
            app.emu.time_travel_ring().map(|ring| ring.len()),
            Some(1),
            "the ring is anchored where the client armed it"
        );

        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert!(
            !app.emu.time_travel_enabled(),
            "the ring the client armed goes with it"
        );
        assert!(!app.emu.machine.ui_pc_history_enabled());
    }

    #[test]
    fn a_step_arms_the_capture_so_the_client_can_step_back_over_it() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        app.paused = true;
        let before = app.emu.retired_instructions();
        push(&cmd_tx, 1, "step", json!({"n": 2}));
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 1)["result"]["reason"], "step");
        assert!(app.emu.time_travel_enabled());
        assert!(app.emu.machine.ui_pc_history_enabled());

        push(&cmd_tx, 2, "reverse_step", json!({"n": 2}));
        app.drain_control();
        let back = reply_to(&reply_rx, 2);
        assert_eq!(back["result"]["reason"], "reverse");
        assert_eq!(
            back["result"]["retired_instructions"].as_u64(),
            Some(before),
            "history starts where the step armed it"
        );
    }

    #[test]
    fn a_reverse_step_before_any_history_arms_and_reports_none() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        // Run a little first, so instructions lie behind the position
        // the reverse step arms the ring at.
        app.emu.step_frame().unwrap();
        assert!(app.emu.retired_instructions() > 0);
        app.paused = true;
        push(&cmd_tx, 1, "reverse_step", json!({}));
        app.drain_control();
        assert_eq!(
            reply_to(&reply_rx, 1)["error"]["code"],
            crate::control::proto::HISTORY_EXHAUSTED,
            "nothing is recorded behind the position the ring was armed at"
        );
        assert!(app.emu.time_travel_enabled(), "the reverse method armed it");
        push(&cmd_tx, 2, "status", Value::Null);
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 2)["result"]["tt_armed"], true);
    }

    #[test]
    fn a_rewind_ring_survives_a_client_unchanged() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        app.toggle_rewind();
        assert!(app.rewind_armed);
        for _ in 0..(3 * app.rewind_interval_frames) {
            app.emu.step_frame().unwrap();
        }
        let shape = ring_shape(&app);
        assert!(
            shape.is_some_and(|(interval, len, _)| {
                interval == app.rewind_interval_frames && len > 1
            }),
            "the rewind ring is recording history: {shape:?}"
        );
        app.paused = true;

        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(
            &cmd_tx,
            1,
            "break.add",
            json!({"kind": "pc", "addr": "$F80100"}),
        );
        push(&cmd_tx, 2, "reverse_anchor", Value::Null);
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 2)["id"], 2);
        let (interval, len, oldest) = ring_shape(&app).expect("still armed");
        assert_eq!(
            (interval, oldest),
            (shape.unwrap().0, shape.unwrap().2),
            "the client uses the user's ring, interval and history"
        );
        assert_eq!(len, shape.unwrap().1 + 1, "plus the client's own anchor");

        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert_eq!(
            ring_shape(&app),
            Some((interval, len, oldest)),
            "rewind still holds the ring the client used"
        );
    }

    #[test]
    fn a_client_ring_turned_into_rewind_recording_stays_after_disconnect() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(&cmd_tx, 1, "reverse_anchor", Value::Null);
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 1)["id"], 1);
        assert!(app.emu.time_travel_enabled());

        // The user switches rewind on: the rewind recording joins the
        // ring's holders, restarting it at its own interval, and still
        // holds it once the client has gone.
        app.toggle_rewind();
        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert_eq!(
            app.emu
                .time_travel_ring()
                .map(|ring| ring.interval_frames()),
            Some(app.rewind_interval_frames),
            "rewind keeps recording at the user's interval"
        );
    }

    #[test]
    fn rewind_switched_off_under_a_client_leaves_the_client_holding_the_ring() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        app.toggle_rewind();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(&cmd_tx, 1, "pc_history", Value::Null);
        app.drain_control();
        assert!(reply_to(&reply_rx, 1)["result"]["pcs"].is_array());

        app.toggle_rewind();
        assert!(!app.rewind_armed);
        assert!(
            app.emu.time_travel_enabled(),
            "the client still holds the ring after rewind is switched off"
        );
        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert!(
            !app.emu.time_travel_enabled(),
            "with rewind off, the leaving client was the last holder"
        );
    }

    #[test]
    fn pc_history_stops_when_its_last_holder_leaves() {
        // The debugger armed it: the client leaves it on.
        let (mut app, cmd_tx, reply_rx) = attached_app();
        app.open_debugger();
        assert!(app.emu.machine.ui_pc_history_enabled());
        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(&cmd_tx, 1, "pc_history", Value::Null);
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 1)["id"], 1);
        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert!(
            app.emu.machine.ui_pc_history_enabled(),
            "the open debugger's PC history stays"
        );
        app.close_tool_panel(super::super::ToolPanelKind::Debugger);
        assert!(!app.emu.machine.ui_pc_history_enabled());

        // The client armed it: the debugger opening and closing in
        // between does not take it away, and the client's leaving does.
        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(&cmd_tx, 2, "pc_history", Value::Null);
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 2)["id"], 2);
        app.open_debugger();
        app.close_tool_panel(super::super::ToolPanelKind::Debugger);
        assert!(
            app.emu.machine.ui_pc_history_enabled(),
            "closing the debugger leaves a client's PC history recording"
        );
        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert!(!app.emu.machine.ui_pc_history_enabled());

        // The debugger armed it and closed while the client held it: the
        // client is left the last reader, and turns it off as it leaves.
        app.open_debugger();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(&cmd_tx, 3, "pc_history", Value::Null);
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 3)["id"], 3);
        app.close_tool_panel(super::super::ToolPanelKind::Debugger);
        assert!(app.emu.machine.ui_pc_history_enabled());
        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert!(!app.emu.machine.ui_pc_history_enabled());
    }

    #[test]
    fn state_load_rearms_only_a_holding_client() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        let path = std::env::temp_dir().join(format!(
            "copperline-control-lazy-rewind-{}.clstate",
            std::process::id()
        ));
        let path_param = json!({"path": path.display().to_string()});
        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(&cmd_tx, 1, "state.save", path_param.clone());
        push(&cmd_tx, 2, "state.load", path_param.clone());
        app.drain_control();
        assert!(reply_to(&reply_rx, 2)["result"].is_object());
        assert!(
            !app.emu.time_travel_enabled(),
            "a load does not arm the ring for a client that never asked"
        );

        app.paused = true;
        push(&cmd_tx, 3, "step", json!({"n": 3}));
        push(&cmd_tx, 4, "state.load", path_param);
        push(&cmd_tx, 5, "reverse_step", json!({}));
        app.drain_control();
        std::fs::remove_file(&path).ok();
        assert!(reply_to(&reply_rx, 4)["result"].is_object());
        assert_eq!(
            app.emu.time_travel_ring().map(|ring| ring.len()),
            Some(1),
            "the holder's ring restarts on the loaded timeline"
        );
        assert_eq!(
            reply_to(&reply_rx, 5)["error"]["code"],
            crate::control::proto::HISTORY_EXHAUSTED
        );
    }

    #[test]
    fn state_load_restarts_a_rewind_ring_the_client_does_not_hold() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        let path = std::env::temp_dir().join(format!(
            "copperline-control-rewind-load-{}.clstate",
            std::process::id()
        ));
        let path_param = json!({"path": path.display().to_string()});
        app.rewind_interval_frames = 1;
        app.toggle_rewind();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        for _ in 0..3 {
            app.emu.step_frame().unwrap();
        }
        push(&cmd_tx, 1, "state.save", path_param.clone());
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 1)["id"], 1);
        for _ in 0..3 {
            app.emu.step_frame().unwrap();
        }
        app.paused = true;
        push(&cmd_tx, 2, "state.load", path_param);
        push(&cmd_tx, 3, "reverse_step", json!({}));
        app.drain_control();
        std::fs::remove_file(&path).ok();
        assert!(reply_to(&reply_rx, 2)["result"].is_object());
        assert_eq!(
            reply_to(&reply_rx, 3)["error"]["code"],
            crate::control::proto::HISTORY_EXHAUSTED,
            "a reverse step after a load must not land on the old timeline"
        );
        assert_eq!(
            app.emu
                .time_travel_ring()
                .map(|ring| ring.interval_frames()),
            Some(1),
            "the rewind ring keeps its own interval"
        );
    }

    #[test]
    fn the_last_holder_leaving_releases_the_ring_a_client_armed() {
        // The client arms the ring, the debugger opens and keeps it past
        // the client's disconnect, and closing the debugger releases it.
        let (mut app, cmd_tx, reply_rx) = attached_app();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(&cmd_tx, 1, "reverse_anchor", Value::Null);
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 1)["id"], 1);
        app.open_debugger();
        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert!(app.emu.time_travel_enabled(), "the debugger still holds it");
        app.close_tool_panel(super::super::ToolPanelKind::Debugger);
        assert!(
            !app.emu.time_travel_enabled(),
            "with its last holder gone the ring is released"
        );
        assert!(!app.emu.machine.ui_pc_history_enabled());

        // Across a machine swap: the holders carry over to the new
        // machine, and the last of them leaving still releases it.
        cmd_tx.send(CtlMsg::Connected).unwrap();
        push(&cmd_tx, 2, "pc_history", Value::Null);
        app.drain_control();
        assert_eq!(reply_to(&reply_rx, 2)["id"], 2);
        app.open_debugger();
        let raw = crate::config::RawConfig::default();
        let cfg = crate::config::Config::try_from(raw.clone()).expect("default config");
        let emu = super::test_emulator(
            Box::new(crate::audio::NullSink),
            crate::config::CpuModel::M68000,
            &[],
        );
        app.run_machine(emu, &cfg, raw);
        assert!(app.emu.time_travel_enabled());
        assert!(app.emu.machine.ui_pc_history_enabled());
        app.close_tool_panel(super::super::ToolPanelKind::Debugger);
        assert!(app.emu.time_travel_enabled(), "the client still holds it");
        cmd_tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert!(!app.emu.time_travel_enabled());
        assert!(!app.emu.machine.ui_pc_history_enabled());
    }

    #[test]
    fn a_refused_break_add_arms_nothing() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        cmd_tx.send(CtlMsg::Connected).unwrap();
        let target = app.emu.machine.pc().wrapping_add(8) & 0x00FF_FFFF;
        app.emu.machine.ui_set_breakpoint(target, None, 0);
        push(
            &cmd_tx,
            1,
            "break.add",
            json!({"kind": "pc", "addr": target}),
        );
        app.drain_control();
        assert_eq!(
            reply_to(&reply_rx, 1)["error"]["code"],
            crate::control::proto::INVALID_PARAMS,
            "the point is already set"
        );
        assert!(!app.emu.time_travel_enabled());
        assert!(!app.emu.machine.ui_pc_history_enabled());
    }

    #[test]
    fn step_requires_a_paused_machine_and_advances_it() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        // test_app starts unpaused: step must refuse.
        push(&cmd_tx, 1, "step", json!({"n": 2}));
        app.drain_control();
        assert_eq!(
            reply(&reply_rx)["error"]["code"],
            crate::control::proto::INVALID_STATE
        );

        app.paused = true;
        let before = app.emu.machine.pc();
        push(&cmd_tx, 2, "step", json!({"n": 2}));
        app.drain_control();
        let stop = reply(&reply_rx);
        assert_eq!(stop["result"]["reason"], "step");
        assert_eq!(stop["result"]["pc"], before + 4, "two NOPs retired");
        assert!(app.paused, "sync steps leave the machine paused");
    }

    #[test]
    fn frame_subscription_streams_from_the_windowed_sampler() {
        let (mut app, cmd_tx, reply_rx) = attached_app();
        push(
            &cmd_tx,
            1,
            "events.subscribe",
            json!({"events": ["frame"], "frame_interval": 1}),
        );
        app.drain_control();
        assert_eq!(reply(&reply_rx)["result"]["active"], json!(["frame"]));

        for _ in 0..3 {
            app.emu.step_frame().unwrap();
            app.control_emit_events();
        }
        let mut notifications = Vec::new();
        while let Ok(line) = reply_rx.try_recv() {
            notifications.push(serde_json::from_str::<Value>(&line).unwrap());
        }
        let notification = notifications
            .last()
            .expect("at least one hardware frame should complete");
        assert_eq!(notification["method"], "event.frame");
        assert_eq!(
            notification["params"]["position"]["frame"],
            app.emu.bus().emulated_frames()
        );
    }
}

#[test]
fn a_missing_rom_reads_as_a_failure_with_a_shortened_path() {
    // A config naming a ROM that is not there must say so, not read like a
    // progress message, and must not run the whole path past the panel. A
    // synthetic NotFound cause keeps this deterministic and off the filesystem.
    let cause = std::io::Error::new(std::io::ErrorKind::NotFound, "no such file");
    let err = anyhow::Error::new(cause)
        .context("reading ROM /Users/me/Desktop/Amiga/kickstarts/roms/kick31.rom".to_string());

    // The cause is what says it failed, so it must survive; the path is
    // shortened to keep the whole line inside the panel.
    let status = short_status_error(&err);
    assert!(
        status.starts_with("Reading ROM .../roms/kick31.rom:"),
        "{status}"
    );
    assert!(status.contains("no such file"), "{status}");
    assert!(!status.contains("/Users/me/Desktop"), "{status}");
    assert!(status.chars().count() <= 80, "{status}");
}

#[test]
fn status_paths_keep_the_file_name() {
    // Short paths are left alone.
    let short = "unable to read ROM roms/kick.rom";
    assert_eq!(shorten_status_paths(short), short);

    // A long Unix path collapses to its file name.
    let unix = "unable to read ROM /Users/me/Desktop/Amiga/roms/kickstart31.rom";
    let out = shorten_status_paths(unix);
    assert!(out.ends_with("kickstart31.rom"), "{out}");
    assert!(out.contains("..."), "{out}");

    // A long Windows path keeps its separator and file name.
    let win = r"unable to read ROM C:\Users\me\Documents\Amiga\roms\kickstart31.rom";
    let out = shorten_status_paths(win);
    assert!(out.ends_with("kickstart31.rom"), "{out}");
    assert!(out.contains('\\'), "{out}");

    // A path containing spaces is clipped as one span, not split apart into
    // several "..." fragments, and the cause after it survives.
    let spaced = "reading ROM /Users/me/My Amiga Roms/kickstart31.rom: no such file";
    let out = shorten_status_paths(spaced);
    assert!(out.contains("kickstart31.rom"), "{out}");
    assert!(out.ends_with(": no such file"), "{out}");
    assert_eq!(out.matches("...").count(), 1, "{out}");

    // The cause is kept behind the "reading ROM" context (Display's ": " chain).
    let with_cause =
        "unable to read extended ROM /Users/me/Desktop/Amiga/roms/cd32ext.rom: No such file";
    let out = shorten_status_paths(with_cause);
    assert!(out.contains("cd32ext.rom: No such file"), "{out}");
}

// --- windowless capture runs ----------------------------------------------

/// A unique temp path for a windowless-capture output artifact.
fn temp_capture_path(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("copperline-headless-{nanos}-{counter}-{name}"))
}

#[test]
fn windowless_screenshot_run_saves_png_and_exits() {
    let path = temp_capture_path("shot.png");
    let mut app = test_app();
    app.pending_auto_shot = vec![(0.04, path.clone())];
    app.run_headless().expect("windowless screenshot run");
    let data = std::fs::read(&path).expect("screenshot file written");
    assert!(
        data.starts_with(b"\x89PNG\r\n\x1a\n"),
        "screenshot should be a PNG, got {} bytes",
        data.len()
    );
    std::fs::remove_file(&path).ok();
}

#[test]
fn windowless_run_saves_every_scheduled_screenshot_before_exiting() {
    // Repeated --screenshot-after captures all fire, and the run ends on
    // the latest one rather than the last one written on the command line.
    let early = temp_capture_path("multi-early.png");
    let late = temp_capture_path("multi-late.png");
    let state = temp_capture_path("multi.clstate");
    let mut app = test_app();
    app.pending_auto_shot = vec![(0.12, late.clone()), (0.04, early.clone())];
    app.pending_auto_save_state = vec![(0.08, state.clone())];
    app.run_headless().expect("windowless multi-capture run");

    for path in [&early, &late] {
        let data = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(
            data.starts_with(b"\x89PNG\r\n\x1a\n"),
            "{} should be a PNG, got {} bytes",
            path.display(),
            data.len()
        );
    }
    assert!(
        state.exists(),
        "a save state scheduled between two screenshots still fires"
    );

    std::fs::remove_file(&early).ok();
    std::fs::remove_file(&late).ok();
    std::fs::remove_file(&state).ok();
}

#[test]
fn windowless_frame_dump_run_saves_frames_and_exits() {
    let dir = temp_capture_path("dump");
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = test_app();
    app.pending_frame_dump = Some(super::FrameDumpSpec {
        dir: dir.clone(),
        start_secs: 0.0,
        count: 2,
    });
    app.run_headless().expect("windowless frame dump run");
    assert!(dir.join("frame-000000.png").exists());
    assert!(dir.join("frame-000001.png").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn windowless_run_fires_scheduled_input_and_flushes_recording() {
    let shot = temp_capture_path("input-shot.png");
    let script = temp_capture_path("session.clscript");
    let mut app = test_app();
    app.pending_auto_shot = vec![(0.2, shot.clone())];
    app.pending_auto_keys.push(super::KeyPressSpec {
        secs: 0.04,
        rawkey: 0x45,
        hold_ms: 40,
    });
    app.input_recorder = Some(crate::inputrec::InputRecorder::new(0.0));
    app.record_input_path = Some(script.clone());
    app.run_headless()
        .expect("windowless run with scheduled input");
    let text = std::fs::read_to_string(&script).expect("recorded script written");
    assert!(
        text.contains("key-after") && text.contains("0x45"),
        "scheduled key should be recorded: {text}"
    );
    std::fs::remove_file(&shot).ok();
    std::fs::remove_file(&script).ok();
}

/// The clip ring through the app: presented frames enter at the clip
/// rate through the screenshot geometry, and Save Clip as GIF writes a
/// file the gif decoder reads back with the ring's frames at the
/// capture's shape.
#[test]
fn clip_ring_captures_presented_frames_and_saves_a_gif() {
    let mut app = test_app();
    let path = temp_capture_path("clip.gif");
    let mut rendered_frames = 0;
    let mut quanta = 0;
    while rendered_frames < 6 {
        app.emu.step_frame().expect("step frame");
        let rendered = if app.render_worker.is_some() {
            app.finish_render_for_current_frame()
        } else {
            app.render_emulated_frame_if_needed()
        };
        app.capture_clip_frame(rendered);
        if rendered {
            rendered_frames += 1;
        }
        quanta += 1;
        assert!(
            quanta <= 24,
            "fixture should keep producing renderable frames"
        );
    }
    let ring = app
        .clip_ring
        .as_ref()
        .expect("ring built on the first frame");
    let expected_fps = crate::gifclip::default_clip_fps(app.emu.bus().agnus.video_standard());
    assert_eq!(
        ring.fps(),
        expected_fps,
        "automatic rate follows the standard"
    );
    // Thinned to the clip rate and stored once per distinct picture.
    assert!(
        ring.frame_count() >= 1 && ring.frame_count() <= rendered_frames / 2 + 1,
        "{} frames from {rendered_frames} presented",
        ring.frame_count()
    );
    assert!(ring.bytes() > 0);

    let written = app.save_clip_to(&path).expect("clip written");
    assert_eq!(written as usize, ring.frame_count());
    let bytes = std::fs::read(&path).expect("clip file exists");
    std::fs::remove_file(&path).ok();
    assert_eq!(&bytes[..6], b"GIF89a");
    let mut decoder = gif::DecodeOptions::new()
        .read_info(&bytes[..])
        .expect("clip parses");
    let frame = decoder
        .read_next_frame()
        .expect("clip frame parses")
        .expect("clip has a frame");
    // The fixture presents its Full-overscan canvas: the clip has the
    // same shape a screenshot of it would.
    assert_eq!(usize::from(frame.width), crate::video::FB_WIDTH);
    assert_eq!(usize::from(frame.height), crate::video::capture_height());
    assert!(frame.palette.is_some(), "frames carry their own palette");

    // The same ring saved to a .png path is an APNG of the same canvas.
    let apng_path = path.with_extension("png");
    let written_apng = app.save_clip_to(&apng_path).expect("APNG clip written");
    assert!(
        (1..=written).contains(&written_apng),
        "{written_apng} frames"
    );
    let bytes = std::fs::read(&apng_path).expect("APNG clip file exists");
    std::fs::remove_file(&apng_path).ok();
    let reader = png::Decoder::new(std::io::Cursor::new(&bytes[..]))
        .read_info()
        .expect("APNG parses");
    let info = reader.info();
    assert_eq!(
        info.animation_control().expect("animated").num_frames,
        written_apng
    );
    assert_eq!(info.width as usize, crate::video::FB_WIDTH);
    assert_eq!(info.height as usize, crate::video::capture_height());

    // Without a ring there is nothing to save.
    let bare = test_app();
    assert!(bare.save_clip_to(&path).is_err());
}

/// A clip slot reached while `present_fb` still holds the picture the
/// ring's newest frame was built from is noted without rebuilding it:
/// the ring's timeline advances, nothing is copied into `clip_fb`, and
/// the recorded source stays. Once the presentation takes a new picture
/// the next slot builds again.
#[test]
fn clip_ring_notes_an_unchanged_presentation_without_rebuilding_it() {
    let mut app = test_app();
    let mut quanta = 0;
    while app.clip_ring.as_ref().is_none_or(|ring| ring.is_empty()) {
        app.emu.step_frame().expect("step frame");
        let rendered = if app.render_worker.is_some() {
            app.finish_render_for_current_frame()
        } else {
            app.render_emulated_frame_if_needed()
        };
        app.capture_clip_frame(rendered);
        quanta += 1;
        assert!(
            quanta <= 24,
            "fixture should present a frame the ring stores"
        );
    }
    let seeded = app
        .clip_ring_source
        .expect("a built frame records its source");
    let (frames, end) = {
        let ring = app.clip_ring.as_ref().expect("ring seeded");
        (ring.frame_count(), ring.clip().1)
    };
    // Reach the next clip slot without a new picture. The build is the
    // only writer of `clip_fb`, so an emptied buffer shows whether it ran.
    app.clip_fb.clear();
    for _ in 0..3 {
        app.emu.step_frame().expect("step frame");
    }
    app.capture_clip_frame(true);
    let ring = app.clip_ring.as_ref().expect("ring kept");
    assert!(
        app.clip_fb.is_empty(),
        "an unchanged presentation is not rebuilt"
    );
    assert_eq!(app.clip_ring_source, Some(seeded));
    assert_eq!(ring.frame_count(), frames);
    assert!(
        ring.clip().1 > end,
        "the repeat still advances the ring's timeline"
    );

    // A new picture in the presentation buffer builds the next slot.
    app.note_present_fb_changed();
    for _ in 0..3 {
        app.emu.step_frame().expect("step frame");
    }
    app.capture_clip_frame(true);
    assert!(
        !app.clip_fb.is_empty(),
        "a changed presentation is built again"
    );
    let source = app.clip_ring_source.expect("the build records its source");
    assert!(source.generation > seeded.generation);
}

/// `--gif-after` through the windowless loop: the clip covers exactly its
/// window on the emulated timeline, and two runs of the same machine
/// produce byte-identical files.
#[test]
fn windowless_run_writes_a_gif_clip_deterministically() {
    let run = |name: &str| -> Vec<u8> {
        let path = temp_capture_path(name);
        let mut app = test_app();
        app.pending_gif_captures = vec![super::GifCaptureSpec {
            start_secs: 0.05,
            seconds: 0.2,
            path: path.clone(),
        }];
        app.run_headless().expect("windowless gif capture run");
        let bytes = std::fs::read(&path).expect("clip written");
        std::fs::remove_file(&path).ok();
        bytes
    };
    let first = run("clip-a.gif");
    let second = run("clip-b.gif");
    assert_eq!(
        first, second,
        "the same run must produce a byte-identical clip"
    );

    let mut decoder = gif::DecodeOptions::new()
        .read_info(&first[..])
        .expect("clip parses");
    let mut frames = 0u32;
    let mut total_delay = 0u32;
    while let Some(frame) = decoder.read_next_frame().expect("clip frame parses") {
        frames += 1;
        total_delay += u32::from(frame.delay);
        assert!(
            frame.delay >= 2,
            "a {} cs frame plays at 10 cs",
            frame.delay
        );
    }
    // 0.2 s at the automatic rate (25 fps PAL, 30 fps NTSC) is five or
    // six frames whose delays add up to the window: 20 cs. The test
    // machine presents its first frames unevenly, and a frame taken one
    // centisecond before the next is dropped, so one may be missing.
    assert!((4..=7).contains(&frames), "{frames} frames");
    assert!((19..=21).contains(&total_delay), "{total_delay} cs");
}

/// `--gif-after` to a `.png` path writes an APNG through the same loop:
/// deterministic, one screenshot-shaped canvas, and frame delays that
/// add up to the window to the millisecond.
#[test]
fn windowless_run_writes_an_apng_clip_for_a_png_path() {
    let run = |name: &str| -> Vec<u8> {
        let path = temp_capture_path(name);
        let mut app = test_app();
        app.pending_gif_captures = vec![super::GifCaptureSpec {
            start_secs: 0.05,
            seconds: 0.2,
            path: path.clone(),
        }];
        app.run_headless().expect("windowless APNG capture run");
        let bytes = std::fs::read(&path).expect("clip written");
        std::fs::remove_file(&path).ok();
        bytes
    };
    let first = run("clip-a.png");
    let second = run("clip-b.png");
    assert_eq!(
        first, second,
        "the same run must produce a byte-identical clip"
    );

    let decoder = png::Decoder::new(std::io::Cursor::new(&first[..]));
    let mut reader = decoder.read_info().expect("APNG parses");
    assert_eq!(reader.info().width as usize, crate::video::FB_WIDTH);
    assert_eq!(
        reader.info().height as usize,
        crate::video::capture_height()
    );
    let frames = reader
        .info()
        .animation_control()
        .expect("acTL present")
        .num_frames;
    assert!((1..=7).contains(&frames), "{frames} frames");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("frame size")];
    let mut total_ms = 0.0;
    for _ in 0..frames {
        reader.next_frame(&mut buf).expect("APNG frame parses");
        let fctl = reader.info().frame_control().expect("fcTL present");
        let ms = f64::from(fctl.delay_num) * 1000.0 / f64::from(fctl.delay_den);
        assert!(ms > 10.0, "a {ms} ms frame plays at 100 ms");
        total_ms += ms;
    }
    // Delays are whole milliseconds rounded cumulatively from the first
    // frame, so they add up to the 200 ms window within a millisecond of
    // where the first captured frame fell.
    assert!(
        (180.0..=201.0).contains(&total_ms),
        "{total_ms} ms for a 200 ms window"
    );
}

/// Scheduled captures of different kinds share one run: a clip that
/// finishes early must not end the run before a later screenshot fires,
/// and a screenshot must not end it while a clip is still recording.
/// Each kind used to end the run the moment its own list emptied, which
/// silently dropped whatever the other kind still had pending.
#[test]
fn a_finished_clip_does_not_cut_a_later_screenshot_short() {
    let clip = temp_capture_path("mixed-clip.gif");
    let early = temp_capture_path("mixed-early.png");
    let late = temp_capture_path("mixed-late.png");
    let mut app = test_app();
    // The screenshot before the clip, and one after it: the run must reach
    // both, whichever capture kind happens to finish first.
    app.pending_auto_shot = vec![(0.05, early.clone()), (0.4, late.clone())];
    app.pending_gif_captures = vec![super::GifCaptureSpec {
        start_secs: 0.1,
        seconds: 0.1,
        path: clip.clone(),
    }];
    app.run_headless().expect("mixed capture run");
    for path in [&clip, &early, &late] {
        assert!(
            path.exists(),
            "{} was never written: a capture ended the run early",
            path.display()
        );
        std::fs::remove_file(path).ok();
    }
}

#[test]
fn windowless_run_without_captures_errors_instead_of_spinning() {
    let app = test_app();
    assert!(app.run_headless().is_err());
}

#[test]
fn windowless_run_checks_expectations_through_the_screenshot_path() {
    use crate::expect::{actual_path, diff_path, ExpectShotSpec, Tolerance};
    // One App per run, built and dropped inside the helper: several live
    // at once would not fit the test thread's stack.
    let run = |shots: Vec<(f32, PathBuf)>, expects: Vec<(f32, &PathBuf)>| -> i32 {
        let mut app = test_app();
        app.pending_auto_shot = shots;
        app.set_expect_screenshots(
            expects
                .into_iter()
                .map(|(secs, path)| ExpectShotSpec {
                    secs,
                    path: path.clone(),
                    tolerance: Tolerance::Exact,
                })
                .collect(),
        );
        app.run_headless().unwrap()
    };
    let shot = temp_capture_path("expect-shot.png");
    // A screenshot of the frame at 0.2s ...
    assert_eq!(run(vec![(0.2, shot.clone())], vec![]), 0);
    assert!(shot.is_file());

    // ... is exactly what an expectation of the same frame captures: the
    // deterministic core and the shared capture path make them identical.
    assert_eq!(run(vec![], vec![(0.2, &shot)]), 0);
    assert!(!actual_path(&shot).exists(), "a pass writes nothing");

    // A missing expectation fails the run with status 3 once the later
    // screenshot has also fired, and leaves the actual frame to bless.
    let missing = temp_capture_path("expect-missing.png");
    let late = temp_capture_path("expect-late.png");
    assert_eq!(
        run(vec![(0.3, late.clone())], vec![(0.2, &missing)]),
        crate::expect::EXIT_STATUS_MISMATCH
    );
    assert!(
        late.is_file(),
        "the failed expectation did not cut the run short"
    );
    assert!(actual_path(&missing).is_file());
    assert!(!diff_path(&missing).exists());

    // Blessed by renaming, the expectation passes on the next run.
    std::fs::rename(actual_path(&missing), &missing).unwrap();
    assert_eq!(run(vec![], vec![(0.2, &missing)]), 0);

    // A frame that differs (the 0.2s one, against the 0.3s image) fails
    // and writes the diff mask too; identical frames would pass instead.
    let status = run(vec![], vec![(0.2, &late)]);
    if status == crate::expect::EXIT_STATUS_MISMATCH {
        assert!(actual_path(&late).is_file());
        assert!(diff_path(&late).is_file());
    } else {
        assert_eq!(status, 0);
    }
    for path in [&shot, &missing, &late] {
        std::fs::remove_file(path).ok();
        std::fs::remove_file(actual_path(path)).ok();
        std::fs::remove_file(diff_path(path)).ok();
    }
}

#[test]
fn windowless_run_ends_with_the_guest_return_code() {
    let marker = temp_capture_path("done");
    // The marker already holds a return code: the run ends on its first
    // frame with that status, no capture needed to bound it.
    std::fs::write(&marker, b"7\n").unwrap();
    let mut app = test_app();
    app.set_exit_on_return(marker.clone());
    assert_eq!(app.run_headless().unwrap(), 7);
    std::fs::remove_file(&marker).ok();

    // No return before the last capture: status 4.
    let shot = temp_capture_path("no-return.png");
    let mut app = test_app();
    app.pending_auto_shot = vec![(0.1, shot.clone())];
    app.set_exit_on_return(marker.clone());
    assert_eq!(
        app.run_headless().unwrap(),
        crate::runprog::EXIT_STATUS_NO_RETURN
    );
    std::fs::remove_file(&shot).ok();
}

#[test]
fn run_return_marker_is_reread_after_a_filesys_write() {
    let marker = temp_capture_path("late-done");
    std::fs::remove_file(&marker).ok();
    let mut app = test_app();
    app.set_exit_on_return(marker.clone());
    assert!(!app.poll_run_return(), "no marker yet");
    // The guest writes the marker through a filesys unit, which records the
    // write before the next poll.
    std::fs::write(&marker, b"5\n").unwrap();
    crate::filesys::note_host_write();
    assert!(app.poll_run_return());
    assert_eq!(app.exit_status(), 5);
    std::fs::remove_file(&marker).ok();
}

#[test]
fn windowless_run_ends_cleanly_on_guest_exit_emu() {
    let shot = temp_capture_path("exit-emu.png");
    let mut app = test_app();
    let mut lib = crate::uaelib::UaeLib::new();
    lib.mute_stdout();
    app.emu.bus_mut().attach_uaelib(lib);
    app.pending_auto_shot = vec![(30.0, shot.clone())];
    app.emu.bus_mut().uaelib.as_mut().unwrap().request_exit();
    let started = std::time::Instant::now();
    assert_eq!(app.run_headless().unwrap(), 0);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "the exit request ended the run, not the 30s capture"
    );
    assert!(!shot.exists());
}

#[test]
fn typed_text_rides_the_scheduled_key_queue_and_records_in_order() {
    let shot = temp_capture_path("typed-shot.png");
    let script = temp_capture_path("typed.clscript");
    let mut app = test_app();
    app.pending_auto_shot = vec![(0.5, shot.clone())];
    app.input_recorder = Some(crate::inputrec::InputRecorder::new(0.0));
    app.record_input_path = Some(script.clone());
    let (count, untypable) = app.type_text("A\n", 40);
    assert_eq!((count, untypable), (3, Vec::new()));
    app.run_headless().unwrap();
    let text = std::fs::read_to_string(&script).unwrap();
    let keys: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("key-after"))
        .collect();
    // Shift, then the key it qualifies, then Return: the recording keeps
    // the order a replay needs.
    assert_eq!(keys.len(), 3, "{text}");
    assert!(keys[0].contains("0x60"), "{text}");
    assert!(keys[1].contains("0x20"), "{text}");
    assert!(keys[2].contains("0x44"), "{text}");
    std::fs::remove_file(&shot).ok();
    std::fs::remove_file(&script).ok();
}

// ---------------------------------------------------------------------------
// Frame Analyzer, Memory tab: the memory heat map
// ---------------------------------------------------------------------------

/// The Memory tab's view of the live map, as the pane would draw it.
fn built_heat_view(app: &super::App) -> super::ui::AnalyzerHeatView {
    let panel = app
        .frame_analyzer_panel
        .clone()
        .expect("the analyzer pane is open");
    app.build_frame_analyzer_view(&panel)
        .heat
        .expect("the Memory tab has an armed map to show")
}

/// Cells one named toucher holds in a built census.
fn heat_census_cells(view: &super::ui::AnalyzerHeatView, name: &str) -> usize {
    view.census
        .iter()
        .find(|row| row.name == name)
        .map(|row| row.cells)
        .expect("every toucher keeps a census row")
}

/// The census as (toucher, cells) pairs, for assertion messages.
fn census_summary(view: &super::ui::AnalyzerHeatView) -> Vec<(&'static str, usize)> {
    view.census
        .iter()
        .map(|row| (row.name, row.cells))
        .collect()
}

/// Index of the preset button with this label.
fn heat_preset_index(app: &super::App, label: &str) -> u8 {
    let presets = &app
        .frame_analyzer_panel
        .as_ref()
        .expect("the analyzer pane is open")
        .heat_presets;
    presets
        .iter()
        .position(|preset| preset.label == label)
        .unwrap_or_else(|| panic!("no {label} preset in {:?}", preset_labels(app))) as u8
}

fn preset_labels(app: &super::App) -> Vec<String> {
    app.frame_analyzer_panel
        .as_ref()
        .map(|panel| {
            panel
                .heat_presets
                .iter()
                .map(|preset| preset.label.clone())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn frame_analyzer_memory_tab_arms_the_heat_map_over_chip_ram() {
    let (mut app, _fixture) = pointer_machine();
    app.open_frame_analyzer();
    assert!(
        app.emu.bus().heat_map().is_none(),
        "opening the pane alone arms nothing"
    );

    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
    let chip_len = app.emu.bus().mem.chip_ram.len() as u32;
    match app.emu.bus().heat_map() {
        Some(map) => {
            assert_eq!(map.base(), crate::memory::CHIP_RAM_BASE as u32);
            assert_eq!(map.span(), heatmap::rounded_span(chip_len));
        }
        None => panic!("entering the Memory tab arms the map"),
    }
    assert!(app.heatmap_armed_by_panel, "the pane owns this arming");

    // Two fields of recording. The fixture's Copper list reloads SPR0PT
    // every field (Copper instruction fetches from $2000) and sprite 0's
    // DMA walks its control words and data (sprite fetches from $3000), so
    // two engines show in two parts of the same bank.
    //
    // The guest's own stores to the sprite control words land in a cell the
    // channel's DMA re-reads later in the same field, and a cell records
    // only its *last* toucher, so those CPU writes are not what the window
    // ends the field showing. The CPU's other traffic -- instruction fetch
    // and the custom registers -- is outside chip RAM entirely.
    step_fields(&mut app, 2);
    let view = built_heat_view(&app);
    assert_eq!(view.base, crate::memory::CHIP_RAM_BASE as u32);
    assert_eq!(
        view.bytes_per_cell,
        heatmap::rounded_span(chip_len) / heatmap::CELLS as u32
    );
    assert!(
        heat_census_cells(&view, "copper") > 0,
        "the Copper list's fetches: {:?}",
        census_summary(&view)
    );
    assert!(
        heat_census_cells(&view, "sprite") > 0,
        "sprite 0's DMA list: {:?}",
        census_summary(&view)
    );
    // Every toucher keeps a row, so the column reads as the legend too.
    assert_eq!(view.census.len(), 8);
    for row in &view.census {
        assert_eq!(row.bytes, row.cells as u64 * u64::from(view.bytes_per_cell));
    }
    assert!(
        view.image.iter().any(|pixel| *pixel != 0xFF00_0000),
        "recorded cells paint their toucher's colour"
    );
}

#[test]
fn heat_presets_name_every_fitted_ram_bank() {
    // A machine with one of everything: chip, slow/ranger, Ramsey
    // motherboard, CPU-slot accelerator, and two autoconfigured Zorro III
    // RAM boards. The presets come from that decoded bank map, so the two
    // banks above the 24-bit space and the boards wherever autoconfig put
    // them are all reachable, which a fixed address list could not do.
    let (mut app, _fixture) = pointer_machine();
    {
        let mem = &mut app.emu.bus_mut().mem;
        mem.slow_ram = vec![0u8; 512 * 1024];
        mem.fit_mb_ram(4 * 1024 * 1024);
        mem.fit_accel_ram(8 * 1024 * 1024);
        for base in [0x1000_0000u32, 0x2000_0000] {
            mem.zorro
                .add_board_configured_at(crate::zorro::BoardSpec::z3_ram(16 * 1024 * 1024), base)
                .expect("Zorro III RAM board");
        }
    }
    app.open_frame_analyzer();
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
    // Two boards of the same kind are told apart by their base address.
    assert_eq!(
        preset_labels(&app),
        vec![
            "Chip",
            "Slow",
            "MB",
            "CPU",
            "Z3 $10000000",
            "Z3 $20000000",
            "24-bit"
        ]
    );

    // A bank preset arms exactly that bank, wherever it sits.
    let index = heat_preset_index(&app, "Z3 $20000000");
    app.activate_ui_control(UiControl::AnalyzerHeatPreset(index));
    match app.emu.bus().heat_map() {
        Some(map) => {
            assert_eq!(map.base(), 0x2000_0000);
            assert_eq!(map.span(), heatmap::rounded_span(16 * 1024 * 1024));
        }
        None => panic!("a preset click arms the map"),
    }
}

#[test]
fn frame_analyzer_heat_preset_moves_the_window_onto_a_cold_map() {
    let (mut app, _fixture) = pointer_machine();
    app.open_frame_analyzer();
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
    step_fields(&mut app, 2);

    let index = heat_preset_index(&app, "24-bit");
    app.activate_ui_control(UiControl::AnalyzerHeatPreset(index));
    let frame = app.emu.bus().emulated_frames();
    let (base, span, cold) = match app.emu.bus().heat_map() {
        Some(map) => (map.base(), map.span(), map.census(frame).is_empty()),
        None => panic!("a preset re-windows the map, it does not disarm it"),
    };
    assert_eq!(base, 0);
    assert_eq!(span, heatmap::rounded_span(heatmap::DEFAULT_SPAN));
    assert!(cold, "moving the window starts a cold map");

    // The wider window reaches what the chip-RAM one cannot: the guest runs
    // from the Kickstart window, so its instruction fetches (which the map
    // counts as CPU reads -- seeing where the CPU is executing is half of
    // what it is for) land in the 24-bit space but never in chip RAM.
    step_fields(&mut app, 2);
    let view = built_heat_view(&app);
    assert!(
        heat_census_cells(&view, "cpu-read") > 0,
        "the guest's instruction fetches: {:?}",
        census_summary(&view)
    );
    assert!(
        heat_census_cells(&view, "copper") > 0 && heat_census_cells(&view, "sprite") > 0,
        "chip-bus DMA is still recorded: {:?}",
        census_summary(&view)
    );

    // A click that lands after the preset list was rebuilt shorter is
    // ignored rather than re-windowing to something arbitrary.
    app.activate_ui_control(UiControl::AnalyzerHeatPreset(u8::MAX));
    match app.emu.bus().heat_map() {
        Some(map) => assert_eq!((map.base(), map.span()), (base, span)),
        None => panic!("an out-of-range preset leaves the map alone"),
    }
}

#[test]
fn closing_the_analyzer_releases_only_a_heat_map_it_armed() {
    let (mut app, _fixture) = pointer_machine();
    app.open_frame_analyzer();
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
    assert!(app.emu.bus().heat_map().is_some());
    app.close_tool_panel(ToolPanelKind::FrameAnalyzer);
    assert!(
        app.emu.bus().heat_map().is_none(),
        "the pane releases the map it armed"
    );
    assert!(!app.heatmap_armed_by_panel);

    // A map armed before the pane touched it (the control protocol's
    // memory.heatmap) is not the pane's to release.
    app.emu
        .bus_mut()
        .set_heat_map(Some((0, heatmap::DEFAULT_SPAN)));
    app.open_frame_analyzer();
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
    assert!(
        !app.heatmap_armed_by_panel,
        "an already-armed map keeps its owner"
    );
    // A preset click re-windows the protocol's map (the last window
    // request wins) but does not steal its lifecycle: only arming an
    // unarmed map makes the pane the owner.
    let chip = heat_preset_index(&app, "Chip");
    app.activate_ui_control(UiControl::AnalyzerHeatPreset(chip));
    assert!(
        !app.heatmap_armed_by_panel,
        "re-windowing an armed map is not an arming"
    );
    app.close_tool_panel(ToolPanelKind::FrameAnalyzer);
    let chip_len = app.emu.bus().mem.chip_ram.len() as u32;
    match app.emu.bus().heat_map() {
        Some(map) => {
            assert_eq!(map.base(), crate::memory::CHIP_RAM_BASE as u32);
            assert_eq!(map.span(), heatmap::rounded_span(chip_len));
        }
        None => panic!("a map the pane did not arm keeps recording after it closes"),
    }
}

#[test]
fn frame_analyzer_heat_pick_names_the_copper_lists_toucher() {
    let (mut app, _fixture) = pointer_machine();
    app.open_frame_analyzer();
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
    step_fields(&mut app, 2);

    // The cell covering the fixture's Copper list. The Copper fetches its
    // instructions from there every field, so that cell's last toucher is
    // the Copper.
    let bytes_per_cell = app
        .emu
        .bus()
        .heat_map()
        .expect("the Memory tab armed the map")
        .bytes_per_cell();
    let cell = (POINTER_COPPER_LIST / bytes_per_cell) as usize;
    app.activate_ui_control(UiControl::AnalyzerHeatPick {
        x: (cell % heatmap::GRID) as u8,
        y: (cell / heatmap::GRID) as u8,
    });
    assert_eq!(
        app.frame_analyzer_panel
            .as_ref()
            .and_then(|panel| panel.heat_selected),
        Some(cell)
    );

    let view = built_heat_view(&app);
    let selected = view.selected.expect("the pinned cell is read out");
    assert_eq!(selected.cell, cell);
    assert_eq!(selected.toucher, Some("copper"));
    assert_eq!(selected.colour, heatmap::Toucher::Copper.colour());
    match selected.age_frames {
        Some(age) => assert!(age < heatmap::DECAY_FRAMES, "a live cell, aged {age}"),
        None => panic!("a touched cell carries an age"),
    }

    // A cell nothing has touched still reads out, with no toucher and no
    // age, so the pane can say so rather than showing a stale record.
    // Halfway up the bank is untouched: the fixture's DMA lists sit at the
    // bottom of chip RAM and its stack at the very top.
    let cold = heatmap::CELLS / 2;
    app.activate_ui_control(UiControl::AnalyzerHeatPick {
        x: (cold % heatmap::GRID) as u8,
        y: (cold / heatmap::GRID) as u8,
    });
    let selected = built_heat_view(&app)
        .selected
        .expect("a pinned cell always reads out");
    assert_eq!(selected.cell, cold);
    assert_eq!(selected.toucher, None);
    assert_eq!(selected.age_frames, None);
    assert_eq!(selected.colour, 0);
}

#[test]
fn frame_analyzer_m_key_toggles_between_the_beam_and_memory_tabs() {
    let (mut app, _fixture) = pointer_machine();
    app.open_frame_analyzer();
    let tab = |app: &super::App| app.frame_analyzer_panel.as_ref().map(|panel| panel.tab);
    assert_eq!(tab(&app), Some(AnalyzerTab::Beam));

    assert!(app.ui_handle_frame_analyzer_key(KeyCode::KeyM));
    assert_eq!(tab(&app), Some(AnalyzerTab::Memory));
    assert!(
        app.emu.bus().heat_map().is_some(),
        "arriving on the Memory tab arms the map"
    );

    assert!(app.ui_handle_frame_analyzer_key(KeyCode::KeyM));
    assert_eq!(tab(&app), Some(AnalyzerTab::Beam));
}

#[test]
fn frame_analyzer_cursor_keys_move_the_pinned_cell_on_the_memory_tab() {
    let (mut app, _fixture) = pointer_machine();
    app.open_frame_analyzer();
    app.frame_analyzer_step_frame();
    let beam_slot = |app: &super::App| {
        app.frame_analyzer_panel
            .as_ref()
            .map(|panel| (panel.selected_hpos, panel.selected_vpos))
    };
    let pinned = |app: &super::App| {
        app.frame_analyzer_panel
            .as_ref()
            .and_then(|panel| panel.heat_selected)
    };
    let slot_before = beam_slot(&app);
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));

    // With nothing pinned the first arrow starts from the centre cell, and
    // the beam selection the Beam tab owns is left where it was.
    let centre = heatmap::CELLS / 2 + heatmap::GRID / 2;
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowRight));
    assert_eq!(pinned(&app), Some(centre + 1));
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowDown));
    assert_eq!(pinned(&app), Some(centre + 1 + heatmap::GRID));
    assert_eq!(beam_slot(&app), slot_before);

    // The grid's edges clamp: the selection never wraps into the next row.
    app.activate_ui_control(UiControl::AnalyzerHeatPick { x: 0, y: 0 });
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowLeft));
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowUp));
    assert_eq!(pinned(&app), Some(0));
    let last = (heatmap::GRID - 1) as u8;
    app.activate_ui_control(UiControl::AnalyzerHeatPick { x: last, y: last });
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowRight));
    assert!(app.ui_handle_frame_analyzer_key(KeyCode::ArrowDown));
    assert_eq!(pinned(&app), Some(heatmap::CELLS - 1));
}

#[test]
fn switching_analyzer_tabs_keeps_the_heat_map_recording() {
    let (mut app, _fixture) = pointer_machine();
    app.open_frame_analyzer();
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
    step_fields(&mut app, 2);
    let before = built_heat_view(&app);
    let recorded: usize = before.census.iter().map(|row| row.cells).sum();
    assert!(recorded > 0, "the fixture's DMA lands in the chip window");

    // Leaving and re-entering the tab must not re-arm (and so wipe) the
    // map: the recording is the point of it.
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Beam));
    app.activate_ui_control(UiControl::AnalyzerTab(AnalyzerTab::Memory));
    let after = built_heat_view(&app);
    assert_eq!(after.base, before.base);
    assert_eq!(after.span, before.span);
    assert_eq!(
        after.census.iter().map(|row| row.cells).sum::<usize>(),
        recorded
    );
}

/// At a 150% fractional host scale the supersampled texture (2x logical) is
/// larger than the surface (1.5x logical): 1432x1162 over 1074x872 for the
/// default TV canvas, for which the Fill scaler computes a clip rect of
/// (0, 0, 1074, 871). pixels' own `window_pos_to_pixel` re-centres through
/// `min(texture, surface) / 2` and shifted every hit 72 logical pixels
/// up-left in that state -- the whole 44-pixel status bar mapped into the
/// display region, so bar clicks took the mouse capture instead.
#[test]
fn cursor_mapping_reaches_status_bar_at_fractional_scale() {
    let clip = (0, 0, 1074, 871);
    let texture = (1432, 1162);
    let texture_scale = 2;

    // Mid-height of the visible status-bar strip (the bottom 44/581 of the
    // window): logical y 559 sits inside the bar's 537..581 band.
    let (x, y) = cursor_position_in_texture((537.0, 839.0), clip, texture).unwrap();
    assert_eq!((x / texture_scale, y / texture_scale), (358, 559));

    // Near the left edge of the bar: the old mapping pushed this off the
    // texture's left edge and returned an error (click swallowed).
    let (x, y) = cursor_position_in_texture((53.7, 839.0), clip, texture).unwrap();
    assert_eq!((x / texture_scale, y / texture_scale), (35, 559));

    // Top-left of the display: also unmapped before.
    let (x, y) = cursor_position_in_texture((10.0, 10.0), clip, texture).unwrap();
    assert_eq!((x / texture_scale, y / texture_scale), (6, 6));

    // The sub-pixel letterbox row under the picture stays outside.
    assert_eq!(
        cursor_position_in_texture((537.0, 871.9), clip, texture),
        None
    );
}

/// A texture that fits inside the surface (a 125% host scale rounds to a 1x
/// texture) is the case pixels' helper handled correctly; the clip-rect
/// mapping must reproduce it. 716x581 texture in an 895x726 surface: Fill
/// scales by 726/581 and clips to (0, 0, 894, 726).
#[test]
fn cursor_mapping_unchanged_when_texture_fits_surface() {
    let clip = (0, 0, 894, 726);
    let texture = (716, 581);
    assert_eq!(
        cursor_position_in_texture((447.5, 363.0), clip, texture),
        Some((358, 290))
    );
    // Mid-height of the visible status-bar strip maps into the bar band.
    assert_eq!(
        cursor_position_in_texture((447.5, 698.5), clip, texture),
        Some((358, 558))
    );
}

/// A manually resized wide window pillarboxes the picture; clicks in the
/// side bars are outside the presentation and stay unmapped, while clicks
/// on the picture land as if the bars were not there. 1432x1162 texture in
/// a 2000x600 surface: Fill clips to (630, 0, 739, 600).
#[test]
fn cursor_mapping_rejects_pillarbox_clicks() {
    let clip = (630, 0, 739, 600);
    let texture = (1432, 1162);
    assert_eq!(
        cursor_position_in_texture((300.0, 300.0), clip, texture),
        None
    );
    let (x, _) = cursor_position_in_texture((1000.0, 300.0), clip, texture).unwrap();
    assert_eq!(x, 716);
    // A zero-area clip (minimized surface) maps nothing.
    assert_eq!(
        cursor_position_in_texture((0.0, 0.0), (0, 0, 0, 0), texture),
        None
    );
}

/// `[display] scaling = "integer"` fits in whole *canvas* pixels against
/// the physical surface: the multiple is the fit itself, uncapped, and
/// the supersample factor follows it up to `MAX_INTEGER_TEXTURE_SCALE`.
/// Deriving the multiple from the fit rather than the host DPI is what
/// makes odd physical multiples reachable -- a DPI-supersampled texture
/// can only be drawn at whole multiples of itself, which on a 2x display
/// skips 1x and 3x physical pixels per canvas pixel. Only a surface
/// smaller than the canvas (no whole multiple at all; 1x would crop)
/// falls back to the smooth DPI-supersampled plan.
#[test]
fn integer_scaling_fits_in_whole_canvas_pixels() {
    let plan = |requested, dpi, surface| {
        let plan = plan_present_scaling_for(requested, dpi, surface, (716, 581));
        (plan.texture_scale, plan.multiple)
    };

    // A 2x-DPI laptop panel (3024x1964) holds three whole canvas pixels per
    // axis but not four: an odd multiple a 2x texture could never reach.
    assert_eq!(plan(true, 2.0, (3024, 1964)), (3, Some(3)));
    // The canvas-sized window on the same panel: exactly 2x physical.
    assert_eq!(plan(true, 2.0, (1432, 1162)), (2, Some(2)));
    // A window shrunk below the default still holds one physical pixel per
    // canvas pixel, so it stays integer (small and crisp) instead of
    // falling back to smooth.
    assert_eq!(plan(true, 2.0, (1000, 840)), (1, Some(1)));
    // The 150% fractional-DPI desktop's canvas-sized window (1.5x physical)
    // holds a whole 1x too -- under the old texture-multiple fit this was a
    // forced smooth fallback.
    assert_eq!(plan(true, 1.5, (1074, 872)), (1, Some(1)));
    // The exact-fit boundary, and one pixel short in either dimension:
    // below the canvas there is no whole multiple, and 1x would crop, so
    // the plan is the smooth one (DPI-supersampled sharp bilinear).
    assert_eq!(plan(true, 2.0, (716, 581)), (1, Some(1)));
    assert_eq!(plan(true, 2.0, (715, 581)), (2, None));
    assert_eq!(plan(true, 2.0, (716, 580)), (2, None));
    // A huge surface caps the supersample factor but not the multiple:
    // the scaler pass draws the full fit from the capped texture (a 5K
    // display fits 7x across but only 5x down with this canvas).
    assert_eq!(plan(true, 2.0, (8000, 5000)), (4, Some(8)));
    assert_eq!(plan(true, 2.0, (5120, 2880)), (4, Some(4)));
    assert_eq!(plan(true, 2.0, (6016, 3384)), (4, Some(5)));

    // Smooth never leaves the DPI factor or gains a multiple, whatever
    // the room.
    assert_eq!(plan(false, 2.0, (3024, 1964)), (2, None));
    assert_eq!(plan(false, 1.0, (3024, 1964)), (1, None));
}

/// The content envelope follows a standard field through the exact
/// shifts the pixels took: vertical centring by
/// `presentation_source_y_offset`, horizontal recentring by `h_shift`,
/// then each field row onto its two woven rows.
#[test]
fn standard_placement_applies_the_post_process_shifts_and_weaves() {
    use crate::video::bitplane::ContentRect;
    use crate::video::present_common::FieldPlacement;
    let rect = ContentRect {
        x0: 100,
        x1: 500,
        y0: 30,
        y1: 230,
    };
    let y_off = super::presentation_source_y_offset(0x2C);

    let woven = FieldPlacement::standard(crate::video::FB_HEIGHT, 0x2C, 10)
        .content_rect(rect, 570)
        .expect("standard frame maps");
    assert_eq!((woven.x0, woven.x1), (90, 490));
    assert_eq!((woven.y0, woven.y1), (2 * (30 + y_off), 2 * (230 + y_off)));

    // The woven rows clamp to the frame actually presented, and a rect
    // shifted entirely off the canvas collapses to None rather than an
    // inverted interval.
    let low = ContentRect {
        x0: 0,
        x1: 4,
        y0: 280,
        y1: 285,
    };
    assert_eq!(
        FieldPlacement::standard(crate::video::FB_HEIGHT, 0x2C, 8).content_rect(low, 570),
        None
    );
}

/// The canvas-space inversion agrees with the copy it mirrors: every
/// canvas row and column the rect includes maps into the content
/// interval under the forward TV-aperture mapping, and the rows just
/// outside it do not.
#[test]
fn canvas_content_rect_inverts_the_tv_aperture_mapping() {
    use crate::video::bitplane::ContentRect;
    let aperture_rows = TV_PAL_PRESENT_HEIGHT;
    let canvas_rows = crate::video::PRESENT_HEIGHT_TV;
    let content = ContentRect {
        x0: 120,
        x1: 620,
        y0: 100,
        y1: 400,
    };
    let (x, y, w, h) = super::canvas_content_rect(
        content,
        570,
        FB_WIDTH,
        Overscan::Tv,
        crate::config::TvCentre::default(),
        Some(aperture_rows),
        canvas_rows,
    )
    .expect("content inside the aperture maps");
    assert!(w > 0 && h > 0);
    // The rect stays on the canvas.
    assert!(x + w <= FB_WIDTH && y + h <= canvas_rows);
    // Forward-map the returned row range: rows inside land in the
    // content interval, the rows just outside do not.
    let src_of = |canvas_y: usize| {
        super::tv_aperture_source_row(canvas_y, canvas_rows, 1, aperture_rows)
            .map(|crop_y| TV_PRESENT_SOURCE_Y + crop_y)
    };
    for canvas_y in y..y + h {
        let src = src_of(canvas_y).expect("aperture row");
        assert!(
            (content.y0..content.y1).contains(&src),
            "canvas row {canvas_y} maps to {src}, outside content"
        );
    }
    if y > 0 {
        let src = src_of(y - 1).expect("aperture row");
        assert!(!(content.y0..content.y1).contains(&src));
    }
    if let Some(src) = src_of(y + h) {
        assert!(!(content.y0..content.y1).contains(&src));
    }

    // The plain (full-overscan) branch is a straight row map: content
    // rows come back as themselves when the canvas matches the source.
    let (px, py, pw, ph) = super::canvas_content_rect(
        content,
        570,
        FB_WIDTH,
        Overscan::Full,
        crate::config::TvCentre::default(),
        None,
        570,
    )
    .expect("plain branch maps");
    assert_eq!((px, py, pw, ph), (120, 100, 500, 300));

    // Content entirely outside the aperture (deep top overscan) crops to
    // nothing rather than a degenerate rect.
    let off_glass = ContentRect {
        x0: 120,
        x1: 620,
        y0: 0,
        y1: TV_PRESENT_SOURCE_Y / 2,
    };
    assert_eq!(
        super::canvas_content_rect(
            off_glass,
            570,
            FB_WIDTH,
            Overscan::Tv,
            crate::config::TvCentre::default(),
            Some(aperture_rows),
            canvas_rows,
        ),
        None
    );
}

/// A programmable scan's glass presents through the plain copy: its rows
/// rescale onto the canvas height, and a 35 ns canvas folds two buffer
/// columns onto each canvas column, so the envelope's columns come back
/// halved and its rows follow the row map -- content at the glass edges
/// reaches the canvas edges.
#[test]
fn canvas_content_rect_folds_a_programmable_glass_onto_the_canvas() {
    use crate::video::bitplane::ContentRect;
    let glass_rows = 552;
    let canvas_rows = crate::video::PRESENT_HEIGHT_SQUARE;
    let content = ContentRect {
        x0: 200,
        x1: 1000,
        y0: 40,
        y1: 500,
    };
    let (x, y, w, h) = super::canvas_content_rect(
        content,
        glass_rows,
        2 * FB_WIDTH,
        Overscan::Tv,
        crate::config::TvCentre::default(),
        None,
        canvas_rows,
    )
    .expect("glass content maps");
    assert_eq!((x, w), (100, 400));
    // Forward-map the returned row range like the plain copy does.
    for canvas_y in y..y + h {
        let src = crate::screenshot::scaled_source_row(canvas_y, glass_rows, canvas_rows);
        assert!((content.y0..content.y1).contains(&src), "row {canvas_y}");
    }
    assert!(
        !(content.y0..content.y1).contains(&crate::screenshot::scaled_source_row(
            y - 1,
            glass_rows,
            canvas_rows
        ))
    );
    assert!(
        !(content.y0..content.y1).contains(&crate::screenshot::scaled_source_row(
            y + h,
            glass_rows,
            canvas_rows
        ))
    );

    // The whole glass is the whole canvas.
    let whole = ContentRect {
        x0: 0,
        x1: 2 * FB_WIDTH,
        y0: 0,
        y1: glass_rows,
    };
    assert_eq!(
        super::canvas_content_rect(
            whole,
            glass_rows,
            2 * FB_WIDTH,
            Overscan::Tv,
            crate::config::TvCentre::default(),
            None,
            canvas_rows,
        ),
        Some((0, 0, FB_WIDTH, canvas_rows))
    );
}

/// Autocrop presents a programmable (multisync) scan's content the way
/// it presents a standard one's: the display source is the content
/// rect on the canvas, at the uniform pixel shape under integer scaling
/// (a programmable scan's rows are not woven pairs for the per-axis fit
/// to step by half a row) and at the 4:3 glass's under a smooth fit,
/// and the same suspensions -- a bezel, RTG scanout -- still apply.
#[test]
fn display_canvas_src_crops_a_programmable_scan() {
    use crate::video::bitplane::ContentRect;
    let mut app = test_app();
    app.present_programmable = true;
    app.present_rows = 552;
    app.present_width = FB_WIDTH;
    app.present_tv_aperture_rows = None;
    app.present_content_rect = Some(ContentRect {
        x0: 40,
        x1: 680,
        y0: 20,
        y1: 532,
    });
    let expected = super::canvas_content_rect(
        app.present_content_rect.unwrap(),
        552,
        FB_WIDTH,
        app.overscan,
        app.tv_centre,
        None,
        present_height(),
    )
    .unwrap();

    // Per-axis integer scaling keeps the uniform multiple on a
    // programmable scan, cropped or not.
    let per_axis = app
        .display_canvas_src_for(true, true)
        .expect("autocrop crops the programmable scan");
    assert_eq!(per_axis.rect, expected);
    assert_eq!(per_axis.par, (1, 1));
    let uncropped = app.display_canvas_src_for(true, false).unwrap();
    assert_eq!(uncropped.rect, (0, 0, FB_WIDTH, present_height()));
    assert_eq!(uncropped.par, (1, 1));

    // A smooth fit keeps the scan's whole canvas on the 4:3 glass, as the
    // tv canvas showed it: the square canvas's rows squeezed onto the
    // glass's, cropped or not.
    let glass = (
        present_height() as u32,
        crate::video::PRESENT_HEIGHT_TV as u32,
    );
    let smooth = app.display_canvas_src_for(false, true).unwrap();
    assert_eq!(smooth.rect, expected);
    assert_eq!(smooth.par, glass);
    let whole = app.display_canvas_src_for(false, false).unwrap();
    assert_eq!(whole.rect, (0, 0, FB_WIDTH, present_height()));
    assert_eq!(whole.par, glass);
    // A standard scan asks for the glass shape under either scaling.
    app.present_programmable = false;
    app.present_rows = crate::video::deinterlace::OUT_HEIGHT;
    app.present_tv_aperture_rows = Some(TV_PAL_PRESENT_HEIGHT);
    for integer in [false, true] {
        let standard = app.display_canvas_src_for(integer, false).unwrap();
        assert_eq!(
            standard.par,
            super::glass_par(app.overscan, app.present_tv_aperture_rows, app.present_rows)
        );
        assert_ne!(standard.par, (1, 1));
    }
}

/// A smooth fit of the tv aspect sizes the window from the 4:3 picture,
/// not from the square canvas behind it: at the canvas size the picture
/// fills the window above the chrome with no letterbox and the chrome
/// band keeps its own rows. An RTG frame, which shows no sub-rect, draws
/// the whole display region onto the same rect rather than letterboxing
/// the taller texture whole.
#[test]
fn a_smooth_tv_window_fills_the_glass_from_the_square_canvas() {
    use super::scaler::ScaleFilter::SharpBilinear;
    use crate::video::{PRESENT_HEIGHT_SQUARE, PRESENT_HEIGHT_TV};
    assert_eq!(present_height(), PRESENT_HEIGHT_SQUARE);
    assert_eq!(crate::video::display_height(), PRESENT_HEIGHT_TV);
    let chrome = super::window_present_height() - PRESENT_HEIGHT_SQUARE;
    assert_eq!(super::window_canvas_height(), PRESENT_HEIGHT_TV + chrome);
    let app = test_app();
    let src = app
        .display_canvas_src_for(false, false)
        .expect("the tv aspect draws the glass");
    for multiple in [1u32, 2] {
        let width = FB_WIDTH as u32 * multiple;
        let surface = (width, super::window_canvas_height() as u32 * multiple);
        let glass = (0, 0, width, PRESENT_HEIGHT_TV as u32 * multiple);
        let picture = super::surface_present_layout(surface, 1.0, false, Some(src), None);
        let rtg = super::surface_present_layout(surface, 1.0, false, None, None);
        assert_eq!(picture.display_dst, glass);
        assert_eq!(picture.filter, SharpBilinear);
        assert_eq!(rtg.display_dst, glass);
        assert_eq!(rtg.src_canvas, (0, 0, FB_WIDTH, PRESENT_HEIGHT_SQUARE));
        let band = (chrome > 0).then_some((
            0,
            PRESENT_HEIGHT_TV as u32 * multiple,
            width,
            chrome as u32 * multiple,
        ));
        assert_eq!(picture.chrome_dst, band);
        assert_eq!(rtg.chrome_dst, band);
    }
}

/// In a window taller than the 4:3 picture, a smooth fit of the tv aspect
/// without autocrop keeps the classic letterbox: picture and chrome
/// centred together, the status bar directly under the picture -- for the
/// full canvas, the TV aperture and an RTG frame alike. A rect of another
/// shape (an autocrop crop) fits the space above the bottom-anchored band.
#[test]
fn a_tall_smooth_tv_window_keeps_the_bar_under_the_picture() {
    use super::present::{aperture_canvas_rect, glass_par, DisplaySrc};
    use crate::config::Overscan;
    use crate::video::present_common::TV_NTSC_PRESENT_HEIGHT;
    use crate::video::PRESENT_HEIGHT_TV;
    let chrome = super::window_canvas_height() - PRESENT_HEIGHT_TV;
    assert!(chrome > 0, "the status bar is shown by default");
    let surface = (FB_WIDTH as u32, 1000u32);
    let top = (1000 - super::window_canvas_height() as u32) / 2;
    let glass = (0, top, FB_WIDTH as u32, PRESENT_HEIGHT_TV as u32);
    let bar = Some((
        0,
        top + PRESENT_HEIGHT_TV as u32,
        FB_WIDTH as u32,
        chrome as u32,
    ));
    let full = DisplaySrc {
        rect: (0, 0, FB_WIDTH, present_height()),
        par: glass_par(Overscan::Full, None, present_height()),
        horizontal_repeat: 1,
        native_pitch: None,
    };
    let ntsc = DisplaySrc {
        rect: aperture_canvas_rect(TV_NTSC_PRESENT_HEIGHT),
        par: glass_par(Overscan::Tv, Some(TV_NTSC_PRESENT_HEIGHT), present_height()),
        horizontal_repeat: 1,
        native_pitch: None,
    };
    for src in [Some(full), Some(ntsc), None] {
        let layout = super::surface_present_layout(surface, 1.0, false, src, None);
        assert_eq!(layout.display_dst, glass, "{src:?}");
        assert_eq!(layout.chrome_dst, bar, "{src:?}");
    }
    // A 640x512 crop of the same canvas fits the space above the band.
    let crop = DisplaySrc {
        rect: (38, 29, 640, 512),
        ..full
    };
    let layout = super::surface_present_layout(surface, 1.0, false, Some(crop), None);
    assert_eq!(
        layout.chrome_dst,
        Some((0, 1000 - chrome as u32, FB_WIDTH as u32, chrome as u32))
    );
}

/// A DblNTSC-like 35 ns frame's native glass at the window canvas's
/// rows: 784 native columns (392 hi-res) by 480 rows, of which 400
/// were captured.
fn native_dblntsc_glass() -> super::NativeGlassFrame {
    use crate::video::present_common::FieldPlacement;
    let geometry = crate::video::FrameGeometry {
        programmable: true,
        visible_start_vpos: 20,
        visible_lines: 400,
        line_cck: 130,
        frame_lines: 525,
        lace: false,
    };
    let placement = FieldPlacement::for_field(
        geometry,
        2,
        480,
        Some((8, 392)),
        Some((40, 480)),
        geometry.visible_start_vpos,
        0,
    )
    .native_glass(present_height(), false)
    .expect("the glass fits the canvas");
    super::NativeGlassFrame {
        rows: present_height(),
        width: 2 * FB_WIDTH,
        placement,
        content_rect: None,
    }
}

/// Under integer scaling a programmable scan's natively placed glass is
/// the display source: its rect on the canvas at the pixel shape that
/// has it fill 4:3, fitted in native pixels, so every 35 ns column and
/// every line lands on a whole block of surface pixels. Smooth scaling,
/// a bezel, RTG scanout or an open overlay bring back the resampled
/// glass.
#[test]
fn display_canvas_src_draws_the_native_glass_under_integer_scaling() {
    use crate::video::bitplane::ContentRect;
    let mut app = test_app();
    let native = native_dblntsc_glass();
    app.present_programmable = true;
    app.present_rows = 480;
    app.present_width = 2 * FB_WIDTH;
    app.present_native = Some(native);

    assert_eq!(app.native_display_for(true), Some(native));
    assert_eq!(app.native_display_for(false), None);
    let src = app.native_canvas_src(native, false);
    let top = (present_height() - 480) / 2;
    assert_eq!(src.rect, (162, top, 392, 480));
    assert_eq!(src.native_pitch, Some(2));
    // 784 x 480 native pixels filling the aspect's own picture shape.
    let (glass_w, glass_h) = (FB_WIDTH, crate::video::capture_height());
    assert_eq!(
        u64::from(src.par.0) * (glass_h * 784) as u64,
        u64::from(src.par.1) * (glass_w * 480) as u64
    );
    let layout = super::display_src_layout((1920, 1050), true, src, None);
    let (columns, rows) = layout.factors.expect("a whole-number fit");
    assert_eq!((columns % 2, rows % 2), (0, 0), "{layout:?}");
    assert_eq!(layout.display_dst.2 as usize, 784 * columns / 2);
    assert_eq!(layout.display_dst.3 as usize, 480 * rows / 2);
    assert_eq!(layout.filter, super::scaler::ScaleFilter::Nearest);

    // Autocrop shows the native content envelope, one to one.
    app.native_content_rect = Some(ContentRect {
        x0: 324 + 64,
        x1: 324 + 64 + 640,
        y0: top + 80,
        y1: top + 480,
    });
    let cropped = app.native_canvas_src(native, true);
    assert_eq!(cropped.rect, (162 + 32, top + 80, 320, 400));

    // A bezel frames the resampled glass instead; so does RTG scanout,
    // and an open overlay draws over a square-pixel canvas.
    app.bezel = crate::config::BezelStyle::Model1084;
    assert_eq!(app.native_display_for(true), None);
    assert_eq!(app.native_glass_rows_for(true), None);
    app.bezel = crate::config::BezelStyle::None;
    app.drop_hover = true;
    assert_eq!(app.native_display_for(true), None);
    app.drop_hover = false;
    app.rtg_present_dims = Some((640, 480));
    assert_eq!(app.native_display_for(true), None);

    // A frame painted straight into the main deinterlacer (the
    // powered-off test screen) replaces the glass rather than sitting
    // under it.
    app.rtg_present_dims = None;
    assert_eq!(app.native_display_for(true), Some(native));
    super::paint_test_screen(&mut app.fb);
    app.deinterlacer.push_field(
        &app.fb,
        crate::video::FB_HEIGHT,
        FB_WIDTH,
        false,
        true,
        true,
    );
    app.refresh_present_from_deinterlacer();
    assert_eq!(app.native_display_for(true), None);
}

/// End to end through the render worker on a DblNTSC frame (a 130-cck
/// super-hires line whose horizontal blank encloses the programmed
/// sync): asked for the native glass, the worker builds it from the
/// rendered field one to one -- the unblanked span's 784 native columns
/// centred on the 35 ns canvas, black around them -- and the
/// presentation buffer captures keep is byte for byte what it is
/// without the request.
#[test]
fn render_worker_builds_the_native_glass_beside_an_unchanged_presentation() {
    use crate::chipset::agnus::{
        AgnusRevision, BEAMCON0_BLANKEN, BEAMCON0_VARBEAMEN, BEAMCON0_VARHSYEN,
    };
    use crate::chipset::denise::DeniseRevision;
    use crate::video::bitplane::RenderInput;
    let mut app = test_app();
    {
        let bus = app.emu.bus_mut();
        bus.set_chipset_revisions(AgnusRevision::AgaAlice, DeniseRevision::AgaLisa);
        bus.agnus.write_htotal(0x81);
        bus.agnus.write_vtotal(0x1DD);
        bus.agnus.write_hsstrt(0x0B);
        bus.agnus.write_hsstop(0x15);
        bus.agnus.write_hbstrt(0x01);
        bus.agnus.write_hbstop(0x21);
        bus.agnus
            .write_beamcon0(BEAMCON0_VARBEAMEN | BEAMCON0_BLANKEN | BEAMCON0_VARHSYEN);
        // ECSENA | SHRES, and EXTBLKEN so the blank shows.
        bus.denise.bplcon0 = 0x0041;
        bus.denise.bplcon3 = 0x0001;
        bus.denise.palette.write_ocs(0, 0x0F80);
    }
    app.emu.step_video_frame().unwrap();
    app.emu.step_video_frame().unwrap();
    assert!(app.emu.bus().frame_geometry().programmable);
    assert_eq!(app.emu.bus().frame_canvas_scale(), 2);

    let width = 2 * FB_WIDTH;
    let canvas_rows = crate::video::PRESENT_HEIGHT_SQUARE;
    let render = |native_rows: Option<usize>| {
        let job = super::RenderJob {
            generation: 0,
            input: RenderInput::from_bus(app.emu.bus()),
            h_shift: 0,
            overscan: Overscan::Tv,
            deinterlace: true,
            phosphor: 0.0,
            native_rows,
            presentation_fb: Vec::new(),
            native_fb: Vec::new(),
        };
        let mut fb = vec![0u32; crate::video::MAX_CANVAS_PIXELS];
        super::render_job_to_presentation(
            job,
            &mut fb,
            &mut crate::video::deinterlace::Deinterlacer::new(),
            &mut super::NativeGlassBuilder::default(),
            &mut super::RepeatedPresentationCache::default(),
        )
    };
    let plain = render(None);
    let native = render(Some(canvas_rows));
    assert_eq!(plain.native, None);
    assert_eq!(
        (native.present_rows, native.present_width, native.placement),
        (plain.present_rows, plain.present_width, plain.placement)
    );
    let active = plain.present_rows * plain.present_width;
    assert_eq!(
        native.presentation_fb[..active],
        plain.presentation_fb[..active]
    );

    // The field the glass came from, rendered straight.
    let mut field = vec![0u32; crate::video::MAX_CANVAS_PIXELS];
    crate::video::bitplane::render_from_input(&RenderInput::from_bus(app.emu.bus()), &mut field);
    let frame = native.native.expect("a DblNTSC glass fits the canvas");
    assert_eq!((frame.rows, frame.width), (canvas_rows, width));
    let (x, y, w, h) = frame.placement.native_glass_rect(canvas_rows).unwrap();
    // The unblanked span: 392 hi-res columns from x = 8, natively.
    assert_eq!((x, w), ((width - 784) / 2, 784));
    let field_rows = app.emu.bus().frame_geometry().visible_lines;
    assert_eq!((y, h), ((canvas_rows - field_rows) / 2, field_rows));
    let black = rgba(0, 0, 0);
    let middle = &native.native_fb[(y + h / 2) * width..(y + h / 2 + 1) * width];
    assert!(
        middle[x..x + w].iter().all(|&px| px != black),
        "the glass shows the unblanked border colour to its edges"
    );
    for row in 0..canvas_rows {
        let out = &native.native_fb[row * width..(row + 1) * width];
        if (y..y + h).contains(&row) {
            let src = &field[(row - y) * width..(row - y + 1) * width];
            assert_eq!(out[x..x + w], src[16..16 + 784], "row {row}");
            assert!(out[..x].iter().chain(&out[x + w..]).all(|&px| px == black));
        } else {
            assert!(out.iter().all(|&px| px == black), "row {row}");
        }
    }
}

/// The texture factor of a natively drawn 35 ns glass is kept even, so
/// the present copy gives each native column whole texels; a classic
/// canvas's factor is left alone.
#[test]
fn texture_scale_stays_a_whole_multiple_of_the_native_glass_pitch() {
    let plan = |texture_scale| super::PresentPlan {
        texture_scale,
        multiple: Some(texture_scale),
    };
    for (scale, aligned) in [(1, 2), (2, 2), (3, 4), (4, 4)] {
        assert_eq!(
            super::align_texture_scale(plan(scale), 2).texture_scale,
            aligned
        );
        assert_eq!(super::align_texture_scale(plan(scale), 1), plan(scale));
    }
    // hidpi_texture off still holds a 35 ns glass's columns.
    let capped = cap_texture_scale(plan(3), false);
    assert_eq!(super::align_texture_scale(capped, 2).texture_scale, 2);
}

/// The present copy replicates a native glass buffer exactly at an even
/// texture factor: one texel column per 35 ns column at 2x and two at 4x,
/// and `texture_scale` texel rows per canvas row, so the nearest draw at
/// whole surface pixels per native pixel shows every one of them.
#[test]
fn present_copy_replicates_a_native_glass_exactly_at_even_texture_scales() {
    let rows = present_height();
    let width = 2 * FB_WIDTH;
    let src: Vec<u32> = (0..width * rows)
        .map(|i| 0xFF00_0000 | (((i / width) as u32) << 12) | (i % width) as u32)
        .collect();
    for scale in [2, 4] {
        let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
        copy_present_frame(&src, rows, width, &mut frame, scale, rows);
        let stride = texture_width(scale);
        let per_column = stride / width;
        for ty in 0..rows * scale {
            for tx in 0..stride {
                let at = (ty * stride + tx) * 4;
                let px = u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
                assert_eq!(
                    px,
                    src[(ty / scale) * width + tx / per_column],
                    "scale {scale} texel ({tx}, {ty})"
                );
            }
        }
    }
}

/// The autocrop latch grows immediately (content must never be cut),
/// holds through border-only frames, and shrinks only after the smaller
/// envelope has held steady for its stability window.
#[test]
fn autocrop_latch_grows_fast_and_shrinks_only_when_stable() {
    use crate::video::bitplane::ContentRect;
    let rect = |y0: usize, y1: usize| ContentRect {
        x0: 100,
        x1: 600,
        y0,
        y1,
    };
    let mut latch = super::AutocropLatch::default();

    // First content adopts outright.
    assert_eq!(latch.resolve(Some(rect(100, 400))), Some(rect(100, 400)));
    // Growth is immediate, to the union.
    assert_eq!(latch.resolve(Some(rect(50, 400))), Some(rect(50, 400)));
    // A border-only frame holds the crop.
    assert_eq!(latch.resolve(None), Some(rect(50, 400)));
    // A smaller envelope has to persist before the crop tightens...
    for _ in 0..super::AutocropLatch::SHRINK_STABLE_FRAMES - 1 {
        assert_eq!(latch.resolve(Some(rect(100, 350))), Some(rect(50, 400)));
    }
    // ...and adopts on the Nth consecutive frame.
    assert_eq!(latch.resolve(Some(rect(100, 350))), Some(rect(100, 350)));

    // A shrink candidate interrupted by a different frame starts over.
    let mut latch = super::AutocropLatch::default();
    latch.resolve(Some(rect(50, 400)));
    for _ in 0..super::AutocropLatch::SHRINK_STABLE_FRAMES - 1 {
        latch.resolve(Some(rect(100, 350)));
    }
    assert_eq!(latch.resolve(Some(rect(50, 400))), Some(rect(50, 400)));
    assert_eq!(latch.resolve(Some(rect(100, 350))), Some(rect(50, 400)));

    // Reset forgets everything, like a power cycle.
    latch.reset();
    assert_eq!(latch.resolve(None), None);
}

/// The sub-rect layout splits the chrome band off at the width-fit
/// scale, and integer scaling re-fits its whole multiple against the
/// rect rather than the full canvas -- the display using fewer lines is
/// what earns the larger multiple. A square shape (a canvas that already
/// has the picture's shape) takes the uniform multiple.
#[test]
fn display_src_layout_refits_the_multiple_against_the_rect() {
    use super::scaler::ScaleFilter::{Nearest, SharpBilinear};
    let crop = |rect| super::DisplaySrc {
        rect,
        par: (1, 1),
        horizontal_repeat: 1,
        native_pitch: None,
    };
    let game = (38, 69, 640, 400);
    // A 200-line lo-res game (400 woven rows, 640 canvas px wide) on a
    // 2000x1200 surface, above a pre-sized 100-row chrome band (the
    // caller sizes the band at the classic letterbox scale).
    let chrome = (30u32, 1100u32, 1940u32, 100u32);
    let layout = super::display_src_layout((2000, 1200), true, crop(game), Some(chrome));
    // The band passes through untouched, and the crop fits 2x whole
    // (min(2000/640, 1100/400) = 2), centred in the region above it.
    assert_eq!(layout.chrome_dst, Some(chrome));
    assert_eq!(
        layout.display_dst,
        ((2000 - 1280) / 2, (1100 - 800) / 2, 1280, 800)
    );
    assert_eq!(layout.filter, Nearest);
    assert_eq!(layout.src_canvas, game);
    // Two pixels per column, four per two-row field line.
    assert_eq!(layout.factors, Some((2, 4)));

    // The classic full canvas only fits 1x on the same surface: the crop
    // doubled the picture.
    assert_eq!(
        super::scaler::clip_rect_for((2000, 1200), (716, 581), Some(1)).2,
        716
    );

    // Without a whole multiple the crop falls back to its smooth fit.
    let layout = super::display_src_layout((600, 500), true, crop(game), None);
    assert_eq!(layout.filter, SharpBilinear);
    assert_eq!(layout.factors, None);
    assert!(layout.display_dst.2 <= 600);

    // A surface too small for the whole 716-wide canvas still holds a
    // whole multiple of a 640-wide crop: the fit is the crop's own, not
    // an inherited fallback from the classic full-canvas plan.
    let layout = super::display_src_layout((700, 500), true, crop(game), None);
    assert_eq!(layout.filter, Nearest);
    assert_eq!((layout.display_dst.2, layout.display_dst.3), (640, 400));

    // Smooth scaling keeps the sharp-bilinear fit of the crop.
    let layout = super::display_src_layout((2000, 1200), false, crop(game), None);
    assert_eq!(layout.chrome_dst, None);
    assert_eq!(layout.filter, SharpBilinear);
    assert_eq!(layout.factors, None);
    // Aspect preserved: 640x400 into 2000x1200 is height-limited.
    assert_eq!(layout.display_dst.3, 1200);
}

/// The glass ratio is the tv aspect's own model read back: the tv canvas
/// widens the captured aperture's columns onto the glass width and its
/// rows onto the glass height, and the ratio of the two is the shape of
/// a square-canvas pixel on that glass -- PAL a shade wider than tall,
/// NTSC the 5:6 of a 200-line display on a 4:3 screen. Full overscan
/// puts the whole woven field on the glass, both standards alike.
#[test]
fn glass_par_is_the_tv_canvas_model_read_back() {
    use crate::video::deinterlace::OUT_HEIGHT;
    use crate::video::PRESENT_HEIGHT_TV;
    let ratio = |(w, h): (u32, u32)| f64::from(w) / f64::from(h);
    let pal = super::glass_par(Overscan::Tv, Some(TV_PAL_PRESENT_HEIGHT), OUT_HEIGHT);
    let ntsc = super::glass_par(Overscan::Tv, Some(TV_NTSC_PRESENT_HEIGHT), OUT_HEIGHT);
    assert_eq!(
        pal,
        (
            (FB_WIDTH * TV_PAL_PRESENT_HEIGHT) as u32,
            (PRESENT_HEIGHT_TV * TV_CAPTURED_WIDTH) as u32
        )
    );
    assert!(
        (ratio(pal) - 1.0778).abs() < 5e-4,
        "PAL glass shape {}",
        ratio(pal)
    );
    assert!(
        (ratio(ntsc) - 0.8543).abs() < 5e-4,
        "NTSC glass shape {}",
        ratio(ntsc)
    );
    let field = (OUT_HEIGHT as u32, PRESENT_HEIGHT_TV as u32);
    for rows in [
        Some(TV_PAL_PRESENT_HEIGHT),
        Some(TV_NTSC_PRESENT_HEIGHT),
        None,
    ] {
        assert_eq!(super::glass_par(Overscan::Full, rows, OUT_HEIGHT), field);
    }
    // The browser reads the same shapes off its presentation buffer
    // (`buffer_glass_par`): the captured aperture at its woven rows, or the
    // whole field, shown in a 4:3 element.
    let same_shape = |a: (u32, u32), b: (u32, u32)| {
        u64::from(a.0) * u64::from(b.1) == u64::from(b.0) * u64::from(a.1)
    };
    assert!(same_shape(
        pal,
        super::buffer_glass_par(TV_CAPTURED_WIDTH, TV_PAL_PRESENT_HEIGHT)
    ));
    assert!(same_shape(
        ntsc,
        super::buffer_glass_par(TV_CAPTURED_WIDTH, TV_NTSC_PRESENT_HEIGHT)
    ));
    assert!(same_shape(
        field,
        super::buffer_glass_par(FB_WIDTH, OUT_HEIGHT)
    ));
    assert_eq!(super::glass_par(Overscan::Tv, None, OUT_HEIGHT), field);
}

/// The TV aperture's rect on the square canvas is the aperture between
/// its side pads and bezel bands, and its first row is the aperture's
/// first -- an even woven row, the start of a field-line pair -- with a
/// whole number of lines below it. Every display rect starts on a pair
/// like this: it is what lets the per-axis draw give a field line an odd
/// number of surface rows and still land each non-interlaced line, whose
/// two woven rows are identical, as one exact block (`per_axis_fit`).
#[test]
fn display_rects_start_on_field_lines() {
    use crate::video::PRESENT_HEIGHT_SQUARE;
    assert_eq!(TV_PRESENT_SOURCE_Y % 2, 0);
    for rows in [TV_PAL_PRESENT_HEIGHT, TV_NTSC_PRESENT_HEIGHT] {
        let rect = super::aperture_canvas_rect(rows);
        assert_eq!(
            rect,
            (
                TV_LIVE_PAD_X,
                (PRESENT_HEIGHT_SQUARE - rows) / 2,
                TV_CAPTURED_WIDTH,
                rows
            )
        );
        assert_eq!(
            tv_aperture_source_row(rect.1, PRESENT_HEIGHT_SQUARE, 1, rows),
            Some(0)
        );
        assert_eq!(rect.3 % 2, 0);
    }
    // A content rect on the square canvas keeps its woven bounds, which
    // the renderer states in whole field lines.
    use crate::config::TvCentre;
    let content = crate::video::bitplane::ContentRect {
        x0: 52,
        x1: 692,
        y0: 2 * 20,
        y1: 2 * 220,
    };
    let rect = super::canvas_content_rect(
        content,
        crate::video::deinterlace::OUT_HEIGHT,
        FB_WIDTH,
        Overscan::Tv,
        TvCentre::default(),
        Some(TV_NTSC_PRESENT_HEIGHT),
        PRESENT_HEIGHT_SQUARE,
    )
    .unwrap();
    let pad = (PRESENT_HEIGHT_SQUARE - TV_NTSC_PRESENT_HEIGHT) / 2;
    assert_eq!(rect.1, pad + content.y0 - TV_PRESENT_SOURCE_Y);
    assert_eq!(rect.3, content.y1 - content.y0);
}

/// The per-axis fit reaches the NTSC shapes amiga.vision's guide gives
/// ordinary displays -- 4:5 at 1080p and 4K, 6:7 at 1440p, 5:6 at 5K --
/// by counting pixels per field line rather than per woven row, prefers
/// a taller fit within the tolerance to a marginally truer one, settles
/// for the closest shape when nothing fits inside it, and gives up (to
/// the smooth fit) only below one pixel per column and per line. PAL's
/// glass shape is within the tolerance of square, so its fits are the
/// uniform multiples until the zoom admits a taller near-miss (8:7 with
/// seven rows per line) or a truer shape (16:15 with fifteen).
#[test]
fn per_axis_fit_reaches_the_ntsc_shapes_of_ordinary_displays() {
    use crate::video::deinterlace::OUT_HEIGHT;
    let ntsc = super::glass_par(Overscan::Tv, Some(TV_NTSC_PRESENT_HEIGHT), OUT_HEIGHT);
    let pal = super::glass_par(Overscan::Tv, Some(TV_PAL_PRESENT_HEIGHT), OUT_HEIGHT);
    let fit = super::per_axis_fit;
    // A 200-line lo-res display's content rect: 640 columns, 400 woven
    // rows (200 field lines).
    let game = (640, 400);
    // 1080p under a 44-row status bar: two pixels per column, five per
    // line -- 4:5, 1280x1000.
    assert_eq!(fit((1920, 1036), game, ntsc), Some((2, 5)));
    // 1440p with the bar hidden: 6:7 at 1920x1400; under the bar the
    // 1400 rows do not fit and 4:5 stands.
    assert_eq!(fit((2560, 1440), game, ntsc), Some((3, 7)));
    assert_eq!(fit((2560, 1396), game, ntsc), Some((2, 5)));
    // 4K: 4:5 at 2560x2000.
    assert_eq!(fit((3840, 2072), game, ntsc), Some((4, 10)));
    // 5K: thirteen rows per line offers 12:13 inside the tolerance, and
    // being taller it takes 3840x2600 over the truer 5:6 at 2400 rows;
    // with the bar hidden the fourteenth row admits 6:7, the truest of
    // all, at 3840x2800.
    assert_eq!(fit((5120, 2792), game, ntsc), Some((6, 13)));
    assert_eq!(fit((5120, 2880), game, ntsc), Some((6, 14)));
    // Taller beats truer inside the tolerance: room for 16 rows per line
    // takes 7:8 at 4480x3200 over 5:6 at 2400 rows.
    assert_eq!(fit((4480, 3200), game, ntsc), Some((7, 16)));
    // Nothing inside the tolerance: the closest shape, 1:1 at 640x400,
    // over the 2:3 that would stand taller.
    assert_eq!(fit((800, 600), game, ntsc), Some((1, 2)));
    // Below one pixel per column, or per line: no whole-number fit.
    assert_eq!(fit((600, 300), game, ntsc), None);
    assert_eq!(fit((700, 199), game, ntsc), None);

    let aperture = (TV_CAPTURED_WIDTH, TV_PAL_PRESENT_HEIGHT);
    assert_eq!(fit((1920, 1036), aperture, pal), Some((1, 2)));
    assert_eq!(fit((2560, 1396), aperture, pal), Some((2, 4)));
    // 4K under the bar: 8:7 at 2672x1890 stands taller than 1:1 at 3x;
    // with the bar hidden, 1:1 at 4x fills the height.
    assert_eq!(fit((3840, 2072), aperture, pal), Some((4, 7)));
    assert_eq!(fit((3840, 2160), aperture, pal), Some((4, 8)));
    // Fifteen rows per line: 16:15 is truer than 15:15 and takes it.
    assert_eq!(
        fit(
            (
                16 * TV_CAPTURED_WIDTH as u32,
                15 * TV_PAL_PRESENT_HEIGHT as u32
            ),
            aperture,
            pal
        ),
        Some((16, 30))
    );
}

/// The fit evaluates only the two column counts astride the ideal at
/// each height, and that loses nothing against trying every column: the
/// shape is monotone in the count at a fixed height, so the closest count
/// is one of the two, and the tolerance band holds one of them if it
/// holds any. Checked against the exhaustive rule over a grid of small
/// surfaces, rects and shapes; and a one-line autocrop rect on a large
/// surface, which the exhaustive scan would spend millions of steps on
/// per redraw, still answers.
#[test]
fn per_axis_fit_prunes_to_the_columns_astride_the_ideal() {
    use crate::video::deinterlace::OUT_HEIGHT;
    let exhaustive = |avail: (u32, u32), (w, h): (usize, usize), par: (u32, u32)| {
        let (max_columns, max_lines) = (avail.0 as usize / w, 2 * avail.1 as usize / h);
        let (pw, ph) = (u64::from(par.0), u64::from(par.1));
        let dev = |c: usize, l: usize| {
            let (a, b) = (2 * c as u64 * ph, l as u64 * pw);
            (a.max(b), a.min(b))
        };
        let within = |(hi, lo): (u64, u64)| hi * 10 <= lo * 11;
        let cmp = |a: (u64, u64), b: (u64, u64)| (a.0 * b.1).cmp(&(b.0 * a.1));
        type Candidate = ((usize, usize), (u64, u64), bool);
        let mut best: Option<Candidate> = None;
        for l in 1..=max_lines {
            for c in 1..=max_columns {
                let d = dev(c, l);
                let ok = within(d);
                let better = match best {
                    None => true,
                    Some((_, _, bok)) if ok != bok => ok,
                    Some((b, bd, true)) => l.cmp(&b.1).then(cmp(bd, d)).then(c.cmp(&b.0)).is_gt(),
                    Some((b, bd, false)) => cmp(bd, d).then(l.cmp(&b.1)).then(c.cmp(&b.0)).is_gt(),
                };
                if better {
                    best = Some(((c, l), d, ok));
                }
            }
        }
        best.map(|(f, _, _)| f)
    };
    let shapes = [
        super::glass_par(Overscan::Tv, Some(TV_PAL_PRESENT_HEIGHT), OUT_HEIGHT),
        super::glass_par(Overscan::Tv, Some(TV_NTSC_PRESENT_HEIGHT), OUT_HEIGHT),
        super::glass_par(Overscan::Full, None, OUT_HEIGHT),
        (1, 3),
        (3, 1),
    ];
    for par in shapes {
        for (w, h) in [(2, 2), (3, 2), (5, 4), (7, 6), (16, 10), (40, 30)] {
            for avail in [
                (1, 1),
                (7, 5),
                (40, 30),
                (97, 61),
                (160, 90),
                (200, 200),
                (300, 120),
            ] {
                assert_eq!(
                    super::per_axis_fit(avail, (w, h), par),
                    exhaustive(avail, (w, h), par),
                    "par {par:?} rect {w}x{h} on {avail:?}"
                );
            }
        }
    }
    // A one-line, two-column rect on a 4K surface: thousands of counts
    // on each axis, answered without the cross product.
    let ntsc = shapes[1];
    assert!(super::per_axis_fit((3840, 2160), (2, 2), ntsc).is_some());
}

/// Per-axis integer scaling draws the rect at exactly its factors -- the
/// columns times the horizontal one, the field lines times the vertical
/// one -- centred and point-sampled, and the cursor mapping inverts that
/// rect; the chrome band takes its rows off the fit; without a fit the
/// rect falls back to the smooth fit at the glass shape.
#[test]
fn per_axis_layout_draws_the_rect_at_its_factors() {
    use super::scaler::ScaleFilter::{Nearest, SharpBilinear};
    use crate::video::deinterlace::OUT_HEIGHT;
    let ntsc = super::glass_par(Overscan::Tv, Some(TV_NTSC_PRESENT_HEIGHT), OUT_HEIGHT);
    let src = super::DisplaySrc {
        rect: (38, 71, 640, 400),
        par: ntsc,
        horizontal_repeat: 1,
        native_pitch: None,
    };
    let layout = super::display_src_layout((1920, 1036), true, src, None);
    assert_eq!(layout.factors, Some((2, 5)));
    assert_eq!(
        layout.display_dst,
        ((1920 - 1280) / 2, (1036 - 1000) / 2, 1280, 1000)
    );
    assert_eq!(layout.filter, Nearest);
    assert_eq!(layout.src_canvas, src.rect);
    let (dx, dy, dw, dh) = layout.display_dst;
    let at = |x: u32, y: u32| {
        layout.cursor_position(winit::dpi::PhysicalPosition::new(
            f64::from(x),
            f64::from(y),
        ))
    };
    assert_eq!(at(dx, dy), Some((38, 71)));
    assert_eq!(at(dx + dw - 1, dy + dh - 1), Some((38 + 639, 71 + 399)));
    assert_eq!(at(dx + dw, dy), None);

    // A 100-row chrome band leaves 936 rows: four per line (1:1, the
    // closest shape with no 4:5 room) at 1280x800, centred above it.
    let chrome = (0u32, 936u32, 1920u32, 100u32);
    let layout = super::display_src_layout((1920, 1036), true, src, Some(chrome));
    assert_eq!(layout.factors, Some((2, 4)));
    assert_eq!(
        layout.display_dst,
        ((1920 - 1280) / 2, (936 - 800) / 2, 1280, 800)
    );
    assert_eq!(layout.chrome_dst, Some(chrome));

    // Too small for one pixel per column: the smooth fit, at the glass
    // shape rather than the rect's own.
    let shaped = 640.0 * f64::from(ntsc.0) / f64::from(ntsc.1) / 400.0;
    let layout = super::display_src_layout((600, 500), true, src, None);
    assert_eq!(layout.factors, None);
    assert_eq!(layout.filter, SharpBilinear);
    let (_, _, w, h) = layout.display_dst;
    assert!(w <= 600 && h <= 500);
    assert!((f64::from(w) / f64::from(h) - shaped).abs() < 0.01);
    // Smooth scaling draws the same shape: height-limited here.
    let layout = super::display_src_layout((2000, 1200), false, src, None);
    assert_eq!(layout.factors, None);
    assert_eq!(layout.display_dst.3, 1200);
    assert!((f64::from(layout.display_dst.2) / 1200.0 - shaped).abs() < 0.01);
}

/// A redraw that finds the host window at a size the surface was not
/// configured for re-applies it before drawing, whether the window grew or
/// shrank. A window manager resizing the window a moment before the Resized
/// event reaches us -- the fullscreen toggle's ordinary case -- otherwise
/// leaves `pixels` rebuilding a swapchain the driver rejects, in a retry loop
/// that never ends and never lets the corrective event through (issue #362).
#[test]
fn draw_re_applies_a_surface_size_the_window_has_moved_past() {
    let resize = |configured, (w, h)| {
        super::surface_resize_for_draw(configured, winit::dpi::PhysicalSize::new(w, h))
            .map(|size| (size.width, size.height))
    };

    // Matching sizes draw as they stand: no swapchain rebuild per frame.
    assert_eq!(resize((1432, 1162), (1432, 1162)), None);
    // Fullscreen entered (and left again) ahead of the event.
    assert_eq!(resize((1432, 1162), (3024, 1964)), Some((3024, 1964)));
    assert_eq!(resize((3024, 1964), (1432, 1162)), Some((1432, 1162)));
    // One axis alone is a mismatch too.
    assert_eq!(resize((1432, 1162), (1432, 900)), Some((1432, 900)));
    // A minimized window is reported like any other mismatch, so the caller's
    // minimized guard sees the 0x0 rather than the surface keeping its old
    // size unnoticed.
    assert_eq!(resize((1432, 1162), (0, 0)), Some((0, 0)));
}

/// The present worker acquires only for a window still at the size its job
/// was planned for. On Windows the main thread pumps the modal size-move
/// loop while the user drags, so the window changes size under frames still
/// queued for the worker; acquiring against that surface had `pixels` rebuild
/// the swapchain at the stale size without end, while the main thread waited
/// on the worker to reclaim the GPU side -- the window hung and the
/// swapchain churn slowed the whole host.
#[test]
fn present_worker_drops_a_frame_the_window_has_resized_past() {
    let current = |planned, live: Option<(u32, u32)>| {
        super::worker_surface_current(
            planned,
            live.map(|(w, h)| winit::dpi::PhysicalSize::new(w, h)),
        )
    };

    // The window is where the job was planned: present it.
    assert!(current((1432, 1162), Some((1432, 1162))));
    // A drag moved either edge after the job was queued: drop it.
    assert!(!current((1432, 1162), Some((1440, 1162))));
    assert!(!current((1432, 1162), Some((1432, 1150))));
    // Minimized under a queued frame: never present into a 0x0 window.
    assert!(!current((1432, 1162), Some((0, 0))));
    // Where the worker cannot ask the window (macOS), it presents as before.
    assert!(current((1432, 1162), None));
}

/// A surface still out of date after `pixels`' one reconfigure is the race
/// the worker's size check cannot close (a resize between the check and the
/// acquire). It drops the frame quietly; every other present failure is still
/// an error.
#[test]
fn an_out_of_date_surface_is_a_dropped_frame_not_an_error() {
    use pixels::{Error, GetSurfaceError};
    assert!(super::present_raced_a_resize(&Error::GetSurface(
        GetSurfaceError::Outdated
    )));
    assert!(!super::present_raced_a_resize(&Error::GetSurface(
        GetSurfaceError::Lost
    )));
    assert!(!super::present_raced_a_resize(&Error::GetSurface(
        GetSurfaceError::Init
    )));
    assert!(!super::present_raced_a_resize(&Error::Validation));
}

// --- Performance overlay (issue #370) ---

#[test]
fn perf_readout_derives_rates_from_counter_deltas() {
    let t0 = crate::timebase::Instant::now();
    let base = super::PerfBaseline {
        at: t0,
        running: true,
        emulated_frames: 1000,
        emulated_seconds: 20.0,
        busy: crate::timebase::Duration::from_millis(100),
        audio_underrun_frames: 0,
    };
    let current = super::PerfBaseline {
        at: t0 + crate::timebase::Duration::from_secs(2),
        running: true,
        // 100 frames and 2.0 emulated seconds in 2 s host: 50 fps, x1.00.
        emulated_frames: 1100,
        emulated_seconds: 22.0,
        // 800 ms of busy time over 100 frames: 8 ms/frame, 40% of the host.
        busy: crate::timebase::Duration::from_millis(900),
        // 10 underrun frames over the window: 5 per second.
        audio_underrun_frames: 10,
    };
    let r = super::perf_readout(&base, &current, 150.0, 3);
    assert!((r.fps - 50.0).abs() < 1e-9);
    assert!((r.speed - 1.0).abs() < 1e-9);
    assert!((r.emu_frame_ms - 8.0).abs() < 1e-9);
    assert!((r.host_percent - 40.0).abs() < 1e-9);
    assert!((r.audio_lead_ms - 150.0).abs() < 1e-9);
    assert!((r.audio_underruns_per_s - 5.0).abs() < 1e-9);
    assert_eq!(r.pacer_slips, 3);
}

#[test]
fn perf_readout_saturates_counters_that_moved_backwards() {
    // A guest reset cleared the cumulative stats mid-window; the readout
    // reports an empty window instead of going negative.
    let t0 = crate::timebase::Instant::now();
    let base = super::PerfBaseline {
        at: t0,
        running: true,
        emulated_frames: 1000,
        emulated_seconds: 20.0,
        busy: crate::timebase::Duration::from_millis(500),
        audio_underrun_frames: 10,
    };
    let current = super::PerfBaseline {
        at: t0 + crate::timebase::Duration::from_secs(1),
        running: true,
        emulated_frames: 5,
        emulated_seconds: 0.1,
        busy: crate::timebase::Duration::from_millis(2),
        audio_underrun_frames: 0,
    };
    let r = super::perf_readout(&base, &current, 0.0, 0);
    assert!(r.fps >= 0.0 && r.fps <= 5.0);
    assert!(r.speed >= 0.0);
    assert_eq!(r.host_percent, 0.0);
    assert_eq!(r.audio_underruns_per_s, 0.0);
}

#[test]
fn perf_overlay_lines_format_one_data_point_per_line() {
    let r = super::PerfReadout {
        fps: 49.96,
        speed: 0.999,
        emu_frame_ms: 3.21,
        host_percent: 16.4,
        audio_lead_ms: 148.3,
        audio_underruns_per_s: 0.0,
        pacer_slips: 2,
        jit_mhz: None,
    };
    assert_eq!(
        super::perf_overlay_lines(&r),
        vec![
            "50.0 fps",
            "x1.00",
            "emu 3.2 ms",
            "host 16%",
            "audio 148 ms",
            "xrun 0",
            "slip 2",
        ]
    );
}

#[test]
fn perf_overlay_shows_the_fastest_mode_jit_clock() {
    // `[cpu] speed = "fastest"` adds the governor's effective clock as a
    // last line; the fixed clock (above) prints none.
    let r = super::PerfReadout {
        jit_mhz: Some(212.4),
        ..Default::default()
    };
    let lines = super::perf_overlay_lines(&r);
    assert_eq!(lines.len(), 8);
    assert_eq!(lines.last().map(String::as_str), Some("cpu 212 MHz"));
}

/// The classic overlay anchor: the whole display region, what every
/// call site passes while autocrop is not presenting.
fn full_anchor() -> (usize, usize, usize, usize) {
    (0, 0, crate::video::FB_WIDTH, super::present_height())
}

#[test]
fn guest_overlay_maps_rects_and_text_onto_the_anchor() {
    use crate::uaelib::OverlayCmd;
    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    // A full-space filled rect covers the whole anchor in the guest's red
    // (0x00RRGGBB -> R in the low texture byte).
    let cmds = vec![OverlayCmd::FilledRect {
        l: 0,
        t: 0,
        r: 768,
        b: 576,
        colour: 0x00FF_0000,
    }];
    super::statusbar::draw_guest_overlay(
        &mut frame,
        &mut super::statusbar::GuestOverlayCache::default(),
        &cmds,
        scale,
        full_anchor(),
    );
    assert_eq!(pixel(&frame, 0, 0, scale), [255, 0, 0, 255]);
    assert_eq!(
        pixel(
            &frame,
            crate::video::FB_WIDTH - 1,
            super::present_height() - 1,
            scale
        ),
        [255, 0, 0, 255]
    );

    // A sub-rect anchor maps the same command onto only that rect.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::statusbar::draw_guest_overlay(
        &mut frame,
        &mut super::statusbar::GuestOverlayCache::default(),
        &cmds,
        scale,
        (100, 50, 200, 100),
    );
    assert_eq!(pixel(&frame, 99, 50, scale), [0, 0, 0, 0]);
    assert_eq!(pixel(&frame, 100, 50, scale), [255, 0, 0, 255]);
    assert_eq!(pixel(&frame, 299, 149, scale), [255, 0, 0, 255]);
    assert_eq!(pixel(&frame, 300, 149, scale), [0, 0, 0, 0]);

    // A half-space rect lands proportionally: the guest's 384 maps to the
    // anchor's midpoint.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let cmds = vec![OverlayCmd::FilledRect {
        l: 384,
        t: 0,
        r: 768,
        b: 576,
        colour: 0x0000_00FF,
    }];
    super::statusbar::draw_guest_overlay(
        &mut frame,
        &mut super::statusbar::GuestOverlayCache::default(),
        &cmds,
        scale,
        (0, 0, 200, 100),
    );
    assert_eq!(pixel(&frame, 99, 10, scale), [0, 0, 0, 0]);
    assert_eq!(pixel(&frame, 100, 10, scale), [0, 0, 255, 255]);

    // Text paints glyph pixels in the guest colour.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let cmds = vec![OverlayCmd::Text {
        l: 0,
        t: 0,
        text: "X".to_string(),
        colour: 0x0000_FF00,
    }];
    super::statusbar::draw_guest_overlay(
        &mut frame,
        &mut super::statusbar::GuestOverlayCache::default(),
        &cmds,
        scale,
        full_anchor(),
    );
    let lit = (0..8 * 8)
        .filter(|i| pixel(&frame, i % 8, i / 8, scale) == [0, 255, 0, 255])
        .count();
    assert!(lit > 4, "an X paints several glyph pixels, got {lit}");

    // An empty list is a strict no-op.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::statusbar::draw_guest_overlay(
        &mut frame,
        &mut super::statusbar::GuestOverlayCache::default(),
        &[],
        scale,
        full_anchor(),
    );
    assert!(frame.iter().all(|&b| b == 0));
}

#[test]
fn guest_overlay_rasterization_budget_drops_trailing_commands() {
    use crate::uaelib::OverlayCmd;
    let scale = 1;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    // 40 full-anchor fills: the budget (32 anchor-fulls) lands the first
    // 32 and drops the tail, matching the trap's own drop-newest rule.
    // The last landed colour is command 31's green channel value.
    let cmds: Vec<OverlayCmd> = (0..40)
        .map(|i| OverlayCmd::FilledRect {
            l: 0,
            t: 0,
            r: 768,
            b: 576,
            colour: 0x0000_0100 * (i + 1),
        })
        .collect();
    super::statusbar::draw_guest_overlay(
        &mut frame,
        &mut super::statusbar::GuestOverlayCache::default(),
        &cmds,
        scale,
        full_anchor(),
    );
    assert_eq!(
        pixel(&frame, 10, 10, scale),
        [0, 32, 0, 255],
        "the 32nd fill is the last to land; the 40th never draws"
    );
}

#[test]
fn guest_overlay_cache_replays_only_on_a_changed_list() {
    use crate::uaelib::OverlayCmd;
    let scale = 1;
    let mut cache = super::statusbar::GuestOverlayCache::default();
    let red = vec![OverlayCmd::FilledRect {
        l: 0,
        t: 0,
        r: 768,
        b: 576,
        colour: 0x00FF_0000,
    }];
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::statusbar::draw_guest_overlay(&mut frame, &mut cache, &red, scale, full_anchor());
    assert_eq!(pixel(&frame, 5, 5, scale), [255, 0, 0, 255]);
    // Same list, same cache: the cached raster composites identically.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::statusbar::draw_guest_overlay(&mut frame, &mut cache, &red, scale, full_anchor());
    assert_eq!(pixel(&frame, 5, 5, scale), [255, 0, 0, 255]);
    // A changed list re-rasterizes through the same cache.
    let green = vec![OverlayCmd::FilledRect {
        l: 0,
        t: 0,
        r: 768,
        b: 576,
        colour: 0x0000_FF00,
    }];
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::statusbar::draw_guest_overlay(&mut frame, &mut cache, &green, scale, full_anchor());
    assert_eq!(pixel(&frame, 5, 5, scale), [0, 255, 0, 255]);
}

#[test]
fn guest_overlay_text_scales_up_and_clips_to_the_anchor() {
    use crate::uaelib::OverlayCmd;
    // texture_scale 2: the anchor ratio sits just under 2 (about 1.86),
    // which flooring rendered at half size; the nearest whole scale is 2.
    let scale = 2;
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let cmds = vec![OverlayCmd::Text {
        l: 0,
        t: 0,
        text: "M".to_string(),
        colour: 0x0000_FF00,
    }];
    super::statusbar::draw_guest_overlay(
        &mut frame,
        &mut super::statusbar::GuestOverlayCache::default(),
        &cmds,
        scale,
        full_anchor(),
    );
    let lit_wide = (0..16 * 16)
        .filter(|i| {
            let (x, y) = (i % 16, i / 16);
            x >= 8 && pixel(&frame, x, y, scale) == [0, 255, 0, 255]
        })
        .count();
    assert!(
        lit_wide > 0,
        "a 2x glyph reaches past the 1x glyph cell's 8-pixel width"
    );

    // A sub-rect anchor: text placed at the overlay's right edge clips
    // at the anchor boundary instead of painting into the letterbox.
    let scale = 1;
    let anchor = (100, 50, 200, 100);
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    let cmds = vec![OverlayCmd::Text {
        l: 760,
        t: 280,
        text: "MMMM".to_string(),
        colour: 0x00FF_0000,
    }];
    super::statusbar::draw_guest_overlay(
        &mut frame,
        &mut super::statusbar::GuestOverlayCache::default(),
        &cmds,
        scale,
        anchor,
    );
    let (ax, ay, aw, ah) = anchor;
    let mut inside = 0;
    for y in 0..texture_height(scale) {
        for x in 0..texture_width(scale) {
            if pixel(&frame, x, y, scale) == [0, 0, 0, 0] {
                continue;
            }
            assert!(
                x >= ax && x < ax + aw && y >= ay && y < ay + ah,
                "overlay pixel at ({x},{y}) escaped the anchor rect"
            );
            inside += 1;
        }
    }
    assert!(
        inside > 0,
        "the clipped text still paints inside the anchor"
    );
}

#[test]
fn perf_overlay_draws_top_right_and_steps_below_the_record_badge() {
    let scale = 1;
    let lines = vec!["50.0 fps".to_string(), "slip 0".to_string()];
    let margin = 8;
    let probe_x = crate::video::FB_WIDTH - margin - 1;
    let probe_y = margin + 2;

    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::draw_perf_overlay(&mut frame, &lines, scale, false, 0, full_anchor());
    // The backing box reaches the top-right margin corner...
    assert_ne!(pixel(&frame, probe_x, probe_y, scale), [0, 0, 0, 0]);
    // ...and the top-left of the display is untouched.
    assert_eq!(pixel(&frame, margin, probe_y, scale), [0, 0, 0, 0]);

    // With the record badge up the block starts below it, leaving the
    // badge's corner rows alone.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::draw_perf_overlay(&mut frame, &lines, scale, true, 0, full_anchor());
    assert_eq!(pixel(&frame, probe_x, probe_y, scale), [0, 0, 0, 0]);

    // Nothing to draw is a no-op, not a stray empty box.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::draw_perf_overlay(&mut frame, &[], scale, false, 0, full_anchor());
    assert!(frame.iter().all(|&b| b == 0));

    // A monitor front and a bowed preset round that corner away, so the
    // block leaves it on both axes and the corner it used to occupy is
    // empty. Where it lands is pinned by
    // `the_overlays_leave_the_corner_on_both_axes`; this only asks that it
    // moved at all, and that the old corner was vacated.
    let inset = super::bezel::corner_inset(
        crate::config::BezelStyle::Model1084,
        super::crt_shader::face_curvature(crate::config::ShaderKind::Crt),
        1.0,
        scale,
    );
    assert!(
        inset > margin,
        "the inset must clear the probe to be tested"
    );
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::draw_perf_overlay(&mut frame, &lines, scale, false, inset, full_anchor());
    assert_eq!(pixel(&frame, probe_x, probe_y, scale), [0, 0, 0, 0]);
    assert_ne!(
        pixel(&frame, probe_x - inset, probe_y + inset, scale),
        [0, 0, 0, 0]
    );
}

#[test]
fn the_overlays_leave_the_corner_on_both_axes() {
    // `corner_inset` solves for a corner that moves diagonally: it walks
    // the probe in from the side and up from the bottom together. An
    // overlay that spent the figure on one axis only would come to rest
    // exactly where the solver said it must not, and the figure would read
    // as correct the whole time. So pin the placement, not the number.
    let scale = 1;
    let inset = super::bezel::corner_inset(
        crate::config::BezelStyle::Model1084,
        super::crt_shader::face_curvature(crate::config::ShaderKind::Crt),
        1.0,
        scale,
    );
    assert!(
        inset > 0,
        "nothing to test if the picture keeps its corners"
    );
    let margin = 8 * scale;
    let fw = crate::video::FB_WIDTH * scale;
    let display_h = crate::video::present_height() * scale;

    // The drawn extent of whatever was painted into `frame`.
    let bounds = |frame: &[u8]| {
        let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0usize, usize::MAX, 0usize);
        for y in 0..texture_height(scale) {
            for x in 0..texture_width(scale) {
                if pixel(frame, x, y, scale) != [0, 0, 0, 0] {
                    x0 = x0.min(x);
                    x1 = x1.max(x);
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                }
            }
        }
        (x0, x1, y0, y1)
    };

    // The message is in the bottom-left corner: in from the left and up
    // from the foot of the picture, by the inset on each.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::draw_osd(&mut frame, "corner", false, scale, inset, full_anchor());
    let (x0, _, _, y1) = bounds(&frame);
    assert_eq!(x0, margin + inset, "the OSD did not come in from the left");
    assert_eq!(
        y1,
        display_h - margin - inset - 1,
        "the OSD did not rise off the foot"
    );

    // The badge and the readout share the top-right one.
    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::draw_record_badge(&mut frame, scale, inset, full_anchor());
    let (_, x1, y0, _) = bounds(&frame);
    assert_eq!(
        x1,
        fw - margin - inset - 1,
        "the record badge did not come in from the right"
    );
    assert_eq!(y0, margin + inset, "the record badge did not drop");

    let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
    super::draw_perf_overlay(
        &mut frame,
        &["50.0 fps".to_string()],
        scale,
        false,
        inset,
        full_anchor(),
    );
    let (_, x1, y0, _) = bounds(&frame);
    assert_eq!(
        x1,
        fw - margin - inset - 1,
        "the performance readout did not come in from the right"
    );
    assert_eq!(y0, margin + inset, "the performance readout did not drop");
}

/// The GPU RTG pass overdraws the display after the composed buffer is
/// drawn, and only the boxes the corner overlays report are put back over
/// it: a pixel one of them paints outside its box would vanish on an RTG
/// screen. Each box is exactly the painted extent, and a message too long
/// for the display reports the text that runs out of its box too.
#[test]
fn corner_overlays_report_a_box_holding_every_pixel_they_paint() {
    // The painted extent of `frame`, as a rect.
    let painted = |frame: &[u8], scale: usize| {
        let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0usize, usize::MAX, 0usize);
        for y in 0..texture_height(scale) {
            for x in 0..texture_width(scale) {
                if pixel(frame, x, y, scale) != [0, 0, 0, 0] {
                    x0 = x0.min(x);
                    x1 = x1.max(x);
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                }
            }
        }
        assert!(x0 <= x1, "nothing was painted");
        super::Rect {
            x: x0,
            y: y0,
            w: x1 - x0 + 1,
            h: y1 - y0 + 1,
        }
    };
    let contains = |outer: super::Rect, inner: super::Rect| {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.w <= outer.x + outer.w
            && inner.y + inner.h <= outer.y + outer.h
    };
    let lines = vec!["50.0 fps".to_string(), "slip 0".to_string()];
    for scale in [1, 2] {
        let blank = || vec![0u8; texture_width(scale) * texture_height(scale) * 4];

        let mut frame = blank();
        let rect = super::draw_record_badge(&mut frame, scale, 0, full_anchor());
        assert_eq!(rect, painted(&frame, scale), "record badge at {scale}x");

        let mut frame = blank();
        let rect = super::draw_perf_overlay(&mut frame, &lines, scale, true, 0, full_anchor())
            .expect("a readout with lines paints a box");
        assert_eq!(rect, painted(&frame, scale), "perf readout at {scale}x");

        let mut frame = blank();
        let rect = super::draw_osd(&mut frame, "Saved", false, scale, 0, full_anchor());
        assert_eq!(rect, painted(&frame, scale), "OSD at {scale}x");

        let mut frame = blank();
        let long = "Saved ".repeat(40);
        let rect = super::draw_osd(&mut frame, &long, false, scale, 0, full_anchor());
        let extent = painted(&frame, scale);
        assert!(
            contains(rect, extent),
            "the long OSD painted {extent:?} outside its reported {rect:?} at {scale}x"
        );
        assert!(rect.x + rect.w <= texture_width(scale));
    }
    // Nothing to draw reports no box.
    let mut frame = vec![0u8; texture_width(1) * texture_height(1) * 4];
    assert_eq!(
        super::draw_perf_overlay(&mut frame, &[], 1, false, 0, full_anchor()),
        None
    );
}

#[test]
fn floppy_notice_wraps_within_a_crop_and_paints_the_filename_suffix() {
    let anchor = (40, 30, 352, 192);
    for scale in [1, 2] {
        let draw = |variant| {
            let mut frame = vec![0; texture_width(scale) * texture_height(scale) * 4];
            let text = format!(
                "DF0: Megademo (1989-01-07)(Jungle Command - Magnificent Force - Joy)[{variant}].adf"
            );
            let rect = super::draw_wrapped_osd(&mut frame, &text, false, scale, 0, anchor);
            (frame, rect)
        };
        let (original, rect) = draw("a2");
        let (alternate, other_rect) = draw("a3");
        assert_eq!(rect, other_rect);
        assert!(rect.x >= anchor.0 * scale && rect.y >= anchor.1 * scale);
        assert!(rect.x + rect.w <= (anchor.0 + anchor.2) * scale);
        assert!(rect.y + rect.h <= (anchor.1 + anchor.3) * scale);
        assert!(rect.h > 24 * scale, "the filename needs multiple lines");
        assert_ne!(
            original, alternate,
            "the rendered suffix distinguishes variants"
        );
    }
}

#[test]
fn floppy_notice_with_no_spaces_in_the_filename_fits_a_two_line_crop() {
    let anchor = (40, 30, 664, 50);
    let name = format!("DF0: {}.adf", "0123456789".repeat(6));
    for scale in [1, 2] {
        let mut frame = vec![0; texture_width(scale) * texture_height(scale) * 4];
        let rect = super::draw_wrapped_osd(&mut frame, &name, false, scale, 0, anchor);
        assert_eq!(rect.h, 42 * scale);
        assert_eq!(rect.y, anchor.1 * scale);
        assert!(rect.x + rect.w <= (anchor.0 + anchor.2) * scale);
    }
}

/// The RTG pass draws over the display's rows of the display rect: the
/// canvas's first `present_height()` rows in the classic layout, where
/// the chrome below them stays the composed texture's, and the whole
/// rect of a debug pane, whose canvas is the display alone.
#[test]
fn the_rtg_viewport_is_the_display_rows_of_the_display_rect() {
    let canvas_h = super::window_present_height();
    let ph = super::present_height();
    let layout = |src_canvas, display_dst| super::PresentLayout {
        src_canvas,
        display_dst,
        filter: super::scaler::ScaleFilter::Nearest,
        chrome_dst: None,
        factors: None,
    };
    let classic = layout(
        (0, 0, FB_WIDTH, canvas_h),
        (5, 7, 2 * FB_WIDTH as u32, 2 * canvas_h as u32),
    );
    assert_eq!(
        classic.rtg_viewport(),
        (5.0, 7.0, 2.0 * FB_WIDTH as f32, 2.0 * ph as f32)
    );
    let pane = layout((0, 0, FB_WIDTH, ph), (40, 30, 900, 677));
    assert_eq!(pane.rtg_viewport(), (40.0, 30.0, 900.0, 677.0));
}

/// Native RTG pixels fit against the host display area, before any chipset
/// canvas letterboxing. In particular 640x480 reaches 2x on 1080p even though
/// the full canvas and chrome fit only once. DPI changes texture resolution,
/// never the physical multiple of a board pixel.
#[test]
fn integer_rtg_layout_fits_native_pixels_against_the_surface() {
    use super::scaler::ScaleFilter::Nearest;
    use winit::dpi::PhysicalPosition;
    for dpi in [1.0, 1.5, 2.0] {
        for (surface, native, expected) in [
            ((1920, 1080), (640, 480), (1280, 960)),
            ((1920, 1040), (640, 480), (1280, 960)),
            ((1280, 720), (640, 480), (640, 480)),
            ((3840, 2160), (640, 480), (2560, 1920)),
            ((1920, 1080), (800, 600), (800, 600)),
            ((1920, 1080), (320, 200), (1600, 1000)),
        ] {
            let layout = super::surface_present_layout(surface, dpi, true, None, Some(native));
            let (x, y, w, h) = layout.display_dst;
            assert_eq!((w, h), expected, "{surface:?} {native:?} DPI {dpi}");
            let chrome_h = layout.chrome_dst.map_or(0, |c| c.3);
            assert_eq!(x, (surface.0 - w) / 2);
            assert_eq!(y, (surface.1 - chrome_h - h) / 2);
            assert_eq!(layout.filter, Nearest);
            assert_eq!(layout.src_canvas, (0, 0, FB_WIDTH, super::present_height()));
            assert_eq!(layout.rtg_integer_picture(native), [0.0, 0.0, 1.0, 1.0]);
            assert_eq!(
                layout.rtg_viewport(),
                (x as f32, y as f32, w as f32, h as f32)
            );
            // The transparent UI is independent; guest pointer mapping follows
            // the native board placement.
            assert_eq!(layout.draws()[0].dst, layout.display_dst);
            assert_eq!(
                layout.cursor_position(PhysicalPosition::new(x as f64, y as f64)),
                Some((0, 0))
            );
            assert_eq!(
                layout.cursor_position(PhysicalPosition::new(
                    (x + w / 2) as f64,
                    (y + h / 2) as f64
                )),
                Some((FB_WIDTH as i32 / 2, super::present_height() as i32 / 2))
            );
            assert!(layout
                .cursor_position(PhysicalPosition::new((x + w) as f64, y as f64))
                .is_none());
            if let Some((cx, cy, cw, ch)) = layout.chrome_dst {
                assert_eq!(cy + ch, surface.1);
                assert!(y + h <= cy);
                assert_eq!(layout.draws()[1].dst, (cx, cy, cw, ch));
                assert_eq!(
                    layout.cursor_position(PhysicalPosition::new(cx as f64, cy as f64)),
                    Some((0, super::present_height() as i32))
                );
            }
        }
    }
    let classic = super::surface_present_layout((1920, 1080), 1.0, true, None, None);
    assert_eq!(classic.display_dst.2, FB_WIDTH as u32);
    assert_eq!(
        classic.rtg_integer_picture((640, 480))[2] * FB_WIDTH as f32,
        640.0
    );
}

/// With no bar the entire viewport is available. Panel bands reserve their
/// actual height; a native mode that cannot fit at 1x shrinks with its own
/// aspect instead of being cropped or stretched to the chipset canvas.
#[test]
fn integer_rtg_layout_reserves_chrome_and_falls_back_below_native_size() {
    use super::scaler::ScaleFilter::{Nearest, SharpBilinear};
    let native = (640, 480);
    let full = super::integer_rtg_present_layout((0, 0, 1280, 960), native, None);
    assert_eq!(full.display_dst, (0, 0, 1280, 960));
    assert_eq!(full.filter, Nearest);
    assert_eq!(full.draws().len(), 1);
    let panel = (602, 900, 716, 180);
    let layout = super::integer_rtg_present_layout((0, 0, 1920, 1080), native, Some(panel));
    assert_eq!(layout.display_dst, (640, 210, 640, 480));
    assert_eq!(layout.chrome_dst, Some(panel));
    let small = super::surface_present_layout((600, 450), 1.0, true, None, Some(native));
    assert_eq!(small.filter, SharpBilinear);
    let (_, _, w, h) = small.display_dst;
    assert!(w <= 600 && h <= 450);
    assert!((w as f64 / h as f64 - 4.0 / 3.0).abs() < 0.01);
    assert_eq!(small.rtg_integer_picture(native), [0.0, 0.0, 1.0, 1.0]);
    // Invalid modes and smooth scaling retain the existing canvas layout.
    for (integer, native) in [(true, (0, 480)), (true, (640, 0)), (false, (640, 480))] {
        assert_eq!(
            super::surface_present_layout((1920, 1080), 1.0, integer, None, Some(native)),
            super::surface_present_layout((1920, 1080), 1.0, integer, None, None)
        );
    }
}

/// The debugger uses the same native fit within its offset display pane,
/// including its pointer transform, without reserving main-window chrome.
#[test]
fn integer_rtg_layout_fits_the_debug_pane() {
    use winit::dpi::PhysicalPosition;
    let layout = super::debug_present_layout((17, 73, 1920, 1080), true, None, Some((640, 480)));
    assert_eq!(layout.display_dst, (337, 133, 1280, 960));
    assert!(layout.chrome_dst.is_none());
    assert_eq!(
        layout.cursor_position(PhysicalPosition::new(337.0, 133.0)),
        Some((0, 0))
    );
    assert_eq!(layout.rtg_integer_picture((640, 480)), [0.0, 0.0, 1.0, 1.0]);
}

/// Host UI stays square at a whole canvas multiple in every RTG mode,
/// including the square canvas used by live integer scaling (570 rows).
#[test]
fn rtg_ui_canvas_fit_preserves_glyph_aspect_and_pointer_coordinates() {
    use winit::dpi::PhysicalPosition;
    for rows in [537usize, 570] {
        for (surface, chrome_h) in [
            ((1920u32, 1080u32), 44),
            ((1920, 1080), 0),
            ((800, 600), 0),
            ((3840, 2160), 132),
        ] {
            let viewport = (17, 29, surface.0, surface.1 - chrome_h);
            let chrome =
                (chrome_h > 0).then_some((17, 29 + surface.1 - chrome_h, surface.0, chrome_h));
            let ui = super::ui_canvas_layout(viewport, true, chrome, (FB_WIDTH, rows));
            let (x, y, w, h) = ui.display_dst;
            let m = (surface.0 / FB_WIDTH as u32).min((surface.1 - chrome_h) / rows as u32);
            assert!(m >= 1);
            assert_eq!((w, h), (m * FB_WIDTH as u32, m * rows as u32));
            assert_eq!(ui.chrome_dst, chrome);
            assert_eq!(
                ui.cursor_position(PhysicalPosition::new(x as f64, y as f64)),
                Some((0, 0))
            );
            assert_eq!(
                ui.cursor_position(PhysicalPosition::new(
                    (x + w / 2) as f64,
                    (y + h / 2) as f64
                )),
                Some((FB_WIDTH as i32 / 2, rows as i32 / 2))
            );
        }
    }
    let small = super::ui_canvas_layout((0, 0, 600, 400), true, None, (716, 570));
    assert!(small.factors.is_none());
    assert!((small.display_dst.2 as f64 / small.display_dst.3 as f64 - 716.0 / 570.0).abs() < 0.01);
}

#[test]
fn rtg_corner_sprites_keep_ui_scale_at_the_picture_corners() {
    let ph = super::present_height();
    let ui = super::ui_canvas_layout(
        (0, 0, 1920, 1036),
        true,
        Some((602, 1036, 716, 44)),
        (FB_WIDTH, ph),
    );
    let k = ui.display_dst.2 as f32 / FB_WIDTH as f32;
    for native in [(640, 480), (1280, 720), (1920, 1080), (320, 200)] {
        let board = super::integer_rtg_present_layout(
            (0, 0, 1920, 1080),
            native,
            Some((602, 1036, 716, 44)),
        );
        let (bx, by, bw, bh) = board.rtg_viewport();
        for scale in [1, 2] {
            let mut frame = vec![0; texture_width(scale) * texture_height(scale) * 4];
            let anchor = (0, 0, FB_WIDTH, ph);
            let rec = super::draw_record_badge(&mut frame, scale, 0, anchor);
            let perf =
                super::draw_perf_overlay(&mut frame, &["50 fps".into()], scale, true, 0, anchor)
                    .unwrap();
            let osd = super::draw_osd(&mut frame, "Ready", false, scale, 0, anchor);
            for (rect, bottom) in [(rec, false), (perf, false), (osd, true)] {
                let dst = super::rtg_corner_dst(&ui, &board, rect, scale, bottom);
                assert_eq!(dst[2] / rect.w as f32, dst[3] / rect.h as f32);
                assert_eq!(dst[2] / rect.w as f32, k / scale as f32);
                if bottom {
                    assert!((dst[0] - bx - 8.0 * k).abs() < 1e-3);
                    assert!((by + bh - dst[1] - dst[3] - 8.0 * k).abs() < 1e-3);
                } else {
                    assert!((bx + bw - dst[0] - dst[2] - 8.0 * k).abs() < 1e-3);
                }
                assert!(dst[0] >= bx && dst[1] >= by);
                assert!(dst[0] + dst[2] <= bx + bw + 1e-3 && dst[1] + dst[3] <= by + bh + 1e-3);
            }
        }
    }
}

/// Issue 816: under integer scaling the RTG pass draws the board's
/// picture at a whole multiple of its own pixels, centred in the display
/// with black margins around it, so the corner overlays anchor to the
/// picture and not to the display around it. A 640x480 board sits 38
/// canvas columns in from each side of the 716-wide display at 1x and
/// at 2x alike, and the performance readout comes the usual margin in
/// from the picture's top-right corner, where the whole display's anchor
/// put it over the margin. A display too small for a 1:1 copy is filled,
/// so its picture is the whole display.
#[test]
fn an_integer_rtg_picture_anchors_the_corner_overlays_inside_it() {
    let canvas_h = super::window_present_height();
    let ph = super::present_height();
    assert!(ph >= 480, "the display holds a 480-row board at 1x");
    let classic = |display_dst| super::PresentLayout {
        src_canvas: (0, 0, FB_WIDTH, canvas_h),
        display_dst,
        filter: super::scaler::ScaleFilter::Nearest,
        chrome_dst: None,
        factors: None,
    };
    // The picture's rows, in canvas pixels, rounded in.
    let top = (ph - 480) as f32 / 2.0;
    let rows = (top.ceil() as usize, (top + 480.0).floor() as usize);
    let lines = vec!["50.0 fps".to_string(), "slip 0".to_string()];
    for m in [1u32, 2] {
        let layout = classic((100, 20, m * FB_WIDTH as u32, m * canvas_h as u32));
        let anchor = super::picture_canvas_rect(layout.rtg_integer_picture((640, 480)));
        assert_eq!(anchor, (38, rows.0, 640, rows.1 - rows.0), "at {m}x");
        for scale in [1, 2] {
            let margin = 8 * scale;
            let mut frame = vec![0u8; texture_width(scale) * texture_height(scale) * 4];
            let rect = super::draw_perf_overlay(&mut frame, &lines, scale, false, 0, anchor)
                .expect("a readout with lines paints a box");
            assert_eq!(rect.x + rect.w, (38 + 640) * scale - margin);
            assert_eq!(rect.y, rows.0 * scale + margin);
            assert!(rect.x >= 38 * scale && rect.y + rect.h <= rows.1 * scale);
            let old = super::draw_perf_overlay(&mut frame, &lines, scale, false, 0, full_anchor())
                .expect("a readout with lines paints a box");
            assert!(
                old.x + old.w > (38 + 640) * scale,
                "the whole display's anchor no longer reaches past the picture"
            );
        }
    }
    let small = classic((0, 0, 600, 500));
    assert_eq!(
        super::picture_canvas_rect(small.rtg_integer_picture((640, 480))),
        full_anchor()
    );
}

#[test]
fn translucent_ui_accumulates_coverage_without_an_opaque_background() {
    let mut frame = vec![0u8; texture_width(1) * texture_height(1) * 4];
    let blend = super::statusbar::blend_pixel;
    blend(&mut frame, 0, 0, rgba(200, 100, 50), 0.0, 1);
    assert_eq!(pixel(&frame, 0, 0, 1), [0; 4]);
    blend(&mut frame, 0, 0, rgba(200, 100, 50), 0.5, 1);
    assert_eq!(pixel(&frame, 0, 0, 1), [200, 100, 50, 128]);
    blend(&mut frame, 0, 0, rgba(0, 200, 150), 0.5, 1);
    assert_eq!(pixel(&frame, 0, 0, 1), [67, 167, 117, 192]);
    // Existing opaque CPU composition keeps its original rounding.
    frame[..4].copy_from_slice(&rgba(11, 21, 33).to_le_bytes());
    blend(&mut frame, 0, 0, rgba(200, 100, 50), 0.25, 1);
    assert_eq!(pixel(&frame, 0, 0, 1), [58, 41, 37, 255]);
}

#[test]
fn perf_counters_accrue_busy_time_and_reset_with_the_guest() {
    let mut app = test_app();
    app.emu.step_frame().expect("step");
    let counters = app.emu.perf_counters();
    assert!(counters.busy > crate::timebase::Duration::ZERO);
    assert_eq!(counters.pacer_slips, 0);
    // A guest reset clears the counters with the rest of the stats.
    app.emu.keyboard_reset().expect("reset");
    let counters = app.emu.perf_counters();
    assert_eq!(counters.busy, crate::timebase::Duration::ZERO);
    assert_eq!(counters.pacer_slips, 0);
}

#[test]
fn pacer_counts_a_slip_when_it_reanchors_past_the_catchup_limit() {
    let mut app = test_app();
    app.emu.set_paced(true);
    // Pretend the run started long ago: the pacer sees a hopeless lag,
    // re-anchors instead of sleeping, and counts the dropped time.
    app.emu.stats.started_at =
        Some(crate::timebase::Instant::now() - crate::timebase::Duration::from_secs(10));
    app.emu.step_frame().expect("step");
    assert_eq!(app.emu.perf_counters().pacer_slips, 1);
}

/// The general warp-boot gate (src/warpboot.rs) wired through the app:
/// engaging unpaces the machine and mutes live audio, the poll holds the
/// warp until the emulated-time condition, and finishing re-paces and
/// clears the one-shot gate. The pure state machine is covered in
/// warpboot.rs; this drives the real App plumbing against a live
/// emulator.
#[test]
fn warp_boot_gate_warps_until_the_timestamp_then_repaces() {
    let mut app = test_app();
    app.powered_on = true;
    app.warp_boot = Some(crate::warpboot::WarpBootGate::new(
        crate::warpboot::WarpBootCondition::Until(0.05),
    ));
    app.engage_warp_boot();
    assert!(!app.emu.paced(), "the boot phase runs unpaced");
    assert!(
        !app.poll_warp_boot(),
        "the gate holds before the target time"
    );

    while app.emu.bus().emulated_seconds() < 0.05 {
        app.emu.step_frame().expect("frame");
    }
    assert!(app.poll_warp_boot(), "the gate ends at the target time");
    assert!(app.emu.paced(), "real-time pacing resumes");
    assert!(app.warp_boot.is_none(), "the gate is one-shot");

    // A second poll after the phase ended is a no-op.
    assert!(!app.poll_warp_boot());
}

/// The manual warp toggle cancels a pending warp-boot gate: one press
/// means normal-speed, audible emulation, not a fight with the gate.
#[test]
fn manual_warp_toggle_cancels_the_warp_boot_gate() {
    let mut app = test_app();
    app.powered_on = true;
    app.warp_boot = Some(crate::warpboot::WarpBootGate::new(
        crate::warpboot::WarpBootCondition::StorageIdle(10.0),
    ));
    app.engage_warp_boot();
    assert!(!app.emu.paced());
    app.toggle_warp();
    assert!(app.warp_boot.is_none(), "the toggle cancels the gate");
    assert!(app.emu.paced(), "one press lands on paced, audible");
}

/// Programmatic warp (a control client or the guest) versus the manual
/// toggle: only the former mutes live audio and records a hold.
#[test]
fn programmatic_warp_mutes_audio_but_manual_warp_does_not() {
    use super::app_session::WarpSource;
    let states = Rc::new(RefCell::new(Vec::new()));
    let mut app = test_app_with_audio(Box::new(SuspensionSink {
        states: Rc::clone(&states),
    }));
    app.powered_on = true;
    app.emu.set_paced(true);
    app.sync_live_audio_suspension();
    assert_eq!(states.borrow().last(), Some(&false));

    let outcome = app.set_warp(true, WarpSource::Guest);
    assert!(outcome.changed);
    assert!(outcome.note.is_none());
    assert!(!app.emu.paced());
    assert!(app.warp_holds.contains(WarpSource::Guest));
    assert_eq!(states.borrow().last(), Some(&true), "guest warp is silent");

    // One press of the hotkey ends it: paced and audible again.
    app.toggle_warp();
    assert!(app.emu.paced());
    assert!(app.warp_holds.is_empty());
    assert_eq!(states.borrow().last(), Some(&false));

    // The manual toggle warps without a hold and without muting.
    app.toggle_warp();
    assert!(!app.emu.paced());
    assert!(app.warp_holds.is_empty());
    assert_eq!(states.borrow().last(), Some(&false));
    app.toggle_warp();
    assert!(app.emu.paced());

    // Holds are independent: a control client's warp-off releases only
    // its own hold, so a guest hold keeps the machine warping (the
    // outcome says who) until the guest releases it.
    app.set_warp(true, WarpSource::Guest);
    let outcome = app.set_warp(false, WarpSource::Control);
    assert!(!outcome.changed);
    assert!(
        outcome.note.as_deref().is_some_and(|n| n.contains("guest")),
        "{:?}",
        outcome.note
    );
    assert!(!app.emu.paced());
    assert!(app.warp_holds.contains(WarpSource::Guest));
    assert_eq!(states.borrow().last(), Some(&true), "still silent");
    let outcome = app.set_warp(false, WarpSource::Guest);
    assert!(outcome.changed);
    assert!(app.emu.paced());
    assert!(app.warp_holds.is_empty());
    assert_eq!(states.borrow().last(), Some(&false));
}

#[test]
fn power_off_releases_a_programmatic_hold() {
    use super::app_session::WarpSource;
    let states = Rc::new(RefCell::new(Vec::new()));
    let mut app = test_app_with_audio(Box::new(SuspensionSink {
        states: Rc::clone(&states),
    }));
    app.powered_on = true;
    app.emu.set_paced(true);
    app.set_warp(true, WarpSource::Control);
    assert!(!app.emu.paced());
    app.power_off();
    assert!(app.emu.paced(), "the hold goes with the machine");
    assert!(app.warp_holds.is_empty());
}

/// Control-protocol warp control through the windowed drain.
#[cfg(feature = "control")]
mod warp_control {
    use super::super::app_session::WarpSource;
    use super::{
        test_app, test_app_with_audio, test_app_with_audio_cpu_and_program, SuspensionSink,
    };
    use crate::control::exec::parse_method;
    use crate::control::windowed::{ControlHandle, CtlMsg};
    use serde_json::{json, Value};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc::{Receiver, Sender};

    type App = super::super::App;

    fn attach(app: &mut App) -> (Sender<CtlMsg>, Receiver<String>) {
        let (handle, cmd_tx, reply_rx) = ControlHandle::test_pair();
        app.attach_control(handle, &crate::control::Config::new(":0".into()));
        (cmd_tx, reply_rx)
    }

    fn call(
        app: &mut App,
        cmd_tx: &Sender<CtlMsg>,
        reply_rx: &Receiver<String>,
        id: u64,
        method: &str,
        params: Value,
    ) -> Value {
        let req = parse_method(method, &params).expect("request should parse");
        cmd_tx.send(CtlMsg::Request { id: json!(id), req }).unwrap();
        app.drain_control();
        loop {
            let line = reply_rx.try_recv().expect("a reply should be queued");
            let msg: Value = serde_json::from_str(&line).expect("replies are JSON");
            if msg["id"] == id {
                return msg["result"].clone();
            }
        }
    }

    /// Every queued line whose method is `method`.
    fn events(reply_rx: &Receiver<String>, method: &str) -> Vec<Value> {
        let mut found = Vec::new();
        while let Ok(line) = reply_rx.try_recv() {
            let msg: Value = serde_json::from_str(&line).expect("lines are JSON");
            if msg["method"] == method {
                found.push(msg["params"].clone());
            }
        }
        found
    }

    fn audio_app() -> (App, Rc<RefCell<Vec<bool>>>) {
        let states = Rc::new(RefCell::new(Vec::new()));
        let mut app = test_app_with_audio(Box::new(SuspensionSink {
            states: Rc::clone(&states),
        }));
        app.powered_on = true;
        // A windowed session is paced; the fixture's emulator starts
        // unpaced like a headless run.
        app.emu.set_paced(true);
        app.sync_live_audio_suspension();
        (app, states)
    }

    fn fit_uaelib(app: &mut App) {
        let mut lib = crate::uaelib::UaeLib::new();
        lib.mute_stdout();
        app.emu.bus_mut().attach_uaelib(lib);
    }

    fn profile_options(dir: &std::path::Path) -> crate::profile::ProfileOptions {
        crate::profile::ProfileOptions {
            path: dir.to_path_buf(),
            frames: 100,
            slots: false,
            memory: false,
            screenshots: crate::profile::ScreenshotMode::None,
            pc_samples: false,
            samples: false,
            registers: false,
            unwind: None,
            relocation_bases: Vec::new(),
            code_ranges: Vec::new(),
            coverage: false,
            trigger: None,
        }
    }

    #[test]
    fn closing_the_analyzer_panel_keeps_a_profiling_session_armed() {
        let mut app = test_app();
        app.powered_on = true;
        app.open_frame_analyzer();
        assert!(app.emu.bus().frame_analyzer_enabled());
        let dir =
            std::env::temp_dir().join(format!("copperline-profile-panel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        app.emu.profile_start(profile_options(&dir)).unwrap();
        app.emu.bus_mut().advance_chipset(4);
        let owner_cck_before_close = app
            .emu
            .bus()
            .frame_bus_trace()
            .unwrap()
            .owner_cck
            .iter()
            .sum::<u64>();
        app.close_tool_panel(super::super::ToolPanelKind::FrameAnalyzer);
        assert!(
            app.emu.bus().frame_analyzer_enabled(),
            "the capture adopts the arming instead of losing its trace"
        );
        assert!(
            !app.emu.bus().frame_analyzer_full(),
            "an owner-only capture releases the pane's full-record level"
        );
        assert_eq!(
            app.emu
                .bus()
                .frame_bus_trace()
                .unwrap()
                .owner_cck
                .iter()
                .sum::<u64>(),
            owner_cck_before_close,
            "demotion must preserve the profile's current owner samples"
        );
        let status = app
            .emu
            .profile_stop(serde_json::Value::Null, serde_json::json!([]))
            .unwrap();
        assert_eq!(status["active"], false);
        assert!(
            !app.emu.bus().frame_analyzer_enabled(),
            "stop disarms the adopted arming"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_stop_rearms_an_open_analyzer_panel() {
        let (mut app, _states) = audio_app();
        app.open_frame_analyzer();
        let dir =
            std::env::temp_dir().join(format!("copperline-profile-rearm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, rx) = attach(&mut app);
        // profile.start via the drain would need a JSON path; drive the
        // emulator directly and stop through the protocol, which is the
        // ownership-sensitive step.
        app.emu.profile_start(profile_options(&dir)).unwrap();
        let reply = call(&mut app, &tx, &rx, 1, "profile.stop", json!({}));
        assert_eq!(reply["active"], false);
        assert!(
            app.emu.bus().frame_analyzer_enabled(),
            "an open pane keeps its trace after profile.stop"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warp_set_unpaces_mutes_audio_and_names_the_hold() {
        let (mut app, states) = audio_app();
        let (tx, rx) = attach(&mut app);
        let reply = call(&mut app, &tx, &rx, 1, "warp.set", json!({"on": true}));
        assert_eq!(reply["on"], true);
        assert_eq!(reply["paced"], false);
        assert_eq!(reply["source"], "control");
        assert_eq!(reply["headless"], false);
        assert!(reply["note"].is_null());
        assert!(!app.emu.paced());
        assert!(app.warp_holds.contains(WarpSource::Control));
        assert_eq!(
            states.borrow().last(),
            Some(&true),
            "control warp is silent"
        );
        let osd = app.active_osd_text().expect("an OSD names the requester").0;
        assert!(osd.contains("control client"), "{osd}");
        assert!(
            events(&rx, "event.warp").is_empty(),
            "the client's own warp.set gets a reply, not an event"
        );

        let reply = call(&mut app, &tx, &rx, 2, "warp.set", json!({"on": false}));
        assert_eq!(reply["on"], false);
        assert_eq!(reply["source"], "none");
        assert!(app.emu.paced());
        assert!(app.warp_holds.is_empty());
        assert_eq!(states.borrow().last(), Some(&false));

        let reply = call(&mut app, &tx, &rx, 3, "warp.get", json!({}));
        assert_eq!(reply["on"], false);
        assert_eq!(reply["source"], "none");
    }

    #[test]
    fn warp_get_reports_an_engaged_gate_and_warp_set_false_cancels_it() {
        let mut app = test_app();
        app.powered_on = true;
        app.emu.set_paced(true);
        app.warp_boot = Some(crate::warpboot::WarpBootGate::new(
            crate::warpboot::WarpBootCondition::StorageIdle(10.0),
        ));
        app.engage_warp_boot();
        assert!(!app.emu.paced());
        let (tx, rx) = attach(&mut app);
        let reply = call(&mut app, &tx, &rx, 1, "warp.get", json!({}));
        assert_eq!(reply["on"], true);
        assert_eq!(reply["source"], "boot");
        call(&mut app, &tx, &rx, 2, "warp.set", json!({"on": false}));
        assert!(app.warp_boot.is_none(), "warp off cancels the gate");
        assert!(app.emu.paced());
    }

    /// A machine parked in STOP with every interrupt masked in SR: no
    /// interrupt can reach the CPU, so a step that hunts for its wake-up
    /// shows up as the emulated frames it gives the machine, where the
    /// single slice this used to take stood still. Paused, because the
    /// control protocol's bounded step verbs refuse a running machine.
    fn stopped_app() -> App {
        let mut app = test_app_with_audio_cpu_and_program(
            Box::new(crate::audio::NullSink),
            crate::config::CpuModel::M68000,
            &[0x4E72, 0x2700], // STOP #$2700
        );
        app.powered_on = true;
        app.paused = true;
        app
    }

    #[test]
    fn a_windowed_control_step_carries_a_cpu_parked_in_stop() {
        let mut app = stopped_app();
        let (tx, rx) = attach(&mut app);
        call(&mut app, &tx, &rx, 1, "step", json!({"n": 1}));
        assert!(app.emu.machine.stopped(), "the program parks the CPU");

        let before = app.emu.bus().emulated_frames();
        call(&mut app, &tx, &rx, 2, "step", json!({"n": 1}));
        let advanced = app.emu.bus().emulated_frames() - before;
        assert!(
            (1..=crate::emulator::DEBUG_STOP_WAKEUP_FRAMES).contains(&advanced),
            "a windowed control step should hunt for the wake-up, bounded: \
             advanced {advanced} frame(s)"
        );
        assert!(app.emu.machine.stopped(), "nothing can wake a masked CPU");
    }

    #[test]
    fn control_warp_hold_outlives_a_finishing_boot_gate() {
        let (mut app, states) = audio_app();
        app.warp_boot = Some(crate::warpboot::WarpBootGate::new(
            crate::warpboot::WarpBootCondition::Until(0.05),
        ));
        app.engage_warp_boot();
        let (tx, rx) = attach(&mut app);
        let reply = call(&mut app, &tx, &rx, 1, "warp.set", json!({"on": true}));
        assert_eq!(reply["source"], "control");

        // Run past the gate's timestamp: the gate ends, the hold keeps
        // the machine warping and silent.
        let mut ended = false;
        for _ in 0..12 {
            app.emu.step_frame().unwrap();
            if app.poll_warp_boot() {
                ended = true;
                break;
            }
        }
        assert!(ended, "the gate should end within a dozen frames");
        assert!(app.warp_boot.is_none());
        assert!(!app.emu.paced());
        assert!(app.warp_holds.contains(WarpSource::Control));
        assert_eq!(states.borrow().last(), Some(&true));
        assert!(
            events(&rx, "event.warp").is_empty(),
            "pacing did not change"
        );

        // The hotkey ends it, and the client hears about it.
        app.toggle_warp();
        assert!(app.emu.paced());
        assert!(app.warp_holds.is_empty());
        assert_eq!(states.borrow().last(), Some(&false));
        let warp = events(&rx, "event.warp");
        assert_eq!(warp.len(), 1);
        assert_eq!(warp[0]["on"], false);
        assert_eq!(warp[0]["source"], "manual");
        assert!(warp[0]["position"]["frame"].is_number());
    }

    #[test]
    fn guest_warp_request_flips_pacing_and_notifies_the_client() {
        let (mut app, states) = audio_app();
        fit_uaelib(&mut app);
        let (tx, rx) = attach(&mut app);
        assert!(!app.service_uaelib(), "nothing pending");

        app.emu
            .bus_mut()
            .uaelib
            .as_mut()
            .unwrap()
            .request_warp(true);
        assert!(app.service_uaelib(), "pacing changed: the burst breaks");
        assert!(!app.emu.paced());
        assert!(app.warp_holds.contains(WarpSource::Guest));
        assert_eq!(states.borrow().last(), Some(&true));
        let warp = events(&rx, "event.warp");
        assert_eq!(warp.len(), 1);
        assert_eq!(warp[0]["on"], true);
        assert_eq!(warp[0]["source"], "guest");
        let reply = call(&mut app, &tx, &rx, 1, "warp.get", json!({}));
        assert_eq!(reply["source"], "guest");

        app.emu
            .bus_mut()
            .uaelib
            .as_mut()
            .unwrap()
            .request_warp(false);
        assert!(app.service_uaelib());
        assert!(app.emu.paced());
        assert!(app.warp_holds.is_empty());
        assert_eq!(states.borrow().last(), Some(&false));
        let warp = events(&rx, "event.warp");
        assert_eq!(warp.len(), 1);
        assert_eq!(warp[0]["on"], false);
        assert_eq!(warp[0]["source"], "guest");
    }

    #[test]
    fn control_disconnect_releases_a_control_hold() {
        let (mut app, states) = audio_app();
        let (tx, rx) = attach(&mut app);
        call(&mut app, &tx, &rx, 1, "warp.set", json!({"on": true}));
        assert!(app.warp_holds.contains(WarpSource::Control));
        tx.send(CtlMsg::Disconnected).unwrap();
        app.drain_control();
        assert!(
            app.emu.paced(),
            "a warp the client engaged has no client left to release it"
        );
        assert!(app.warp_holds.is_empty());
        assert_eq!(states.borrow().last(), Some(&false));
    }

    #[test]
    fn warp_set_is_refused_during_a_capture_run() {
        let mut app = test_app();
        app.powered_on = true;
        app.auto_shot
            .push((50.0, std::path::PathBuf::from("shot.png")));
        app.emu.set_paced(false);
        let (tx, rx) = attach(&mut app);
        let reply = call(&mut app, &tx, &rx, 1, "warp.set", json!({"on": false}));
        assert!(reply["note"].is_string(), "{reply}");
        assert!(!app.emu.paced(), "a capture run is never re-paced");
        assert_eq!(
            reply["source"], "capture",
            "not misreported as a manual toggle"
        );
        let reply = call(&mut app, &tx, &rx, 2, "warp.set", json!({"on": true}));
        assert!(reply["note"].is_string());
        assert!(app.warp_holds.is_empty());
        let reply = call(&mut app, &tx, &rx, 3, "warp.get", json!({}));
        assert_eq!(reply["on"], true);
        assert_eq!(reply["source"], "capture");
    }

    #[test]
    fn debug_subscription_streams_guest_lines_through_the_drain() {
        let mut app = test_app();
        app.powered_on = true;
        fit_uaelib(&mut app);
        let (tx, rx) = attach(&mut app);
        let state = call(
            &mut app,
            &tx,
            &rx,
            1,
            "events.subscribe",
            json!({"events": ["debug"]}),
        );
        assert_eq!(state["active"], json!(["debug"]));
        app.emu
            .bus_mut()
            .uaelib
            .as_mut()
            .unwrap()
            .queue_debug_line("hello from the guest");
        app.control_emit_events();
        let debug = events(&rx, "event.debug");
        assert_eq!(debug.len(), 1);
        assert_eq!(debug[0]["kind"], "log");
        assert_eq!(debug[0]["text"], "hello from the guest");
    }
}

#[cfg(feature = "gdb")]
mod gdb_drain {
    use super::{test_app, test_app_with_audio_cpu_and_program};
    use crate::gdbstub::core::{checksum, hex_encode};
    use crate::gdbstub::windowed::{GdbHandle, GdbMsg};
    use std::sync::mpsc::{Receiver, Sender};

    fn attached_app() -> (super::super::App, Sender<GdbMsg>, Receiver<String>) {
        let mut app = test_app();
        let (handle, cmd_tx, frame_rx) = GdbHandle::test_pair();
        app.attach_gdb(handle, &crate::gdbstub::Config::new(":0".into()));
        cmd_tx.send(GdbMsg::Connected).unwrap();
        (app, cmd_tx, frame_rx)
    }

    pub(super) fn packet(cmd_tx: &Sender<GdbMsg>, payload: &str) {
        cmd_tx.send(GdbMsg::Packet(payload.to_string())).unwrap();
    }

    pub(super) fn monitor(cmd_tx: &Sender<GdbMsg>, command: &str) {
        packet(cmd_tx, &format!("qRcmd,{}", hex_encode(command.as_bytes())));
    }

    /// The wire framing `GdbHandle::send_packet` produces for `payload`.
    pub(super) fn frame(payload: &str) -> String {
        format!("${payload}#{:02x}", checksum(payload.as_bytes()))
    }

    pub(super) fn frames(frame_rx: &Receiver<String>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(f) = frame_rx.try_recv() {
            out.push(f);
        }
        out
    }

    #[test]
    fn a_windowed_stepi_carries_a_cpu_parked_in_stop() {
        // STOP #$2700 masks every interrupt, so nothing wakes this CPU:
        // the hunt for its wake-up is visible as the emulated frames the
        // `s` packet gives the machine, where a single slice stood still.
        let mut app = test_app_with_audio_cpu_and_program(
            Box::new(crate::audio::NullSink),
            crate::config::CpuModel::M68000,
            &[0x4E72, 0x2700],
        );
        app.powered_on = true;
        let (handle, cmd_tx, frame_rx) = GdbHandle::test_pair();
        app.attach_gdb(handle, &crate::gdbstub::Config::new(":0".into()));
        cmd_tx.send(GdbMsg::Connected).unwrap();

        packet(&cmd_tx, "s");
        app.drain_gdb();
        assert!(app.emu.machine.stopped(), "the program parks the CPU");
        let before = app.emu.bus().emulated_frames();

        packet(&cmd_tx, "s");
        app.drain_gdb();
        let advanced = app.emu.bus().emulated_frames() - before;
        assert!(
            (1..=crate::emulator::DEBUG_STOP_WAKEUP_FRAMES).contains(&advanced),
            "stepi should hunt for the wake-up, bounded: advanced {advanced} frame(s)"
        );
        assert!(
            !frames(&frame_rx).is_empty(),
            "each step replies with a stop"
        );
    }

    #[test]
    fn bartman_run_waits_for_the_client_before_booting() {
        for bartman in [false, true] {
            for run in [false, true] {
                let mut app = test_app();
                app.paused = false;
                let (handle, _, _) = GdbHandle::test_pair();
                let mut config = crate::gdbstub::Config::new(":0".into());
                config.bartman = bartman;
                config.stop_on_load = run.then(|| "hello".into());
                app.attach_gdb(handle, &config);
                assert_eq!(app.paused, bartman && run);
            }
        }
    }

    #[test]
    fn bartman_initial_stop_loads_the_waiting_guest_and_keeps_restart_state() {
        let mut app = test_app();
        app.emu = crate::gdbstub::testkit::emulator_with_loadseg_program();
        app.paused = false;
        let (handle, cmd_tx, frame_rx) = GdbHandle::test_pair();
        let mut config = crate::gdbstub::Config::new(":0".into());
        config.bartman = true;
        config.stop_on_load = Some("hello".into());
        app.attach_gdb(handle, &config);
        assert!(app.paused);
        let before = app.emu.machine.pc();
        app.drain_gdb();
        assert_eq!(app.emu.machine.pc(), before);

        cmd_tx.send(GdbMsg::Connected).unwrap();
        packet(&cmd_tx, "?");
        packet(&cmd_tx, "qOffsets");
        app.drain_gdb();
        assert_eq!(
            frames(&frame_rx),
            vec![frame("S05"), frame("00014004;00015004")]
        );
        assert!(app.paused);
        assert!(app.gdb.as_ref().unwrap().core.run_stop.is_none());
        let entry = app.emu.machine.pc();
        assert_ne!(entry, before);
        assert!(app.emu.machine.debug_set_register(17, before));
        monitor(&cmd_tx, "reset");
        app.drain_gdb();
        assert_eq!(frames(&frame_rx).last(), Some(&frame("OK")));
        assert_eq!(app.emu.machine.pc(), entry);
    }

    #[test]
    fn attach_pauses_and_a_breakpoint_completes_a_deferred_continue() {
        let (mut app, cmd_tx, frame_rx) = attached_app();
        app.drain_gdb();
        assert!(app.paused, "attaching stops the target");

        // A Z0 breakpoint installs into the machine's break store (the
        // burst loop steps whole frames; the core's polled list alone
        // would never fire here).
        let target = app.emu.machine.pc().wrapping_add(8) & 0x00FF_FFFF;
        packet(&cmd_tx, &format!("Z0,{target:x},2"));
        app.drain_gdb();
        assert_eq!(frames(&frame_rx), vec![frame("OK")]);
        assert!(app.emu.machine.ui_breaks().is_breakpoint(target));

        // Continue defers its reply and lets the frame loop run.
        packet(&cmd_tx, "c");
        app.drain_gdb();
        assert!(!app.paused, "continue resumes the machine");
        assert!(frames(&frame_rx).is_empty(), "the stop reply is deferred");

        // The hit surfaces mid-frame, answers the client, and leaves the
        // local debugger window closed.
        app.emu.step_frame().expect("frame");
        assert!(app.surface_debug_stop());
        assert!(app.paused);
        assert_eq!(app.emu.machine.pc() & 0x00FF_FFFF, target);
        assert_eq!(frames(&frame_rx), vec![frame("T05hwbreak:;thread:1;")]);
        assert!(
            app.debugger_panel.is_none(),
            "a remote stop must not commandeer the local debugger"
        );
    }

    #[test]
    fn an_interrupt_pauses_and_always_gets_a_stop_reply() {
        let (mut app, cmd_tx, frame_rx) = attached_app();
        app.drain_gdb();
        packet(&cmd_tx, "c");
        app.drain_gdb();
        assert!(!app.paused);
        cmd_tx.send(GdbMsg::Interrupt).unwrap();
        app.drain_gdb();
        assert!(app.paused, "0x03 pauses the machine");
        assert_eq!(frames(&frame_rx), vec![frame("T05thread:1;")]);
    }

    #[test]
    fn a_step_replies_synchronously_and_stays_paused() {
        let (mut app, cmd_tx, frame_rx) = attached_app();
        app.drain_gdb();
        let before = app.emu.retired_instructions();
        packet(&cmd_tx, "s");
        app.drain_gdb();
        assert!(app.paused);
        assert!(app.emu.retired_instructions() > before);
        assert_eq!(frames(&frame_rx), vec![frame("T05thread:1;")]);
    }

    #[test]
    fn detach_removes_only_gdb_installed_break_state() {
        let (mut app, cmd_tx, frame_rx) = attached_app();
        app.drain_gdb();
        // The GUI owns a breakpoint of its own.
        let gui_break = app.emu.machine.pc().wrapping_add(0x20) & 0x00FF_FFFF;
        app.emu.machine.ui_set_breakpoint(gui_break, None, 0);
        // The client sets one at the same spot (never touched: the GUI
        // owns it) and one of its own, plus a register watch through the
        // intercepted monitor command.
        let own_break = app.emu.machine.pc().wrapping_add(0x40) & 0x00FF_FFFF;
        packet(&cmd_tx, &format!("Z0,{gui_break:x},2"));
        packet(&cmd_tx, &format!("Z0,{own_break:x},2"));
        monitor(&cmd_tx, "watch-reg DMACON");
        app.drain_gdb();
        assert!(app.emu.machine.ui_breaks().is_breakpoint(own_break));
        assert!(app.emu.machine.ui_breaks().reg_watches.contains(&0x096));
        let sent = frames(&frame_rx);
        assert_eq!(sent.last(), Some(&frame("OK")));
        assert!(
            sent.iter()
                .any(|f| f.contains(&hex_encode(b"watching DMACON"))),
            "monitor output arrives as O packets: {sent:?}"
        );

        cmd_tx.send(GdbMsg::Disconnected).unwrap();
        app.drain_gdb();
        assert!(
            app.emu.machine.ui_breaks().is_breakpoint(gui_break),
            "detach must leave GUI-owned points alone"
        );
        assert!(!app.emu.machine.ui_breaks().is_breakpoint(own_break));
        assert!(!app.emu.machine.ui_breaks().reg_watches.contains(&0x096));
    }

    #[test]
    fn monitor_warp_holds_until_disconnect_releases_it() {
        let (mut app, cmd_tx, _frame_rx) = attached_app();
        // The fixture starts unpaced; warp semantics are defined against
        // a paced interactive session.
        app.emu.set_paced(true);
        app.drain_gdb();
        monitor(&cmd_tx, "warp on");
        app.drain_gdb();
        assert!(!app.emu.paced(), "monitor warp on unpaces the machine");
        assert!(app
            .warp_holds
            .contains(super::super::app_session::WarpSource::Gdb));
        cmd_tx.send(GdbMsg::Disconnected).unwrap();
        app.drain_gdb();
        assert!(
            app.emu.paced(),
            "a disconnect releases the client's warp hold"
        );
        assert!(app.warp_holds.is_empty());
    }

    #[test]
    fn kill_detaches_and_the_window_survives() {
        let (mut app, cmd_tx, frame_rx) = attached_app();
        app.drain_gdb();
        let own_break = app.emu.machine.pc().wrapping_add(8) & 0x00FF_FFFF;
        packet(&cmd_tx, &format!("Z0,{own_break:x},2"));
        packet(&cmd_tx, "k");
        app.drain_gdb();
        assert!(!app.emu.machine.ui_breaks().is_breakpoint(own_break));
        assert!(
            app.gdb.is_some(),
            "the server keeps serving for the next client"
        );
        assert!(
            !app.gdb.as_ref().unwrap().handle.connected(),
            "kill closes the connection instead of exiting the window"
        );
        let _ = frames(&frame_rx);
    }

    #[test]
    fn a_gui_removed_gdb_breakpoint_is_restored_on_the_next_sync() {
        let (mut app, cmd_tx, frame_rx) = attached_app();
        app.drain_gdb();
        let target = app.emu.machine.pc().wrapping_add(8) & 0x00FF_FFFF;
        packet(&cmd_tx, &format!("Z0,{target:x},2"));
        app.drain_gdb();
        assert!(app.emu.machine.ui_breaks().is_breakpoint(target));
        // The GUI toggles the client's point off; the client's
        // acknowledged break state is authoritative for its own points,
        // so the next packet's sync restores it.
        app.emu.machine.ui_set_breakpoint(target, None, 0);
        assert!(!app.emu.machine.ui_breaks().is_breakpoint(target));
        packet(&cmd_tx, "qC");
        app.drain_gdb();
        assert!(
            app.emu.machine.ui_breaks().is_breakpoint(target),
            "an acknowledged Z0 point must not silently stay gone"
        );
        // And a z0 removal still takes it out for good.
        packet(&cmd_tx, &format!("z0,{target:x},2"));
        app.drain_gdb();
        assert!(!app.emu.machine.ui_breaks().is_breakpoint(target));
        let _ = frames(&frame_rx);
    }

    #[test]
    fn a_memory_write_packet_does_not_fire_the_machine_word_watch() {
        let (mut app, cmd_tx, frame_rx) = attached_app();
        app.drain_gdb();
        // The fixture boots with the reset ROM overlay on, which shadows
        // low chip RAM; drop it so the write lands.
        app.emu.bus_mut().mem.overlay = false;
        let addr = 0x0005_0000u32;
        packet(&cmd_tx, &format!("Z2,{addr:x},2"));
        app.drain_gdb();
        assert!(app
            .emu
            .machine
            .ui_breaks()
            .watches
            .iter()
            .any(|w| w.addr == addr));
        let _ = frames(&frame_rx);
        // Writing the watched word through the stub must not fire the
        // watch on the next step: the machine baselines are refreshed
        // like CCP's memory.write does.
        packet(&cmd_tx, &format!("M{addr:x},2:beef"));
        packet(&cmd_tx, "s");
        app.drain_gdb();
        assert_eq!(
            frames(&frame_rx),
            vec![frame("OK"), frame("T05thread:1;")],
            "the stub's own write must not report a watchpoint hit"
        );
    }

    #[test]
    fn qxfer_libraries_read_arms_the_machine_loadseg_catch() {
        let (mut app, cmd_tx, frame_rx) = attached_app();
        app.drain_gdb();
        assert!(app.emu.machine.ui_breaks().loadseg_catch.is_none());
        packet(&cmd_tx, "qXfer:libraries:read::0,1000");
        app.drain_gdb();
        assert_eq!(
            frames(&frame_rx),
            vec![frame("l<library-list version=\"1.0\"/>")]
        );
        assert!(
            app.emu.machine.ui_breaks().loadseg_catch.is_some(),
            "library events arm the machine-level loadseg catch"
        );
        // Detach disarms it again (it was ours).
        cmd_tx.send(GdbMsg::Disconnected).unwrap();
        app.drain_gdb();
        assert!(app.emu.machine.ui_breaks().loadseg_catch.is_none());
    }
}

/// Part-1 insight-pane tests: guest-registered uaelib resources feeding
/// the heat presets, the heat view, and the console's DBGRES command.
pub(super) mod uaelib_insights {
    use super::test_app;

    type App = super::super::App;

    pub(in crate::video::window) fn fit_uaelib(app: &mut App) {
        let mut lib = crate::uaelib::UaeLib::new();
        lib.mute_stdout();
        let bus = app.emu.bus_mut();
        bus.attach_uaelib(lib);
        // Post-boot reality: the reset ROM overlay is long gone, so the
        // debugger's reads see chip RAM like the DMA view does.
        bus.mem.overlay = false;
    }

    /// The template's 50-byte `struct debug_resource`, big-endian.
    pub(in crate::video::window) fn resource_bytes(
        address: u32,
        size: u32,
        name: &str,
        kind: u16,
        flags: u16,
        union: [u16; 3],
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&address.to_be_bytes());
        bytes.extend_from_slice(&size.to_be_bytes());
        let mut padded = [0u8; 32];
        padded[..name.len()].copy_from_slice(name.as_bytes());
        bytes.extend_from_slice(&padded);
        bytes.extend_from_slice(&kind.to_be_bytes());
        bytes.extend_from_slice(&flags.to_be_bytes());
        for value in union {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        bytes
    }

    pub(in crate::video::window) fn register(app: &mut App, staging: u32, bytes: &[u8]) {
        let mask = app.emu.machine.ui_addr_mask();
        let bus = app.emu.bus_mut();
        bus.mem.chip_ram[staging as usize..staging as usize + bytes.len()].copy_from_slice(bytes);
        let mem = &mut bus.mem;
        let lib = bus.uaelib.as_mut().unwrap();
        lib.call(
            crate::uaelib::FN_DEBUG_CMD,
            [crate::uaelib::CMD_REGISTER_RESOURCE, staging, 0, 0, 0],
            mem,
            mask,
            0,
            7,
        );
    }

    #[test]
    fn analyzer_heat_presets_append_registered_resources() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        register(
            &mut app,
            0x5000,
            &resource_bytes(0x2_0000, 51200, "screenbitmap", 0, 1, [320, 256, 5]),
        );
        // A resource named like a machine preset gets the dedup suffix.
        register(
            &mut app,
            0x5100,
            &resource_bytes(0x3_0000, 64, "Chip", 1, 0, [32, 0, 0]),
        );
        let presets = super::super::analyzer_heat_presets(app.emu.bus());
        let labels: Vec<&str> = presets.iter().map(|p| p.label.as_str()).collect();
        assert!(
            labels.contains(&"screenbi"),
            "resource names are truncated to 8: {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.starts_with("Chip $")),
            "colliding names are disambiguated by base: {labels:?}"
        );
        assert_eq!(
            labels.last(),
            Some(&"24-bit"),
            "the 24-bit overview stays last"
        );
        let screen = presets.iter().find(|p| p.label == "screenbi").unwrap();
        assert_eq!((screen.base, screen.span), (0x2_0000, 51200));
    }

    #[test]
    fn heat_view_carries_registered_resources_sorted() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        register(
            &mut app,
            0x5000,
            &resource_bytes(0x3_0000, 64, "pal", 1, 0, [32, 0, 0]),
        );
        register(
            &mut app,
            0x5100,
            &resource_bytes(0x2_0000, 51200, "screen", 0, 0, [320, 256, 5]),
        );
        app.emu.bus_mut().set_heat_map(Some((0, 0x10_0000)));
        let panel = crate::video::ui::FrameAnalyzerPanel::new();
        let view = app.build_analyzer_heat_view(&panel).expect("map armed");
        let named: Vec<(u32, u32, &str, &str)> = view
            .resources
            .iter()
            .map(|r| (r.start, r.end, r.name.as_str(), r.kind))
            .collect();
        assert_eq!(
            named,
            vec![
                (0x2_0000, 0x2_0000 + 51200, "screen", "bitmap"),
                (0x3_0000, 0x3_0040, "pal", "palette"),
            ],
            "sorted by start, exclusive end"
        );
    }

    #[test]
    fn guest_debug_lines_reach_an_open_console() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        app.open_console();
        app.debug_snapshot_dirty.set(false);
        let mask = app.emu.machine.ui_addr_mask();
        {
            let bus = app.emu.bus_mut();
            bus.mem.chip_ram[0x2000..0x2006].copy_from_slice(b"hello\0");
            let mem = &mut bus.mem;
            let lib = bus.uaelib.as_mut().unwrap();
            lib.call(
                crate::uaelib::FN_DEBUG_LOG,
                [0x2000, 0, 0, 0, 0],
                mem,
                mask,
                0,
                0,
            );
        }
        assert!(!app.service_uaelib(), "a log line changes no pacing");
        let panel = app.console_panel.as_ref().unwrap();
        assert_eq!(panel.output.back().map(String::as_str), Some("DBG: hello"));
        assert!(app.debug_snapshot_dirty.get());
    }

    #[test]
    fn guest_mmio_debug_lines_refresh_an_open_console() {
        let program = [
            0x23FC, 0x0016, 0xA020, 0x00BF, 0xFF00, // chip-RAM value
            0x23FC, 0x0016, 0xA020, 0x00BF, 0xFF00, // same value for hex
            0x23FC, 0x0000, 0x2000, 0x00BF, 0xFF04, // format pointer
            0x60FE,
        ];
        for paused in [true, false] {
            let mut app = super::test_app_with_audio_cpu_and_program(
                Box::new(crate::audio::NullSink),
                crate::config::CpuModel::M68000,
                &program,
            );
            fit_uaelib(&mut app);
            let format = b"Output value: %ld ($%lx)\n\0";
            app.emu.bus_mut().mem.chip_ram[0x2000..0x2000 + format.len()].copy_from_slice(format);
            app.open_console();
            app.paused = paused;
            // The workspace has already presented and cached its console.
            // Both a debugger step and ordinary frame execution must surface
            // new logs without waiting for another UI interaction or timer.
            app.debug_snapshot_dirty.set(false);
            if paused {
                app.emu.debug_step_instructions(3).unwrap();
            } else {
                app.emu.step_frame().unwrap();
            }
            assert_eq!(app.paused, paused);
            assert!(!app.service_uaelib());
            assert_eq!(
                app.console_panel
                    .as_ref()
                    .unwrap()
                    .output
                    .back()
                    .map(String::as_str),
                Some("DBG: Output value: 1482784 ($16a020)")
            );
            assert!(
                app.debug_snapshot_dirty.get(),
                "delivering guest output must refresh the cached console UI: paused={paused}"
            );
            // An empty poll should leave a freshly presented console cached.
            app.debug_snapshot_dirty.set(false);
            assert!(!app.service_uaelib());
            assert!(!app.debug_snapshot_dirty.get());
        }
    }

    fn emit_guest_debug_line(app: &mut App, text: &str) {
        let mask = app.emu.machine.ui_addr_mask();
        let bus = app.emu.bus_mut();
        bus.mem.chip_ram[0x2000..0x2000 + text.len()].copy_from_slice(text.as_bytes());
        bus.mem.chip_ram[0x2000 + text.len()] = 0;
        let mem = &mut bus.mem;
        let lib = bus.uaelib.as_mut().unwrap();
        lib.call(
            crate::uaelib::FN_DEBUG_LOG,
            [0x2000, 0, 0, 0, 0],
            mem,
            mask,
            0,
            0,
        );
    }

    #[test]
    fn guest_debug_lines_survive_console_open_close_and_clear() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        emit_guest_debug_line(&mut app, "early");
        app.service_uaelib();
        // Opening also drains anything the guest logged since the last frame.
        emit_guest_debug_line(&mut app, "pending");
        app.open_console();
        assert_eq!(
            app.console_panel
                .as_ref()
                .unwrap()
                .output
                .back()
                .map(String::as_str),
            Some("DBG: pending")
        );
        assert!(app
            .console_panel
            .as_ref()
            .unwrap()
            .output
            .contains(&"DBG: early".into()));

        app.close_tool_panel(super::ToolPanelKind::Console);
        emit_guest_debug_line(&mut app, "later");
        app.service_uaelib();
        app.open_console();
        let lines: Vec<&str> = app
            .console_panel
            .as_ref()
            .unwrap()
            .output
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(lines[1..], ["DBG: early", "DBG: pending", "DBG: later"]);

        emit_guest_debug_line(&mut app, "queued before clear");
        app.console_panel.as_mut().unwrap().input = "CLEAR".into();
        app.console_submit();
        assert!(app.console_backlog.is_empty());
        assert!(app.console_panel.as_ref().unwrap().output.is_empty());
        app.close_tool_panel(super::ToolPanelKind::Console);
        app.open_console();
        assert!(!app
            .console_panel
            .as_ref()
            .unwrap()
            .output
            .iter()
            .any(|line| line.starts_with("DBG:")));
    }

    #[test]
    fn closed_console_guest_backlog_keeps_only_the_latest_500_lines() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        for i in 0..crate::video::ui::CONSOLE_SCROLLBACK_LINES + 3 {
            emit_guest_debug_line(&mut app, &format!("line {i}"));
            app.service_uaelib();
        }
        assert_eq!(
            app.console_backlog.len(),
            crate::video::ui::CONSOLE_SCROLLBACK_LINES
        );
        assert_eq!(
            app.console_backlog.front().map(String::as_str),
            Some("DBG: line 3")
        );
        assert_eq!(
            app.console_backlog.back().map(String::as_str),
            Some("DBG: line 502")
        );
        app.open_console();
        let panel = app.console_panel.as_ref().unwrap();
        assert_eq!(
            panel.output.len(),
            crate::video::ui::CONSOLE_SCROLLBACK_LINES
        );
        assert_eq!(
            panel.output.front().map(String::as_str),
            Some("DBG: line 3")
        );
        assert_eq!(
            panel.output.back().map(String::as_str),
            Some("DBG: line 502")
        );
    }

    #[test]
    fn resources_tab_lists_the_registry_and_previews_a_selected_bitmap() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        // A 16x2x1 bitmap whose only set bit is pixel (0, 0), and a
        // 2-entry palette: index 0 = black, index 1 = pure red ($0F00).
        {
            let bus = app.emu.bus_mut();
            bus.mem.chip_ram[0x2_0000] = 0x80;
            bus.mem.chip_ram[0x3_0000..0x3_0004].copy_from_slice(&[0x00, 0x00, 0x0F, 0x00]);
        }
        register(
            &mut app,
            0x5000,
            &resource_bytes(0x3_0000, 4, "pal", 1, 0, [2, 0, 0]),
        );
        register(
            &mut app,
            0x5100,
            &resource_bytes(0x2_0000, 4, "screen", 0, 0, [16, 2, 1]),
        );
        app.open_frame_analyzer();
        app.frame_analyzer_set_tab(crate::video::ui::AnalyzerTab::Resources);
        // Row 1 is the bitmap (registry order: pal first, then screen).
        app.frame_analyzer_select_resource(1);
        let panel = app.frame_analyzer_panel.clone().unwrap();
        assert_eq!(panel.resource_selected, Some(0x2_0000));
        let view = app.build_frame_analyzer_view(&panel);
        let resources = view.resources.expect("built while the tab is up");
        assert_eq!(resources.rows.len(), 2);
        assert!(
            resources.rows[0].text.contains("pal"),
            "{}",
            resources.rows[0].text
        );
        assert!(resources.rows[1].selected);
        assert_eq!((resources.hidden_above, resources.hidden_below), (0, 0));
        let crate::video::ui::AnalyzerResourceDetail::Bitmap(preview) =
            resources.detail.expect("bitmap preview")
        else {
            panic!("expected a bitmap detail");
        };
        assert_eq!((preview.width, preview.height), (16, 2));
        // Pixel (0,0) is palette index 1 = red through the registered
        // palette; its neighbour is index 0 = black.
        let red = crate::chipset::denise::rgb24_to_rgba8(0x00FF_0000);
        let black = crate::chipset::denise::rgb24_to_rgba8(0);
        assert_eq!(preview.pixels[0], red);
        assert_eq!(preview.pixels[1], black);
        assert!(preview.note.is_none(), "{:?}", preview.note);

        // An out-of-range row click changes nothing.
        app.frame_analyzer_select_resource(9);
        let panel = app.frame_analyzer_panel.clone().unwrap();
        assert_eq!(panel.resource_selected, Some(0x2_0000));
    }

    #[test]
    fn resources_tab_scrolls_to_reach_a_large_registry() {
        use winit::keyboard::KeyCode;
        let mut app = test_app();
        fit_uaelib(&mut app);
        // 13 palettes: three more than the table shows at once.
        for i in 0..13u32 {
            register(
                &mut app,
                0x5000 + i * 0x40,
                &resource_bytes(
                    0x2_0000 + i * 0x100,
                    64,
                    &format!("pal{i:02}"),
                    1,
                    0,
                    [32, 0, 0],
                ),
            );
        }
        app.open_frame_analyzer();
        app.activate_ui_control(super::super::ui::UiControl::AnalyzerTab(
            super::super::ui::AnalyzerTab::Resources,
        ));
        let panel = app.frame_analyzer_panel.clone().unwrap();
        let view = app.build_analyzer_resources_view(&panel);
        assert_eq!(
            view.rows.len(),
            super::super::ui::ANALYZER_RESOURCE_ROWS_MAX
        );
        assert_eq!((view.hidden_above, view.hidden_below), (0, 3));
        assert!(view.rows[0].text.contains("pal00"));

        // Scrolling down re-windows the table; the hint counts flip.
        app.ui_handle_frame_analyzer_key(KeyCode::PageDown);
        let panel = app.frame_analyzer_panel.clone().unwrap();
        let view = app.build_analyzer_resources_view(&panel);
        assert_eq!((view.hidden_above, view.hidden_below), (3, 0));
        assert!(
            view.rows.last().unwrap().text.contains("pal12"),
            "the tail of the registry is reachable"
        );

        // A row click resolves through the same scroll window the rows
        // were drawn with: row 0 is now pal03.
        app.frame_analyzer_select_resource(0);
        let panel = app.frame_analyzer_panel.clone().unwrap();
        assert_eq!(panel.resource_selected, Some(0x2_0300));

        // The scroll clamps at both ends.
        app.ui_handle_frame_analyzer_key(KeyCode::ArrowDown);
        assert_eq!(
            app.frame_analyzer_panel.as_ref().unwrap().resource_scroll,
            3
        );
        for _ in 0..20 {
            app.ui_handle_frame_analyzer_key(KeyCode::ArrowUp);
        }
        assert_eq!(
            app.frame_analyzer_panel.as_ref().unwrap().resource_scroll,
            0
        );
    }

    #[test]
    fn resource_presets_are_capped_so_the_machine_windows_survive() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        for i in 0..6u32 {
            register(
                &mut app,
                0x5000 + i * 0x40,
                &resource_bytes(
                    0x2_0000 + i * 0x100,
                    64,
                    &format!("res{i}"),
                    1,
                    0,
                    [32, 0, 0],
                ),
            );
        }
        let presets = super::super::analyzer_heat_presets(app.emu.bus());
        let labels: Vec<&str> = presets.iter().map(|p| p.label.as_str()).collect();
        assert!(labels.contains(&"res3"), "{labels:?}");
        assert!(
            !labels.contains(&"res4"),
            "only the first four resources become presets: {labels:?}"
        );
        assert_eq!(labels.last(), Some(&"24-bit"), "{labels:?}");
    }

    #[test]
    fn a_multibyte_resource_name_truncates_without_panicking() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        // Seven ASCII characters then a two-byte character: a byte-wise
        // truncate at 8 would split it and panic.
        register(
            &mut app,
            0x5000,
            &resource_bytes(0x2_0000, 64, "abcdefg\u{00e9}xyz", 1, 0, [32, 0, 0]),
        );
        let presets = super::super::analyzer_heat_presets(app.emu.bus());
        assert!(
            presets.iter().any(|p| p.label == "abcdefg\u{00e9}"),
            "eight characters survive, wherever the bytes fall"
        );
        app.open_frame_analyzer();
        app.activate_ui_control(super::super::ui::UiControl::AnalyzerTab(
            super::super::ui::AnalyzerTab::Resources,
        ));
        let panel = app.frame_analyzer_panel.clone().unwrap();
        let view = app.build_analyzer_resources_view(&panel);
        assert!(view.rows[0].text.contains("abcdefg"));
    }

    #[test]
    fn resources_tab_survives_a_hostile_geometry() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        register(
            &mut app,
            0x5000,
            &resource_bytes(
                0x2_0000,
                0xFFFF_FF00,
                "evil",
                0,
                0,
                [0xFFFF, 0xFFFF, 0xFFFF],
            ),
        );
        app.open_frame_analyzer();
        app.frame_analyzer_set_tab(crate::video::ui::AnalyzerTab::Resources);
        app.frame_analyzer_select_resource(0);
        let panel = app.frame_analyzer_panel.clone().unwrap();
        let view = app.build_frame_analyzer_view(&panel);
        let resources = view.resources.expect("built while the tab is up");
        let crate::video::ui::AnalyzerResourceDetail::Bitmap(preview) =
            resources.detail.expect("clamped preview")
        else {
            panic!("expected a bitmap detail");
        };
        assert!(
            preview.width * preview.height <= crate::video::resource_preview::PREVIEW_MAX_PIXELS
        );
        assert!(preview.note.is_some());
    }

    #[test]
    fn resources_tab_shows_a_palette_and_a_copperlist_detail() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        {
            let bus = app.emu.bus_mut();
            bus.mem.chip_ram[0x3_0000..0x3_0004].copy_from_slice(&[0x0F, 0x00, 0x00, 0x8F]);
            bus.mem.chip_ram[0x4_0000..0x4_0008]
                .copy_from_slice(&[0x01, 0x80, 0x0F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE]);
        }
        register(
            &mut app,
            0x5000,
            &resource_bytes(0x3_0000, 4, "pal", 1, 0, [2, 0, 0]),
        );
        register(
            &mut app,
            0x5100,
            &resource_bytes(0x4_0000, 8, "cop", 2, 0, [0, 0, 0]),
        );
        app.open_frame_analyzer();
        app.frame_analyzer_set_tab(crate::video::ui::AnalyzerTab::Resources);

        app.frame_analyzer_select_resource(0);
        let panel = app.frame_analyzer_panel.clone().unwrap();
        let view = app.build_frame_analyzer_view(&panel);
        let crate::video::ui::AnalyzerResourceDetail::Palette { colours } =
            view.resources.unwrap().detail.expect("palette detail")
        else {
            panic!("expected a palette detail");
        };
        assert_eq!(
            colours,
            vec![
                crate::chipset::denise::rgb24_to_rgba8(0x00FF_0000),
                crate::chipset::denise::rgb24_to_rgba8(0x0000_88FF),
            ]
        );

        app.frame_analyzer_select_resource(1);
        let panel = app.frame_analyzer_panel.clone().unwrap();
        let view = app.build_frame_analyzer_view(&panel);
        let crate::video::ui::AnalyzerResourceDetail::Copperlist { lines } =
            view.resources.unwrap().detail.expect("copper detail")
        else {
            panic!("expected a copperlist detail");
        };
        assert!(lines[0].starts_with("040000:"), "{}", lines[0]);
        assert!(lines[0].contains("$DFF180"), "{}", lines[0]);
    }

    #[test]
    fn console_dbgres_lists_the_registry() {
        let mut app = test_app();
        fit_uaelib(&mut app);
        register(
            &mut app,
            0x5000,
            &resource_bytes(0x2_0000, 51200, "screen", 0, 1, [320, 256, 5]),
        );
        app.open_console();
        let lines = super::console_run(&mut app, "DBGRES");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(
            lines[0],
            "bitmap 'screen': $020000..$02C800  (51200 bytes)  320x256x5 interleaved  frame 7"
        );
    }

    #[test]
    fn console_dbgres_reports_a_missing_trap_and_an_empty_registry() {
        let mut app = test_app();
        app.open_console();
        let lines = super::console_run(&mut app, "DBGRES");
        assert_eq!(
            lines,
            vec!["!uaelib trap not fitted ([emulation] uaelib = false)".to_string()],
            "the ! prefix marks the line as an error in the pane"
        );
        fit_uaelib(&mut app);
        let lines = super::console_run(&mut app, "DBGRES");
        assert_eq!(
            lines,
            vec!["no resources registered (uaelib debug_register_*)".to_string()]
        );
    }
}

/// GDB and the control protocol sharing one window (`--gdb-gui` with
/// `--control-gui`): a stop answers every outstanding resume, either
/// client's pause ends the other's run, repositioning is refused while
/// either runs the machine, and warp holds are per client.
#[cfg(all(feature = "control", feature = "gdb"))]
mod gdb_and_control {
    use super::control_drain::{push, reply};
    use super::gdb_drain::{frame, frames, monitor, packet};
    use super::test_app;
    use crate::control::windowed::{ControlHandle, CtlMsg};
    use crate::gdbstub::core::hex_encode;
    use crate::gdbstub::windowed::{GdbHandle, GdbMsg};
    use serde_json::{json, Value};
    use std::sync::mpsc::{Receiver, Sender};

    type App = super::super::App;

    struct Duo {
        app: App,
        ctl_tx: Sender<CtlMsg>,
        ctl_rx: Receiver<String>,
        gdb_tx: Sender<GdbMsg>,
        gdb_rx: Receiver<String>,
    }

    /// Both clients attached to one window; with `connect_gdb` the GDB
    /// client has connected, which pauses the machine.
    fn attached(connect_gdb: bool) -> Duo {
        let mut app = test_app();
        let (ctl_handle, ctl_tx, ctl_rx) = ControlHandle::test_pair();
        app.attach_control(ctl_handle, &crate::control::Config::new(":0".into()));
        let (gdb_handle, gdb_tx, gdb_rx) = GdbHandle::test_pair();
        app.attach_gdb(gdb_handle, &crate::gdbstub::Config::new(":0".into()));
        if connect_gdb {
            gdb_tx.send(GdbMsg::Connected).unwrap();
            app.drain_gdb();
        }
        Duo {
            app,
            ctl_tx,
            ctl_rx,
            gdb_tx,
            gdb_rx,
        }
    }

    fn drain(app: &mut App) {
        app.drain_control();
        app.drain_gdb();
    }

    /// Every line the control client received so far (replies and
    /// notifications).
    fn lines(rx: &Receiver<String>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(line) = rx.try_recv() {
            out.push(serde_json::from_str(&line).expect("json line"));
        }
        out
    }

    /// The framed `O` packet carrying a console line.
    fn console(text: &str) -> String {
        frame(&format!("O{}", hex_encode(text.as_bytes())))
    }

    /// The window's burst loop per frame, up to `n` frames: step, surface
    /// stops, check control targets. True when a stop or target ended it.
    fn run_frames(app: &mut App, n: usize) -> bool {
        for _ in 0..n {
            app.emu.step_frame().expect("frame");
            if app.surface_debug_stop() {
                return true;
            }
            if app.control_run_target_reached() {
                return true;
            }
        }
        false
    }

    #[test]
    fn the_reverse_ring_stays_while_a_gdb_session_holds_it() {
        // The control client arms the ring first; the GDB session joins
        // it as it is (same ring, same history) and keeps it past the
        // control client's disconnect.
        let mut d = attached(false);
        d.ctl_tx.send(CtlMsg::Connected).unwrap();
        push(&d.ctl_tx, 1, "reverse_anchor", Value::Null);
        drain(&mut d.app);
        let shape = |app: &App| {
            app.emu
                .time_travel_ring()
                .map(|ring| (ring.interval_frames(), ring.len(), ring.oldest_pos()))
        };
        let armed = shape(&d.app);
        assert!(armed.is_some());
        d.gdb_tx.send(GdbMsg::Connected).unwrap();
        drain(&mut d.app);
        assert_eq!(shape(&d.app), armed, "attaching does not replace the ring");
        d.ctl_tx.send(CtlMsg::Disconnected).unwrap();
        drain(&mut d.app);
        assert!(
            d.app.emu.time_travel_enabled(),
            "the GDB session's hold outlives the control client"
        );

        // Switching rewind on and off does not take it from the session.
        d.app.toggle_rewind();
        d.app.toggle_rewind();
        assert!(!d.app.rewind_armed);
        assert!(d.app.emu.time_travel_enabled());

        // A `D` detach ends the session with its socket still open, and
        // with it the last hold on the ring.
        packet(&d.gdb_tx, "D");
        drain(&mut d.app);
        assert!(
            !d.app.emu.time_travel_enabled(),
            "a detached session no longer holds the ring"
        );
    }

    #[test]
    fn a_breakpoint_answers_both_pending_clients_and_keeps_the_panel_closed() {
        let mut d = attached(true);
        assert!(d.app.paused, "attaching gdb stops the target");
        let target = d.app.emu.machine.pc().wrapping_add(8) & 0x00FF_FFFF;
        packet(&d.gdb_tx, &format!("Z0,{target:x},2"));
        push(&d.ctl_tx, 1, "continue", json!({}));
        packet(&d.gdb_tx, "c");
        drain(&mut d.app);
        assert!(!d.app.paused);
        assert_eq!(
            frames(&d.gdb_rx),
            vec![frame("OK")],
            "Z0 answered, c deferred"
        );
        assert!(lines(&d.ctl_rx).is_empty(), "continue deferred");

        assert!(run_frames(&mut d.app, 4), "the breakpoint hits");
        assert!(d.app.paused);
        assert_eq!(d.app.emu.machine.pc() & 0x00FF_FFFF, target);
        let ctl = lines(&d.ctl_rx);
        assert_eq!(ctl.len(), 1, "{ctl:?}");
        assert_eq!(ctl[0]["id"], 1);
        assert_eq!(ctl[0]["result"]["reason"], "breakpoint");
        assert_eq!(frames(&d.gdb_rx), vec![frame("T05hwbreak:;thread:1;")]);
        assert!(
            d.app.debugger_panel.is_none(),
            "a stop both clients consumed must not open the local panel"
        );
    }

    #[test]
    fn a_control_pause_completes_a_pending_gdb_continue() {
        let mut d = attached(true);
        packet(&d.gdb_tx, "c");
        drain(&mut d.app);
        assert!(!d.app.paused);
        assert!(frames(&d.gdb_rx).is_empty());
        push(&d.ctl_tx, 1, "pause", json!({}));
        d.app.drain_control();
        assert!(d.app.paused);
        let msg = reply(&d.ctl_rx);
        assert_eq!(msg["id"], 1);
        assert_eq!(msg["result"]["reason"], "pause");
        assert_eq!(
            frames(&d.gdb_rx),
            vec![console("paused by client\n"), frame("T05thread:1;")],
            "the gdb continue ends with the client's pause"
        );
    }

    #[test]
    fn a_gdb_interrupt_completes_a_pending_control_run_until() {
        let mut d = attached(true);
        let far = d.app.emu.bus().emulated_frames() + 1000;
        push(&d.ctl_tx, 1, "run_until", json!({"frame": far}));
        d.app.drain_control();
        assert!(!d.app.paused);
        d.gdb_tx.send(GdbMsg::Interrupt).unwrap();
        d.app.drain_gdb();
        assert!(d.app.paused);
        let ctl = lines(&d.ctl_rx);
        assert_eq!(ctl.len(), 1, "{ctl:?}");
        assert_eq!(ctl[0]["result"]["reason"], "pause");
        assert!(
            ctl[0]["result"]["detail"]
                .as_str()
                .is_some_and(|d| d.contains("gdb")),
            "{ctl:?}"
        );
        assert_eq!(
            frames(&d.gdb_rx),
            vec![frame("T05thread:1;")],
            "exactly one stop reply for the interrupt"
        );
    }

    #[test]
    fn a_control_frame_target_completes_a_pending_gdb_continue() {
        let mut d = attached(true);
        let target = d.app.emu.bus().emulated_frames() + 2;
        push(&d.ctl_tx, 1, "run_until", json!({"frame": target}));
        packet(&d.gdb_tx, "c");
        drain(&mut d.app);
        assert!(!d.app.paused);
        assert!(run_frames(&mut d.app, 6), "the frame target lands");
        assert!(d.app.paused);
        let msg = reply(&d.ctl_rx);
        assert_eq!(msg["result"]["reason"], "target");
        assert_eq!(
            frames(&d.gdb_rx),
            vec![console(&format!("frame {target}\n")), frame("T05thread:1;")]
        );
    }

    #[test]
    fn windowed_pc_outside_stops_at_the_first_instruction_boundary() {
        let mut d = attached(true);
        d.app.emu.bus_mut().mem.overlay = false;
        assert_eq!(
            d.app
                .emu
                .machine
                .debug_write_memory(0x0003_0000, &[0x4E, 0x71, 0x4E, 0x71]),
            4
        );
        assert!(d.app.emu.machine.debug_set_register(17, 0x0003_0000));
        push(
            &d.ctl_tx,
            1,
            "run_until",
            json!({"pc_outside": ["0x30000", "0x30000"]}),
        );
        d.app.drain_control();
        assert!(!d.app.paused);

        d.app.control_step_frame().unwrap();
        assert!(d.app.control_run_target_reached());
        assert_eq!(d.app.emu.machine.pc(), 0x0003_0002);
        let msg = reply(&d.ctl_rx);
        assert_eq!(msg["result"]["reason"], "target");
    }

    #[test]
    fn gdb_unions_an_incompatible_gui_watch_and_restores_it() {
        let mut d = attached(true);
        let addr = 0x0400;
        assert!(d.app.emu.machine.ui_toggle_watch(addr));

        packet(&d.gdb_tx, &format!("Z3,{addr:x},2"));
        d.app.drain_gdb();
        assert_eq!(frames(&d.gdb_rx), vec![frame("OK")]);
        let watch = d
            .app
            .emu
            .machine
            .ui_breaks()
            .watches
            .iter()
            .find(|watch| watch.addr == addr)
            .unwrap();
        assert_eq!(watch.access, crate::debugger::WatchAccess::Access);
        assert!(watch.filter.is_none());
        assert!(watch.pc.is_none());

        packet(&d.gdb_tx, &format!("z3,{addr:x},2"));
        d.app.drain_gdb();
        assert_eq!(frames(&d.gdb_rx), vec![frame("OK")]);
        let watch = d
            .app
            .emu
            .machine
            .ui_breaks()
            .watches
            .iter()
            .find(|watch| watch.addr == addr)
            .unwrap();
        assert_eq!(watch.access, crate::debugger::WatchAccess::Write);
    }

    #[test]
    fn a_gdb_attach_mid_run_completes_the_control_pending() {
        let mut d = attached(false);
        push(&d.ctl_tx, 1, "continue", json!({}));
        d.app.drain_control();
        assert!(!d.app.paused);
        d.gdb_tx.send(GdbMsg::Connected).unwrap();
        d.app.drain_gdb();
        assert!(d.app.paused, "attaching stops the target");
        let msg = reply(&d.ctl_rx);
        assert_eq!(msg["result"]["reason"], "pause");
        assert!(
            msg["result"]["detail"]
                .as_str()
                .is_some_and(|d| d.contains("attached")),
            "{msg}"
        );
        assert!(
            frames(&d.gdb_rx).is_empty(),
            "the new client must not get a stale stop reply"
        );
    }

    #[test]
    fn relocation_queries_only_require_pause_during_bartman_bootstrap() {
        for bartman in [false, true] {
            let mut d = attached(true);
            d.app.emu = crate::gdbstub::testkit::emulator_with_loadseg_program();
            d.app
                .emu
                .machine
                .debug_write_memory(0x1303c, &0x5000u32.to_be_bytes());
            d.app.gdb.as_mut().unwrap().core.bartman = bartman;
            d.app.gdb.as_mut().unwrap().core.run_stop = Some("hello".into());
            push(&d.ctl_tx, 1, "run_until", json!({"frame": 1000}));
            d.app.drain_control();
            let pc = d.app.emu.machine.pc();
            packet(&d.gdb_tx, "qOffsets");
            d.app.drain_gdb();
            let sent = frames(&d.gdb_rx);
            let offsets = if bartman {
                "00014004;00015004"
            } else {
                "TextSeg=14004;DataSeg=15004"
            };
            assert_eq!(
                sent.last(),
                Some(&frame(if bartman { "E01" } else { offsets }))
            );
            d.app.gdb.as_mut().unwrap().core.run_stop = None;
            packet(&d.gdb_tx, "qOffsets");
            d.app.drain_gdb();
            assert_eq!(frames(&d.gdb_rx).last(), Some(&frame(offsets)));
            assert!(!d.app.paused);
            assert_eq!(d.app.emu.machine.pc(), pc);
        }
    }

    #[test]
    fn repositioning_is_refused_while_the_other_client_runs_the_machine() {
        let mut d = attached(true);
        packet(&d.gdb_tx, "c");
        drain(&mut d.app);
        // A control reverse step under the gdb continue is refused; reads
        // are still fine.
        push(&d.ctl_tx, 1, "reverse_step", json!({"n": 1}));
        push(&d.ctl_tx, 2, "regs.get", Value::Null);
        d.app.drain_control();
        let ctl = lines(&d.ctl_rx);
        assert_eq!(ctl.len(), 2, "{ctl:?}");
        assert!(
            ctl[0]["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("pause before repositioning")),
            "{ctl:?}"
        );
        assert_eq!(ctl[1]["result"]["pc"], d.app.emu.machine.pc());
        // And gdb's reverse step under a control run_until likewise.
        d.gdb_tx.send(GdbMsg::Interrupt).unwrap();
        d.app.drain_gdb();
        let _ = frames(&d.gdb_rx);
        let far = d.app.emu.bus().emulated_frames() + 1000;
        push(&d.ctl_tx, 3, "run_until", json!({"frame": far}));
        d.app.drain_control();
        let _ = lines(&d.ctl_rx);
        packet(&d.gdb_tx, "bs");
        d.app.drain_gdb();
        let sent = frames(&d.gdb_rx);
        assert_eq!(sent.last(), Some(&frame("E01")), "{sent:?}");
        assert!(
            sent.iter().any(|f| f.contains(&hex_encode(b"pause first"))),
            "{sent:?}"
        );
        // So are a resume at an address (the core writes the PC before
        // handing back the resume) and a PC register write ...
        let pc = d.app.emu.machine.pc();
        packet(&d.gdb_tx, &format!("s{pc:x}"));
        packet(&d.gdb_tx, &format!("c{pc:x}"));
        packet(&d.gdb_tx, "P11=00001000");
        d.app.drain_gdb();
        assert_eq!(
            frames(&d.gdb_rx)
                .iter()
                .filter(|f| *f == &frame("E01"))
                .count(),
            3,
            "sADDR, cADDR and a PC write are all refused"
        );
        assert!(!d.app.paused, "the control run is still going");
        assert_eq!(d.app.emu.machine.pc(), pc, "nothing moved the PC");
        // ... while a bare step pauses the machine, ending the control
        // run, and then steps in place.
        packet(&d.gdb_tx, "s");
        d.app.drain_gdb();
        assert!(d.app.paused);
        let ctl = lines(&d.ctl_rx);
        assert_eq!(ctl.len(), 1, "{ctl:?}");
        assert_eq!(ctl[0]["id"], 3);
        assert_eq!(ctl[0]["result"]["reason"], "pause");
        assert_eq!(frames(&d.gdb_rx).last(), Some(&frame("T05thread:1;")));
    }

    #[test]
    fn warp_holds_are_per_client_and_release_independently() {
        let mut d = attached(true);
        d.app.emu.set_paced(true);
        monitor(&d.gdb_tx, "warp on");
        d.app.drain_gdb();
        assert!(!d.app.emu.paced());
        assert!(d
            .app
            .warp_holds
            .contains(super::super::app_session::WarpSource::Gdb));
        // The control client hears about the gdb hold.
        let evs = lines(&d.ctl_rx);
        let warp_on = evs
            .iter()
            .find(|l| l["method"] == "event.warp")
            .expect("event.warp");
        assert_eq!(warp_on["params"]["source"], "gdb");
        assert_eq!(warp_on["params"]["holders"], json!(["gdb"]));

        push(&d.ctl_tx, 1, "warp.set", json!({"on": true}));
        d.app.drain_control();
        let msg = reply(&d.ctl_rx);
        assert_eq!(msg["result"]["source"], "control");
        assert_eq!(msg["result"]["holders"], json!(["control", "gdb"]));

        // A holder joining or leaving without pacing changing still
        // reaches the control client as event.warp, so its holder list
        // never goes stale.
        d.app
            .set_warp(true, super::super::app_session::WarpSource::Guest);
        let evs = lines(&d.ctl_rx);
        let joined = evs
            .iter()
            .find(|l| l["method"] == "event.warp")
            .expect("event.warp for a joining holder");
        assert_eq!(joined["params"]["on"], true);
        assert_eq!(joined["params"]["source"], "guest");
        assert_eq!(
            joined["params"]["holders"],
            json!(["control", "gdb", "guest"])
        );
        d.app
            .set_warp(false, super::super::app_session::WarpSource::Guest);
        let evs = lines(&d.ctl_rx);
        let left = evs
            .iter()
            .find(|l| l["method"] == "event.warp")
            .expect("event.warp for a leaving holder");
        assert_eq!(left["params"]["on"], true, "still warping");
        assert_eq!(left["params"]["holders"], json!(["control", "gdb"]));

        // Releasing the control hold leaves the gdb hold in force.
        push(&d.ctl_tx, 2, "warp.set", json!({"on": false}));
        d.app.drain_control();
        let msg = reply(&d.ctl_rx);
        assert_eq!(msg["result"]["on"], true);
        assert_eq!(msg["result"]["holders"], json!(["gdb"]));
        assert!(
            msg["result"]["note"]
                .as_str()
                .is_some_and(|n| n.contains("gdb")),
            "{msg}"
        );
        assert!(!d.app.emu.paced());

        // The gdb client going away releases the last hold.
        d.gdb_tx.send(GdbMsg::Disconnected).unwrap();
        d.app.drain_gdb();
        assert!(d.app.emu.paced());
        assert!(d.app.warp_holds.is_empty());
        let evs = lines(&d.ctl_rx);
        let warp_off = evs
            .iter()
            .find(|l| l["method"] == "event.warp")
            .expect("event.warp on release");
        assert_eq!(warp_off["params"]["source"], "gdb");
        assert_eq!(warp_off["params"]["on"], false);
        assert_eq!(warp_off["params"]["holders"], json!([]));
    }
}

#[test]
fn netplay_routes_local_inputs_and_blocks_unilateral_menu_actions() -> anyhow::Result<()> {
    // Two complete machines plus cold setup exceed the default test stack.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| -> anyhow::Result<()> {
            let mut app = test_app();
            app.emu.bus_mut().rtc.set_seed(Some(946684800), false);
            app.emu
                .bus_mut()
                .input
                .set_port_device(0, crate::bus::PortDevice::Joystick);
            app.emu.bus_mut().paula.serial = Box::new(crate::serial::NullSerialSink);
            let mut cfg = crate::config::Config::try_from(crate::config::RawConfig::default())?;
            cfg.serial.mode = crate::config::SerialMode::Off;
            cfg.port_devices[0] = crate::bus::PortDevice::Joystick;
            let options = crate::netplay::Options {
                bind: "127.0.0.1:0".parse()?,
                peers: vec!["127.0.0.1:19732".parse()?],
                player: 0,
                players: 2,
                session: [7; 16],
                input_delay: 0,
                rollback_frames: 8,
                spectators: 0,
            };
            let session = crate::netplay::Session::new(options, &mut app.emu, &cfg)?;
            app.attach_netplay(session);
            let before = app.emu.runahead_snapshot()?;
            app.handle_amiga_key_event(0x40, true);
            app.auto_joy_held[0].red = true;
            app.apply_auto_joy_state(0);
            assert_ne!(app.netplay_input.held.keys[8] & 1, 0);
            assert_eq!(app.netplay_input.held.buttons, 1 << 4);
            app.auto_joy_held[1].up = true;
            app.apply_auto_joy_state(1);
            assert_eq!(
                app.netplay_input.held.buttons,
                1 << 4,
                "the remote port cannot replace local input"
            );
            app.run_menu_action(crate::video::menu::MenuAction::ToggleRewind, None);
            assert!(!app.rewind_armed);
            assert_eq!(
                app.emu.runahead_snapshot()?,
                before,
                "only the netplay timeline may touch the machine"
            );
            app.handle_amiga_key_event(0x40, false);
            assert_eq!(app.netplay_input.held.keys[8], 0);
            Ok(())
        })?
        .join()
        .unwrap()
}
#[test]
fn netplay_gui_run_rejects_errors_and_preserves_the_current_machine() {
    use crate::video::launcher::{LauncherField as F, StatusKind};
    let mut app = test_app();
    app.machine_config.audio.output_enabled = Some(false);
    app.open_launcher();
    let before = app.emu.netplay_snapshot().unwrap();
    app.activate_ui_control(UiControl::LauncherCycle {
        field: F::NetplayEnabled,
        forward: true,
    });
    app.activate_ui_control(UiControl::LauncherNetplayAction(F::NetplayNewCode));
    assert_eq!(app.launcher_state().unwrap().netplay.code.len(), 32);
    app.activate_ui_control(UiControl::LauncherNetplayEdit(F::NetplayPeer));
    app.launcher_handle_edit_key(KeyCode::KeyX, Some("invalid"));
    app.launcher_run();
    let state = app
        .launcher_state()
        .expect("validation keeps the setup open");
    assert_eq!(
        state.netplay.peer, "invalid",
        "Run commits the current edit"
    );
    assert_eq!(state.status.as_ref().unwrap().kind, StatusKind::Error);
    assert!(state.status.as_ref().unwrap().text.contains("Peer address"));
    assert!(app.netplay.is_none());
    assert_eq!(before, app.emu.netplay_snapshot().unwrap());
    app.close_panel();
    app.open_launcher();
    assert_eq!(app.launcher_state().unwrap().netplay.peer, "invalid");
    assert!(app.launcher_state().unwrap().netplay.enabled);
}

#[cfg(any(feature = "control", feature = "gdb"))]
fn assert_netplay_gui_rejects_endpoint(mut app: super::App, endpoint: &str) {
    use crate::video::launcher::{LauncherField as F, StatusKind};
    app.machine_config.audio.output_enabled = Some(false);
    app.open_launcher();
    app.activate_ui_control(UiControl::LauncherCycle {
        field: F::NetplayEnabled,
        forward: true,
    });
    let state = app.launcher_state_mut().unwrap();
    state.netplay.bind = "127.0.0.1:0".into();
    state.netplay.peer = "127.0.0.1:19732".into();
    state.netplay.code = "0123456789abcdef0123456789abcdef".into();
    let before = app.emu.netplay_snapshot().unwrap();
    app.launcher_run();
    let status = app.launcher_state().unwrap().status.as_ref().unwrap();
    assert_eq!(status.kind, StatusKind::Error);
    assert!(status.text.contains(endpoint), "{}", status.text);
    assert!(app.netplay.is_none());
    assert_eq!(app.emu.netplay_snapshot().unwrap(), before);
}

#[cfg(feature = "control")]
#[test]
fn netplay_gui_rejects_an_existing_control_endpoint() {
    let mut app = test_app();
    let (handle, _commands, _replies) = crate::control::windowed::ControlHandle::test_pair();
    app.attach_control(handle, &crate::control::Config::new(":0".into()));
    assert_netplay_gui_rejects_endpoint(app, "control");
}

#[cfg(feature = "gdb")]
#[test]
fn netplay_gui_rejects_an_existing_gdb_endpoint() {
    let mut app = test_app();
    let (handle, _commands, _replies) = crate::gdbstub::windowed::GdbHandle::test_pair();
    app.attach_gdb(handle, &crate::gdbstub::Config::new(":0".into()));
    assert_netplay_gui_rejects_endpoint(app, "GDB");
}

#[test]
fn netplay_gui_peers_connect_and_can_return_to_setup_and_retry() -> anyhow::Result<()> {
    // Two complete machines plus cold setup exceed the default test stack.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| -> anyhow::Result<()> {
            use crate::netplay::reserved_sockets;
            use crate::video::launcher::{LauncherField as F, LauncherTab};
            use anyhow::Context as _;
            let addresses = reserved_sockets::addresses(2)?;
            let mut apps = [test_app(), test_app()];
            for (player, app) in apps.iter_mut().enumerate() {
                app.machine_config.audio.output_enabled = Some(false);
                app.open_launcher();
                app.activate_ui_control(UiControl::LauncherCycle {
                    field: F::NetplayEnabled,
                    forward: true,
                });
                let state = app.launcher_state_mut().unwrap();
                state.netplay.bind = addresses[player].to_string();
                state.netplay.peer = addresses[1 - player].to_string();
                state.netplay.player = player;
                state.netplay.code = "0123456789abcdef0123456789abcdef".into();
                app.launcher_run();
                assert!(
                    app.netplay.is_some(),
                    "{:?}",
                    app.launcher_state().and_then(|s| s.status.as_ref())
                );
                assert!(app.ui.panel.is_none());
                assert_eq!(app.emu.bus().emulated_cck(), 0);
                assert_eq!(app.audio_output, crate::audio::AudioOutput::Disabled);
                app.emu.set_paced(false);
                // The launcher must leave the same frame-zero state as a direct CLI build.
                let mut cfg = crate::config::Config::try_from(app.machine_config.clone())?;
                crate::netplay::prepare_config(&mut cfg)?;
                crate::config::resolve_bundled_rom(&mut cfg)?;
                let direct =
                    crate::emulator::build_machine(&cfg, Box::new(NullSink), false, false)?;
                if player == 0 {
                    assert_eq!(app.emu.netplay_snapshot()?, direct.netplay_snapshot()?);
                }
            }
            for _ in 0..250 {
                for app in &mut apps {
                    let session = app.netplay.as_mut().unwrap();
                    let advance = session.status().frame < 60;
                    session.step(&mut app.emu, Default::default(), advance)?;
                }
                if apps
                    .iter()
                    .all(|app| app.netplay.as_ref().unwrap().status().checked_frame == 60)
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            for app in &apps {
                assert_eq!(app.netplay.as_ref().unwrap().status().checked_frame, 60);
            }
            assert_eq!(
                apps[0].emu.netplay_snapshot()?,
                apps[1].emu.netplay_snapshot()?
            );
            // Leaving must close the session's socket: reserving its address
            // straight afterwards fails while anything still holds it, and
            // the reservation then carries the port to the retry below.
            let release = |address| {
                reserved_sockets::at(address)
                    .with_context(|| format!("leaving netplay must release {address}"))
            };
            apps[0].leave_netplay(None);
            release(addresses[0])?;
            let state = apps[0].launcher_state().unwrap();
            assert_eq!(state.tab, LauncherTab::Netplay);
            assert_eq!(state.netplay.peer, addresses[1].to_string());
            assert!(apps[0].paused);
            assert!(apps[0].netplay.is_none());
            apps[1].leave_netplay(Some("peer timed out".into()));
            release(addresses[1])?;
            assert!(apps[1]
                .launcher_state()
                .unwrap()
                .status
                .as_ref()
                .unwrap()
                .text
                .contains("timed out"));
            for app in &mut apps {
                app.launcher_run();
                assert!(
                    app.netplay.is_some(),
                    "retry must rebind the retained address"
                );
                assert_eq!(app.emu.bus().emulated_cck(), 0);
                assert!(!app.paused);
            }
            Ok(())
        })?
        .join()
        .unwrap()
}

#[test]
fn netplay_continuous_mouse_corrections_present_every_frame() -> anyhow::Result<()> {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| -> anyhow::Result<()> {
            use crate::netplay::{reserved_sockets, Options, Session};
            use std::time::{Duration, Instant};

            let addresses = reserved_sockets::addresses(2)?;
            // Read the remote mouse's JOYDAT into COLOR00, then repeat. The
            // framebuffer must change as delayed movement corrects prediction.
            let program = [0x33f9, 0x00df, 0xf00c, 0x00df, 0xf180, 0x60f4];
            let mut apps = std::array::from_fn::<_, 2, _>(|_| {
                test_app_with_audio_cpu_and_program(
                    Box::new(NullSink),
                    crate::config::CpuModel::M68000,
                    &program,
                )
            });
            let mut cfg = crate::config::Config::try_from(crate::config::RawConfig::default())?;
            cfg.serial.mode = crate::config::SerialMode::Off;
            cfg.port_devices = [crate::bus::PortDevice::Mouse; 2];
            for (player, app) in apps.iter_mut().enumerate() {
                app.emu
                    .bus_mut()
                    .rtc
                    .set_seed(Some(crate::netplay::RTC_SEED), false);
                app.emu.bus_mut().paula.serial = Box::new(crate::serial::NullSerialSink);
                for port in 0..2 {
                    app.emu
                        .bus_mut()
                        .input
                        .set_port_device(port, crate::bus::PortDevice::Mouse);
                }
                let session = Session::new(
                    Options {
                        bind: addresses[player],
                        peers: vec![addresses[1 - player]],
                        player,
                        players: 2,
                        session: [32; 16],
                        input_delay: 2,
                        rollback_frames: 8,
                        spectators: 0,
                    },
                    &mut app.emu,
                    &cfg,
                )?;
                app.attach_netplay(session);
                app.render_worker = Some(super::RenderWorker::new());
            }
            let deadline = Instant::now() + Duration::from_secs(30);
            while !apps
                .iter()
                .all(|app| app.netplay.as_ref().unwrap().status().connected)
            {
                for app in &mut apps {
                    app.netplay
                        .as_mut()
                        .unwrap()
                        .step(&mut app.emu, Default::default(), false)?;
                }
                anyhow::ensure!(Instant::now() < deadline, "setup did not connect");
                std::thread::sleep(Duration::from_millis(1));
            }
            // Keep the host four frames ahead of the guest. With the default
            // two-frame delay, every moving guest sample arrives too late.
            for _ in 0..4 {
                assert!(apps[0].step_netplay()?);
                apps[0].render_emulated_frame_if_needed();
            }
            let mut corrections = 0;
            let mut changed = 0;
            for _ in 0..24 {
                apps[1].add_mouse_delta_i32(7, -3);
                assert!(apps[1].step_netplay()?);
                apps[0].add_mouse_delta_i32(-5, 2);
                let before = apps[0].netplay.as_ref().unwrap().status().rollbacks;
                let picture = apps[0].present_fb.clone();
                assert!(apps[0].step_netplay()?);
                if apps[0].netplay.as_ref().unwrap().status().rollbacks > before {
                    corrections += 1;
                    assert_eq!(
                        apps[0].last_rendered_emulated_frame,
                        Some(apps[0].emu.bus().emulated_frames()),
                        "continuous corrections must not starve desktop presentation"
                    );
                    changed += usize::from(apps[0].present_fb != picture);
                    // Compare the worker output with synchronous rendering of
                    // this corrected machine, and prove rendering is host-only.
                    let state = apps[0].emu.netplay_snapshot()?;
                    let threaded = apps[0].present_fb.clone();
                    apps[0].last_rendered_emulated_frame = None;
                    assert!(apps[0].render_emulated_frame_sync());
                    assert!(
                        apps[0].present_fb == threaded,
                        "corrected rendering differs"
                    );
                    assert!(
                        apps[0].emu.netplay_snapshot()? == state,
                        "rendering changed machine state"
                    );
                }
                apps[0].render_emulated_frame_if_needed();
            }
            assert!(corrections >= 20, "exercise sustained late mouse movement");
            assert!(
                changed >= 20,
                "corrected mouse input must reach the display"
            );
            let target = apps[0].netplay.as_ref().unwrap().status().frame + 2;
            while !apps.iter().all(|app| {
                let status = app.netplay.as_ref().unwrap().status();
                status.frame == target && status.ready_to_capture()
            }) {
                for app in &mut apps {
                    let session = app.netplay.as_mut().unwrap();
                    let advance = session.status().frame < target;
                    session.step_local(&mut app.emu, &mut app.netplay_input, advance)?;
                }
                anyhow::ensure!(Instant::now() < deadline, "mouse input did not converge");
            }
            assert!(apps[0].emu.netplay_snapshot()? == apps[1].emu.netplay_snapshot()?);
            Ok(())
        })?
        .join()
        .unwrap()
}

#[test]
fn netplay_host_mouse_owns_only_the_local_mouse_port() -> anyhow::Result<()> {
    // Two complete machines plus cold setup exceed the default test stack.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| -> anyhow::Result<()> {
            for player in 0..2 {
                let mut app = test_app();
                app.emu
                    .bus_mut()
                    .rtc
                    .set_seed(Some(crate::netplay::RTC_SEED), false);
                app.emu.bus_mut().paula.serial = Box::new(crate::serial::NullSerialSink);
                for port in 0..2 {
                    app.emu
                        .bus_mut()
                        .input
                        .set_port_device(port, crate::bus::PortDevice::Mouse);
                }
                let mut cfg = crate::config::Config::try_from(crate::config::RawConfig::default())?;
                cfg.serial.mode = crate::config::SerialMode::Off;
                cfg.port_devices = [crate::bus::PortDevice::Mouse; 2];
                let session = crate::netplay::Session::new(
                    crate::netplay::Options {
                        bind: "127.0.0.1:0".parse()?,
                        peers: vec!["127.0.0.1:19732".parse()?],
                        player,
                        players: 2,
                        session: [31; 16],
                        input_delay: 0,
                        rollback_frames: 8,
                        spectators: 0,
                    },
                    &mut app.emu,
                    &cfg,
                )?;
                app.attach_netplay(session);
                assert_eq!(app.mouse_port(), Some(player));
                assert!(!app.netplay_keyboard_controller);
                let before = app.emu.netplay_snapshot()?;
                app.add_mouse_delta_i32(15, -23);
                app.netplay_input.held.set_mouse_button(0, true);
                app.pump_netplay_input();
                assert_eq!(
                    (
                        app.netplay_input.mouse_pending.0,
                        app.netplay_input.mouse_pending.1
                    ),
                    (15, -23)
                );
                assert_eq!(app.netplay_input.held.mouse_buttons, 1);
                assert!(app.emu.netplay_snapshot()? == before);
                app.release_mouse_buttons();
                assert_eq!(app.netplay_input, Default::default());
                app.add_mouse_delta_i32(70_000, -90_000);
                assert_eq!(app.netplay_input.mouse_pending, (70_000, -90_000));
                assert!(app.emu.netplay_snapshot()? == before);
            }
            Ok(())
        })?
        .join()
        .unwrap()
}

#[test]
fn adapter_sockets_queue_behind_the_game_ports_for_host_sources() {
    use super::{host_routing_for_ports, JoystickInputMode as M};
    use crate::bus::PortDevice as D;
    // Stock wiring plus two socket joysticks: the pad keeps port 2, the
    // cursor-key mapping takes port 3, the numpad stands in on port 2.
    let r = host_routing_for_ports(
        [D::Mouse, D::Joystick],
        [D::Joystick, D::Joystick],
        M::Gamepad,
    );
    assert_eq!(
        (r.mouse, r.gamepad, r.keyboard, r.keyboard2),
        (Some(0), Some(1), Some(2), Some(1))
    );
    // Four joysticks in keyboard mode: the game ports still come first.
    let r = host_routing_for_ports(
        [D::Joystick, D::Joystick],
        [D::Joystick, D::None],
        M::Keyboard,
    );
    assert_eq!(
        (r.gamepad, r.keyboard, r.keyboard2),
        (Some(1), Some(0), Some(1))
    );
    // A lone socket joystick gets the pad.
    let r = host_routing_for_ports([D::Mouse, D::None], [D::None, D::Joystick], M::Gamepad);
    assert_eq!((r.gamepad, r.keyboard), (Some(3), None));
    // Empty sockets are not in the queue at all.
    let r = host_routing_for_ports([D::Mouse, D::Joystick], [D::None, D::None], M::Gamepad);
    assert_eq!(
        r,
        super::host_routing_for([D::Mouse, D::Joystick], M::Gamepad)
    );
}

#[test]
fn field_point_inverts_the_field_placement() {
    use crate::video::bitplane::ContentRect;
    use crate::video::present_common::FieldPlacement;
    let rect = ContentRect {
        x0: 100,
        x1: 200,
        y0: 20,
        y1: 40,
    };
    let placement = FieldPlacement::standard(crate::video::FB_HEIGHT, 0x2C, 10);
    let placed = placement.content_rect(rect, 570).unwrap();
    assert_eq!(
        placement.field_point(placed.x0, placed.y0, 570),
        Some((100, 20))
    );
    assert_eq!(
        placement.field_point(placed.x1 - 1, placed.y1 - 1, 570),
        Some((199, 39))
    );
    // The centring band above the field shows no field pixel.
    assert_eq!(placement.field_point(0, 0, 570), None);
}

#[test]
fn netplay_gui_spectator_follows_the_players_without_input_or_disk_controls() -> anyhow::Result<()>
{
    // Three complete machines plus cold setup exceed the default test stack.
    std::thread::Builder::new()
        .stack_size(48 * 1024 * 1024)
        .spawn(|| -> anyhow::Result<()> {
            use crate::netplay::{reserved_sockets, Role};
            use crate::video::launcher::{LauncherField as F, LauncherTab};
            let addresses = reserved_sockets::addresses(3)?;
            let mut apps = [test_app(), test_app(), test_app()];
            for (player, app) in apps.iter_mut().take(2).enumerate() {
                app.machine_config.audio.output_enabled = Some(false);
                app.open_launcher();
                app.activate_ui_control(UiControl::LauncherCycle {
                    field: F::NetplayEnabled,
                    forward: true,
                });
                let state = app.launcher_state_mut().unwrap();
                state.netplay.bind = addresses[player].to_string();
                state.netplay.peer = addresses[1 - player].to_string();
                state.netplay.player = player;
                state.netplay.spectators = if player == 0 { 1 } else { 0 };
                state.netplay.code = "0123456789abcdef0123456789abcdef".into();
                app.launcher_run();
                assert!(
                    app.netplay.is_some(),
                    "{:?}",
                    app.launcher_state().and_then(|s| s.status.as_ref())
                );
                app.emu.set_paced(false);
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
            let hold_players = |apps: &mut [super::App], frame: u64| -> anyhow::Result<bool> {
                let mut settled = true;
                for app in apps.iter_mut().take(2) {
                    let session = app.netplay.as_mut().unwrap();
                    let advance = session.status().frame < frame;
                    session.step(&mut app.emu, Default::default(), advance)?;
                    let status = session.status();
                    settled &=
                        status.connected && status.frame == frame && session.ready_to_capture();
                }
                Ok(settled)
            };
            while !hold_players(&mut apps, 90)? {
                anyhow::ensure!(
                    std::time::Instant::now() < deadline,
                    "players did not reach frame 90"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            // The spectator joins a game already in progress through the
            // launcher's Watch role.
            {
                let app = &mut apps[2];
                app.machine_config.audio.output_enabled = Some(false);
                app.open_launcher();
                app.activate_ui_control(UiControl::LauncherCycle {
                    field: F::NetplayEnabled,
                    forward: true,
                });
                let state = app.launcher_state_mut().unwrap();
                state.netplay.spectator = true;
                state.netplay.bind = addresses[2].to_string();
                state.netplay.peer = addresses[0].to_string();
                state.netplay.code = "0123456789abcdef0123456789abcdef".into();
                app.launcher_run();
                assert!(
                    app.netplay.is_some(),
                    "{:?}",
                    app.launcher_state().and_then(|s| s.status.as_ref())
                );
                assert_eq!(app.netplay.as_ref().unwrap().role(), Role::Spectator);
                assert!(app.mouse_port().is_none());
                assert!(!app.netplay_keyboard_controller);
                app.emu.set_paced(false);
                // Whatever the spectator holds stays on its own side.
                app.handle_amiga_key_event(0x40, true);
                app.auto_joy_held[0].red = true;
                app.apply_auto_joy_state(0);
            }
            let mut caught_up = false;
            loop {
                hold_players(&mut apps, 90)?;
                let app = &mut apps[2];
                app.step_netplay()?;
                let session = app.netplay.as_ref().unwrap();
                if session.catching_up() {
                    caught_up = true;
                    assert!(!app.emu.paced(), "catch-up runs unpaced");
                }
                if session.status().connected && session.status().frame == 90 {
                    break;
                }
                anyhow::ensure!(
                    std::time::Instant::now() < deadline,
                    "spectator did not catch up"
                );
            }
            assert!(caught_up, "a late joiner replays its backlog");
            let spectator = apps[2].netplay.as_ref().unwrap();
            assert_eq!(spectator.status().checked_frame, 60);
            assert!(!spectator.catching_up() && apps[2].emu.paced());
            assert!(!spectator.can_change_disk());
            assert_eq!(apps[0].netplay.as_ref().unwrap().spectator_count(), 1);
            assert_eq!(
                apps[2].emu.netplay_snapshot()?,
                apps[0].emu.netplay_snapshot()?,
                "the spectator's machine is the host's, untouched by local input"
            );
            // F11 returns to the launcher with the Watch role remembered;
            // the players carry on without their spectator.
            apps[2].leave_netplay(None);
            let state = apps[2].launcher_state().unwrap();
            assert_eq!(state.tab, LauncherTab::Netplay);
            assert!(state.netplay.spectator);
            assert_eq!(state.netplay.peer, addresses[0].to_string());
            while !hold_players(&mut apps, 100)? {
                anyhow::ensure!(
                    std::time::Instant::now() < deadline,
                    "players did not reach frame 100"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(
                apps[0].emu.netplay_snapshot()?,
                apps[1].emu.netplay_snapshot()?
            );
            Ok(())
        })?
        .join()
        .unwrap()
}

#[test]
fn multitap_routes_four_pads_and_releases_only_the_disconnected_player() {
    use crate::bus::PortDevice as D;
    use crate::gamepad::{JoystickState, PadState};
    let mut app = test_app();
    for port in 0..4 {
        app.emu.bus_mut().input.set_port_device(port, D::Joystick);
    }
    let pads = [
        JoystickState {
            up: true,
            fire: true,
            ..Default::default()
        },
        JoystickState {
            down: true,
            ..Default::default()
        },
        JoystickState {
            left: true,
            fire: true,
            ..Default::default()
        },
        JoystickState {
            right: true,
            fire: true,
            ..Default::default()
        },
    ]
    .map(|joystick| {
        Some(PadState {
            joystick,
            ..Default::default()
        })
    });
    app.apply_host_gamepads(pads);
    let input = &app.emu.bus().input;
    assert!(input.ports[0].up && input.ports[0].fire);
    assert!(input.ports[1].down && !input.ports[1].fire);
    assert!(input.parallel_joysticks[0].left && input.parallel_joysticks[0].fire);
    assert!(input.parallel_joysticks[1].right && input.parallel_joysticks[1].fire);
    assert!(!app.keyboard_mapping_active(0));
    assert!(!app.keyboard_mapping_active(1));
    let mut unplugged = pads;
    unplugged[2] = None;
    app.apply_host_gamepads(unplugged);
    let input = &app.emu.bus().input;
    assert!(!input.parallel_joysticks[0].left && !input.parallel_joysticks[0].fire);
    assert!(input.parallel_joysticks[1].right && input.parallel_joysticks[1].fire);
    app.ui.menu_open = true;
    app.apply_host_gamepads(pads);
    let input = &app.emu.bus().input;
    assert!(!input.ports[0].fire && !input.ports[1].down);
    assert!(!input.parallel_joysticks[0].fire && !input.parallel_joysticks[1].fire);
}

#[test]
fn multitap_combines_two_keyboards_with_two_pads_and_can_reserve_keyboard_player() {
    use crate::bus::PortDevice as D;
    use crate::gamepad::{JoystickState, PadState};
    let mut app = test_app();
    for port in 0..4 {
        app.emu.bus_mut().input.set_port_device(port, D::Joystick);
    }
    app.keyboard_joy_held[0].set(KeyCode::ArrowLeft, true);
    app.keyboard_joy_held[0].set(KeyCode::ControlRight, true);
    app.keyboard_joy_held[1].set(KeyCode::Numpad6, true);
    app.keyboard_joy_held[1].set(KeyCode::Numpad0, true);
    let pad = Some(PadState {
        joystick: JoystickState {
            up: true,
            ..Default::default()
        },
        ..Default::default()
    });
    app.apply_host_gamepads([pad, pad, None, None]);
    let input = &app.emu.bus().input;
    assert!(input.ports[0].up && input.ports[1].up);
    assert!(input.parallel_joysticks[0].left && input.parallel_joysticks[0].fire);
    assert!(input.parallel_joysticks[1].right && input.parallel_joysticks[1].fire);
    app.joystick_input_mode = JoystickInputMode::Keyboard;
    app.apply_host_gamepads([pad; 4]);
    let input = &app.emu.bus().input;
    assert!(input.ports[0].left && input.ports[0].fire);
    assert!(input.ports[1].up);
    assert!(input.parallel_joysticks[0].up && input.parallel_joysticks[1].up);
    assert!(app.keyboard_mapping_active(0));
    assert!(!app.keyboard_mapping_active(1));
}

#[test]
fn multitap_keeps_the_primary_pad_on_a_gamepad_mouse() {
    use crate::bus::PortDevice as D;
    let r = super::host_routing_for_gamepads(
        [D::GamepadMouse, D::Joystick],
        [D::Joystick; 2],
        JoystickInputMode::Gamepad,
        [true; 4],
    );
    assert_eq!(r.gamepad_mouse, Some(0));
    assert_eq!(r.gamepad, None);
    assert_eq!(r.additional_gamepads, [Some(1), Some(2), Some(3)]);
    assert_eq!(r.keyboard, None);
    assert_eq!(r.keyboard2, None);
}

#[test]
fn multitap_keyboard_takeover_keeps_guest_key_releases_balanced() {
    use crate::bus::PortDevice as D;
    use crate::gamepad::PadState;
    let mut app = test_app();
    for port in 0..4 {
        app.emu.bus_mut().input.set_port_device(port, D::Joystick);
    }
    app.apply_host_gamepads([Some(PadState::default()); 4]);
    let raw = positional_rawkey(KeyCode::ArrowLeft).unwrap();
    assert!(!app.handle_keyboard_joystick_key(KeyCode::ArrowLeft, true));
    app.handle_amiga_key_event(raw, true);
    app.apply_host_gamepads([None; 4]);
    assert!(app.keyboard_mapping_active(0));
    assert!(!app.handle_keyboard_joystick_key(KeyCode::ArrowLeft, false));
    app.handle_amiga_key_event(raw, false);
    assert!(!app.amiga_rawkey_held(raw));

    // An autorepeat after the handover must also finish the old guest hold.
    app.apply_host_gamepads([Some(PadState::default()); 4]);
    app.handle_amiga_key_event(raw, true);
    app.apply_host_gamepads([None; 4]);
    assert!(app.handle_keyboard_joystick_key(KeyCode::ArrowLeft, true));
    assert!(!app.amiga_rawkey_held(raw));
    assert!(app.handle_keyboard_joystick_key(KeyCode::ArrowLeft, false));
    assert!(!app.keyboard_joy_held[0].is_set(KeyCode::ArrowLeft));
}

/// A picker opens where the last one of its kind was answered, and only
/// its kind: the floppy folder is not where a Kickstart is looked for.
#[test]
fn pickers_open_where_the_last_of_their_kind_was_answered() {
    use super::native_dialog::{PickDir, PickRequest};
    let root = tempfile::tempdir().unwrap();
    let floppies = root.path().join("floppies");
    let roms = root.path().join("roms");
    std::fs::create_dir_all(&floppies).unwrap();
    std::fs::create_dir_all(&roms).unwrap();
    let mut app = test_app();

    // Nothing answered yet, so the request is left to its caller and the
    // host, exactly as before there was anything to remember.
    let mut request = PickRequest::files("DF0").remember(PickDir::Floppy);
    let then = app.remembering(&mut request, Box::new(|_, _| {}));
    assert_eq!(request.opens_in(), None);
    then(
        &mut app,
        Some(vec![floppies.join("disk1.adf"), floppies.join("disk2.adf")]),
    );

    let mut request = PickRequest::files("DF1").remember(PickDir::Floppy);
    let then = app.remembering(&mut request, Box::new(|_, _| {}));
    assert_eq!(request.opens_in(), Some(floppies.as_path()));
    // A cancel forgets nothing.
    then(&mut app, None);
    assert_eq!(app.picked_dir(PickDir::Floppy), Some(floppies.clone()));

    // Every kind has its own folder, and a request with no kind is
    // left alone.
    assert_eq!(app.picked_dir(PickDir::Rom), None);
    let mut request = PickRequest::file("Cover art");
    let _ = app.remembering(&mut request, Box::new(|_, _| {}));
    assert_eq!(request.opens_in(), None);

    // A caller with an answer of its own keeps it.
    let mut request = PickRequest::files("DF0")
        .directory(Some(roms.clone()))
        .remember(PickDir::Floppy);
    let _ = app.remembering(&mut request, Box::new(|_, _| {}));
    assert_eq!(request.opens_in(), Some(roms.as_path()));

    // The answer is noted before the caller sees it, so a second picker
    // opened from the first's continuation (the extended ROM after the
    // Kickstart) already starts beside what the first one picked.
    let seen = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&seen);
    let mut request = PickRequest::file("Kickstart").remember(PickDir::Rom);
    let then = app.remembering(
        &mut request,
        Box::new(move |app, _| *slot.borrow_mut() = app.picked_dir(PickDir::Rom)),
    );
    then(&mut app, Some(vec![roms.join("kick.rom")]));
    assert_eq!(*seen.borrow(), Some(roms.clone()));

    // A folder that has gone since is not handed to the next dialog.
    std::fs::remove_dir(&floppies).unwrap();
    assert_eq!(app.picked_dir(PickDir::Floppy), None);
}

#[test]
fn launcher_recent_configs_persist_in_order_and_skip_failed_or_missing_files() {
    let _guard = crate::paths::adopted_store_lock();
    let dir = tempfile::tempdir().unwrap();
    let history = dir.path().join("recent.json");
    let mut app = test_app();
    app.recent_configs.file = Some(history.clone());
    app.open_launcher();
    let files = (0..7)
        .map(|i| dir.path().join(format!("machine-{i}.toml")))
        .collect::<Vec<_>>();
    for file in &files {
        std::fs::write(file, "").unwrap();
        app.launcher_load_from(file);
    }
    app.launcher_load_from(&files[3]);
    app.launcher_load_from(&dir.path().join("absent.toml"));
    assert_eq!(app.config_file.as_ref(), Some(&files[3]));
    app.activate_ui_control(UiControl::LauncherLoad);
    let order = [3, 6, 5, 4, 2, 1].map(|i| files[i].clone());
    let load = app.launcher_state().unwrap().load_dialog.as_ref().unwrap();
    assert_eq!(load.recent, order);
    assert!(load.df0.is_none());
    app.ui_handle_key(KeyCode::Escape, None, None);
    assert!(app.launcher_state().unwrap().load_dialog.is_none());

    std::fs::remove_file(&files[3]).unwrap();
    let mut next = test_app();
    next.recent_configs.file = Some(history);
    next.open_launcher();
    next.activate_ui_control(UiControl::LauncherLoad);
    let load = next.launcher_state().unwrap().load_dialog.as_ref().unwrap();
    assert_eq!(load.recent, order[1..]);
    next.activate_ui_control(UiControl::LauncherRecentConfig(1));
    assert_eq!(next.config_file.as_ref(), Some(&files[5]));
    assert!(next.launcher_state().unwrap().load_dialog.is_none());
}

#[test]
fn launcher_history_survives_a_missing_volume_and_another_window() {
    let dir = tempfile::tempdir().unwrap();
    let history = dir.path().join("recent.json");
    let [a, b, c] = ["a.toml", "b.toml", "c.toml"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, "").unwrap();
        path
    });
    let mut first = test_app();
    let mut second = test_app();
    first.recent_configs.file = Some(history.clone());
    second.recent_configs.file = Some(history.clone());
    first.open_launcher();
    first.set_config_file(Some(a.clone()));
    first.set_config_file(Some(b.clone()));
    std::fs::remove_file(&a).unwrap();
    first.activate_ui_control(UiControl::LauncherLoad);
    let load = first
        .launcher_state()
        .unwrap()
        .load_dialog
        .as_ref()
        .unwrap();
    assert_eq!(load.recent, std::slice::from_ref(&b));
    first.activate_ui_control(UiControl::LauncherDialogClose);
    second.set_config_file(Some(c.clone()));
    first.set_config_file(Some(b.clone()));
    std::fs::write(&a, "").unwrap();
    first.activate_ui_control(UiControl::LauncherLoad);
    let load = first
        .launcher_state()
        .unwrap()
        .load_dialog
        .as_ref()
        .unwrap();
    assert_eq!(load.recent, [b, c, a]);
    let saved: Vec<PathBuf> = serde_json::from_slice(&std::fs::read(history).unwrap()).unwrap();
    assert_eq!(saved, load.recent);
}

#[test]
fn launcher_history_does_not_overwrite_an_unreadable_list() {
    let dir = tempfile::tempdir().unwrap();
    let history = dir.path().join("recent.json");
    let config = dir.path().join("machine.toml");
    std::fs::write(&config, "").unwrap();
    let mut app = test_app();
    app.open_launcher();
    app.recent_configs.file = Some(history.clone());
    let mut oversized = b"[]".to_vec();
    oversized.resize(65537, b' ');
    for data in [b"bad history".to_vec(), oversized] {
        std::fs::write(&history, &data).unwrap();
        app.set_config_file(Some(config.clone()));
        assert_eq!(std::fs::read(&history).unwrap(), data);
        // A failed history write must not prevent a session-local choice.
        app.activate_ui_control(UiControl::LauncherLoad);
        let load = app.launcher_state().unwrap().load_dialog.as_ref().unwrap();
        assert_eq!(load.recent, std::slice::from_ref(&config));
        app.activate_ui_control(UiControl::LauncherDialogClose);
    }

    // Once readable again, merge both the unsaved and restored entries.
    let previous = dir.path().join("previous.toml");
    let next = dir.path().join("next.toml");
    std::fs::write(&history, serde_json::to_vec(&[&previous]).unwrap()).unwrap();
    app.set_config_file(Some(next.clone()));
    let saved: Vec<PathBuf> = serde_json::from_slice(&std::fs::read(history).unwrap()).unwrap();
    assert_eq!(saved, [next, config, previous]);
}

#[cfg(unix)]
#[test]
fn launcher_keep_df0_requires_a_representable_playlist() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("disk.adf");
    let bad = dir
        .path()
        .join(std::ffi::OsStr::from_bytes(b"Spiel\xe4.adf"));
    let mut app = test_app();
    let file = dir.path().join("machine.toml");
    std::fs::write(&file, "").unwrap();
    app.set_config_file(Some(file));
    app.open_launcher();
    for (paths, expected) in [
        (vec![good.clone()], Some(&good)),
        (vec![bad.clone()], None),
        (vec![good.clone(), bad], None),
    ] {
        // macOS rejects non-UTF-8 filenames. Supply the image bytes directly
        // so the drive retains the exact path without creating the file.
        app.emu
            .bus_mut()
            .floppy
            .insert_disk_image_bytes(0, vec![0; crate::floppy::ADF_SIZE], paths[0].clone(), true)
            .unwrap();
        app.disk_playlists[0] = paths;
        app.activate_ui_control(UiControl::LauncherLoad);
        let load = app.launcher_state().unwrap().load_dialog.as_ref().unwrap();
        assert_eq!(load.df0.as_ref(), expected);
        app.activate_ui_control(UiControl::LauncherDialogClose);
    }
}

#[test]
fn launcher_load_dialog_keyboard_walk_reaches_recent_keep_and_browse() {
    use crate::video::nav::{Dir, NavTarget::Ui};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("saved.toml");
    let disk = dir.path().join("disk.adf");
    std::fs::write(&disk, vec![0; crate::floppy::ADF_SIZE]).unwrap();
    let mut app = test_app();
    assert!(app.insert_disk_playlist(0, vec![disk]));
    app.open_launcher();
    app.config_file = Some(file.clone());
    app.launcher_save_current();
    assert!(file.exists());
    app.nav.show(Some(Ui(UiControl::LauncherLoad)));
    app.nav_press(None);
    assert_eq!(
        app.nav.focus(),
        Some(Ui(UiControl::LauncherRecentConfig(0)))
    );
    app.nav_move(Dir::Down, None);
    assert_eq!(app.nav.focus(), Some(Ui(UiControl::LauncherKeepDf0)));
    app.nav_press(None);
    assert!(
        app.launcher_state()
            .unwrap()
            .load_dialog
            .as_ref()
            .unwrap()
            .keep_df0
    );
    app.nav_move(Dir::Right, None);
    assert_eq!(app.nav.focus(), Some(Ui(UiControl::LauncherBrowseConfig)));
    app.nav_back();
    assert_eq!(app.nav.focus(), Some(Ui(UiControl::LauncherLoad)));
    assert!(app.launcher_state().unwrap().load_dialog.is_none());
}

#[test]
fn launcher_keep_df0_boots_the_live_disk_and_preserves_swap_order() {
    let _guard = crate::paths::adopted_store_lock();
    let dir = tempfile::tempdir().unwrap();
    let [a, b, c] = ["a.adf", "b.adf", "c.adf"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, vec![0; crate::floppy::ADF_SIZE]).unwrap();
        path
    });
    let mut app = test_app();
    assert!(app.insert_disk_playlist(0, vec![a.clone(), b.clone(), c.clone()]));
    app.cycle_disk();
    app.open_launcher();

    let file = dir.path().join("machine.toml");
    let text = "[machine]\nprofile='A1200'\n[audio]\noutput_enabled=false\n[floppy.df0]\npath='absent.adf'\nwrite_protected=false\n[emulation]\nauto_launch=true\n";
    std::fs::write(&file, text).unwrap();
    app.activate_ui_control(UiControl::LauncherLoad);
    let load = app.launcher_state().unwrap().load_dialog.as_ref().unwrap();
    assert_eq!(load.df0.as_ref(), Some(&b));
    assert!(!load.keep_df0);
    app.activate_ui_control(UiControl::LauncherKeepDf0);
    app.launcher_load_from(&file);
    assert!(
        app.launcher_state().is_none(),
        "{:?}",
        app.launcher_state().and_then(|s| s.status.as_ref())
    );
    assert_eq!(app.disk_playlists[0], [b.clone(), c.clone(), a]);
    assert_eq!(
        app.emu.bus().floppy.inserted_disk_path(0),
        Some(b.as_path())
    );
    assert_eq!(
        app.emu.bus().floppy.disk_image_write_protected(0),
        Some(true)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    app.cycle_disk();
    assert_eq!(
        app.emu.bus().floppy.inserted_disk_path(0),
        Some(c.as_path())
    );
    app.eject_drive_disk(0);
    app.open_launcher();
    app.activate_ui_control(UiControl::LauncherLoad);
    assert!(app
        .launcher_state()
        .unwrap()
        .load_dialog
        .as_ref()
        .unwrap()
        .df0
        .is_none());
}

#[test]
fn launcher_keep_df0_is_opt_in_and_rejects_incompatible_drives_before_launch() {
    let _guard = crate::paths::adopted_store_lock();
    let dir = tempfile::tempdir().unwrap();
    let disk = dir.path().join("live.adf");
    std::fs::write(&disk, vec![0; crate::floppy::ADF_SIZE]).unwrap();
    let file = dir.path().join("machine.toml");
    let mut app = test_app();
    assert!(app.insert_disk_image(0, disk.clone(), false));
    app.open_launcher();
    std::fs::write(&file, "").unwrap();
    app.launcher_load_from(&file);
    for incompatible in [
        "[machine]\nprofile='CD32'",
        "[floppy.df0]\nenabled=false",
        "[floppy.df0]\nbridge='greaseweazle'",
    ] {
        std::fs::write(&file, incompatible).unwrap();
        app.activate_ui_control(UiControl::LauncherLoad);
        app.activate_ui_control(UiControl::LauncherKeepDf0);
        app.activate_ui_control(UiControl::LauncherRecentConfig(0));
        let state = app.launcher_state().unwrap();
        assert_eq!(
            state.status.as_ref().unwrap().text,
            "Load failed: This configuration has no usable DF0"
        );
        assert_eq!(
            state.setup.selected_model(),
            crate::config::MachineModel::A500
        );
        assert_eq!(
            app.emu.bus().floppy.inserted_disk_path(0),
            Some(disk.as_path())
        );
    }
    std::fs::write(&file, "[machine]\nprofile='unknown'").unwrap();
    app.activate_ui_control(UiControl::LauncherLoad);
    app.activate_ui_control(UiControl::LauncherKeepDf0);
    app.activate_ui_control(UiControl::LauncherRecentConfig(0));
    let status = app.launcher_state().unwrap().status.as_ref().unwrap();
    assert!(status
        .text
        .starts_with("Load failed: Unknown machine model"));

    std::fs::write(&file, "[machine]\nprofile='A1200'").unwrap();
    app.activate_ui_control(UiControl::LauncherLoad);
    app.activate_ui_control(UiControl::LauncherRecentConfig(0));
    let state = app.launcher_state().unwrap();
    assert_eq!(
        state.setup.selected_model(),
        crate::config::MachineModel::A1200
    );
    assert!(state
        .setup
        .path(crate::video::launcher::LauncherField::Df0Image)
        .is_none());
}

/// Save writes the screen back over the configuration it was loaded from,
/// without a picker, and Save As starts beside that file under its name.
#[test]
fn save_writes_back_to_the_configuration_last_loaded() {
    use crate::config::MachineModel;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("my machine.toml");
    let mut app = test_app();
    app.open_launcher();
    let original = app.launcher_state().unwrap().setup.to_toml().unwrap();
    std::fs::write(&path, &original).unwrap();

    assert_eq!(app.config_file, None, "nothing loaded or saved yet");
    app.launcher_load_from(&path);
    assert_eq!(app.config_file.as_deref(), Some(path.as_path()));
    assert_eq!(
        app.launcher_state().unwrap().config_file.as_deref(),
        Some(path.as_path()),
        "the dialog has the file to name"
    );

    // Change something, save, and the file holds the change.
    let state = app.launcher_state_mut().unwrap();
    let model = if state.setup.model() == Some(MachineModel::A1200) {
        MachineModel::A500
    } else {
        MachineModel::A1200
    };
    state.setup.select_model(Some(model));
    state.save_dialog = true;
    let changed = state.setup.to_toml().unwrap();
    assert_ne!(changed, original);
    app.launcher_save_current();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
    let state = app.launcher_state().unwrap();
    assert!(!state.save_dialog, "Save puts the dialog away");
    assert_eq!(
        state.status.as_ref().map(|status| status.text.as_str()),
        Some("Saved my machine.toml")
    );

    // The file outlives the screen: closed and reopened over the
    // running machine, Save still knows where it goes.
    app.ui.panel = None;
    app.open_launcher();
    assert_eq!(
        app.launcher_state().unwrap().config_file.as_deref(),
        Some(path.as_path())
    );

    // Save As offers the same folder and name, to save a copy beside it.
    let request = app.config_save_request();
    assert_eq!(request.opens_in(), Some(dir.path()));
    assert_eq!(request.suggests(), Some("my machine.toml"));
    assert_eq!(app.config_load_request().opens_in(), Some(dir.path()));

    // Defaults starts a different machine, which Save must not write
    // over the loaded one without asking.
    app.activate_ui_control(UiControl::LauncherDefaults);
    assert_eq!(app.config_file, None);
    assert_eq!(app.launcher_state().unwrap().config_file, None);
    assert_eq!(app.config_save_request().suggests(), Some("machine.toml"));
}

/// A save that fails keeps the file it was aimed at, which is still the
/// one being edited, and says so on the status line.
#[test]
fn a_failed_save_keeps_its_file_and_reports_the_failure() {
    let dir = tempfile::tempdir().unwrap();
    // A directory where the file should be: the write cannot succeed.
    let path = dir.path().join("blocked.toml");
    std::fs::create_dir(&path).unwrap();
    let mut app = test_app();
    app.open_launcher();
    app.set_config_file(Some(path.clone()));
    app.launcher_save_current();
    assert_eq!(app.config_file.as_deref(), Some(path.as_path()));
    let state = app.launcher_state().unwrap();
    assert_eq!(
        state.status.as_ref().map(|status| status.text.as_str()),
        Some("Save failed (see log)")
    );
}
