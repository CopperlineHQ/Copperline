// SPDX-License-Identifier: GPL-3.0-or-later

//! 8x8 monochrome bitmap font and a small text blitter for on-screen
//! overlays (screenshot/disk-swap notifications). The glyph table is the
//! public-domain `font8x8_basic` set by Daniel Hepper / Marcel Sondaar
//! (IBM public-domain VGA fonts). Each glyph is 8 rows; within a row the
//! least-significant bit is the leftmost pixel.

/// First and last code points covered by [`FONT`].
const FIRST: usize = 0x20;
const LAST: usize = 0x7E;

/// Glyph cell size in font pixels.
pub const GLYPH_W: usize = 8;
pub const GLYPH_H: usize = 8;

#[rustfmt::skip]
static FONT: [[u8; 8]; (LAST - FIRST) + 1] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // 0x20  
    [0x18, 0x3C, 0x3C, 0x18, 0x18, 0x00, 0x18, 0x00], // 0x21 !
    [0x36, 0x36, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // 0x22 "
    [0x36, 0x36, 0x7F, 0x36, 0x7F, 0x36, 0x36, 0x00], // 0x23 #
    [0x0C, 0x3E, 0x03, 0x1E, 0x30, 0x1F, 0x0C, 0x00], // 0x24 $
    [0x00, 0x63, 0x33, 0x18, 0x0C, 0x66, 0x63, 0x00], // 0x25 %
    [0x1C, 0x36, 0x1C, 0x6E, 0x3B, 0x33, 0x6E, 0x00], // 0x26 &
    [0x06, 0x06, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00], // 0x27 '
    [0x18, 0x0C, 0x06, 0x06, 0x06, 0x0C, 0x18, 0x00], // 0x28 (
    [0x06, 0x0C, 0x18, 0x18, 0x18, 0x0C, 0x06, 0x00], // 0x29 )
    [0x00, 0x66, 0x3C, 0xFF, 0x3C, 0x66, 0x00, 0x00], // 0x2a *
    [0x00, 0x0C, 0x0C, 0x3F, 0x0C, 0x0C, 0x00, 0x00], // 0x2b +
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C, 0x06], // 0x2c ,
    [0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x00], // 0x2d -
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C, 0x00], // 0x2e .
    [0x60, 0x30, 0x18, 0x0C, 0x06, 0x03, 0x01, 0x00], // 0x2f /
    [0x3E, 0x63, 0x73, 0x7B, 0x6F, 0x67, 0x3E, 0x00], // 0x30 0
    [0x0C, 0x0E, 0x0C, 0x0C, 0x0C, 0x0C, 0x3F, 0x00], // 0x31 1
    [0x1E, 0x33, 0x30, 0x1C, 0x06, 0x33, 0x3F, 0x00], // 0x32 2
    [0x1E, 0x33, 0x30, 0x1C, 0x30, 0x33, 0x1E, 0x00], // 0x33 3
    [0x38, 0x3C, 0x36, 0x33, 0x7F, 0x30, 0x78, 0x00], // 0x34 4
    [0x3F, 0x03, 0x1F, 0x30, 0x30, 0x33, 0x1E, 0x00], // 0x35 5
    [0x1C, 0x06, 0x03, 0x1F, 0x33, 0x33, 0x1E, 0x00], // 0x36 6
    [0x3F, 0x33, 0x30, 0x18, 0x0C, 0x0C, 0x0C, 0x00], // 0x37 7
    [0x1E, 0x33, 0x33, 0x1E, 0x33, 0x33, 0x1E, 0x00], // 0x38 8
    [0x1E, 0x33, 0x33, 0x3E, 0x30, 0x18, 0x0E, 0x00], // 0x39 9
    [0x00, 0x0C, 0x0C, 0x00, 0x00, 0x0C, 0x0C, 0x00], // 0x3a :
    [0x00, 0x0C, 0x0C, 0x00, 0x00, 0x0C, 0x0C, 0x06], // 0x3b ;
    [0x18, 0x0C, 0x06, 0x03, 0x06, 0x0C, 0x18, 0x00], // 0x3c <
    [0x00, 0x00, 0x3F, 0x00, 0x00, 0x3F, 0x00, 0x00], // 0x3d =
    [0x06, 0x0C, 0x18, 0x30, 0x18, 0x0C, 0x06, 0x00], // 0x3e >
    [0x1E, 0x33, 0x30, 0x18, 0x0C, 0x00, 0x0C, 0x00], // 0x3f ?
    [0x3E, 0x63, 0x7B, 0x7B, 0x7B, 0x03, 0x1E, 0x00], // 0x40 @
    [0x0C, 0x1E, 0x33, 0x33, 0x3F, 0x33, 0x33, 0x00], // 0x41 A
    [0x3F, 0x66, 0x66, 0x3E, 0x66, 0x66, 0x3F, 0x00], // 0x42 B
    [0x3C, 0x66, 0x03, 0x03, 0x03, 0x66, 0x3C, 0x00], // 0x43 C
    [0x1F, 0x36, 0x66, 0x66, 0x66, 0x36, 0x1F, 0x00], // 0x44 D
    [0x7F, 0x46, 0x16, 0x1E, 0x16, 0x46, 0x7F, 0x00], // 0x45 E
    [0x7F, 0x46, 0x16, 0x1E, 0x16, 0x06, 0x0F, 0x00], // 0x46 F
    [0x3C, 0x66, 0x03, 0x03, 0x73, 0x66, 0x7C, 0x00], // 0x47 G
    [0x33, 0x33, 0x33, 0x3F, 0x33, 0x33, 0x33, 0x00], // 0x48 H
    [0x1E, 0x0C, 0x0C, 0x0C, 0x0C, 0x0C, 0x1E, 0x00], // 0x49 I
    [0x78, 0x30, 0x30, 0x30, 0x33, 0x33, 0x1E, 0x00], // 0x4a J
    [0x67, 0x66, 0x36, 0x1E, 0x36, 0x66, 0x67, 0x00], // 0x4b K
    [0x0F, 0x06, 0x06, 0x06, 0x46, 0x66, 0x7F, 0x00], // 0x4c L
    [0x63, 0x77, 0x7F, 0x7F, 0x6B, 0x63, 0x63, 0x00], // 0x4d M
    [0x63, 0x67, 0x6F, 0x7B, 0x73, 0x63, 0x63, 0x00], // 0x4e N
    [0x1C, 0x36, 0x63, 0x63, 0x63, 0x36, 0x1C, 0x00], // 0x4f O
    [0x3F, 0x66, 0x66, 0x3E, 0x06, 0x06, 0x0F, 0x00], // 0x50 P
    [0x1E, 0x33, 0x33, 0x33, 0x3B, 0x1E, 0x38, 0x00], // 0x51 Q
    [0x3F, 0x66, 0x66, 0x3E, 0x36, 0x66, 0x67, 0x00], // 0x52 R
    [0x1E, 0x33, 0x07, 0x0E, 0x38, 0x33, 0x1E, 0x00], // 0x53 S
    [0x3F, 0x2D, 0x0C, 0x0C, 0x0C, 0x0C, 0x1E, 0x00], // 0x54 T
    [0x33, 0x33, 0x33, 0x33, 0x33, 0x33, 0x3F, 0x00], // 0x55 U
    [0x33, 0x33, 0x33, 0x33, 0x33, 0x1E, 0x0C, 0x00], // 0x56 V
    [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00], // 0x57 W
    [0x63, 0x63, 0x36, 0x1C, 0x1C, 0x36, 0x63, 0x00], // 0x58 X
    [0x33, 0x33, 0x33, 0x1E, 0x0C, 0x0C, 0x1E, 0x00], // 0x59 Y
    [0x7F, 0x63, 0x31, 0x18, 0x4C, 0x66, 0x7F, 0x00], // 0x5a Z
    [0x1E, 0x06, 0x06, 0x06, 0x06, 0x06, 0x1E, 0x00], // 0x5b [
    [0x03, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x40, 0x00], // 0x5c \\
    [0x1E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x1E, 0x00], // 0x5d ]
    [0x08, 0x1C, 0x36, 0x63, 0x00, 0x00, 0x00, 0x00], // 0x5e ^
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF], // 0x5f _
    [0x0C, 0x0C, 0x18, 0x00, 0x00, 0x00, 0x00, 0x00], // 0x60 `
    [0x00, 0x00, 0x1E, 0x30, 0x3E, 0x33, 0x6E, 0x00], // 0x61 a
    [0x07, 0x06, 0x06, 0x3E, 0x66, 0x66, 0x3B, 0x00], // 0x62 b
    [0x00, 0x00, 0x1E, 0x33, 0x03, 0x33, 0x1E, 0x00], // 0x63 c
    [0x38, 0x30, 0x30, 0x3E, 0x33, 0x33, 0x6E, 0x00], // 0x64 d
    [0x00, 0x00, 0x1E, 0x33, 0x3F, 0x03, 0x1E, 0x00], // 0x65 e
    [0x1C, 0x36, 0x06, 0x0F, 0x06, 0x06, 0x0F, 0x00], // 0x66 f
    [0x00, 0x00, 0x6E, 0x33, 0x33, 0x3E, 0x30, 0x1F], // 0x67 g
    [0x07, 0x06, 0x36, 0x6E, 0x66, 0x66, 0x67, 0x00], // 0x68 h
    [0x0C, 0x00, 0x0E, 0x0C, 0x0C, 0x0C, 0x1E, 0x00], // 0x69 i
    [0x30, 0x00, 0x30, 0x30, 0x30, 0x33, 0x33, 0x1E], // 0x6a j
    [0x07, 0x06, 0x66, 0x36, 0x1E, 0x36, 0x67, 0x00], // 0x6b k
    [0x0E, 0x0C, 0x0C, 0x0C, 0x0C, 0x0C, 0x1E, 0x00], // 0x6c l
    [0x00, 0x00, 0x33, 0x7F, 0x7F, 0x6B, 0x63, 0x00], // 0x6d m
    [0x00, 0x00, 0x1F, 0x33, 0x33, 0x33, 0x33, 0x00], // 0x6e n
    [0x00, 0x00, 0x1E, 0x33, 0x33, 0x33, 0x1E, 0x00], // 0x6f o
    [0x00, 0x00, 0x3B, 0x66, 0x66, 0x3E, 0x06, 0x0F], // 0x70 p
    [0x00, 0x00, 0x6E, 0x33, 0x33, 0x3E, 0x30, 0x78], // 0x71 q
    [0x00, 0x00, 0x3B, 0x6E, 0x66, 0x06, 0x0F, 0x00], // 0x72 r
    [0x00, 0x00, 0x3E, 0x03, 0x1E, 0x30, 0x1F, 0x00], // 0x73 s
    [0x08, 0x0C, 0x3E, 0x0C, 0x0C, 0x2C, 0x18, 0x00], // 0x74 t
    [0x00, 0x00, 0x33, 0x33, 0x33, 0x33, 0x6E, 0x00], // 0x75 u
    [0x00, 0x00, 0x33, 0x33, 0x33, 0x1E, 0x0C, 0x00], // 0x76 v
    [0x00, 0x00, 0x63, 0x6B, 0x7F, 0x7F, 0x36, 0x00], // 0x77 w
    [0x00, 0x00, 0x63, 0x36, 0x1C, 0x36, 0x63, 0x00], // 0x78 x
    [0x00, 0x00, 0x33, 0x33, 0x33, 0x3E, 0x30, 0x1F], // 0x79 y
    [0x00, 0x00, 0x3F, 0x19, 0x0C, 0x26, 0x3F, 0x00], // 0x7a z
    [0x38, 0x0C, 0x0C, 0x07, 0x0C, 0x0C, 0x38, 0x00], // 0x7b {
    [0x18, 0x18, 0x18, 0x00, 0x18, 0x18, 0x18, 0x00], // 0x7c |
    [0x07, 0x0C, 0x0C, 0x38, 0x0C, 0x0C, 0x07, 0x00], // 0x7d }
    [0x6E, 0x3B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // 0x7e ~
];

