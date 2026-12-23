//! Calendario: the month or the week, with the Italian holidays and your
//! events.
//!
//! On the left a small month to move around in and the chosen day's
//! events; on the right the month (each day with its events) or the week
//! (the hours, each event where it falls, and a line at the time it is
//! now). An event opens in a card: its title, the day, all day or from an
//! hour to another, and a colour; it can be removed from there.
//!
//! - The arrows move the chosen day, Pag su and Pag giù a month (a week in
//!   the week), T today.
//! - Invio or N a new event on the chosen day; a double click on a day (or
//!   an hour of the week) too.
//! - Ctrl+1 the month, Ctrl+2 the week.
//!
//! Events are kept in `sys:/home/Calendario.txt`, one per line: the date,
//! the time ("9:30", "9:30-11:00" or nothing for all day), the text and the
//! colour, separated by tabs.

use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::desktop::MONTHS;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui::{self, LineEdit};
use crate::gui::wm::{self, Action, App};
use crate::time;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const FILE: &str = "sys:/home/Calendario.txt";
const DAYS: [&str; 7] = ["lun", "mar", "mer", "gio", "ven", "sab", "dom"];
const WEEKDAYS: [&str; 7] = ["Lunedì", "Martedì", "Mercoledì", "Giovedì", "Venerdì", "Sabato", "Domenica"];
/// The events' colours: blue, green, orange, purple, red, yellow.
const COLORS: [u32; 6] = [0xFF60_A5FA, 0xFF4A_DE80, 0xFFFB_923C, 0xFFA7_8BFA, 0xFFF8_7171, 0xFFFC_D34D];
const COLOR_NAMES: [&str; 6] = ["Blu", "Verde", "Arancio", "Viola", "Rosso", "Giallo"];
const SIDEBAR: i32 = 260;
const HEADER: i32 = 70;
/// The week: the hours' column, an hour's height, the days' heads and the
/// all-day strip.
const HOURS_W: i32 = 54;
const HOUR_H: i32 = 46;
const WEEK_HEAD: i32 = 50;
const ALLDAY_H: i32 = 30;
/// The small month in the sidebar.
const MINI_CELL: i32 = 30;
const MINI_TOP: i32 = 54;

type Date = (u64, u64, u64);

#[derive(Clone)]
struct Event {
    date: Date,
    /// Minutes from midnight; None all day.
    start: Option<u32>,
    end: Option<u32>,
    text: String,
    color: usize,
}

impl Event {
    fn time_label(&self) -> String {
        match (self.start, self.end) {
            (None, _) => String::from("Tutto il giorno"),
            (Some(s), Some(e)) => format!("{} – {}", hm(s), hm(e)),
            (Some(s), None) => hm(s),
        }
    }

    /// The end, or an hour after the start.
    fn end_min(&self) -> u32 {
        let s = self.start.unwrap_or(0);
        self.end.filter(|&e| e > s).unwrap_or((s + 60).min(24 * 60))
    }
}

fn hm(min: u32) -> String {
    format!("{}:{:02}", min / 60, min % 60)
}

/// "9", "9:30", "9.30", "930" or "0930": minutes from midnight.
fn parse_time(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (h, m) = match s.split_once([':', '.']) {
        Some((h, m)) => (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?),
        None if s.len() >= 3 && s.chars().all(|c| c.is_ascii_digit()) => {
            let (h, m) = s.split_at(s.len() - 2);
            (h.parse().ok()?, m.parse().ok()?)
        }
        None => (s.parse::<u32>().ok()?, 0),
    };
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// A line of the file: date, time, text and colour.
fn parse_line(line: &str) -> Option<Event> {
    let mut it = line.splitn(4, '\t');
    let (date, t, text) = (it.next()?, it.next()?, it.next()?);
    let color = it.next().and_then(|c| c.trim().parse::<usize>().ok()).unwrap_or(0).min(COLORS.len() - 1);
    let mut d = date.split('-').filter_map(|p| p.parse::<u64>().ok());
    let date = (d.next()?, d.next()?, d.next()?);
    let (start, end) = match t.split_once('-') {
        Some((a, b)) => (parse_time(a), parse_time(b)),
        None => (parse_time(t), None),
    };
    Some(Event { date, start, end: start.and(end), text: String::from(text), color })
}

fn read_events() -> Vec<Event> {
    let Ok(bytes) = fs::abs(FILE).and_then(|p| fs::read_file(&p)) else { return Vec::new() };
    String::from_utf8_lossy(&bytes).lines().filter_map(parse_line).collect()
}

/// Easter Sunday (the Gregorian computus): (month, day).
fn easter(y: u64) -> (u64, u64) {
    let a = y % 19;
    let b = y / 100;
    let c = y % 100;
    let d = b / 4;
    let e = b % 4;
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let i = c / 4;
    let k = c % 4;
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = (h + l - 7 * m + 114) / 31;
    let day = (h + l - 7 * m + 114) % 31 + 1;
    (month, day)
}

/// The national holiday on a day, if any.
fn holiday(y: u64, m: u64, d: u64) -> Option<&'static str> {
    let fixed = match (m, d) {
        (1, 1) => Some("Capodanno"),
        (1, 6) => Some("Epifania"),
        (4, 25) => Some("Festa della Liberazione"),
        (5, 1) => Some("Festa del Lavoro"),
        (6, 2) => Some("Festa della Repubblica"),
        (8, 15) => Some("Ferragosto"),
        (11, 1) => Some("Ognissanti"),
        (12, 8) => Some("Immacolata"),
        (12, 25) => Some("Natale"),
        (12, 26) => Some("Santo Stefano"),
        _ => None,
    };
    if fixed.is_some() {
        return fixed;
    }
    let (em, ed) = easter(y);
    if (m, d) == (em, ed) {
        return Some("Pasqua");
    }
    // Easter Monday: the day after (it may fall in the next month).
    let next = if ed == time::days_in_month(y, em) { (em + 1, 1) } else { (em, ed + 1) };
    if (m, d) == next {
        return Some("Lunedì dell'Angelo");
    }
    None
}

