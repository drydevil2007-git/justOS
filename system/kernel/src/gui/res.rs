//! Pictures: the icon atlas and the wallpapers in `sys:/system/gui`.
//!
//! Icons are stored once at 128 px; each size the interface asks for is
//! scaled on first use and kept, with the screen's pixels per unit (an icon
//! of 52 units is 104 pixels on a high-density screen). Wallpapers are
//! scaled to the screen's pixels too.

use super::gfx::{Canvas, Rect};
use super::qoi;
use crate::fs;
use crate::sync::IrqLock;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

const DIR: &str = "sys:/system/gui";
const CELL: i32 = 128;
/// The cells of `emoji.qoi`, in pixels (see `tools/assets/gen_emoji.py`).
const EMOJI_CELL: i32 = 48;

struct Icons {
    atlas: Canvas,
    names: Vec<String>,
    /// By icon, size and scale.
    cache: BTreeMap<(usize, i32, i32), Canvas>,
    /// Icons of installed programs ("@sys:/apps/x.qoi"), by name, size and
    /// scale.
    files: BTreeMap<(String, i32, i32), Option<Canvas>>,
}

static ICONS: IrqLock<Option<Icons>> = IrqLock::new(None);

/// The symbols atlas (`symbols.bin`), once loaded; never freed.
static SYMBOLS: core::sync::atomic::AtomicPtr<justkit::Symbols> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

/// Lucide's symbols by name, for [`justkit`] (None before [`load`], or
/// without the atlas).
pub fn symbols() -> Option<&'static justkit::Symbols> {
    let p = SYMBOLS.load(core::sync::atomic::Ordering::Acquire);
    // SAFETY: set only from a leaked box.
    (!p.is_null()).then(|| unsafe { &*p })
}

fn read(path: &str) -> Option<Vec<u8>> {
    fs::abs(path).and_then(|p| fs::read_file(&p)).ok()
}

/// Loads the icons; `progress` gets 0..=100.
pub fn load(progress: impl Fn(u32)) {
    progress(0);
    let atlas = read(&alloc::format!("{DIR}/icons.qoi")).and_then(|d| qoi::decode(&d));
    progress(60);
    let names = read(&alloc::format!("{DIR}/icons.idx"))
        .map(|b| String::from_utf8_lossy(&b).lines().map(String::from).collect())
        .unwrap_or_default();
    match atlas {
        Some(atlas) => *ICONS.lock() = Some(Icons { atlas, names, cache: BTreeMap::new(), files: BTreeMap::new() }),
        None => crate::warn!("gui", "no icons in {DIR}"),
    }
    // Lucide's symbols, for just UI's components (see `ui::kit`).
    match read(&alloc::format!("{DIR}/symbols.bin")).and_then(|d| justkit::Symbols::parse(&d)) {
        Some(s) => SYMBOLS.store(alloc::boxed::Box::into_raw(alloc::boxed::Box::new(s)), core::sync::atomic::Ordering::Release),
        None => crate::warn!("gui", "no symbols in {DIR}"),
    }
    // The emoji text draws where its fonts have no glyph (Just+. lists
    // them).
    let emoji = read(&alloc::format!("{DIR}/emoji.qoi")).and_then(|d| qoi::decode(&d));
    let idx = read(&alloc::format!("{DIR}/emoji.idx")).map(|b| String::from_utf8_lossy(&b).into_owned());
    match emoji.zip(idx).and_then(|(atlas, idx)| justgfx::emoji::Emoji::new(atlas, EMOJI_CELL, &idx)) {
        Some(e) => justgfx::emoji::install(e),
        None => crate::warn!("gui", "no emoji in {DIR}"),
    }
    // The common sizes now, so the first frames are quick.
    for name in ["files", "terminal", "settings", "info", "apps", "trash", "text-editor", "store"] {
        with_icon(name, 52, |_| {});
    }
    progress(100);
}

/// Runs `f` with icon `name` at `size` units (if there is such an icon), at
/// the screen's scale.
pub fn with_icon<T>(name: &str, size: i32, f: impl FnOnce(&Canvas) -> T) -> Option<T> {
    with_icon_at(name, size, super::scale(), f)
}

