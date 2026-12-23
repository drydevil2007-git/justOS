//! A text area with several lines: word wrap, a cursor, a selection made
//! with the mouse or Shift and the arrows, copy and paste, scrolling, undo
//! and redo (Ctrl+Z, Ctrl+Y or Ctrl+Maiusc+Z), found words lit, line
//! numbers and the indent kept on a new line when asked. The editor, the
//! notes and the reminders are built on it.

use super::gfx::{Canvas, Rect};
use super::text::{self, Font};
use super::ui;
use crate::dev::input::{Key, KeyEvent};
use alloc::string::String;
use alloc::vec::Vec;

const PAD: i32 = 14;
const SELECTION: u32 = ui::TEXT_SELECTION;
/// Found words, and the one found now.
const FOUND: u32 = 0x4DFC_D34D;
const FOUND_NOW: u32 = 0xB3FC_D34D;
/// Changes that can be undone, at most.
const UNDO: usize = 200;

/// The text as it was before a change, to go back to.
struct Snap {
    text: Vec<char>,
    cursor: usize,
    anchor: Option<usize>,
}

/// What the last change was, so that typing a word is one change.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Edit {
    None,
    Typing,
    Deleting,
}

pub struct TextArea {
    text: Vec<char>,
    pub cursor: usize,
    /// The other end of the selection, if there is one.
    anchor: Option<usize>,
    /// Scrolled by this many pixels.
    scroll: i32,
    pub font: Font,
    /// Edited since the last [`mark_saved`](Self::mark_saved).
    pub dirty: bool,
    pub placeholder: &'static str,
    /// Lines as char ranges, for the width they were laid out at.
    lines: Vec<(usize, usize)>,
    layout_w: i32,
    blink: bool,
    ticks: u32,
    /// Where the caret blinks (from the last drawing), if it shows.
    caret_at: Option<Rect>,
    /// Where the pointer pressed (to drag a selection).
    dragging: bool,
    /// The column the cursor tries to stay in when moving up and down.
    goal_x: Option<i32>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    last_edit: Edit,
    /// Words found (char ranges), lit under the text; the one at `found`
    /// brighter.
    pub marks: Vec<(usize, usize)>,
    pub found: Option<usize>,
    /// Line numbers on the left.
    pub gutter: bool,
    /// A new line starts with the spaces and tabs of the one before.
    pub auto_indent: bool,
    /// Lists go on: Invio after "• ", "- ", "* " or "1. " starts the next
    /// item, and on an empty item ends the list.
    pub lists: bool,
    /// The height of the text's view at the last drawing.
    view_h: i32,
}

impl TextArea {
    pub fn new(content: &str) -> TextArea {
        TextArea {
            text: content.chars().filter(|&c| c != '\r').collect(),
            cursor: 0,
            anchor: None,
            scroll: 0,
            font: Font::Body,
            dirty: false,
            placeholder: "",
            lines: Vec::new(),
            layout_w: -1,
            blink: true,
            ticks: 0,
            caret_at: None,
            dragging: false,
            goal_x: None,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: Edit::None,
            marks: Vec::new(),
            found: None,
            gutter: false,
            auto_indent: false,
            lists: false,
            view_h: 0,
        }
    }

    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    pub fn set_text(&mut self, s: &str) {
        self.text = s.chars().filter(|&c| c != '\r').collect();
        self.cursor = 0;
        self.anchor = None;
        self.scroll = 0;
        self.layout_w = -1;
        self.dirty = false;
        self.undo.clear();
        self.redo.clear();
        self.last_edit = Edit::None;
        self.marks.clear();
        self.found = None;
    }

    /// Another font (bigger, smaller, monospaced): laid out again.
    pub fn set_font(&mut self, font: Font) {
        self.font = font;
        self.layout_w = -1;
    }

    /// Remembers the text before a change of kind `kind`; typing (or
    /// deleting) on and on is one change, until a space or a pause.
    fn remember(&mut self, kind: Edit) {
        let joined = kind != Edit::None && kind == self.last_edit && self.anchor.is_none();
        if !joined {
            if self.undo.len() >= UNDO {
                self.undo.remove(0);
            }
            self.undo.push(Snap { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor });
        }
        self.redo.clear();
        self.last_edit = kind;
    }