/// The next event of the week, for the lock screen: when ("Oggi alle
/// 17:30", "Domani", "Giovedì alle 9:00") and its text. Today's events
/// whose time has passed are skipped; one without a time lasts all day.
pub fn next_event() -> Option<(String, String)> {
    upcoming(1).into_iter().next()
}

/// The next `n` events of the week, soonest first, as [`next_event`] gives
/// one (for the desktop's widget).
pub fn upcoming(n: usize) -> Vec<(String, String)> {
    let now = time::now();
    let today = time::from_epoch(now);
    let mut all: Vec<(u64, String, String)> = Vec::new();
    for e in read_events() {
        let (y, m, day) = e.date;
        let start = time::to_epoch(y, m, day, 0, 0, 0);
        let when = start + e.start.map_or(0, |s| s as u64 * 60);
        // Gone: an earlier day, or today at a time that has passed.
        if start + 86400 <= now || (e.start.is_some() && when < now) || start > now + 7 * 86400 {
            continue;
        }
        let days = (start / 86400).saturating_sub(time::to_epoch(today.year, today.month, today.day, 0, 0, 0) / 86400);
        let dayname = match days {
            0 => String::from("Oggi"),
            1 => String::from("Domani"),
            _ => String::from(WEEKDAYS[weekday(y, m, day)]),
        };
        let label = match e.start {
            Some(s) => format!("{dayname} alle {}", hm(s)),
            None => dayname,
        };
        all.push((when, label, e.text));
    }
    all.sort_by_key(|e| e.0);
    all.into_iter().take(n).map(|(_, l, t)| (l, t)).collect()
}

fn weekday(y: u64, m: u64, d: u64) -> usize {
    time::from_epoch(time::to_epoch(y, m, d, 12, 0, 0)).weekday as usize % 7
}

/// `date` moved by `days` (either way).
fn add_days(date: Date, days: i64) -> Date {
    let t = time::to_epoch(date.0, date.1, date.2, 12, 0, 0) as i64 + days * 86400;
    let d = time::from_epoch(t.max(0) as u64);
    (d.year, d.month, d.day)
}

fn today() -> Date {
    let now = time::from_epoch(time::now());
    (now.year, now.month, now.day)
}

fn month_name(m: u64) -> String {
    let mut s = String::from(MONTHS[(m as usize + 11) % 12]);
    if let Some(f) = s.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    s
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Month,
    Week,
}

/// The card's fields that take keys.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Title,
    Start,
    End,
}

/// An event being written, in its card.
struct Draft {
    /// The event it changes; None for a new one.
    of: Option<usize>,
    title: LineEdit,
    date: Date,
    all_day: bool,
    start: LineEdit,
    end: LineEdit,
    color: usize,
    field: Field,
    note: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    View(usize),
    Prev,
    Today,
    Next,
    MiniPrev,
    MiniNext,
    Mini(Date),
    Day(Date),
    Event(usize),
    NewBtn,
    // The card.
    DayPrev,
    DayNext,
    AllDay(bool),
    Color(usize),
    Remove,
    Cancel,
    Save,
}

pub struct Calendar {
    view: View,
    /// The month shown (the month view and the small one).
    year: u64,
    month: u64,
    selected: Date,
    events: Vec<Event>,
    hot: Option<Hot>,
    /// The week, scrolled down by this many pixels.
    wscroll: i32,
    flick: wm::Flick,
    /// Where events were drawn last: for clicks.
    spots: Vec<(Rect, usize)>,
    draft: Option<Draft>,
    /// The minute, to move the line of now.
    minute: u64,
}

impl Calendar {
    pub fn new() -> Calendar {
        let t = today();
        Calendar {
            view: View::Month,
            year: t.0,
            month: t.1,
            selected: t,
            events: read_events(),
            hot: None,
            wscroll: 7 * HOUR_H - 14,
            spots: Vec::new(),
            draft: None,
            flick: wm::Flick::default(),
            minute: time::now() / 60,
        }
    }

    fn save(&self) {
        let mut out = String::new();
        for e in &self.events {
            let t = match (e.start, e.end) {
                (Some(s), Some(en)) => format!("{}-{}", hm(s), hm(en)),
                (Some(s), None) => hm(s),
                _ => String::new(),
            };
            out.push_str(&format!("{:04}-{:02}-{:02}\t{}\t{}\t{}\n", e.date.0, e.date.1, e.date.2, t, e.text, e.color));
        }
        if let Ok(p) = fs::abs(FILE) {
            let _ = fs::write_file(&p, out.as_bytes());
        }
    }