/// [`with_icon`] at `k` pixels per unit (for the canvas it is drawn on).
pub fn with_icon_at<T>(name: &str, size: i32, k: i32, f: impl FnOnce(&Canvas) -> T) -> Option<T> {
    if let Some(path) = name.strip_prefix('@') {
        let key = (String::from(path), size, k);
        let known = ICONS.lock().as_ref()?.files.contains_key(&key);
        if !known {
            // Read outside the lock: the file system may sleep.
            let img = read(path).and_then(|d| qoi::decode(&d).or_else(|| justimage::decode(&d))).map(|img| {
                if img.w == size && k == 1 {
                    img
                } else {
                    img.scaled_at(size, size, k)
                }
            });
            ICONS.lock().as_mut()?.files.insert(key.clone(), img);
        }
        let guard = ICONS.lock();
        return guard.as_ref()?.files.get(&key)?.as_ref().map(f);
    }
    let today = (name == "calendar").then(|| crate::time::from_epoch(crate::time::now()));
    let mut guard = ICONS.lock();
    let icons = guard.as_mut()?;
    let id = icons.names.iter().position(|n| n == name)?;
    if let Some(d) = &today {
        // The day it was drawn for: a new day draws it again.
        let stamp = d.year * 400 + d.month * 32 + d.day;
        if CALENDAR_DAY.swap(stamp, core::sync::atomic::Ordering::Relaxed) != stamp {
            icons.cache.retain(|key, _| key.0 != id);
        }
    }
    if !icons.cache.contains_key(&(id, size, k)) {
        let cols = icons.atlas.w / CELL;
        if cols <= 0 {
            return None;
        }
        let cell = Rect::new((id as i32 % cols) * CELL, (id as i32 / cols) * CELL, CELL, CELL);
        let mut img = icons.atlas.crop(cell);
        if let Some(d) = &today {
            draw_today(&mut img, d);
        }
        let img = if size == CELL && k == 1 { img } else { img.scaled_at(size, size, k) };
        icons.cache.insert((id, size, k), img);
    }
    Some(f(&icons.cache[&(id, size, k)]))
}

/// The day the calendar's icon shows (year * 400 + month * 32 + day).
static CALENDAR_DAY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Writes today on the calendar's icon (128 px), over the day the picture
/// was drawn with: the day of the week, red, and the day of the month.
fn draw_today(img: &mut Canvas, d: &crate::time::DateTime) {
    use super::text;
    use justgfx::Font;
    // The white sheet between the two lines and the number.
    img.fill(Rect::new(30, 33, 68, 55), 0xFFFF_FFFF);
    // Three letters (LUN, MON), two in German as calendars there write them (SO).
    let letters = if justlang::current() == justlang::Lang::De { 2 } else { 3 };
    let day: String = justlang::weekday(d.weekday as usize).chars().take(letters).flat_map(char::to_uppercase).collect();
    let num = alloc::format!("{}", d.day);
    // Each text with the top of its capitals where the picture has them
    // (y 36 and 60), centred on x 64.
    // `bold`: drawn twice a pixel apart, as heavy as the picture's number.
    let put = |img: &mut Canvas, font: Font, s: &str, size: i32, top: i32, color: u32, bold: bool| {
        let (_, ascent) = text::metrics(font);
        let w = text::width(font, s) + bold as i32;
        let (x, y) = (64 - w / 2, top - (ascent - size * 72 / 100));
        justlang::raw(|| {
            text::draw(img, font, x, y, s, color);
            if bold {
                text::draw(img, font, x + 1, y, s, color);
            }
        });
    };
    put(img, Font::Caps, &day, 11, 36, 0xFFFF_685F, false);
    put(img, Font::Title, &num, 32, 60, 0xFF56_575B, true);
}

/// The justOS logo (`logo.qoi`: the symbol and the wordmark, from the
/// brand banner), read once; and its last size, by height and scale.
static LOGO: IrqLock<Option<(Canvas, Option<(i32, i32, Canvas)>)>> = IrqLock::new(None);

