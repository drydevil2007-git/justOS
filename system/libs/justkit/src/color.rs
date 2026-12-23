//! The palette of just UI (`src/styles` of github.com/justapps-it/justUi),
//! as `0xAARRGGBB`: the dark glass of justOS, white text, white pills and
//! translucent white surfaces. just UI is dark; the light theme turns
//! it over: dark text, black pills, translucent black surfaces on light
//! glass. The constants below are the dark theme's; the functions
//! ([`text`], [`fg`]...) follow the theme in use where [`themed`] says it
//! applies (inside windows: the dock and the bar stay dark).

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static LIGHT: AtomicBool = AtomicBool::new(false);
static THEMED: AtomicBool = AtomicBool::new(false);
static ACCENT: AtomicU32 = AtomicU32::new(0);

/// The accent chosen (`0xRRGGBB`), or 0 for none: then just UI's own,
/// white pills in the dark theme and black ones in the light.
pub fn set_accent(rgb: u32) {
    ACCENT.store(rgb & 0x00FF_FFFF, Ordering::Relaxed);
}

/// The accent chosen, opaque, if there is one.
#[inline]
pub fn accent_chosen() -> Option<u32> {
    match ACCENT.load(Ordering::Relaxed) {
        0 => None,
        c => Some(0xFF00_0000 | c),
    }
}

/// The colour of what is chosen or done: primary buttons, switches that
/// are on, the row selected. [`text`] without an accent.
#[inline]
pub fn accent() -> u32 {
    accent_chosen().unwrap_or_else(text)
}

/// What is drawn on [`accent`].
#[inline]
pub fn on_accent() -> u32 {
    match accent_chosen() {
        Some(c) => on(c),
        None => ink(),
    }
}

/// The theme chosen: light (true) or dark.
pub fn set_light(on: bool) {
    LIGHT.store(on, Ordering::Relaxed);
}

/// Is the light theme chosen (whether or not it applies here)?
pub fn light_chosen() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// Whether what is drawn now follows the theme (true inside windows) or
/// stays dark; returns what it was, to put back.
pub fn themed(on: bool) -> bool {
    THEMED.swap(on, Ordering::Relaxed)
}

/// Is what is drawn now light?
#[inline]
pub fn light() -> bool {
    LIGHT.load(Ordering::Relaxed) && THEMED.load(Ordering::Relaxed)
}

/// The foreground at `pct` percent: white on dark, black on light (a
/// little weaker: black weighs more on white).
#[inline]
pub fn fg(pct: u32) -> u32 {
    if light() {
        black(pct * 3 / 4)
    } else {
        white(pct)
    }
}

/// [`fg`] in thousandths.
#[inline]
pub fn fg_pm(pm: u32) -> u32 {
    if light() {
        black((pm * 3 / 4 + 5) / 10)
    } else {
        white_permille(pm)
    }
}

/// Text: white, or near black.
#[inline]
pub fn text() -> u32 {
    if light() {
        rgb(0x1D1D1F)
    } else {
        TEXT
    }
}

/// What is drawn on a [`text`]-coloured pill.
#[inline]
pub fn ink() -> u32 {
    if light() {
        TEXT
    } else {
        INK
    }
}

/// Grey text ([`MUTED`] / [`MUTED_LIGHT`]).
#[inline]
pub fn muted() -> u32 {
    if light() {
        MUTED_LIGHT
    } else {
        MUTED
    }
}

/// Faint text and marks ([`FAINT`] / [`FAINT_LIGHT`]).
#[inline]
pub fn faint() -> u32 {
    if light() {
        FAINT_LIGHT
    } else {
        FAINT
    }
}

/// Text of rows (#ccc / #3a3a3c).
#[inline]
pub fn dim() -> u32 {
    if light() {
        rgb(0x3A3A3C)
    } else {
        DIM
    }
}

/// Secondary button text (#eee / #1d1d1f).
#[inline]
pub fn soft() -> u32 {
    if light() {
        rgb(0x2C2C2E)
    } else {
        SOFT
    }
}

/// The track of a switch that is off.
#[inline]
pub fn knob() -> u32 {
    if light() {
        rgb(0xD1D1D6)
    } else {
        KNOB
    }
}