    /// The events of a day: all-day first, then by the hour.
    fn events_on(&self, date: Date) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.events.len()).filter(|&i| self.events[i].date == date).collect();
        v.sort_by_key(|&i| self.events[i].start.map_or(-1, |s| s as i64));
        v
    }

    /// The chosen day, and the month shown follows it.
    fn choose(&mut self, d: Date) {
        self.selected = d;
        self.year = d.0;
        self.month = d.1;
    }

    fn shift_month(&mut self, months: i64) {
        let total = self.year as i64 * 12 + self.month as i64 - 1 + months;
        self.year = (total / 12) as u64;
        self.month = (total % 12) as u64 + 1;
        let day = self.selected.2.min(time::days_in_month(self.year, self.month));
        self.selected = (self.year, self.month, day);
    }

    /// Monday of the chosen day's week.
    fn week_start(&self) -> Date {
        let (y, m, d) = self.selected;
        add_days(self.selected, -(weekday(y, m, d) as i64))
    }

    // ---- The card -----------------------------------------------------

    fn new_event(&mut self, date: Date, at: Option<u32>) {
        let mut d = Draft {
            of: None,
            title: LineEdit::new("", 80),
            date,
            all_day: at.is_none(),
            start: LineEdit::new(&at.map_or(String::from("9:00"), hm), 5),
            end: LineEdit::new(&hm(at.map_or(10 * 60, |s| (s + 60).min(23 * 60 + 59))), 5),
            color: 0,
            field: Field::Title,
            note: "",
        };
        d.title.select_all();
        self.draft = Some(d);
    }

    fn edit_event(&mut self, i: usize) {
        let Some(e) = self.events.get(i) else { return };
        let mut d = Draft {
            of: Some(i),
            title: LineEdit::new(&e.text, 80),
            date: e.date,
            all_day: e.start.is_none(),
            start: LineEdit::new(&hm(e.start.unwrap_or(9 * 60)), 5),
            end: LineEdit::new(&hm(e.end_min()), 5),
            color: e.color,
            field: Field::Title,
            note: "",
        };
        d.title.select_all();
        self.draft = Some(d);
    }

    /// Keeps the card's event; false (with a word on why) if it cannot.
    fn commit(&mut self) -> bool {
        let Some(d) = &mut self.draft else { return false };
        let text = String::from(d.title.text.trim());
        if text.is_empty() {
            d.note = "Scrivi un titolo";
            d.field = Field::Title;
            return false;
        }
        let (start, end) = if d.all_day {
            (None, None)
        } else {
            let Some(s) = parse_time(&d.start.text) else {
                d.note = "L'ora d'inizio non va (es. 9:30)";
                d.field = Field::Start;
                return false;
            };
            let e = parse_time(&d.end.text).filter(|&e| e > s);
            (Some(s), Some(e.unwrap_or((s + 60).min(23 * 60 + 59))))
        };
        let ev = Event { date: d.date, start, end, text, color: d.color };
        let date = d.date;
        match d.of {
            Some(i) if i < self.events.len() => self.events[i] = ev,
            _ => self.events.push(ev),
        }
        self.draft = None;
        self.save();
        self.choose(date);
        true
    }

    fn remove(&mut self) {
        let Some(d) = self.draft.take() else { return };
        if let Some(i) = d.of.filter(|&i| i < self.events.len()) {
            self.events.remove(i);
            self.save();
        }
    }

    // ---- Where things are ---------------------------------------------

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    fn nav(area: Rect) -> (Rect, Rect, Rect) {
        let m = Self::main(area);
        let next = Rect::new(m.right() - 18 - 36, m.y + 18, 36, 36);
        let today = Rect::new(next.x - 6 - 72, next.y, 72, 36);
        let prev = Rect::new(today.x - 6 - 36, next.y, 36, 36);
        (prev, today, next)
    }

    fn views(area: Rect) -> Rect {
        let (prev, _, _) = Self::nav(area);
        Rect::new(prev.x - 16 - 220, prev.y, 220, 36)
    }

    /// The month's grid or the week's.
    fn body(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 16, m.y + HEADER, m.w - 32, m.h - HEADER - 16)
    }

    fn cell(area: Rect, slot: i32) -> Rect {
        let g = Self::body(area);
        let (cw, ch) = (g.w / 7, (g.h - 28) / 6);
        Rect::new(g.x + (slot % 7) * cw, g.y + 28 + (slot / 7) * ch, cw, ch)
    }

    fn first_slot(&self) -> i32 {
        weekday(self.year, self.month, 1) as i32
    }

    /// The day in a slot of the month's grid (from the month before or
    /// after at the edges).
    fn slot_date(&self, slot: i32) -> Date {
        add_days((self.year, self.month, 1), (slot - self.first_slot()) as i64)
    }

    fn mini_head(area: Rect) -> (Rect, Rect) {
        let x = area.x + SIDEBAR - 16;
        (Rect::new(x - 64, area.y + 12, 30, 30), Rect::new(x - 30, area.y + 12, 30, 30))
    }

    fn mini_cell(area: Rect, slot: i32) -> Rect {
        let w = (SIDEBAR - 32) / 7;
        Rect::new(area.x + 16 + (slot % 7) * w, area.y + MINI_TOP + 22 + (slot / 7) * MINI_CELL, w, MINI_CELL)
    }

    /// Where the chosen day's events start in the sidebar.
    fn day_top(area: Rect) -> i32 {
        area.y + MINI_TOP + 22 + 6 * MINI_CELL + 18
    }

    fn new_btn(area: Rect) -> Rect {
        Rect::new(area.x + 16, area.bottom() - 16 - 36, SIDEBAR - 32, 36)
    }

    /// The week's columns: x and width of a day.
    fn week_col(area: Rect, day: i32) -> (i32, i32) {
        let g = Self::body(area);
        let w = (g.w - HOURS_W) / 7;
        (g.x + HOURS_W + day * w, w)
    }

    /// The hours' pane of the week (scrolled).
    fn hours_rect(area: Rect) -> Rect {
        let g = Self::body(area);
        Rect::new(g.x, g.y + WEEK_HEAD + ALLDAY_H, g.w, g.h - WEEK_HEAD - ALLDAY_H)
    }

    fn max_wscroll(area: Rect) -> i32 {
        (24 * HOUR_H - Self::hours_rect(area).h).max(0)
    }

    fn card(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + (m.w - 420) / 2, m.y + (m.h - 400) / 2, 420, 400)
    }

    fn card_parts(area: Rect) -> CardParts {
        let c = Self::card(area);
        let x = c.x + 22;
        let w = c.w - 44;
        let title = Rect::new(x, c.y + 64, w, 40);
        let day_prev = Rect::new(c.right() - 22 - 36 - 42, c.y + 124, 36, 36);
        let day_next = Rect::new(c.right() - 22 - 36, c.y + 124, 36, 36);
        let seg = Rect::new(x, c.y + 176, w, 36);
        let start = Rect::new(x + 60, c.y + 226, 90, 38);
        let end = Rect::new(start.right() + 50, start.y, 90, 38);
        let colors = (0..COLORS.len() as i32).map(|i| Rect::new(x + 60 + i * 40, c.y + 284, 30, 30)).collect();
        let save = Rect::new(c.right() - 22 - 110, c.bottom() - 22 - 36, 110, 36);
        let cancel = Rect::new(save.x - 10 - 100, save.y, 100, 36);
        let remove = Rect::new(x, save.y, 100, 36);
        CardParts { title, day_prev, day_next, seg, start, end, colors, save, cancel, remove }
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if let Some(d) = &self.draft {
            let p = Self::card_parts(area);
            let segs = ui::segments(p.seg, 2);
            let mut list = alloc::vec![
                (p.day_prev, Hot::DayPrev),
                (p.day_next, Hot::DayNext),
                (segs[0], Hot::AllDay(true)),
                (segs[1], Hot::AllDay(false)),
                (p.save, Hot::Save),
                (p.cancel, Hot::Cancel)
            ];
            if d.of.is_some() {
                list.push((p.remove, Hot::Remove));
            }
            for (i, r) in p.colors.iter().enumerate() {
                list.push((*r, Hot::Color(i)));
            }
            return list.into_iter().find(|(r, _)| r.contains(ax, ay)).map(|(_, h)| h);
        }
        let (prev, today, next) = Self::nav(area);
        for (r, h) in [(prev, Hot::Prev), (today, Hot::Today), (next, Hot::Next)] {
            if r.contains(ax, ay) {
                return Some(h);
            }
        }
        if let Some(i) = ui::segments(Self::views(area), 2).iter().position(|r| r.contains(ax, ay)) {
            return Some(Hot::View(i));
        }
        let (mp, mn) = Self::mini_head(area);
        if mp.contains(ax, ay) {
            return Some(Hot::MiniPrev);
        }
        if mn.contains(ax, ay) {
            return Some(Hot::MiniNext);
        }
        if Self::new_btn(area).contains(ax, ay) {
            return Some(Hot::NewBtn);
        }
        if let Some(&(_, i)) = self.spots.iter().rev().find(|(r, _)| r.contains(ax, ay)) {
            return Some(Hot::Event(i));
        }
        if let Some(slot) = (0..42).find(|&s| Self::mini_cell(area, s).contains(ax, ay)) {
            return Some(Hot::Mini(self.slot_date(slot)));
        }
        match self.view {
            View::Month => (0..42).find(|&s| Self::cell(area, s).contains(ax, ay)).map(|s| Hot::Day(self.slot_date(s))),
            View::Week => {
                let g = Self::body(area);
                if !g.contains(ax, ay) || ax < g.x + HOURS_W {
                    return None;
                }
                let (x0, w) = Self::week_col(area, 0);
                let day = ((ax - x0) / w.max(1)).clamp(0, 6);
                Some(Hot::Day(add_days(self.week_start(), day as i64)))
            }
        }
    }

    // ---- Drawing ------------------------------------------------------

    fn draw_sidebar(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        // The small month.
        k.text_mid(c, Font::Strong, area.x + 22, area.y + 27, &format!("{} {}", month_name(self.month), self.year), ui::text());
        let (mp, mn) = Self::mini_head(area);
        for (r, icon, h) in [(mp, "chevron-left", Hot::MiniPrev), (mn, "chevron-right", Hot::MiniNext)] {
            if self.hot == Some(h) {
                c.fill_round(r, r.h / 2, ui::hover());
            }
            k.icon_mid(c, icon, 16, r.x + r.w / 2, r.y + r.h / 2, ui::text_dim());
        }
        for (i, d) in DAYS.iter().enumerate() {
            let r = Self::mini_cell(area, i as i32);
            k.text_center(c, Font::Small, r.x + r.w / 2, area.y + MINI_TOP + 8, &d[..1].to_uppercase(), ui::text_faint());
        }
        let t = today();
        for slot in 0..42 {
            let r = Self::mini_cell(area, slot);
            let date = self.slot_date(slot);
            let here = date.1 == self.month;
            let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
            if date == self.selected {
                c.fill_circle(cx, cy, 13, ui::sel());
            } else if self.hot == Some(Hot::Mini(date)) {
                c.fill_circle(cx, cy, 13, ui::hover());
            }
            let label = format!("{}", date.2);
            if date == t {
                c.fill_circle(cx, cy, 12, COLORS[4]);
                k.text_center(c, Font::Strong, cx, cy, &label, ui::WHITE);
            } else {
                let col = if !here {
                    ui::text_faint()
                } else if holiday(date.0, date.1, date.2).is_some() || slot % 7 == 6 {
                    ui::RED
                } else {
                    ui::text()
                };
                k.text_center(c, Font::Body, cx, cy, &label, col);
            }
            // A dot under days with events.
            if here && date != t && self.events.iter().any(|e| e.date == date) {
                c.fill_circle(cx, r.bottom() - 3, 2, ui::text_dim());
            }
        }
        // The chosen day.
        let (y, m, d) = self.selected;
        let mut top = Self::day_top(area);
        c.fill(Rect::new(area.x + 20, top - 10, SIDEBAR - 40, 1), ui::line());
        let head = format!("{} {} {}", WEEKDAYS[weekday(y, m, d)], d, MONTHS[(m as usize + 11) % 12]);
        k.caps(c, Font::Caps, area.x + 22, top + 10, &head, 2, ui::text_faint());
        top += 26;
        let bottom = Self::new_btn(area).y - 10;
        if let Some(h) = holiday(y, m, d) {
            k.icon(c, "party-popper", 14, area.x + 22, top + 4, ui::RED);
            k.text_fit(c, Font::Strong, area.x + 44, top + 11, SIDEBAR - 66, h, ui::RED);
            top += 30;
        }
        let list = self.events_on(self.selected);
        if list.is_empty() && holiday(y, m, d).is_none() {
            k.text_mid(c, Font::Small, area.x + 22, top + 10, "Nessun evento", ui::text_faint());
            k.text_mid(c, Font::Small, area.x + 22, top + 28, "Invio per aggiungerne uno", ui::text_faint());
        }
        for i in list {
            if top + 44 > bottom {
                break;
            }
            let r = Rect::new(area.x + 12, top, SIDEBAR - 24, 44);
            if self.hot == Some(Hot::Event(i)) {
                c.fill_round(r, 14, ui::hover());
            }
            let e = &self.events[i];
            c.fill_round(Rect::new(r.x + 10, r.y + 8, 4, r.h - 16), 2, COLORS[e.color]);
            k.text_fit(c, Font::Strong, r.x + 24, r.y + 15, r.w - 34, &e.text, ui::text());
            k.text_mid(c, Font::Small, r.x + 24, r.y + 32, &e.time_label(), ui::text_dim());
            self.spots.push((r, i));
            top += 46;
        }
        ui::button(c, Self::new_btn(area), "Nuovo evento", false, self.hot == Some(Hot::NewBtn));
    }

    fn draw_header(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let title = match self.view {
            View::Month => format!("{} {}", month_name(self.month), self.year),
            View::Week => {
                let a = self.week_start();
                let b = add_days(a, 6);
                if a.1 == b.1 {
                    format!("{} – {} {} {}", a.2, b.2, MONTHS[(a.1 as usize + 11) % 12], a.0)
                } else {
                    format!(
                        "{} {} – {} {} {}",
                        a.2,
                        &MONTHS[(a.1 as usize + 11) % 12][..3],
                        b.2,
                        &MONTHS[(b.1 as usize + 11) % 12][..3],
                        b.0
                    )
                }
            }
        };
        let views = Self::views(area);
        k.text_fit(c, Font::Strong22, m.x + 22, m.y + 36, views.x - 16 - (m.x + 22), &title, ui::text());
        let hover = match self.hot {
            Some(Hot::View(i)) => Some(i),
            _ => None,
        };
        ui::segmented_hover(c, views, &["Mese", "Settimana"], (self.view == View::Week) as usize, hover);
        let (prev, today, next) = Self::nav(area);
        ui::icon_button(c, prev, "chevron-left", self.hot == Some(Hot::Prev));
        ui::button(c, today, "Oggi", false, self.hot == Some(Hot::Today));
        ui::icon_button(c, next, "chevron-right", self.hot == Some(Hot::Next));
    }

    fn draw_month(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let g = Self::body(area);
        let cw = g.w / 7;
        for (i, d) in DAYS.iter().enumerate() {
            let col = if i == 6 { ui::RED } else { ui::text_faint() };
            k.text_mid(c, Font::Small, g.x + i as i32 * cw + 10, g.y + 12, d, col);
        }
        let t = today();
        for slot in 0..42 {
            let r = Self::cell(area, slot);
            let date = self.slot_date(slot);
            let here = date.1 == self.month;
            c.fill(Rect::new(r.x, r.y, r.w, 1), ui::line());
            if slot % 7 != 0 {
                c.fill(Rect::new(r.x, r.y, 1, r.h), ui::line());
            }
            if date == self.selected {
                c.fill_round(r.grow(-3), 12, ui::sel());
            } else if self.hot == Some(Hot::Day(date)) {
                c.fill_round(r.grow(-3), 12, ui::hover());
            }
            let label = format!("{}", date.2);
            let hol = holiday(date.0, date.1, date.2);
            let (lx, ly) = (r.x + 10, r.y + 16);
            if date == t {
                let lw = text::width(Font::Strong, &label);
                c.fill_round(Rect::new(lx - 6, ly - 11, lw + 12, 22), 11, COLORS[4]);
                k.text_mid(c, Font::Strong, lx, ly, &label, ui::WHITE);
            } else {
                let color = if !here {
                    ui::text_faint()
                } else if hol.is_some() || slot % 7 == 6 {
                    ui::RED
                } else {
                    ui::text()
                };
                k.text_mid(c, Font::Strong, lx, ly, &label, color);
            }
            let mut y = r.y + 30;
            if let Some(h) = hol {
                if r.h > 54 && here {
                    k.text_fit(c, Font::Small, r.x + 8, y + 7, r.w - 14, h, ui::RED);
                    y += 18;
                }
            }
            let list = self.events_on(date);
            let room = ((r.bottom() - 4 - y) / 20).max(0) as usize;
            for (n, &i) in list.iter().enumerate() {
                if n >= room {
                    break;
                }
                // The last line says how many more, if they do not fit.
                if n + 1 == room && list.len() > room {
                    k.text_mid(c, Font::Small, r.x + 8, y + 9, &format!("altri {}", list.len() - n), ui::text_dim());
                    break;
                }
                let e = &self.events[i];
                let er = Rect::new(r.x + 4, y, r.w - 8, 18);
                let col = COLORS[e.color];
                let hot = self.hot == Some(Hot::Event(i));
                c.fill_round(er, 6, (col & ui::fg(0x00)) | if hot { 0x7000_0000 } else { 0x4000_0000 });
                let label = match e.start {
                    Some(s) => format!("{} {}", hm(s), e.text),
                    None => e.text.clone(),
                };
                k.text_fit(c, Font::Small, er.x + 6, er.y + 9, er.w - 10, &label, if here { ui::text() } else { ui::text_dim() });
                self.spots.push((er, i));
                y += 20;
            }
        }
    }

    fn draw_week(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let g = Self::body(area);
        let first = self.week_start();
        let t = today();
        let (_, cw) = Self::week_col(area, 0);
        // The days' heads and the all-day strip.
        for day in 0..7 {
            let date = add_days(first, day as i64);
            let (x, _) = Self::week_col(area, day);
            let col = Rect::new(x, g.y, cw, g.h);
            if date == self.selected {
                c.fill_round(Rect::new(x + 2, g.y, cw - 4, WEEK_HEAD - 4), 12, ui::sel());
            } else if self.hot == Some(Hot::Day(date)) {
                c.fill_round(Rect::new(x + 2, g.y, cw - 4, WEEK_HEAD - 4), 12, ui::hover());
            }
            let red = holiday(date.0, date.1, date.2).is_some() || day == 6;
            k.text_center(c, Font::Small, col.x + cw / 2, g.y + 13, DAYS[day as usize], if red { ui::RED } else { ui::text_faint() });
            let label = format!("{}", date.2);
            if date == t {
                c.fill_circle(col.x + cw / 2, g.y + 32, 12, COLORS[4]);
                k.text_center(c, Font::Strong, col.x + cw / 2, g.y + 32, &label, ui::WHITE);
            } else {
                k.text_center(c, Font::Strong16, col.x + cw / 2, g.y + 32, &label, if red { ui::RED } else { ui::text() });
            }
            // All day: the holiday and the events without a time.
            let strip = Rect::new(x + 2, g.y + WEEK_HEAD, cw - 4, ALLDAY_H - 4);
            let mut items: Vec<(String, u32, Option<usize>)> = Vec::new();
            if let Some(h) = holiday(date.0, date.1, date.2) {
                items.push((String::from(h), ui::RED, None));
            }
            for i in self.events_on(date) {
                if self.events[i].start.is_none() {
                    items.push((self.events[i].text.clone(), COLORS[self.events[i].color], Some(i)));
                }
            }
            if let Some((label, col, of)) = items.first() {
                c.fill_round(strip, 6, (col & ui::fg(0x00)) | 0x4000_0000);
                let more = if items.len() > 1 { format!(" +{}", items.len() - 1) } else { String::new() };
                k.text_fit(c, Font::Small, strip.x + 6, strip.y + strip.h / 2, strip.w - 10, &format!("{label}{more}"), ui::text());
                if let Some(i) = of {
                    self.spots.push((strip, *i));
                }
            }
        }
        c.fill(Rect::new(g.x, g.y + WEEK_HEAD + ALLDAY_H - 1, g.w, 1), ui::line());
        // The hours.
        let hr = Self::hours_rect(area);
        let saved = c.clip();
        c.set_clip(saved.intersect(&hr));
        let top = hr.y - self.wscroll;
        for h in 0..24 {
            let y = top + h * HOUR_H;
            if y + HOUR_H < hr.y || y > hr.bottom() {
                continue;
            }
            c.fill(Rect::new(g.x + HOURS_W, y, g.w - HOURS_W, 1), ui::line());
            if h > 0 {
                let s = format!("{h}:00");
                text::draw_right(c, Font::Small, g.x + HOURS_W - 10, y - 7, &s, ui::text_faint());
            }
        }
        for day in 0..7 {
            let (x, _) = Self::week_col(area, day);
            c.fill(Rect::new(x, hr.y, 1, hr.h), ui::line());
            let date = add_days(first, day as i64);
            // Events that meet share the column.
            let list: Vec<usize> = self.events_on(date).into_iter().filter(|&i| self.events[i].start.is_some()).collect();
            let mut lanes: Vec<u32> = Vec::new();
            let mut placed: Vec<(usize, usize)> = Vec::new();
            for &i in &list {
                let s = self.events[i].start.unwrap_or(0);
                let lane = lanes.iter().position(|&end| end <= s).unwrap_or(lanes.len());
                if lane == lanes.len() {
                    lanes.push(0);
                }
                lanes[lane] = self.events[i].end_min();
                placed.push((i, lane));
            }
            let n = lanes.len().max(1) as i32;
            for (i, lane) in placed {
                let e = &self.events[i];
                let s = e.start.unwrap_or(0) as i32;
                let en = e.end_min() as i32;
                let lw = (cw - 6) / n;
                let r = Rect::new(x + 3 + lane as i32 * lw, top + s * HOUR_H / 60 + 1, lw - 2, ((en - s) * HOUR_H / 60 - 2).max(18));
                let col = COLORS[e.color];
                let hot = self.hot == Some(Hot::Event(i));
                c.fill_round(r, 8, (col & ui::fg(0x00)) | if hot { 0x7000_0000 } else { 0x4C00_0000 });
                c.fill_round(Rect::new(r.x, r.y, 3, r.h), 2, col);
                k.text_fit(c, Font::Small, r.x + 8, r.y + 10, r.w - 12, &e.text, ui::text());
                if r.h >= 36 {
                    k.text_fit(c, Font::Small, r.x + 8, r.y + 27, r.w - 12, &e.time_label(), ui::text_dim());
                }
                self.spots.push((r.intersect(&hr), i));
            }
            // Now.
            if date == t {
                let now = time::from_epoch(time::now());
                let y = top + ((now.hour * 60 + now.min) as i32) * HOUR_H / 60;
                c.fill(Rect::new(x, y, cw, 2), COLORS[4]);
                c.fill_circle(x, y + 1, 5, COLORS[4]);
            }
        }
        c.set_clip(saved);
    }

    fn draw_card(&self, c: &mut Canvas, area: Rect) {
        let Some(d) = &self.draft else { return };
        let k = ui::kit();
        let m = Self::main(area);
        c.fill_round(m, 18, 0x6600_0000);
        let card = Self::card(area);
        ui::drop_shadow(c, card, 22, 20, 130);
        ui::panel(c, card, 22);
        let p = Self::card_parts(area);
        let hot = |h: Hot| self.hot == Some(h);
        k.text_mid(
            c,
            Font::Strong18,
            card.x + 22,
            card.y + 34,
            if d.of.is_some() { "Modifica evento" } else { "Nuovo evento" },
            ui::text(),
        );
        d.title.draw(c, p.title, "Titolo", d.field == Field::Title);
        // The day.
        let (y, mo, dd) = d.date;
        k.text_mid(c, Font::Small, card.x + 22, p.day_prev.y + 8, "Giorno", ui::text_faint());
        let day = format!("{} {} {} {}", WEEKDAYS[weekday(y, mo, dd)], dd, MONTHS[(mo as usize + 11) % 12], y);
        k.text_fit(c, Font::Strong, card.x + 22, p.day_prev.y + 26, p.day_prev.x - 10 - (card.x + 22), &day, ui::text());
        ui::icon_button(c, p.day_prev, "chevron-left", hot(Hot::DayPrev));
        ui::icon_button(c, p.day_next, "chevron-right", hot(Hot::DayNext));
        // When.
        let hover = match self.hot {
            Some(Hot::AllDay(true)) => Some(0),
            Some(Hot::AllDay(false)) => Some(1),
            _ => None,
        };
        ui::segmented_hover(c, p.seg, &["Tutto il giorno", "A un'ora"], (!d.all_day) as usize, hover);
        let x = card.x + 22;
        if d.all_day {
            k.text_mid(c, Font::Small, x, p.start.y + p.start.h / 2, "Dura tutto il giorno, senza un orario.", ui::text_faint());
        } else {
            k.text_mid(c, Font::Body, x, p.start.y + p.start.h / 2, "Dalle", ui::text_dim());
            d.start.draw(c, p.start, "9:00", d.field == Field::Start);
            k.text_mid(c, Font::Body, p.start.right() + 14, p.start.y + p.start.h / 2, "alle", ui::text_dim());
            d.end.draw(c, p.end, "10:00", d.field == Field::End);
        }
        // The colour.
        k.text_mid(c, Font::Body, x, p.colors[0].y + 15, "Colore", ui::text_dim());
        for (i, r) in p.colors.iter().enumerate() {
            let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
            if i == d.color {
                c.fill_circle(cx, cy, 15, ui::text());
                c.fill_circle(cx, cy, 13, ui::panel_top());
            } else if hot(Hot::Color(i)) {
                c.fill_circle(cx, cy, 15, ui::hover());
            }
            c.fill_circle(cx, cy, 10, COLORS[i]);
        }
        let name = COLOR_NAMES[d.color];
        k.text_mid(c, Font::Small, p.colors[COLORS.len() - 1].right() + 12, p.colors[0].y + 15, name, ui::text_faint());
        if !d.note.is_empty() {
            k.text_mid(c, Font::Small, x, p.save.y - 14, d.note, ui::WARNING);
        }
        if d.of.is_some() {
            let fill = if hot(Hot::Remove) { 0xFFDC_2626 } else { 0xFFEF_4444 };
            ui::button_color(c, p.remove, "Elimina", fill, ui::WHITE);
        }
        ui::button(c, p.cancel, "Annulla", false, hot(Hot::Cancel));
        ui::button(c, p.save, "Salva", true, hot(Hot::Save));
    }

    // ---- Doing --------------------------------------------------------

    fn press_card(&mut self, area: Rect, ax: i32, ay: i32, double: bool) -> Action {
        let h = self.hot_at(area, ax, ay);
        let p = Self::card_parts(area);
        let Some(d) = &mut self.draft else { return Action::None };
        match h {
            Some(Hot::DayPrev) => d.date = add_days(d.date, -1),
            Some(Hot::DayNext) => d.date = add_days(d.date, 1),
            Some(Hot::AllDay(on)) => {
                d.all_day = on;
                if !on {
                    d.field = Field::Start;
                    d.start.select_all();
                }
            }
            Some(Hot::Color(i)) => d.color = i,
            Some(Hot::Cancel) => self.draft = None,
            Some(Hot::Save) => {
                self.commit();
            }
            Some(Hot::Remove) => self.remove(),
            _ => {
                if p.title.contains(ax, ay) {
                    d.field = Field::Title;
                    d.title.press(p.title, ax, double);
                } else if !d.all_day && p.start.contains(ax, ay) {
                    d.field = Field::Start;
                    d.start.press(p.start, ax, double);
                } else if !d.all_day && p.end.contains(ax, ay) {
                    d.field = Field::End;
                    d.end.press(p.end, ax, double);
                } else if !Self::card(area).contains(ax, ay) {
                    // Outside the card: put away (kept if it has a title).
                    if !d.title.text.trim().is_empty() {
                        self.commit();
                    } else {
                        self.draft = None;
                    }
                }
            }
        }
        Action::Redraw
    }

    fn key_card(&mut self, ev: KeyEvent) -> Action {
        let Some(d) = &mut self.draft else { return Action::None };
        match ev.key {
            Key::Escape => self.draft = None,
            Key::Enter => {
                self.commit();
            }
            Key::Tab => {
                let order: &[Field] = if d.all_day { &[Field::Title] } else { &[Field::Title, Field::Start, Field::End] };
                let k = order.iter().position(|&f| f == d.field).unwrap_or(0);
                let n = order.len();
                d.field = order[if ev.shift { (k + n - 1) % n } else { (k + 1) % n }];
                match d.field {
                    Field::Title => d.title.select_all(),
                    Field::Start => d.start.select_all(),
                    Field::End => d.end.select_all(),
                }
            }
            // The day, from the keyboard too.
            Key::PageUp => d.date = add_days(d.date, -1),
            Key::PageDown => d.date = add_days(d.date, 1),
            _ => {
                d.note = "";
                let f = match d.field {
                    Field::Title => &mut d.title,
                    Field::Start => &mut d.start,
                    Field::End => &mut d.end,
                };
                if !f.key(&ev) {
                    return Action::None;
                }
            }
        }
        Action::Redraw
    }

    fn go(&mut self, d: i64) {
        match self.view {
            View::Month => self.shift_month(d),
            View::Week => {
                let s = add_days(self.selected, d * 7);
                self.choose(s);
            }
        }
    }
}

