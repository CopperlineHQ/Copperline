// SPDX-License-Identifier: GPL-3.0-or-later

//! A Christmas visitor in the free space between the drives and keyboard.
//! Only the window clock advances him. The bar caches the same pose until
//! the next step, including when a guest is running in warp.

use super::{
    bar_layout, rgba, status_bar_top, ui::Canvas, BarLayout, MediaBar, Rect, CCP_X, KBD_TOGGLE_X,
};
use std::time::{Duration, Instant};

const STEP: Duration = Duration::from_millis(60);
const INTERVAL: Duration = Duration::from_secs(180);
const WIDTH: i32 = 25; // Elf plus parcel, in double-sized pixels.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Delivery,
    Snowman,
    Umbrella,
}

#[derive(PartialEq, Eq)]
enum Mode {
    Seasonal,
    Preview,
    Off,
}

pub(super) struct Elf {
    mode: Mode,
    due: Option<Instant>,
    act: Act,
    pub(super) frame: Option<Frame>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Frame {
    gap: Rect,
    act: Act,
    tick: i32,
    spin: u8,
}

fn festive(stamp: &str) -> bool {
    // timestamp::compact_now is the host's local YYYYMMDDHHmmSS.
    stamp.get(4..6) == Some("12") || stamp.get(4..8) == Some("0101")
}

fn gap(layout: &BarLayout, connected: bool) -> Option<Rect> {
    let x = layout
        .drive_eject
        .iter()
        .flatten()
        .chain(&layout.cd_eject)
        .map(|r| r.x + r.w)
        .max()
        .unwrap_or(super::MEDIA_CLUSTER_X)
        + 2;
    let end = if connected { CCP_X } else { KBD_TOGGLE_X };
    let w = end.saturating_sub(x + 2);
    (w >= WIDTH as usize * 2).then_some(Rect {
        x,
        y: status_bar_top() + 2,
        w,
        h: 40,
    })
}

impl Elf {
    pub(super) fn new() -> Self {
        let mode = match crate::envcfg::var("COPPERLINE_XMAS").as_deref() {
            Some("1") => Mode::Preview,
            Some("0") => Mode::Off,
            _ => Mode::Seasonal,
        };
        Self {
            mode,
            due: None,
            act: Act::Delivery,
            frame: None,
        }
    }

    /// The running window already polls. Never wake a sleeping window or
    /// rebuild the bar's meshes for an unchanged pose.
    pub(super) fn update(
        &mut self,
        now: Instant,
        visible: bool,
        media: &MediaBar,
        connected: bool,
    ) -> bool {
        if !visible || self.mode == Mode::Off {
            return self.frame.take().is_some();
        }
        let preview = self.mode == Mode::Preview;
        let due = *self
            .due
            .get_or_insert_with(|| now + Duration::from_secs(if preview { 1 } else { 15 }));
        if now < due {
            return false;
        }
        // Check the calendar once per visit, even across midnight.
        if self.frame.is_none() && !preview && !festive(&crate::timestamp::compact_now()) {
            self.due = Some(now + INTERVAL);
            return false;
        }

        let previous = self.frame;
        self.frame = gap(&bar_layout(media), connected).and_then(|gap| {
            let mut frame = Frame {
                gap,
                act: self.act,
                tick: 0,
                spin: 0,
            };
            if let Some(last) = previous {
                // A click holds the walk in place for one somersault.
                frame.tick = last.tick + i32::from(last.spin == 0);
                frame.spin = last.spin.saturating_sub(1);
            }
            if frame.finished() {
                self.act = match self.act {
                    Act::Delivery => Act::Snowman,
                    Act::Snowman => Act::Umbrella,
                    Act::Umbrella => Act::Delivery,
                };
                None
            } else {
                Some(frame)
            }
        });
        self.due = Some(if self.frame.is_some() {
            // Keep the beat across redraws without catching up after sleep.
            (due + STEP).max(now)
        } else if preview {
            now + Duration::from_secs(2)
        } else {
            now + INTERVAL
        });
        self.frame != previous
    }

    pub(super) fn click(&mut self, pos: (i32, i32)) {
        if let Some(frame) = self.frame.as_mut().filter(|f| f.spin == 0 && f.hit(pos)) {
            frame.spin = 16;
        }
    }
}

impl Frame {
    /// Walk one sprite pixel per step. The parcel leads as the elf
    /// emerges from behind the last drive and stops halfway across.
    fn centre(self) -> i32 {
        (self.gap.w as i32 / 2 + WIDTH) / 2
    }

    fn pause(self) -> i32 {
        match self.act {
            Act::Delivery => 24,
            Act::Snowman => 42,
            Act::Umbrella => 58,
        }
    }