/// Text fields: black 45 %, or white on light glass.
#[inline]
pub fn field() -> u32 {
    if light() {
        rgba(255, 255, 255, 190)
    } else {
        FIELD
    }
}

/// The active pill of a ButtonGroup.
#[inline]
pub fn selected() -> u32 {
    if let Some(c) = accent_chosen() {
        return alpha(c, if light() { 22 } else { 38 });
    }
    if light() {
        black(10)
    } else {
        SELECTED
    }
}

/// A colour from its channels.
pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> u32 {
    (a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32
}

/// An opaque colour from `0xRRGGBB`.
pub const fn rgb(c: u32) -> u32 {
    c | 0xFF00_0000
}

/// White at `pct` percent.
pub const fn white(pct: u32) -> u32 {
    alpha(0xFFFF_FFFF, pct)
}

/// Black at `pct` percent.
pub const fn black(pct: u32) -> u32 {
    alpha(0, pct)
}

/// White at an opacity in thousandths (the half percents of just UI:
/// 3.5 % is `white_permille(35)`).
pub const fn white_permille(pm: u32) -> u32 {
    let a = (pm * 255 + 500) / 1000;
    (if a > 255 { 255 } else { a }) << 24 | 0x00FF_FFFF
}

/// `c` with its opacity set to `pct` percent.
pub const fn alpha(c: u32, pct: u32) -> u32 {
    let a = (pct * 255 + 50) / 100;
    (if a > 255 { 255 } else { a }) << 24 | (c & 0x00FF_FFFF)
}

/// `c` with its opacity multiplied by `pct` percent (a disabled control
/// fades to 40 %).
pub const fn fade(c: u32, pct: u32) -> u32 {
    let a = (c >> 24) * pct / 100;
    a << 24 | (c & 0x00FF_FFFF)
}

/// Between `a` (`t` = 0) and `b` (`t` = 255), opacity included.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let t = t.min(255);
    let ch = |shift: u32| {
        let (x, y) = ((a >> shift) & 0xFF, (b >> shift) & 0xFF);
        ((x * (255 - t) + y * t + 127) / 255) << shift
    };
    ch(24) | ch(16) | ch(8) | ch(0)
}

/// Window body, the glass the compositor blurs: rgba(16, 18, 26, .68).
pub const GLASS: u32 = rgba(16, 18, 26, 173);
pub const GLASS_INACTIVE: u32 = rgba(16, 18, 26, 199);
/// Opaque stand-in for the glass where nothing blurs behind it.
pub const WINDOW: u32 = rgba(24, 26, 34, 255);
/// The content panel on the glass: MainContent, rgba(12, 14, 20, .68).
pub const CONTENT: u32 = rgba(12, 14, 20, 173);
/// Border of glass panels: white at 12 %.
pub const CONTENT_BORDER: u32 = white(12);
/// Highlight along the top edge of glass panels: white at 18 %.
pub const HIGHLIGHT: u32 = white(18);
/// The sidebar of a split view: rgba(16, 18, 26, .68).
pub const SIDEBAR: u32 = rgba(16, 18, 26, 173);
/// GlassPanel, tooltips, menus and toasts: `--glass-bg`, rgba(16, 18, 26, .85).
pub const POPUP: u32 = rgba(16, 18, 26, 217);
/// SidePanel: rgba(24, 24, 28, .74) docked, rgba(14, 16, 22, .94) as a sheet.
pub const DRAWER: u32 = rgba(24, 24, 28, 189);
pub const SHEET: u32 = rgba(14, 16, 22, 240);
/// The backdrop behind dialogs and sheets.
pub const SCRIM: u32 = black(45);
/// Text.
pub const TEXT: u32 = 0xFFFF_FFFF;
/// Text on white pills.
pub const INK: u32 = 0xFF00_0000;
/// `--brand-purple`.
pub const BRAND: u32 = rgb(0x8652FF);
/// StatusPill when active, the "success" Notice and Tag.
pub const SUCCESS: u32 = rgb(0x4ADE80);
/// Gold tags and middle scores of the HealthBar.
pub const WARNING: u32 = rgb(0xFCD34D);
/// Errors, low scores, the icon of the Alert.
pub const DANGER: u32 = rgb(0xF87171);
/// Danger button and Alert: red 12–14 % fill, 30 % border, #fca5a5 text.
pub const DANGER_FILL: u32 = rgba(239, 68, 68, 36);
pub const DANGER_BORDER: u32 = rgba(239, 68, 68, 77);
pub const DANGER_TEXT: u32 = rgb(0xFCA5A5);
/// Grey of inactive group items, section titles and captions. just UI has
/// #888, and #666 for the faint ones: too dark to read on glass with a
/// bright wallpaper behind (1.3 to 2.8 of contrast). These reach 4.5 on
/// every panel below whatever is behind it (the tests say so).
pub const MUTED: u32 = rgb(0xB4B4BC);
/// Captions, chevrons and other faint marks.
pub const FAINT: u32 = rgb(0xA6A6AE);
/// The same in the light theme.
pub const MUTED_LIGHT: u32 = rgb(0x4E4E54);
pub const FAINT_LIGHT: u32 = rgb(0x59595F);

