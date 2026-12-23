//! Pieces the screens are built from, in just UI (github.com/justapps-it/
//! justUi, the look of justOS): its colours, glass panels, tiles,
//! soft-pixel symbols, white pill buttons, toggles, fields, and the loop
//! that turns the mouse and keyboard into events. The components that are
//! more than a few lines come from [`justkit`] ([`kit`]).

use super::cursor::Cursor;
use super::gfx::{Canvas, Rect};
use super::text::{self, Font};
use super::Display;
use crate::dev::input::{self, KeyEvent};

// ----------------------------------------------------------------------------
// The colours
//
// just UI is dark glass: panels of the blurred wallpaper under a dark tint,
// with a thin white line all round and a lighter one along the top; white
// text, grey secondary text; translucent white for rows, the selected
// thing and the pointer's. There is one look (the light theme of earlier
// versions is gone; old settings files that name it are read as just UI).
// The functions below ([`text`], [`well`], [`line`]...) are cheap.

/// The colours of the interface (0xAARRGGBB).
pub struct Palette {
    /// The gradient of a panel, top to bottom.
    pub panel_top: u32,
    pub panel_bottom: u32,
    /// Inner panes, fields, cards.
    pub well: u32,
    pub text: u32,
    pub text_dim: u32,
    pub text_faint: u32,
    /// The thin line round panels, wells and buttons; separators.
    pub line: u32,
    /// The lighter line along the top of a panel.
    pub sheen: u32,
    /// The selected row or item, and the one under the pointer.
    pub sel: u32,
    pub hover: u32,
    /// A faint pane drawn on a well (rows, cards inside a window).
    pub pane: u32,
    /// An empty cell of a slider; the track of a switch that is off.
    pub cell: u32,
    /// The gradient of a grey tile (window buttons), and its symbol.
    pub knob_top: u32,
    pub knob_bottom: u32,
    pub knob_glyph: u32,
    /// How strong shadows are, in percent of the dark theme's.
    pub shadow: u32,
}

/// just UI's colours.
pub const DARK: Palette = Palette {
    // Popups and menus: glass that stays legible over windows.
    panel_top: 0xF014_1620,
    panel_bottom: 0xF010_1219,
    // The content of a window, on its glass (black 35 %).
    well: 0x5900_0000,
    text: 0xFFFF_FFFF,
    text_dim: justkit::color::MUTED,
    text_faint: justkit::color::FAINT,
    line: 0x1FFF_FFFF,
    sheen: 0x2EFF_FFFF,
    sel: 0x29FF_FFFF,
    hover: 0x0FFF_FFFF,
    pane: 0x09FF_FFFF,
    cell: 0x1AFF_FFFF,
    knob_top: 0xFF4A_4A53,
    knob_bottom: 0xFF3A_3A42,
    knob_glyph: 0xFFFF_FFFF,
    shadow: 100,
};

/// The light theme: frosted white glass, near-black text, translucent
/// black where the dark theme has translucent white.
pub const LIGHT: Palette = Palette {
    panel_top: 0xF5F8_F8FA,
    panel_bottom: 0xF5EF_EFF3,
    well: 0x59FF_FFFF,
    text: 0xFF1D_1D1F,
    text_dim: justkit::color::MUTED_LIGHT,
    text_faint: justkit::color::FAINT_LIGHT,
    line: 0x1A00_0000,
    sheen: 0x99FF_FFFF,
    sel: 0x1A00_0000,
    hover: 0x0C00_0000,
    pane: 0x08_000000,
    cell: 0x1400_0000,
    knob_top: 0xFFFF_FFFF,
    knob_bottom: 0xFFEC_ECF0,
    knob_glyph: 0xFF1D_1D1F,
    shadow: 55,
};

/// High contrast, dark: black windows, white text, visible lines.
pub const HC_DARK: Palette = Palette {
    panel_top: 0xFF00_0000,
    panel_bottom: 0xFF00_0000,
    well: 0xF200_0000,
    text: 0xFFFF_FFFF,
    text_dim: 0xFFE0_E0E0,
    text_faint: 0xFFC0_C0C0,
    line: 0xB3FF_FFFF,
    sheen: 0x80FF_FFFF,
    sel: 0x59FF_FFFF,
    hover: 0x33FF_FFFF,
    pane: 0x1AFF_FFFF,
    cell: 0x4DFF_FFFF,
    knob_top: 0xFF30_3030,
    knob_bottom: 0xFF20_2020,
    knob_glyph: 0xFFFF_FFFF,
    shadow: 100,
};

/// High contrast, light: white windows, black text, visible lines.
pub const HC_LIGHT: Palette = Palette {
    panel_top: 0xFFFF_FFFF,
    panel_bottom: 0xFFFF_FFFF,
    well: 0xF2FF_FFFF,
    text: 0xFF00_0000,
    text_dim: 0xFF20_2020,
    text_faint: 0xFF40_4040,
    line: 0xB300_0000,
    sheen: 0xFFFF_FFFF,
    sel: 0x4000_0000,
    hover: 0x2600_0000,
    pane: 0x1400_0000,
    cell: 0x3300_0000,
    knob_top: 0xFFFF_FFFF,
    knob_bottom: 0xFFE0_E0E0,
    knob_glyph: 0xFF00_0000,
    shadow: 55,
};

static CONTRAST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// High contrast on or off (from the settings).
pub fn set_contrast(on: bool) {
    CONTRAST.store(on, core::sync::atomic::Ordering::Relaxed);
}

/// Is high contrast on?
pub fn contrast() -> bool {
    CONTRAST.load(core::sync::atomic::Ordering::Relaxed)
}

/// The colours in use: the light theme's inside windows when it is
/// chosen, just UI's dark ones elsewhere; the high-contrast ones when
/// that is on.
#[inline]
pub fn palette() -> &'static Palette {
    match (justkit::color::light(), contrast()) {
        (true, false) => &LIGHT,
        (false, false) => &DARK,
        (true, true) => &HC_LIGHT,
        (false, true) => &HC_DARK,
    }
}

/// Is the light theme in use here (inside a window, when chosen)?
#[inline]
pub fn is_light() -> bool {
    justkit::color::light()
}

/// The foreground at opacity `a` (0..=255): white on dark, black (a little
/// weaker) on light. For the translucent whites of the dark theme.
#[inline]
pub fn fg(a: u32) -> u32 {
    if is_light() {
        (a * 3 / 4).min(255) << 24
    } else {
        (a.min(255) << 24) | 0x00FF_FFFF
    }
}

/// The highlight ([`ACCENT`] in the dark theme, near black in the light).
#[inline]
pub fn accent() -> u32 {
    if let Some(c) = justkit::color::accent_chosen() {
        return c;
    }
    if is_light() {
        0xFF1D_1D1F
    } else {
        ACCENT
    }
}

/// What goes on [`accent`] ([`INK`] in the dark theme, white in the light).
#[inline]
pub fn ink() -> u32 {
    if let Some(c) = justkit::color::accent_chosen() {
        return justkit::color::on(c);
    }
    if is_light() {
        WHITE
    } else {
        INK
    }
}

/// just UI's components (buttons, rows, fields, alerts, Lucide's
/// symbols...) on the system's fonts.
pub fn kit() -> justkit::Kit<'static> {
    justkit::Kit::new(text::all(), super::res::symbols())
}

