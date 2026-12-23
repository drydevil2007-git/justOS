//! Note: notes in `sys:/home/Note`, one text file each. The first line is
//! the title; everything is saved as you type.
//!
//! On the left the notes, the pinned ones first and then by when they were
//! written (Oggi, Ieri, Ultimi 7 giorni...), with a search over all their
//! text: the line that matches shows under the title and the words are lit
//! in the note. On the right the note, with buttons for a list, pinning,
//! the bin and a new note, and the words it has.
//!
//! - Ctrl+N a new note, Ctrl+F the search, Esc out of it.
//! - Alt+Su and Alt+Giù the note before and after.
//! - Ctrl+P pins or unpins, Ctrl+L makes the lines a list, Ctrl+Canc moves
//!   the note to the bin (after asking).
//! - Lists go on by themselves: Invio after "• ", "- " or "1. " starts the
//!   next item, Invio on an empty item ends the list.

use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::textarea::TextArea;
use crate::gui::ui;
use crate::gui::wm::{self, Action, App};
use crate::time;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const DIR: &str = "sys:/home/Note";
/// The pinned notes (one file name a line).
const PINS: &str = "sys:/home/.cache/notes-pinned";
const SIDEBAR: i32 = 270;
const HEAD_H: i32 = 34;
const ROW_H: i32 = 62;
const ROW_STEP: i32 = 64;
const STATUS_H: i32 = 34;
/// The list starts under the search field.
const LIST_TOP: i32 = 62;

struct NoteFile {
    path: String,
    /// Its whole text.
    text: String,
    title: String,
    preview: String,
    modified: u64,
    pinned: bool,
}

/// A line of the list: a group's heading or a note.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Head(&'static str),
    Note(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    List,
    Pin,
    Bin,
    New,
    NewSide,
    Cancel,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Btn(Btn),
    Note(usize),
}

fn summary(text: &str) -> (String, String) {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let title = lines.next().unwrap_or("Nuova nota");
    let preview = lines.next().unwrap_or("Nessun altro testo");
    (String::from(title), String::from(preview))
}

/// The note written last, for the desktop's widget: its title, its first
/// lines after the title and when ("oggi 14:05").
pub fn latest() -> Option<(String, Vec<String>, String)> {
    let dir = fs::abs(DIR).ok()?;
    let (e, st) = fs::list_dir(&dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|(e, st)| st.kind == justfs::Kind::File && e.name.ends_with(".txt"))
        .max_by_key(|(_, st)| st.modified)?;
    let text = fs::read_file(&dir.join(&e.name)).map(|b| String::from(String::from_utf8_lossy(&b))).unwrap_or_default();
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let title = String::from(lines.next().unwrap_or("Nuova nota"));
    Some((title, lines.take(6).map(String::from).collect(), when(st.modified)))
}

/// "oggi 14:05", "ieri", "12/03/26".
pub fn when(secs: u64) -> String {
    let d = time::from_epoch(time::local(secs));
    match days_ago(secs) {
        0 => format!("{:02}:{:02}", d.hour, d.min),
        1 => String::from("ieri"),
        _ => format!("{:02}/{:02}/{:02}", d.day, d.month, d.year % 100),
    }
}

/// How many days before today `secs` (UTC) was, by the calendar.
fn days_ago(secs: u64) -> u64 {
    let d = time::from_epoch(time::local(secs));
    let now = time::from_epoch(time::now());
    let days = |x: &time::DateTime| time::to_epoch(x.year, x.month, x.day, 12, 0, 0) / 86_400;
    days(&now).saturating_sub(days(&d))
}

/// Where `q` (lower case) is in `text`: the line, trimmed.
fn line_with(text: &str, q: &str) -> Option<String> {
    text.lines().find(|l| l.to_lowercase().contains(q)).map(|l| String::from(l.trim()))
}

