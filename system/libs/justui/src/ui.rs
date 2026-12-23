//! The look of the system's apps, so programs fit in: just UI
//! (github.com/justapps-it/justUi), the look of justOS. Its colours, and a
//! few controls drawn as the system draws its own: the white pill buttons,
//! the fields, the ButtonGroup of segments joined by their corners. They are
//! [`justkit`]'s components, on the window's fonts.
//!
//! The colours are functions ([`text`], [`well`], [`line`]...): there are
//! two themes, just UI's dark glass and a light one, and the library asks
//! the system which is in use ([`refresh_theme`]) at every event.

use core::sync::atomic::{AtomicU8, Ordering};
use justdk::syscall as sys;
use justgfx::{Canvas, Fonts, Rect};
use justkit::kit::size::{GROUP_RADIUS, SEGMENT_RADIUS};
use justkit::{Button, Field, Kit, Style};

/// Dark or light surfaces, as chosen in Impostazioni.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    Dark,
    Light,
}

/// The colours of the interface (0xAARRGGBB), the same as the system's.
pub struct Palette {
    /// The gradient of a panel (a card over the content), top to bottom.
    pub panel_top: u32,
    pub panel_bottom: u32,
    /// The window's content, fields, buttons.
    pub well: u32,
    pub text: u32,
    pub text_dim: u32,
    pub text_faint: u32,
    /// The thin line round panels, wells and buttons; separators.
    pub line: u32,
    /// The lighter line along the top of a panel.
    pub sheen: u32,
    /// The selected item, and the one under the pointer.
    pub sel: u32,
    pub hover: u32,
    /// A faint pane on the content (rows, cards).
    pub pane: u32,
    /// An empty cell, a track (of tabs, of a bar).
    pub cell: u32,
    /// The gradient of a grey tile (the chosen tab), and a symbol on it.
    pub knob_top: u32,
    pub knob_bottom: u32,
    pub knob_glyph: u32,
    /// How strong shadows are, in percent.
    pub shadow: u32,
}

/// just UI's colours: dark glass, white text, translucent white for rows,
/// the selected thing and the pointer's.
pub const DARK: Palette = Palette {
    panel_top: 0xF014_1620,
    panel_bottom: 0xF010_1219,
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

/// The light theme's colours, the same as the system's.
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
    pane: 0x0800_0000,
    cell: 0x1400_0000,
    knob_top: 0xFFFF_FFFF,
    knob_bottom: 0xFFEC_ECF0,
    knob_glyph: 0xFF1D_1D1F,
    shadow: 55,
};

/// The theme in use: 0 not asked yet, 1 dark, 2 light.
static THEME: AtomicU8 = AtomicU8::new(0);

/// Asks the system which theme is in use (an older system, which cannot
/// tell, is dark); returns whether it changed.
pub fn refresh_theme() -> bool {
    let light = justrt::sys::call(sys::THEME, 0, 0, 0, 0, 0) == sys::THEME_LIGHT as i64;
    let v = if light { 2 } else { 1 };
    // justkit's controls follow it too: all of a program's window is in
    // the theme.
    justkit::color::set_light(light);
    justkit::color::themed(true);
    THEME.swap(v, Ordering::Relaxed) != v
}

pub fn theme() -> Theme {
    if THEME.load(Ordering::Relaxed) == 0 {
        refresh_theme();
    }
    if THEME.load(Ordering::Relaxed) == 2 {
        Theme::Light
    } else {
        Theme::Dark
    }
}

/// The colours in use: the theme's.
pub fn palette() -> &'static Palette {
    if theme() == Theme::Light {
        &LIGHT
    } else {
        &DARK
    }
}