/// The 8x8 bitmap for `ch`, or the blank cell (space) for anything
/// outside the printable ASCII range.
pub fn glyph(ch: char) -> &'static [u8; 8] {
    let c = ch as usize;
    if (FIRST..=LAST).contains(&c) {
        &FONT[c - FIRST]
    } else {
        &FONT[0]
    }
}

/// Text as this font can actually draw it.
///
/// The bitmap is printable ASCII, and [`glyph`] answers a blank cell for
/// anything else -- so "Ishidó" draws as "Ishid " and reads as a spelling
/// mistake rather than as a missing glyph. The catalogue is full of names
/// like it, and somebody typing a version of their own may well use one
/// too, so the nearest ASCII is substituted instead: accents are dropped,
/// ligatures and sharp s are spelled out, and the typographic quotes and
/// dashes a database picks up become their ASCII equivalents.
///
/// Borrowed and untouched for the ordinary case, which is nearly every
/// string the panel draws.
pub fn renderable(text: &str) -> std::borrow::Cow<'_, str> {
    if text.is_ascii() {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c.is_ascii() {
            true => out.push(c),
            false => out.push_str(fold(c)),
        }
    }
    std::borrow::Cow::Owned(out)
}

/// One non-ASCII character as printable ASCII. Empty for a combining
/// mark, which has already been applied to the letter before it.
pub fn fold(c: char) -> &'static str {
    match c {
        'À'..='Å' | 'à'..='å' | 'Ā' | 'ā' | 'Ă' | 'ă' | 'Ą' | 'ą' => {
            if c.is_uppercase() {
                "A"
            } else {
                "a"
            }
        }
        'Æ' => "AE",
        'æ' => "ae",
        'Ç' | 'ç' | 'Ć' | 'ć' | 'Č' | 'č' => {
            if c.is_uppercase() {
                "C"
            } else {
                "c"
            }
        }
        'Ð' | 'ð' | 'Ď' | 'ď' => {
            if c.is_uppercase() {
                "D"
            } else {
                "d"
            }
        }
        'È'..='Ë' | 'è'..='ë' | 'Ē' | 'ē' | 'Ę' | 'ę' | 'Ě' | 'ě' => {
            if c.is_uppercase() {
                "E"
            } else {
                "e"
            }
        }
        'Ì'..='Ï' | 'ì'..='ï' | 'Ī' | 'ī' => {
            if c.is_uppercase() {
                "I"
            } else {
                "i"
            }
        }
        'Ñ' | 'ñ' | 'Ń' | 'ń' | 'Ň' | 'ň' => {
            if c.is_uppercase() {
                "N"
            } else {
                "n"
            }
        }
        'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' | 'Ō' | 'ō' | 'Ő' | 'ő' => {
            if c.is_uppercase() {
                "O"
            } else {
                "o"
            }
        }
        'Œ' => "OE",
        'œ' => "oe",
        'Ř' | 'ř' => {
            if c.is_uppercase() {
                "R"
            } else {
                "r"
            }
        }
        'Š' | 'š' | 'Ś' | 'ś' | 'Ş' | 'ş' => {
            if c.is_uppercase() {
                "S"
            } else {
                "s"
            }
        }
        'ß' => "ss",
        'Ť' | 'ť' | 'Ţ' | 'ţ' => {
            if c.is_uppercase() {
                "T"
            } else {
                "t"
            }
        }
        'Ù'..='Ü' | 'ù'..='ü' | 'Ū' | 'ū' | 'Ů' | 'ů' | 'Ű' | 'ű' => {
            if c.is_uppercase() {
                "U"
            } else {
                "u"
            }
        }
        'Ý' | 'ý' | 'ÿ' | 'Ÿ' => {
            if c.is_uppercase() {
                "Y"
            } else {
                "y"
            }
        }
        'Ž' | 'ž' | 'Ź' | 'ź' | 'Ż' | 'ż' => {
            if c.is_uppercase() {
                "Z"
            } else {
                "z"
            }
        }
        'Ł' | 'ł' => {
            if c.is_uppercase() {
                "L"
            } else {
                "l"
            }
        }
        // Punctuation a catalogue picks up from wherever it was typed.
        '\u{2018}' | '\u{2019}' | '\u{201B}' | '\u{2032}' => "'",
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{2033}' => "\"",
        '\u{2013}' | '\u{2014}' | '\u{2212}' => "-",
        '\u{2026}' => "...",
        '\u{00D7}' => "x",
        '\u{00A0}' | '\u{202F}' | '\u{2007}' => " ",
        '\u{00B0}' => "o",
        '\u{00A9}' => "(c)",
        '\u{00AE}' => "(R)",
        '\u{2122}' => "(TM)",
        // Combining marks belong to the letter before them, which has
        // already been folded.
        '\u{0300}'..='\u{036F}' => "",
        // Something outside all of it: a visible mark beats a silent gap.
        _ => "?",
    }
}

