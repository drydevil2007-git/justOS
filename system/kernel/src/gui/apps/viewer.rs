//! Anteprima: a picture (PNG, JPEG, GIF, QOI) to look at closely.
//!
//! On the left the pictures of the same folder, small, to go from one to
//! the next. On the right the picture, fitted to the window or zoomed (it
//! moves with the pointer when it is bigger than the window), and above it
//! its name, its size and the buttons: zoom, turn left and right, the
//! details, make it the wallpaper, open its folder.
//!
//! Keys: ← and → (or Pag su, Pag giù) the picture before and after, Inizio
//! and Fine the first and the last; + and - zoom, 0 fits it, 1 shows it at
//! its size; with it zoomed the arrows move it. R turns it right, Maiusc+R
//! left (only on screen: the file stays as it is). I the details.

use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::settings;
use crate::gui::text::{self, Font};
use crate::gui::thumbs;
use crate::gui::ui;
use crate::gui::wm::{self, Action, App};
use crate::time;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const SIDEBAR: i32 = 210;
const HEADER: i32 = 70;
const ROW: i32 = 60;
const MINI: i32 = 46;
const INFO_W: i32 = 240;
/// The zoom steps, in thousandths.
const STEPS: [u32; 11] = [100, 167, 250, 333, 500, 667, 1000, 1500, 2000, 3000, 4000];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    ZoomOut,
    Zoom,
    ZoomIn,
    TurnLeft,
    TurnRight,
    Info,
    Wall,
    Folder,
}