/// Lucide's symbol `name` (a name of lucide.dev), if the atlas has it.
pub fn symbol(name: &str) -> Option<char> {
    justkit::icon(name)
}

#[inline]
pub fn panel_top() -> u32 {
    palette().panel_top
}

#[inline]
pub fn panel_bottom() -> u32 {
    palette().panel_bottom
}

#[inline]
pub fn well() -> u32 {
    palette().well
}

#[inline]
pub fn text() -> u32 {
    palette().text
}

#[inline]
pub fn text_dim() -> u32 {
    palette().text_dim
}

#[inline]
pub fn text_faint() -> u32 {
    palette().text_faint
}

#[inline]
pub fn line() -> u32 {
    palette().line
}

#[inline]
pub fn sheen() -> u32 {
    palette().sheen
}

#[inline]
pub fn sel() -> u32 {
    palette().sel
}

#[inline]
pub fn hover() -> u32 {
    palette().hover
}

#[inline]
pub fn pane() -> u32 {
    palette().pane
}

#[inline]
pub fn cell() -> u32 {
    palette().cell
}

/// The grey tile's gradient, top and bottom.
#[inline]
pub fn knob_grad() -> (u32, u32) {
    let p = palette();
    (p.knob_top, p.knob_bottom)
}

/// The colour of a symbol on a grey tile.
#[inline]
pub fn knob_glyph() -> u32 {
    palette().knob_glyph
}

/// A shadow's `strength` (0..=255) in the theme in use.
#[inline]
pub fn shadow_strength(strength: u32) -> u32 {
    strength * palette().shadow / 100
}

// Fixed colours.

/// just UI's highlight: white (the text cursor, progress, focus, what is
/// chosen). Text on it is [`INK`].
pub const ACCENT: u32 = 0xFFFF_FFFF;
/// Black, for text and symbols on white.
pub const INK: u32 = 0xFF00_0000;
/// Things that call for attention (just UI's warning amber).
pub const ORANGE: u32 = 0xFFFC_D34D;
/// The fill of primary buttons and switches that are on (white, a little
/// greyer at the bottom), top and bottom. Text on it is [`INK`].
pub const ORANGE_GRAD: (u32, u32) = (0xFFFF_FFFF, 0xFFEC_ECF0);
/// just UI's tones: danger, success, warning.
pub const RED: u32 = 0xFFF8_7171;
pub const GREEN: u32 = 0xFF4A_DE80;
pub const WARNING: u32 = 0xFFFC_D34D;
/// A danger button's fill and text.
pub const DANGER_FILL: u32 = 0x24EF_4444;
pub const DANGER_TEXT: u32 = 0xFFFC_A5A5;
/// The glow in the corner of a card.
pub const GLOW: u32 = 0xFF3A_3A48;
/// The light line along the top of a tile (whatever its colour).
pub const TILE_SHEEN: u32 = 0x47FF_FFFF;

// Text and glass straight on the wallpaper (the desktop clock, the
// launcher, the overview, the lock screen): white, or ink where the
// picture is light.
pub const WHITE: u32 = 0xFFFF_FFFF;
pub const WHITE_DIM: u32 = 0xFFCC_CCCC;
pub const WHITE_FAINT: u32 = 0xFF88_8888;
pub const INK_DIM: u32 = 0xFF4A_4850;
/// just UI's glass over the wallpaper (the sidebar's rgba(16,18,26,.68),
/// a little stronger where there is no blur under it).
pub const GLASS_STRONG: u32 = 0xD910_121A;
/// Light glass over the wallpaper (where a window will snap).
pub const GLASS_LIGHT: u32 = 0x40FF_FFFF;
/// The edge of glass: white 12 %.
pub const GLASS_EDGE: u32 = 0x1FFF_FFFF;

// ----------------------------------------------------------------------------
// Surfaces

/// The soft shadow under a surface, `size` units wide, at `strength`
/// (0..=255, weaker in the light theme), with a thin darker one right under
/// its edge.
pub fn drop_shadow(c: &mut Canvas, r: Rect, rad: i32, size: i32, strength: u32) {
    c.shadow(r, rad, size, shadow_strength(strength));
    c.shadow(r, rad, 3, shadow_strength(strength * 2 / 3));
}

/// A panel (menus, popups, cards over the wallpaper): just UI's glass
/// where the blurred wallpaper is not at hand, a thin white line all round
/// and a lighter one along the top. No shadow: see [`drop_shadow`].
pub fn panel(c: &mut Canvas, r: Rect, rad: i32) {
    c.fill_round_grad(r, rad, panel_top(), panel_bottom());
    c.stroke_round(r, rad, 1, line());
    c.sheen_round(r, rad, 1, sheen());
}

/// A box on a window's content (cards, rows, fields' wells): just UI's
/// translucent white with a thin white line.
pub fn well_pane(c: &mut Canvas, r: Rect, rad: i32) {
    c.fill_round(r, rad, fg(0x09));
    c.stroke_round(r, rad, 1, fg(0x14));
}

/// A tile: a rounded rectangle with a vertical gradient (`grad`: top,
/// bottom), the light line along its top and a small shadow under it.
/// Square tiles take a corner of about a quarter of their side.
pub fn tile(c: &mut Canvas, r: Rect, rad: i32, grad: (u32, u32)) {
    c.shadow(r, rad, 2, shadow_strength(70));
    c.fill_round_grad(r, rad, grad.0, grad.1);
    c.sheen_round(r, rad, 1, TILE_SHEEN);
}

/// Lighter, for the thing under the pointer: `amount` (0..=255) of the way
/// to white.
pub fn lighten(c: u32, amount: u32) -> u32 {
    (super::gfx::mix(c, 0xFFFF_FFFF, amount) & 0xFF_FFFF) | (c & 0xFF00_0000)
}

/// just UI's glass: the blurred wallpaper (`blur`, the size of the screen)
/// under `tint`, a thin white line all round and a lighter one along the
/// top, with a deep soft shadow.
pub fn glass(c: &mut Canvas, blur: &Canvas, r: Rect, rad: i32, tint: u32) {
    drop_shadow(c, r, rad, 30, 110);
    glass_flat(c, blur, r, rad, tint);
}

/// [`glass`] without its shadow.
pub fn glass_flat(c: &mut Canvas, blur: &Canvas, r: Rect, rad: i32, tint: u32) {
    if blur.w > 0 && blur.h > 0 {
        c.blit_round(blur, r, rad, tint);
    } else {
        c.fill_round(r, rad, tint | 0xF000_0000);
    }
    c.stroke_round(r, rad, 1, GLASS_EDGE);
    c.sheen_round(r, rad, 1, sheen());
}

// ----------------------------------------------------------------------------
// Soft pixels
//
// Symbols made of grid squares, as on justapps.it: corners that stick out
// are rounded by half a cell, inside corners filled in by 0.38 of a cell.
// A symbol is a few rows of text: '#' (or any other byte) fills a cell, '.'
// or ' ' leaves it empty. Cell sizes are in thousandths of a unit, so a
// symbol can have cells of 2.5 or 3.4 units and still look the same at any
// scale.

/// Close: a cross.
pub const GLYPH_CLOSE: [&str; 5] = ["#...#", ".#.#.", "..#..", ".#.#.", "#...#"];

