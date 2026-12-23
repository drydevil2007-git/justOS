//! Tastiera su schermo: a keyboard drawn on the screen, as Windows has it,
//! for those who cannot use a real one (or have none: a tablet). It floats
//! over every window and never takes the focus, so what it types goes to
//! the window in front, the Linux and Windows programs' too.
//!
//! The keys follow the system's layout (Italian or US). Maiusc and Alt Gr
//! hold for one key, Bloc Maiusc until it is pressed again; Ctrl and Alt
//! for one key too, so Ctrl and then C copies. A key held down repeats.

use crate::dev::input::{self, Key, KeyEvent};
use crate::dev::keymap::Layout;
use crate::gui::gfx::{blend, Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui::{self, Anim};
use crate::gui::wm::{Action, App};
use alloc::string::String;

/// The width of a row, in tenths of a key.
const ROW: i32 = 150;
const GAP: i32 = 6;
const PAD: i32 = 12;
/// A key held this long starts repeating, one every tenth of a second.
const REPEAT_AFTER: u64 = 450;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum K {
    /// A key that types: its character, with Maiusc, with Alt Gr (0: none).
    Ch(char, char, char),
    Back,
    Tab,
    Enter,
    Shift,
    Caps,
    Ctrl,
    Alt,
    AltGr,
    Space,
    Esc,
    Del,
    Left,
    Right,
    Up,
    Down,
}

/// A row: each key and its width in tenths.
type Row = &'static [(K, i32)];

const fn c(a: char, b: char) -> (K, i32) {
    (K::Ch(a, b, '\0'), 10)
}

const fn g(a: char, b: char, alt: char) -> (K, i32) {
    (K::Ch(a, b, alt), 10)
}

const BOTTOM: Row = &[
    (K::Ctrl, 14),
    (K::Alt, 14),
    (K::Space, 64),
    (K::AltGr, 14),
    (K::Left, 11),
    (K::Up, 11),
    (K::Down, 11),
    (K::Right, 11),
];

const IT: [Row; 5] = [
    &[
        (K::Esc, 10),
        c('\\', '|'),
        c('1', '!'),
        c('2', '"'),
        c('3', '£'),
        c('4', '$'),
        g('5', '%', '€'),
        c('6', '&'),
        c('7', '/'),
        c('8', '('),
        c('9', ')'),
        c('0', '='),
        g('\'', '?', '`'),
        (K::Back, 20),
    ],
    &[
        (K::Tab, 15),
        c('q', 'Q'),
        c('w', 'W'),
        g('e', 'E', '€'),
        c('r', 'R'),
        c('t', 'T'),
        c('y', 'Y'),
        c('u', 'U'),
        c('i', 'I'),
        c('o', 'O'),
        c('p', 'P'),
        g('è', 'é', '['),
        g('+', '*', ']'),
        (K::Del, 15),
    ],
    &[
        (K::Caps, 18),
        c('a', 'A'),
        c('s', 'S'),
        c('d', 'D'),
        c('f', 'F'),
        c('g', 'G'),
        c('h', 'H'),
        c('j', 'J'),
        c('k', 'K'),
        c('l', 'L'),
        g('ò', 'ç', '@'),
        g('à', '°', '#'),
        g('ù', '§', '~'),
        (K::Enter, 12),
    ],
    &[
        (K::Shift, 18),
        g('<', '>', '{'),
        c('z', 'Z'),
        c('x', 'X'),
        c('c', 'C'),
        c('v', 'V'),
        c('b', 'B'),
        c('n', 'N'),
        c('m', 'M'),
        g(',', ';', '}'),
        c('.', ':'),
        c('-', '_'),
        (K::Shift, 22),
    ],
    BOTTOM,
];

const US: [Row; 5] = [
    &[
        (K::Esc, 10),
        c('`', '~'),
        c('1', '!'),
        c('2', '@'),
        c('3', '#'),
        c('4', '$'),
        c('5', '%'),
        c('6', '^'),
        c('7', '&'),
        c('8', '*'),
        c('9', '('),
        c('0', ')'),
        c('-', '_'),
        (K::Back, 20),
    ],
    &[
        (K::Tab, 15),
        c('q', 'Q'),
        c('w', 'W'),
        g('e', 'E', '€'),
        c('r', 'R'),
        c('t', 'T'),
        c('y', 'Y'),
        c('u', 'U'),
        c('i', 'I'),
        c('o', 'O'),
        c('p', 'P'),
        c('[', '{'),
        c(']', '}'),
        (K::Del, 15),
    ],
    &[
        (K::Caps, 18),
        c('a', 'A'),
        c('s', 'S'),
        c('d', 'D'),
        c('f', 'F'),
        c('g', 'G'),
        c('h', 'H'),
        c('j', 'J'),
        c('k', 'K'),
        c('l', 'L'),
        c(';', ':'),
        c('\'', '"'),
        c('=', '+'),
        (K::Enter, 12),
    ],
    &[
        (K::Shift, 18),
        c('\\', '|'),
        c('z', 'Z'),
        c('x', 'X'),
        c('c', 'C'),
        c('v', 'V'),
        c('b', 'B'),
        c('n', 'N'),
        c('m', 'M'),
        c(',', '<'),
        c('.', '>'),
        c('/', '?'),
        (K::Shift, 22),
    ],
    BOTTOM,
];

pub struct Osk {
    us: bool,
    shift: bool,
    caps: bool,
    ctrl: bool,
    alt: bool,
    altgr: bool,
    hot: Option<(usize, usize)>,
    /// The key pressed and when (for the repeat), while the button is down.
    held: Option<((usize, usize), u64)>,
    flash: Option<((usize, usize), Anim)>,
    area: Rect,
}

impl Osk {
    pub fn new() -> Osk {
        Osk {
            us: input::layout() != Layout::It,
            shift: false,
            caps: false,
            ctrl: false,
            alt: false,
            altgr: false,
            hot: None,
            held: None,
            flash: None,
            area: Rect::EMPTY,
        }
    }

    fn rows(&self) -> &'static [Row; 5] {
        if self.us {
            &US
        } else {
            &IT
        }
    }

    /// Where key `col` of row `row` is.
    fn key_rect(&self, area: Rect, row: usize, col: usize) -> Rect {
        let inner = Rect::new(area.x + PAD, area.y + PAD, area.w - 2 * PAD, area.h - 2 * PAD);
        let h = (inner.h - 4 * GAP) / 5;
        let keys = self.rows()[row];
        let n = keys.len() as i32;
        // Tenths of a key to units, the gaps taken out first.
        let room = inner.w - (n - 1) * GAP;
        let before: i32 = keys[..col].iter().map(|k| k.1).sum();
        let x0 = inner.x + before * room / ROW + col as i32 * GAP;
        let x1 = inner.x + (before + keys[col].1) * room / ROW + col as i32 * GAP;
        let x1 = if col + 1 == keys.len() { inner.right() } else { x1 };
        Rect::new(x0, inner.y + row as i32 * (h + GAP), x1 - x0, h)
    }

    fn key_at(&self, area: Rect, x: i32, y: i32) -> Option<(usize, usize)> {
        for (r, row) in self.rows().iter().enumerate() {
            for col in 0..row.len() {
                if self.key_rect(area, r, col).contains(x, y) {
                    return Some((r, col));
                }
            }
        }
        None
    }

    /// Does Maiusc apply to letters (Maiusc and Bloc Maiusc cancel out)?
    fn upper(&self) -> bool {
        self.shift != self.caps
    }

    /// What a typing key writes now.
    fn char_of(&self, k: K) -> Option<char> {
        let K::Ch(a, b, alt) = k else { return None };
        if self.altgr && alt != '\0' {
            return Some(alt);
        }
        // Bloc Maiusc is for letters only.
        let shifted = if a.is_alphabetic() { self.upper() } else { self.shift };
        Some(if shifted { b } else { a })
    }

    fn label(&self, k: K) -> Option<String> {
        Some(match k {
            K::Ch(..) => self.char_of(k).map(String::from)?,
            K::Esc => String::from("Esc"),
            K::Del => String::from("Canc"),
            K::Ctrl => String::from("Ctrl"),
            K::Alt => String::from("Alt"),
            K::AltGr => String::from("Alt Gr"),
            _ => return None,
        })
    }

    fn icon(k: K) -> Option<&'static str> {
        Some(match k {
            K::Back => "delete",
            K::Tab => "arrow-right-to-line",
            K::Enter => "corner-down-left",
            K::Shift => "arrow-big-up",
            K::Caps => "arrow-big-up-dash",
            K::Left => "arrow-left",
            K::Right => "arrow-right",
            K::Up => "arrow-up",
            K::Down => "arrow-down",
            _ => return None,
        })
    }

    fn on(&self, k: K) -> bool {
        match k {
            K::Shift => self.shift,
            K::Caps => self.caps,
            K::Ctrl => self.ctrl,
            K::Alt => self.alt,
            K::AltGr => self.altgr,
            _ => false,
        }
    }

    /// Sends a key to the window in front, with the modifiers held, which
    /// then let go (Bloc Maiusc stays).
    fn send(&mut self, key: Key, shift: bool) {
        input::inject(KeyEvent { key, ctrl: self.ctrl, alt: self.alt, shift });
        self.shift = false;
        self.ctrl = false;
        self.alt = false;
        self.altgr = false;
    }

    /// The key at (`row`, `col`) pressed (or repeating).
    fn hit(&mut self, at: (usize, usize)) {
        let k = self.rows()[at.0][at.1].0;
        let key = match k {
            K::Shift => {
                self.shift = !self.shift;
                return;
            }
            K::Caps => {
                self.caps = !self.caps;
                return;
            }
            K::Ctrl => {
                self.ctrl = !self.ctrl;
                return;
            }
            K::Alt => {
                self.alt = !self.alt;
                return;
            }
            K::AltGr => {
                self.altgr = !self.altgr;
                return;
            }
            K::Ch(..) => {
                let Some(ch) = self.char_of(k) else { return };
                // With Ctrl or Alt, the letter itself: Ctrl+C, not Ctrl+c.
                let ch = if self.ctrl || self.alt { ch.to_lowercase().next().unwrap_or(ch) } else { ch };
                let shift = self.shift || (ch.is_alphabetic() && ch.is_uppercase());
                return self.send(Key::Char(ch), shift);
            }
            K::Space => Key::Char(' '),
            K::Back => Key::Backspace,
            K::Tab => Key::Tab,
            K::Enter => Key::Enter,
            K::Esc => Key::Escape,
            K::Del => Key::Delete,
            K::Left => Key::Left,
            K::Right => Key::Right,
            K::Up => Key::Up,
            K::Down => Key::Down,
        };
        let shift = self.shift;
        self.send(key, shift);
    }
}