    fn restore(&mut self, from_undo: bool) -> bool {
        let snap = if from_undo { self.undo.pop() } else { self.redo.pop() };
        let Some(snap) = snap else { return false };
        let now = Snap { text: core::mem::replace(&mut self.text, snap.text), cursor: self.cursor, anchor: self.anchor };
        if from_undo {
            self.redo.push(now);
        } else {
            self.undo.push(now);
        }
        self.cursor = snap.cursor.min(self.text.len());
        self.anchor = snap.anchor.map(|a| a.min(self.text.len()));
        self.last_edit = Edit::None;
        self.marks.clear();
        self.found = None;
        self.invalidate();
        true
    }

    /// Back to before the last change.
    pub fn undo(&mut self) -> bool {
        self.restore(true)
    }

    /// The change undone, again.
    pub fn redo(&mut self) -> bool {
        self.restore(false)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Where `query` is in the text (char ranges), case ignored unless
    /// `case`.
    pub fn find_all(&self, query: &str, case: bool) -> Vec<(usize, usize)> {
        let q: Vec<char> = query.chars().collect();
        if q.is_empty() || q.len() > self.text.len() {
            return Vec::new();
        }
        let eq = |a: char, b: char| if case { a == b } else { a == b || a.to_lowercase().eq(b.to_lowercase()) };
        let mut out = Vec::new();
        let mut i = 0;
        while i + q.len() <= self.text.len() {
            if self.text[i..i + q.len()].iter().zip(&q).all(|(&a, &b)| eq(a, b)) {
                out.push((i, i + q.len()));
                i += q.len();
            } else {
                i += 1;
            }
        }
        out
    }

    /// Selects from `a` to `b` and scrolls it into sight.
    pub fn select(&mut self, a: usize, b: usize) {
        self.anchor = Some(a.min(self.text.len()));
        self.cursor = b.min(self.text.len());
        self.goal_x = None;
        if self.layout_w > 0 {
            self.follow(self.view_h.max(1));
        }
    }

    /// Where the selection starts (or the cursor is).
    pub fn selection_start(&self) -> usize {
        self.selection().map_or(self.cursor, |(a, _)| a)
    }

    /// Puts `with` in place of the chars from `a` to `b` (one change to undo).
    pub fn replace_range(&mut self, a: usize, b: usize, with: &str) {
        self.remember(Edit::None);
        let chars: Vec<char> = with.chars().filter(|&c| c != '\r').collect();
        let n = chars.len();
        let (a, b) = (a.min(self.text.len()), b.min(self.text.len()));
        self.text.splice(a..b, chars);
        self.anchor = None;
        self.cursor = a + n;
        self.invalidate();
    }

    /// Every `query` replaced by `with`, as one change; how many.
    pub fn replace_all(&mut self, query: &str, with: &str, case: bool) -> usize {
        let found = self.find_all(query, case);
        if found.is_empty() {
            return 0;
        }
        self.remember(Edit::None);
        let with: Vec<char> = with.chars().filter(|&c| c != '\r').collect();
        for &(a, b) in found.iter().rev() {
            self.text.splice(a..b, with.iter().copied());
        }
        self.anchor = None;
        self.cursor = self.cursor.min(self.text.len());
        self.marks.clear();
        self.found = None;
        self.invalidate();
        found.len()
    }

    /// The cursor's line and column, from 1 (lines as written, not as
    /// wrapped).
    pub fn line_col(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor.min(self.text.len())];
        let line = before.iter().filter(|&&c| c == '\n').count() + 1;
        let col = before.iter().rev().take_while(|&&c| c != '\n').count() + 1;
        (line, col)
    }

    /// Lines as written.
    pub fn line_count(&self) -> usize {
        self.text.iter().filter(|&&c| c == '\n').count() + 1
    }

    /// The cursor at the start of line `n` (from 1), in sight.
    pub fn go_to_line(&mut self, n: usize) {
        let mut line = 1;
        let mut at = 0;
        for (i, &c) in self.text.iter().enumerate() {
            if line >= n {
                break;
            }
            if c == '\n' {
                line += 1;
                at = i + 1;
            }
        }
        if line < n {
            at = self.text.len();
        }
        self.anchor = None;
        self.cursor = at;
        if self.layout_w > 0 {
            self.follow(self.view_h.max(1));
        }
    }