/// The size of a soft-pixel symbol with cells `cell` thousandths of a unit
/// wide, in thousandths of a unit.
pub fn soft_size(rows: &[&str], cell: i32) -> (i32, i32) {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0) as i32;
    (cols * cell, rows.len() as i32 * cell)
}

/// Draws a soft-pixel symbol with its top-left corner at (`x`, `y`)
/// thousandths of a unit, each filled cell in `color(byte)`.
pub fn soft_pixels_at(c: &mut Canvas, rows: &[&str], x: i32, y: i32, cell: i32, color: &dyn Fn(u8) -> u32) {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if cols == 0 {
        return;
    }
    let mut keys = alloc::vec![0u8; cols * rows.len()];
    for (j, row) in rows.iter().enumerate() {
        for (i, &b) in row.as_bytes().iter().enumerate() {
            keys[j * cols + i] = if b == b'.' || b == b' ' { 0 } else { b };
        }
    }
    c.soft_grid(&keys, cols as i32, x, y, cell, color);
}

/// Draws a soft-pixel symbol in one colour, centred in `r`, cells `cell`
/// thousandths of a unit wide.
pub fn soft_pixels_in(c: &mut Canvas, rows: &[&str], r: Rect, cell: i32, color: u32) {
    soft_pixels_keyed(c, rows, r, cell, &|_| color);
}

/// Draws a soft-pixel symbol centred in `r`, each filled cell in
/// `color(byte)` ('o' for the orange dot of a picture, say).
pub fn soft_pixels_keyed(c: &mut Canvas, rows: &[&str], r: Rect, cell: i32, color: &dyn Fn(u8) -> u32) {
    let (w, h) = soft_size(rows, cell);
    soft_pixels_at(c, rows, r.x * 1000 + (r.w * 1000 - w) / 2, r.y * 1000 + (r.h * 1000 - h) / 2, cell, color);
}

/// Does text on the blurred wallpaper inside `r` read better dark? (The
/// glass is light over a bright sky and dark over the woods.)
pub fn wants_ink(blur: &Canvas, r: Rect) -> bool {
    // The light tint adds about a quarter of white.
    luminance(blur, r) * 3 / 4 + 0x40 > 128
}

/// The mean brightness (0..=255) of `blur` inside `r`, from a few samples.
pub fn luminance(blur: &Canvas, r: Rect) -> u32 {
    let mut sum = 0u64;
    let mut n = 0u64;
    let step_x = (r.w / 12).max(1);
    let step_y = (r.h / 4).max(1);
    let mut y = r.y + step_y / 2;
    while y < r.bottom() {
        let mut x = r.x + step_x / 2;
        while x < r.right() {
            let p = blur.get(x, y);
            let (rr, gg, bb) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
            sum += (rr * 299 + gg * 587 + bb * 114) as u64 / 1000;
            n += 1;
            x += step_x;
        }
        y += step_y;
    }
    if n == 0 {
        255
    } else {
        (sum / n) as u32
    }
}

/// A symbol in a colour: Lucide's, just UI's icons (the names of the old
/// pixel glyphs, "g-search", stand for theirs).
pub fn glyph(c: &mut Canvas, name: &str, size: i32, x: i32, y: i32, color: u32) {
    if let Some(ch) = symbol(lucide_name(name)) {
        kit().glyph(c, ch, size, x, y, color);
    }
}

/// The area a panel's shadow reaches.
pub fn with_shadow(r: Rect) -> Rect {
    r.grow(24).offset(0, 7)
}

/// A label in small spaced capitals ("OGGI", "CERCA NEL WEB").
pub fn caps(c: &mut Canvas, x: i32, y: i32, label: &str, color: u32) -> i32 {
    let label = &*justlang::tr(label);
    let mut cx = x;
    for ch in label.chars().flat_map(|ch| ch.to_uppercase()) {
        let mut buf = [0u8; 4];
        cx += text::draw(c, Font::Caps, cx, y, ch.encode_utf8(&mut buf), color) + 2;
    }
    cx - x
}

/// Width of [`caps`] text.
pub fn caps_width(label: &str) -> i32 {
    justlang::tr(label).chars().flat_map(|ch| ch.to_uppercase()).map(|ch| text::advance(Font::Caps, ch) + 2).sum()
}

/// A button, as just UI draws it: a pill; `primary` is white with black
/// text, the others translucent white with a thin line.
pub fn button(c: &mut Canvas, r: Rect, label: &str, primary: bool, hover: bool) {
    let b = justkit::Button {
        text: label,
        style: if primary { justkit::Style::Primary } else { justkit::Style::Secondary },
        hover,
        ..Default::default()
    };
    kit().button(c, r, &b);
}

/// A button that does harm (delete, erase): just UI's danger pill.
pub fn button_danger(c: &mut Canvas, r: Rect, label: &str, hover: bool) {
    let b = justkit::Button { text: label, style: justkit::Style::Danger, hover, ..Default::default() };
    kit().button(c, r, &b);
}

/// A pill button in a colour of its own, `fg` its text.
pub fn button_color(c: &mut Canvas, r: Rect, label: &str, bg: u32, fg: u32) {
    let b = justkit::Button { text: label, fill: Some(bg), color: Some(fg), border: Some(self::fg(0x1F)), ..Default::default() };
    kit().button(c, r, &b);
}

/// A round button with a Lucide symbol (a name of lucide.dev, or of the
/// old glyphs): just UI's toolbar button.
/// The icon of a sidebar row, plain in the text's colour (no coloured
/// badge), 22 units in from the row's left edge. Every app's sidebar uses
/// it, so the rows of Impostazioni, Orologio, Musica and the rest look
/// alike; the label starts at `r.x + NAV_TEXT`. `tint` is no longer drawn.
pub fn nav_badge(c: &mut Canvas, r: Rect, icon: &str, _tint: u32) {
    nav_icon(c, r, icon, text_dim());
}

fn nav_icon(c: &mut Canvas, r: Rect, icon: &str, ink: u32) {
    kit().icon_mid(c, icon, 16, r.x + 22, r.y + r.h / 2, ink);
}

/// Where the label of a sidebar row starts, after its [`nav_badge`].
pub const NAV_TEXT: i32 = 44;

/// A whole sidebar row: the segment (pill when chosen), the badge and the
/// label, which ends `room` units before the right edge (for a count).
#[allow(clippy::too_many_arguments)]
pub fn nav_row(c: &mut Canvas, r: Rect, radii: [i32; 4], icon: &str, tint: u32, label: &str, on: bool, hover: bool, room: i32) {
    let k = kit();
    k.segment(c, r, radii, "", None, on, hover, false, false);
    let _ = tint;
    let ink = if on { text() } else { text_dim() };
    nav_icon(c, r, icon, ink);
    let f = if on { Font::Strong } else { Font::Body };
    k.text_fit(c, f, r.x + NAV_TEXT, r.y + r.h / 2, r.w - NAV_TEXT - 12 - room, label, ink);
}

