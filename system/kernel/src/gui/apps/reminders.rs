//! Promemoria: things to do, in lists, with a day they are due and a flag.
//!
//! On the left the smart lists (Oggi, Programmati, Tutti, Contrassegnati,
//! Completati) with how many each, and your lists, with a new one at the
//! bottom. On the right the list: a field to add to it, the things to do
//! (a click on the circle ticks one off), and for the one chosen a strip
//! to give it a day (Oggi, Domani, Tra una settimana), flag it or remove it.
//!
//! - Ctrl+N or N writes a new one, Invio adds it.
//! - Su and Giù choose, Spazio ticks off, F flags, Canc removes.
//! - O, D and W give it today, tomorrow or a week from now; 0 no day.
//! - Ctrl+1..5 the smart lists.
//!
//! Kept in `sys:/home/Promemoria.txt`, one per line ("[x] " in front of
//! the done ones), with the list, the day and the flag after tabs; the
//! lists' names on lines "# lista: ...". Readable anywhere.

use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui::{self, Anim, LineEdit};
use crate::gui::wm::{self, Action, App};
use crate::time;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const FILE: &str = "sys:/home/Promemoria.txt";
const DEFAULT_LIST: &str = "Promemoria";
const SIDEBAR: i32 = 250;
const HEADER: i32 = 70;
const ROW: i32 = 54;
const SMART_H: i32 = 40;
const SMART_STEP: i32 = 43;
const LIST_STEP: i32 = 40;
const STRIP_H: i32 = 60;
const SMART: [(&str, &str, u32); 5] = [
    ("Oggi", "sun", 0xFF60_A5FA),
    ("Programmati", "calendar", 0xFFF8_7171),
    ("Tutti", "inbox", 0xFFA1_A1AA),
    ("Contrassegnati", "flag", 0xFFFB_923C),
    ("Completati", "circle-check", 0xFF4A_DE80),
];
/// Your lists' colours, in turn.
const COLORS: [u32; 6] = [0xFF60_A5FA, 0xFF4A_DE80, 0xFFFB_923C, 0xFFA7_8BFA, 0xFFF8_7171, 0xFFFC_D34D];

type Date = (u64, u64, u64);

struct Item {
    text: String,
    done: bool,
    list: String,
    due: Option<Date>,
    flag: bool,
    /// Ticked a moment ago: it fades before it goes.
    ticked: Option<Anim>,
}

fn today() -> Date {
    let d = time::from_epoch(time::now());
    (d.year, d.month, d.day)
}

fn add_days(d: Date, n: i64) -> Date {
    let t = time::to_epoch(d.0, d.1, d.2, 12, 0, 0) as i64 + n * 86400;
    let d = time::from_epoch(t.max(0) as u64);
    (d.year, d.month, d.day)
}

fn day_number(d: Date) -> i64 {
    (time::to_epoch(d.0, d.1, d.2, 12, 0, 0) / 86400) as i64
}

fn parse_date(s: &str) -> Option<Date> {
    let mut it = s.split('-').filter_map(|p| p.trim().parse::<u64>().ok());
    Some((it.next()?, it.next()?, it.next()?))
}

/// "Oggi", "Domani", "Ieri", "Lunedì 14", "3 gen 2027".
fn day_label(d: Date) -> String {
    const WEEKDAYS: [&str; 7] = ["Lunedì", "Martedì", "Mercoledì", "Giovedì", "Venerdì", "Sabato", "Domenica"];
    const MONTHS: [&str; 12] = ["gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic"];
    let t = today();
    match day_number(d) - day_number(t) {
        0 => String::from("Oggi"),
        1 => String::from("Domani"),
        -1 => String::from("Ieri"),
        2..=6 => {
            let w = time::from_epoch(time::to_epoch(d.0, d.1, d.2, 12, 0, 0)).weekday as usize % 7;
            format!("{} {}", WEEKDAYS[w], d.2)
        }
        _ if d.0 == t.0 => format!("{} {}", d.2, MONTHS[(d.1 as usize + 11) % 12]),
        _ => format!("{} {} {}", d.2, MONTHS[(d.1 as usize + 11) % 12], d.0),
    }
}