    /// The list item's mark at `at` ("• ", "- ", "12. ") and the next one's.
    fn list_mark(&self, at: usize) -> Option<(String, String)> {
        let rest = &self.text[at.min(self.text.len())..];
        let two: String = rest.iter().take(2).collect();
        if matches!(two.as_str(), "• " | "- " | "* ") {
            return Some((two.clone(), two));
        }
        let digits: String = rest.iter().take_while(|c| c.is_ascii_digit()).collect();
        let n = digits.len();
        if (1..=4).contains(&n) && rest.get(n) == Some(&'.') && rest.get(n + 1) == Some(&' ') {
            let k: u32 = digits.parse().ok()?;
            return Some((alloc::format!("{digits}. "), alloc::format!("{}. ", k + 1)));
        }
        None
    }

    /// Puts "• " at the start of the lines selected (or the caret's line),
    /// or takes it away if they all have it.
    pub fn toggle_bullet(&mut self) {
        let (a, b) = match self.selection() {
            Some((a, b)) => (a, b),
            None => (self.cursor, self.cursor),
        };
        let first = self.text[..a].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
        let mut starts = alloc::vec![first];
        for i in first..b.min(self.text.len()) {
            if self.text[i] == '\n' && i < b {
                starts.push(i + 1);
            }
        }
        let indent = |s: &Self, at: usize| s.text[at..].iter().take_while(|c| **c == ' ' || **c == '\t').count();
        let all = starts.iter().all(|&st| {
            let at = st + indent(self, st);
            self.text.get(at) == Some(&'•') && self.text.get(at + 1) == Some(&' ')
        });
        self.remember(Edit::None);
        let mut cursor = self.cursor as isize;
        for &st in starts.iter().rev() {
            let at = st + indent(self, st);
            if all {
                self.text.drain(at..at + 2);
                if (at as isize) < cursor {
                    cursor -= 2.min(cursor - at as isize);
                }
            } else {
                self.text.insert(at, ' ');
                self.text.insert(at, '•');
                if at as isize <= cursor {
                    cursor += 2;
                }
            }
        }
        self.cursor = (cursor.max(0) as usize).min(self.text.len());
        self.anchor = None;
        self.invalidate();
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The caret after the last character, where writing goes on.
    pub fn caret_to_end(&mut self) {
        self.anchor = None;
        self.cursor = self.text.len();
    }

    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    fn line_h(&self) -> i32 {
        text::metrics(self.font).0 + 3
    }

    /// Breaks the text into lines that fit `w` pixels.
    fn layout(&mut self, w: i32) {
        let _raw = justlang::Raw::begin();
        if w == self.layout_w {
            return;
        }
        self.layout_w = w;
        let font = self.font;
        let text = &self.text;
        let mut lines = Vec::new();
        text::fonts(|f| {
            let mut start = 0;
            let mut x = 0;
            let mut last_space: Option<usize> = None;
            let mut i = 0;
            while i < text.len() {
                let c = text[i];
                if c == '\n' {
                    lines.push((start, i));
                    start = i + 1;
                    x = 0;
                    last_space = None;
                    i += 1;
                    continue;
                }
                let a = f.advance(font, if c == '\t' { ' ' } else { c }) * if c == '\t' { 4 } else { 1 };
                if x + a > w && i > start {
                    // Break after the last space, or here inside a long word.
                    let at = match last_space {
                        Some(s) if s > start => s + 1,
                        _ => i,
                    };
                    lines.push((start, at));
                    start = at;
                    x = text[start..i].iter().map(|&c| f.advance(font, c)).sum();
                    last_space = None;
                }
                if c == ' ' {
                    last_space = Some(i);
                }
                x += a;
                i += 1;
            }
            lines.push((start, text.len()));
        });
        self.lines = lines;
    }

    fn invalidate(&mut self) {
        self.layout_w = -1;
        self.dirty = true;
        self.blink = true;
        self.ticks = 0;
    }

    fn line_of(&self, pos: usize) -> usize {
        // The last line starting at or before pos.
        match self.lines.binary_search_by(|&(s, _)| s.cmp(&pos)) {
            Ok(i) => {
                // A wrapped line ends where the next starts: the cursor goes
                // to the start of the next line, except at the very end.
                let mut i = i;
                while i + 1 < self.lines.len() && self.lines[i + 1].0 == pos {
                    i += 1;
                }
                i
            }
            Err(i) => i.saturating_sub(1),
        }
    }

    fn x_of(&self, line: usize, pos: usize) -> i32 {
        let (s, e) = self.lines[line];
        let font = self.font;
        let text = &self.text;
        text::fonts(|f| text[s..pos.min(e)].iter().map(|&c| if c == '\t' { 4 * f.advance(font, ' ') } else { f.advance(font, c) }).sum())
    }

    /// The position nearest `x` pixels into line `line`.
    fn pos_at(&self, line: usize, x: i32) -> usize {
        let (s, e) = self.lines[line];
        let font = self.font;
        let text = &self.text;
        text::fonts(|f| {
            let mut pen = 0;
            for (i, &c) in text[s..e].iter().enumerate() {
                let a = if c == '\t' { 4 * f.advance(font, ' ') } else { f.advance(font, c) };
                if x < pen + a / 2 {
                    return s + i;
                }
                pen += a;
            }
            // A wrapped line: stay before the break, not after it.
            if e < text.len() && text[e] != '\n' && e > s && text[e - 1] == ' ' {
                e - 1
            } else {
                e
            }
        })
    }

    fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        if a == self.cursor {
            return None;
        }
        Some((a.min(self.cursor), a.max(self.cursor)))
    }

