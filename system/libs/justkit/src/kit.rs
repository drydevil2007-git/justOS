//! The components of just UI, drawn on a [`Canvas`]: glass panels, white
//! pills, list rows joined in corner groups, toggles, fields, alerts and
//! the rest. They only draw: where things go and what a click does is the
//! caller's (the system's apps, justScript's views), with the sizes here.

use crate::color::*;
use crate::symbols::{icon, Symbols};
use crate::text::{self, font, Weight};
use alloc::string::String;
use alloc::vec::Vec;
use justgfx::{Canvas, Font, Fonts, Rect};

/// The measures of just UI, in units.
pub mod size {
    /// MainContent and Sidebar: outer corners 26, 10 where they meet.
    pub const PANEL_RADIUS: i32 = 26;
    pub const PANEL_INNER_RADIUS: i32 = 10;
    /// ModularPanel, accordions and list rows (corner groups: 24 outside, 6 inside).
    pub const CARD_RADIUS: i32 = 24;
    /// Compact list rows (search results): 14 outside, 4 inside.
    pub const COMPACT_RADIUS: i32 = 14;
    /// GlassPanel, menus.
    pub const GLASS_RADIUS: i32 = 18;
    /// Text fields and the search bar.
    pub const INPUT_RADIUS: i32 = 12;
    pub const SEARCH_RADIUS: i32 = 12;
    /// Outer corners of a ButtonGroup.
    pub const GROUP_RADIUS: i32 = 20;
    /// Inner corners of joined segments; the neighbours of the active pill get 14.
    pub const SEGMENT_RADIUS: i32 = 6;
    pub const NEIGHBOUR_RADIUS: i32 = 14;
    pub const WINDOW_RADIUS: i32 = 18;
    pub const ALERT_RADIUS: i32 = 14;
    /// WidgetTile.
    pub const WIDGET_RADIUS: i32 = 22;
    /// Glass visible round the content panel, and between panels.
    pub const PANEL_MARGIN: i32 = 10;
    pub const PANEL_GAP: i32 = 12;
    /// The SidePanel; below [`COMPACT_WIDTH`] it is a bottom sheet.
    pub const SIDE_PANEL_WIDTH: i32 = 384;
    pub const COMPACT_WIDTH: i32 = 860;
    /// Buttons, the toggle, the TabBar, the toast, the Fab.
    pub const BUTTON_HEIGHT: i32 = 40;
    pub const TOGGLE_W: i32 = 54;
    pub const TOGGLE_H: i32 = 34;
    pub const TAB_BAR_HEIGHT: i32 = 70;
    pub const TOAST_HEIGHT: i32 = 60;
    pub const FAB: i32 = 68;
    /// List rows: padding 1.4rem × 1.15rem.
    pub const ROW_PAD_X: i32 = 22;
    pub const ROW_PAD_Y: i32 = 18;
    /// A group item's height (ButtonGroup, sidebar navigation).
    pub const SEGMENT_HEIGHT: i32 = 46;
}

use size::*;

/// The corners (top left, top right, bottom right, bottom left) of item `i`
/// of `count` joined in a corner group: `outer` at the ends, `inner` where
/// they meet; `row` when they are side by side.
pub fn corners(i: usize, count: usize, outer: i32, inner: i32, row: bool) -> [i32; 4] {
    let (o, n) = (outer, inner);
    match (count <= 1, i == 0, i + 1 == count, row) {
        (true, ..) => [o; 4],
        (_, true, _, true) => [o, n, n, o],
        (_, true, _, false) => [o, o, n, n],
        (_, _, true, true) => [n, o, o, n],
        (_, _, true, false) => [n, n, o, o],
        _ => [n; 4],
    }
}

/// [`corners`] for a ButtonGroup with an `active` item: it becomes a pill
/// and the corners of its neighbours turn towards it.
pub fn group_corners(i: usize, count: usize, active: Option<usize>, outer: i32, inner: i32, row: bool) -> [i32; 4] {
    let mut c = corners(i, count, outer, inner, row);
    let nb = NEIGHBOUR_RADIUS;
    match active {
        Some(a) if a == i => c = [999; 4],
        Some(a) if a + 1 == i && row => (c[0], c[3]) = (nb, nb),
        Some(a) if a + 1 == i => (c[0], c[1]) = (nb, nb),
        Some(a) if i + 1 == a && row => (c[1], c[2]) = (nb, nb),
        Some(a) if i + 1 == a => (c[3], c[2]) = (nb, nb),
        _ => {}
    }
    c
}

/// The first letter of a name, in capitals: what an avatar shows.
pub fn initial(name: &str, otherwise: char) -> String {
    let c = name.trim().chars().next().unwrap_or(otherwise);
    c.to_uppercase().collect()
}

/// Horizontal placement of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

/// What a button looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// The white pill with black text.
    Primary,
    /// Glass with a hairline border.
    #[default]
    Secondary,
    /// Red glass.
    Danger,
    /// No surface until the pointer is on it (toolbar buttons).
    Ghost,
}

/// A button: [`Kit::button`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Button<'s> {
    pub text: &'s str,
    pub icon: Option<char>,
    pub style: Style,
    /// The active pill (a chosen view, a pressed toggle button).
    pub selected: bool,
    pub hover: bool,
    pub pressed: bool,
    pub disabled: bool,
    /// Corners of a segment; a pill without.
    pub corners: Option<[i32; 4]>,
    /// Colours that replace the style's.
    pub fill: Option<u32>,
    pub color: Option<u32>,
    pub border: Option<u32>,
    /// Text size and weight (14, semibold by default).
    pub font: Option<Font>,
}

/// The mark at the end of a list row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Chevron {
    #[default]
    None,
    /// The row opens something.
    Right,
    /// An accordion, closed and open.
    Down,
    Up,
}

/// A row of a List (just UI's ListItem): [`Kit::row`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Row<'s> {
    pub icon: Option<char>,
    pub title: &'s str,
    pub description: Option<&'s str>,
    pub trailing: Option<&'s str>,
    pub chevron: Chevron,
    pub hover: bool,
    /// Chosen (a brighter box).
    pub active: bool,
    /// An open accordion: its box goes on under the header.
    pub open: bool,
}

/// What kind of text field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldKind {
    #[default]
    Input,
    /// The SearchBar.
    Search,
    /// CodeInput: large spaced digits, centred.
    Code,
}

/// A text field: [`Kit::field`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Field<'s> {
    pub kind: FieldKind,
    pub text: &'s str,
    pub placeholder: &'s str,
    pub icon: Option<char>,
    /// PasswordInput: dots, a lock and the eye; `shown` shows the text.
    pub password: bool,
    pub shown: bool,
    pub focused: bool,
    pub hover: bool,
    pub disabled: bool,
    /// Draw the caret (it blinks: the caller turns it on and off).
    pub caret: bool,
    /// Lines of a text area (1 or more).
    pub lines: i32,
    pub fill: Option<u32>,
    pub border: Option<u32>,
}

/// One day of a MonthGrid.
#[derive(Clone, Copy, Debug, Default)]
pub struct Day {
    /// Of the month before or after.
    pub outside: bool,
    pub today: bool,
    pub selected: bool,
    pub hover: bool,
}