/// The tints of sidebar badges, so the same idea gets the same colour in
/// every app.
pub mod tint {
    pub const BLUE: u32 = 0xFF60_A5FA;
    pub const ORANGE: u32 = 0xFFFB_923C;
    pub const GREEN: u32 = 0xFF4A_DE80;
    pub const PURPLE: u32 = 0xFFA7_8BFA;
    pub const GREY: u32 = 0xFF94_A3B8;
    pub const RED: u32 = 0xFFF8_7171;
    pub const PINK: u32 = 0xFFF4_72B6;
    pub const TEAL: u32 = 0xFF2D_D4BF;
    pub const YELLOW: u32 = 0xFFFB_BF24;
    pub const INDIGO: u32 = 0xFF81_8CF8;
}

pub fn icon_button(c: &mut Canvas, r: Rect, glyph: &str, hover: bool) {
    let rad = r.w.min(r.h) / 2;
    c.fill_round(r, rad, if hover { fg(0x1F) } else { fg(0x0F) });
    c.stroke_round(r, rad, 1, if hover { fg(0x3D) } else { fg(0x1F) });
    let s = r.w.min(r.h) * 9 / 20;
    let ink = if hover {
        text()
    } else if is_light() {
        0xFF3A_3A3C
    } else {
        0xFFE4_E4E7
    };
    let s = s.max(12);
    self::glyph(c, glyph, s, r.x + (r.w - s) / 2, r.y + (r.h - s) / 2, ink);
}

/// The Lucide symbol for a glyph of the old icon set ("g-search" is
/// "search"); other names as they are.
pub fn lucide_name(glyph: &str) -> &str {
    match glyph {
        "g-search" => "search",
        "g-back" => "chevron-left",
        "g-forward" => "chevron-right",
        "g-plus" => "plus",
        "g-trash" => "trash-2",
        "g-close" => "x",
        "g-more" => "ellipsis",
        "g-grid" => "layout-grid",
        "g-home" => "house",
        "g-reload" => "refresh-cw",
        "g-folder" => "folder",
        "g-down" => "chevron-down",
        "g-max" => "maximize-2",
        "g-play" | "g-play-dark" => "play",
        "g-pause" | "g-pause-dark" => "pause",
        "g-prev" => "skip-back",
        "g-next" => "skip-forward",
        "g-note" => "music",
        "g-sun" => "sun",
        "g-moon" => "moon",
        "g-bell" => "bell",
        "g-lock" => "lock",
        "g-mute" => "volume-x",
        "g-volume" => "volume-2",
        "g-wifi" => "wifi",
        "g-bluetooth" => "bluetooth",
        "g-plane" => "plane",
        "g-power" => "power",
        "g-battery" => "battery",
        "g-cloud" => "cloud",
        other => other,
    }
}

/// An on/off switch, just UI's: a grey track with a white square knob;
/// on, a white track with a dark round knob. 54 x 34 at most, centred in
/// `r` (smaller where `r` is).
pub fn toggle(c: &mut Canvas, r: Rect, on: bool) {
    let h = r.h.min(34).min(r.w * 34 / 54);
    let w = h * 54 / 34;
    let t = Rect::new(r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, w, h);
    let pad = (h * 4 / 34).max(2);
    let d = h - 2 * pad;
    if on {
        c.fill_round(t, h / 2, accent());
        c.fill_circle(t.right() - pad - d / 2, t.y + h / 2, d / 2, if is_light() { WHITE } else { 0xFF0B_0C10 });
    } else {
        c.fill_round(t, h / 2, knob_grad().0);
        let knob = Rect::new(t.x + pad, t.y + pad, d, d);
        c.fill_round(knob, d * 9 / 26, WHITE);
    }
}

/// A bar that fills up from the left (`value` in 0..=1000): just UI's
/// progress, white on a faint track; with `accent` false a little dimmer.
pub fn cell_bar(c: &mut Canvas, r: Rect, value: u32, accent: bool) {
    let h = r.h.clamp(4, 8);
    let track = Rect::new(r.x, r.y + (r.h - h) / 2, r.w, h);
    c.fill_round(track, h / 2, fg(0x1A));
    let w = (r.w as i64 * value.min(1000) as i64 / 1000) as i32;
    if w > 0 {
        c.fill_round(
            Rect::new(track.x, track.y, w.max(h), h),
            h / 2,
            if accent {
                self::accent()
            } else if is_light() {
                0xFF8E_8E93
            } else {
                0xFFCC_CCCC
            },
        );
    }
}

/// A horizontal slider; `value` in 0..=1000: the bar of [`cell_bar`] with
/// a white knob.
pub fn slider(c: &mut Canvas, r: Rect, value: u32) {
    cell_bar(c, r, value, true);
    let d = r.h.clamp(12, 20);
    let x = r.x + (r.w as i64 * value.min(1000) as i64 / 1000) as i32;
    let knob = Rect::new((x - d / 2).clamp(r.x, r.right() - d), r.y + (r.h - d) / 2, d, d);
    c.shadow(knob, d / 2, 4, shadow_strength(110));
    c.fill_circle(knob.x + d / 2, knob.y + d / 2, d / 2, WHITE);
}

/// The slider value (0..=1000) for a pointer at `x`.
pub fn slider_value(r: Rect, x: i32) -> u32 {
    ((x - r.x).clamp(0, r.w.max(1)) as i64 * 1000 / r.w.max(1) as i64) as u32
}

/// The parts of a segmented control (3 apart, as a ButtonGroup's).
pub fn segments(r: Rect, n: usize) -> alloc::vec::Vec<Rect> {
    let n = n.max(1) as i32;
    let gap = 3;
    let w = (r.w - gap * (n - 1)) / n;
    (0..n).map(|i| Rect::new(r.x + i * (w + gap), r.y, if i == n - 1 { r.right() - (r.x + i * (w + gap)) } else { w }, r.h)).collect()
}

/// A ButtonGroup in a row ("Mese / Settimana / Giorno"): faint segments
/// joined by their corners, the chosen one a pill (the corner game).
pub fn segmented(c: &mut Canvas, r: Rect, labels: &[&str], sel: usize) {
    segmented_hover(c, r, labels, sel, None);
}

/// [`segmented`] with the segment under the pointer.
pub fn segmented_hover(c: &mut Canvas, r: Rect, labels: &[&str], sel: usize, hover: Option<usize>) {
    let k = kit();
    let n = labels.len();
    let outer = (r.h / 2).min(justkit::kit::size::GROUP_RADIUS);
    let inner = justkit::kit::size::SEGMENT_RADIUS;
    for (i, (s, label)) in segments(r, n).iter().zip(labels).enumerate() {
        let radii = justkit::group_corners(i, n, Some(sel), outer, inner, true);
        k.segment(c, *s, radii, label, None, i == sel, hover == Some(i), false, true);
    }
}

/// The edge of a field: brighter while typing into it.
fn field_edge(focused: bool) -> u32 {
    if focused {
        fg(0x66)
    } else {
        fg(0x1F)
    }
}

/// A search field with its magnifier: just UI's SearchBar.
pub fn search_field(c: &mut Canvas, r: Rect, value: &str, placeholder: &str, focused: bool) {
    caret_shown(focused);
    let f = justkit::Field {
        kind: justkit::FieldKind::Search,
        text: value,
        placeholder,
        icon: symbol("search"),
        focused,
        caret: focused,
        lines: 1,
        ..Default::default()
    };
    kit().field(c, r, &f);
}