fn parse_line(line: &str) -> Option<Item> {
    if line.trim().is_empty() || line.starts_with('#') {
        return None;
    }
    let mut parts = line.split('\t');
    let first = parts.next()?;
    let (done, text) = match first.strip_prefix("[x] ") {
        Some(t) => (true, t),
        None => (false, first),
    };
    let mut it = Item { text: String::from(text.trim()), done, list: String::from(DEFAULT_LIST), due: None, flag: false, ticked: None };
    for p in parts {
        match p.split_once('=') {
            Some(("lista", v)) if !v.trim().is_empty() => it.list = String::from(v.trim()),
            Some(("giorno", v)) => it.due = parse_date(v),
            Some(("contrassegno", v)) => it.flag = v.trim() == "1",
            _ => {}
        }
    }
    Some(it)
}

/// The reminders there are before the user writes any, in the language of
/// the interface.
fn first_items() -> &'static str {
    match justlang::current() {
        justlang::Lang::It => "Prova le app di justOS\nScegli uno sfondo nelle Impostazioni\n[x] Avvia justOS\n",
        justlang::Lang::En => "Try the apps of justOS\nPick a wallpaper in Settings\n[x] Start justOS\n",
        justlang::Lang::De => "Probiere die Apps von justOS aus\nWähle ein Hintergrundbild in den Einstellungen\n[x] justOS starten\n",
    }
}

/// The things still to do, for the desktop's widget.
pub fn open_items() -> Vec<String> {
    let text = fs::abs(FILE).and_then(|p| fs::read_file(&p)).map(|b| String::from(String::from_utf8_lossy(&b)));
    let text = text.unwrap_or_else(|_| String::from(first_items()));
    text.lines().filter_map(parse_line).filter(|i| !i.done).map(|i| i.text).collect()
}

/// What the list on the right is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Smart(usize),
    List(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Smart(usize),
    List(usize),
    NewList,
    Input,
    Row(usize),
    Check(usize),
    Due(usize),
    Flag,
    Remove,
}

pub struct Reminders {
    items: Vec<Item>,
    lists: Vec<String>,
    view: View,
    input: LineEdit,
    typing: bool,
    /// A new list's name, while it is written.
    new_list: Option<LineEdit>,
    /// The row chosen.
    sel: Option<usize>,
    scroll: i32,
    hot: Option<Hot>,
    last: Rect,
}

impl Reminders {
    pub fn new() -> Reminders {
        let text = fs::abs(FILE).and_then(|p| fs::read_file(&p)).map(|b| String::from(String::from_utf8_lossy(&b)));
        let text = text.unwrap_or_else(|_| String::from(first_items()));
        let mut lists = alloc::vec![String::from(DEFAULT_LIST)];
        for l in text.lines() {
            if let Some(name) = l.strip_prefix("# lista: ") {
                let name = name.trim();
                if !name.is_empty() && !lists.iter().any(|n| n == name) {
                    lists.push(String::from(name));
                }
            }
        }
        let items: Vec<Item> = text.lines().filter_map(parse_line).collect();
        for it in &items {
            if !lists.contains(&it.list) {
                lists.push(it.list.clone());
            }
        }
        Reminders {
            items,
            lists,
            view: View::List(0),
            input: LineEdit::new("", 120),
            typing: true,
            new_list: None,
            sel: None,
            scroll: 0,
            hot: None,
            last: Rect::new(0, 0, 900, 600),
        }
    }

    fn save(&self) {
        let mut out = String::new();
        for l in self.lists.iter().skip(1) {
            out.push_str(&format!("# lista: {l}\n"));
        }
        for it in &self.items {
            if it.done {
                out.push_str("[x] ");
            }
            out.push_str(&it.text);
            if it.list != DEFAULT_LIST {
                out.push_str(&format!("\tlista={}", it.list));
            }
            if let Some(d) = it.due {
                out.push_str(&format!("\tgiorno={:04}-{:02}-{:02}", d.0, d.1, d.2));
            }
            if it.flag {
                out.push_str("\tcontrassegno=1");
            }
            out.push('\n');
        }
        if let Ok(p) = fs::abs(FILE) {
            let _ = fs::write_file(&p, out.as_bytes());
        }
    }

    fn list_color(&self, name: &str) -> u32 {
        let i = self.lists.iter().position(|l| l == name).unwrap_or(0);
        COLORS[i % COLORS.len()]
    }

