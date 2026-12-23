//! Terminale: the system shell, in a window. It shows the console's cells
//! (the shell and the programs it runs write there) and passes the keys
//! typed into it on to them. The output can be scrolled with the mouse wheel
//! or Shift+PageUp/Shift+PageDown.
//!
//! On the left the shell's commands, by kind (File, Sistema, Rete, App,
//! Altro) with what each does, and a field to look for one: a click writes
//! it at the prompt, a double click runs it (when it needs nothing more).
//! Under them "Pulisci" and "Copia tutto".
//!
//! On the cells the mouse selects text; Ctrl+Maiusc+C copies it,
//! Ctrl+Maiusc+V pastes; Ctrl+Maiusc+F goes to the commands' field.

use crate::console;
use crate::dev::input::{self, Key, KeyEvent};
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui::{self, LineEdit};
use crate::gui::wm::{self, Action, App};
use crate::shell::COMMANDS;
use alloc::string::String;
use alloc::vec::Vec;

const CW: i32 = 8;
const CH: i32 = 17;
const PAD: i32 = 14;
const SIDEBAR: i32 = 260;
const CMD_ROW: i32 = 46;
const GROUP_H: i32 = 30;

/// A cell the console never has: rows not drawn yet.
const UNSEEN: console::Cell = console::Cell { glyph: 0, fg: u8::MAX, bg: u8::MAX };

/// The commands by kind; the others go in "Altro".
const GROUPS: [(&str, &[&str]); 4] = [
    ("File", &["ls", "cd", "cat", "hex", "write", "append", "mkdir", "rm", "mv", "cp", "sha256"]),
    ("Sistema", &["sysinfo", "mem", "ps", "top", "kill", "uptime", "date", "tz", "log", "dev", "drv", "vol", "disks", "display", "volume"]),
    ("Rete", &["net", "ping", "wifi", "host", "fetch", "bt", "hostname"]),
    ("App", &["install", "uninstall", "deb", "updates", "sysupdate", "run", "jobs", "fg", "bg"]),
];