/// Whether the window being drawn has the focus (set around each window's
/// drawing), and when a text field of the focused window last showed its
/// caret (uptime in ms): a touch that focused one brings up the keyboard
/// on the screen.
static DRAWING_FOCUSED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static CARET_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// A window's drawing starts (`Some(focused)`) or ends (`None`).
pub fn drawing_window(focused: Option<bool>) {
    DRAWING_FOCUSED.store(focused == Some(true), core::sync::atomic::Ordering::Relaxed);
}

/// A text field drew its caret (`focused`): noted if it is in the window
/// with the focus.
pub fn caret_shown(focused: bool) {
    use core::sync::atomic::Ordering::Relaxed;
    if focused && DRAWING_FOCUSED.load(Relaxed) {
        CARET_AT.store(crate::time::uptime_ms(), Relaxed);
    }
}

/// Whether the focused window drew a text field with its caret since `at`.
pub fn caret_since(at: u64) -> bool {
    CARET_AT.load(core::sync::atomic::Ordering::Relaxed) >= at
}

/// A one-line text field: just UI's Input.
pub fn text_field(c: &mut Canvas, r: Rect, value: &str, placeholder: &str, focused: bool) {
    caret_shown(focused);
    let f = justkit::Field { text: value, placeholder, focused, caret: focused, lines: 1, ..Default::default() };
    kit().field(c, r, &f);
}

/// Applies a key to a text value; returns whether it changed.
pub fn edit_text(value: &mut alloc::string::String, ev: &KeyEvent, max: usize) -> bool {
    use crate::dev::input::Key;
    match ev.key {
        Key::Backspace => value.pop().is_some(),
        Key::Char(ch) if !ev.ctrl && !ch.is_control() && value.chars().count() < max => {
            value.push(ch);
            true
        }
        _ => false,
    }
}

/// Selected text, in every field and text area (translucent blue, as on
/// macOS).
pub const TEXT_SELECTION: u32 = 0x660A_84FF;

/// A line of text being edited, for the fields that need more than
/// [`edit_text`]: a caret, a selection (from `anchor` to `caret`) and the
/// keys of a text field everywhere (arrows, Home, End, Backspace, Delete,
/// Shift to select, Ctrl+A, C, X and V).
pub struct LineEdit {
    pub text: alloc::string::String,
    /// Byte offsets into `text`, on character boundaries.
    caret: usize,
    anchor: usize,
    max: usize,
}

impl LineEdit {
    /// `text` with the caret at its end; at most `max` characters.
    pub fn new(text: &str, max: usize) -> LineEdit {
        LineEdit { text: text.into(), caret: text.len(), anchor: text.len(), max }
    }

    /// Replaces the text, caret at the end.
    pub fn set(&mut self, text: &str) {
        self.text = text.into();
        self.caret = self.text.len();
        self.anchor = self.caret;
    }

    /// Selects the name before the extension ("Senza titolo" of "Senza
    /// titolo.txt"), so what is typed replaces it and keeps the type.
    pub fn select_stem(&mut self) {
        self.anchor = 0;
        self.caret = self.text.rfind('.').filter(|&i| i > 0).unwrap_or(self.text.len());
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }

    fn range(&self) -> (usize, usize) {
        (self.anchor.min(self.caret), self.anchor.max(self.caret))
    }

    fn delete_selection(&mut self) -> bool {
        let (a, b) = self.range();
        if a == b {
            return false;
        }
        self.text.replace_range(a..b, "");
        self.caret = a;
        self.anchor = a;
        true
    }

    fn insert(&mut self, s: &str) -> bool {
        let deleted = self.delete_selection();
        let room = self.max.saturating_sub(self.text.chars().count());
        let s: alloc::string::String = s.chars().filter(|c| !c.is_control()).take(room).collect();
        if s.is_empty() {
            return deleted;
        }
        self.text.insert_str(self.caret, &s);
        self.caret += s.len();
        self.anchor = self.caret;
        true
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map_or(0, |(j, _)| j)
    }

    fn next(&self, i: usize) -> usize {
        self.text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
    }

    fn go(&mut self, to: usize, extend: bool) {
        self.caret = to;
        if !extend {
            self.anchor = to;
        }
    }

    /// Applies a key; whether the text, the caret or the selection changed.
    pub fn key(&mut self, ev: &KeyEvent) -> bool {
        use crate::dev::input::Key;
        let before = (self.caret, self.anchor);
        let (a, b) = self.range();
        match ev.key {
            Key::Char(ch) if ev.ctrl => match ch.to_ascii_lowercase() {
                'a' => self.select_all(),
                'c' if a < b => copy(&self.text[a..b]),
                'x' if a < b => {
                    copy(&self.text[a..b]);
                    return self.delete_selection();
                }
                'v' => {
                    let p = paste();
                    return self.insert(p.lines().next().unwrap_or(""));
                }
                _ => return false,
            },
            Key::Char(ch) if !ch.is_control() => {
                let mut buf = [0u8; 4];
                return self.insert(ch.encode_utf8(&mut buf));
            }
            Key::Backspace => {
                if self.delete_selection() {
                    return true;
                }
                if self.caret == 0 {
                    return false;
                }
                let p = self.prev(self.caret);
                self.text.replace_range(p..self.caret, "");
                self.go(p, false);
                return true;
            }
            Key::Delete => {
                if self.delete_selection() {
                    return true;
                }
                if self.caret >= self.text.len() {
                    return false;
                }
                let n = self.next(self.caret);
                self.text.replace_range(self.caret..n, "");
                return true;
            }
            // Without Shift an arrow ends a selection at its side.
            Key::Left => {
                let to = if a < b && !ev.shift { a } else { self.prev(self.caret) };
                self.go(to, ev.shift);
            }
            Key::Right => {
                let to = if a < b && !ev.shift { b } else { self.next(self.caret) };
                self.go(to, ev.shift);
            }
            Key::Home => self.go(0, ev.shift),
            Key::End => self.go(self.text.len(), ev.shift),
            _ => return false,
        }
        (self.caret, self.anchor) != before
    }

    /// Where the text starts in `r`: scrolled left when the caret would
    /// be past the end.
    fn origin(&self, r: Rect) -> i32 {
        let cx = text::width(FIELD_FONT, &self.text[..self.caret]);
        r.x + 16 - (cx - (r.w - 36)).max(0)
    }

    /// A click at `x` in the field `r`: the caret goes to the nearest
    /// character boundary (`double`: the whole text is selected).
    pub fn press(&mut self, r: Rect, x: i32, double: bool) {
        if double {
            self.select_all();
            return;
        }
        let x0 = self.origin(r);
        let mut best = (i32::MAX, 0);
        for i in self.text.char_indices().map(|(i, _)| i).chain(core::iter::once(self.text.len())) {
            let d = (x0 + text::width(FIELD_FONT, &self.text[..i]) - x).abs();
            if d < best.0 {
                best = (d, i);
            }
        }
        self.go(best.1, false);
    }