impl App for Osk {
    fn title(&self) -> String {
        String::from("Tastiera su schermo")
    }

    fn icon(&self) -> &str {
        "keyboard"
    }

    fn kind(&self) -> &'static str {
        "osk"
    }

    fn size(&self) -> (i32, i32) {
        (900, 320)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn floating(&self) -> bool {
        true
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        self.area = area;
        let kit = ui::kit();
        let light = ui::is_light();
        let rows = self.rows();
        // Big keys on a big keyboard.
        let font = if area.h >= 300 && area.w >= 820 { Font::Strong20 } else { Font::Strong16 };
        let small = Font::Strong15;
        for (r, row) in rows.iter().enumerate() {
            for (col, &(k, _)) in row.iter().enumerate() {
                let rect = self.key_rect(area, r, col);
                let typing = matches!(k, K::Ch(..) | K::Space);
                let on = self.on(k);
                let (mut bg, fg) = match (on, typing, light) {
                    (true, _, _) => (ui::accent(), ui::ink()),
                    (false, true, false) => (0xFF3C_3C43, 0xFFFF_FFFF),
                    (false, true, true) => (0xFFFF_FFFF, 0xFF1D_1D1F),
                    (false, false, false) => (0xFF26_262C, 0xFFE6_E6EA),
                    (false, false, true) => (0xFFD9_D9DE, 0xFF1D_1D1F),
                };
                if self.hot == Some((r, col)) {
                    bg = blend(bg, if light { 0xFF80_8088 } else { 0xFFFF_FFFF }, 36);
                }
                if let Some((at, a)) = &self.flash {
                    if *at == (r, col) {
                        bg = blend(bg, ui::accent(), 150 - a.t() * 150 / 1000);
                    }
                }
                c.fill_round(rect, 10, bg);
                let (cx, cy) = (rect.x + rect.w / 2, rect.y + rect.h / 2);
                if let Some(icon) = Self::icon(k) {
                    // Bloc Maiusc on: its arrow filled.
                    kit.icon_mid(c, icon, 20, cx, cy, fg);
                } else if let Some(label) = self.label(k) {
                    let f = if label.chars().count() > 1 { small } else { font };
                    let (lh, _) = text::metrics(f);
                    text::draw_centered(c, f, cx, cy - lh / 2, &label, fg);
                    // The character with Alt Gr, small in the corner.
                    if let K::Ch(_, _, alt) = k {
                        if alt != '\0' && !self.altgr {
                            let mut s = String::new();
                            s.push(alt);
                            text::draw_right(c, Font::Small, rect.right() - 7, rect.bottom() - 18, &s, blend(fg, bg, 120));
                        }
                    }
                } else if k == K::Space {
                    let name = if self.us { "English (US)" } else { "Italiano" };
                    kit.text_mid(c, Font::Small, cx - text::width(Font::Small, name) / 2, cy, name, blend(fg, bg, 110));
                }
            }
        }
    }

    fn press(&mut self, x: i32, y: i32, _double: bool, area: Rect) -> Action {
        let Some(at) = self.key_at(area, area.x + x, area.y + y) else { return Action::None };
        self.hit(at);
        self.flash = Some((at, Anim::new(220)));
        self.held = Some((at, crate::time::uptime_ms()));
        Action::Redraw
    }

    fn release(&mut self, _area: Rect) -> Action {
        self.held = None;
        Action::None
    }

    fn drag(&mut self, x: i32, y: i32, area: Rect) -> bool {
        // Sliding off the key stops its repeat.
        if let Some((at, _)) = self.held {
            if self.key_at(area, area.x + x, area.y + y) != Some(at) {
                self.held = None;
            }
        }
        false
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let h = at.and_then(|(x, y)| self.key_at(area, area.x + x, area.y + y));
        let changed = h != self.hot;
        self.hot = h;
        changed
    }

    fn tick(&mut self) -> bool {
        let Some((at, since)) = self.held else { return false };
        let k = self.rows()[at.0][at.1].0;
        // The modifiers do not repeat.
        if matches!(k, K::Shift | K::Caps | K::Ctrl | K::Alt | K::AltGr) {
            return false;
        }
        if crate::time::uptime_ms().saturating_sub(since) >= REPEAT_AFTER {
            self.hit(at);
            self.flash = Some((at, Anim::new(120)));
            return true;
        }
        false
    }

    fn animating(&self) -> bool {
        self.flash.as_ref().is_some_and(|(_, a)| !a.done())
    }

    fn frame(&mut self) -> bool {
        if self.flash.as_ref().is_some_and(|(_, a)| a.done()) {
            self.flash = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_is_as_wide_as_the_others() {
        for rows in [&IT, &US] {
            for row in rows.iter() {
                assert_eq!(row.iter().map(|k| k.1).sum::<i32>(), ROW);
            }
        }
    }
}
