//! Foto: your pictures (Immagini, Scrivania, Scaricati) and the system's
//! wallpapers.
//!
//! On the left the albums: all the photos, the favourites, yours and the
//! wallpapers, each with how many. On the right the grid, in three sizes;
//! a photo opens large, with the ones beside it in a strip under it and
//! buttons for the favourites, the details (size, pixels, when, where),
//! the wallpaper and the folder.
//!
//! - The arrows move in the grid, Invio or Spazio opens, Esc goes back.
//! - Open: the arrows (or Spazio) go through them, Inizio and Fine to the
//!   first and the last, F a favourite, I the details.
//! - Ctrl+1..4 the albums, Ctrl+più and Ctrl+meno the size.

use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::settings;
use crate::gui::text::{self, Font};
use crate::gui::thumbs;
use crate::gui::ui::{self, Anim};
use crate::gui::wm::{self, Action, App};
use crate::time;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const SIDEBAR: i32 = 230;
const GAP: i32 = 6;
/// The tiles' sides, small to large.
const SIZES: [i32; 3] = [104, 150, 212];
const ALBUM_H: i32 = 42;
const ALBUM_STEP: i32 = 45;
const HEADER: i32 = 70;
/// The strip under an open photo, and its pictures.
const STRIP_H: i32 = 72;
const MINI: i32 = 52;
const INFO_W: i32 = 250;
const FAVS: &str = "sys:/home/.cache/photos-favorites";
/// Where your pictures are.
const MINE: [&str; 3] = ["sys:/home/Immagini", "sys:/home/Scrivania", "sys:/home/Scaricati"];
const WALLS: &str = "sys:/system/gui/wallpapers";

const ALBUMS: [(&str, &str, u32); 4] = [
    ("Tutte le foto", "images", ui::tint::BLUE),
    ("Preferite", "heart", ui::tint::RED),
    ("Le mie immagini", "image", ui::tint::TEAL),
    ("Sfondi", "wallpaper", ui::tint::PURPLE),
];

struct Photo {
    path: String,
    name: String,
    /// A square, `side` units, made when first shown.
    thumb: Option<(i32, Canvas)>,
    mini: Option<Canvas>,
    /// Its pixels, once read.
    dims: Option<(i32, i32)>,
    bytes: u64,
    modified: u64,
    wallpaper: bool,
    favorite: bool,
}

/// `img` scaled to fit `w` x `h` units, keeping its shape (with the screen's
/// pixels per unit).
fn fit(img: &Canvas, w: i32, h: i32) -> Canvas {
    let s = (w as i64 * 1000 / img.w as i64).min(h as i64 * 1000 / img.h as i64).min(1000);
    img.scaled_at(((img.w as i64 * s / 1000) as i32).max(1), ((img.h as i64 * s / 1000) as i32).max(1), crate::gui::scale())
}

/// `img` scaled and cropped to fill a square.
fn square(img: &Canvas, side: i32) -> Canvas {
    let m = img.w.min(img.h);
    let crop = img.crop(Rect::new((img.w - m) / 2, (img.h - m) / 2, m, m));
    crop.scaled_at(side, side, crate::gui::scale())
}

fn decode(path: &str) -> Option<Canvas> {
    let data = fs::abs(path).and_then(|p| fs::read_file(&p)).ok()?;
    thumbs::decode(&data)
}

fn size_text(b: u64) -> String {
    match b {
        0..=1023 => format!("{b} byte"),
        1024..=1_048_575 => format!("{} kB", b / 1024),
        _ => format!("{},{} MB", b / 1_048_576, b % 1_048_576 * 10 / 1_048_576),
    }
}

/// What the open photo is showing.
struct Open {
    i: usize,
    img: Option<Canvas>,
    /// The stage it was fitted to.
    stage: (i32, i32),
    anim: Anim,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Back,
    Fav,
    Info,
    Wall,
    Folder,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Album(usize),
    Size(usize),
    Tile(usize),
    Btn(Btn),
    Strip(usize),
}

pub struct Photos {
    photos: Vec<Photo>,
    album: usize,
    size: usize,
    /// The photo chosen in the grid (by the keyboard or a click).
    sel: Option<usize>,
    flick: wm::Flick,
    open: Option<Open>,
    info: bool,
    scroll: i32,
    hot: Option<Hot>,
    /// Thumbnails still to make (a few each frame).
    more: bool,
    note: Option<(String, u64)>,
    last: Rect,
}