    pub fn selected_text(&self) -> String {
        self.selection().map(|(a, b)| self.text[a..b].iter().collect()).unwrap_or_default()
    }

    fn delete_selection(&mut self) -> bool {
        if let Some((a, b)) = self.selection() {
            self.text.drain(a..b);
            self.cursor = a;
            self.anchor = None;
            self.invalidate();
            true
        } else {
            self.anchor = None;
            false
        }
    }

    pub fn insert(&mut self, s: &str) {
        // A letter typed goes with those before it, up to a space.
        let typing = s.chars().count() == 1 && !s.starts_with(char::is_whitespace);
        self.remember(if typing { Edit::Typing } else { Edit::None });
        self.delete_selection();
        let chars: Vec<char> = s.chars().filter(|&c| c != '\r').collect();
        let n = chars.len();
        self.text.splice(self.cursor..self.cursor, chars);
        self.cursor += n;
        self.invalidate();
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
    }

    fn inner(&self, r: Rect) -> Rect {
        let g = self.gutter_w();
        Rect::new(r.x + PAD + g, r.y + PAD - 4, r.w - 2 * PAD - g, r.h - 2 * PAD + 8)
    }

    /// The width of the line numbers, if shown.
    fn gutter_w(&self) -> i32 {
        if !self.gutter {
            return 0;
        }
        let digits = format_len(self.line_count()).max(2) as i32;
        digits * text::advance(Font::Small, '0') + 18
    }

    /// Keeps the cursor inside the visible part.
    fn follow(&mut self, view_h: i32) {
        let line = self.line_of(self.cursor) as i32;
        let lh = self.line_h();
        let top = line * lh;
        if top < self.scroll {
            self.scroll = top;
        } else if top + lh > self.scroll + view_h {
            self.scroll = top + lh - view_h;
        }
    }