    /// Draws it as a [`text_field`], with the selection and the caret.
    pub fn draw(&self, c: &mut Canvas, r: Rect, placeholder: &str, focused: bool) {
        caret_shown(focused);
        let rad = justkit::kit::size::INPUT_RADIUS.min(r.h / 2);
        c.fill_round(r, rad, field());
        c.stroke_round(r, rad, 1, field_edge(focused));
        let f = FIELD_FONT;
        let (lh, _) = text::metrics(f);
        let ty = r.y + (r.h - lh) / 2;
        if self.text.is_empty() {
            text::draw(c, f, r.x + 16, ty, placeholder, text_faint());
        }
        let x0 = self.origin(r);
        let saved = c.clip();
        c.set_clip(saved.intersect(&Rect::new(r.x + 10, r.y, r.w - 20, r.h)));
        let (a, b) = self.range();
        if focused && a < b {
            let xa = x0 + text::width(f, &self.text[..a]);
            let xb = x0 + text::width(f, &self.text[..b]);
            c.fill_round(Rect::new(xa, ty, xb - xa + 2, lh), 4, TEXT_SELECTION);
        }
        text::draw(c, f, x0, ty, &self.text, text());
        if focused {
            let cx = x0 + text::width(f, &self.text[..self.caret]);
            c.fill(Rect::new(cx + 1, ty + 2, 2, lh - 4), accent());
        }
        c.set_clip(saved);
    }
}

/// The well of a field: black 45 %.
pub const FIELD: u32 = 0x7300_0000;
/// The face of the text in fields.
/// [`FIELD`], or white on the light theme's glass.
pub fn field() -> u32 {
    if is_light() {
        0xBEFF_FFFF
    } else {
        FIELD
    }
}

pub const FIELD_FONT: Font = Font::Text16;

/// What the event loop hands to a screen.
#[derive(Clone, Copy, Debug)]
pub enum Event {
    /// The left button went down (`double`: the second click of a pair).
    Press {
        x: i32,
        y: i32,
        double: bool,
    },
    /// The right button went down.
    Menu {
        x: i32,
        y: i32,
    },
    /// The left button went up.
    Release,
    /// The pointer, held locked by the focused window, moved by (`dx`,
    /// `dy`) units: [`View::pointer_hold`].
    Relative {
        dx: i32,
        dy: i32,
    },
    /// The pointer moved (with the left button `held` or not).
    Move {
        x: i32,
        y: i32,
        held: bool,
    },
    /// The wheel turned (positive: scroll down).
    Wheel {
        lines: i32,
    },
    /// The horizontal wheel turned (positive: scroll right).
    HWheel {
        cols: i32,
    },
    /// Three fingers on a touchpad have gone this far (µm, right and down
    /// positive) since they began to swipe.
    Swipe {
        dx: i32,
        dy: i32,
    },
    /// The swipe's fingers lifted.
    SwipeEnd,
    Key(KeyEvent),
    /// A key with the logo key held (Just+Q, Just+W...): a system shortcut.
    Shortcut(KeyEvent),
    /// About ten times a second, for clocks and blinking.
    Tick,
    /// As often as the screen can be drawn, while the view animates.
    Frame,
}

/// A screen the loop drives: it handles events and draws damaged areas.
pub trait View {
    /// Returns true to leave the loop.
    fn event(&mut self, l: &mut Looper, ev: Event) -> bool;
    /// Draws everything inside `r` (the canvas is clipped to it).
    fn draw(&mut self, c: &mut Canvas, r: Rect);
    /// Before [`draw`](Self::draw): what changed inside `r` (the rest of what
    /// is drawn again only has something else over it now, see
    /// [`Looper::damage_over`]).
    fn changed(&mut self, _r: Rect) {}
    /// The screen changed size.
    fn resized(&mut self, _w: i32, _h: i32) {}
    /// Is something moving? The loop then sends [`Event::Frame`] for every
    /// frame instead of resting between events.
    fn animating(&self) -> bool {
        false
    }
    /// A finger (or a pen) touched the screen and was lifted at `at`
    /// (uptime in ms), after the events of that touch and the drawing they
    /// caused: what it touched may want the keyboard (see [`caret_since`]).
    fn tapped(&mut self, _l: &mut Looper, _at: u64) {}
    /// Whether the focused window holds the pointer: its mode
    /// (`wlbridge::POINTER_LOCKED` or `POINTER_CONFINED`) and its content,
    /// where the pointer must be for it to hold it.
    fn pointer_hold(&self) -> Option<(u64, Rect)> {
        None
    }
}

// ----------------------------------------------------------------------------
// Animation

/// A transition that runs for a fixed time, whatever the frame rate: each
/// frame asks how far along it is.
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    start: u64,
    ms: u64,
}

impl Anim {
    pub fn new(ms: u64) -> Anim {
        Anim { start: crate::time::uptime_ms(), ms: ms.max(1) }
    }

    /// Progress, 0..=1000.
    pub fn t(&self) -> u32 {
        let el = crate::time::uptime_ms().saturating_sub(self.start);
        (el.min(self.ms) * 1000 / self.ms) as u32
    }

    pub fn done(&self) -> bool {
        self.t() >= 1000
    }

    /// Eased progress (fast start, gentle stop), 0..=1000.
    pub fn out(&self) -> u32 {
        ease_out(self.t())
    }