pub struct Notes {
    list: Vec<NoteFile>,
    current: Option<usize>,
    area: TextArea,
    search: String,
    searching: bool,
    /// When the text changed last (saved a moment later).
    edited: Option<u64>,
    /// The list, scrolled by this many pixels.
    scroll: i32,
    hot: Option<Hot>,
    /// The pointer is over the list (the wheel scrolls it).
    over_list: bool,
    tr: Rect,
    /// The note to move to the bin, once confirmed.
    confirm: Option<usize>,
    /// Saved at the last tick: all of it is drawn again (the list, the
    /// status), not just the caret.
    saved_now: bool,
}

impl Notes {
    pub fn new() -> Notes {
        if let Ok(p) = fs::abs(DIR) {
            if !fs::exists(&p) {
                let _ = fs::make_dir(&p);
                // The first note, in the language of the interface: it is the user's text.
                let (name, text) = match justlang::current() {
                    justlang::Lang::It => (
                        "Benvenuto.txt",
                        "Benvenuto in Note\n\nScrivi qui le tue idee: la prima riga diventa il titolo e tutto si salva da solo.\n\nQualche scorciatoia:\n• Ctrl+N una nota nuova\n• Ctrl+F cerca in tutte le note\n• Ctrl+L fa un elenco puntato\n• Ctrl+P fissa la nota in cima\n",
                    ),
                    justlang::Lang::En => (
                        "Welcome.txt",
                        "Welcome to Notes\n\nWrite your ideas here: the first line becomes the title and everything saves by itself.\n\nA few shortcuts:\n• Ctrl+N a new note\n• Ctrl+F search all notes\n• Ctrl+L a bulleted list\n• Ctrl+P pin the note to the top\n",
                    ),
                    justlang::Lang::De => (
                        "Willkommen.txt",
                        "Willkommen in Notizen\n\nSchreib hier deine Ideen auf: Die erste Zeile wird zum Titel und alles speichert sich von selbst.\n\nEin paar Tastenkürzel:\n• Strg+N eine neue Notiz\n• Strg+F alle Notizen durchsuchen\n• Strg+L eine Aufzählung\n• Strg+P die Notiz oben anheften\n",
                    ),
                };
                let _ = fs::write_file(&p.join(name), text.as_bytes());
            }
        }
        let mut n = Notes {
            list: Vec::new(),
            current: None,
            area: TextArea::new(""),
            search: String::new(),
            searching: false,
            edited: None,
            scroll: 0,
            hot: None,
            over_list: false,
            tr: Rect::new(0, 0, 400, 400),
            confirm: None,
            saved_now: false,
        };
        n.area.placeholder = "Scrivi una nota…";
        n.area.set_font(Font::Text16);
        n.area.lists = true;
        n.reload();
        if let Some(&Line::Note(i)) = n.lines().iter().map(|(_, l)| l).find(|l| matches!(l, Line::Note(_))) {
            n.select(i);
        }
        n
    }

    // ---- The notes ----------------------------------------------------

    fn pins() -> Vec<String> {
        fs::abs(PINS)
            .and_then(|p| fs::read_file(&p))
            .map(|b| String::from_utf8_lossy(&b).lines().filter(|l| !l.is_empty()).map(String::from).collect())
            .unwrap_or_default()
    }

    fn write_pins(&self) {
        let mut out = String::new();
        for n in self.list.iter().filter(|n| n.pinned) {
            out.push_str(n.path.rsplit('/').next().unwrap_or(&n.path));
            out.push('\n');
        }
        if let Ok(dir) = fs::abs("sys:/home/.cache") {
            if !fs::exists(&dir) {
                let _ = fs::make_dir(&dir);
            }
        }
        if let Ok(p) = fs::abs(PINS) {
            let _ = fs::write_file(&p, out.as_bytes());
        }
    }