const BUTTONS: [(Btn, &str); 8] = [
    (Btn::ZoomOut, "zoom-out"),
    (Btn::Zoom, ""),
    (Btn::ZoomIn, "zoom-in"),
    (Btn::TurnLeft, "rotate-ccw"),
    (Btn::TurnRight, "rotate-cw"),
    (Btn::Info, "info"),
    (Btn::Wall, "wallpaper"),
    (Btn::Folder, "folder-open"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Item(usize),
    Btn(Btn),
    Prev,
    Next,
    Stage,
}

struct Item {
    path: String,
    name: String,
    bytes: u64,
    modified: u64,
    mini: Option<Canvas>,
}

/// The picture shown, turned, and what was last drawn of it.
struct Shown {
    img: Canvas,
    /// Quarter turns to the right.
    turns: u8,
    /// The part drawn last: (zoom, source rect, size) and its pixels.
    view: Option<((u32, Rect, i32, i32), Canvas)>,
}

pub struct Viewer {
    dir: String,
    items: Vec<Item>,
    cur: usize,
    shown: Option<Shown>,
    /// None: fitted to the window.
    zoom: Option<u32>,
    /// The point of the picture at the stage's centre, in its pixels.
    centre: (i32, i32),
    flick: wm::Flick,
    info: bool,
    scroll: i32,
    hot: Option<Hot>,
    drag: Option<(i32, i32, (i32, i32))>,
    note: Option<(String, u64)>,
    more: bool,
    last: Rect,
}

fn size_text(b: u64) -> String {
    match b {
        0..=1023 => format!("{b} byte"),
        1024..=1_048_575 => format!("{} kB", b / 1024),
        _ => format!("{},{} MB", b / 1_048_576, b % 1_048_576 * 10 / 1_048_576),
    }
}

fn decode(path: &str) -> Option<Canvas> {
    let data = fs::abs(path).and_then(|p| fs::read_file(&p)).ok()?;
    thumbs::decode(&data)
}

/// The picture turned a quarter right.
fn turn_right(img: &Canvas) -> Canvas {
    let (w, h) = (img.w, img.h);
    let mut out = Canvas::new(h, w, 0);
    if img.px.len() < (w * h) as usize || out.px.len() < (w * h) as usize {
        return img.crop(Rect::new(0, 0, w, h));
    }
    for y in 0..h {
        for x in 0..w {
            // (x, y) goes to (h - 1 - y, x).
            out.px[(x * h + (h - 1 - y)) as usize] = img.px[(y * w + x) as usize];
        }
    }
    out
}

/// A square, `side` units, filled with the middle of `img`.
fn square(img: &Canvas, side: i32) -> Canvas {
    let m = img.w.min(img.h);
    img.crop(Rect::new((img.w - m) / 2, (img.h - m) / 2, m, m)).scaled_at(side, side, crate::gui::scale())
}

fn kind_of(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref() {
        Some("png") => "Immagine PNG",
        Some("jpg" | "jpeg") => "Immagine JPEG",
        Some("gif") => "Immagine GIF",
        Some("qoi") => "Immagine QOI",
        _ => "Immagine",
    }
}

impl Viewer {
    pub fn new(path: &str) -> Viewer {
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
        let mut items: Vec<Item> = Vec::new();
        if let Ok(d) = fs::abs(dir) {
            for (e, st) in fs::list_dir(&d).unwrap_or_default() {
                if st.kind == justfs::Kind::File && thumbs::is_picture(&e.name) {
                    items.push(Item {
                        path: format!("{dir}/{}", e.name),
                        name: e.name.clone(),
                        bytes: st.size,
                        modified: st.modified,
                        mini: None,
                    });
                }
            }
        }
        items.sort_by_key(|i| i.name.to_lowercase());
        if !items.iter().any(|i| i.name == file) {
            items.insert(0, Item { path: String::from(path), name: String::from(file), bytes: 0, modified: 0, mini: None });
        }
        let cur = items.iter().position(|i| i.name == file).unwrap_or(0);
        let mut v = Viewer {
            dir: String::from(dir),
            items,
            cur,
            shown: None,
            zoom: None,
            centre: (0, 0),
            flick: wm::Flick::default(),
            info: false,
            scroll: 0,
            hot: None,
            drag: None,
            note: None,
            more: true,
            last: Rect::new(0, 0, 0, 0),
        };
        v.load();
        v
    }

    fn load(&mut self) {
        self.shown = decode(&self.items[self.cur].path).map(|img| Shown { img, turns: 0, view: None });
        self.zoom = None;
        self.drag = None;
        if let Some(s) = &self.shown {
            self.centre = (s.img.w / 2, s.img.h / 2);
        }
    }

    fn go(&mut self, i: usize) {
        if i < self.items.len() && i != self.cur {
            self.cur = i;
            self.load();
            self.reveal();
        }
    }

    fn turn(&mut self, right: bool) {
        let Some(s) = &mut self.shown else { return };
        let times = if right { 1 } else { 3 };
        for _ in 0..times {
            s.img = turn_right(&s.img);
        }
        s.turns = (s.turns + times) % 4;
        s.view = None;
        self.centre = (s.img.w / 2, s.img.h / 2);
    }

    fn say(&mut self, s: &str) {
        self.note = Some((String::from(s), time::uptime_ms()));
    }

    // ---- Where things are ---------------------------------------------

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    fn list_rect(area: Rect) -> Rect {
        Rect::new(area.x + 8, area.y + 44, SIDEBAR - 16, area.h - 52)
    }

    fn row_rect(&self, area: Rect, i: usize) -> Rect {
        let l = Self::list_rect(area);
        Rect::new(l.x, l.y + i as i32 * ROW - self.scroll, l.w, ROW - 4)
    }

    fn btn_rect(area: Rect, i: usize) -> Rect {
        let m = Self::main(area);
        // From the right: folder, wall, info, turns, then zoom.
        let mut x = m.right() - 16;
        for k in (i..BUTTONS.len()).rev() {
            let w = if BUTTONS[k].0 == Btn::Zoom { 62 } else { 36 };
            x -= w;
            if k == i {
                return Rect::new(x, m.y + HEADER + 2, w, 36);
            }
            x -= if matches!(BUTTONS[k].0, Btn::TurnLeft | Btn::Info) { 14 } else { 4 };
        }
        Rect::new(x, m.y + HEADER + 2, 36, 36)
    }

    fn stage(&self, area: Rect) -> Rect {
        let m = Self::main(area);
        let top = m.y + HEADER + 50;
        let right = if self.info { m.right() - 12 - INFO_W - 10 } else { m.right() - 12 };
        Rect::new(m.x + 12, top, right - m.x - 12, m.bottom() - 12 - top)
    }

    fn info_rect(&self, area: Rect) -> Rect {
        let m = Self::main(area);
        let s = self.stage(area);
        Rect::new(m.right() - 12 - INFO_W, s.y, INFO_W, s.h)
    }

    fn arrows(&self, area: Rect) -> (Rect, Rect) {
        let s = self.stage(area);
        let y = s.y + s.h / 2 - 20;
        (Rect::new(s.x + 12, y, 40, 40), Rect::new(s.right() - 12 - 40, y, 40, 40))
    }

    /// The zoom that fits the picture in the stage (never bigger than it is).
    fn fit(&self, stage: Rect) -> u32 {
        let Some(s) = &self.shown else { return 1000 };
        let zw = stage.w as i64 * 1000 / s.img.w.max(1) as i64;
        let zh = stage.h as i64 * 1000 / s.img.h.max(1) as i64;
        zw.min(zh).clamp(10, 1000) as u32
    }

    fn zoom_now(&self, stage: Rect) -> u32 {
        self.zoom.unwrap_or_else(|| self.fit(stage))
    }

    fn zoom_by(&mut self, up: bool) {
        let st = self.stage(self.last);
        let z = self.zoom_now(st);
        let fit = self.fit(st);
        let next = if up {
            STEPS.iter().copied().find(|&s| s > z).unwrap_or(*STEPS.last().unwrap())
        } else {
            STEPS.iter().rev().copied().find(|&s| s < z).unwrap_or(STEPS[0])
        };
        // Passing the fitted size stops there.
        let next = if (z < fit && next > fit) || (z > fit && next < fit) { fit } else { next };
        self.zoom = if next == fit { None } else { Some(next) };
        self.clamp_centre();
    }

    fn zoom_to(&mut self, z: Option<u32>) {
        self.zoom = z;
        if let Some(s) = &self.shown {
            if z.is_none() {
                self.centre = (s.img.w / 2, s.img.h / 2);
            }
        }
        self.clamp_centre();
    }

    /// Whether the picture is bigger than the stage (it moves then).
    fn movable(&self, stage: Rect) -> bool {
        let Some(s) = &self.shown else { return false };
        let z = self.zoom_now(stage) as i64;
        s.img.w as i64 * z / 1000 > stage.w as i64 || s.img.h as i64 * z / 1000 > stage.h as i64
    }

    fn clamp_centre(&mut self) {
        let st = self.stage(self.last);
        let z = self.zoom_now(st).max(1) as i64;
        let Some(s) = &self.shown else { return };
        let (vw, vh) = ((st.w as i64 * 1000 / z) as i32, (st.h as i64 * 1000 / z) as i32);
        let cx = if vw >= s.img.w { s.img.w / 2 } else { self.centre.0.clamp(vw / 2, s.img.w - vw / 2) };
        let cy = if vh >= s.img.h { s.img.h / 2 } else { self.centre.1.clamp(vh / 2, s.img.h - vh / 2) };
        self.centre = (cx, cy);
    }

    fn reveal(&mut self) {
        let h = Self::list_rect(self.last).h;
        let top = self.cur as i32 * ROW;
        if top < self.scroll {
            self.scroll = top;
        } else if top + ROW > self.scroll + h {
            self.scroll = top + ROW - h;
        }
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        let l = Self::list_rect(area);
        if l.contains(ax, ay) {
            let k = ((ay - l.y + self.scroll) / ROW) as usize;
            return (k < self.items.len()).then_some(Hot::Item(k));
        }
        if let Some(i) = (0..BUTTONS.len()).find(|&i| Self::btn_rect(area, i).contains(ax, ay)) {
            return Some(Hot::Btn(BUTTONS[i].0));
        }
        let st = self.stage(area);
        if st.contains(ax, ay) {
            let (p, n) = self.arrows(area);
            if self.items.len() > 1 && self.cur > 0 && p.contains(ax, ay) {
                return Some(Hot::Prev);
            }
            if self.items.len() > 1 && self.cur + 1 < self.items.len() && n.contains(ax, ay) {
                return Some(Hot::Next);
            }
            return Some(Hot::Stage);
        }
        None
    }

    fn set_wallpaper(&mut self) -> Action {
        let path = self.items[self.cur].path.clone();
        settings::update(|s| s.wallpaper = path);
        self.say("È lo sfondo ora");
        Action::Wallpaper
    }

    // ---- Drawing ------------------------------------------------------

    fn draw_sidebar(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let folder = self.dir.rsplit('/').next().unwrap_or("");
        k.caps(c, Font::Caps, area.x + 20, area.y + 26, folder, 2, ui::text_faint());
        text::draw_right(c, Font::Small, area.x + SIDEBAR - 18, area.y + 18, &format!("{}", self.items.len()), ui::text_faint());
        let l = Self::list_rect(area);
        let saved = c.clip();
        c.set_clip(saved.intersect(&l));
        let mut budget = 2;
        self.more = false;
        for i in 0..self.items.len() {
            let r = self.row_rect(area, i);
            if r.bottom() < l.y || r.y > l.bottom() {
                continue;
            }
            if i == self.cur {
                c.fill_round(r, 14, ui::sel());
            } else if self.hot == Some(Hot::Item(i)) {
                c.fill_round(r, 14, ui::hover());
            }
            let t = Rect::new(r.x + 6, r.y + (r.h - MINI) / 2, MINI, MINI);
            let stale = self.items[i].mini.as_ref().is_some_and(|m| m.scale() != c.scale());
            if self.items[i].mini.is_none() || stale {
                if budget > 0 {
                    budget -= 1;
                    let m = match decode(&self.items[i].path) {
                        Some(img) => square(&img, MINI),
                        None => Canvas::new_at(MINI, MINI, 0xFF2A_2838, c.scale()),
                    };
                    self.items[i].mini = Some(m);
                } else {
                    self.more = true;
                }
            }
            match &self.items[i].mini {
                Some(m) => c.blit_round_from(m, 0, 0, t, 9, 0),
                None => c.fill_round(t, 9, ui::pane()),
            }
            let it = &self.items[i];
            let stem = it.name.rsplit_once('.').map_or(it.name.as_str(), |(s, _)| s);
            let on = i == self.cur;
            k.text_fit(
                c,
                if on { Font::Strong } else { Font::Body },
                t.right() + 10,
                r.y + r.h / 2 - 8,
                r.right() - t.right() - 18,
                stem,
                if on { ui::text() } else { ui::text_dim() },
            );
            k.text_fit(
                c,
                Font::Small,
                t.right() + 10,
                r.y + r.h / 2 + 11,
                r.right() - t.right() - 18,
                &size_text(it.bytes),
                ui::text_faint(),
            );
        }
        c.set_clip(saved);
    }

    fn draw_main(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let it = &self.items[self.cur];
        k.text_fit(c, Font::Strong22, m.x + 22, m.y + 30, m.w - 140, &it.name, ui::text());
        let mut sub = String::new();
        if let Some(s) = &self.shown {
            sub.push_str(&format!("{} × {} pixel · ", s.img.w, s.img.h));
        }
        sub.push_str(&size_text(it.bytes));
        if self.items.len() > 1 {
            sub.push_str(&format!(" · {} di {}", self.cur + 1, self.items.len()));
        }
        k.text_fit(c, Font::Small, m.x + 22, m.y + 52, m.w - 140, &sub, ui::text_dim());
        let st = self.stage(area);
        // The buttons.
        let z = self.zoom_now(st);
        for (i, (b, icon)) in BUTTONS.iter().enumerate() {
            let r = Self::btn_rect(area, i);
            let hot = self.hot == Some(Hot::Btn(*b));
            if *b == Btn::Zoom {
                let label = if self.zoom.is_none() { String::from("Adatta") } else { format!("{}%", z / 10) };
                ui::button(c, r, &label, false, hot);
                continue;
            }
            let on = *b == Btn::Info && self.info;
            if on {
                c.fill_round(r, r.h / 2, ui::sel());
                k.icon_mid(c, icon, 16, r.x + r.w / 2, r.y + r.h / 2, ui::text());
            } else {
                ui::icon_button(c, r, icon, hot);
            }
        }
        // The stage.
        c.fill_round(st, 18, 0xFF0E_0E12);
        let Some(s) = &mut self.shown else {
            k.empty(
                c,
                Rect::new(st.x + 30, st.y + st.h / 2 - 90, st.w - 60, 160),
                ui::symbol("image-off"),
                "Immagine non leggibile",
                Some("Il file è rovinato o in un formato che justOS non legge."),
            );
            return;
        };
        let (w, h) = (s.img.w, s.img.h);
        let dw = (w as i64 * z as i64 / 1000) as i32;
        let dh = (h as i64 * z as i64 / 1000) as i32;
        // The part of the picture in view, in its pixels.
        let vw = ((st.w as i64 * 1000 / z.max(1) as i64) as i32).min(w);
        let vh = ((st.h as i64 * 1000 / z.max(1) as i64) as i32).min(h);
        let sx = (self.centre.0 - vw / 2).clamp(0, (w - vw).max(0));
        let sy = (self.centre.1 - vh / 2).clamp(0, (h - vh).max(0));
        let src = Rect::new(sx, sy, vw, vh);
        let (ow, oh) = (dw.min(st.w).max(1), dh.min(st.h).max(1));
        let key = (z, src, ow, oh);
        let fresh = s.view.as_ref().is_some_and(|(k, v)| *k == key && v.scale() == c.scale());
        if !fresh {
            let part = if src == Rect::new(0, 0, w, h) {
                s.img.scaled_at(ow, oh, c.scale())
            } else {
                s.img.crop(src).scaled_at(ow, oh, c.scale())
            };
            s.view = Some((key, part));
        }
        if let Some((_, v)) = &s.view {
            let r = Rect::new(st.x + (st.w - ow) / 2, st.y + (st.h - oh) / 2, ow, oh);
            let rad = if dw <= st.w && dh <= st.h { 10 } else { 0 };
            let saved = c.clip();
            c.set_clip(saved.intersect(&st));
            c.blit_round_from(v, 0, 0, r, rad, 0);
            c.set_clip(saved);
        }
        // Before and after.
        if self.items.len() > 1 {
            let (p, n) = self.arrows(area);
            for (r, icon, on, hot) in
                [(p, "chevron-left", self.cur > 0, Hot::Prev), (n, "chevron-right", self.cur + 1 < self.items.len(), Hot::Next)]
            {
                if !on || !matches!(self.hot, Some(Hot::Prev | Hot::Next | Hot::Stage)) {
                    continue;
                }
                c.fill_round(r, r.h / 2, if self.hot == Some(hot) { 0xCC3A_3A42 } else { 0x992A_2A30 });
                k.icon_mid(c, icon, 18, r.x + r.w / 2, r.y + r.h / 2, ui::WHITE);
            }
        }
        // A note.
        if let Some((t, at)) = &self.note {
            if time::uptime_ms() - at < 1800 {
                let w = text::width(Font::Strong, t) + 36;
                let r = Rect::new(st.x + (st.w - w) / 2, st.bottom() - 56, w, 38);
                ui::panel(c, r, 19);
                text::draw_centered(c, Font::Strong, r.x + r.w / 2, r.y + 10, t, ui::text());
            }
        }
        if self.info {
            self.draw_info(c, area);
        }
    }

    fn draw_info(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let r = self.info_rect(area);
        ui::well_pane(c, r, 18);
        let it = &self.items[self.cur];
        let mut rows: Vec<(&str, String)> = Vec::new();
        rows.push(("Nome", it.name.clone()));
        rows.push(("Tipo", String::from(kind_of(&it.name))));
        if let Some(s) = &self.shown {
            let (w, h) = if s.turns % 2 == 1 { (s.img.h, s.img.w) } else { (s.img.w, s.img.h) };
            rows.push(("Dimensioni", format!("{w} × {h} pixel")));
            if s.turns != 0 {
                rows.push(("Sullo schermo", format!("girata di {}°", s.turns as u32 * 90)));
            }
        }
        rows.push(("Peso", size_text(it.bytes)));
        if it.modified != 0 {
            let d = time::from_epoch(time::local(it.modified));
            rows.push(("Modificata", format!("{}/{}/{} {:02}:{:02}", d.day, d.month, d.year, d.hour, d.min)));
        }
        rows.push(("Cartella", self.dir.clone()));
        let mut y = r.y + 22;
        for (label, value) in rows {
            k.caps(c, Font::Caps, r.x + 18, y, label, 2, ui::text_faint());
            k.text_fit(c, Font::Body, r.x + 18, y + 22, r.w - 36, &value, ui::text());
            y += 54;
            if y > r.bottom() - 30 {
                break;
            }
        }
    }
}

impl App for Viewer {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "Vista",
                alloc::vec![
                    m::item("Adatta alla finestra", "scan", m::key(K::Char('0'))),
                    m::item("Dimensioni reali", "maximize", m::key(K::Char('1'))),
                    m::item("Ingrandisci", "zoom-in", m::key(K::Char('+'))),
                    m::item("Riduci", "zoom-out", m::key(K::Char('-'))),
                    m::line(),
                    m::item("Ruota a destra", "rotate-cw", m::key(K::Char('r'))),
                    m::item(
                        "Ruota a sinistra",
                        "rotate-ccw",
                        crate::dev::input::KeyEvent { key: K::Char('R'), ctrl: false, alt: false, shift: true }
                    ),
                    m::line(),
                    m::item("Informazioni", "info", m::key(K::Char('i')))
                ]
            ),
            m::Menu::new(
                "Vai",
                alloc::vec![
                    m::item("Immagine precedente", "chevron-left", m::key(K::Left)),
                    m::item("Immagine successiva", "chevron-right", m::key(K::Right)),
                    m::line(),
                    m::item("Prima", "chevrons-left", m::key(K::Home)),
                    m::item("Ultima", "chevrons-right", m::key(K::End))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        self.items[self.cur].name.clone()
    }

    fn icon(&self) -> &str {
        "image-viewer"
    }

    fn kind(&self) -> &'static str {
        "viewer"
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

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        let first = self.last.w == 0;
        self.last = area;
        if first {
            self.reveal();
        }
        let max = (self.items.len() as i32 * ROW - Self::list_rect(area).h).max(0);
        self.scroll = self.scroll.clamp(0, max);
        self.clamp_centre();
        self.draw_sidebar(c, area);
        self.draw_main(c, area);
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        match self.hot_at(area, ax, ay) {
            Some(Hot::Item(i)) => self.go(i),
            Some(Hot::Prev) => self.go(self.cur.saturating_sub(1)),
            Some(Hot::Next) => self.go(self.cur + 1),
            Some(Hot::Btn(b)) => match b {
                Btn::ZoomOut => self.zoom_by(false),
                Btn::ZoomIn => self.zoom_by(true),
                Btn::Zoom => {
                    let z = if self.zoom.is_none() { Some(1000) } else { None };
                    self.zoom_to(z);
                }
                Btn::TurnLeft => self.turn(false),
                Btn::TurnRight => self.turn(true),
                Btn::Info => self.info = !self.info,
                Btn::Wall => return self.set_wallpaper(),
                Btn::Folder => return Action::OpenFile(self.dir.clone()),
            },
            Some(Hot::Stage) => {
                let st = self.stage(area);
                if double {
                    // A double click goes between fitted and its size.
                    let z = if self.zoom.is_none() { Some(1000) } else { None };
                    self.zoom_to(z);
                } else if self.movable(st) {
                    self.drag = Some((ax, ay, self.centre));
                }
            }
            None => return Action::None,
        }
        Action::Redraw
    }

    fn drag(&mut self, x: i32, y: i32, area: Rect) -> bool {
        let Some((x0, y0, (cx, cy))) = self.drag else { return false };
        let z = self.zoom_now(self.stage(area)).max(1) as i64;
        let dx = ((area.x + x - x0) as i64 * 1000 / z) as i32;
        let dy = ((area.y + y - y0) as i64 * 1000 / z) as i32;
        self.centre = (cx - dx, cy - dy);
        self.clamp_centre();
        true
    }

    fn release(&mut self, _area: Rect) -> Action {
        self.drag = None;
        Action::None
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let h = at.and_then(|(x, y)| self.hot_at(area, area.x + x, area.y + y));
        let changed = h != self.hot;
        self.hot = h;
        changed
    }

    /// Over the pictures the list moves; over the picture it zooms.
    fn scroll(&mut self, lines: i32) -> bool {
        if matches!(self.hot, Some(Hot::Item(_))) || self.hot.is_none() {
            let old = self.scroll;
            let max = (self.items.len() as i32 * ROW - Self::list_rect(self.last).h).max(0);
            self.scroll = (self.scroll + lines * ROW).clamp(0, max);
            return old != self.scroll;
        }
        if self.shown.is_none() || lines == 0 {
            return false;
        }
        self.zoom_by(lines < 0);
        true
    }

    /// Sideways: a picture larger than the stage moves; otherwise the
    /// next or the previous one.
    fn hscroll(&mut self, cols: i32) -> bool {
        let st = self.stage(self.last);
        if self.movable(st) {
            let old = self.centre;
            self.centre.0 += cols * (60 * 1000 / self.zoom_now(st).max(1) as i32);
            self.clamp_centre();
            return old != self.centre;
        }
        match self.flick.step(cols, time::uptime_ms()) {
            0 => return false,
            d if d < 0 => self.go(self.cur.saturating_sub(1)),
            _ => self.go(self.cur + 1),
        }
        self.clamp_centre();
        true
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        let st = self.stage(self.last);
        let moving = self.movable(st);
        let step = 60 * 1000 / self.zoom_now(st).max(1) as i32;
        match ev.key {
            Key::Left if moving => self.centre.0 -= step,
            Key::Right if moving => self.centre.0 += step,
            Key::Up if moving => self.centre.1 -= step,
            Key::Down if moving => self.centre.1 += step,
            Key::Left | Key::Up | Key::PageUp | Key::Backspace => self.go(self.cur.saturating_sub(1)),
            Key::Right | Key::Down | Key::PageDown | Key::Char(' ') => self.go(self.cur + 1),
            Key::Home => self.go(0),
            Key::End => self.go(self.items.len() - 1),
            Key::Char('+' | '=') => self.zoom_by(true),
            Key::Char('-') => self.zoom_by(false),
            Key::Char('0') => self.zoom_to(None),
            Key::Char('1') => self.zoom_to(Some(1000)),
            Key::Char('r') => self.turn(true),
            Key::Char('R') => self.turn(false),
            Key::Char('i' | 'I') => self.info = !self.info,
            Key::Escape if self.zoom.is_some() => self.zoom_to(None),
            Key::Escape if self.info => self.info = false,
            _ => return Action::None,
        }
        self.clamp_centre();
        Action::Redraw
    }

    fn tick(&mut self) -> bool {
        // The note goes away.
        if let Some((_, at)) = &self.note {
            if time::uptime_ms() - at >= 1800 {
                self.note = None;
                return true;
            }
        }
        false
    }

    fn animating(&self) -> bool {
        self.more
    }

    fn frame(&mut self) -> bool {
        true
    }
}