/// Draws the justOS logo `h` units tall with its left edge at `x`, centred
/// on `cy`; returns its width in units (0 if the file is missing).
pub fn draw_logo(c: &mut Canvas, x: i32, cy: i32, h: i32) -> i32 {
    let k = c.scale();
    load_logo();
    let mut guard = LOGO.lock();
    let Some((full, sized)) = guard.as_mut() else { return 0 };
    let w = (full.w * h + full.h / 2) / full.h;
    if !sized.as_ref().is_some_and(|s| s.0 == h && s.1 == k) {
        *sized = Some((h, k, full.scaled_at(w, h, k)));
    }
    if let Some((_, _, img)) = sized.as_ref() {
        c.draw_image(img, x, cy - h / 2, 255);
    }
    w
}

/// Reads the logo the first time.
fn load_logo() {
    if LOGO.lock().is_none() {
        // Read outside the lock: the file system may sleep.
        if let Some(img) = read(&alloc::format!("{DIR}/logo.qoi")).and_then(|d| qoi::decode(&d)) {
            *LOGO.lock() = Some((img, None));
        }
    }
}

/// The width of the justOS logo `h` units tall (0 if the file is missing).
pub fn logo_width(h: i32) -> i32 {
    load_logo();
    LOGO.lock().as_ref().map_or(0, |(full, _)| (full.w * h + full.h / 2) / full.h)
}

/// Draws an icon; a plain rounded square if it is missing.
pub fn draw_icon(c: &mut Canvas, name: &str, size: i32, x: i32, y: i32) {
    draw_icon_faded(c, name, size, x, y, 255);
}

pub fn draw_icon_faded(c: &mut Canvas, name: &str, size: i32, x: i32, y: i32, opacity: u32) {
    if with_icon_at(name, size, c.scale(), |img| c.draw_image(img, x, y, opacity)).is_none() {
        c.fill_round(Rect::new(x + size / 10, y + size / 10, size * 8 / 10, size * 8 / 10), size / 5, 0xC0A0_A8B8);
    }
}

/// Draws an icon `size` units wide at (`x`, `y`), all three in 1/256 of a
/// unit, resampled from its picture `big` units wide: the dock's icons as
/// they grow under the pointer, without a picture for every size.
pub fn draw_icon_resampled(c: &mut Canvas, name: &str, big: i32, x: i32, y: i32, size: i32) {
    if with_icon_at(name, big, c.scale(), |img| c.draw_resampled(img, x, y, size, size, 255)).is_none() {
        draw_icon(c, name, size >> 8, x >> 8, y >> 8);
    }
}

/// The same, at `opacity`: the launchpad's icons as they come in.
pub fn draw_icon_resampled_faded(c: &mut Canvas, name: &str, big: i32, x: i32, y: i32, size: i32, opacity: u32) {
    if with_icon_at(name, big, c.scale(), |img| c.draw_resampled(img, x, y, size, size, opacity)).is_none() {
        draw_icon_faded(c, name, size >> 8, x >> 8, y >> 8, opacity);
    }
}

/// A wallpaper that is a picture of one's own ("sys:/home/Immagini/x.png"),
/// not one of the system's by name.
fn is_path(name: &str) -> bool {
    name.contains('/')
}

/// The wallpaper's picture: one of the system's (QOI) by name, or any
/// picture by its path (QOI, PNG, JPEG, GIF), as Foto sets it.
fn wallpaper_image(name: &str) -> Option<Canvas> {
    if is_path(name) {
        return read(name).and_then(|d| super::thumbs::decode(&d));
    }
    read(&alloc::format!("{DIR}/wallpapers/{name}.qoi")).and_then(|d| qoi::decode(&d))
}