/// Device-pixel width of `text` rendered at `px` device pixels per font
/// pixel. Each glyph cell is [`GLYPH_W`] font pixels wide (the cell
/// already includes inter-character spacing).
pub fn text_width(text: &str, px: usize) -> usize {
    // Measured as it will be drawn: folding can change the count, and a
    // width that disagreed with the glyphs would misplace everything
    // laid out against it.
    renderable(text).chars().count() * GLYPH_W * px
}

/// Fit a filename label in one row, preserving its title and suffix.
#[cfg(any(feature = "frontend", test))]
pub(in crate::video) fn middle_truncate(text: &str, columns: usize) -> std::borrow::Cow<'_, str> {
    let text = renderable(text);
    if text.len() <= columns {
        return text;
    }
    const DOTS: &str = "...";
    if columns <= DOTS.len() {
        return DOTS[..columns].into();
    }
    let kept = columns - DOTS.len();
    let head = kept / 2;
    let tail = kept - head;
    format!("{}{DOTS}{}", &text[..head], &text[text.len() - tail..]).into()
}

/// Wrap a filename label by character count. Keep a leading label such as
/// "DF0: " with the filename and omit spaces at each line break.
#[cfg(any(feature = "frontend", test))]
pub(in crate::video) fn wrap_filename(text: &str, columns: usize) -> impl Iterator<Item = &str> {
    let columns = columns.max(1);
    let mut text = text.trim_matches(' ');
    let mut first_break = text.split_once(": ").map_or(0, |(_, name)| {
        text.len() - name.trim_start_matches(' ').len()
    });
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let end = match text.char_indices().nth(columns) {
            None => text.len(),
            Some((end, ' ')) => end,
            Some((end, _)) => text[..end]
                .rfind(' ')
                .filter(|&space| space >= first_break)
                .unwrap_or(end),
        };
        let (line, rest) = text.split_at(end);
        first_break = 0;
        text = rest.trim_start_matches(' ');
        Some(line.trim_end_matches(' '))
    })
}