    fn reload(&mut self) {
        let current = self.current.and_then(|i| self.list.get(i)).map(|n| n.path.clone());
        let pins = Self::pins();
        let mut list = Vec::new();
        if let Ok(dir) = fs::abs(DIR) {
            for (e, st) in fs::list_dir(&dir).unwrap_or_default() {
                if st.kind != justfs::Kind::File || !e.name.ends_with(".txt") {
                    continue;
                }
                let p = dir.join(&e.name);
                let text = fs::read_file(&p).map(|b| String::from(String::from_utf8_lossy(&b))).unwrap_or_default();
                let (title, preview) = summary(&text);
                let pinned = pins.contains(&e.name);
                list.push(NoteFile { path: format!("{DIR}/{}", e.name), text, title, preview, modified: st.modified, pinned });
            }
        }
        list.sort_by_key(|n| core::cmp::Reverse(n.modified));
        self.list = list;
        self.current = current.and_then(|c| self.list.iter().position(|n| n.path == c));
    }

    /// The notes the search lets through.
    fn matches(&self, i: usize) -> bool {
        let q = self.search.trim().to_lowercase();
        q.is_empty() || self.list[i].text.to_lowercase().contains(&q)
    }

    /// The list as drawn: the pinned notes, then the others by when, each
    /// group under its heading; with each line's top (from the list's).
    fn lines(&self) -> Vec<(i32, Line)> {
        const GROUPS: [&str; 6] = ["Fissate", "Oggi", "Ieri", "Ultimi 7 giorni", "Ultimi 30 giorni", "Prima"];
        let group = |n: &NoteFile| -> usize {
            if n.pinned {
                return 0;
            }
            match days_ago(n.modified) {
                0 => 1,
                1 => 2,
                2..=6 => 3,
                7..=29 => 4,
                _ => 5,
            }
        };
        let mut out = Vec::new();
        let mut y = 0;
        for (g, name) in GROUPS.iter().enumerate() {
            let notes: Vec<usize> = (0..self.list.len()).filter(|&i| group(&self.list[i]) == g && self.matches(i)).collect();
            if notes.is_empty() {
                continue;
            }
            out.push((y, Line::Head(name)));
            y += HEAD_H;
            for i in notes {
                out.push((y, Line::Note(i)));
                y += ROW_STEP;
            }
        }
        out
    }

    fn order(&self) -> Vec<usize> {
        self.lines()
            .into_iter()
            .filter_map(|(_, l)| match l {
                Line::Note(i) => Some(i),
                Line::Head(_) => None,
            })
            .collect()
    }

    fn save(&mut self) {
        self.edited = None;
        let Some(i) = self.current else { return };
        let path = self.list[i].path.clone();
        let text = self.area.text();
        if let Ok(p) = fs::abs(&path) {
            let _ = fs::write_file(&p, text.as_bytes());
        }
        self.area.mark_saved();
        let (title, preview) = summary(&text);
        let n = &mut self.list[i];
        n.title = title;
        n.preview = preview;
        n.text = text;
        n.modified = time::utc();
    }

    fn select(&mut self, i: usize) {
        if self.edited.is_some() {
            self.save();
        }
        let Some(n) = self.list.get(i) else { return };
        let text = n.text.clone();
        self.area.set_text(&text);
        // What is typed goes on after the note, not before its title.
        self.area.caret_to_end();
        self.current = Some(i);
        self.light();
        // The first word found, in view.
        if let Some(&(a, b)) = self.area.marks.first() {
            self.area.select(a, b);
            self.area.found = Some(0);
        }
        self.show(i);
    }

    /// The words searched for, lit in the note.
    fn light(&mut self) {
        let q = self.search.trim();
        self.area.marks = if q.is_empty() { Vec::new() } else { self.area.find_all(q, false) };
        self.area.found = None;
    }

    fn new_note(&mut self) {
        if self.edited.is_some() {
            self.save();
        }
        let path = super::textedit::free_name(DIR, "Nota", "txt");
        if let Ok(p) = fs::abs(&path) {
            let _ = fs::write_file(&p, b"");
        }
        self.list.insert(
            0,
            NoteFile {
                path,
                text: String::new(),
                title: String::from("Nuova nota"),
                preview: String::from("Nessun altro testo"),
                modified: time::utc(),
                pinned: false,
            },
        );
        if let Some(c) = self.confirm.as_mut() {
            *c += 1;
        }
        self.current = Some(0);
        self.area.set_text("");
        self.search.clear();
        self.searching = false;
        self.scroll = 0;
        self.show(0);
    }

