//! Editor di testo: plain text files, in just UI.
//!
//! On the left the files opened lately (a click opens one here), on the
//! right the file: its name and where it is, the buttons (undo, redo, find,
//! the view's menu, save), the text in a pane and a status line with the
//! line and column, the words and whether it is saved.
//!
//! - Ctrl+F finds (the words found lit, Invio or F3 the next one), Ctrl+H
//!   also replaces (one or all), Ctrl+G goes to a line.
//! - Ctrl+Z and Ctrl+Y (or Ctrl+Maiusc+Z) undo and redo, a word at a time.
//! - Ctrl+più and Ctrl+meno make the text bigger and smaller, Ctrl+0 as it
//!   was; the view's menu also has the monospaced face and the line numbers
//!   (on by themselves for code).
//! - Ctrl+N a new window, Ctrl+O opens, Ctrl+S saves, Ctrl+Maiusc+S saves
//!   with another name. Changes are saved when the window closes, as on
//!   macOS; an untitled text goes to Documenti.

use super::picker::{Picked, Picker};
use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::textarea::TextArea;
use crate::gui::ui::{self, LineEdit};
use crate::gui::wm::{self, Action, App};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const SIDEBAR: i32 = 220;
const HEADER: i32 = 68;
/// The find bar, with and without the replace row.
const FIND_H: i32 = 48;
const REPLACE_H: i32 = 44;
const STATUS_H: i32 = 34;
/// A recent file's row in the sidebar, and the step to the next.
const RECENT_H: i32 = 46;
const RECENT_STEP: i32 = 49;
/// Recent files kept.
const RECENT: usize = 12;
const MENU_ROW: i32 = 36;
/// Keep accidental large files from expanding into a much larger `Vec<char>`.
const MAX_TEXT_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Where the recent files and the view are remembered.
const STATE: &str = "sys:/home/.cache/editor";
/// The sizes of the text, from the smallest.
const SIZES: [Font; 5] = [Font::Small, Font::Body, Font::Text16, Font::Text20, Font::Text24];
/// Files whose lines are numbered (and kept indented) by themselves.
const CODE: &[&str] = &["rs", "c", "h", "py", "sh", "js", "jt", "json", "toml", "html", "css", "ini", "cfg", "as", "arcs", "arc"];

enum LoadError {
    Fs(fs::Error),
    TooLarge,
    NotText,
}

fn read_editor_file(path: &str) -> core::result::Result<String, LoadError> {
    let path = fs::abs(path).map_err(LoadError::Fs)?;
    let stat = fs::stat(&path).map_err(LoadError::Fs)?;
    if stat.size > MAX_TEXT_FILE_BYTES {
        return Err(LoadError::TooLarge);
    }
    let bytes = fs::read_file(&path).map_err(LoadError::Fs)?;
    if bytes.len() as u64 > MAX_TEXT_FILE_BYTES {
        return Err(LoadError::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|_| LoadError::NotText)?;
    if text.contains('\0') {
        return Err(LoadError::NotText);
    }
    Ok(text)
}

/// A file name not taken yet in `dir`: "Senza titolo.txt", "Senza titolo 2.txt"...
pub fn free_name(dir: &str, stem: &str, ext: &str) -> String {
    for n in 1..1000 {
        let name = if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} {n}.{ext}") };
        let path = format!("{dir}/{name}");
        if !fs::abs(&path).is_ok_and(|p| fs::exists(&p)) {
            return path;
        }
    }
    format!("{dir}/{stem}.{ext}")
}

/// What the find bar is doing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Bar {
    Find,
    Replace,
    Line,
}