    fn finished(self) -> bool {
        if self.act == Act::Umbrella {
            self.tick >= self.centre() + self.pause()
        } else {
            self.tick >= self.gap.w as i32 / 2 + WIDTH + self.pause()
        }
    }

    fn position(self) -> (i32, i32) {
        let t = self.tick - self.centre();
        let x = self.tick - t.clamp(0, self.pause()) - WIDTH;
        if self.act == Act::Umbrella {
            // Skid to a stop, then drift down out of the bar.
            let slide = t.clamp(0, 5);
            let sway = [0, 1, 2, 1, 0, -1, -2, -1][((t - 5).max(0) / 3 % 8) as usize];
            let fall = (t - 5).clamp(0, 9) + (t - 18).max(0) / 2;
            (x + slide + sway, fall)
        } else {
            (x, 0)
        }
    }

    fn hit(self, pos: (i32, i32)) -> bool {
        let (x, y) = self.position();
        let dx = pos.0 - self.gap.x as i32 - x * 2;
        let dy = pos.1 - self.gap.y as i32 - y * 2;
        let width = if self.act == Act::Delivery { WIDTH } else { 15 };
        let canopy =
            self.act == Act::Umbrella && y > 0 && (-6..36).contains(&dx) && (-18..0).contains(&dy);
        self.gap.contains(pos)
            && (canopy || ((0..width * 2).contains(&dx) && (0..40).contains(&dy)))
    }