struct CardParts {
    title: Rect,
    day_prev: Rect,
    day_next: Rect,
    seg: Rect,
    start: Rect,
    end: Rect,
    colors: Vec<Rect>,
    save: Rect,
    cancel: Rect,
    remove: Rect,
}

impl App for Calendar {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new("Evento", alloc::vec![m::item("Nuovo evento", "calendar-plus", m::ctrl(K::Char('n')))]),
            m::Menu::new(
                "Vista",
                alloc::vec![
                    m::item("Mese", "calendar", m::ctrl(K::Char('1'))),
                    m::item("Settimana", "calendar-range", m::ctrl(K::Char('2'))),
                    m::line(),
                    m::item("Vai a oggi", "calendar-check", m::key(K::Home))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        String::from("Calendario")
    }

    fn icon(&self) -> &str {
        "calendar"
    }

    fn kind(&self) -> &'static str {
        "calendar"
    }

    fn size(&self) -> (i32, i32) {
        (1000, 640)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        self.spots.clear();
        self.wscroll = self.wscroll.clamp(0, Self::max_wscroll(area));
        self.draw_sidebar(c, area);
        self.draw_header(c, area);
        match self.view {
            View::Month => self.draw_month(c, area),
            View::Week => self.draw_week(c, area),
        }
        self.draw_card(c, area);
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        if self.draft.is_some() {
            return self.press_card(area, ax, ay, double);
        }
        match self.hot_at(area, ax, ay) {
            Some(Hot::View(i)) => self.view = if i == 0 { View::Month } else { View::Week },
            Some(Hot::Prev) => self.go(-1),
            Some(Hot::Next) => self.go(1),
            Some(Hot::Today) => self.choose(today()),
            Some(Hot::MiniPrev) => self.shift_month(-1),
            Some(Hot::MiniNext) => self.shift_month(1),
            Some(Hot::Mini(d)) => self.choose(d),
            Some(Hot::NewBtn) => self.new_event(self.selected, None),
            Some(Hot::Event(i)) => self.edit_event(i),
            Some(Hot::Day(d)) => {
                if self.view == View::Week {
                    self.selected = d;
                    let hr = Self::hours_rect(area);
                    let at = hr.contains(ax, ay).then(|| (((ay - hr.y + self.wscroll) * 60 / HOUR_H) as u32 / 30 * 30).min(23 * 60));
                    if double {
                        self.new_event(d, at);
                    }
                } else {
                    self.choose(d);
                    if double {
                        self.new_event(d, None);
                    }
                }
            }
            _ => return Action::None,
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
        if self.draft.is_some() {
            return self.key_card(ev);
        }
        if ev.ctrl {
            match ev.key {
                Key::Char('1') => self.view = View::Month,
                Key::Char('2') => self.view = View::Week,
                Key::Char('n' | 'N') => self.new_event(self.selected, None),
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        match ev.key {
            Key::Left => self.choose(add_days(self.selected, -1)),
            Key::Right => self.choose(add_days(self.selected, 1)),
            Key::Up => self.choose(add_days(self.selected, -7)),
            Key::Down => self.choose(add_days(self.selected, 7)),
            Key::PageUp => self.go(-1),
            Key::PageDown => self.go(1),
            Key::Home | Key::Char('t' | 'T') => self.choose(today()),
            Key::Enter | Key::Char('n' | 'N') => self.new_event(self.selected, None),
            Key::Char('m' | 'M') => self.view = View::Month,
            Key::Char('s' | 'S') => self.view = View::Week,
            _ => return Action::None,
        }
        Action::Redraw
    }

    fn scroll(&mut self, lines: i32) -> bool {
        if self.draft.is_some() {
            return false;
        }
        match self.view {
            View::Week => {
                let before = self.wscroll;
                self.wscroll = (self.wscroll + lines * 40).max(0);
                self.wscroll != before
            }
            View::Month => {
                self.shift_month(lines.signum() as i64);
                true
            }
        }
    }

    /// Sideways: the next or the previous month or week.
    fn hscroll(&mut self, cols: i32) -> bool {
        if self.draft.is_some() {
            return false;
        }
        let d = self.flick.step(cols, time::uptime_ms());
        if d != 0 {
            self.go(d);
        }
        d != 0
    }

    fn tick(&mut self) -> bool {
        // The line of now moves, a minute at a time; and the caret blinks
        // in the card's fields.
        let m = time::now() / 60;
        if m != self.minute {
            self.minute = m;
            return self.view == View::Week;
        }
        false
    }
}