    fn toggle_pin(&mut self) {
        let Some(i) = self.current else { return };
        self.list[i].pinned = !self.list[i].pinned;
        self.write_pins();
        self.show(i);
    }

    fn delete(&mut self, i: usize) {
        if i >= self.list.len() {
            return;
        }
        let order = self.order();
        let k = order.iter().position(|&n| n == i).unwrap_or(0);
        let n = self.list.remove(i);
        // To the bin, so it can come back.
        if let (Ok(from), Ok(bin)) = (fs::abs(&n.path), fs::abs("sys:/home/Cestino")) {
            if !n.text.trim().is_empty() {
                if !fs::exists(&bin) {
                    let _ = fs::make_dir(&bin);
                }
                let name = from.name();
                let to = bin.join(name);
                if fs::rename(&from, &to).is_err() {
                    let _ = fs::remove(&from);
                }
            } else {
                let _ = fs::remove(&from);
            }
        }
        if n.pinned {
            self.write_pins();
        }
        self.edited = None;
        self.current = None;
        // The next one in the list (or the one before, at the end).
        let order = self.order();
        match order.get(k).or(order.last()) {
            Some(&j) => self.select(j),
            None => self.area.set_text(""),
        }
    }

    /// The note before or after the current one, in the list's order.
    fn step(&mut self, d: i32) {
        let order = self.order();
        if order.is_empty() {
            return;
        }
        let k = match self.current.and_then(|c| order.iter().position(|&n| n == c)) {
            Some(k) => (k as i32 + d).clamp(0, order.len() as i32 - 1) as usize,
            None => 0,
        };
        self.select(order[k]);
    }

    // ---- Where things are ---------------------------------------------

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    fn search_rect(area: Rect) -> Rect {
        Rect::new(area.x + 14, area.y + 12, SIDEBAR - 28, 38)
    }

    fn list_rect(area: Rect) -> Rect {
        Rect::new(area.x + 10, area.y + LIST_TOP, SIDEBAR - 20, area.h - LIST_TOP - 66)
    }

    fn btn(area: Rect, b: Btn) -> Rect {
        let m = Self::main(area);
        let at = |k: i32| Rect::new(m.right() - 18 - 36 - k * 42, m.y + 14, 36, 36);
        match b {
            Btn::New => at(0),
            Btn::Bin => at(1),
            Btn::Pin => at(2),
            Btn::List => at(3),
            Btn::NewSide => Rect::new(area.x + 16, area.bottom() - 16 - 36, SIDEBAR - 32, 36),
            Btn::Cancel | Btn::Delete => {
                let (_, no, yes) = Self::confirm_rects(area);
                if b == Btn::Cancel {
                    no
                } else {
                    yes
                }
            }
        }
    }