/// A line of the commands' list.
#[derive(Clone, Copy)]
enum Line {
    Group(&'static str),
    Cmd(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Search,
    Cmd(usize),
    Clear,
    Copy,
    Cells,
}

pub struct Terminal {
    cells: Vec<console::Cell>,
    seen: u64,
    /// Rows above the live screen currently shown in the output pane.
    output_back: usize,
    seen_scrolls: u64,
    blink: bool,
    ticks: u32,
    /// The cells as they are on the screen, columns and rows: only the rows
    /// that changed are drawn again.
    shown: Vec<console::Cell>,
    shown_size: (usize, usize),
    /// Where a caret is on the screen (column, row).
    shown_carets: Vec<(usize, usize)>,
    focused: bool,
    search: LineEdit,
    searching: bool,
    scroll: i32,
    /// Last pointer position in screen coordinates, for routing wheel input.
    pointer: Option<(i32, i32)>,
    hot: Option<Hot>,
    /// The text selected: from and to (column, row), as dragged.
    sel: Option<((usize, usize), (usize, usize))>,
    selecting: bool,
    note: Option<(&'static str, u64)>,
    last: Rect,
    /// Everything must be drawn again (the list or the selection changed).
    full: bool,
}

impl Terminal {
    pub fn new() -> Terminal {
        Terminal {
            cells: Vec::new(),
            seen: u64::MAX,
            output_back: 0,
            seen_scrolls: 0,
            blink: true,
            ticks: 0,
            shown: Vec::new(),
            shown_size: (0, 0),
            shown_carets: Vec::new(),
            focused: false,
            search: LineEdit::new("", 30),
            searching: false,
            scroll: 0,
            pointer: None,
            hot: None,
            sel: None,
            selecting: false,
            note: None,
            last: Rect::new(0, 0, 0, 0),
            full: true,
        }
    }

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    /// Where the cells start.
    fn origin(area: Rect) -> (i32, i32) {
        let panel = Self::main(area).grow(-6);
        (panel.x + PAD, panel.y + PAD)
    }

    fn search_rect(area: Rect) -> Rect {
        Rect::new(area.x + 14, area.y + 14, SIDEBAR - 28, 36)
    }

    fn list_rect(area: Rect) -> Rect {
        let top = area.y + 62;
        Rect::new(area.x + 8, top, SIDEBAR - 16, area.bottom() - 16 - 36 - 12 - top)
    }

    fn buttons(area: Rect) -> (Rect, Rect) {
        let y = area.bottom() - 16 - 36;
        let w = (SIDEBAR - 32 - 8) / 2;
        (Rect::new(area.x + 16, y, w, 36), Rect::new(area.x + 16 + w + 8, y, w, 36))
    }

    fn lines(&self) -> Vec<Line> {
        let q = self.search.text.trim().to_lowercase();
        if !q.is_empty() {
            return COMMANDS
                .iter()
                .enumerate()
                .filter(|(_, (n, _, d))| n.contains(q.as_str()) || d.to_lowercase().contains(q.as_str()))
                .map(|(i, _)| Line::Cmd(i))
                .collect();
        }
        let mut out = Vec::new();
        let mut used = Vec::new();
        for (name, cmds) in GROUPS {
            out.push(Line::Group(name));
            for c in cmds {
                if let Some(i) = COMMANDS.iter().position(|x| x.0 == *c) {
                    out.push(Line::Cmd(i));
                    used.push(i);
                }
            }
        }
        out.push(Line::Group("Altro"));
        for i in 0..COMMANDS.len() {
            if !used.contains(&i) {
                out.push(Line::Cmd(i));
            }
        }
        out
    }

    /// Each line's top and height in the list.
    fn layout(&self) -> Vec<(Line, i32, i32)> {
        let mut y = 0;
        self.lines()
            .into_iter()
            .map(|l| {
                let h = if matches!(l, Line::Group(_)) { GROUP_H } else { CMD_ROW };
                let at = y;
                y += h;
                (l, at, h)
            })
            .collect()
    }

    fn content_h(&self) -> i32 {
        self.layout().last().map_or(0, |(_, y, h)| y + h)
    }

    /// The cell under a point, if the cells are there.
    fn cell_at(&self, area: Rect, ax: i32, ay: i32) -> Option<(usize, usize)> {
        let (cols, rows) = self.shown_size;
        let (x0, y0) = Self::origin(area);
        let (dx, dy) = (ax - x0, ay - y0);
        if dx < 0 || dy < 0 || cols == 0 {
            return None;
        }
        let (c, r) = ((dx / CW) as usize, (dy / CH) as usize);
        (r < rows).then_some((c.min(cols - 1), r))
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if Self::search_rect(area).contains(ax, ay) {
            return Some(Hot::Search);
        }
        let (clear, copy) = Self::buttons(area);
        if clear.contains(ax, ay) {
            return Some(Hot::Clear);
        }
        if copy.contains(ax, ay) {
            return Some(Hot::Copy);
        }
        let l = Self::list_rect(area);
        if l.contains(ax, ay) {
            let y = ay - l.y + self.scroll;
            return self.layout().into_iter().find(|(_, top, h)| y >= *top && y < top + h).and_then(|(line, _, _)| match line {
                Line::Cmd(i) => Some(Hot::Cmd(i)),
                Line::Group(_) => None,
            });
        }
        Self::main(area).contains(ax, ay).then_some(Hot::Cells)
    }

    fn type_text(&mut self, s: &str) {
        self.output_back = 0;
        for ch in s.chars() {
            let key = if ch == '\n' { Key::Enter } else { Key::Char(ch) };
            input::inject(KeyEvent { key, ctrl: false, alt: false, shift: false });
        }
        self.blink = true;
    }

    /// The selection, in reading order, as cell indices (from, to).
    fn sel_range(&self) -> Option<(usize, usize)> {
        let ((c0, r0), (c1, r1)) = self.sel?;
        let cols = self.shown_size.0;
        let (a, b) = (r0 * cols + c0, r1 * cols + c1);
        Some((a.min(b), a.max(b)))
    }

    /// The text of cells `from..=to`, the rows' trailing spaces dropped.
    fn text_of(&self, from: usize, to: usize) -> String {
        let cols = self.shown_size.0.max(1);
        let mut out = String::new();
        let mut row = String::new();
        let end = to.min(self.cells.len().saturating_sub(1));
        for (i, cell) in self.cells.iter().enumerate().take(end + 1).skip(from) {
            row.push(console::cell_char(cell.glyph));
            if (i + 1) % cols == 0 || i == to {
                out.push_str(row.trim_end());
                if i != to {
                    out.push('\n');
                }
                row.clear();
            }
        }
        out
    }

    fn copy_selection(&mut self) {
        if let Some((a, b)) = self.sel_range() {
            ui::copy(&self.text_of(a, b));
            self.note = Some(("Copiato", crate::time::uptime_ms()));
        }
    }

    fn copy_screen(&mut self) {
        let (cols, rows) = self.shown_size;
        if cols * rows == 0 {
            return;
        }
        let text = self.text_of(0, cols * rows - 1);
        ui::copy(text.trim_end());
        self.note = Some(("Schermo copiato", crate::time::uptime_ms()));
    }

    /// Keep a scrolled-back view anchored when new rows arrive.
    fn follow_output(&mut self) -> bool {
        let (available, total) = console::scrollback_state();
        let mut changed = false;
        if total < self.seen_scrolls {
            if self.output_back != 0 {
                self.output_back = 0;
                self.sel = None;
                changed = true;
            }
        } else if self.output_back > 0 && total > self.seen_scrolls {
            let moved = (total - self.seen_scrolls).min(usize::MAX as u64) as usize;
            self.output_back = self.output_back.saturating_add(moved).min(available);
            self.sel = None;
            changed = true;
        }
        self.seen_scrolls = total;
        if self.output_back > available {
            self.output_back = available;
            self.sel = None;
            changed = true;
        }
        changed
    }

    fn draw_sidebar(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        self.search.draw(c, Self::search_rect(area), "Cerca un comando", self.focused && self.searching);
        let l = Self::list_rect(area);
        let saved = c.clip();
        c.set_clip(saved.intersect(&l));
        let layout = self.layout();
        if layout.is_empty() {
            k.text_mid(c, Font::Small, l.x + 12, l.y + 20, "Nessun comando trovato", ui::text_faint());
        }
        for (line, top, h) in layout {
            let r = Rect::new(l.x, l.y + top - self.scroll, l.w, h);
            if r.bottom() < l.y || r.y > l.bottom() {
                continue;
            }
            match line {
                Line::Group(name) => {
                    k.caps(c, Font::Caps, r.x + 12, r.y + 18, name, 2, ui::text_faint());
                }
                Line::Cmd(i) => {
                    let (name, args, what) = COMMANDS[i];
                    let rr = Rect::new(r.x, r.y + 1, r.w, r.h - 2);
                    if self.hot == Some(Hot::Cmd(i)) {
                        c.fill_round(rr, 12, ui::hover());
                    }
                    let w = text::draw(c, Font::Mono, rr.x + 12, rr.y + 5, name, ui::text());
                    if !args.is_empty() {
                        k.text_fit(c, Font::Small, rr.x + 12 + w + 8, rr.y + 14, rr.w - w - 32, args, ui::text_faint());
                    }
                    k.text_fit(c, Font::Small, rr.x + 12, rr.y + 32, rr.w - 24, what, ui::text_dim());
                }
            }
        }
        c.set_clip(saved);
        let (clear, copy) = Self::buttons(area);
        ui::button(c, clear, "Pulisci", false, self.hot == Some(Hot::Clear));
        ui::button(c, copy, "Copia tutto", false, self.hot == Some(Hot::Copy));
    }
}

impl App for Terminal {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "Shell",
                alloc::vec![
                    m::item("Pulisci lo schermo", "eraser", m::ctrl(K::Char('l'))),
                    m::item("Interrompi il comando", "circle-x", m::ctrl(K::Char('c')))
                ]
            ),
            m::Menu::new(
                "Modifica",
                alloc::vec![
                    m::item("Copia", "copy", m::ctrl_shift(K::Char('c'))),
                    m::item("Incolla", "clipboard", m::ctrl_shift(K::Char('v'))),
                    m::line(),
                    m::item("Cerca un comando", "search", m::ctrl_shift(K::Char('f')))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        String::from("Terminale")
    }

    fn icon(&self) -> &str {
        "terminal"
    }

    fn kind(&self) -> &'static str {
        "terminal"
    }

    fn size(&self) -> (i32, i32) {
        (SIDEBAR + wm::GAP + console::HEADLESS_COLS as i32 * CW + 2 * PAD + 12, console::HEADLESS_ROWS as i32 * CH + 2 * PAD + 12)
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, focused: bool) {
        self.follow_output();
        self.last = area;
        self.full = false;
        let max = (self.content_h() - Self::list_rect(area).h).max(0);
        self.scroll = self.scroll.clamp(0, max);
        self.focused = focused;
        // A terminal always takes keys: a touch on it wants the keyboard.
        crate::gui::ui::caret_shown(focused);
        let clip = c.clip();
        if clip.intersect(&Rect::new(area.x, area.y, SIDEBAR, area.h)).w > 0 {
            self.draw_sidebar(c, area);
        }
        let panel = Self::main(area).grow(-6);
        c.fill_round(panel, 16, 0xF214_1019);
        let (cols, rows, ccol, crow, cursor) = console::snapshot_scrollback(&mut self.cells, self.output_back);
        self.seen = console::generation();
        if self.shown_size != (cols, rows) {
            self.shown_size = (cols, rows);
            self.shown = alloc::vec![UNSEEN; cols * rows];
            self.shown_carets.clear();
            self.sel = None;
        }
        let caret = cursor && focused && !self.searching && self.blink && ccol < cols && crow < rows;
        let (x0, y0) = Self::origin(area);
        let default_bg = console::DEFAULT_BG;
        let sel = self.sel_range();
        for row in 0..rows {
            let y = y0 + row as i32 * CH;
            if y > clip.bottom() || y + CH < clip.y {
                continue;
            }
            let line = Rect::new(x0, y, cols as i32 * CW, CH);
            if clip.intersect(&line) == line {
                // The whole row is drawn now.
                self.shown[row * cols..(row + 1) * cols].copy_from_slice(&self.cells[row * cols..(row + 1) * cols]);
                self.shown_carets.retain(|&(_, r)| r != row);
                if caret && crow == row {
                    self.shown_carets.push((ccol, row));
                }
            }
            for col in 0..cols {
                let cell = self.cells[row * cols + col];
                let x = x0 + col as i32 * CW;
                let picked = sel.is_some_and(|(a, b)| (a..=b).contains(&(row * cols + col)));
                if picked {
                    c.fill(Rect::new(x, y, CW, CH), 0xFF4C_3D78);
                } else if cell.bg != default_bg {
                    c.fill(Rect::new(x, y, CW, CH), console::palette(cell.bg) | 0xFF00_0000);
                }
                if cell.glyph == b' ' {
                    continue;
                }
                let fg = console::palette(cell.fg) | 0xFF00_0000;
                let ch = console::cell_char(cell.glyph);
                if !text::draw_cell_glyph(c, x, y, ch, fg) {
                    // Box drawing and other symbols: the BIOS font.
                    let bits = console::bios_glyph(cell.glyph);
                    let mut mask = [0u8; 128];
                    for (r, b) in bits.iter().enumerate() {
                        for i in 0..8 {
                            mask[r * 8 + i] = if b & (0x80 >> i) != 0 { 255 } else { 0 };
                        }
                    }
                    c.draw_mask(&mask, 8, 16, x, y, fg);
                }
            }
        }
        if caret {
            c.fill(Rect::new(x0 + ccol as i32 * CW, y0 + crow as i32 * CH + CH - 3, CW, 2), 0xFFC9_A7FF);
        }
        // A note: "Copiato".
        if let Some((t, at)) = self.note {
            if crate::time::uptime_ms() - at < 1500 {
                let w = text::width(Font::Strong, t) + 32;
                let r = Rect::new(panel.right() - 14 - w, panel.y + 12, w, 34);
                ui::panel(c, r, 17);
                text::draw_centered(c, Font::Strong, r.x + r.w / 2, r.y + 8, t, ui::text());
            }
        }
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        let hot = self.hot_at(area, ax, ay);
        if hot != Some(Hot::Search) {
            self.searching = false;
        }
        self.full = true;
        match hot {
            Some(Hot::Search) => {
                self.searching = true;
                self.search.press(Self::search_rect(area), ax, double);
            }
            Some(Hot::Cmd(i)) => {
                let (name, args, _) = COMMANDS[i];
                if double {
                    // The space the first click wrote, then the command runs.
                    if args.is_empty() || args.starts_with('[') {
                        self.type_text("\n");
                    }
                } else {
                    self.type_text(name);
                    self.type_text(" ");
                }
            }
            Some(Hot::Clear) => {
                self.sel = None;
                self.output_back = 0;
                // The shell's Ctrl+L: clears and writes the line again.
                input::inject(KeyEvent { key: Key::Char('l'), ctrl: true, alt: false, shift: false });
            }
            Some(Hot::Copy) => self.copy_screen(),
            Some(Hot::Cells) => {
                self.sel = self.cell_at(area, ax, ay).map(|p| (p, p));
                self.selecting = self.sel.is_some();
                if double {
                    // A double click selects a word.
                    if let Some((c, r)) = self.cell_at(area, ax, ay) {
                        let cols = self.shown_size.0;
                        let is_word = |i: usize| self.cells.get(r * cols + i).is_some_and(|cell| cell.glyph != b' ');
                        if is_word(c) {
                            let mut a = c;
                            while a > 0 && is_word(a - 1) {
                                a -= 1;
                            }
                            let mut b = c;
                            while b + 1 < cols && is_word(b + 1) {
                                b += 1;
                            }
                            self.sel = Some(((a, r), (b, r)));
                        }
                    }
                    self.selecting = false;
                }
            }
            None => return Action::None,
        }
        Action::Redraw
    }

    fn drag(&mut self, x: i32, y: i32, area: Rect) -> bool {
        if !self.selecting {
            return false;
        }
        let (x0, y0) = Self::origin(area);
        let (cols, rows) = self.shown_size;
        if cols == 0 || rows == 0 {
            return false;
        }
        let c = ((area.x + x - x0).max(0) / CW) as usize;
        let r = ((area.y + y - y0).max(0) / CH) as usize;
        let end = (c.min(cols - 1), r.min(rows - 1));
        if let Some((_, b)) = &mut self.sel {
            if *b != end {
                *b = end;
                self.full = true;
                return true;
            }
        }
        false
    }

    fn release(&mut self, _area: Rect) -> Action {
        self.selecting = false;
        // A click without dragging selects nothing.
        if self.sel.is_some_and(|(a, b)| a == b) {
            self.sel = None;
            self.full = true;
            return Action::Redraw;
        }
        Action::None
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        self.pointer = at.map(|(x, y)| (area.x + x, area.y + y));
        let h = at.and_then(|(x, y)| self.hot_at(area, area.x + x, area.y + y));
        let changed = h != self.hot
            && (matches!(h, Some(Hot::Cmd(_) | Hot::Clear | Hot::Copy)) || matches!(self.hot, Some(Hot::Cmd(_) | Hot::Clear | Hot::Copy)));
        self.hot = h;
        if changed {
            self.full = true;
        }
        changed
    }

    fn scroll(&mut self, lines: i32) -> bool {
        let over_output = self.pointer.is_some_and(|(x, y)| Self::main(self.last).contains(x, y));
        if over_output {
            let followed = self.follow_output();
            let (available, _) = console::scrollback_state();
            let old = self.output_back;
            let amount = lines.unsigned_abs() as usize;
            self.output_back = if lines > 0 { old.saturating_sub(amount) } else { old.saturating_add(amount).min(available) };
            let changed = old != self.output_back;
            if changed {
                self.sel = None;
                self.full = true;
            }
            return changed || followed;
        }
        let old = self.scroll;
        let max = (self.content_h() - Self::list_rect(self.last).h).max(0);
        self.scroll = (self.scroll + lines * CMD_ROW).clamp(0, max);
        if old != self.scroll {
            self.full = true;
        }
        old != self.scroll
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        // The window's own: copy, paste, the commands' field.
        if ev.ctrl && ev.shift {
            match ev.key {
                Key::Char('c' | 'C') => self.copy_selection(),
                Key::Char('v' | 'V') => {
                    let t = ui::paste();
                    self.type_text(&t);
                }
                Key::Char('f' | 'F') => {
                    self.searching = true;
                    self.search.select_all();
                }
                _ => return Action::None,
            }
            self.full = true;
            return Action::Redraw;
        }
        if self.searching {
            match ev.key {
                Key::Escape => {
                    self.searching = false;
                    self.search.set("");
                }
                Key::Enter => {
                    self.searching = false;
                    // The only one found is written at the prompt.
                    let found: Vec<usize> =
                        self.lines().into_iter().filter_map(|l| if let Line::Cmd(i) = l { Some(i) } else { None }).collect();
                    if let [i] = found.as_slice() {
                        let name = COMMANDS[*i].0;
                        self.type_text(name);
                        self.type_text(" ");
                    }
                }
                _ => {
                    if !self.search.key(&ev) {
                        return Action::None;
                    }
                    self.scroll = 0;
                }
            }
            self.full = true;
            return Action::Redraw;
        }
        if ev.shift && !ev.ctrl && !ev.alt && matches!(ev.key, Key::PageUp | Key::PageDown) {
            self.follow_output();
            let (available, _) = console::scrollback_state();
            let old = self.output_back;
            let step = self.shown_size.1.saturating_sub(1).max(1);
            self.output_back = if ev.key == Key::PageUp { old.saturating_add(step).min(available) } else { old.saturating_sub(step) };
            if old != self.output_back {
                self.sel = None;
                self.full = true;
                return Action::Redraw;
            }
            return Action::None;
        }
        if self.sel.is_some() {
            self.sel = None;
            self.full = true;
        }
        if self.output_back != 0 {
            self.output_back = 0;
            self.full = true;
        }
        input::inject(ev);
        self.blink = true;
        if self.full {
            Action::Redraw
        } else {
            Action::None
        }
    }

    /// Files dropped on the terminal: their paths are typed at the prompt
    /// (quoted when they have spaces), for the command being written.
    fn drop_files(&mut self, paths: &[String], _x: i32, _y: i32, _area: Rect) -> Option<Action> {
        let line = crate::gui::dnd::as_words(paths);
        for ch in line.chars().chain(core::iter::once(' ')) {
            input::inject(KeyEvent { key: input::Key::Char(ch), ctrl: false, alt: false, shift: false });
        }
        self.blink = true;
        Some(Action::Redraw)
    }

    fn tick(&mut self) -> bool {
        let followed = self.follow_output();
        if followed {
            self.full = true;
        }
        self.ticks += 1;
        let blink = self.ticks.is_multiple_of(6);
        if blink {
            self.blink = !self.blink;
        }
        if let Some((_, at)) = self.note {
            if crate::time::uptime_ms() - at >= 1500 {
                self.note = None;
                self.full = true;
                return true;
            }
        }
        blink || console::generation() != self.seen || followed
    }

    /// New text (the shell's answer to a key, a program's output) is shown
    /// at the next frame, not at the next tick: the console wakes the
    /// interface when it changes.
    fn animating(&self) -> bool {
        console::generation() != self.seen
    }

    fn frame(&mut self) -> bool {
        if self.follow_output() {
            self.full = true;
        }
        self.seen = console::generation();
        true
    }

    /// The rows whose cells or caret differ from the screen.
    fn changed(&mut self, area: Rect) -> Option<Rect> {
        if self.follow_output() {
            self.full = true;
            return None;
        }
        if self.full {
            return None;
        }
        let (cols, rows, ccol, crow, cursor) = console::snapshot_scrollback(&mut self.cells, self.output_back);
        if self.shown_size != (cols, rows) {
            return None;
        }
        let caret = (cursor && self.focused && !self.searching && self.blink && ccol < cols && crow < rows).then_some((ccol, crow));
        let (mut lo, mut hi) = (usize::MAX, 0);
        let mut mark = |r: usize| {
            lo = lo.min(r);
            hi = hi.max(r);
        };
        for r in 0..rows {
            if self.cells[r * cols..(r + 1) * cols] != self.shown[r * cols..(r + 1) * cols] {
                mark(r);
            }
        }
        for &(c, r) in &self.shown_carets {
            if Some((c, r)) != caret {
                mark(r);
            }
        }
        if let Some((c, r)) = caret {
            if !self.shown_carets.contains(&(c, r)) {
                mark(r);
            }
        }
        if lo > hi {
            return Some(Rect::EMPTY);
        }
        let (x0, y0) = Self::origin(area);
        // A little more: a glyph may reach out of its cell.
        Some(Rect::new(x0, y0 + lo as i32 * CH, cols as i32 * CW, (hi - lo + 1) as i32 * CH).grow(2))
    }
}