/// A wallpaper scaled to cover `w` x `h` units (at the screen's scale), and
/// a blurred copy of it for the frosted-glass panels. A gradient if the file
/// is missing.
pub fn wallpaper(name: &str, w: i32, h: i32) -> (Canvas, Canvas) {
    let k = super::scale();
    let img = wallpaper_image(name);
    let sharp = match img {
        Some(img) => {
            // Cover: scale so both sides fill the screen, then crop the middle.
            let (sw, sh) = if (img.w as i64 * h as i64) > (img.h as i64 * w as i64) {
                ((img.w as i64 * h as i64 / img.h as i64) as i32, h)
            } else {
                (w, (img.h as i64 * w as i64 / img.w as i64) as i32)
            };
            let scaled = img.scaled_at(sw, sh, k);
            scaled.crop(Rect::new((sw - w) / 2, (sh - h) / 2, w, h))
        }
        None => {
            let mut c = Canvas::new_at(w, h, 0xFF2A_2038, k);
            c.fill_round_grad(c.bounds(), 0, 0xFF3B_2E5A, 0xFFE0_8F6E);
            c
        }
    };
    let mut sharp = sharp;
    for p in sharp.px.iter_mut() {
        *p |= 0xFF00_0000;
    }
    // The blur is cheaper on a quarter-size copy (one pixel per unit),
    // scaled back up.
    let mut soft = sharp.scaled_at(w / 4, h / 4, 1);
    soft.blur(6);
    let soft = soft.scaled_at(w, h, k);
    (sharp, soft)
}

/// A small preview of a wallpaper (for the settings and the setup), `w` x `h`
/// units at the screen's scale: from the ready-made one in `thumbs/` if there
/// is one, else from the full picture.
pub fn wallpaper_thumb(name: &str, w: i32, h: i32) -> Canvas {
    let img = if is_path(name) {
        wallpaper_image(name)
    } else {
        read(&alloc::format!("{DIR}/wallpapers/thumbs/{name}.qoi"))
            .or_else(|| read(&alloc::format!("{DIR}/wallpapers/{name}.qoi")))
            .and_then(|d| qoi::decode(&d))
    };
    match img {
        Some(img) => img.scaled_at(w, h, super::scale()),
        None => Canvas::new_at(w, h, 0xFF55_4466, super::scale()),
    }
}

/// An icon for a downloaded program (QOI, 128 pixels): a squircle in its
/// colour with its initials, and a terminal mark for text programs.
pub fn make_icon(name: &str, color: u32, platform: crate::store::Platform) -> Vec<u8> {
    use super::text::{self, Font};
    let mut c = Canvas::new_layer(CELL, CELL);
    let r = Rect::new(6, 6, CELL - 12, CELL - 12);
    let darker = super::gfx::mix(color, 0xFF10_0C10, 110);
    c.fill_round_grad(r, 30, color, darker);
    c.glow_round(r, 30, r.x + 24, r.y + 18, 90, 0xFFFF_FFFF, 60);
    let initials: String = {
        let words: Vec<&str> = name.split(|ch: char| !ch.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let mut s: String = words.iter().take(2).filter_map(|w| w.chars().next()).collect();
        if words.len() == 1 {
            s = words[0].chars().take(2).collect();
        }
        let mut cs = s.chars();
        match cs.next() {
            Some(f) => f.to_uppercase().chain(cs).collect(),
            None => String::from("?"),
        }
    };
    let (lh, _) = text::metrics(Font::Title);
    text::draw_centered(&mut c, Font::Title, CELL / 2, CELL / 2 - lh / 2 - 6, &initials, 0xFFFF_FFFF);
    // A badge: ">_" for Linux, "win" for Windows, "apk" for Android; a
    // justScript app is justOS's own and has none.
    if platform == crate::store::Platform::Script {
        return super::qoi::encode(&c);
    }
    let badge = Rect::new(CELL - 46, CELL - 40, 34, 24);
    c.fill_round(badge, 8, 0x8C00_0000);
    let label = match platform {
        crate::store::Platform::Windows => "win",
        crate::store::Platform::Android => "apk",
        _ => ">_",
    };
    let (sh, _) = text::metrics(Font::Small);
    text::draw_centered(&mut c, Font::Small, badge.x + badge.w / 2, badge.y + (badge.h - sh) / 2, label, 0xFFFF_FFFF);
    super::qoi::encode(&c)
}

/// The pixel-art Dolomites first (the default), then the photos
/// (Unsplash, see CREDITS.txt next to them), then the painted ones.
pub const WALLPAPERS: [(&str, &str); 9] = [
    ("enrosadira", "Enrosadira"),
    ("pixel", "Pixel"),
    ("cadini", "Cadini"),
    ("braies", "Braies"),
    ("seceda", "Seceda"),
    ("siusi", "Alpe di Siusi"),
    ("brenta", "Brenta"),
    ("dolomiti", "Tramonto"),
    ("notte", "Notte"),
];
