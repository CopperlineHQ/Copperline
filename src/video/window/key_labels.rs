// SPDX-License-Identifier: GPL-3.0-or-later

//! The active XKB layout for Input Mapping. winit gives the unmodified
//! symbol of a key as it is pressed, but the panel also needs names for
//! defaults and saved bindings before the user has pressed anything.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use xkbcommon_dl as xkb;

use super::App;
use crate::keymap::HostKeyLabels;

impl App {
    pub(super) fn input_map_labels(&self) -> Option<HostKeyLabels> {
        if let Some(data) = &self.wayland_data {
            return data.keyboard_layout().labels();
        }
        let window = &self.render.as_ref()?.window;
        let RawDisplayHandle::Xlib(handle) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        let display = handle.display?.as_ptr().cast();
        let xlib = x11_dl::xlib::Xlib::open().ok()?;
        const XKB_USE_CORE_KBD: u32 = 0x0100;
        // SAFETY: winit owns the live display on this thread. XkbGetState
        // fills the local record; level zero ignores Shift and Caps Lock.
        unsafe {
            let mut state = std::mem::zeroed();
            if (xlib.XkbGetState)(display, XKB_USE_CORE_KBD, &mut state) != 0 {
                return None;
            }
            Some(xkb_labels(|key| {
                let sym =
                    (xlib.XkbKeycodeToKeysym)(display, key.try_into().ok()?, state.group.into(), 0);
                u32::try_from(sym).ok()
            }))
        }
    }
}

fn xkb_labels(mut keysym: impl FnMut(u32) -> Option<u32>) -> HostKeyLabels {
    let mut labels = HostKeyLabels::default();
    for code in crate::keymap::remappable_keys() {
        // XKB keycodes start at 8. Printable Latin-1 keysyms have their
        // character's value; named keys keep their physical labels.
        let sym = code.to_scancode().and_then(|scan| keysym(scan + 8));
        let ch = match sym {
            Some(xkb::keysyms::dead_circumflex) => Some('^'),
            Some(xkb::keysyms::dead_grave) => Some('`'),
            Some(xkb::keysyms::dead_tilde) => Some('~'),
            _ => sym.and_then(char::from_u32),
        };
        if let Some(ch) = ch {
            labels.set(code, ch);
        }
    }
    labels
}

/// A cheap snapshot of wl_keyboard.keymap and the group selected by
/// wl_keyboard.modifiers. Only read the file when opening Input Mapping.
#[derive(Clone, Default)]
pub(super) struct WaylandLayout {
    pub(super) keymap: Option<(Arc<File>, u32)>,
    pub(super) group: u32,
}

impl WaylandLayout {
    fn labels(&self) -> Option<HostKeyLabels> {
        let (file, size) = self.keymap.as_ref()?;
        if *size > 4 * 1024 * 1024 {
            return None;
        }
        let mut bytes = vec![0; *size as usize];
        file.read_exact_at(&mut bytes, 0).ok()?;
        let text = std::ffi::CStr::from_bytes_until_nul(&bytes).ok()?;
        let lib = xkb::xkbcommon_option()?;
        // SAFETY: text is NUL-terminated and lives through compilation.
        // The keymap owns its context reference and the returned symbols
        // are read only while the keymap is alive.
        unsafe {
            let context = (lib.xkb_context_new)(xkb::xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
            if context.is_null() {
                return None;
            }
            let map = (lib.xkb_keymap_new_from_string)(
                context,
                text.as_ptr(),
                xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            (lib.xkb_context_unref)(context);
            if map.is_null() {
                return None;
            }
            let labels = xkb_labels(|key| {
                let mut syms = std::ptr::null();
                let count =
                    (lib.xkb_keymap_key_get_syms_by_level)(map, key, self.group, 0, &mut syms);
                (count == 1).then(|| *syms)
            });
            (lib.xkb_keymap_unref)(map);
            Some(labels)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::KeyCode::*;

    #[test]
    fn xkb_labels_use_the_host_position_and_keep_non_printing_names() {
        let labels = xkb_labels(|key| {
            Some(match key {
                34 => return Some(xkb::keysyms::dead_circumflex),
                24 => 'a',
                25 => 'z',
                38 => 'q',
                52 => 'w',
                47 => 'm',
                58 => ',',
                11 => '\u{e9}',
                87 => '1',
                _ => return None,
            } as u32)
        });
        assert_eq!(
            labels.binding_text(&[KeyQ, KeyW, KeyA, KeyZ]),
            "A / Z / Q / W"
        );
        assert_eq!(labels.binding_text(&[Semicolon, KeyM]), "M / ,");
        assert_eq!(labels.label(BracketLeft), "^");
        assert_eq!(
            labels.binding_text(&[Digit2, Numpad1, ShiftLeft]),
            "e acute / KP1 / LShift"
        );
    }
}