impl Photos {
    pub fn new() -> Photos {
        let favs: Vec<String> = fs::abs(FAVS)
            .and_then(|p| fs::read_file(&p))
            .map(|b| String::from_utf8_lossy(&b).lines().filter(|l| !l.is_empty()).map(String::from).collect())
            .unwrap_or_default();
        let mut photos = Vec::new();
        let mut add = |dir: &str, wallpaper: bool| {
            let Ok(d) = fs::abs(dir) else { return };
            for (e, st) in fs::list_dir(&d).unwrap_or_default() {
                if st.kind != justfs::Kind::File || !thumbs::is_picture(&e.name) {
                    continue;
                }
                let path = format!("{dir}/{}", e.name);
                let name = String::from(e.name.rsplit_once('.').map_or(e.name.as_str(), |(s, _)| s));
                let favorite = favs.contains(&path);
                photos.push(Photo {
                    path,
                    name,
                    thumb: None,
                    mini: None,
                    dims: None,
                    bytes: st.size,
                    modified: st.modified,
                    wallpaper,
                    favorite,
                });
            }
        };
        for dir in MINE {
            add(dir, false);
        }
        add(WALLS, true);
        // Yours first, the newest first; then the wallpapers by name.
        photos.sort_by(|a, b| a.wallpaper.cmp(&b.wallpaper).then(b.modified.cmp(&a.modified)).then(a.name.cmp(&b.name)));
        Photos {
            photos,
            album: 0,
            size: 1,
            sel: None,
            flick: wm::Flick::default(),
            open: None,
            info: false,
            scroll: 0,
            hot: None,
            more: true,
            note: None,
            last: Rect::new(0, 0, 900, 600),
        }
    }

    fn write_favs(&self) {
        let mut out = String::new();
        for p in self.photos.iter().filter(|p| p.favorite) {
            out.push_str(&p.path);
            out.push('\n');
        }
        if let Ok(dir) = fs::abs("sys:/home/.cache") {
            if !fs::exists(&dir) {
                let _ = fs::make_dir(&dir);
            }
        }
        if let Ok(p) = fs::abs(FAVS) {
            let _ = fs::write_file(&p, out.as_bytes());
        }
    }

    fn in_album(&self, album: usize, p: &Photo) -> bool {
        match album {
            1 => p.favorite,
            2 => !p.wallpaper,
            3 => p.wallpaper,
            _ => true,
        }
    }

    /// The photos of the album shown, as indices.
    fn shown(&self) -> Vec<usize> {
        (0..self.photos.len()).filter(|&i| self.in_album(self.album, &self.photos[i])).collect()
    }

    fn set_album(&mut self, a: usize) {
        self.album = a;
        self.scroll = 0;
        self.sel = None;
        self.open = None;
    }

    fn toggle_fav(&mut self, i: usize) {
        self.photos[i].favorite = !self.photos[i].favorite;
        self.write_favs();
        let on = self.photos[i].favorite;
        self.say(if on { "Aggiunta alle Preferite" } else { "Tolta dalle Preferite" });
    }

    fn say(&mut self, s: &str) {
        self.note = Some((String::from(s), time::uptime_ms()));
    }