    /// Whether item `it` belongs in view `v` (done ones only in Completati,
    /// or for a moment after they were ticked).
    fn belongs(&self, v: View, it: &Item) -> bool {
        let open = !it.done || it.ticked.is_some();
        let t = day_number(today());
        match v {
            View::Smart(0) => open && it.due.is_some_and(|d| day_number(d) <= t),
            View::Smart(1) => open && it.due.is_some(),
            View::Smart(2) => open,
            View::Smart(3) => open && it.flag,
            View::Smart(_) => it.done,
            View::List(l) => open && self.lists.get(l).is_some_and(|n| *n == it.list),
        }
    }

    fn count(&self, v: View) -> usize {
        self.items.iter().filter(|it| it.ticked.is_none() && self.belongs(v, it)).count()
    }

    /// The rows shown, in order: by day (the ones without at the end) in
    /// Programmati and Oggi, else as written (newest first).
    fn rows(&self) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.items.len()).filter(|&i| self.belongs(self.view, &self.items[i])).collect();
        if matches!(self.view, View::Smart(0 | 1)) {
            v.sort_by_key(|&i| self.items[i].due.map_or(i64::MAX, day_number));
        }
        v
    }

    fn title(&self) -> (String, u32) {
        match self.view {
            View::Smart(s) => (String::from(SMART[s].0), SMART[s].2),
            View::List(l) => (self.lists[l].clone(), COLORS[l % COLORS.len()]),
        }
    }

    fn show(&mut self, v: View) {
        self.view = v;
        self.sel = None;
        self.scroll = 0;
    }

    fn add(&mut self) {
        let t = String::from(self.input.text.trim());
        if t.is_empty() {
            return;
        }
        let (list, due, flag) = match self.view {
            View::List(l) => (self.lists[l].clone(), None, false),
            View::Smart(0) => (String::from(DEFAULT_LIST), Some(today()), false),
            View::Smart(1) => (String::from(DEFAULT_LIST), Some(add_days(today(), 1)), false),
            View::Smart(3) => (String::from(DEFAULT_LIST), None, true),
            View::Smart(_) => (String::from(DEFAULT_LIST), None, false),
        };
        self.items.insert(0, Item { text: t, done: false, list, due, flag, ticked: None });
        self.input.set("");
        if matches!(self.view, View::Smart(4)) {
            self.view = View::List(0);
        }
        self.save();
    }

    fn tick_off(&mut self, i: usize) {
        let it = &mut self.items[i];
        it.done = !it.done;
        it.ticked = if it.done && !matches!(self.view, View::Smart(4)) { Some(Anim::new(800)) } else { None };
        self.save();
    }

    fn chosen(&self) -> Option<usize> {
        self.sel.and_then(|k| self.rows().get(k).copied())
    }

    fn set_due(&mut self, k: usize) {
        let Some(i) = self.chosen() else { return };
        self.items[i].due = match k {
            0 => None,
            1 => Some(today()),
            2 => Some(add_days(today(), 1)),
            _ => Some(add_days(today(), 7)),
        };
        self.save();
    }

    fn remove(&mut self) {
        let Some(i) = self.chosen() else { return };
        self.items.remove(i);
        let n = self.rows().len();
        self.sel = if n == 0 { None } else { self.sel.map(|k| k.min(n - 1)) };
        self.save();
    }

    // ---- Where things are ---------------------------------------------

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    fn smart_rect(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 12, area.y + 14 + i as i32 * SMART_STEP, SIDEBAR - 24, SMART_H)
    }

    fn lists_top(area: Rect) -> i32 {
        area.y + 14 + SMART.len() as i32 * SMART_STEP + 40
    }

    fn list_rect(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 12, Self::lists_top(area) + i as i32 * LIST_STEP, SIDEBAR - 24, LIST_STEP - 3)
    }

    fn new_list_rect(area: Rect) -> Rect {
        Rect::new(area.x + 16, area.bottom() - 16 - 36, SIDEBAR - 32, 36)
    }

    fn input_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 16, m.y + HEADER, m.w - 32, 40)
    }

    fn rows_rect(&self, area: Rect) -> Rect {
        let m = Self::main(area);
        let top = m.y + HEADER + 52;
        let bottom = if self.chosen().is_some() { m.bottom() - STRIP_H - 16 } else { m.bottom() - 12 };
        Rect::new(m.x + 12, top, m.w - 24, bottom - top)
    }

    fn row_rect(&self, area: Rect, k: usize) -> Rect {
        let r = self.rows_rect(area);
        Rect::new(r.x, r.y + k as i32 * ROW - self.scroll, r.w, ROW - 2)
    }

    fn strip(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 12, m.bottom() - 12 - STRIP_H, m.w - 24, STRIP_H)
    }

    /// The strip's parts: the days' segments, the flag and remove.
    fn strip_parts(area: Rect) -> (Rect, Rect, Rect) {
        let s = Self::strip(area);
        let remove = Rect::new(s.right() - 14 - 36, s.y + 12, 36, 36);
        let flag = Rect::new(remove.x - 8 - 36, s.y + 12, 36, 36);
        let days = Rect::new(s.x + 14, s.y + 12, (flag.x - 16 - (s.x + 14)).min(440), 36);
        (days, flag, remove)
    }

    fn max_scroll(&self, area: Rect) -> i32 {
        (self.rows().len() as i32 * ROW - self.rows_rect(area).h).max(0)
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if let Some(i) = (0..SMART.len()).find(|&i| Self::smart_rect(area, i).contains(ax, ay)) {
            return Some(Hot::Smart(i));
        }
        if let Some(i) = (0..self.lists.len())
            .find(|&i| Self::list_rect(area, i).contains(ax, ay) && Self::list_rect(area, i).bottom() < Self::new_list_rect(area).y - 8)
        {
            return Some(Hot::List(i));
        }
        if Self::new_list_rect(area).contains(ax, ay) {
            return Some(Hot::NewList);
        }
        if Self::input_rect(area).contains(ax, ay) && !matches!(self.view, View::Smart(4)) {
            return Some(Hot::Input);
        }
        if self.chosen().is_some() && Self::strip(area).contains(ax, ay) {
            let (days, flag, remove) = Self::strip_parts(area);
            if flag.contains(ax, ay) {
                return Some(Hot::Flag);
            }
            if remove.contains(ax, ay) {
                return Some(Hot::Remove);
            }
            return ui::segments(days, 4).iter().position(|r| r.contains(ax, ay)).map(Hot::Due);
        }
        let rr = self.rows_rect(area);
        if !rr.contains(ax, ay) {
            return None;
        }
        let k = ((ay - rr.y + self.scroll) / ROW) as usize;
        if k >= self.rows().len() {
            return None;
        }
        let r = self.row_rect(area, k);
        if ax < r.x + 44 {
            return Some(Hot::Check(k));
        }
        Some(Hot::Row(k))
    }

    fn reveal(&mut self, area: Rect) {
        let Some(k) = self.sel else { return };
        let h = self.rows_rect(area).h;
        let top = k as i32 * ROW;
        if top < self.scroll {
            self.scroll = top;
        } else if top + ROW > self.scroll + h {
            self.scroll = top + ROW - h;
        }
    }

    // ---- Drawing ------------------------------------------------------

    fn draw_sidebar(&self, c: &mut Canvas, area: Rect, focused: bool) {
        let k = ui::kit();
        for (i, (name, icon, col)) in SMART.iter().enumerate() {
            let r = Self::smart_rect(area, i);
            let on = self.view == View::Smart(i);
            let active = match self.view {
                View::Smart(s) => Some(s),
                _ => None,
            };
            let radii = justkit::group_corners(i, SMART.len(), active, 20, 6, false);
            k.segment(c, r, radii, "", None, on, self.hot == Some(Hot::Smart(i)), false, false);
            ui::nav_badge(c, r, icon, *col);
            k.text_mid(
                c,
                if on { Font::Strong } else { Font::Body },
                r.x + ui::NAV_TEXT,
                r.y + r.h / 2,
                name,
                if on { ui::text() } else { ui::text_dim() },
            );
            let n = self.count(View::Smart(i));
            if i != 4 || n > 0 {
                text::draw_right(
                    c,
                    Font::Strong,
                    r.right() - 14,
                    r.y + r.h / 2 - 9,
                    &format!("{n}"),
                    if on { ui::text() } else { ui::text_dim() },
                );
            }
        }
        let top = Self::lists_top(area);
        k.caps(c, Font::Caps, area.x + 26, top - 16, "Le mie liste", 2, ui::text_faint());
        let limit = Self::new_list_rect(area).y - 8;
        for (i, name) in self.lists.iter().enumerate() {
            let r = Self::list_rect(area, i);
            if r.bottom() > limit {
                break;
            }
            let on = self.view == View::List(i);
            if on {
                c.fill_round(r, r.h / 2, ui::sel());
            } else if self.hot == Some(Hot::List(i)) {
                c.fill_round(r, r.h / 2, ui::hover());
            }
            c.fill_circle(r.x + 22, r.y + r.h / 2, 6, COLORS[i % COLORS.len()]);
            k.text_fit(
                c,
                if on { Font::Strong } else { Font::Body },
                r.x + 40,
                r.y + r.h / 2,
                r.w - 80,
                name,
                if on { ui::text() } else { ui::text_dim() },
            );
            let n = self.count(View::List(i));
            text::draw_right(
                c,
                Font::Small,
                r.right() - 14,
                r.y + r.h / 2 - 8,
                &format!("{n}"),
                if on { ui::text_dim() } else { ui::text_faint() },
            );
        }
        let nb = Self::new_list_rect(area);
        match &self.new_list {
            Some(f) => f.draw(c, nb, "Nome della lista", focused),
            None => ui::button(c, nb, "Nuova lista", false, self.hot == Some(Hot::NewList)),
        }
    }

    fn draw_main(&self, c: &mut Canvas, area: Rect, focused: bool) {
        let k = ui::kit();
        let m = Self::main(area);
        let (title, color) = self.title();
        k.text_fit(c, Font::Strong22, m.x + 22, m.y + 30, m.w - 140, &title, color);
        let n = self.count(self.view);
        let sub = match (self.view, n) {
            (View::Smart(4), 1) => String::from("1 completato"),
            (View::Smart(4), n) => format!("{n} completati"),
            (_, 0) => String::from("Niente da fare"),
            (_, 1) => String::from("1 da fare"),
            (_, n) => format!("{n} da fare"),
        };
        k.text_mid(c, Font::Small, m.x + 22, m.y + 52, &sub, ui::text_dim());
        if !matches!(self.view, View::Smart(4)) {
            let ir = Self::input_rect(area);
            self.input.draw(c, ir, "Nuovo promemoria (Invio per aggiungerlo)", focused && self.typing && self.new_list.is_none());
        }
        let rr = self.rows_rect(area);
        let rows = self.rows();
        if rows.is_empty() {
            let (t, b) = match self.view {
                View::Smart(4) => ("Nessuno completato", "Quello che spunti finisce qui."),
                View::Smart(0) => ("Niente per oggi", "I promemoria con il giorno di oggi (o passato) sono qui."),
                View::Smart(1) => ("Niente in programma", "Dai un giorno a un promemoria: compare qui."),
                View::Smart(3) => ("Nessun contrassegno", "Contrassegna un promemoria con F."),
                _ => ("Niente da fare. Ottimo!", "Scrivi sopra per aggiungere un promemoria."),
            };
            k.empty(c, Rect::new(rr.x + 30, rr.y + 40, rr.w - 60, 160), ui::symbol("list-checks"), t, Some(b));
            return;
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&rr));
        let tday = day_number(today());
        for (n, &i) in rows.iter().enumerate() {
            let r = self.row_rect(area, n);
            if r.bottom() < rr.y || r.y > rr.bottom() {
                continue;
            }
            let it = &self.items[i];
            if self.sel == Some(n) {
                c.fill_round(r, 14, ui::sel());
            } else if matches!(self.hot, Some(Hot::Row(x) | Hot::Check(x)) if x == n) {
                c.fill_round(r, 14, ui::hover());
            }
            let fade = it.ticked.as_ref().map_or(0, |a| a.t());
            let (cx, cy) = (r.x + 24, r.y + r.h / 2);
            let col = self.list_color(&it.list);
            if it.done {
                c.fill_circle(cx, cy, 11, col);
                k.icon_mid(c, "check", 14, cx, cy, ui::WHITE);
            } else {
                let ring = if self.hot == Some(Hot::Check(n)) { col } else { ui::text_faint() };
                c.fill_circle(cx, cy, 11, ring);
                c.fill_circle(cx, cy, 9, ui::well());
            }
            let ink = if it.done { ui::text_dim() } else { ui::text() };
            let ink = if fade > 0 { ((255 - fade * 155 / 1000) << 24) | (ink & 0xFF_FFFF) } else { ink };
            let mut info: Vec<(String, u32)> = Vec::new();
            if let Some(d) = it.due {
                let late = !it.done && day_number(d) < tday;
                info.push((day_label(d), if late { ui::RED } else { ui::text_dim() }));
            }
            if matches!(self.view, View::Smart(_)) {
                info.push((it.list.clone(), ui::text_faint()));
            }
            let tw = r.w - 100;
            let ty = if info.is_empty() { cy } else { cy - 9 };
            let w = k.text_fit(c, Font::Body, r.x + 46, ty, tw, &it.text, ink);
            if it.done {
                c.fill(Rect::new(r.x + 46, ty, w, 1), ink);
            }
            let mut x = r.x + 46;
            for (s, col) in &info {
                let w = k.text_mid(c, Font::Small, x, cy + 11, s, *col);
                x += w + 14;
            }
            if it.flag {
                k.icon_mid(c, "flag", 16, r.right() - 26, cy, SMART[3].2);
            }
            c.fill(Rect::new(r.x + 46, r.bottom() + 1, r.w - 60, 1), ui::line());
        }
        c.set_clip(saved);
        // The chosen one's strip.
        if let Some(i) = self.chosen() {
            let s = Self::strip(area);
            ui::well_pane(c, s, 18);
            let (days, flag, remove) = Self::strip_parts(area);
            let t = today();
            let cur = match self.items[i].due {
                None => 0,
                Some(d) if d == t => 1,
                Some(d) if d == add_days(t, 1) => 2,
                Some(d) if d == add_days(t, 7) => 3,
                Some(_) => usize::MAX,
            };
            let hover = match self.hot {
                Some(Hot::Due(x)) => Some(x),
                _ => None,
            };
            ui::segmented_hover(c, days, &["Nessuno", "Oggi", "Domani", "Tra 7 giorni"], cur, hover);
            if self.items[i].flag {
                c.fill_round(flag, flag.h / 2, SMART[3].2);
                k.icon_mid(c, "flag", 16, flag.x + flag.w / 2, flag.y + flag.h / 2, ui::WHITE);
            } else {
                ui::icon_button(c, flag, "flag", self.hot == Some(Hot::Flag));
            }
            if self.hot == Some(Hot::Remove) {
                c.fill_round(remove, remove.h / 2, ui::DANGER_FILL);
                k.icon_mid(c, "trash-2", 16, remove.x + remove.w / 2, remove.y + remove.h / 2, ui::DANGER_TEXT);
            } else {
                ui::icon_button(c, remove, "trash-2", false);
            }
        }
    }
}