    pub fn draw(&mut self, c: &mut Canvas, r: Rect, focused: bool) {
        crate::gui::ui::caret_shown(focused);
        let inner = self.inner(r);
        self.layout(inner.w);
        self.view_h = inner.h;
        let lh = self.line_h();
        let max_scroll = (self.lines.len() as i32 * lh - inner.h).max(0);
        self.scroll = self.scroll.clamp(0, max_scroll);
        let saved = c.clip();
        c.set_clip(saved.intersect(&r));
        if self.text.is_empty() && !self.placeholder.is_empty() {
            text::draw(c, self.font, inner.x, inner.y, self.placeholder, ui::text_faint());
        }
        // What was written is drawn as it is, never translated.
        let _raw = justlang::Raw::begin();
        let sel = self.selection();
        let first = (self.scroll / lh) as usize;
        let font = self.font;
        for (li, &(s, e)) in self.lines.iter().enumerate().skip(first) {
            let y = inner.y + li as i32 * lh - self.scroll;
            if y > r.bottom() {
                break;
            }
            // The line's number, where a line as written starts.
            if self.gutter && (s == 0 || self.text.get(s - 1) == Some(&'\n')) {
                let n = self.text[..s].iter().filter(|&&c| c == '\n').count() + 1;
                let label = alloc::format!("{n}");
                let w = text::width(Font::Small, &label);
                let on = self.line_of(self.cursor) == li || (self.cursor >= s && self.cursor <= e);
                text::draw(c, Font::Small, inner.x - 12 - w, y + 3, &label, if on { ui::text_dim() } else { ui::text_faint() });
            }
            // Words found.
            for (k, &(a, b)) in self.marks.iter().enumerate() {
                if a < e.max(s + 1) && b > s {
                    let x0 = inner.x + self.x_of(li, a.max(s));
                    let x1 = inner.x + self.x_of(li, b.min(e));
                    c.fill_round(Rect::new(x0 - 1, y, (x1 - x0 + 2).max(3), lh), 3, if self.found == Some(k) { FOUND_NOW } else { FOUND });
                }
            }
            if let Some((a, b)) = sel {
                if a < e.max(s + 1) && b > s {
                    let x0 = inner.x + self.x_of(li, a.max(s));
                    let mut x1 = inner.x + self.x_of(li, b.min(e));
                    if b > e {
                        x1 += 6; // the line break is selected too
                    }
                    c.fill(Rect::new(x0, y, (x1 - x0).max(2), lh), SELECTION);
                }
            }
            let line: String = self.text[s..e].iter().map(|&ch| if ch == '\t' { ' ' } else { ch }).collect();
            // Tabs are four spaces wide.
            let mut x = inner.x;
            if self.text[s..e].contains(&'\t') {
                for &ch in &self.text[s..e] {
                    if ch == '\t' {
                        x += 4 * text::advance(font, ' ');
                    } else {
                        let mut b = [0u8; 4];
                        x += text::draw(c, font, x, y + 1, ch.encode_utf8(&mut b), ui::text());
                    }
                }
            } else {
                text::draw(c, font, x, y + 1, &line, ui::text());
            }
        }
        self.caret_at = None;
        if focused && sel.is_none() {
            let li = self.line_of(self.cursor);
            let x = inner.x + self.x_of(li, self.cursor);
            let y = inner.y + li as i32 * lh - self.scroll;
            let caret = Rect::new(x, y + 1, 2, lh - 2);
            self.caret_at = Some(caret.intersect(&inner));
            if self.blink {
                c.fill(caret, ui::ACCENT);
            }
        }
        if self.gutter {
            c.fill(Rect::new(inner.x - 7, r.y + 6, 1, r.h - 12), ui::line());
        }
        // A thin scroll bar when the text is taller than the area.
        if max_scroll > 0 {
            let total = self.lines.len() as i32 * lh;
            let bh = (inner.h * inner.h / total).max(24);
            let by = r.y + 4 + (r.h - 8 - bh) * self.scroll / max_scroll;
            c.fill_round(Rect::new(r.right() - 7, by, 4, bh), 2, ui::text_faint());
        }
        c.set_clip(saved);
    }

    fn pos_from_point(&mut self, r: Rect, x: i32, y: i32) -> usize {
        let inner = self.inner(r);
        self.layout(inner.w);
        let lh = self.line_h();
        let line = ((y - inner.y + self.scroll) / lh).clamp(0, self.lines.len() as i32 - 1) as usize;
        self.pos_at(line, x - inner.x)
    }