    fn text_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 16, m.y + 62, m.w - 32, m.h - 62 - STATUS_H - 6)
    }

    fn confirm_rects(area: Rect) -> (Rect, Rect, Rect) {
        let m = Self::main(area);
        let card = Rect::new(m.x + (m.w - 380) / 2, m.y + (m.h - 168) / 2, 380, 168);
        let yes = Rect::new(card.right() - 20 - 120, card.bottom() - 20 - 36, 120, 36);
        let no = Rect::new(yes.x - 10 - 100, yes.y, 100, 36);
        (card, no, yes)
    }

    fn note_at(&self, area: Rect, ax: i32, ay: i32) -> Option<usize> {
        let lr = Self::list_rect(area);
        if !lr.contains(ax, ay) {
            return None;
        }
        let y = ay - lr.y + self.scroll;
        self.lines().into_iter().find_map(|(top, l)| match l {
            Line::Note(i) if y >= top && y < top + ROW_H => Some(i),
            _ => None,
        })
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if self.confirm.is_some() {
            return [Btn::Cancel, Btn::Delete].into_iter().find(|&b| Self::btn(area, b).contains(ax, ay)).map(Hot::Btn);
        }
        let mut btns = alloc::vec![Btn::NewSide, Btn::New];
        if self.current.is_some() {
            btns.extend([Btn::Bin, Btn::Pin, Btn::List]);
        }
        if let Some(b) = btns.into_iter().find(|&b| Self::btn(area, b).contains(ax, ay)) {
            return Some(Hot::Btn(b));
        }
        self.note_at(area, ax, ay).map(Hot::Note)
    }

    fn max_scroll(&self, area: Rect) -> i32 {
        let h = self.lines().last().map_or(0, |&(y, _)| y + ROW_STEP);
        (h - Self::list_rect(area).h).max(0)
    }

    /// Scrolls the list so the note `i` shows (at the last size drawn).
    fn show(&mut self, i: usize) {
        let Some(&(y, _)) = self.lines().iter().find(|(_, l)| *l == Line::Note(i)) else { return };
        let h = self.tr.h + 62 + STATUS_H + 6 - LIST_TOP - 66;
        if y < self.scroll + HEAD_H {
            self.scroll = (y - HEAD_H).max(0);
        } else if y + ROW_H > self.scroll + h {
            self.scroll = y + ROW_H - h;
        }
    }

    // ---- Drawing ------------------------------------------------------

    fn draw_list(&self, c: &mut Canvas, area: Rect, focused: bool) {
        let k = ui::kit();
        ui::search_field(c, Self::search_rect(area), &self.search, "Cerca nelle note", self.searching && focused);
        let lr = Self::list_rect(area);
        let saved = c.clip();
        c.set_clip(saved.intersect(&lr));
        let lines = self.lines();
        if lines.is_empty() {
            let (title, body) = if self.search.trim().is_empty() {
                ("Nessuna nota", String::from("Premi Nuova nota per cominciare."))
            } else {
                ("Nessun risultato", format!("Nessuna nota contiene «{}».", self.search.trim()))
            };
            let r = Rect::new(lr.x + 8, lr.y + 30, lr.w - 16, 140);
            k.empty(c, r, ui::symbol("notebook-pen"), title, Some(&body));
        }
        let q = self.search.trim().to_lowercase();
        for (top, l) in lines {
            let y = lr.y + top - self.scroll;
            if y > lr.bottom() || y + ROW_STEP < lr.y {
                continue;
            }
            match l {
                Line::Head(name) => {
                    k.caps(c, Font::Caps, lr.x + 16, y + HEAD_H / 2 + 2, name, 2, ui::text_faint());
                }
                Line::Note(i) => {
                    let n = &self.list[i];
                    let r = Rect::new(lr.x, y, lr.w, ROW_H);
                    let on = self.current == Some(i);
                    if on {
                        c.fill_round(r, 16, ui::sel());
                    } else if self.hot == Some(Hot::Note(i)) {
                        c.fill_round(r, 16, ui::hover());
                    }
                    let mut tw = r.w - 32;
                    if n.pinned {
                        k.icon(c, "pin", 14, r.right() - 28, r.y + 13, ui::text_faint());
                        tw -= 20;
                    }
                    k.text_fit(c, Font::Strong, r.x + 16, r.y + 21, tw, &n.title, ui::text());
                    let date = when(n.modified);
                    let w = k.text_mid(c, Font::Small, r.x + 16, r.y + 43, &date, if on { ui::text() } else { ui::text_dim() });
                    let rest = if q.is_empty() { None } else { line_with(&n.text, &q) };
                    let rest = rest.as_deref().unwrap_or(&n.preview);
                    k.text_fit(
                        c,
                        Font::Small,
                        r.x + 24 + w,
                        r.y + 43,
                        r.w - 40 - w,
                        rest,
                        if on { ui::text_dim() } else { ui::text_faint() },
                    );
                }
            }
        }
        c.set_clip(saved);
        // A shade where the list goes on below.
        if self.scroll < self.max_scroll(area) {
            c.fill(Rect::new(lr.x + 12, lr.bottom() - 1, lr.w - 24, 1), ui::line());
        }
        ui::button(c, Self::btn(area, Btn::NewSide), "Nuova nota", false, self.hot == Some(Hot::Btn(Btn::NewSide)));
    }

    fn draw_note(&mut self, c: &mut Canvas, area: Rect, focused: bool) {
        let k = ui::kit();
        let m = Self::main(area);
        let hot = |b: Btn| self.hot == Some(Hot::Btn(b));
        ui::icon_button(c, Self::btn(area, Btn::New), "square-pen", hot(Btn::New));
        let Some(i) = self.current else {
            let r = Rect::new(m.x + 40, m.y + m.h / 2 - 90, m.w - 80, 160);
            k.empty(
                c,
                r,
                ui::symbol("notebook-pen"),
                "Nessuna nota aperta",
                Some("Scegline una a sinistra, o scrivi: la nota nasce da sola."),
            );
            return;
        };
        let pinned = self.list[i].pinned;
        for (b, icon) in [(Btn::List, "list"), (Btn::Pin, if pinned { "pin-off" } else { "pin" }), (Btn::Bin, "trash-2")] {
            ui::icon_button(c, Self::btn(area, b), icon, hot(b));
        }
        let d = time::from_epoch(time::local(self.list[i].modified));
        let month = super::super::desktop::MONTHS[(d.month as usize + 11) % 12].to_lowercase();
        let date = format!("{} {} {}, {:02}:{:02}", d.day, month, d.year, d.hour, d.min);
        let x = m.x + 22;
        let w = Self::btn(area, Btn::List).x - 16 - x;
        k.text_fit(c, Font::Small, x, m.y + 24, w, if pinned { "Nota fissata" } else { "Ultima modifica" }, ui::text_faint());
        k.text_fit(c, Font::Strong, x, m.y + 42, w, &date, ui::text());
        let tr = Self::text_rect(area);
        self.tr = tr;
        ui::well_pane(c, tr, 16);
        self.area.draw(c, tr, focused && !self.searching && self.confirm.is_none());
        // The status line.
        let (words, chars) = self.area.counts();
        let y = m.bottom() - STATUS_H / 2 - 4;
        let left = format!(
            "{words} {} · {chars} {}",
            justlang::tr(if words == 1 { "parola" } else { "parole" }),
            justlang::tr(if chars == 1 { "carattere" } else { "caratteri" })
        );
        k.text_mid(c, Font::Small, m.x + 22, y, &left, ui::text_dim());
        let found = self.area.marks.len();
        let right = if found > 0 {
            format!("{found} {} «{}»", justlang::tr(if found == 1 { "volta" } else { "volte" }), self.search.trim())
        } else if self.edited.is_some() {
            String::from("Salvataggio…")
        } else {
            String::from("Salvata")
        };
        let rw = text::width(Font::Small, &right);
        k.text_mid(c, Font::Small, m.right() - 22 - rw, y, &right, if found > 0 { ui::text_dim() } else { ui::text_faint() });
    }

    fn draw_confirm(&self, c: &mut Canvas, area: Rect) {
        let Some(i) = self.confirm else { return };
        let Some(n) = self.list.get(i) else { return };
        let k = ui::kit();
        let m = Self::main(area);
        c.fill_round(m, 18, 0x6600_0000);
        let (card, no, yes) = Self::confirm_rects(area);
        ui::drop_shadow(c, card, 20, 18, 120);
        ui::panel(c, card, 20);
        k.text_fit(c, Font::Strong, card.x + 20, card.y + 30, card.w - 40, &format!("Eliminare «{}»?", n.title), ui::text());
        let body = "La nota va nel Cestino: da lì si può ancora rimettere a posto.";
        for (i, l) in text::wrap(Font::Small, body, card.w - 40).iter().enumerate().take(2) {
            k.text_mid(c, Font::Small, card.x + 20, card.y + 58 + i as i32 * 18, l, ui::text_dim());
        }
        ui::button(c, no, "Annulla", false, self.hot == Some(Hot::Btn(Btn::Cancel)));
        let fill = if self.hot == Some(Hot::Btn(Btn::Delete)) { 0xFFDC_2626 } else { 0xFFEF_4444 };
        ui::button_color(c, yes, "Elimina", fill, ui::WHITE);
    }

    /// After the text changed: saved soon, the list follows.
    fn edited(&mut self) {
        if !self.area.dirty {
            return;
        }
        self.edited = Some(time::uptime_ms());
        if let Some(i) = self.current {
            let text = self.area.text();
            let (title, preview) = summary(&text);
            let n = &mut self.list[i];
            n.title = title;
            n.preview = preview;
            n.text = text;
        }
    }
}