    pub(super) fn draw(self, canvas: &mut dyn Canvas, layout: &BarLayout, connected: bool) {
        // A panel, drive or debugger may have appeared between the window
        // requesting a redraw and actually painting it.
        if gap(layout, connected) != Some(self.gap) {
            return;
        }
        let (x, y) = self.position();
        let t = self.tick - self.centre();
        let walking = t < 0 || t >= self.pause();
        let step = if walking { self.tick / 2 % 4 } else { 0 };
        let bob = step % 2;
        let duck = match self.act {
            Act::Delivery if matches!(t, 3..=5 | 16..=18) => 2,
            Act::Snowman if matches!(t, 3..=5 | 12..=14 | 21..=23) => 3,
            _ => 0,
        };
        // All coordinates from here on are in the sprite's own pixels,
        // relative to the gap. Clip before converting to canvas coordinates.
        let mut paint = |left: i32, top: i32, rows: &[&str], turn: u8| {
            for (row, line) in rows.iter().enumerate() {
                for (col, ink) in line.bytes().enumerate() {
                    if ink == b'.' {
                        continue;
                    }
                    let (mut px, mut py) = (left + col as i32, top + row as i32);
                    for _ in 0..turn {
                        (px, py) = (x + 7 - (py - y - 9), y + 9 + (px - x - 7));
                    }
                    if (0..self.gap.w as i32 / 2).contains(&px)
                        && (0..self.gap.h as i32 / 2).contains(&py)
                    {
                        canvas.fill(
                            Rect {
                                x: self.gap.x + px as usize * 2,
                                y: self.gap.y + py as usize * 2,
                                w: 2,
                                h: 2,
                            },
                            colour(ink),
                        );
                    }
                }
            }
        };

        // Rotate only the elf, leaving the props where they were.
        let turn = match self.spin {
            11..=13 => 1,
            7..=10 => 2,
            4..=6 => 3,
            _ => 0,
        };
        let mut body = |x, y, rows: &[&str]| paint(x, y, rows, turn);
        let head = y + bob + duck;
        let slide = self.act == Act::Umbrella && (0..=6).contains(&t);
        if slide {
            body(
                x + 1,
                y + 16,
                &[
                    "...WW...WWRR.HO",
                    "..RR......HOOO.",
                    ".HH.O..........",
                    ".HOOO..........",
                ],
            );
        } else {
            body(x + 1, y + 16, BOOTS[step as usize]);
        }
        body(x + 2, head + 10, COAT);
        body(x + 1, head + 5, FACE);
        body(x + 2, head, HAT);
        body(x, head + 3 - bob, &[".WW", "WWW", ".ww"]);
        if slide {
            body(x, head + 10, &["PPW...", "sPWggG", "...GGG"]);
        } else if self.act == Act::Snowman && t < 24 {
            body(
                x + 9,
                head + 12 - i32::from(duck > 0) * 2,
                &["gggWPP", "GGGwPs"],
            );
        } else if self.act != Act::Delivery {
            body(x + 7 - step, head + 12, &["ggW", "GWP", ".PP"]);
        }
        let mut stamp = |x, y, rows: &[&str]| paint(x, y, rows, 0);
        match self.act {
            Act::Delivery => {
                let lift = match t {
                    6..=15 => [1, 3, 5, 6, 6, 6, 6, 5, 3, 1][(t - 6) as usize],
                    _ => 0,
                };
                stamp(x + 13, 6 - bob - lift, FLOPPY);
                if turn == 0 {
                    stamp(x + 10, head + 11, &["ggWPP", "GGwPs"]);
                }
            }
            Act::Snowman => {
                let snow = x.min(self.centre() - WIDTH) + 15;
                let melt = (t - self.pause() - 6).max(0);
                stamp(snow, 13 + melt, SNOWBALL);
                if t >= 6 {
                    stamp(
                        snow + 1,
                        9 + melt,
                        &["..WWWW..", ".WWWWWW.", "WWWWWWww", "wWWWWwww", ".wwwwww."],
                    );
                }
                if t >= 15 {
                    stamp(snow - 1, 4 + melt, SNOW_HEAD);
                }
                if t >= 24 {
                    stamp(
                        snow + 1,
                        1 + melt,
                        &["..bbbb..", "..bKKK..", "..RRRR..", "bbbbbbbb"],
                    );
                }
            }
            Act::Umbrella if t >= -9 => {
                stamp(self.centre() - WIDTH + 4, 19, &["bbBWWbbBWbbbWWbb"]);
                if t >= 5 {
                    stamp(x - 3, y - 9, BROLLY);
                    stamp(x + 7, y - 3, &["www", "..www", "....www"]);
                    stamp(x + 13, y, &["w"; 12]);
                    stamp(x + 9, y + 11, &["gggWPP", "GGGwPs"]);
                }
            }
            _ => {}
        }
        if self.spin > 0 {
            let spread = (i32::from(self.spin) - 8).abs();
            stamp(x - 3 + spread, y + 7 - spread, STAR);
            stamp(x + 12 - spread, y + 5 + spread, STAR);
        }
    }
}

fn colour(ink: u8) -> u32 {
    match ink {
        b'K' => rgba(20, 15, 32),
        b'W' => rgba(255, 255, 240),
        b'w' => rgba(164, 203, 225),
        b'R' => rgba(241, 48, 54),
        b'r' => rgba(159, 21, 54),
        b'Y' => rgba(255, 211, 61),
        b'O' => rgba(235, 111, 28),
        b'H' => rgba(135, 55, 27),
        b'P' => rgba(255, 211, 155),
        b's' => rgba(235, 139, 100),
        b'g' => rgba(109, 225, 84),
        b'G' => rgba(30, 147, 86),
        b'd' => rgba(12, 93, 71),
        b'B' => rgba(77, 166, 255),
        b'b' => rgba(49, 88, 187),
        _ => unreachable!("unknown sprite colour"),
    }
}

const HAT: &[&str] = &[
    "...RRRR....",
    ".RRRRRRR...",
    "RRrrRRRRR..",
    "r..rRRRRRR.",
    "..WWWWWWWWW",
    "..wwWWWWWWw",
];
const FACE: &[&str] = &[
    "...OOOOOOO..",
    "...HOOOOPP..",
    "PP.HOOPPPKP.",
    ".PsPOsPPPKPP",
    "..ssHPPsPPPs",
    "...HHsPPPKP.",
    "......sPPP..",
];
const COAT: &[&str] = &[
    "....WWWW..",
    "...gggWWg.",
    "..gggGgggG",
    ".dGggGggYG",
    ".dKKKKYYKK",
    "dGGGGGgggG",
    "d..GG..G.G",
];
const BOOTS: [&[&str]; 4] = [
    &[
        "..WW...WW...",
        "..RR...RR...",
        "..HH.O.HH..O",
        "..HOOO.HOOOO",
    ],
    &[
        "..WW...WW...",
        "..RR...RR...",
        ".HH...O.HH.O",
        ".HOOO...HOOO",
    ],
    &[
        "..WW...WW...",
        ".RR.....RR..",
        "HH.O.....HHO",
        "HOOO.....HOO",
    ],
    &[
        "...WW.WW....",
        "....RRRR....",
        "....HHHH.O..",
        "....HOOOOO..",
    ],
];
const FLOPPY: &[&str] = &[
    "...RR..RR...",
    "..RrRYYRrR..",
    "BBBBrRRrBBB.",
    "BbwwRRwKKwbb",
    "BbwwRRwKKwbb",
    "BbwwRRwwwwbb",
    "BbbbRRbbbbbb",
    "RRRRYYRRRRRR",
    "rrrrRRrrrrrr",
    "BbWWRRWWWWbb",
    "BbwwRRwwwwbb",
    "BbWWRRWWWWbb",
    "BbWWRRWWWWbb",
    "bbbbbbbbbbbb",
];
const SNOWBALL: &[&str] = &[
    "..WWWWWW..",
    ".WWWWWWWW.",
    "WWWWWWWWWw",
    "WWWWWWWWww",
    "wWWWWWWwww",
    ".wwwwwwww.",
    "..wwwwww..",
];
const SNOW_HEAD: &[&str] = &[
    "....WWWW..",
    "...WKWKWW.",
    ".OOOWWWWw.",
    "...WKWKWw.",
    "....wKw...",
    "...RRRRRR.",
    ".......rR.",
    ".......RR.",
];
const BROLLY: &[&str] = &[
    "..........Y..........",
    "......RRRWWWRRR......",
    "....RRRRWWWWWRRRR....",
    "..RRRRRWWWWWWWRRRRR..",
    ".RRRRRRWWWWWWWRRRRRR.",
    "RrrrrrRwwwwwwwRrrrrrR",
    "r.....r...w...r.....r",
];
const STAR: &[&str] = &["..Y..", "..W..", "YWWWY", "..W..", "..Y.."];

#[cfg(test)]
mod tests {
    use super::super::{
        draw_status_bar_into,
        tests::{media, view},
        texture_height, texture_width, STATUS_BAR_HEIGHT,
    };
    use super::*;