    /// One of `ms` already at eased progress `out` (0..=1000): it goes on
    /// from where a finger left it.
    pub fn from_out(ms: u64, out: u32) -> Anim {
        let ms = ms.max(1);
        // The inverse of the ease, by halves.
        let (mut lo, mut hi) = (0u32, 1000u32);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if ease_out(mid) < out {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let done = ms * lo as u64 / 1000;
        Anim { start: crate::time::uptime_ms().saturating_sub(done), ms }
    }

    /// Milliseconds since it started.
    pub fn elapsed(&self) -> u64 {
        crate::time::uptime_ms().saturating_sub(self.start)
    }
}

/// Cubic ease-out: 1 - (1 - t)^3, in 1/1000.
pub fn ease_out(t: u32) -> u32 {
    let u = 1000 - t.min(1000) as u64;
    (1000 - u * u * u / 1_000_000) as u32
}

/// Cubic ease-in-out, in 1/1000.
pub fn ease_in_out(t: u32) -> u32 {
    let t = t.min(1000) as u64;
    if t < 500 {
        (4 * t * t * t / 1_000_000) as u32
    } else {
        let u = 1000 - t;
        (1000 - 4 * u * u * u / 1_000_000) as u32
    }
}

/// `a` to `b` at `t` (0..=1000).
pub fn lerp(a: i32, b: i32, t: u32) -> i32 {
    a + ((b - a) as i64 * t as i64 / 1000) as i32
}

pub fn lerp_rect(a: Rect, b: Rect, t: u32) -> Rect {
    Rect::new(lerp(a.x, b.x, t), lerp(a.y, b.y, t), lerp(a.w, b.w, t), lerp(a.h, b.h, t))
}

/// `r` scaled by `permille` around its centre.
pub fn scale_rect(r: Rect, permille: i32) -> Rect {
    let w = (r.w as i64 * permille as i64 / 1000) as i32;
    let h = (r.h as i64 * permille as i64 / 1000) as i32;
    Rect::new(r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, w, h)
}

// ----------------------------------------------------------------------------
// Clipboard

static CLIPBOARD: crate::sync::IrqLock<alloc::string::String> = crate::sync::IrqLock::new(alloc::string::String::new());

/// What was copied before, newest first (Just+V shows it).
static HISTORY: crate::sync::IrqLock<alloc::vec::Vec<alloc::string::String>> = crate::sync::IrqLock::new(alloc::vec::Vec::new());
/// How many texts the history keeps.
pub const HISTORY_MAX: usize = 25;

/// Counts the copies: a program outside the desktop (the Wayland
/// compositor) sees from it that the clipboard changed.
static CLIP_SERIAL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

/// The number of the clipboard's last copy.
pub fn clip_serial() -> u64 {
    CLIP_SERIAL.load(core::sync::atomic::Ordering::SeqCst)
}

pub fn copy(text: &str) {
    *CLIPBOARD.lock() = alloc::string::String::from(text);
    CLIP_SERIAL.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    if text.trim().is_empty() {
        return;
    }
    let mut h = HISTORY.lock();
    h.retain(|t| t != text);
    h.insert(0, alloc::string::String::from(text));
    h.truncate(HISTORY_MAX);
}

/// The clipboard's history, newest first.
pub fn clip_history() -> alloc::vec::Vec<alloc::string::String> {
    HISTORY.lock().clone()
}

/// Takes text `i` out of the history (all of it with None).
pub fn forget_clip(i: Option<usize>) {
    let mut h = HISTORY.lock();
    match i {
        Some(i) if i < h.len() => {
            h.remove(i);
        }
        Some(_) => {}
        None => h.clear(),
    }
}

pub fn paste() -> alloc::string::String {
    CLIPBOARD.lock().clone()
}

/// Mouse, keyboard and screen updates for one interactive screen.
pub struct Looper {
    pub cursor: Cursor,
    dirty: Rect,
    /// The part of `dirty` marked by [`damage`](Self::damage).
    changed: Rect,
    last_click: (u64, i32, i32),
    last_tick: u64,
    /// Where the magnifier's lens was last drawn.
    lens: Rect,
    /// A finger on the screen, held still since (uptime in ms, x, y): held
    /// long enough, it is the right button.
    hold: Option<(u64, i32, i32)>,
    /// The finger of a long touch is still down: its lifting is no
    /// release of the left button (that came with the right one).
    long_touch: bool,
    /// When the left button (a finger) last went down.
    pressed_at: u64,
}

/// A finger held still this long (ms) is the right button, as on Windows.
const LONG_TOUCH_MS: u64 = 550;
/// How far (pixels) a held finger may drift and still be held still.
const TOUCH_SLOP: i32 = 12;

impl Looper {
    pub fn new(d: &Display) -> Looper {
        let (w, h) = (d.width(), d.height());
        input::set_capture(true);
        input::take_clicks();
        Looper { cursor: Cursor::new(w, h, d.scale()), dirty: Rect::EMPTY, changed: Rect::EMPTY, last_click: (0, -100, -100), last_tick: 0, lens: Rect::EMPTY, hold: None, long_touch: false, pressed_at: 0 }
    }

    /// Marks part of the screen to be drawn again.
    pub fn damage(&mut self, r: Rect) {
        self.dirty = self.dirty.union(&r);
        self.changed = self.changed.union(&r);
    }

    /// Marks part of the screen to be drawn again where only what is over
    /// the windows moves (the dock, the launchpad, a menu, a window on its
    /// way): what is under it is as it was.
    pub fn damage_over(&mut self, r: Rect) {
        self.dirty = self.dirty.union(&r);
    }

    /// What [`damage`](Self::damage) marked since the last frame.
    pub fn changed(&self) -> Rect {
        self.changed
    }

    pub fn damage_all(&mut self, d: &Display) {
        self.damage(d.scene.bounds());
    }