/// The glass of the system's windows over the blurred wallpaper, dark and
/// light: whole windows, the sidebar and the content of split ones, and
/// the bar with the control centre. As see-through as text on it allows.
pub const FRAME_GLASS: (u32, u32) = (rgba(16, 18, 26, 0xD6), rgba(0xF4, 0xF4, 0xF7, 0xE6));
pub const SIDE_GLASS: (u32, u32) = (rgba(16, 18, 26, 0xD6), rgba(0xEA, 0xEA, 0xEE, 0xE8));
pub const MAIN_GLASS: (u32, u32) = (rgba(12, 14, 20, 0xDC), rgba(0xF7, 0xF7, 0xF9, 0xE8));
pub const BAR_GLASS: (u32, u32) = (rgba(16, 18, 26, 0xD2), rgba(0xF4, 0xF4, 0xF7, 0xDC));
/// Secondary and faint text on [`BAR_GLASS`].
pub const BAR_TEXT_2: (u32, u32) = (rgba(255, 255, 255, 0xB4), black(66));
pub const BAR_TEXT_3: (u32, u32) = (rgba(255, 255, 255, 0xA0), black(60));
/// Secondary button text (#eee) and the text of rows (#ccc).
pub const SOFT: u32 = rgb(0xEEEEEE);
pub const DIM: u32 = rgb(0xCCCCCC);
/// Icons of list rows (#bbb).
pub const ROW_ICON: u32 = rgb(0xBBBBBB);
/// Text fields: black 45 %.
pub const FIELD: u32 = black(45);
/// The active pill of a ButtonGroup: white 16 %.
pub const SELECTED: u32 = white(16);
/// The track of a toggle that is off, the active piece of the TabBar and
/// the toast's button (#4a4a53).
pub const KNOB: u32 = rgb(0x4A4A53);
/// The TabBar's pieces at rest and under the pointer.
pub const PIECE: u32 = rgb(0x26262C);
pub const PIECE_HOVER: u32 = rgb(0x303037);
/// The TabBar and the toast: `--ju-bar`.
pub const BAR: u32 = rgba(22, 22, 27, 220);
/// The ring round a status dot (the window behind it).
pub const DOT_RING: u32 = rgb(0x0D0E15);

/// The colours of a Notice, Alert or Tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tone {
    pub text: u32,
    pub fill: u32,
    pub border: u32,
    pub icon: u32,
}

/// "success", "warning", "danger", "info" or anything else (neutral).
pub fn tone(name: &str) -> Tone {
    match name {
        "success" => Tone { text: SUCCESS, fill: alpha(SUCCESS, 10), border: alpha(SUCCESS, 25), icon: SUCCESS },
        "warning" => Tone { text: WARNING, fill: rgba(251, 191, 36, 20), border: rgba(251, 191, 36, 46), icon: WARNING },
        "danger" => Tone { text: DANGER_TEXT, fill: rgba(239, 68, 68, 31), border: DANGER_BORDER, icon: DANGER },
        "info" => Tone { text: text(), fill: fg(8), border: fg(15), icon: text() },
        _ => Tone { text: dim(), fill: fg(6), border: fg(10), icon: dim() },
    }
}