    #[test]
    fn local_calendar_includes_new_years_day() {
        assert!(!festive("20261130235959"));
        assert!(festive("20261201000000"));
        assert!(festive("20261231235959"));
        assert!(festive("20270101235959"));
        assert!(!festive("20270102000000"));
    }

    #[test]
    fn media_and_control_tag_have_priority() {
        for drives in 0..=4 {
            for cd in [None, Some(false)] {
                let layout = bar_layout(&media(drives, cd));
                for connected in [false, true] {
                    let room = gap(&layout, connected);
                    let crowded = (drives >= 2 && (connected || cd.is_some()))
                        || (drives == 1 && connected && cd.is_some());
                    assert_eq!(room.is_none(), crowded);
                    if let Some(r) = room {
                        assert!(r.x + r.w <= if connected { CCP_X } else { KBD_TOGGLE_X });
                        for button in layout.drive_eject.iter().flatten().chain(&layout.cd_eject) {
                            assert!(button.x + button.w <= r.x);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn click_holds_the_walk_for_one_spin_and_hiding_clears_it() {
        let mut elf = Elf {
            mode: Mode::Preview,
            ..Elf::new()
        };
        let media = media(1, None);
        let mut now = Instant::now();
        assert!(!elf.update(now, true, &media, false));
        now += Duration::from_secs(1);
        for _ in 0..40 {
            assert!(elf.update(now, true, &media, false));
            assert!(!elf.update(now, true, &media, false));
            now += STEP;
        }
        let f = elf.frame.unwrap();
        elf.click((0, 0));
        assert_eq!(elf.frame, Some(f));
        elf.click((
            f.gap.x as i32 + 2 * f.position().0 + 14,
            f.gap.y as i32 + 12,
        ));
        for _ in 0..16 {
            assert!(elf.update(now, true, &media, false));
            assert_eq!(elf.frame.unwrap().tick, f.tick);
            now += STEP;
        }
        assert!(elf.update(now, true, &media, false));
        assert_eq!(elf.frame.unwrap().tick, f.tick + 1);
        assert!(elf.update(now, false, &media, false));
        assert!(elf.frame.is_none());
        assert!(!elf.update(now + INTERVAL, false, &media, false));
    }

    #[test]
    fn all_three_visits_draw_only_in_the_gap() {
        let mut v = view(Default::default(), true, false);
        // Two drives leave just enough room for the full parcel.
        v.media = media(2, None);
        let mut elf = Elf {
            mode: Mode::Preview,
            ..Elf::new()
        };
        let mut now = Instant::now();
        elf.update(now, true, &v.media, false);
        let w = texture_width(1);
        let mut plain = vec![0; w * texture_height(1) * 4];
        draw_status_bar_into(&mut plain, &v, 1);
        let mut drawn = plain.clone();
        for act in [Act::Delivery, Act::Snowman, Act::Umbrella] {
            now = elf.due.unwrap();
            let mut visible = false;
            while elf.update(now, true, &v.media, false) {
                let Some(f) = elf.frame else { break };
                assert_eq!(f.act, act);
                v.elf = Some(f);
                draw_status_bar_into(&mut drawn, &v, 1);
                let r = f.gap;
                for y in (r.y - 2)..(r.y - 2 + STATUS_BAR_HEIGHT) {
                    let row = y * w * 4;
                    let left = row + r.x * 4;
                    let right = left + r.w * 4;
                    assert_eq!(plain[row..left], drawn[row..left]);
                    assert_eq!(plain[right..row + w * 4], drawn[right..row + w * 4]);
                    visible |= plain[left..right] != drawn[left..right];
                }
                now += STEP;
            }
            assert!(visible, "{act:?} never appeared");
            assert!(elf.frame.is_none());
            assert!(!elf.update(now + STEP, true, &v.media, false));
        }
        assert_eq!(elf.act, Act::Delivery);
    }
}