    /// Waits for the next events and passes each to `handle`; redraws the
    /// damaged area with `draw` after each batch. Returns when `handle`
    /// returns true.
    ///
    /// Frames are paced (see [`super::pace`]): one at most every period of
    /// the cap, the pointer included; while nothing moves the loop draws
    /// nothing and sleeps until something wakes it, or the next tick (every
    /// 100 ms, for the clock and the like).
    pub fn run(&mut self, d: &mut Display, view: &mut dyn View) {
        use super::pace;
        // When the next frame may start (uptime, ns).
        let mut due = 0u64;
        loop {
            pace::sleep_until(due);
            pace::woke();
            let start = crate::time::uptime_ns();
            if super::take_redraw() {
                d.follow_framebuffer();
                self.damage_all(d);
            }
            if crate::dev::display::take_changed() {
                // A monitor came or went: the same resolution, laid out on
                // the monitors there are now, or the nearest they can show.
                if let Some(mode) = crate::dev::display::nearest(d.mode()) {
                    super::request_mode(mode);
                }
            }
            if let Some(mode) = super::take_mode_request() {
                self.cursor.hide(d);
                match d.set_mode(mode) {
                    Ok(()) => {
                        self.cursor.set_scale(d.scale());
                        view.resized(d.width(), d.height());
                        self.damage_all(d);
                    }
                    Err(e) => crate::warn!("gui", "{}x{}: {e}", mode.width, mode.height),
                }
            }
            if super::take_scale_request() {
                self.cursor.hide(d);
                if d.apply_scale() {
                    self.cursor.set_scale(d.scale());
                    view.resized(d.width(), d.height());
                }
                self.damage_all(d);
            }
            let mut events: alloc::vec::Vec<Event> = alloc::vec::Vec::new();
            let (w, h) = (d.width(), d.height());
            // A window may hold the pointer: locked (a game: the arrow stays,
            // hidden, and its movements go to the window) or confined.
            let hold = view.pointer_hold();
            let at = (self.cursor.x, self.cursor.y);
            let locked = matches!(hold, Some((m, r)) if m == justdk::wlbridge::POINTER_LOCKED && r.contains(at.0, at.1));
            let mut moved = false;
            if locked != self.cursor.hidden {
                if locked {
                    self.cursor.hide(d);
                } else {
                    moved = true;
                }
                self.cursor.hidden = locked;
            }
            if locked {
                let (dx, dy) = self.cursor.poll_still();
                if (dx, dy) != (0, 0) {
                    events.push(Event::Relative { dx, dy });
                }
            } else {
                moved |= self.cursor.poll(w, h);
                // Monitors of several sizes leave parts of the screen that
                // none shows: the arrow stays on the nearest one.
                let mons = super::monitors();
                let (cx, cy) = (self.cursor.x, self.cursor.y);
                if mons.len() > 1 && !mons.iter().any(|m| m.1.contains(cx, cy)) {
                    let near = |r: &Rect| (cx.clamp(r.x, r.right() - 1), cy.clamp(r.y, r.bottom() - 1));
                    let far = |r: &Rect| {
                        let (x, y) = near(r);
                        (x - cx).abs() + (y - cy).abs()
                    };
                    if let Some(m) = mons.iter().map(|m| m.1).filter(|r| !r.is_empty()).min_by_key(far) {
                        (self.cursor.x, self.cursor.y) = near(&m);
                        moved = true;
                    }
                }
                if let Some((m, r)) = hold {
                    if m == justdk::wlbridge::POINTER_CONFINED && r.contains(at.0, at.1) && !r.is_empty() {
                        self.cursor.x = self.cursor.x.clamp(r.x, r.right() - 1);
                        self.cursor.y = self.cursor.y.clamp(r.y, r.bottom() - 1);
                        moved = (self.cursor.x, self.cursor.y) != at;
                    }
                }
            }
            let (x, y) = (self.cursor.x, self.cursor.y);
            let b = self.cursor.buttons;
            if moved {
                events.push(Event::Move { x, y, held: b & 1 != 0 });
            }
            // Clicks in the order they happened, even if quicker than a frame.
            let touch = input::pointer().is_some_and(|p| p.touch);
            let mut tapped = false;
            for (button, down, rx, ry) in input::take_clicks() {
                let (cx, cy) = self.cursor.click_at(rx, ry, w, h);
                match (button, down) {
                    (0, true) => {
                        let now = crate::time::uptime_ms();
                        let (t, px, py) = self.last_click;
                        // A finger lands less precisely than a pointer.
                        let near = if touch { TOUCH_SLOP * 2 } else { 6 };
                        let double = now - t < 450 && (px - cx).abs() < near && (py - cy).abs() < near;
                        self.last_click = if double { (0, -100, -100) } else { (now, cx, cy) };
                        self.hold = touch.then_some((now, cx, cy));
                        self.pressed_at = now;
                        self.long_touch = false;
                        events.push(Event::Press { x: cx, y: cy, double });
                    }
                    (0, false) => {
                        self.hold = None;
                        if core::mem::take(&mut self.long_touch) {
                            continue;
                        }
                        events.push(Event::Release);
                        tapped |= touch;
                    }
                    (1, true) => events.push(Event::Menu { x: cx, y: cy }),
                    _ => {}
                }
            }
            // A finger held still: the left button lets go and the right
            // one is pressed where it is (the menu of what is under it).
            if let Some((t, hx, hy)) = self.hold {
                if (self.cursor.x - hx).abs() > TOUCH_SLOP || (self.cursor.y - hy).abs() > TOUCH_SLOP {
                    self.hold = None;
                } else if crate::time::uptime_ms() - t >= LONG_TOUCH_MS {
                    self.hold = None;
                    self.long_touch = true;
                    self.last_click = (0, -100, -100);
                    events.push(Event::Release);
                    events.push(Event::Menu { x: hx, y: hy });
                }
            }
            if self.cursor.scrolled != 0 {
                events.push(Event::Wheel { lines: self.cursor.scrolled });
            }
            if self.cursor.hscrolled != 0 {
                events.push(Event::HWheel { cols: self.cursor.hscrolled });
            }
            for s in input::take_swipes() {
                events.push(match s {
                    input::Swipe::Move(dx, dy) => Event::Swipe { dx, dy },
                    input::Swipe::End => Event::SwipeEnd,
                });
            }
            while let Some((k, logo)) = input::gui_key() {
                events.push(if logo { Event::Shortcut(k) } else { Event::Key(k) });
            }
            let now = crate::time::uptime_ms();
            if now - self.last_tick >= 100 {
                self.last_tick = now;
                events.push(Event::Tick);
            }
            let animating = view.animating();
            if animating {
                events.push(Event::Frame);
            }
            for ev in events {
                if view.event(self, ev) {
                    self.flush(d, view);
                    return;
                }
            }
            // The magnifier's lens follows the pointer: where it was and
            // where it goes are drawn again.
            let lens_changed = super::magnifier::take_changed();
            if lens_changed || (moved && super::magnifier::on()) {
                self.damage_over(self.lens);
                if super::magnifier::on() {
                    self.damage_over(super::magnifier::lens_at(self.cursor.x, self.cursor.y, w, h));
                }
            }
            // The pointer took another shape (over a window's edge): drawn
            // again like a move.
            moved |= self.cursor.take_changed();
            // The pointer stays on the screen while the frame is drawn, and
            // moves once it is done.
            let drew = self.flush(d, view);
            if moved {
                self.cursor.show(d);
            }
            // After the drawing: a text field the touch focused has shown
            // its caret by now (since the finger landed: the press may have
            // been drawn frames before the lift).
            if tapped {
                view.tapped(self, self.pressed_at);
            }
            crate::connect::screen::offer(&d.scene, self.cursor.x, self.cursor.y, drew || moved);
            if drew || moved || animating {
                // A frame: the next one a period later.
                if drew || moved {
                    pace::frame(start, crate::time::uptime_ns());
                }
                due = pace::next_due(due, start);
            } else {
                // Nothing moves: rest until input, a window's new picture,
                // the next look or the next tick.
                let to_tick = (self.last_tick + 100).saturating_sub(crate::time::uptime_ms());
                input::wait_gui(IDLE_LOOK_MS.min(to_tick).max(1));
            }
        }
    }

    /// Draws and shows the damaged area; whether there was one.
    fn flush(&mut self, d: &mut Display, view: &mut dyn View) -> bool {
        let mut r = self.dirty.intersect(&d.scene.bounds());
        self.dirty = Rect::EMPTY;
        let changed = core::mem::take(&mut self.changed);
        if r.is_empty() {
            return false;
        }
        view.changed(changed);
        // Under the lens, all of it is drawn: it shows what is under it.
        let lens = if super::magnifier::on() {
            let lens = super::magnifier::lens_at(self.cursor.x, self.cursor.y, d.width(), d.height());
            if r.overlaps(&lens) {
                r = r.union(&lens).intersect(&d.scene.bounds());
            }
            lens
        } else {
            Rect::EMPTY
        };
        d.scene.set_clip(r);
        view.draw(&mut d.scene, r);
        if !lens.is_empty() && r.overlaps(&lens) {
            super::magnifier::draw(&mut d.scene, self.cursor.x, self.cursor.y, lens);
        }
        d.scene.reset_clip();
        self.lens = lens;
        d.present(r);
        if r.overlaps(&self.cursor.rect()) {
            self.cursor.show(d);
        }
        true
    }
}

/// While nothing moves, how often the loop looks around anyway. What has
/// something to show wakes it (input, a window's new picture, Linux
/// programs' windows, the terminal's text, new windows and requests from
/// other threads: `input::wake_gui` and `wake_gui_soon`), so this is a
/// safety net for what does not, at the pace of the tick.
const IDLE_LOOK_MS: u64 = 100;

/// How long a page takes to come in (Impostazioni, the Store).
pub const PAGE_MS: u64 = 240;

/// A page shown at `since` (anim_ms) is coming in: what is under it now
/// (the window's background, before the page is drawn), to lay over it
/// fading. None once it is in.
pub fn page_veil(c: &Canvas, r: Rect, since: u64) -> Option<Canvas> {
    page_moving(since).then(|| c.crop(r))
}

/// Lays `veil` back over the page drawn in `r`, weaker as the page comes
/// in.
pub fn page_unveil(c: &mut Canvas, r: Rect, veil: Option<Canvas>, since: u64) {
    let Some(v) = veil else { return };
    let t = (super::anim_ms().saturating_sub(since) * 1000 / PAGE_MS).min(1000) as u32;
    let a = (1000 - ease_out(t)) * 255 / 1000;
    if a > 0 {
        c.blit_faded(&v, 0, 0, r, a);
    }
}

/// Is a page shown at `since` still coming in? (A moment more: the last
/// frame is drawn without the veil.)
pub fn page_moving(since: u64) -> bool {
    since != 0 && super::anim_ms() < since + PAGE_MS + 80
}