impl App for Notes {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "Nota",
                alloc::vec![
                    m::item("Nuova nota", "square-pen", m::ctrl(K::Char('n'))),
                    m::item("Fissa in alto", "pin", m::ctrl(K::Char('p'))),
                    m::line(),
                    m::item("Elimina la nota", "trash-2", m::ctrl(K::Delete))
                ]
            ),
            m::Menu::new(
                "Modifica",
                alloc::vec![
                    m::item("Annulla", "undo-2", m::ctrl(K::Char('z'))),
                    m::item("Ripeti", "redo-2", m::ctrl(K::Char('y'))),
                    m::line(),
                    m::item("Taglia", "scissors", m::ctrl(K::Char('x'))),
                    m::item("Copia", "copy", m::ctrl(K::Char('c'))),
                    m::item("Incolla", "clipboard", m::ctrl(K::Char('v'))),
                    m::item("Seleziona tutto", "text-select", m::ctrl(K::Char('a'))),
                    m::line(),
                    m::item("Elenco puntato", "list", m::ctrl(K::Char('l'))),
                    m::item("Cerca", "search", m::ctrl(K::Char('f')))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        String::from("Note")
    }

    fn icon(&self) -> &str {
        "notes"
    }

    fn kind(&self) -> &'static str {
        "notes"
    }

    fn size(&self) -> (i32, i32) {
        (900, 600)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, focused: bool) {
        self.scroll = self.scroll.min(self.max_scroll(area));
        self.draw_list(c, area, focused);
        self.draw_note(c, area, focused);
        self.draw_confirm(c, area);
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        if let Some(i) = self.confirm {
            match self.hot_at(area, ax, ay) {
                Some(Hot::Btn(Btn::Delete)) => {
                    self.confirm = None;
                    self.delete(i);
                }
                Some(Hot::Btn(Btn::Cancel)) => self.confirm = None,
                _ => {}
            }
            return Action::Redraw;
        }
        match self.hot_at(area, ax, ay) {
            Some(Hot::Btn(Btn::New | Btn::NewSide)) => self.new_note(),
            Some(Hot::Btn(Btn::Bin)) => self.confirm = self.current,
            Some(Hot::Btn(Btn::Pin)) => self.toggle_pin(),
            Some(Hot::Btn(Btn::List)) => {
                self.searching = false;
                self.area.toggle_bullet();
                self.edited();
            }
            Some(Hot::Note(i)) => {
                self.searching = false;
                self.select(i);
            }
            Some(Hot::Btn(_)) => {}
            None => {
                if Self::search_rect(area).contains(ax, ay) {
                    self.searching = true;
                    return Action::Redraw;
                }
                let tr = Self::text_rect(area);
                if !tr.contains(ax, ay) {
                    return Action::None;
                }
                self.searching = false;
                if self.current.is_none() {
                    self.new_note();
                }
                let (_, _, shift) = crate::dev::input::mods();
                self.area.press(tr, ax, ay, double, shift);
            }
        }
        Action::Redraw
    }

    fn drag(&mut self, x: i32, y: i32, area: Rect) -> bool {
        self.confirm.is_none() && self.area.drag(Self::text_rect(area), area.x + x, area.y + y)
    }

    fn release(&mut self, _area: Rect) -> Action {
        self.area.release();
        Action::None
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let h = at.and_then(|(x, y)| self.hot_at(area, area.x + x, area.y + y));
        self.over_list = at.is_some_and(|(x, _)| x < SIDEBAR);
        let changed = h != self.hot;
        self.hot = h;
        changed
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        if let Some(i) = self.confirm {
            match ev.key {
                Key::Escape => self.confirm = None,
                Key::Enter => {
                    self.confirm = None;
                    self.delete(i);
                }
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        if ev.ctrl {
            match ev.key {
                Key::Char('n' | 'N') => self.new_note(),
                Key::Char('f' | 'F') => self.searching = true,
                Key::Char('p' | 'P') => self.toggle_pin(),
                Key::Char('l' | 'L') if self.current.is_some() => {
                    self.area.toggle_bullet();
                    self.edited();
                }
                Key::Delete | Key::Backspace if ev.shift || ev.key == Key::Delete => self.confirm = self.current,
                _ if !self.searching => {
                    if self.current.is_some() && self.area.key(ev, self.tr) {
                        self.edited();
                        return Action::Redraw;
                    }
                    return Action::None;
                }
                _ => {
                    ui::edit_text(&mut self.search, &ev, 60);
                }
            }
            return Action::Redraw;
        }
        if ev.alt && matches!(ev.key, Key::Up | Key::Down) {
            self.step(if ev.key == Key::Up { -1 } else { 1 });
            return Action::Redraw;
        }
        if self.searching {
            match ev.key {
                Key::Escape => {
                    self.search.clear();
                    self.searching = false;
                    self.light();
                }
                // Into the first note found.
                Key::Enter | Key::Down => {
                    self.searching = false;
                    if let Some(&i) = self.order().first() {
                        self.select(i);
                    }
                }
                _ => {
                    if !ui::edit_text(&mut self.search, &ev, 60) {
                        return Action::None;
                    }
                    self.scroll = 0;
                    self.light();
                }
            }
            return Action::Redraw;
        }
        if ev.key == Key::Escape && !self.search.is_empty() {
            self.search.clear();
            self.light();
            return Action::Redraw;
        }
        if self.current.is_none() {
            if matches!(ev.key, Key::Char(_) | Key::Enter) {
                self.new_note();
            } else {
                return Action::None;
            }
        }
        if self.area.key(ev, self.tr) {
            self.edited();
            return Action::Redraw;
        }
        Action::None
    }

    fn scroll(&mut self, lines: i32) -> bool {
        if self.over_list {
            let before = self.scroll;
            self.scroll = (self.scroll + lines * 40).max(0);
            return self.scroll != before;
        }
        self.area.scroll_by(lines)
    }

    fn tick(&mut self) -> bool {
        let mut redraw = false;
        if self.edited.is_some_and(|t| time::uptime_ms() - t > 800) {
            self.save();
            self.saved_now = true;
            redraw = true;
        }
        self.area.tick() || redraw
    }

    fn changed(&mut self, _area: Rect) -> Option<Rect> {
        if core::mem::take(&mut self.saved_now) {
            return None;
        }
        Some(self.area.caret())
    }

    fn refresh(&mut self) {
        if self.edited.is_none() {
            self.reload();
        }
    }

    fn close(&mut self) {
        if self.edited.is_some() {
            self.save();
        }
        // Empty notes are not kept.
        for n in &self.list {
            if let Ok(p) = fs::abs(&n.path) {
                if fs::stat(&p).is_ok_and(|s| s.size == 0) {
                    let _ = fs::remove(&p);
                }
            }
        }
    }
}