/// The colour of a score in percent (HealthBar): red, gold, green.
pub fn score(percent: u32) -> u32 {
    match percent {
        0..=39 => DANGER,
        40..=69 => WARNING,
        _ => SUCCESS,
    }
}

/// What is drawn on a highlight of colour `c`: black on light colours
/// (white, the default), white on dark ones.
pub fn on(c: u32) -> u32 {
    let ch = |s: u32| (c >> s) & 0xFF;
    // Perceived lightness, 0..=255 (Rec. 601 weights).
    let l = (ch(16) * 299 + ch(8) * 587 + ch(0) * 114) / 1000;
    if l >= 150 {
        INK
    } else {
        TEXT
    }
}

/// How bright `c` is to the eye (WCAG's relative luminance), in millionths.
fn luminance(c: u32) -> u64 {
    // The sRGB curve as (v / 255) ^ 2.2, near enough: v^2 * v^(1/5) with
    // the fifth root to three decimals.
    let channel = |shift: u32| {
        let v = ((c >> shift) & 0xFF) as u64;
        let root = |n: u64| {
            let (mut lo, mut hi) = (0u64, 4000u64);
            while lo + 1 < hi {
                let m = (lo + hi) / 2;
                if m.pow(5) <= n * 1_000_000_000_000_000 {
                    lo = m;
                } else {
                    hi = m;
                }
            }
            lo
        };
        v * v * root(v) * 1_000_000 / (255 * 255 * root(255))
    };
    (channel(16) * 2126 + channel(8) * 7152 + channel(0) * 722) / 10_000
}

/// The contrast between two opaque colours in hundredths, as WCAG counts
/// it: 450 is the least for text, 300 for large text and symbols.
pub fn contrast(a: u32, b: u32) -> u32 {
    let (a, b) = (luminance(a), luminance(b));
    ((a.max(b) + 50_000) * 100 / (a.min(b) + 50_000)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `top`, translucent, over the opaque `under`.
    fn over(top: u32, under: u32) -> u32 {
        mix(under, rgb(top), top >> 24) | 0xFF00_0000
    }

    #[test]
    fn contrast_is_the_known_one() {
        assert_eq!(contrast(TEXT, INK), 2100);
        assert_eq!(contrast(INK, TEXT), 2100);
        assert_eq!(contrast(BRAND, BRAND), 100);
        // #767676 on white is the well-known 4.54, #888888 on black 5.92.
        assert!((440..=465).contains(&contrast(rgb(0x767676), TEXT)));
        assert!((575..=605).contains(&contrast(rgb(0x888888), INK)));
    }

    #[test]
    fn text_is_legible_on_every_glass() {
        // The worst wallpaper: white under dark glass, black under light.
        for (light, behind) in [(false, TEXT), (true, INK)] {
            let pick = |(d, l): (u32, u32)| if light { l } else { d };
            // Rows and cards on the panel (white 3.5 %, black 3 %).
            let pane = pick((white_permille(35), black(3)));
            let greys = if light { [MUTED_LIGHT, FAINT_LIGHT] } else { [MUTED, FAINT] };
            for glass in [FRAME_GLASS, SIDE_GLASS, MAIN_GLASS] {
                let panel = over(pick(glass), behind);
                for text in greys {
                    let c = contrast(text, panel);
                    assert!(c >= 450, "light {light}: {text:08x} on {panel:08x} {c}");
                    // On the row chosen or on a card: large text's, at least.
                    let c = contrast(text, over(pane, panel));
                    assert!(c >= 400, "light {light}: {text:08x} on a card {c}");
                }
            }
            let bar = over(pick(BAR_GLASS), behind);
            for text in [BAR_TEXT_2, BAR_TEXT_3] {
                let c = contrast(over(pick(text), bar), bar);
                assert!(c >= 450, "light {light}: {:08x} on the bar {c}", pick(text));
                let tile = over(pick((white(7), black(5))), bar);
                let c = contrast(over(pick(text), tile), tile);
                assert!(c >= 400, "light {light}: {:08x} on a tile {c}", pick(text));
            }
        }
    }
}