    // ---- Where things are ---------------------------------------------

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    fn album_rect(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 12, area.y + 48 + i as i32 * ALBUM_STEP, SIDEBAR - 24, ALBUM_H)
    }

    fn sizes_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.right() - 18 - 252, m.y + 18, 252, 36)
    }

    fn grid(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 16, m.y + HEADER, m.w - 32, m.h - HEADER - 12)
    }

    /// Columns and the tiles' side.
    fn layout(&self, area: Rect) -> (i32, i32) {
        let g = Self::grid(area);
        let cols = ((g.w + GAP) / (SIZES[self.size] + GAP)).max(1);
        (cols, (g.w - (cols - 1) * GAP) / cols)
    }

    /// The `k`th tile of the grid.
    fn tile(&self, area: Rect, k: usize) -> Rect {
        let g = Self::grid(area);
        let (cols, side) = self.layout(area);
        let (c, r) = (k as i32 % cols, k as i32 / cols);
        Rect::new(g.x + c * (side + GAP), g.y + r * (side + GAP) - self.scroll, side, side)
    }

    fn max_scroll(&self, area: Rect) -> i32 {
        let (cols, side) = self.layout(area);
        let rows = (self.shown().len() as i32 + cols - 1) / cols;
        (rows * (side + GAP) - GAP - Self::grid(area).h).max(0)
    }

    fn btn(&self, area: Rect, b: Btn) -> Rect {
        let m = Self::main(area);
        let at = |k: i32| Rect::new(m.right() - 18 - 36 - k * 42, m.y + 18, 36, 36);
        match b {
            Btn::Back => Rect::new(m.x + 16, m.y + 18, 36, 36),
            Btn::Folder => at(0),
            Btn::Wall => at(1),
            Btn::Info => at(2),
            Btn::Fav => at(3),
        }
    }

    /// Where an open photo is drawn (less the details, when shown).
    fn stage(&self, area: Rect) -> Rect {
        let m = Self::main(area);
        let w = m.w - 32 - if self.info { INFO_W + 12 } else { 0 };
        Rect::new(m.x + 16, m.y + HEADER, w, m.h - HEADER - STRIP_H - 16)
    }

    fn info_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.right() - 16 - INFO_W, m.y + HEADER, INFO_W, m.h - HEADER - STRIP_H - 16)
    }

    /// The strip: the photos around the open one, as (position in the
    /// album, rect).
    fn strip(&self, area: Rect) -> Vec<(usize, Rect)> {
        let Some(o) = &self.open else { return Vec::new() };
        let shown = self.shown();
        let Some(at) = shown.iter().position(|&i| i == o.i) else { return Vec::new() };
        let m = Self::main(area);
        let y = m.bottom() - 12 - MINI - 6;
        let fit = ((m.w - 32) / (MINI + 8)).max(1) as usize;
        let n = shown.len().min(fit);
        let first = at.saturating_sub(n / 2).min(shown.len() - n);
        let w = n as i32 * (MINI + 8) - 8;
        let x0 = m.x + (m.w - w) / 2;
        (0..n).map(|k| (first + k, Rect::new(x0 + k as i32 * (MINI + 8), y, MINI, MINI))).collect()
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if let Some(a) = (0..ALBUMS.len()).find(|&a| Self::album_rect(area, a).contains(ax, ay)) {
            return Some(Hot::Album(a));
        }
        if self.open.is_some() {
            for b in [Btn::Back, Btn::Fav, Btn::Info, Btn::Wall, Btn::Folder] {
                if self.btn(area, b).contains(ax, ay) {
                    return Some(Hot::Btn(b));
                }
            }
            return self.strip(area).into_iter().find(|(_, r)| r.contains(ax, ay)).map(|(k, _)| Hot::Strip(k));
        }
        if let Some(s) = ui::segments(Self::sizes_rect(area), 3).iter().position(|r| r.contains(ax, ay)) {
            return Some(Hot::Size(s));
        }
        let g = Self::grid(area);
        if !g.contains(ax, ay) {
            return None;
        }
        (0..self.shown().len()).find(|&k| self.tile(area, k).contains(ax, ay)).map(Hot::Tile)
    }

    // ---- Opening ------------------------------------------------------

    fn open_at(&mut self, i: usize, area: Rect) {
        let st = self.stage(area);
        let img = decode(&self.photos[i].path).map(|img| {
            self.photos[i].dims = Some((img.w, img.h));
            fit(&img, st.w, st.h)
        });
        self.open = Some(Open { i, img, stage: (st.w, st.h), anim: Anim::new(220) });
        self.sel = self.shown().iter().position(|&n| n == i);
    }

    /// The photo `d` places on from the open one, in the album.
    fn step(&mut self, d: i64) {
        let Some(o) = &self.open else { return };
        let shown = self.shown();
        let Some(at) = shown.iter().position(|&i| i == o.i) else { return };
        let k = (at as i64 + d).clamp(0, shown.len() as i64 - 1) as usize;
        if k != at {
            let area = self.last;
            self.open_at(shown[k], area);
        }
    }

    fn set_wallpaper(&mut self, i: usize) -> Action {
        let p = &self.photos[i];
        let name = if p.wallpaper { p.name.clone() } else { p.path.clone() };
        settings::update(|s| s.wallpaper = name);
        self.say("È lo sfondo ora");
        Action::Wallpaper
    }

    /// Keeps the grid's chosen tile in view.
    fn reveal(&mut self, area: Rect) {
        let Some(k) = self.sel else { return };
        let g = Self::grid(area);
        let t = self.tile(area, k);
        if t.y < g.y {
            self.scroll -= g.y - t.y;
        } else if t.bottom() > g.bottom() {
            self.scroll += t.bottom() - g.bottom();
        }
        self.scroll = self.scroll.clamp(0, self.max_scroll(area));
    }

    // ---- Drawing ------------------------------------------------------

    fn draw_sidebar(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        k.caps(c, Font::Caps, area.x + 26, area.y + 18, "Libreria", 2, ui::text_faint());
        for (i, (name, icon, tint)) in ALBUMS.iter().enumerate() {
            let r = Self::album_rect(area, i);
            let on = self.album == i;
            let radii = justkit::group_corners(i, ALBUMS.len(), Some(self.album), 20, 6, false);
            k.segment(c, r, radii, "", None, on, self.hot == Some(Hot::Album(i)), false, false);
            let ink = if on { ui::text() } else { ui::text_dim() };
            ui::nav_badge(c, r, icon, *tint);
            k.text_mid(c, if on { Font::Strong } else { Font::Body }, r.x + ui::NAV_TEXT, r.y + r.h / 2, name, ink);
            let n = self.photos.iter().filter(|p| self.in_album(i, p)).count();
            let s = format!("{n}");
            text::draw_right(c, Font::Small, r.right() - 14, r.y + r.h / 2 - 8, &s, if on { ui::text_dim() } else { ui::text_faint() });
        }
        // The wallpaper now.
        let wall = settings::get().wallpaper;
        let name = wall.rsplit('/').next().unwrap_or(&wall);
        let name = name.rsplit_once('.').map_or(name, |(s, _)| s);
        let y = area.bottom() - 58;
        c.fill(Rect::new(area.x + 20, y - 12, SIDEBAR - 40, 1), ui::line());
        k.text_mid(c, Font::Small, area.x + 22, y + 8, "Sfondo", ui::text_faint());
        k.text_fit(c, Font::Strong, area.x + 22, y + 28, SIDEBAR - 44, name, ui::text());
    }

    fn draw_grid(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let shown = self.shown();
        let sizes = Self::sizes_rect(area);
        k.text_fit(c, Font::Strong22, m.x + 22, m.y + 30, sizes.x - 16 - (m.x + 22), ALBUMS[self.album].0, ui::text());
        let count = match shown.len() {
            1 => String::from("1 foto"),
            n => format!("{n} foto"),
        };
        k.text_mid(c, Font::Small, m.x + 22, m.y + 52, &count, ui::text_dim());
        let hover = match self.hot {
            Some(Hot::Size(s)) => Some(s),
            _ => None,
        };
        ui::segmented_hover(c, sizes, &["Piccole", "Medie", "Grandi"], self.size, hover);
        let g = Self::grid(area);
        if shown.is_empty() {
            let (title, body) = match self.album {
                1 => ("Nessuna preferita", "Apri una foto e premi il cuore (o F)."),
                3 => ("Nessuno sfondo", "Gli sfondi di sistema non ci sono."),
                _ => ("Nessuna foto", "Metti immagini (PNG, JPEG, GIF, QOI) in Immagini, Scrivania o Scaricati."),
            };
            k.empty(c, Rect::new(g.x + 40, g.y + g.h / 2 - 100, g.w - 80, 180), ui::symbol(ALBUMS[self.album].1), title, Some(body));
            return;
        }
        let (_, side) = self.layout(area);
        let saved = c.clip();
        c.set_clip(saved.intersect(&g));
        let mut budget = 3;
        self.more = false;
        for (n, &i) in shown.iter().enumerate() {
            let t = self.tile(area, n);
            if t.bottom() < g.y || t.y > g.bottom() {
                continue;
            }
            let stale = self.photos[i].thumb.as_ref().is_some_and(|(s, th)| *s != side || th.scale() != c.scale());
            if stale || self.photos[i].thumb.is_none() {
                if budget > 0 {
                    budget -= 1;
                    let th = match decode(&self.photos[i].path) {
                        Some(img) => {
                            self.photos[i].dims = Some((img.w, img.h));
                            square(&img, side)
                        }
                        None => Canvas::new_at(side, side, 0xFF2A_2838, c.scale()),
                    };
                    self.photos[i].thumb = Some((side, th));
                } else {
                    self.more = true;
                }
            }
            match &self.photos[i].thumb {
                Some((_, th)) => c.blit_round_from(th, 0, 0, t, 12, 0),
                None => c.fill_round(t, 12, ui::pane()),
            }
            let hot = self.hot == Some(Hot::Tile(n));
            if hot {
                c.fill_round(t, 12, ui::fg(0x1F));
                let label = text::fit(Font::Small, &self.photos[i].name, t.w - 24);
                let lw = text::width(Font::Small, &label);
                let pill = Rect::new(t.x + 6, t.bottom() - 30, lw + 16, 24);
                c.fill_round(pill, 12, 0xA000_0000);
                k.text_mid(c, Font::Small, pill.x + 8, pill.y + 12, &label, ui::WHITE);
            }
            if self.photos[i].favorite {
                c.fill_circle(t.right() - 18, t.y + 18, 12, 0x9000_0000);
                k.icon_mid(c, "heart", 14, t.right() - 18, t.y + 18, ui::WHITE);
            }
            if self.sel == Some(n) {
                c.stroke_round(t.grow(2), 14, 2, ui::text());
            }
        }
        c.set_clip(saved);
    }

    fn draw_open(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let st = self.stage(area);
        // Fitted again when the window (or the details) changed size.
        if let Some(o) = &self.open {
            if o.stage != (st.w, st.h) {
                let (i, anim) = (o.i, o.anim.done());
                self.open_at(i, area);
                if anim {
                    if let Some(o) = &mut self.open {
                        o.anim = Anim::new(0);
                    }
                }
            }
        }
        let Some(o) = &self.open else { return };
        let i = o.i;
        let p = &self.photos[i];
        let hot = |b: Btn| self.hot == Some(Hot::Btn(b));
        ui::icon_button(c, self.btn(area, Btn::Back), "arrow-left", hot(Btn::Back));
        let shown = self.shown();
        let at = shown.iter().position(|&n| n == i).unwrap_or(0);
        let x = m.x + 66;
        let fav = self.btn(area, Btn::Fav);
        k.text_fit(c, Font::Strong18, x, m.y + 28, fav.x - 16 - x, &p.name, ui::text());
        let mut sub = format!("{} di {}", at + 1, shown.len());
        if let Some((w, h)) = p.dims {
            sub.push_str(&format!(" · {w} × {h}"));
        }
        k.text_fit(c, Font::Small, x, m.y + 48, fav.x - 16 - x, &sub, ui::text_dim());
        for (b, icon) in [(Btn::Fav, "heart"), (Btn::Info, "info"), (Btn::Wall, "monitor"), (Btn::Folder, "folder-open")] {
            let r = self.btn(area, b);
            let on = (b == Btn::Fav && p.favorite) || (b == Btn::Info && self.info);
            if on {
                c.fill_round(r, r.h / 2, ui::text());
                k.icon_mid(c, icon, 16, r.x + r.w / 2, r.y + r.h / 2, ui::ink());
            } else {
                ui::icon_button(c, r, icon, hot(b));
            }
        }
        match &o.img {
            Some(img) => {
                let t = o.anim.out();
                let full = Rect::new(st.x + (st.w - img.w) / 2, st.y + (st.h - img.h) / 2, img.w, img.h);
                if t >= 1000 {
                    ui::drop_shadow(c, full, 14, 18, 90);
                    c.blit_round_from(img, 0, 0, full, 14, 0);
                } else {
                    c.draw_scaled(img, ui::scale_rect(full, ui::lerp(900, 1000, t)), t * 255 / 1000);
                }
            }
            None => k.empty(
                c,
                Rect::new(st.x + 20, st.y + st.h / 2 - 80, st.w - 40, 160),
                ui::symbol("image-off"),
                "Immagine non leggibile",
                Some("Il file è rovinato o è troppo grande."),
            ),
        }
        if self.info {
            self.draw_info(c, area, i);
        }
        // The strip.
        let strip = self.strip(area);
        for (k_, r) in strip {
            let n = shown[k_];
            if self.photos[n].mini.as_ref().is_none_or(|mi| mi.scale() != c.scale()) {
                let mini = match &self.photos[n].thumb {
                    Some((_, th)) => th.scaled_at(MINI, MINI, c.scale()),
                    None => match decode(&self.photos[n].path) {
                        Some(img) => square(&img, MINI),
                        None => Canvas::new_at(MINI, MINI, 0xFF2A_2838, c.scale()),
                    },
                };
                self.photos[n].mini = Some(mini);
            }
            if let Some(mi) = &self.photos[n].mini {
                c.blit_round_from(mi, 0, 0, r, 10, 0);
            }
            if n == i {
                c.stroke_round(r.grow(3), 13, 2, ui::text());
            } else {
                let dim = if self.hot == Some(Hot::Strip(k_)) { 0x2000_0000 } else { 0x6000_0000 };
                c.fill_round(r, 10, dim);
            }
        }
    }

    fn draw_info(&self, c: &mut Canvas, area: Rect, i: usize) {
        let k = ui::kit();
        let r = Self::info_rect(area);
        ui::well_pane(c, r, 18);
        let p = &self.photos[i];
        let d = time::from_epoch(time::local(p.modified));
        let when =
            format!("{} {} {}, {:02}:{:02}", d.day, super::super::desktop::MONTHS[(d.month as usize + 11) % 12], d.year, d.hour, d.min);
        let dir = p.path.rsplit_once('/').map_or("", |(d, _)| d);
        let kind = p.path.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_uppercase());
        let rows = [
            ("Nome", p.path.rsplit('/').next().unwrap_or(&p.path).into()),
            ("Tipo", format!("Immagine {kind}")),
            ("Pixel", p.dims.map_or(String::from("—"), |(w, h)| format!("{w} × {h}"))),
            ("Dimensione", size_text(p.bytes)),
            ("Modificata", when),
            ("Dove", super::filefind::place_of(dir)),
        ];
        k.text_mid(c, Font::Strong, r.x + 18, r.y + 26, "Dettagli", ui::text());
        let mut y = r.y + 54;
        for (label, value) in rows {
            if y + 40 > r.bottom() {
                break;
            }
            k.text_mid(c, Font::Small, r.x + 18, y + 8, label, ui::text_faint());
            k.text_fit(c, Font::Body, r.x + 18, y + 27, r.w - 36, &value, ui::text());
            y += 46;
        }
    }

    fn draw_note(&self, c: &mut Canvas, area: Rect) {
        let Some((s, _)) = &self.note else { return };
        let m = Self::main(area);
        let w = text::width(Font::Strong, s) + 36;
        let r = Rect::new(m.x + (m.w - w) / 2, m.bottom() - STRIP_H - 64, w, 38);
        ui::drop_shadow(c, r, 19, 14, 100);
        c.fill_round(r, 19, 0xE618_181C);
        ui::kit().text_center(c, Font::Strong, r.x + r.w / 2, r.y + r.h / 2, s, ui::WHITE);
    }
}