/// Drawing in just UI with the system fonts and Lucide's icons.
#[derive(Clone, Copy)]
pub struct Kit<'a> {
    pub fonts: &'a Fonts,
    pub symbols: Option<&'a Symbols>,
}

impl<'a> Kit<'a> {
    pub fn new(fonts: &'a Fonts, symbols: Option<&'a Symbols>) -> Kit<'a> {
        Kit { fonts, symbols }
    }

    // ----------------------------------------------------------------- text

    pub fn width(&self, f: Font, s: &str) -> i32 {
        self.fonts.width(f, s)
    }

    pub fn line(&self, f: Font) -> i32 {
        self.fonts.metrics(f).0
    }

    /// Text with its top at `y`; returns its width.
    pub fn text(&self, c: &mut Canvas, f: Font, x: i32, y: i32, s: &str, color: u32) -> i32 {
        self.fonts.draw(c, f, x, y, s, color)
    }

    /// Text centred on the line `mid`.
    pub fn text_mid(&self, c: &mut Canvas, f: Font, x: i32, mid: i32, s: &str, color: u32) -> i32 {
        let l = self.line(f);
        self.fonts.draw(c, f, x, mid - l / 2, s, color)
    }

    /// [`text_mid`](Self::text_mid), cut with "…" to `max` units.
    pub fn text_fit(&self, c: &mut Canvas, f: Font, x: i32, mid: i32, max: i32, s: &str, color: u32) -> i32 {
        if self.width(f, s) <= max {
            return self.text_mid(c, f, x, mid, s, color);
        }
        let t = self.fonts.fit(f, s, max.max(0));
        self.text_mid(c, f, x, mid, &t, color)
    }

    /// Text centred on (`cx`, `mid`).
    pub fn text_center(&self, c: &mut Canvas, f: Font, cx: i32, mid: i32, s: &str, color: u32) {
        let w = self.width(f, s);
        self.text_mid(c, f, cx - w / 2, mid, s, color);
    }

    /// Uppercase with letter spacing (captions, section titles).
    #[allow(clippy::too_many_arguments)]
    pub fn caps(&self, c: &mut Canvas, f: Font, x: i32, y: i32, s: &str, spacing: i32, color: u32) -> i32 {
        text::draw_spaced(self.fonts, c, f, x, y, &text::upper(&justlang::tr(s)), spacing, color)
    }

    pub fn caps_width(&self, f: Font, s: &str, spacing: i32) -> i32 {
        text::spaced_width(self.fonts, f, &text::upper(&justlang::tr(s)), spacing)
    }

    /// `s` in lines of at most `max` units (its own line breaks kept).
    pub fn wrap(&self, f: Font, s: &str, max: i32) -> Vec<String> {
        // Translated whole: a catalog's text may have line breaks.
        let s = &*justlang::tr(s);
        let mut out = Vec::new();
        for para in s.split('\n') {
            if para.is_empty() {
                out.push(String::new());
            } else {
                out.extend(self.fonts.wrap(f, para, max.max(1)));
            }
        }
        out
    }

    /// The height of [`paragraph`](Self::paragraph).
    pub fn paragraph_height(&self, f: Font, w: i32, s: &str) -> i32 {
        if s.is_empty() {
            return 0;
        }
        self.wrap(f, s, w).len() as i32 * self.line(f)
    }

    /// Wrapped text in a column `w` wide from (`x`, `y`); returns its height.
    #[allow(clippy::too_many_arguments)]
    pub fn paragraph(&self, c: &mut Canvas, f: Font, x: i32, y: i32, w: i32, s: &str, color: u32, align: Align) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let l = self.line(f);
        let mut yy = y;
        for line in self.wrap(f, s, w) {
            let lw = self.width(f, &line);
            let lx = match align {
                Align::Start => x,
                Align::Center => x + (w - lw) / 2,
                Align::End => x + w - lw,
            };
            self.fonts.draw(c, f, lx, yy, &line, color);
            yy += l;
        }
        yy - y
    }

    // ---------------------------------------------------------------- icons

    /// Icon `ch`, `size` units square, top-left at (`x`, `y`).
    pub fn glyph(&self, c: &mut Canvas, ch: char, size: i32, x: i32, y: i32, color: u32) {
        if let Some(s) = self.symbols {
            s.draw(c, ch, size, x, y, color);
        }
    }

    /// Icon `ch` centred on (`cx`, `cy`).
    pub fn glyph_mid(&self, c: &mut Canvas, ch: char, size: i32, cx: i32, cy: i32, color: u32) {
        self.glyph(c, ch, size, cx - size / 2, cy - size / 2, color);
    }

    /// A Lucide icon by name, top-left at (`x`, `y`).
    pub fn icon(&self, c: &mut Canvas, name: &str, size: i32, x: i32, y: i32, color: u32) {
        if let Some(ch) = icon(name) {
            self.glyph(c, ch, size, x, y, color);
        }
    }

    /// A Lucide icon by name, centred on (`cx`, `cy`).
    pub fn icon_mid(&self, c: &mut Canvas, name: &str, size: i32, cx: i32, cy: i32, color: u32) {
        self.icon(c, name, size, cx - size / 2, cy - size / 2, color);
    }

    // ------------------------------------------------------------- surfaces

    /// A glass surface: `fill`, a hairline border, the light top edge.
    pub fn glass(&self, c: &mut Canvas, r: Rect, radii: [i32; 4], fill: u32) {
        c.fill_round_corners(r, radii, fill);
        c.stroke_round_corners(r, radii, 1, CONTENT_BORDER);
        c.sheen_round(r, radii[0].min(radii[1]), 1, HIGHLIGHT);
    }

    /// The content panel of a window (MainContent).
    pub fn content(&self, c: &mut Canvas, r: Rect, radii: [i32; 4]) {
        self.glass(c, r, radii, CONTENT);
    }

    /// A ModularPanel (cards): white 3.5 % with a 9 % border and a soft
    /// shadow, lighter under the pointer.
    pub fn modular(&self, c: &mut Canvas, r: Rect, radii: [i32; 4], hover: bool) {
        let rad = radii.iter().copied().max().unwrap_or(0);
        c.shadow(r, rad, 18, if hover { 90 } else { 64 });
        let (fill, border, sheen) = if hover { (fg_pm(55), fg(18), fg(14)) } else { (fg_pm(35), fg(9), fg(9)) };
        c.fill_round_corners(r, radii, fill);
        c.stroke_round_corners(r, radii, 1, border);
        c.sheen_round(r, radii[0].min(radii[1]), 1, sheen);
    }

    /// A faint box (rows of a list that are not ListItems, TokenBox).
    pub fn pane(&self, c: &mut Canvas, r: Rect, radii: [i32; 4], fill: u32, border: u32) {
        c.fill_round_corners(r, radii, fill);
        if border >> 24 != 0 {
            c.stroke_round_corners(r, radii, 1, border);
        }
    }

    /// A dashed outline (ListEmpty).
    pub fn dashed(&self, c: &mut Canvas, r: Rect, rad: i32, color: u32) {
        let old = c.clip();
        let rad = rad.min(r.w / 2).min(r.h / 2);
        for (x, y) in [(r.x, r.y), (r.right() - rad, r.y), (r.x, r.bottom() - rad), (r.right() - rad, r.bottom() - rad)] {
            c.set_clip(Rect::new(x, y, rad, rad).intersect(&old));
            c.stroke_round(r, rad, 1, color);
        }
        c.set_clip(old);
        let mut x = r.x + rad + 2;
        while x < r.right() - rad - 2 {
            let w = 6.min(r.right() - rad - 2 - x);
            c.fill(Rect::new(x, r.y, w, 1), color);
            c.fill(Rect::new(x, r.bottom() - 1, w, 1), color);
            x += 10;
        }
        let mut y = r.y + rad + 2;
        while y < r.bottom() - rad - 2 {
            let h = 6.min(r.bottom() - rad - 2 - y);
            c.fill(Rect::new(r.x, y, 1, h), color);
            c.fill(Rect::new(r.right() - 1, y, 1, h), color);
            y += 10;
        }
    }

    /// A hairline across `w` units at `y`.
    pub fn hline(&self, c: &mut Canvas, x: i32, y: i32, w: i32, color: u32) {
        c.fill(Rect::new(x, y, w, 1), color);
    }

    // -------------------------------------------------------------- buttons

    /// The face of a button's text.
    pub fn button_font(&self, b: &Button<'_>) -> Font {
        b.font.unwrap_or(match (b.style, b.selected) {
            (Style::Primary, _) | (_, true) => Font::Strong,
            _ => font(14, Weight::Medium),
        })
    }

    /// The natural size of a button with `text` and maybe an icon: 40 high,
    /// 21 on each side of the content (15 next to a leading icon); a square
    /// with only an icon.
    pub fn button_size(&self, b: &Button<'_>) -> (i32, i32) {
        let h = BUTTON_HEIGHT;
        if b.text.is_empty() {
            return (h, h);
        }
        let w = self.width(self.button_font(b), b.text) + if b.icon.is_some() { 18 + 8 } else { 0 };
        (w + 42 - if b.icon.is_some() { 6 } else { 0 }, h)
    }

    /// A button in `r` (it rises by a unit under the pointer).
    pub fn button(&self, c: &mut Canvas, r: Rect, b: &Button<'_>) {
        let (mut bg, mut fg, mut border) = match b.style {
            Style::Primary => match crate::color::accent_chosen() {
                Some(a) => (if b.hover { mix(a, crate::color::on(a), 30) } else { a }, crate::color::on(a), 0),
                None => (if b.hover { fg(95) } else { text() }, ink(), 0),
            },
            Style::Danger => {
                if b.hover {
                    (rgba(239, 68, 68, 71), text(), rgba(239, 68, 68, 153))
                } else {
                    (DANGER_FILL, DANGER_TEXT, DANGER_BORDER)
                }
            }
            Style::Secondary => {
                if b.hover {
                    (fg(12), text(), fg(24))
                } else {
                    (fg(6), text(), fg(12))
                }
            }
            Style::Ghost => (if b.hover { fg(8) } else { 0 }, if b.hover { text() } else { dim() }, 0),
        };
        if b.selected && b.style != Style::Primary {
            (bg, fg, border) = (if b.hover { crate::color::fg(20) } else { selected() }, text(), 0);
        }
        if let Some(f) = b.fill {
            bg = if b.hover { mix(f, fg, 20) } else { f };
        }
        if let Some(f) = b.color {
            fg = f;
        }
        if let Some(f) = b.border {
            border = f;
        }
        if b.disabled {
            (bg, fg, border) = (fade(bg, 40), fade(fg, 40), fade(border, 40));
        }
        let lift = b.hover && !b.pressed && !b.disabled && b.style != Style::Ghost;
        let r = if lift { r.offset(0, -1) } else { r };
        let radii = b.corners.unwrap_or([r.h / 2; 4]);
        let rad = radii.iter().copied().max().unwrap_or(0).min(r.h / 2);
        if !b.disabled {
            if b.selected {
                c.shadow(r, rad, 10, 64);
            } else if b.hover && b.style == Style::Secondary {
                c.shadow(r, rad, 12, 76);
            }
        }
        if bg >> 24 != 0 {
            c.fill_round_corners(r, radii, bg);
        }
        if border >> 24 != 0 {
            c.stroke_round_corners(r, radii, 1, border);
        }
        if b.selected {
            c.sheen_round(r, radii[0].min(radii[1]), 1, crate::color::fg(20));
        }
        self.content_line(c, r, self.button_font(b), b.text, b.icon, 18, 8, fg, Align::Center, 0);
    }

    /// An icon and a text on one line in `r`: centred, or from `pad` at
    /// the start.
    #[allow(clippy::too_many_arguments)]
    fn content_line(
        &self,
        c: &mut Canvas,
        r: Rect,
        f: Font,
        s: &str,
        ic: Option<char>,
        size: i32,
        gap: i32,
        color: u32,
        align: Align,
        pad: i32,
    ) {
        let tw = if s.is_empty() { 0 } else { self.width(f, s) };
        let gap = if ic.is_some() && !s.is_empty() { gap } else { 0 };
        let iw = if ic.is_some() { size } else { 0 };
        let content = (tw + iw + gap).min(r.w - 2 * pad);
        let mut x = match align {
            Align::Center => r.x + (r.w - content) / 2,
            Align::Start => r.x + pad,
            Align::End => r.right() - pad - content,
        };
        let mid = r.y + r.h / 2;
        if let Some(ch) = ic {
            self.glyph(c, ch, size, x, mid - size / 2, color);
            x += iw + gap;
        }
        if !s.is_empty() {
            self.text_fit(c, f, x, mid, r.right() - pad.max(4) - x, s, color);
        }
    }

    /// An item of a ButtonGroup (or of a sidebar's navigation): grey text on
    /// a faint segment; the active one a pill with white text. In a `row`
    /// the content is centred, else it starts 20 in.
    #[allow(clippy::too_many_arguments)]
    pub fn segment(
        &self,
        c: &mut Canvas,
        r: Rect,
        radii: [i32; 4],
        s: &str,
        ic: Option<char>,
        active: bool,
        hover: bool,
        disabled: bool,
        row: bool,
    ) {
        let rad = radii.iter().copied().max().unwrap_or(0).min(r.h / 2);
        if active {
            c.shadow(r, rad, 10, 64);
            c.fill_round_corners(r, radii, selected());
            c.sheen_round(r, radii[0].min(radii[1]), 1, fg(20));
        } else {
            c.fill_round_corners(r, radii, if hover && !disabled { fg(6) } else { fg(2) });
        }
        let ink = if disabled {
            fade(muted(), 50)
        } else if active {
            text()
        } else if hover {
            dim()
        } else {
            muted()
        };
        let f = if active { Font::Strong15 } else { font(14, Weight::Medium) };
        let align = if row { Align::Center } else { Align::Start };
        self.content_line(c, r, f, s, ic, 18, 12, ink, align, if row { 12 } else { 20 });
    }

    /// The natural width of a segment in a row.
    pub fn segment_width(&self, s: &str, ic: bool, active: bool) -> i32 {
        let f = if active { Font::Strong15 } else { font(14, Weight::Medium) };
        let tw = if s.is_empty() { 0 } else { self.width(f, s) };
        tw + if ic { 18 + if s.is_empty() { 0 } else { 12 } } else { 0 } + 40
    }

    /// A round button with an icon (back, close, toolbar), `r` square.
    pub fn round_button(&self, c: &mut Canvas, r: Rect, name: &str, hover: bool) {
        let rad = r.w / 2;
        c.fill_round(r, rad, if hover { fg(12) } else { fg(6) });
        c.stroke_round(r, rad, 1, if hover { fg(24) } else { fg(12) });
        let size = (r.w * 9 / 20).max(12);
        self.icon_mid(c, name, size, r.x + r.w / 2, r.y + r.h / 2, if hover { text() } else { dim() });
    }

    /// The Fab: a white rounded square with a black icon, rounder under the
    /// pointer.
    pub fn fab(&self, c: &mut Canvas, r: Rect, ic: Option<char>, hover: bool, disabled: bool) {
        let rad = if hover { 34 } else { 24 };
        c.shadow(r, rad, 22, 115);
        c.fill_round(r, rad, if disabled { fg(40) } else { text() });
        let ch = ic.or_else(|| icon("plus"));
        if let Some(ch) = ch {
            self.glyph_mid(c, ch, 26, r.x + r.w / 2, r.y + r.h / 2, ink());
        }
    }

    // ----------------------------------------------------------------- rows

    /// The height of a list row, with or without a description.
    pub fn row_height(&self, description: bool) -> i32 {
        if description {
            74
        } else {
            57
        }
    }

    /// The box of a list row.
    pub fn row_box(&self, c: &mut Canvas, r: Rect, radii: [i32; 4], hover: bool, active: bool) {
        let (fill, border) = match (active, hover) {
            (true, _) => (fg(7), fg(32)),
            (false, true) => (fg_pm(55), fg(16)),
            _ => (fg_pm(35), fg(8)),
        };
        c.fill_round_corners(r, radii, fill);
        c.stroke_round_corners(r, radii, 1, border);
    }

    /// A ListItem: icon, title, description, trailing text and chevron.
    pub fn row(&self, c: &mut Canvas, r: Rect, radii: [i32; 4], row: &Row<'_>) {
        if row.open {
            c.fill_round_corners(r, radii, fg_pm(55));
            c.stroke_round_corners(r, radii, 1, fg(16));
        } else {
            self.row_box(c, r, radii, row.hover, row.active);
        }
        let h = self.row_height(row.description.is_some()).min(r.h);
        self.row_content(c, Rect::new(r.x, r.y, r.w, h), row, 0);
    }

    /// The inside of a list row, in `r`, leaving `reserve` units at the end
    /// (for a toggle). Returns where the text ends.
    pub fn row_content(&self, c: &mut Canvas, r: Rect, row: &Row<'_>, reserve: i32) -> i32 {
        let mid = r.y + r.h / 2;
        let mut x = r.x + ROW_PAD_X;
        if let Some(ch) = row.icon {
            self.glyph(c, ch, 20, x, mid - 10, ROW_ICON);
            x += 20 + 14;
        }
        let end = r.right() - ROW_PAD_X - reserve;
        let mut right = end;
        if row.chevron != Chevron::None {
            let (name, dx) = match row.chevron {
                Chevron::Right => ("chevron-right", if row.hover { 2 } else { 0 }),
                Chevron::Down => ("chevron-down", 0),
                _ => ("chevron-up", 0),
            };
            self.icon(c, name, 18, end - 18 + dx, mid - 9, faint());
            right -= 18 + 12;
        }
        if let Some(t) = row.trailing {
            let f = font(12, Weight::Medium);
            let w = self.width(f, t).min((right - x) / 2);
            self.text_fit(c, f, right - w, mid, w, t, muted());
            right -= w + 12;
        }
        let tf = Font::Strong16;
        let df = Font::Small;
        let block = self.line(tf) + row.description.map_or(0, |_| self.line(df) + 2);
        let top = mid - block / 2;
        self.text_fit(c, tf, x, top + self.line(tf) / 2, right - x, row.title, text());
        if let Some(d) = row.description {
            self.text_fit(c, df, x, top + self.line(tf) + 2 + self.line(df) / 2, right - x, d, muted());
        }
        right
    }

    /// just UI's toggle, 54 × 34 at (`x`, `y`): a grey track with a white
    /// square knob; on, the track takes `highlight` (white by default) and
    /// the knob turns round and dark.
    pub fn toggle(&self, c: &mut Canvas, x: i32, y: i32, on: bool, highlight: u32, disabled: bool) {
        let f = |col: u32| if disabled { fade(col, 40) } else { col };
        let track = Rect::new(x, y, TOGGLE_W, TOGGLE_H);
        // just UI's white (black, in the light theme) is the accent's place.
        let highlight = if highlight == text() || highlight == TEXT { crate::color::accent() } else { highlight };
        if on {
            c.fill_round(track, TOGGLE_H / 2, f(highlight));
            c.fill_round(Rect::new(x + 24, y + 4, 26, 26), 13, f(crate::color::on(highlight)));
        } else {
            c.fill_round(track, TOGGLE_H / 2, f(knob()));
            c.fill_round(Rect::new(x + 4, y + 4, 26, 26), 9, f(if light() { TEXT } else { text() }));
        }
    }

    /// The height of a SettingRow.
    pub fn setting_height(&self, description: bool) -> i32 {
        if description {
            74
        } else {
            68
        }
    }

    /// A SettingRow: a list row with the toggle at its end.
    #[allow(clippy::too_many_arguments)]
    pub fn setting(&self, c: &mut Canvas, r: Rect, radii: [i32; 4], row: &Row<'_>, on: bool, highlight: u32, disabled: bool) {
        self.row_box(c, r, radii, row.hover && !disabled, false);
        let plain = Row { chevron: Chevron::None, ..*row };
        self.row_content(c, r, &plain, TOGGLE_W + 12);
        self.toggle(c, r.right() - 18 - TOGGLE_W, r.y + (r.h - TOGGLE_H) / 2, on, highlight, disabled);
    }

    // --------------------------------------------------------------- fields

    /// The face of a field's text.
    pub fn field_font(&self, kind: FieldKind) -> Font {
        match kind {
            FieldKind::Input => Font::Body,
            FieldKind::Search => Font::Text16,
            FieldKind::Code => Font::Text30,
        }
    }

    /// The height of a field of `lines` lines.
    pub fn field_height(&self, kind: FieldKind, lines: i32) -> i32 {
        let l = self.line(self.field_font(kind));
        match kind {
            FieldKind::Input => l * lines.max(1) + 24,
            FieldKind::Search => (l + 18).max(34),
            FieldKind::Code => l + 32,
        }
    }

    /// Where the eye of a PasswordInput is.
    pub fn eye_rect(&self, r: Rect) -> Rect {
        Rect::new(r.right() - 12 - 26, r.y + r.h / 2 - 13, 26, 26)
    }

    /// Where the text of a field goes (after its icon).
    fn field_inner(&self, r: Rect, f: &Field<'_>) -> (Rect, Option<char>) {
        let pad = if f.kind == FieldKind::Search { 12 } else { 16 };
        let ic = match (f.kind, f.password) {
            (FieldKind::Search, _) => f.icon.or_else(|| icon("search")),
            (FieldKind::Input, true) => f.icon.or_else(|| icon("lock")),
            (FieldKind::Code, _) => None,
            _ => f.icon,
        };
        let mut left = r.x + pad;
        if ic.is_some() {
            left += if f.kind == FieldKind::Search { 16 + 8 } else { 16 + 9 };
        }
        let right = if f.password { self.eye_rect(r).x - 6 } else { r.right() - pad };
        (Rect::new(left, r.y, (right - left).max(0), r.h), ic)
    }

    /// A text field: Input (dark, 12 round), SearchBar (a plain grey
    /// field, 12 round, no edge nor shadow: a ring while typing),
    /// PasswordInput or CodeInput.
    pub fn field(&self, c: &mut Canvas, r: Rect, f: &Field<'_>) {
        let search = f.kind == FieldKind::Search;
        let rad = if search { SEARCH_RADIUS.min(r.h / 2) } else { INPUT_RADIUS };
        if search {
            // just UI's simple search field: grey 118,118,128 at 24 %
            // (12 % on light), a little more while typing.
            let a = match (light(), f.focused) {
                (false, false) => 61,
                (false, true) => 77,
                (true, false) => 31,
                (true, true) => 41,
            };
            let fill = if f.disabled { fg(4) } else { f.fill.unwrap_or(rgba(118, 118, 128, a)) };
            c.fill_round(r, rad, fill);
            if f.focused {
                for k in 1..=2 {
                    c.stroke_round(r.grow(k), rad + k, 1, fg(28));
                }
            }
        } else {
            let border = if f.focused { fg(30) } else { fg(12) };
            let fill = if f.disabled { fg(4) } else { f.fill.unwrap_or(field()) };
            let border = if f.focused { border } else { f.border.unwrap_or(border) };
            c.fill_round(r, rad, fill);
            c.stroke_round(r, rad, 1, border);
        }
        if f.hover && !f.focused && !f.disabled {
            c.fill_round(r, rad, fg(3));
        }
        let (inner, ic) = self.field_inner(r, f);
        let font = self.field_font(f.kind);
        let line = self.line(font);
        let lines = if f.kind == FieldKind::Input { f.lines.max(1) } else { 1 };
        let top = if lines == 1 { r.y + (r.h - line) / 2 } else { r.y + 12 };
        if let Some(ch) = ic {
            let size = 16;
            self.glyph(c, ch, size, r.x + if search { 12 } else { 16 }, top + line / 2 - size / 2, fg(if search { 55 } else { 40 }));
        }
        if f.password {
            let e = self.eye_rect(r);
            self.icon_mid(c, if f.shown { "eye-off" } else { "eye" }, 18, e.x + 13, e.y + 13, fg(50));
        }
        let ink = if f.disabled { fg(38) } else { text() };
        let masked: String;
        let shown = if f.password && !f.shown {
            masked = f.text.chars().map(|_| '•').collect();
            masked.as_str()
        } else {
            f.text
        };
        let old = c.clip();
        c.set_clip(inner.intersect(&old));
        if f.kind == FieldKind::Code {
            let (s, color) = if shown.is_empty() { (f.placeholder, faint()) } else { (shown, ink) };
            // What was typed is drawn as it is, untranslated.
            let _raw = (!shown.is_empty()).then(justlang::Raw::begin);
            let w = text::spaced_width(self.fonts, font, s, 7);
            let x = inner.x + (inner.w - w) / 2;
            text::draw_spaced(self.fonts, c, font, x, top, s, 7, color);
            if f.focused && f.caret {
                let cx = if shown.is_empty() { inner.x + inner.w / 2 } else { x + w + 2 };
                c.fill(Rect::new(cx, top + 4, 2, line - 8), text());
            }
        } else if lines > 1 {
            let wrapped = if shown.is_empty() { Vec::new() } else { justlang::raw(|| self.wrap(font, shown, inner.w)) };
            if wrapped.is_empty() {
                self.text(c, font, inner.x, top, f.placeholder, faint());
            }
            let _raw = justlang::Raw::begin();
            // The last lines when there are more than fit.
            let skip = wrapped.len().saturating_sub(lines as usize);
            let mut y = top;
            for l in &wrapped[skip..] {
                self.text(c, font, inner.x, y, l, ink);
                y += line;
            }
            if f.focused && f.caret {
                let (cx, cy) = match wrapped.last() {
                    Some(l) => (inner.x + self.width(font, l) + 1, y - line),
                    None => (inner.x, top),
                };
                c.fill(Rect::new(cx, cy + 2, 1, line - 4), text());
            }
        } else {
            let w = justlang::raw(|| self.width(font, shown));
            // The end of a long text stays in sight while typing.
            let x = if w > inner.w - 2 { inner.right() - 2 - w } else { inner.x };
            if shown.is_empty() {
                self.text(c, font, inner.x, top, f.placeholder, faint());
            } else {
                justlang::raw(|| self.text(c, font, x, top, shown, ink));
            }
            if f.focused && f.caret {
                c.fill(Rect::new(x + w + 1, top + 2, 1, line - 4), text());
            }
        }
        c.set_clip(old);
    }

    // ---------------------------------------------------------------- texts

    /// A Field's label: small capitals, white 60 %.
    pub fn field_label(&self, c: &mut Canvas, x: i32, y: i32, s: &str) -> i32 {
        self.caps(c, Font::Caps, x, y, s, 1, fg(60));
        self.line(Font::Caps)
    }

    /// A section title (DrawerSectionTitle): grey capitals, `trailing` at
    /// the right of `w`. Returns its height.
    #[allow(clippy::too_many_arguments)]
    pub fn section(&self, c: &mut Canvas, x: i32, y: i32, w: i32, s: &str, trailing: Option<&str>, color: u32) -> i32 {
        let h = self.line(Font::Caps) + 4;
        self.caps(c, Font::Caps, x, y + 2, s, 1, color);
        if let Some(t) = trailing {
            let tw = self.width(Font::Small, t);
            self.text_mid(c, Font::Small, x + w - tw, y + h / 2, t, faint());
        }
        h
    }

    /// A StatusPill: green when `active`, grey otherwise. Returns its width.
    pub fn pill(&self, c: &mut Canvas, x: i32, y: i32, s: &str, ic: Option<char>, active: bool) -> i32 {
        let (fill, border, fg) = if active { (rgba(74, 222, 128, 26), rgba(74, 222, 128, 64), SUCCESS) } else { (fg(5), fg(8), muted()) };
        let w = self.pill_width(s, ic.is_some());
        let r = Rect::new(x, y, w, 20);
        c.fill_round(r, 10, fill);
        c.stroke_round(r, 10, 1, border);
        self.content_line(c, r, Font::Caps, s, ic, 13, 4, fg, Align::Center, 0);
        w
    }

    pub fn pill_width(&self, s: &str, ic: bool) -> i32 {
        self.width(Font::Caps, s) + if ic { 13 + 4 } else { 0 } + 18
    }

    /// A Tag: "neutral" grey, "info" white, "warning" gold, "danger" red,
    /// "success" a green pill. Returns its width.
    pub fn tag(&self, c: &mut Canvas, x: i32, y: i32, s: &str, ic: Option<char>, tone: &str) -> i32 {
        let (fg, fill, border, rad) = match tone {
            "warning" => (WARNING, rgba(251, 191, 36, 20), rgba(251, 191, 36, 46), 4),
            "info" => (text(), fg(8), fg(15), 4),
            "success" => (SUCCESS, rgba(74, 222, 128, 26), rgba(74, 222, 128, 51), 99),
            "danger" => (DANGER_TEXT, rgba(239, 68, 68, 31), DANGER_BORDER, 4),
            _ => (dim(), fg(6), fg(10), 4),
        };
        let (w, h) = self.tag_size(s, ic.is_some());
        let r = Rect::new(x, y, w, h);
        c.fill_round(r, rad, fill);
        c.stroke_round(r, rad, 1, border);
        self.content_line(c, r, Font::Caps, s, ic, 13, 4, fg, Align::Center, 0);
        w
    }

    pub fn tag_size(&self, s: &str, ic: bool) -> (i32, i32) {
        (self.width(Font::Caps, s) + if ic { 13 + 4 } else { 0 } + 16, self.line(Font::Caps) + 4)
    }

    // ------------------------------------------------------------- feedback

    fn alert_parts(&self, tone: &str, ic: Option<char>, description: bool) -> (Option<char>, Font, Font) {
        let default = match tone {
            "danger" => "circle-alert",
            "success" => "circle-check",
            "warning" => "triangle-alert",
            "info" => "info",
            _ => "",
        };
        let ic = ic.or_else(|| icon(default));
        (ic, if description { Font::Strong } else { Font::Body }, Font::Small)
    }

    /// The height of an alert `w` wide.
    pub fn alert_height(&self, w: i32, tone: &str, ic: Option<char>, title: &str, body: Option<&str>) -> i32 {
        let (ic, tf, bf) = self.alert_parts(tone, ic, body.is_some());
        let tx = 16 + if ic.is_some() { 26 } else { 0 };
        let wrap = (w - tx - 16).max(40);
        24 + self.paragraph_height(tf, wrap, title) + body.map_or(0, |b| self.paragraph_height(bf, wrap, b) + 2)
    }

    /// An Alert (red, with a circled "!") or a Notice of `tone`.
    #[allow(clippy::too_many_arguments)]
    pub fn alert(&self, c: &mut Canvas, r: Rect, tone: &str, ic: Option<char>, title: &str, body: Option<&str>) {
        let t = crate::color::tone(if tone.is_empty() { "danger" } else { tone });
        let (ic, tf, bf) = self.alert_parts(tone, ic, body.is_some());
        c.fill_round(r, ALERT_RADIUS, t.fill);
        c.stroke_round(r, ALERT_RADIUS, 1, t.border);
        let tx = 16 + if ic.is_some() { 26 } else { 0 };
        let wrap = (r.w - tx - 16).max(40);
        let mut y = r.y + 12;
        if let Some(ch) = ic {
            self.glyph(c, ch, 16, r.x + 16, y + self.line(tf) / 2 - 8, t.icon);
        }
        y += self.paragraph(c, tf, r.x + tx, y, wrap, title, t.text, Align::Start);
        if let Some(b) = body {
            self.paragraph(c, bf, r.x + tx, y + 2, wrap, b, fade(t.text, 80), Align::Start);
        }
    }

    /// A Spinner, 28 units round, centred on (`cx`, `cy`); `phase` turns
    /// it (thousandths of a turn: a full turn every 0.8 s).
    pub fn spinner(&self, c: &mut Canvas, cx: i32, cy: i32, phase: u32) {
        c.arc(cx, cy, 14, 2, 1000, fg(20));
        c.arc_span(cx, cy, 14, 2, phase, 250, text());
    }

    /// A bar of `permille` on `track` (HealthBar, progress).
    pub fn bar(&self, c: &mut Canvas, r: Rect, permille: u32, track: u32, color: u32) {
        let rad = r.h / 2;
        c.fill_round(r, rad, track);
        if permille > 0 {
            let w = (r.w * permille.min(1000) as i32 / 1000).max(r.h.min(r.w));
            c.fill_round(Rect::new(r.x, r.y, w, r.h), rad, color);
        }
    }

    /// The height of a TokenBox (a bar with its caption).
    pub fn token_box_height(&self) -> i32 {
        32 + self.line(Font::Strong13) + 8 + 6
    }

    /// TokenBox: the caption and the percentage over a 6 unit bar, in a faint box.
    pub fn token_box(&self, c: &mut Canvas, r: Rect, caption: &str, permille: u32, color: u32) {
        c.fill_round(r, 20, fg(2));
        c.stroke_round(r, 20, 1, fg(4));
        let (x, y, w) = (r.x + 20, r.y + 16, r.w - 40);
        self.caps(c, Font::Strong13, x, y, caption, 1, muted());
        let pct = alloc::format!("{}%", (permille + 5) / 10);
        let pw = self.width(Font::Strong13, &pct);
        self.text(c, Font::Strong13, x + w - pw, y, &pct, text());
        let by = y + self.line(Font::Strong13) + 8;
        self.bar(c, Rect::new(x, by, w, 6), permille, fg(10), color);
    }

    /// A Divider: a line, or "— OPPURE —" with a label. Returns its height.
    pub fn divider(&self, c: &mut Canvas, x: i32, y: i32, w: i32, label: &str, color: u32) -> i32 {
        if label.is_empty() {
            self.hline(c, x, y + 4, w, color);
            return 9;
        }
        let f = Font::Caps;
        let h = self.line(f) + 8;
        let lw = self.caps_width(f, label, 1);
        let mid = y + h / 2;
        let half = lw / 2 + 16;
        let cx = x + w / 2;
        self.hline(c, x, mid, (cx - half - x).max(0), color);
        self.hline(c, cx + half, mid, (x + w - cx - half).max(0), color);
        self.caps(c, f, cx - lw / 2, mid - self.line(f) / 2, label, 1, faint());
        h
    }

    /// The size of a Metric.
    pub fn metric_size(&self, caption: Option<&str>, value: &str, sub: Option<&str>) -> (i32, i32) {
        let mut w = self.width(Font::Title, value);
        let mut h = self.line(Font::Title);
        if let Some(t) = caption {
            w = w.max(self.caps_width(Font::Strong13, t, 1));
            h += self.line(Font::Strong13) + 8;
        }
        if let Some(s) = sub {
            w = w.max(self.width(Font::Body, s));
            h += self.line(Font::Body) + 4;
        }
        (w, h)
    }

    /// A Metric: the caption small and in capitals, the value large, the
    /// description under it.
    #[allow(clippy::too_many_arguments)]
    pub fn metric(&self, c: &mut Canvas, x: i32, y: i32, caption: Option<&str>, value: &str, sub: Option<&str>, color: u32) {
        let mut y = y;
        if let Some(t) = caption {
            self.caps(c, Font::Strong13, x, y, t, 1, rgb(0x777777));
            y += self.line(Font::Strong13) + 8;
        }
        self.text(c, Font::Title, x, y, value, color);
        y += self.line(Font::Title) + 4;
        if let Some(s) = sub {
            self.text(c, Font::Body, x, y, s, muted());
        }
    }

    /// The height of a DetailRow.
    pub fn detail_height(&self) -> i32 {
        self.line(Font::Title15).max(self.line(Font::Body)) + 27
    }

    /// A DetailRow: the label grey at the left, the value white at the
    /// right, a hairline under them.
    pub fn detail(&self, c: &mut Canvas, r: Rect, label: &str, value: Option<&str>) {
        let mid = r.y + r.h / 2;
        let vw = value.map_or(0, |v| self.width(Font::Title15, v).min(r.w * 2 / 3));
        self.text_fit(c, Font::Body, r.x, mid, r.w - vw - 12, label, muted());
        if let Some(v) = value {
            self.text_fit(c, Font::Title15, r.right() - vw, mid, vw, v, text());
        }
        self.hline(c, r.x, r.bottom() - 1, r.w, fg(4));
    }

    /// The size of a Price.
    pub fn price_size(&self, amount: &str, period: Option<&str>) -> (i32, i32) {
        let w = self.width(Font::Title, amount) + period.map_or(0, |p| 4 + self.width(Font::Small, p));
        (w.max(125), self.line(Font::Title))
    }

    /// A Price: the amount large and heavy, the period small and grey on
    /// its baseline.
    pub fn price(&self, c: &mut Canvas, x: i32, y: i32, amount: &str, period: Option<&str>) {
        let w = self.text(c, Font::Title, x, y, amount, text());
        if let Some(p) = period {
            let base = y + self.fonts.metrics(Font::Title).1;
            self.text(c, Font::Small, x + w + 4, base - self.fonts.metrics(Font::Small).1, p, faint());
        }
    }

    /// The height of a CheckList line `w` wide.
    pub fn check_height(&self, w: i32, s: &str) -> i32 {
        self.paragraph_height(Font::Body, (w - 22).max(40), s).max(16)
    }

    /// A line of a CheckList: a check mark (a dash when not `ticked`).
    pub fn check(&self, c: &mut Canvas, x: i32, y: i32, w: i32, s: &str, ticked: bool) {
        let (mark, mc, tc) = if ticked { ("check", muted(), dim()) } else { ("minus", faint(), faint()) };
        self.icon(c, mark, 14, x, y + self.line(Font::Body) / 2 - 7, mc);
        self.paragraph(c, Font::Body, x + 22, y, (w - 22).max(40), s, tc, Align::Start);
    }

    /// An avatar: the initial in a circle of radius `rad` (AccountChip,
    /// SidebarUser, ProfileHero).
    pub fn avatar(&self, c: &mut Canvas, cx: i32, cy: i32, rad: i32, name: &str, large: bool) {
        let r = Rect::new(cx - rad, cy - rad, 2 * rad, 2 * rad);
        if large {
            c.shadow(r, rad, 24, 150);
            c.fill_round(r, rad, fg_pm(75));
            c.stroke_round(r, rad, 2, fg(16));
        } else {
            c.shadow(r, rad, 8, 128);
            c.fill_round(r, rad, rgb(0x111111));
            c.stroke_round(r, rad, 1, fg(18));
        }
        let f = if large { Font::Title } else { font(rad * 4 / 5, Weight::Bold) };
        self.text_center(c, f, cx, cy, &initial(name, '?'), text());
    }

    /// The online dot of an avatar, centred on (`cx`, `cy`).
    pub fn online_dot(&self, c: &mut Canvas, cx: i32, cy: i32) {
        c.fill_circle(cx, cy, 11, DOT_RING);
        c.fill_circle(cx, cy, 8, SUCCESS);
    }

    /// An AccountChip `r` (71 high): avatar, name, e-mail; with a `button`
    /// label, the small button at the end ([`chip_button`](Self::chip_button)).
    #[allow(clippy::too_many_arguments)]
    pub fn chip(&self, c: &mut Canvas, r: Rect, name: &str, mail: Option<&str>, button: Option<&str>, hover: bool) {
        c.fill_round(r, 20, fg(5));
        c.stroke_round(r, 20, 1, fg(10));
        let (ax, mid) = (r.x + 42, r.y + r.h / 2);
        self.avatar(c, ax, mid, 22, name, false);
        let mut right = r.right() - 20;
        if let Some(label) = button {
            let b = self.chip_button(r, label);
            c.fill_round(b, 12, if hover { fg(16) } else { fg(8) });
            c.stroke_round(b, 12, 1, fg(12));
            self.text_center(c, Font::Small, b.x + b.w / 2, b.y + b.h / 2, label, soft());
            right = b.x - 12;
        }
        let x = ax + 22 + 14;
        let (nf, mf) = (Font::Strong15, Font::Small);
        let block = self.line(nf) + mail.map_or(0, |_| self.line(mf));
        let top = mid - block / 2;
        self.text_fit(c, nf, x, top + self.line(nf) / 2, right - x, name, text());
        if let Some(m) = mail {
            self.text_fit(c, mf, x, top + self.line(nf) + self.line(mf) / 2, right - x, m, faint());
        }
    }

    /// Where the button of a chip is.
    pub fn chip_button(&self, r: Rect, label: &str) -> Rect {
        let w = self.width(Font::Small, label) + 20;
        Rect::new(r.right() - 20 - w, r.y + r.h / 2 - 12, w, 24)
    }

    /// The height of an empty state `w` wide.
    pub fn empty_height(&self, w: i32, ic: bool, title: &str, body: Option<&str>) -> i32 {
        let wrap = (w - 40).max(40);
        let tf = if body.is_some() { Font::Strong15 } else { Font::Body };
        40 + if ic { 28 + 12 } else { 0 }
            + self.paragraph_height(tf, wrap, title)
            + body.map_or(0, |b| self.paragraph_height(Font::Body, wrap, b) + 6)
    }

    /// ListEmpty: a dashed box with the icon, the title and the text, centred.
    pub fn empty(&self, c: &mut Canvas, r: Rect, ic: Option<char>, title: &str, body: Option<&str>) {
        c.fill_round(r, 12, fg(2));
        self.dashed(c, r, 12, fg(10));
        let wrap = (r.w - 40).max(40);
        let mut y = r.y + 20;
        if let Some(ch) = ic {
            self.glyph(c, ch, 28, r.x + r.w / 2 - 14, y, muted());
            y += 28 + 12;
        }
        let (tf, tc) = if body.is_some() { (Font::Strong15, soft()) } else { (Font::Body, muted()) };
        y += self.paragraph(c, tf, r.x + 20, y, wrap, title, tc, Align::Center);
        if let Some(b) = body {
            self.paragraph(c, Font::Body, r.x + 20, y + 6, wrap, b, muted(), Align::Center);
        }
    }

    /// The height of a FeatureRow `w` wide.
    pub fn feature_height(&self, w: i32, title: &str, body: Option<&str>) -> i32 {
        let wrap = (w - 18 - 48 - 18).max(40);
        let block = self.paragraph_height(Font::Title15, wrap, title) + body.map_or(0, |b| self.paragraph_height(Font::Small, wrap, b));
        28 + block.max(36)
    }

    /// FeatureRow: the icon in a small tile, the title and the text, on a
    /// faint panel.
    pub fn feature(&self, c: &mut Canvas, r: Rect, ic: Option<char>, title: &str, body: Option<&str>) {
        c.fill_round(r, 16, fg(3));
        c.stroke_round(r, 16, 1, fg(7));
        let mid = r.y + r.h / 2;
        let tile = Rect::new(r.x + 18, mid - 18, 36, 36);
        c.fill_round(tile, 10, fg(6));
        c.stroke_round(tile, 10, 1, fg(10));
        if let Some(ch) = ic {
            self.glyph_mid(c, ch, 18, tile.x + 18, mid, soft());
        }
        let x = r.x + 18 + 48;
        let wrap = (r.w - 18 - 48 - 18).max(40);
        let block = self.paragraph_height(Font::Title15, wrap, title) + body.map_or(0, |b| self.paragraph_height(Font::Small, wrap, b));
        let y = mid - block / 2;
        let y = y + self.paragraph(c, Font::Title15, x, y, wrap, title, text(), Align::Start);
        if let Some(b) = body {
            self.paragraph(c, Font::Small, x, y, wrap, b, faint(), Align::Start);
        }
    }

    /// The tile of a WidgetTile (radius 22, gradient, light edge) with its
    /// header: icon and title in capitals. Returns where its content goes.
    pub fn widget(&self, c: &mut Canvas, r: Rect, ic: Option<char>, title: &str, hover: bool) -> Rect {
        c.shadow(r, WIDGET_RADIUS, 20, 120);
        let (top, bottom) = if hover { (fg_pm(95), fg_pm(50)) } else { (fg_pm(78), fg_pm(40)) };
        c.fill_round_grad(r, WIDGET_RADIUS, top, bottom);
        c.stroke_round(r, WIDGET_RADIUS, 1, if hover { fg(13) } else { fg(9) });
        c.sheen_round(r, WIDGET_RADIUS, 1, fg(7));
        let inner = r.grow(-18);
        if title.is_empty() && ic.is_none() {
            return inner;
        }
        let f = Font::Strong13;
        let h = self.line(f).max(16);
        let mut x = inner.x;
        if let Some(ch) = ic {
            self.glyph(c, ch, 16, x, inner.y + h / 2 - 8, rgb(0xD4D4D8));
            x += 16 + 8;
        }
        self.caps(c, f, x, inner.y + (h - self.line(f)) / 2, title, 1, muted());
        Rect::new(inner.x, inner.y + h + 12, inner.w, (inner.h - h - 12).max(0))
    }

    /// A toast `r` (60 high): a glass pill with the icon, the message and
    /// maybe an action button ([`toast_button`](Self::toast_button)).
    #[allow(clippy::too_many_arguments)]
    pub fn toast(&self, c: &mut Canvas, r: Rect, ic: Option<char>, s: &str, action: Option<&str>, tone: Option<&str>, hover: bool) {
        let t = tone.map(crate::color::tone);
        c.shadow(r, 30, 24, 115);
        c.fill_round(r, 30, BAR);
        c.stroke_round(r, 30, 1, white(10));
        let mid = r.y + r.h / 2;
        let mut x = r.x + 22;
        if let Some(ch) = ic {
            self.glyph(c, ch, 18, x, mid - 9, t.map_or(TEXT, |t| t.icon));
            x += 18 + 10;
        }
        let mut right = r.right() - 22;
        if let Some(label) = action {
            let b = self.toast_button(r, label);
            c.fill_round(b, 24, if hover { rgb(0x5A5A63) } else { KNOB });
            self.text_center(c, Font::Strong, b.x + b.w / 2, b.y + b.h / 2, label, TEXT);
            right = b.x - 10;
        }
        self.text_fit(c, Font::Title15, x, mid, right - x, s, t.map_or(TEXT, |t| t.text));
    }

    /// Where the action button of a toast is.
    pub fn toast_button(&self, r: Rect, label: &str) -> Rect {
        let w = self.width(Font::Strong, label) + 40;
        Rect::new(r.right() - 6 - w, r.y + r.h / 2 - 24, w, 48)
    }

    /// The pieces of a TabBar `r` with `count` tabs.
    pub fn tab_rects(&self, r: Rect, count: usize) -> Vec<Rect> {
        let inner = r.grow(-6);
        let n = count.max(1) as i32;
        let w = (inner.w - 3 * (n - 1)) / n;
        (0..count as i32).map(|i| Rect::new(inner.x + i * (w + 3), inner.y, w, inner.h.min(56))).collect()
    }

    /// A TabBar: glass bar 70 high, the pieces side by side, the active one
    /// a pill and its neighbours rounded towards it. `tabs`: (label, icon).
    pub fn tab_bar(&self, c: &mut Canvas, r: Rect, tabs: &[(&str, Option<char>)], active: Option<usize>, hover: Option<usize>) {
        c.shadow(r, 35, 24, 90);
        c.fill_round(r, 35, BAR);
        c.stroke_round(r, 35, 1, white(10));
        let n = tabs.len();
        for (i, (piece, (label, ic))) in self.tab_rects(r, n).into_iter().zip(tabs).enumerate() {
            let mut radii = corners(i, n, 28, 8, true);
            match active {
                Some(a) if a == i => radii = [28; 4],
                Some(a) if a + 1 == i => (radii[0], radii[3]) = (16, 16),
                Some(a) if i + 1 == a => (radii[1], radii[2]) = (16, 16),
                _ => {}
            }
            let on = active == Some(i);
            let fill = if on {
                KNOB
            } else if hover == Some(i) {
                PIECE_HOVER
            } else {
                PIECE
            };
            c.fill_round_corners(piece, radii, fill);
            let ink = if on { TEXT } else { white(75) };
            let f = if on { Font::Strong13 } else { Font::Label13 };
            let block = ic.map_or(0, |_| 20) + if label.is_empty() { 0 } else { self.line(f) } + 2;
            let mut y = piece.y + (piece.h - block) / 2;
            if let Some(ch) = ic {
                self.glyph(c, *ch, 20, piece.x + piece.w / 2 - 10, y, ink);
                y += 22;
            }
            if !label.is_empty() {
                let t = self.fonts.fit(f, label, piece.w - 8);
                let w = self.width(f, &t);
                self.text(c, f, piece.x + (piece.w - w) / 2, y, &t, ink);
            }
        }
    }

    /// A day of a MonthGrid in `r` (square): the chosen day a light pill,
    /// today brighter, the days of other months faint.
    pub fn day(&self, c: &mut Canvas, r: Rect, label: &str, d: Day) {
        let (fill, ink, rad, f) = if d.selected {
            (rgb(0xF5F5F7), rgb(0x0B0C10), r.w / 2, Font::Strong15)
        } else if d.today {
            (fg(22), text(), 6, Font::Strong15)
        } else if d.outside {
            (fg(4), fg(45), 6, font(15, Weight::Medium))
        } else {
            (if d.hover { fg(16) } else { fg(10) }, text(), 6, font(15, Weight::Medium))
        };
        c.fill_round(r, rad, fill);
        self.text_center(c, f, r.x + r.w / 2, r.y + r.h / 2, label, ink);
    }
}