macro_rules! tokens {
    ($($name:ident),*) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` colour (see [`Palette`]).")]
            #[inline]
            pub fn $name() -> u32 {
                palette().$name
            }
        )*
    };
}

tokens!(panel_top, panel_bottom, well, text, text_dim, text_faint, line, sheen, sel, hover, pane, cell, knob_glyph);

/// The grey tile's gradient, top and bottom.
pub fn knob_grad() -> (u32, u32) {
    (palette().knob_top, palette().knob_bottom)
}

/// A shadow's `strength` (0..=255).
pub fn shadow_strength(strength: u32) -> u32 {
    strength * palette().shadow / 100
}

// just UI's fixed colours.

/// The highlight: white (the text cursor, focus, things chosen), with
/// [`INK`] on it.
pub const ACCENT: u32 = 0xFFFF_FFFF;
/// Black, for text and symbols on white.
pub const INK: u32 = 0xFF00_0000;
/// just UI's brand colour (a violet), for the odd thing that wants a colour.
pub const BRAND: u32 = justkit::color::BRAND;
/// Gold (just UI's warning): a mark that must stand out.
pub const ORANGE: u32 = justkit::color::WARNING;
/// A white tile, top and bottom (what was the orange of the chosen thing):
/// draw [`INK`] on it.
pub const ORANGE_GRAD: (u32, u32) = (0xFFFF_FFFF, 0xFFEC_ECF0);
pub const RED: u32 = justkit::color::DANGER;
pub const GREEN: u32 = justkit::color::SUCCESS;
pub const YELLOW: u32 = justkit::color::WARNING;
pub const WHITE: u32 = 0xFFFF_FFFF;
/// The light line along the top of a tile, whatever its colour.
pub const TILE_SHEEN: u32 = 0x47FF_FFFF;

/// Lighter, for the thing under the pointer: `amount` (0..=255) of the way
/// to white.
pub fn lighten(c: u32, amount: u32) -> u32 {
    (justgfx::gfx::mix(c, 0xFFFF_FFFF, amount) & 0xFF_FFFF) | (c & 0xFF00_0000)
}

/// just UI's components on the fonts `f` (without Lucide's symbols).
pub fn kit(f: &Fonts) -> Kit<'_> {
    Kit::new(f, None)
}

// Surfaces.

/// A panel (a card over the content): dark glass, a thin line all round,
/// the sheen along the top and a soft shadow.
pub fn panel(c: &mut Canvas, r: Rect, rad: i32) {
    c.shadow(r, rad, 18, shadow_strength(80));
    c.fill_round_grad(r, rad, panel_top(), panel_bottom());
    c.stroke_round(r, rad, 1, line());
    c.sheen_round(r, rad, 1, sheen());
}

/// A well (a pane on the content): white 3.5 % with a thin white line, as
/// just UI's rows.
pub fn well_pane(c: &mut Canvas, r: Rect, rad: i32) {
    c.fill_round(r, rad, pane());
    c.stroke_round(r, rad, 1, 0x14FF_FFFF);
}

/// A tile: a rounded rectangle with a vertical gradient (`grad`: top,
/// bottom), the light line along its top and a small shadow.
pub fn tile(c: &mut Canvas, r: Rect, rad: i32, grad: (u32, u32)) {
    c.shadow(r, rad, 2, shadow_strength(70));
    c.fill_round_grad(r, rad, grad.0, grad.1);
    c.sheen_round(r, rad, 1, TILE_SHEEN);
}

// Controls.

/// A button, just UI's pill: `primary` white with black text, the others
/// translucent white with a thin line.
pub fn button(c: &mut Canvas, f: &Fonts, r: Rect, s: &str, primary: bool, hover: bool) {
    let b = Button { text: s, style: if primary { Style::Primary } else { Style::Secondary }, hover, ..Default::default() };
    kit(f).button(c, r, &b);
}

/// A button in a colour of its own (`bg`), `fg` its text.
pub fn button_color(c: &mut Canvas, f: &Fonts, r: Rect, s: &str, bg: u32, fg: u32) {
    let b = Button { text: s, fill: Some(bg), color: Some(fg), border: Some(0x1FFF_FFFF), ..Default::default() };
    kit(f).button(c, r, &b);
}

/// A ButtonGroup in a row: faint segments joined by their corners, the one
/// at `sel` a white pill (the corner game).
pub fn segmented(c: &mut Canvas, f: &Fonts, r: Rect, labels: &[&str], sel: usize) {
    let k = kit(f);
    let n = labels.len();
    let outer = (r.h / 2).min(GROUP_RADIUS);
    for (i, (s, l)) in segments(r, n).iter().zip(labels).enumerate() {
        let radii = justkit::group_corners(i, n, Some(sel), outer, SEGMENT_RADIUS, true);
        k.segment(c, *s, radii, l, None, i == sel, false, false, true);
    }
}

/// The parts of a [`segmented`] control (3 apart).
pub fn segments(r: Rect, n: usize) -> alloc::vec::Vec<Rect> {
    let n = n.max(1) as i32;
    let gap = 3;
    let w = (r.w - gap * (n - 1)) / n;
    (0..n).map(|i| Rect::new(r.x + i * (w + gap), r.y, if i == n - 1 { r.right() - (r.x + i * (w + gap)) } else { w }, r.h)).collect()
}

/// A one-line text field, just UI's Input (`focused`: typing into it, with
/// a brighter edge and the cursor).
pub fn text_field(c: &mut Canvas, f: &Fonts, r: Rect, value: &str, placeholder: &str, focused: bool) {
    let field = Field { text: value, placeholder, focused, caret: focused, lines: 1, ..Default::default() };
    kit(f).field(c, r, &field);
}

/// A card over the dimmed content, for messages ("Hai vinto!"): returns the
/// card's rectangle.
pub fn overlay(c: &mut Canvas, area: Rect, w: i32, h: i32) -> Rect {
    c.fill(area, shadow_strength(0x80) << 24);
    let r = Rect::new(area.x + (area.w - w) / 2, area.y + (area.h - h) / 2, w, h);
    panel(c, r, 18);
    r
}