    /// A click at (`x`, `y`) on the screen; `r` is the area's rectangle.
    pub fn press(&mut self, r: Rect, x: i32, y: i32, double: bool, shift: bool) {
        let p = self.pos_from_point(r, x, y);
        self.last_edit = Edit::None;
        if double {
            // Select the word.
            let word = |c: char| c.is_alphanumeric() || c == '_';
            let mut a = p;
            while a > 0 && word(self.text[a - 1]) {
                a -= 1;
            }
            let mut b = p;
            while b < self.text.len() && word(self.text[b]) {
                b += 1;
            }
            self.anchor = Some(a);
            self.cursor = b;
        } else {
            if shift {
                self.anchor.get_or_insert(self.cursor);
            } else {
                self.anchor = Some(p);
            }
            self.cursor = p;
            self.dragging = true;
        }
        self.goal_x = None;
        self.blink = true;
        self.ticks = 0;
    }

    pub fn drag(&mut self, r: Rect, x: i32, y: i32) -> bool {
        if !self.dragging {
            return false;
        }
        let p = self.pos_from_point(r, x, y);
        let moved = p != self.cursor;
        self.cursor = p;
        if moved {
            let inner = self.inner(r);
            self.follow(inner.h);
        }
        moved
    }

    pub fn release(&mut self) {
        self.dragging = false;
    }

    pub fn scroll_by(&mut self, lines: i32) -> bool {
        let old = self.scroll;
        self.scroll = (self.scroll + lines * self.line_h() * 2).max(0);
        // The upper limit is applied when drawing.
        let max = (self.lines.len() as i32 * self.line_h()).max(0);
        self.scroll = self.scroll.min(max);
        old != self.scroll
    }