/// Which field of the bar takes the keys.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Text,
    Find,
    With,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Undo,
    Redo,
    Find,
    View,
    Save,
    Prev,
    Next,
    Case,
    CloseBar,
    ReplaceOne,
    ReplaceAll,
    OpenFile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Btn(Btn),
    Recent(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Do {
    New,
    Open,
    SaveAs,
    Bigger,
    Smaller,
    Mono,
    Numbers,
}

pub struct TextEdit {
    path: Option<String>,
    area: TextArea,
    picker: Option<Picker>,
    note: String,
    note_warning: bool,
    /// Where the text was drawn last.
    tr: Rect,
    recent: Vec<String>,
    size: usize,
    mono: bool,
    /// Line numbers, when chosen (code has them anyway).
    numbers: bool,
    bar: Option<Bar>,
    field: Field,
    find: LineEdit,
    with: LineEdit,
    case: bool,
    hot: Option<Hot>,
    menu: Option<(Rect, Vec<(String, Do)>)>,
    hover_menu: Option<usize>,
}

impl TextEdit {
    pub fn new(path: Option<&str>) -> TextEdit {
        let mut t = TextEdit {
            path: None,
            area: TextArea::new(""),
            picker: None,
            note: String::new(),
            note_warning: false,
            tr: Rect::new(0, 0, 660, 400),
            recent: Vec::new(),
            size: 1,
            mono: false,
            numbers: false,
            bar: None,
            field: Field::Text,
            find: LineEdit::new("", 80),
            with: LineEdit::new("", 80),
            case: false,
            hot: None,
            menu: None,
            hover_menu: None,
        };
        t.area.placeholder = "Scrivi qui…";
        t.area.auto_indent = true;
        t.read_state();
        if let Some(p) = path {
            t.load(p);
        }
        t.apply_view();
        t
    }

    // ---- What is remembered -------------------------------------------

    fn read_state(&mut self) {
        let Ok(data) = fs::abs(STATE).and_then(|p| fs::read_file(&p)) else { return };
        for line in String::from_utf8_lossy(&data).lines() {
            match line.split_once('=') {
                Some(("size", v)) => self.size = v.parse().unwrap_or(1).min(SIZES.len() - 1),
                Some(("mono", v)) => self.mono = v == "1",
                Some(("numbers", v)) => self.numbers = v == "1",
                Some(("recent", v)) if !v.is_empty() => self.recent.push(String::from(v)),
                _ => {}
            }
        }
        self.recent.truncate(RECENT);
    }

    fn write_state(&self) {
        let mut out = format!("size={}\nmono={}\nnumbers={}\n", self.size, self.mono as u8, self.numbers as u8);
        for r in &self.recent {
            out.push_str("recent=");
            out.push_str(r);
            out.push('\n');
        }
        if let Ok(dir) = fs::abs("sys:/home/.cache") {
            if !fs::exists(&dir) {
                let _ = fs::make_dir(&dir);
            }
        }
        if let Ok(p) = fs::abs(STATE) {
            let _ = fs::write_file(&p, out.as_bytes());
        }
    }

    /// `path` first among the recent files.
    fn remember(&mut self, path: &str) {
        self.recent.retain(|r| r != path);
        self.recent.insert(0, String::from(path));
        self.recent.truncate(RECENT);
        self.write_state();
    }

    fn set_note(&mut self, note: String) {
        self.note = note;
        self.note_warning = false;
    }

    fn set_warning(&mut self, note: String) {
        self.note = note;
        self.note_warning = true;
    }

    fn clear_note(&mut self) {
        self.note.clear();
        self.note_warning = false;
    }

    /// The face, the size and the numbers, as chosen (and for code).
    fn apply_view(&mut self) {
        self.area.set_font(if self.mono { Font::Mono } else { SIZES[self.size] });
        self.area.gutter = self.numbers || self.is_code();
    }

    fn is_code(&self) -> bool {
        self.path.as_deref().and_then(|p| p.rsplit_once('.')).is_some_and(|(_, e)| CODE.contains(&e.to_ascii_lowercase().as_str()))
    }

    // ---- Files --------------------------------------------------------

    fn load(&mut self, path: &str) {
        match read_editor_file(path) {
            Ok(text) => {
                self.area.set_text(&text);
                self.path = Some(String::from(path));
                self.clear_note();
                self.remember(path);
                self.apply_view();
                self.refind();
            }
            Err(LoadError::Fs(e)) => self.set_warning(format!("Non si può aprire: {e}")),
            Err(LoadError::TooLarge) => self.set_warning(String::from("File troppo grande (limite: 4 MiB)")),
            Err(LoadError::NotText) => self.set_warning(String::from("File non testuale (UTF-8 non valido o byte NUL)")),
        }
    }

    fn save_to(&mut self, path: &str) -> bool {
        let r = fs::abs(path).and_then(|p| fs::write_file(&p, self.area.text().as_bytes()));
        match r {
            Ok(()) => {
                self.path = Some(String::from(path));
                self.area.mark_saved();
                self.clear_note();
                self.remember(path);
                self.apply_view();
                true
            }
            Err(e) => {
                self.set_warning(format!("Non salvato: {e}"));
                false
            }
        }
    }

    fn save(&mut self) {
        match self.path.clone() {
            Some(p) => {
                self.save_to(&p);
            }
            None => self.save_as(),
        }
    }

    fn save_as(&mut self) {
        let (dir, name) = match &self.path {
            Some(p) => match p.rsplit_once('/') {
                Some((d, n)) => (String::from(d), String::from(n)),
                None => (String::from("sys:/home/Documenti"), p.clone()),
            },
            None => (String::from("sys:/home/Documenti"), justlang::tr("Senza titolo.txt").into_owned()),
        };
        self.picker = Some(Picker::save(&dir, &name));
    }

    fn open_picker(&mut self) {
        let dir = self.path.as_deref().and_then(|p| p.rsplit_once('/')).map_or("sys:/home/Documenti", |(d, _)| d);
        self.picker = Some(Picker::open(dir, super::picker::TEXT_FILES));
    }

    /// Opens `path` here when nothing is lost (an untitled empty text, or
    /// a saved file, saved first if changed); otherwise in a window of its
    /// own.
    fn open_here(&mut self, path: &str) -> Action {
        if self.path.as_deref() == Some(path) {
            return Action::Redraw;
        }
        match &self.path {
            None if self.area.is_empty() => {}
            None => return Action::OpenFile(String::from(path)),
            Some(p) => {
                if self.area.dirty {
                    let p = p.clone();
                    self.save_to(&p);
                }
            }
        }
        self.load(path);
        Action::Redraw
    }

    fn name(&self) -> String {
        match &self.path {
            Some(p) => String::from(p.rsplit('/').next().unwrap_or(p)),
            None => String::from("Senza titolo"),
        }
    }

    // ---- Finding ------------------------------------------------------

    /// Lights the words found again (after the text or the words changed).
    fn refind(&mut self) {
        if !matches!(self.bar, Some(Bar::Find | Bar::Replace)) || self.find.text.is_empty() {
            self.area.marks.clear();
            self.area.found = None;
            return;
        }
        self.area.marks = self.area.find_all(&self.find.text, self.case);
        let at = self.area.selection_start();
        self.area.found = self.area.marks.iter().position(|&(a, b)| a <= at && at < b.max(a + 1));
    }

    /// The next (or the one before) of the words found, selected.
    fn find_step(&mut self, forward: bool) {
        self.refind();
        let n = self.area.marks.len();
        if n == 0 {
            return;
        }
        let at = self.area.selection_start();
        let k = match self.area.found {
            Some(k) if forward => (k + 1) % n,
            Some(k) => (k + n - 1) % n,
            None if forward => self.area.marks.iter().position(|&(a, _)| a >= at).unwrap_or(0),
            None => self.area.marks.iter().rposition(|&(a, _)| a < at).unwrap_or(n - 1),
        };
        let (a, b) = self.area.marks[k];
        self.area.select(a, b);
        self.area.found = Some(k);
    }

    fn replace_one(&mut self) {
        if let Some(k) = self.area.found {
            if let Some(&(a, b)) = self.area.marks.get(k) {
                let with = self.with.text.clone();
                self.area.replace_range(a, b, &with);
                self.refind();
                self.area.found = None;
                self.find_step(true);
                return;
            }
        }
        self.find_step(true);
    }

    fn open_bar(&mut self, bar: Bar) {
        self.bar = Some(bar);
        self.field = Field::Find;
        if bar == Bar::Line {
            self.find.set("");
        } else {
            // The words selected are what is looked for.
            let sel = self.area.selected_text();
            if !sel.is_empty() && !sel.contains('\n') {
                self.find.set(&sel);
            }
            self.find.select_all();
        }
        self.refind();
    }

    fn close_bar(&mut self) {
        self.bar = None;
        self.field = Field::Text;
        self.area.marks.clear();
        self.area.found = None;
    }

    // ---- Where things are ---------------------------------------------

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    /// The header's buttons, from the left: undo, redo, find, view; then
    /// the save button.
    fn btn(area: Rect, b: Btn) -> Rect {
        let m = Self::main(area);
        let save = Rect::new(m.right() - 18 - 96, m.y + 18, 96, 36);
        let icon = |k: i32| Rect::new(save.x - 10 - (4 - k) * 42, save.y, 36, 36);
        match b {
            Btn::Undo => icon(0),
            Btn::Redo => icon(1),
            Btn::Find => icon(2),
            Btn::View => icon(3),
            Btn::Save => save,
            _ => Self::bar_btn(area, b),
        }
    }

    fn bar_rect(&self, area: Rect) -> Rect {
        let m = Self::main(area);
        let h = match self.bar {
            None => 0,
            Some(Bar::Replace) => FIND_H + REPLACE_H,
            Some(_) => FIND_H,
        };
        Rect::new(m.x + 16, m.y + HEADER, m.w - 32, h)
    }

    /// The find bar's field (`with`: the replace field).
    fn field_rect(&self, area: Rect, with: bool) -> Rect {
        let b = self.bar_rect(area);
        let w = (b.w - 4 * 40 - 140).max(160);
        if with {
            Rect::new(b.x, b.y + FIND_H, w, 36)
        } else {
            Rect::new(b.x, b.y + 4, w, 36)
        }
    }

    fn bar_btn(area: Rect, b: Btn) -> Rect {
        // Laid out from the find field's right (see field_rect).
        let m = Self::main(area);
        let bar = Rect::new(m.x + 16, m.y + HEADER, m.w - 32, FIND_H);
        let w = (bar.w - 4 * 40 - 140).max(160);
        let x = bar.x + w + 10;
        let at = |k: i32| Rect::new(x + 110 + k * 40, bar.y + 4, 36, 36);
        match b {
            Btn::Case => at(0),
            Btn::Prev => at(1),
            Btn::Next => at(2),
            Btn::CloseBar => Rect::new(bar.right() - 36, bar.y + 4, 36, 36),
            Btn::ReplaceOne => Rect::new(x, bar.y + FIND_H, 120, 36),
            Btn::ReplaceAll => Rect::new(x + 130, bar.y + FIND_H, 90, 36),
            _ => Rect::EMPTY,
        }
    }

    fn text_rect(&self, area: Rect) -> Rect {
        let m = Self::main(area);
        let top = m.y + HEADER + self.bar_rect(area).h + if self.bar.is_some() { 8 } else { 0 };
        Rect::new(m.x + 16, top, m.w - 32, m.bottom() - STATUS_H - 6 - top)
    }

    fn recent_rect(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 12, area.y + 48 + i as i32 * RECENT_STEP, SIDEBAR - 24, RECENT_H)
    }

    fn open_btn(area: Rect) -> Rect {
        Rect::new(area.x + 16, area.bottom() - 16 - 36, SIDEBAR - 32, 36)
    }

    fn buttons(&self) -> Vec<Btn> {
        let mut v = alloc::vec![Btn::Undo, Btn::Redo, Btn::Find, Btn::View, Btn::Save];
        match self.bar {
            Some(Bar::Find) => v.extend([Btn::Case, Btn::Prev, Btn::Next, Btn::CloseBar]),
            Some(Bar::Replace) => v.extend([Btn::Case, Btn::Prev, Btn::Next, Btn::CloseBar, Btn::ReplaceOne, Btn::ReplaceAll]),
            Some(Bar::Line) => v.push(Btn::CloseBar),
            None => {}
        }
        v
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if let Some(b) = self.buttons().into_iter().find(|&b| Self::btn(area, b).contains(ax, ay)) {
            return Some(Hot::Btn(b));
        }
        if Self::open_btn(area).contains(ax, ay) {
            return Some(Hot::Btn(Btn::OpenFile));
        }
        (0..self.shown_recent(area)).find(|&i| Self::recent_rect(area, i).contains(ax, ay)).map(Hot::Recent)
    }

    /// How many recent files fit above the open button.
    fn shown_recent(&self, area: Rect) -> usize {
        let room = (Self::open_btn(area).y - 12 - area.y - 48) / RECENT_STEP;
        self.recent.len().min(room.max(0) as usize)
    }

    // ---- Doing --------------------------------------------------------

    fn press_btn(&mut self, b: Btn, area: Rect) -> Action {
        match b {
            Btn::Undo => {
                self.area.undo();
                self.refind();
            }
            Btn::Redo => {
                self.area.redo();
                self.refind();
            }
            Btn::Find => {
                if self.bar.is_some() {
                    self.close_bar();
                } else {
                    self.open_bar(Bar::Find);
                }
            }
            Btn::View => self.view_menu(area),
            Btn::Save => self.save(),
            Btn::Prev => self.find_step(false),
            Btn::Next => self.find_step(true),
            Btn::Case => {
                self.case = !self.case;
                self.refind();
            }
            Btn::CloseBar => self.close_bar(),
            Btn::ReplaceOne => self.replace_one(),
            Btn::ReplaceAll => {
                let (q, w) = (self.find.text.clone(), self.with.text.clone());
                let n = self.area.replace_all(&q, &w, self.case);
                self.set_note(match n {
                    0 => String::from("Niente da sostituire"),
                    1 => String::from("1 sostituzione"),
                    n => format!("{n} sostituzioni"),
                });
                self.refind();
            }
            Btn::OpenFile => self.open_picker(),
        }
        Action::Redraw
    }

    fn view_menu(&mut self, area: Rect) {
        let b = Self::btn(area, Btn::View);
        let check = |on: bool, s: &str| if on { format!("✓  {s}") } else { format!("    {s}") };
        let items = alloc::vec![
            (String::from("Nuovo"), Do::New),
            (String::from("Apri…"), Do::Open),
            (String::from("Salva con nome…"), Do::SaveAs),
            (String::from("Testo più grande"), Do::Bigger),
            (String::from("Testo più piccolo"), Do::Smaller),
            (check(self.mono, "Carattere monospaziato"), Do::Mono),
            (check(self.numbers || self.is_code(), "Numeri di riga"), Do::Numbers),
        ];
        let (w, h) = (250, items.len() as i32 * MENU_ROW + 12);
        let r = Rect::new((b.right() - w).max(area.x + 6), b.bottom() + 6, w, h);
        self.menu = Some((r, items));
        self.hover_menu = None;
    }

    fn do_menu(&mut self, d: Do) -> Action {
        match d {
            Do::New => return Action::Open("textedit-new"),
            Do::Open => self.open_picker(),
            Do::SaveAs => self.save_as(),
            Do::Bigger => self.zoom(1),
            Do::Smaller => self.zoom(-1),
            Do::Mono => {
                self.mono = !self.mono;
                self.apply_view();
                self.write_state();
            }
            Do::Numbers => {
                self.numbers = !self.numbers;
                self.apply_view();
                self.write_state();
            }
        }
        Action::Redraw
    }

    fn zoom(&mut self, d: i32) {
        self.mono = false;
        self.size = (self.size as i32 + d).clamp(0, SIZES.len() as i32 - 1) as usize;
        self.apply_view();
        self.write_state();
    }

    // ---- Drawing ------------------------------------------------------

    fn draw_sidebar(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        k.caps(c, Font::Caps, area.x + 26, area.y + 18, "Recenti", 2, ui::text_faint());
        let n = self.shown_recent(area);
        if n == 0 {
            let r = Rect::new(area.x + 16, area.y + 52, SIDEBAR - 32, 60);
            for (i, l) in text::wrap(Font::Small, "I file che apri o salvi compaiono qui.", r.w).iter().enumerate() {
                k.text_mid(c, Font::Small, r.x + 4, r.y + 8 + i as i32 * 18, l, ui::text_faint());
            }
        }
        let open = self.path.as_ref().and_then(|p| self.recent[..n].iter().position(|r| r == p));
        for (i, path) in self.recent[..n].iter().enumerate() {
            let r = Self::recent_rect(area, i);
            let radii = justkit::group_corners(i, n, open, 20, 6, false);
            let on = open == Some(i);
            k.segment(c, r, radii, "", None, on, self.hot == Some(Hot::Recent(i)), false, false);
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let ink = if on { ui::text() } else { ui::text_dim() };
            k.icon(
                c,
                if CODE.iter().any(|e| name.ends_with(&format!(".{e}"))) { "file-code" } else { "file-text" },
                16,
                r.x + 14,
                r.y + r.h / 2 - 8,
                ink,
            );
            k.text_fit(c, if on { Font::Strong } else { Font::Body }, r.x + 40, r.y + 16, r.w - 52, name, ink);
            let place = super::filefind::place_of(dir);
            k.text_fit(c, Font::Small, r.x + 40, r.y + 33, r.w - 52, &place, if on { ui::text_dim() } else { ui::text_faint() });
        }
        let ob = Self::open_btn(area);
        ui::button(c, ob, "Apri un file…", false, self.hot == Some(Hot::Btn(Btn::OpenFile)));
    }

    fn draw_header(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let undo = Self::btn(area, Btn::Undo);
        let title_w = undo.x - 16 - (m.x + 20);
        k.text_fit(c, Font::Strong20, m.x + 20, m.y + 28, title_w, &self.name(), ui::text());
        let sub = match &self.path {
            Some(p) => {
                let (dir, _) = p.rsplit_once('/').unwrap_or(("", p));
                super::filefind::place_of(dir)
            }
            None => String::from("Non ancora salvato"),
        };
        k.text_fit(c, Font::Small, m.x + 20, m.y + 51, title_w, &sub, ui::text_dim());
        let hot = |b: Btn| self.hot == Some(Hot::Btn(b));
        for (b, icon, on) in [
            (Btn::Undo, "undo-2", self.area.can_undo()),
            (Btn::Redo, "redo-2", self.area.can_redo()),
            (Btn::Find, "search", true),
            (Btn::View, "type", true),
        ] {
            let r = Self::btn(area, b);
            if on {
                ui::icon_button(c, r, icon, hot(b));
            } else {
                c.fill_round(r, r.h / 2, ui::fg(0x0A));
                k.icon_mid(c, icon, 16, r.x + r.w / 2, r.y + r.h / 2, ui::text_faint());
            }
        }
        if self.bar.is_some() && matches!(self.bar, Some(Bar::Find | Bar::Replace)) {
            let r = Self::btn(area, Btn::Find);
            c.stroke_round(r, r.h / 2, 1, ui::fg(0x80));
        }
        ui::button(c, Self::btn(area, Btn::Save), "Salva", self.area.dirty, hot(Btn::Save));
    }

    fn draw_bar(&self, c: &mut Canvas, area: Rect) {
        let Some(bar) = self.bar else { return };
        let k = ui::kit();
        let hot = |b: Btn| self.hot == Some(Hot::Btn(b));
        let f = self.field_rect(area, false);
        let typing = |fl: Field| self.field == fl;
        match bar {
            Bar::Line => {
                self.find.draw(c, f, &format!("Vai alla riga (1–{})", self.area.line_count()), typing(Field::Find));
            }
            Bar::Find | Bar::Replace => {
                self.find.draw(c, f, "Trova", typing(Field::Find));
                // How many, and which.
                let n = self.area.marks.len();
                let count = match (self.find.text.is_empty(), n, self.area.found) {
                    (true, _, _) => String::new(),
                    (false, 0, _) => String::from("Nessuno"),
                    (false, n, Some(i)) => format!("{} di {n}", i + 1),
                    (false, n, None) => format!("{n} trovati"),
                };
                if !count.is_empty() {
                    let x = f.right() + 10;
                    k.text_fit(c, Font::Small, x, f.y + f.h / 2, 104, &count, if n == 0 { ui::WARNING } else { ui::text_dim() });
                }
                let case = Self::btn(area, Btn::Case);
                if self.case {
                    c.fill_round(case, case.h / 2, ui::sel());
                } else if hot(Btn::Case) {
                    c.fill_round(case, case.h / 2, ui::hover());
                }
                k.text_center(
                    c,
                    Font::Strong,
                    case.x + case.w / 2,
                    case.y + case.h / 2,
                    "Aa",
                    if self.case { ui::text() } else { ui::text_dim() },
                );
                ui::icon_button(c, Self::btn(area, Btn::Prev), "chevron-up", hot(Btn::Prev));
                ui::icon_button(c, Self::btn(area, Btn::Next), "chevron-down", hot(Btn::Next));
                if bar == Bar::Replace {
                    self.with.draw(c, self.field_rect(area, true), "Sostituisci con", typing(Field::With));
                    ui::button(c, Self::btn(area, Btn::ReplaceOne), "Sostituisci", false, hot(Btn::ReplaceOne));
                    ui::button(c, Self::btn(area, Btn::ReplaceAll), "Tutti", false, hot(Btn::ReplaceAll));
                }
            }
        }
        ui::icon_button(c, Self::btn(area, Btn::CloseBar), "x", hot(Btn::CloseBar));
    }

    fn draw_status(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let y = m.bottom() - STATUS_H / 2 - 4;
        let (line, col) = self.area.line_col();
        let (words, chars) = self.area.counts();
        let lines = self.area.line_count();
        let left = format!(
            "Riga {line}, colonna {col} · {words} {} · {chars} {} · {lines} {}",
            justlang::tr(if words == 1 { "parola" } else { "parole" }),
            justlang::tr(if chars == 1 { "carattere" } else { "caratteri" }),
            justlang::tr(if lines == 1 { "riga" } else { "righe" })
        );
        let (right, color, attention) = if !self.note.is_empty() {
            (self.note.clone(), if self.note_warning { ui::WARNING } else { ui::text_dim() }, self.note_warning)
        } else if self.area.dirty {
            (String::from("Modificato"), ui::WARNING, true)
        } else if self.path.is_some() {
            (String::from("Salvato"), ui::text_faint(), false)
        } else {
            (String::new(), 0, false)
        };
        let rw = text::width(Font::Small, &right);
        k.text_fit(c, Font::Small, m.x + 22, y, m.w - 60 - rw, &left, ui::text_dim());
        if !right.is_empty() {
            if attention {
                c.fill_round(Rect::new(m.right() - 22 - rw - 14, y - 4, 8, 8), 4, ui::WARNING);
            }
            k.text_mid(c, Font::Small, m.right() - 22 - rw, y, &right, color);
        }
    }

    fn draw_menu(&self, c: &mut Canvas) {
        let Some((r, items)) = &self.menu else { return };
        let k = ui::kit();
        ui::drop_shadow(c, *r, 18, 18, 110);
        ui::panel(c, *r, 18);
        for (n, (label, d)) in items.iter().enumerate() {
            let row = Rect::new(r.x + 6, r.y + 6 + n as i32 * MENU_ROW, r.w - 12, MENU_ROW - 2);
            if self.hover_menu == Some(n) {
                c.fill_round(row, 12, ui::sel());
            }
            let icon = match d {
                Do::New => "file-plus",
                Do::Open => "folder-open",
                Do::SaveAs => "save",
                Do::Bigger => "a-arrow-up",
                Do::Smaller => "a-arrow-down",
                Do::Mono => "code",
                Do::Numbers => "list-ordered",
            };
            let mid = row.y + row.h / 2;
            k.icon(c, icon, 16, row.x + 12, mid - 8, ui::text_dim());
            let (on, label) = match label.strip_prefix("✓  ") {
                Some(l) => (true, l),
                None => (false, label.trim_start()),
            };
            k.text_mid(c, Font::Body, row.x + 38, mid, label, ui::text());
            if on {
                k.icon(c, "check", 16, row.right() - 28, mid - 8, ui::text());
            }
            // A line between the files and the view.
            if *d == Do::SaveAs {
                c.fill(Rect::new(row.x + 10, row.bottom() + 1, row.w - 20, 1), ui::line());
            }
        }
    }
}