impl App for Reminders {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "Promemoria",
                alloc::vec![
                    m::item("Nuovo promemoria", "plus", m::ctrl(K::Char('n'))),
                    m::line(),
                    m::item("Contrassegna", "flag", m::key(K::Char('f'))),
                    m::item("Elimina", "trash-2", m::key(K::Delete))
                ]
            ),
            m::Menu::new(
                "Scadenza",
                alloc::vec![
                    m::item("Oggi", "sun", m::key(K::Char('o'))),
                    m::item("Domani", "calendar", m::key(K::Char('d'))),
                    m::item("Tra una settimana", "calendar-range", m::key(K::Char('w'))),
                    m::item("Nessuna", "circle-x", m::key(K::Char('0')))
                ]
            ),
            m::Menu::new(
                "Vista",
                alloc::vec![
                    m::item("Oggi", "sun", m::ctrl(K::Char('1'))),
                    m::item("Programmati", "calendar", m::ctrl(K::Char('2'))),
                    m::item("Tutti", "inbox", m::ctrl(K::Char('3'))),
                    m::item("Contrassegnati", "flag", m::ctrl(K::Char('4'))),
                    m::item("Completati", "circle-check", m::ctrl(K::Char('5')))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        String::from("Promemoria")
    }

    fn icon(&self) -> &str {
        "reminders"
    }

    fn kind(&self) -> &'static str {
        "reminders"
    }

    fn size(&self) -> (i32, i32) {
        (880, 580)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, focused: bool) {
        self.last = area;
        self.scroll = self.scroll.clamp(0, self.max_scroll(area));
        self.draw_sidebar(c, area, focused);
        self.draw_main(c, area, focused);
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        let hot = self.hot_at(area, ax, ay);
        if hot != Some(Hot::NewList) {
            self.new_list = None;
        }
        match hot {
            Some(Hot::Smart(i)) => self.show(View::Smart(i)),
            Some(Hot::List(i)) => self.show(View::List(i)),
            Some(Hot::NewList) => {
                if self.new_list.is_none() {
                    self.new_list = Some(LineEdit::new("", 40));
                }
            }
            Some(Hot::Input) => {
                self.typing = true;
                self.input.press(Self::input_rect(area), ax, double);
            }
            Some(Hot::Check(k)) => {
                if let Some(&i) = self.rows().get(k) {
                    self.tick_off(i);
                }
            }
            Some(Hot::Row(k)) => {
                self.sel = if self.sel == Some(k) && !double { None } else { Some(k) };
                self.typing = false;
            }
            Some(Hot::Due(d)) => self.set_due(d),
            Some(Hot::Flag) => {
                if let Some(i) = self.chosen() {
                    self.items[i].flag = !self.items[i].flag;
                    self.save();
                }
            }
            Some(Hot::Remove) => self.remove(),
            None => return Action::None,
        }
        Action::Redraw
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let h = at.and_then(|(x, y)| self.hot_at(area, area.x + x, area.y + y));
        let changed = h != self.hot;
        self.hot = h;
        changed
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        let area = self.last;
        // The new list's name.
        if let Some(f) = &mut self.new_list {
            match ev.key {
                Key::Escape => self.new_list = None,
                Key::Enter => {
                    let name = String::from(f.text.trim());
                    self.new_list = None;
                    if !name.is_empty() {
                        let i = match self.lists.iter().position(|l| *l == name) {
                            Some(i) => i,
                            None => {
                                self.lists.push(name);
                                self.save();
                                self.lists.len() - 1
                            }
                        };
                        self.show(View::List(i));
                        self.typing = true;
                    }
                }
                _ => {
                    if !f.key(&ev) {
                        return Action::None;
                    }
                }
            }
            return Action::Redraw;
        }
        if ev.ctrl {
            match ev.key {
                Key::Char('n' | 'N') => {
                    self.typing = true;
                    self.sel = None;
                }
                Key::Char(c @ '1'..='5') => self.show(View::Smart(c as usize - '1' as usize)),
                _ if self.typing => {
                    if !self.input.key(&ev) {
                        return Action::None;
                    }
                }
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        if self.typing && !matches!(self.view, View::Smart(4)) {
            match ev.key {
                Key::Enter => self.add(),
                Key::Escape => {
                    self.input.set("");
                    self.typing = false;
                }
                Key::Down if self.input.text.is_empty() => {
                    self.typing = false;
                    if !self.rows().is_empty() {
                        self.sel = Some(0);
                    }
                }
                _ => {
                    if !self.input.key(&ev) {
                        return Action::None;
                    }
                }
            }
            return Action::Redraw;
        }
        let n = self.rows().len();
        match ev.key {
            Key::Char('n' | 'N') => {
                self.typing = true;
                self.sel = None;
            }
            Key::Up if n > 0 => match self.sel {
                Some(0) | None => {
                    self.sel = None;
                    self.typing = true;
                }
                Some(k) => self.sel = Some(k - 1),
            },
            Key::Down if n > 0 => self.sel = Some(self.sel.map_or(0, |k| (k + 1).min(n - 1))),
            Key::Char(' ') | Key::Enter => {
                if let Some(i) = self.chosen() {
                    self.tick_off(i);
                }
            }
            Key::Char('f' | 'F') => {
                if let Some(i) = self.chosen() {
                    self.items[i].flag = !self.items[i].flag;
                    self.save();
                }
            }
            Key::Char('0') => self.set_due(0),
            Key::Char('o' | 'O') => self.set_due(1),
            Key::Char('d' | 'D') => self.set_due(2),
            Key::Char('w' | 'W') => self.set_due(3),
            Key::Delete | Key::Backspace => self.remove(),
            Key::Escape => self.sel = None,
            _ => return Action::None,
        }
        self.reveal(area);
        Action::Redraw
    }

    fn scroll(&mut self, lines: i32) -> bool {
        let old = self.scroll;
        self.scroll = (self.scroll + lines * ROW).clamp(0, self.max_scroll(self.last));
        old != self.scroll
    }

    fn tick(&mut self) -> bool {
        false
    }

    fn animating(&self) -> bool {
        self.items.iter().any(|i| i.ticked.is_some())
    }

    fn frame(&mut self) -> bool {
        let mut gone = false;
        for it in self.items.iter_mut() {
            if it.ticked.as_ref().is_some_and(|a| a.done()) {
                it.ticked = None;
                gone = true;
            }
        }
        if gone {
            let n = self.rows().len();
            self.sel = self.sel.filter(|&k| k < n);
        }
        true
    }
}