impl App for Photos {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "Vista",
                alloc::vec![
                    m::item("Tutte le foto", "images", m::ctrl(K::Char('1'))),
                    m::item("Preferite", "heart", m::ctrl(K::Char('2'))),
                    m::item("Le mie immagini", "image", m::ctrl(K::Char('3'))),
                    m::item("Sfondi", "wallpaper", m::ctrl(K::Char('4'))),
                    m::line(),
                    m::item("Miniature più grandi", "zoom-in", m::ctrl(K::Char('+'))),
                    m::item("Miniature più piccole", "zoom-out", m::ctrl(K::Char('-')))
                ]
            ),
            m::Menu::new(
                "Foto",
                alloc::vec![
                    m::item("Apri", "maximize", m::key(K::Enter)),
                    m::item("Aggiungi alle preferite", "heart", m::key(K::Char('f'))),
                    m::item("Informazioni", "info", m::key(K::Char('i'))),
                    m::line(),
                    m::item("Chiudi la foto", "x", m::key(K::Escape))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        match &self.open {
            Some(o) => self.photos[o.i].name.clone(),
            None => String::from("Foto"),
        }
    }

    fn icon(&self) -> &str {
        "photos"
    }

    fn kind(&self) -> &'static str {
        "photos"
    }

    fn size(&self) -> (i32, i32) {
        (960, 620)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        self.last = area;
        self.scroll = self.scroll.clamp(0, self.max_scroll(area));
        self.draw_sidebar(c, area);
        if self.open.is_some() {
            self.draw_open(c, area);
        } else {
            self.draw_grid(c, area);
        }
        self.draw_note(c, area);
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        match self.hot_at(area, ax, ay) {
            Some(Hot::Album(a)) => self.set_album(a),
            Some(Hot::Size(s)) => self.size = s,
            Some(Hot::Tile(k)) => {
                self.sel = Some(k);
                if let Some(&i) = self.shown().get(k) {
                    let _ = double;
                    self.open_at(i, area);
                }
            }
            Some(Hot::Strip(k)) => {
                if let Some(&i) = self.shown().get(k) {
                    self.open_at(i, area);
                }
            }
            Some(Hot::Btn(b)) => {
                let Some(i) = self.open.as_ref().map(|o| o.i) else { return Action::None };
                match b {
                    Btn::Back => self.open = None,
                    Btn::Fav => self.toggle_fav(i),
                    Btn::Info => self.info = !self.info,
                    Btn::Wall => return self.set_wallpaper(i),
                    Btn::Folder => {
                        let dir = self.photos[i].path.rsplit_once('/').map_or(String::new(), |(d, _)| String::from(d));
                        return Action::OpenFile(dir);
                    }
                }
            }
            None => return Action::None,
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
        let area = self.last;
        if ev.ctrl {
            match ev.key {
                Key::Char(c @ '1'..='4') => self.set_album(c as usize - '1' as usize),
                Key::Char('+' | '=') => self.size = (self.size + 1).min(SIZES.len() - 1),
                Key::Char('-') => self.size = self.size.saturating_sub(1),
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        if let Some(i) = self.open.as_ref().map(|o| o.i) {
            match ev.key {
                Key::Escape | Key::Backspace => self.open = None,
                Key::Left | Key::Up => self.step(-1),
                Key::Right | Key::Down | Key::Char(' ') => self.step(1),
                Key::Home => self.step(-100_000),
                Key::End => self.step(100_000),
                Key::Char('f' | 'F') => self.toggle_fav(i),
                Key::Char('i' | 'I') => self.info = !self.info,
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        let n = self.shown().len();
        if n == 0 {
            return Action::None;
        }
        let (cols, _) = self.layout(area);
        let cols = cols as usize;
        let cur = self.sel;
        let next = |d: i64| -> usize {
            match cur {
                Some(k) => (k as i64 + d).clamp(0, n as i64 - 1) as usize,
                None => 0,
            }
        };
        match ev.key {
            Key::Left => self.sel = Some(next(-1)),
            Key::Right => self.sel = Some(next(1)),
            Key::Up => self.sel = Some(next(-(cols as i64))),
            Key::Down => self.sel = Some(next(cols as i64)),
            Key::Home => self.sel = Some(0),
            Key::End => self.sel = Some(n - 1),
            Key::Enter | Key::Char(' ') => {
                let k = cur.unwrap_or(0);
                if let Some(&i) = self.shown().get(k) {
                    self.open_at(i, area);
                }
                return Action::Redraw;
            }
            Key::Char('f' | 'F') => {
                if let Some(i) = cur.and_then(|k| self.shown().get(k).copied()) {
                    self.toggle_fav(i);
                }
            }
            Key::Escape if cur.is_some() => self.sel = None,
            _ => return Action::None,
        }
        self.reveal(area);
        Action::Redraw
    }

    fn scroll(&mut self, lines: i32) -> bool {
        if self.open.is_some() {
            self.step(lines.signum() as i64);
            return true;
        }
        let old = self.scroll;
        self.scroll = (self.scroll + lines * 50).clamp(0, self.max_scroll(self.last));
        old != self.scroll
    }

    /// Sideways: the next or the previous photo, when one is open.
    fn hscroll(&mut self, cols: i32) -> bool {
        if self.open.is_none() {
            return false;
        }
        let d = self.flick.step(cols, time::uptime_ms());
        self.step(d);
        d != 0
    }

    fn tick(&mut self) -> bool {
        if self.note.as_ref().is_some_and(|(_, t)| time::uptime_ms() - t > 1800) {
            self.note = None;
            return true;
        }
        false
    }

    fn animating(&self) -> bool {
        self.open.as_ref().is_some_and(|o| !o.anim.done()) || (self.more && self.open.is_none())
    }

    fn frame(&mut self) -> bool {
        true
    }

    fn refresh(&mut self) {
        let (album, size) = (self.album, self.size);
        *self = Photos::new();
        self.album = album;
        self.size = size;
    }
}