impl App for TextEdit {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "File",
                alloc::vec![
                    m::item("Nuovo", "file-plus", m::ctrl(K::Char('n'))),
                    m::item("Apri…", "folder-open", m::ctrl(K::Char('o'))),
                    m::line(),
                    m::item("Salva", "save", m::ctrl(K::Char('s'))),
                    m::item("Salva con nome…", "save-all", m::ctrl_shift(K::Char('s')))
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
                    m::item("Trova…", "search", m::ctrl(K::Char('f'))),
                    m::item("Trova successivo", "arrow-down", m::key(K::F(3))),
                    m::item("Sostituisci…", "replace", m::ctrl(K::Char('h'))),
                    m::item("Vai alla riga…", "hash", m::ctrl(K::Char('g')))
                ]
            ),
            m::Menu::new(
                "Vista",
                alloc::vec![
                    m::item("Ingrandisci il testo", "zoom-in", m::ctrl(K::Char('+'))),
                    m::item("Riduci il testo", "zoom-out", m::ctrl(K::Char('-'))),
                    m::item("Dimensione normale", "scan", m::ctrl(K::Char('0')))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        if self.area.dirty {
            format!("{} — modificato", self.name())
        } else {
            self.name()
        }
    }

    fn icon(&self) -> &str {
        "text-editor"
    }

    fn kind(&self) -> &'static str {
        "textedit"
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
        self.draw_sidebar(c, area);
        self.draw_header(c, area);
        self.draw_bar(c, area);
        let tr = self.text_rect(area);
        self.tr = tr;
        ui::well_pane(c, tr, 16);
        self.area.draw(c, tr, focused && self.picker.is_none() && self.field == Field::Text && self.menu.is_none());
        self.draw_status(c, area);
        self.draw_menu(c);
        if let Some(p) = &mut self.picker {
            p.draw(c, area);
        }
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        if let Some(p) = &mut self.picker {
            match p.press(ax, ay, double, area) {
                Picked::Nothing => {}
                Picked::Cancel => self.picker = None,
                Picked::Open(path) => {
                    self.picker = None;
                    return self.open_here(&path);
                }
                Picked::Save(path) => {
                    self.picker = None;
                    self.save_to(&path);
                }
            }
            return Action::Redraw;
        }
        if let Some((r, items)) = self.menu.take() {
            if r.contains(ax, ay) {
                let k = ((ay - r.y - 6) / MENU_ROW) as usize;
                if let Some(&(_, d)) = items.get(k) {
                    return self.do_menu(d);
                }
            }
            return Action::Redraw;
        }
        match self.hot_at(area, ax, ay) {
            Some(Hot::Btn(b)) => return self.press_btn(b, area),
            Some(Hot::Recent(i)) => {
                let path = self.recent[i].clone();
                // Gone since: forgotten.
                if !fs::abs(&path).is_ok_and(|p| fs::exists(&p)) {
                    self.recent.remove(i);
                    self.write_state();
                    self.set_warning(String::from("Il file non c'è più"));
                    return Action::Redraw;
                }
                return self.open_here(&path);
            }
            None => {}
        }
        if self.bar.is_some() {
            if self.field_rect(area, false).contains(ax, ay) {
                self.field = Field::Find;
                self.find.press(self.field_rect(area, false), ax, double);
                return Action::Redraw;
            }
            if self.bar == Some(Bar::Replace) && self.field_rect(area, true).contains(ax, ay) {
                self.field = Field::With;
                self.with.press(self.field_rect(area, true), ax, double);
                return Action::Redraw;
            }
        }
        let tr = self.text_rect(area);
        if tr.contains(ax, ay) {
            self.field = Field::Text;
            let (_, _, shift) = crate::dev::input::mods();
            self.area.press(tr, ax, ay, double, shift);
            self.refind();
            return Action::Redraw;
        }
        Action::None
    }

    fn drag(&mut self, x: i32, y: i32, area: Rect) -> bool {
        self.picker.is_none() && self.area.drag(self.text_rect(area), area.x + x, area.y + y)
    }

    fn release(&mut self, _area: Rect) -> Action {
        self.area.release();
        Action::None
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        if let Some(p) = &mut self.picker {
            return p.hover(at.map(|(x, y)| (area.x + x, area.y + y)), area);
        }
        if let Some((r, items)) = &self.menu {
            let h = at.and_then(|(x, y)| {
                let (ax, ay) = (area.x + x, area.y + y);
                r.contains(ax, ay).then(|| ((ay - r.y - 6) / MENU_ROW) as usize).filter(|&k| k < items.len())
            });
            let changed = h != self.hover_menu;
            self.hover_menu = h;
            return changed;
        }
        let h = at.and_then(|(x, y)| self.hot_at(area, area.x + x, area.y + y));
        let changed = h != self.hot;
        self.hot = h;
        changed
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        if let Some(p) = &mut self.picker {
            match p.key(ev) {
                Picked::Cancel => self.picker = None,
                Picked::Save(path) => {
                    self.picker = None;
                    self.save_to(&path);
                }
                Picked::Open(path) => {
                    self.picker = None;
                    return self.open_here(&path);
                }
                Picked::Nothing => {}
            }
            return Action::Redraw;
        }
        if self.menu.take().is_some() && ev.key == Key::Escape {
            return Action::Redraw;
        }
        if ev.ctrl {
            let ch = match ev.key {
                Key::Char(ch) => Some(ch.to_ascii_lowercase()),
                _ => None,
            };
            match ch {
                Some('s') if ev.shift => self.save_as(),
                Some('s') => self.save(),
                Some('o') => self.open_picker(),
                Some('n') => return Action::Open("textedit-new"),
                Some('f') => self.open_bar(Bar::Find),
                Some('h') => self.open_bar(Bar::Replace),
                Some('g') => self.open_bar(Bar::Line),
                Some('+' | '=') => self.zoom(1),
                Some('-') => self.zoom(-1),
                Some('0') => {
                    self.size = 1;
                    self.mono = false;
                    self.apply_view();
                    self.write_state();
                }
                Some('z' | 'y') if self.field == Field::Text => {
                    self.area.key(ev, self.tr);
                    self.clear_note();
                    self.refind();
                }
                _ if self.field == Field::Text => {
                    if self.area.key(ev, self.tr) {
                        self.clear_note();
                        self.refind();
                        return Action::Redraw;
                    }
                    return Action::None;
                }
                _ => {
                    let f = if self.field == Field::With { &mut self.with } else { &mut self.find };
                    if f.key(&ev) {
                        self.refind();
                    }
                }
            }
            return Action::Redraw;
        }
        if ev.key == Key::F(3) {
            self.find_step(!ev.shift);
            return Action::Redraw;
        }
        // The find bar's fields.
        if self.field != Field::Text {
            match ev.key {
                Key::Escape => self.close_bar(),
                Key::Tab if self.bar == Some(Bar::Replace) => {
                    self.field = if self.field == Field::Find { Field::With } else { Field::Find }
                }
                Key::Enter => match self.bar {
                    Some(Bar::Line) => {
                        if let Ok(n) = self.find.text.trim().parse::<usize>() {
                            self.area.go_to_line(n.max(1));
                        }
                        self.close_bar();
                    }
                    Some(Bar::Replace) if self.field == Field::With => self.replace_one(),
                    _ => self.find_step(!ev.shift),
                },
                Key::Down => self.find_step(true),
                Key::Up => self.find_step(false),
                _ => {
                    let f = if self.field == Field::With { &mut self.with } else { &mut self.find };
                    if !f.key(&ev) {
                        return Action::None;
                    }
                    if self.field == Field::Find && self.bar != Some(Bar::Line) {
                        self.area.found = None;
                        self.refind();
                        // The first one from the cursor, as it is typed.
                        if !self.area.marks.is_empty() {
                            let at = self.area.selection_start();
                            let k = self.area.marks.iter().position(|&(a, _)| a >= at).unwrap_or(0);
                            let (a, b) = self.area.marks[k];
                            self.area.select(a, b);
                            self.area.found = Some(k);
                        }
                    }
                }
            }
            return Action::Redraw;
        }
        if ev.key == Key::Escape && self.bar.is_some() {
            self.close_bar();
            return Action::Redraw;
        }
        if self.area.key(ev, self.tr) {
            self.clear_note();
            self.refind();
            return Action::Redraw;
        }
        Action::None
    }

    fn scroll(&mut self, lines: i32) -> bool {
        if let Some(p) = &mut self.picker {
            return p.scroll(lines);
        }
        self.area.scroll_by(lines)
    }

    /// A file dropped on an empty, untitled editor opens in it; on one with
    /// a text already, it opens in a window of its own.
    fn drop_files(&mut self, paths: &[String], _x: i32, _y: i32, _area: Rect) -> Option<Action> {
        let first = paths.iter().find(|p| fs::abs(p).is_ok_and(|p| fs::exists(&p) && !fs::is_dir(&p)))?;
        if self.picker.is_none() && self.path.is_none() && !self.area.dirty && self.area.text().is_empty() {
            self.load(first);
            return Some(Action::Redraw);
        }
        Some(Action::OpenFile(first.clone()))
    }

    fn tick(&mut self) -> bool {
        self.picker.is_none() && self.field == Field::Text && self.area.tick()
    }

    fn changed(&mut self, _area: Rect) -> Option<Rect> {
        Some(self.area.caret())
    }

    fn close(&mut self) {
        if !self.area.dirty {
            return;
        }
        match self.path.clone() {
            Some(p) => {
                self.save_to(&p);
            }
            None if !self.area.is_empty() => {
                let dir = "sys:/home/Documenti";
                if let Ok(d) = fs::abs(dir) {
                    if !fs::exists(&d) {
                        let _ = fs::make_dir(&d);
                    }
                }
                let path = free_name(dir, &justlang::tr("Senza titolo"), "txt");
                self.save_to(&path);
                super::super::notify(
                    "Editor di testo",
                    &format!("Il testo è stato salvato in Documenti come «{}».", self.name()),
                    "text-editor",
                );
            }
            None => {}
        }
    }
}
