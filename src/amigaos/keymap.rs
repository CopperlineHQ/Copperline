// SPDX-License-Identifier: GPL-3.0-or-later

//! Snapshot of the AmigaOS default keymap for interactive paste and the
//! Amiga Keys tab. No guest code runs and no guest pointers are retained.

use super::{plausible_ptr, OsList, OsMemory, LIST_CAP};

const KCF_DEAD: u8 = 0x20;
const DPF_DEAD: u8 = 8;

/// The main typing block, by qualifier (none, Shift, Alt, Shift+Alt)
/// and raw key. Zero means no single printable character.
pub(crate) struct Keymap {
    symbols: [[u8; 64]; 4],
    dead: u64,
}

impl Keymap {
    pub(crate) fn read(os: &OsMemory<'_>) -> Option<Self> {
        let exec = os.exec_base().ok()?;
        let find = |list, name: &str| {
            os.walk(exec, list)
                .into_iter()
                .find(|n| n.name == name)
                .map(|n| n.addr)
        };
        let lib = find(OsList::Libraries, "keymap.library")?;
        let resource = find(OsList::Resources, "keymap.resource")?;
        // On classic AmigaOS and AROS the default pointer follows struct
        // Library. This field is private, so check lib_PosSize and require
        // an exact match with a KeyMapNode in keymap.resource's kr_List.
        const LIB_SIZE: u32 = 34;
        const NODE_SIZE: u32 = 14;
        if os.peek16(lib + 18) < (LIB_SIZE + 4) as u16 {
            return None;
        }
        let default = (os.peek32)(lib + LIB_SIZE);
        let mut node = (os.peek32)(resource + NODE_SIZE);
        for _ in 0..LIST_CAP {
            if !plausible_ptr(node) || (os.peek32)(node) == 0 {
                break;
            }
            if node + NODE_SIZE == default {
                return Self::decode(os, default);
            }
            node = (os.peek32)(node);
        }
        None
    }

    fn decode(os: &OsMemory<'_>, map: u32) -> Option<Self> {
        let types = (os.peek32)(map);
        let entries = (os.peek32)(map + 4);
        if types == 0 || entries == 0 || entries & 1 != 0 {
            return None;
        }
        let mut symbols = [[0; 64]; 4];
        let mut dead = 0;
        for raw in 0..64u32 {
            // Exclude the numeric keypad, whose keys can duplicate the
            // characters on the main block.
            if !crate::keymap::is_typing_key(raw as u8) {
                continue;
            }
            let flags = (os.peek8)(types.wrapping_add(raw));
            let entry = (os.peek32)(entries.wrapping_add(raw * 4));
            if flags & KCF_DEAD != 0 && (os.peek8)(entry) == DPF_DEAD {
                dead |= 1 << raw;
            }
            for (qual, row) in symbols.iter_mut().enumerate() {
                if let Some(byte) = map_byte(os, flags, entry, qual as u8) {
                    if byte.is_ascii_graphic() || byte >= 0xa0 {
                        row[raw as usize] = byte;
                    }
                }
            }
        }
        symbols[0]
            .iter()
            .any(u8::is_ascii_alphabetic)
            .then_some(Self { symbols, dead })
    }

    pub(crate) fn is_dead(&self, raw: u8) -> bool {
        raw < 64 && self.dead & (1 << raw) != 0
    }

    pub(crate) fn symbol(&self, raw: u8, shift: bool) -> Option<char> {
        let byte = *self.symbols[usize::from(shift)].get(usize::from(raw))?;
        (byte != 0).then(|| char::from(byte))
    }

    /// Prefer the fewest qualifiers. Space and the editing keys have
    /// fixed raw codes outside the low keymap.
    pub(crate) fn stroke(&self, ch: char) -> Option<(u8, bool, bool)> {
        if ch == ' ' || ch.is_ascii_control() {
            return crate::typing::keystroke(ch).map(|(key, shift)| (key, shift, false));
        }
        let byte = u8::try_from(ch).ok()?;
        self.symbols.iter().enumerate().find_map(|(qual, row)| {
            let key = row.iter().position(|&c| c == byte)?;
            Some((key as u8, qual & 1 != 0, qual & 2 != 0))
        })
    }
}

/// libraries/keymap.h. Ordinary entries pack the unqualified character
/// in the low byte. Only qualifier bits present in the type count toward
/// the index. A dead-key table can still give a plain letter (French A).
fn map_byte(os: &OsMemory<'_>, flags: u8, entry: u32, qual: u8) -> Option<u8> {
    const SHIFT: u8 = 1;
    const ALT: u8 = 2;
    const CONTROL: u8 = 4;
    if flags & !(SHIFT | ALT | CONTROL | KCF_DEAD) != 0 {
        // No key, key-up mappings, strings and unknown types.
        return None;
    }
    let index = match flags & (SHIFT | ALT) {
        ALT => qual >> 1,
        mask => qual & mask,
    };
    if flags & KCF_DEAD == 0 {
        return Some((entry >> (8 * index)) as u8);
    }
    let pair = entry.wrapping_add(u32::from(index) * 2);
    let value = (os.peek8)(pair.wrapping_add(1));
    match (os.peek8)(pair) {
        0 => Some(value),
        1 => Some((os.peek8)(entry.wrapping_add(u32::from(value)))), // DPF_MOD, no prefix
        _ => None, // A prefix itself does not type a character.
    }
}