    /// Handles a key; returns whether the area needs drawing again. `r` is
    /// the area's rectangle (for moving by pages).
    pub fn key(&mut self, ev: KeyEvent, r: Rect) -> bool {
        let inner = self.inner(r);
        self.layout(inner.w);
        let lh = self.line_h();
        let shift = ev.shift;
        let moving = matches!(ev.key, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown);
        if moving {
            if shift {
                self.anchor.get_or_insert(self.cursor);
            } else if let Some((a, b)) = self.selection() {
                // An arrow on a selection goes to its edge.
                self.cursor = if matches!(ev.key, Key::Left | Key::Up) { a } else { b };
                self.anchor = None;
                self.follow(inner.h);
                return true;
            } else {
                self.anchor = None;
            }
        }
        if !matches!(ev.key, Key::Up | Key::Down | Key::PageUp | Key::PageDown) {
            self.goal_x = None;
        }
        // Moving ends a change: what is typed next is another one.
        if moving {
            self.last_edit = Edit::None;
        }
        let vertical = |s: &mut TextArea, rows: i32| {
            let li = s.line_of(s.cursor) as i32;
            let gx = match s.goal_x {
                Some(g) => g,
                None => {
                    let g = s.x_of(li as usize, s.cursor);
                    s.goal_x = Some(g);
                    g
                }
            };
            let target = li + rows;
            if target < 0 {
                s.cursor = 0;
            } else if target >= s.lines.len() as i32 {
                s.cursor = s.text.len();
            } else {
                s.cursor = s.pos_at(target as usize, gx);
            }
        };
        match ev.key {
            Key::Char(ch) if ev.ctrl => match ch.to_ascii_lowercase() {
                'z' if ev.shift => {
                    self.redo();
                }
                'z' => {
                    self.undo();
                }
                'y' => {
                    self.redo();
                }
                'a' => self.select_all(),
                'c' => {
                    let s = self.selected_text();
                    if !s.is_empty() {
                        ui::copy(&s);
                    }
                    return false;
                }
                'x' => {
                    let s = self.selected_text();
                    if !s.is_empty() {
                        ui::copy(&s);
                        self.remember(Edit::None);
                        self.delete_selection();
                    }
                }
                'v' => {
                    let s = ui::paste();
                    if !s.is_empty() {
                        self.insert(&s);
                    }
                }
                _ => return false,
            },
            Key::Char(ch) if !ch.is_control() => {
                let mut b = [0u8; 4];
                self.insert(ch.encode_utf8(&mut b));
            }
            Key::Enter => {
                // The new line starts as indented as this one.
                let mut s = String::from("\n");
                let start = self.text[..self.cursor].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
                let indent: String = self.text[start..self.cursor].iter().take_while(|c| **c == ' ' || **c == '\t').collect();
                if self.auto_indent || self.lists {
                    s.push_str(&indent);
                }
                if self.lists && self.selection().is_none() {
                    let at = start + indent.chars().count();
                    if let Some((mark, next)) = self.list_mark(at) {
                        let len = mark.chars().count();
                        if at + len == self.cursor && self.text.get(self.cursor).is_none_or(|&c| c == '\n') {
                            // An empty item: the list ends here.
                            self.remember(Edit::None);
                            self.text.drain(at..self.cursor);
                            self.cursor = at;
                            self.invalidate();
                            return true;
                        }
                        s.push_str(&next);
                    }
                }
                self.insert(&s);
            }
            Key::Tab => self.insert("\t"),
            Key::Backspace => {
                if self.selection().is_some() {
                    self.remember(Edit::None);
                } else if self.cursor > 0 {
                    self.remember(Edit::Deleting);
                }
                if !self.delete_selection() && self.cursor > 0 {
                    self.cursor -= 1;
                    self.text.remove(self.cursor);
                    self.invalidate();
                }
            }
            Key::Delete => {
                if self.selection().is_some() {
                    self.remember(Edit::None);
                } else if self.cursor < self.text.len() {
                    self.remember(Edit::Deleting);
                }
                if !self.delete_selection() && self.cursor < self.text.len() {
                    self.text.remove(self.cursor);
                    self.invalidate();
                }
            }
            Key::Left => {
                if ev.ctrl {
                    while self.cursor > 0 && !self.text[self.cursor - 1].is_alphanumeric() {
                        self.cursor -= 1;
                    }
                    while self.cursor > 0 && self.text[self.cursor - 1].is_alphanumeric() {
                        self.cursor -= 1;
                    }
                } else {
                    self.cursor = self.cursor.saturating_sub(1);
                }
            }
            Key::Right => {
                let n = self.text.len();
                if ev.ctrl {
                    while self.cursor < n && !self.text[self.cursor].is_alphanumeric() {
                        self.cursor += 1;
                    }
                    while self.cursor < n && self.text[self.cursor].is_alphanumeric() {
                        self.cursor += 1;
                    }
                } else {
                    self.cursor = (self.cursor + 1).min(n);
                }
            }
            Key::Up => vertical(self, -1),
            Key::Down => vertical(self, 1),
            Key::PageUp => vertical(self, -(inner.h / lh).max(1)),
            Key::PageDown => vertical(self, (inner.h / lh).max(1)),
            Key::Home => {
                if ev.ctrl {
                    self.cursor = 0;
                } else {
                    self.cursor = self.lines[self.line_of(self.cursor)].0;
                }
            }
            Key::End => {
                if ev.ctrl {
                    self.cursor = self.text.len();
                } else {
                    let li = self.line_of(self.cursor);
                    self.cursor = self.pos_at(li, i32::MAX);
                }
            }
            _ => return false,
        }
        if !moving && !shift {
            if let Some(a) = self.anchor {
                if a == self.cursor {
                    self.anchor = None;
                }
            }
        }
        self.layout(inner.w);
        self.follow(inner.h);
        self.blink = true;
        self.ticks = 0;
        true
    }

    /// What a blink of the cursor changes on the screen (for
    /// [`App::changed`](super::wm::App::changed)): nothing when it does not
    /// show.
    pub fn caret(&self) -> Rect {
        self.caret_at.map_or(Rect::EMPTY, |r| r.grow(1))
    }

    /// The cursor blinks; true when it changed.
    pub fn tick(&mut self) -> bool {
        self.ticks += 1;
        if self.ticks.is_multiple_of(5) {
            self.blink = !self.blink;
            return true;
        }
        false
    }

    /// Words and characters, for a status line.
    pub fn counts(&self) -> (usize, usize) {
        let mut words = 0;
        let mut in_word = false;
        for &c in &self.text {
            if c.is_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                words += 1;
            }
        }
        (words, self.text.len())
    }
}

/// How many digits `n` has.
fn format_len(n: usize) -> usize {
    let mut d = 1;
    let mut n = n / 10;
    while n > 0 {
        d += 1;
        n /= 10;
    }
    d
}