/// Device-pixel height of one text row at `px` device pixels per font
/// pixel.
pub fn text_height(px: usize) -> usize {
    GLYPH_H * px
}

/// Blit `text` into an RGBA8 `frame` of `frame_w` x `frame_h` device
/// pixels, with the top-left of the first glyph at (`x`, `y`). Each font
/// pixel is drawn as a `px`-by-`px` block in `color` (packed 0xAABBGGRR,
/// i.e. R,G,B,A in memory order). Pixels outside the frame are clipped.
/// Returns the x just past the last glyph.
#[allow(clippy::too_many_arguments)]
pub fn draw_text(
    frame: &mut [u8],
    frame_w: usize,
    frame_h: usize,
    x: usize,
    y: usize,
    text: &str,
    color: u32,
    px: usize,
) -> usize {
    let bytes = color.to_le_bytes();
    let mut cursor_x = x;
    // Folded here rather than at every call site, so nothing the panel
    // draws can quietly lose a letter to a glyph this font has not got.
    let text = renderable(text);
    for ch in text.chars() {
        let g = glyph(ch);
        for (row_idx, row) in g.iter().enumerate() {
            for col in 0..GLYPH_W {
                if row & (1 << col) == 0 {
                    continue;
                }
                let bx = cursor_x + col * px;
                let by = y + row_idx * px;
                for dy in 0..px {
                    let fy = by + dy;
                    if fy >= frame_h {
                        break;
                    }
                    for dx in 0..px {
                        let fx = bx + dx;
                        if fx >= frame_w {
                            break;
                        }
                        let off = (fy * frame_w + fx) * 4;
                        frame[off..off + 4].copy_from_slice(&bytes);
                    }
                }
            }
        }
        cursor_x += GLYPH_W * px;
    }
    cursor_x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_range_is_complete() {
        assert_eq!(FONT.len(), 95);
        // Space is blank, 'A' is not.
        assert_eq!(glyph(' '), &[0u8; 8]);
        assert_ne!(glyph('A'), &[0u8; 8]);
        // Out-of-range falls back to the blank cell.
        assert_eq!(glyph('\u{2014}'), &[0u8; 8]);
    }

    #[test]
    fn text_metrics_scale_with_pixel_size() {
        assert_eq!(text_width("AB", 2), 2 * GLYPH_W * 2);
        assert_eq!(text_height(3), GLYPH_H * 3);
    }

    #[test]
    fn text_the_font_cannot_draw_is_folded_rather_than_lost() {
        // The catalogue is full of these -- "Ishido: The Way of Stones" is
        // spelt with an accent -- and an unmapped glyph draws as a blank,
        // so the name read as a spelling mistake.
        assert_eq!(renderable("Ishid\u{f3}"), "Ishido");
        assert_eq!(renderable("Gr\u{fc}\u{df}e"), "Grusse");
        assert_eq!(renderable("Fran\u{e7}ais"), "Francais");
        assert_eq!(renderable("\u{c6}on"), "AEon");
        assert_eq!(renderable("caf\u{e9} \u{2014} bar"), "cafe - bar");
        assert_eq!(renderable("don\u{2019}t"), "don't");
        // Nothing is done to text that needs nothing.
        assert!(matches!(
            renderable("Cannon Fodder 2"),
            std::borrow::Cow::Borrowed(_)
        ));
        // And the width agrees with what is drawn, or everything laid out
        // against it lands in the wrong place.
        assert_eq!(
            text_width("Gr\u{fc}\u{df}e", 1),
            "Grusse".chars().count() * GLYPH_W
        );
        // Something outside the table is visible rather than a gap.
        assert_eq!(renderable("\u{4e2d}"), "?");
    }

    #[test]
    fn floppy_filename_labels_keep_the_suffix_in_one_line() {
        let name = "DF1: Megademo  (1989-01-07)(Jungle Command)(Disk 2 of 3)[a2].adf";
        let clipped = middle_truncate(name, 35);
        assert_eq!(clipped.len(), 35);
        assert!(clipped.starts_with("DF1: Megademo"));
        assert!(clipped.ends_with("3)[a2].adf"));
        assert_eq!(middle_truncate("Disk.adf", 8), "Disk.adf");
    }

    #[test]
    fn floppy_filename_labels_wrap_without_isolating_the_drive_label() {
        let name = format!("DF0: {}.adf", "0123456789".repeat(6));
        let lines: Vec<_> = wrap_filename(&name, 40).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), 40);
        assert_eq!(lines.concat(), name);
    }

    #[test]
    fn floppy_filename_labels_trim_wrap_spaces_and_split_on_character_boundaries() {
        let lines: Vec<_> = wrap_filename("DF1: Alpha  Beta  Gamma.adf", 12).collect();
        assert_eq!(lines, ["DF1: Alpha", "Beta", "Gamma.adf"]);
        let lines: Vec<_> = wrap_filename("D\u{e9}j\u{e0}vu.adf", 4).collect();
        assert_eq!(lines, ["D\u{e9}j\u{e0}", "vu.a", "df"]);
    }

    #[test]
    fn draw_text_sets_and_clips_pixels() {
        let (w, h) = (64usize, 16usize);
        let mut frame = vec![0u8; w * h * 4];
        // 'I' (0x49) has a set pixel; draw at origin, 1px scale.
        draw_text(&mut frame, w, h, 0, 0, "I", 0xFFFFFFFF, 1);
        // At least one white pixel was written.
        assert!(frame.chunks_exact(4).any(|p| p == [0xFF, 0xFF, 0xFF, 0xFF]));
        // Drawing partly off the right edge must not panic.
        draw_text(&mut frame, w, h, w - 2, 0, "WIDE", 0xFFFFFFFF, 2);
    }
}
