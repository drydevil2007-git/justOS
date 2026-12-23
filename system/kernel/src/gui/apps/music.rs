//! Musica: plays the MP3, FLAC and WAV files in `sys:/home/Musica` (and the
//! system's sounds). Titles, artists and lengths come from the files, read
//! in the background when the window opens.
//!
//! On the left the library: all the songs, yours, the system's sounds and
//! the favourites, each with how many. On the right the songs, with a
//! search, buttons to play them all or at random, and each one's length;
//! under them the player: the song, shuffle, previous, play, next, repeat,
//! a bar to move through the song and the volume.
//!
//! - Spazio plays and pauses, Su and Giù choose a song, Invio plays it.
//! - Sinistra and Destra go ten seconds back and on, Ctrl+Sinistra and
//!   Ctrl+Destra the song before and after.
//! - Ctrl+F searches, Ctrl+Su and Ctrl+Giù the volume, S shuffle, R
//!   repeat, L a favourite.

use crate::dev::audio;
use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui;
use crate::gui::wm::{self, Action, App, Live, Media};
use crate::player;
use crate::sync::Mutex;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

const SIDEBAR: i32 = 230;
const HEADER: i32 = 70;
const ROW: i32 = 50;
const PLAYER: i32 = 112;
const LIB_H: i32 = 42;
const LIB_STEP: i32 = 45;
const FAVS: &str = "sys:/home/.cache/music-favorites";
const MINE: &str = "La mia musica";
const SYSTEM: &str = "Suoni di justOS";
const LIBRARY: [(&str, &str, u32); 4] = [
    ("Tutti i brani", "list-music", ui::tint::PINK),
    (MINE, "music", ui::tint::PURPLE),
    (SYSTEM, "audio-lines", ui::tint::GREY),
    ("Preferiti", "heart", ui::tint::RED),
];

struct Song {
    path: String,
    title: String,
    /// Under the title: who plays it and the album, or where it comes from.
    album: String,
    /// The part of the library it is in ([`MINE`], [`SYSTEM`]).
    group: &'static str,
    /// Length in seconds (0: not known yet).
    secs: u64,
    favorite: bool,
}

/// The song loaded.
struct Loaded {
    /// Which of [`Music::songs`].
    song: usize,
    rate: u32,
    /// In frames.
    len: u64,
    /// None while it is paused (or there is no sound output).
    play: Option<player::Song>,
}

/// What the files say, as it is read: which song, and its length and tags.
type Found = Mutex<Vec<(String, justaudio::Info)>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    PlayAll,
    Shuffle,
    Prev,
    Play,
    Next,
    Repeat,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Lib(usize),
    Row(usize),
    Heart(usize),
    Btn(Btn),
    Search,
    Seek,
    Volume,
    /// The player's shuffle toggle (the header's Casuale plays at random).
    ShuffleToggle,
}

pub struct Music {
    songs: Vec<Song>,
    lib: usize,
    search: String,
    searching: bool,
    /// The song chosen in the list (by the keyboard or a click).
    sel: Option<usize>,
    current: Option<Loaded>,
    /// Where a paused song stopped (frames).
    paused_at: Option<u64>,
    scroll: i32,
    hot: Option<Hot>,
    /// Dragging the song's bar (where, 0..1000: it seeks on release) or the
    /// volume.
    seeking: Option<u32>,
    volume_drag: bool,
    note: String,
    last_shown: u64,
    shuffle: bool,
    repeat: bool,
    /// For the random order (no allocation of a generator).
    seed: u64,
    last: Rect,
    found: Arc<Found>,
}

fn mmss(s: u64) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

/// "una_canzone-bella" -> "Una canzone bella".
fn pretty(stem: &str) -> String {
    let s: String = stem.chars().map(|c| if c == '_' || c == '-' { ' ' } else { c }).collect();
    let mut ch = s.chars();
    ch.next().map(|f| f.to_uppercase().chain(ch).collect()).unwrap_or_default()
}

impl Song {
    /// The title from the file's name, until the file is read.
    fn new(path: String, group: &'static str, favorite: bool) -> Song {
        let name = path.rsplit('/').next().unwrap_or(&path);
        let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
        Song { title: pretty(stem), album: String::from(group), group, secs: 0, favorite, path }
    }

    fn learn(&mut self, info: &justaudio::Info) {
        self.secs = info.seconds();
        if let Some(t) = &info.tags.title {
            self.title = t.clone();
        }
        match (&info.tags.artist, &info.tags.album) {
            (Some(a), Some(b)) => self.album = format!("{a} · {b}"),
            (Some(a), None) | (None, Some(a)) => self.album = a.clone(),
            _ => {}
        }
    }
}

/// Reads the files' titles and lengths, until the window goes.
fn read_all(paths: Vec<String>, found: Weak<Found>) {
    for path in paths {
        let info = player::info(&path);
        let Some(found) = found.upgrade() else { return };
        if let Some(info) = info {
            found.lock().push((path, info));
        }
    }
    crate::dev::input::wake_gui_soon();
}

fn minutes(secs: u64) -> String {
    match secs.div_ceil(60) {
        1 => String::from("1 minuto"),
        m if m >= 120 => format!("{} ore e {} minuti", m / 60, m % 60),
        m => format!("{m} minuti"),
    }
}

impl Music {
    pub fn new() -> Music {
        let favs: Vec<String> = fs::abs(FAVS)
            .and_then(|p| fs::read_file(&p))
            .map(|b| String::from_utf8_lossy(&b).lines().filter(|l| !l.is_empty()).map(String::from).collect())
            .unwrap_or_default();
        let mut songs = Vec::new();
        let mut add = |dir: &str, group: &'static str| {
            let Ok(d) = fs::abs(dir) else { return };
            let mut list = fs::list_dir(&d).unwrap_or_default();
            list.sort_by_key(|a| a.0.name.to_lowercase());
            for (e, _) in list {
                if !player::playable(&e.name) {
                    continue;
                }
                let path = format!("{dir}/{}", e.name);
                let favorite = favs.contains(&path);
                songs.push(Song::new(path, group, favorite));
            }
        };
        add("sys:/home/Musica", MINE);
        add("sys:/system/sounds", SYSTEM);
        let found = Arc::new(Found::new(Vec::new()));
        let (paths, to) = (songs.iter().map(|s| s.path.clone()).collect(), Arc::downgrade(&found));
        crate::task::spawn("music-info", move || read_all(paths, to));
        Music {
            songs,
            lib: 0,
            search: String::new(),
            searching: false,
            sel: None,
            current: None,
            paused_at: None,
            scroll: 0,
            hot: None,
            seeking: None,
            volume_drag: false,
            note: String::new(),
            last_shown: u64::MAX,
            shuffle: false,
            repeat: false,
            seed: crate::time::uptime_ms() | 1,
            last: Rect::new(0, 0, 940, 600),
            found,
        }
    }

    pub fn with_file(path: &str) -> Music {
        let mut m = Music::new();
        let i = match m.songs.iter().position(|s| s.path == path) {
            Some(i) => i,
            None => {
                m.songs.insert(0, Song::new(String::from(path), "", false));
                0
            }
        };
        m.play(i, 0);
        m
    }

    fn write_favs(&self) {
        let mut out = String::new();
        for s in self.songs.iter().filter(|s| s.favorite) {
            out.push_str(&s.path);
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

    fn in_lib(&self, lib: usize, s: &Song) -> bool {
        match lib {
            1 => s.group == MINE,
            2 => s.group == SYSTEM,
            3 => s.favorite,
            _ => true,
        }
    }

    /// The songs shown: the library's, those the search lets through.
    fn shown(&self) -> Vec<usize> {
        let q = self.search.trim().to_lowercase();
        (0..self.songs.len())
            .filter(|&i| {
                self.in_lib(self.lib, &self.songs[i])
                    && (q.is_empty() || self.songs[i].title.to_lowercase().contains(&q) || self.songs[i].album.to_lowercase().contains(&q))
            })
            .collect()
    }

    // ---- Playing ------------------------------------------------------

    /// Plays a song from a frame (the file is opened again at each start:
    /// it takes a moment, wherever the frame is).
    fn play(&mut self, i: usize, from: u64) {
        let Some(song) = self.songs.get_mut(i) else { return };
        // What was playing stops, even if this one cannot be played.
        self.current = None;
        self.paused_at = None;
        let sound = match player::open(&song.path) {
            Ok(s) => s,
            Err(e) => {
                self.note = e;
                return;
            }
        };
        song.learn(sound.info());
        let (rate, len) = (sound.info().rate, sound.info().frames);
        let play = player::play(sound, from);
        if play.is_some() {
            self.note.clear();
        } else {
            self.paused_at = Some(from);
            self.note = String::from("Nessuna scheda audio: collegane una per ascoltare");
        }
        self.current = Some(Loaded { song: i, rate, len, play });
    }

    /// (position, length) in frames, whether it plays, and the rate.
    fn state(&self) -> Option<(u64, u64, bool, u32)> {
        let c = self.current.as_ref()?;
        Some(match (&c.play, self.paused_at) {
            (Some(p), None) if p.playing() => (p.position().min(c.len), c.len, true, c.rate),
            // The end, wherever the file said it would be.
            (Some(_), None) => (c.len, c.len, false, c.rate),
            (_, at) => (at.unwrap_or(0).min(c.len), c.len, false, c.rate),
        })
    }

    /// Which song is loaded.
    fn loaded(&self) -> Option<usize> {
        self.current.as_ref().map(|c| c.song)
    }

    fn playing(&self) -> bool {
        self.state().is_some_and(|s| s.2)
    }

    fn toggle(&mut self) {
        match self.state() {
            Some((pos, _, true, _)) => {
                self.paused_at = Some(pos);
                if let Some(c) = &mut self.current {
                    c.play = None;
                }
            }
            Some((pos, len, false, _)) => {
                let i = self.loaded().unwrap_or(0);
                self.play(i, if pos >= len { 0 } else { pos });
            }
            None => {
                let first = self.sel.and_then(|k| self.shown().get(k).copied()).or_else(|| self.shown().first().copied());
                if let Some(i) = first {
                    self.play(i, 0);
                }
            }
        }
    }

    /// The song `by` places on (in the list shown, or the whole library if
    /// the song playing is not in it).
    fn skip(&mut self, by: i32) {
        let mut order = self.shown();
        let i = self.loaded().unwrap_or(0);
        if !order.contains(&i) {
            order = (0..self.songs.len()).collect();
        }
        let n = order.len() as i32;
        if n == 0 {
            return;
        }
        let at = order.iter().position(|&j| j == i).unwrap_or(0) as i32;
        // Back to the start of the song first, as players do.
        if by < 0 {
            if let Some((pos, _, _, rate)) = self.state() {
                if pos > rate as u64 * 3 {
                    self.play(i, 0);
                    return;
                }
            }
        }
        if by > 0 && self.shuffle && n > 1 {
            // xorshift: a different song, any of the others.
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 7;
            self.seed ^= self.seed << 17;
            let step = 1 + (self.seed % (n as u64 - 1)) as i32;
            self.play(order[(at + step).rem_euclid(n) as usize], 0);
            return;
        }
        self.play(order[(at + by).rem_euclid(n) as usize], 0);
    }

    /// To `v` (0..1000) of the song.
    fn seek(&mut self, v: u32) {
        let Some((_, len, playing, _)) = self.state() else { return };
        let at = len * v.min(1000) as u64 / 1000;
        let i = self.loaded().unwrap_or(0);
        if playing {
            self.play(i, at);
        } else {
            self.paused_at = Some(at);
        }
    }

    fn seek_by(&mut self, secs: i64) {
        let Some((pos, len, _, rate)) = self.state() else { return };
        let at = (pos as i64 + secs * rate as i64).clamp(0, len as i64) as u64;
        self.seek((at * 1000 / len.max(1)) as u32);
    }

    fn toggle_fav(&mut self, i: usize) {
        self.songs[i].favorite = !self.songs[i].favorite;
        self.write_favs();
    }

    fn set_volume(&mut self, v: i32) {
        crate::gui::change_volume(v.clamp(0, 100) as u32);
    }

    // ---- Where things are ---------------------------------------------

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    fn lib_rect(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 12, area.y + 48 + i as i32 * LIB_STEP, SIDEBAR - 24, LIB_H)
    }

    fn btn(area: Rect, b: Btn) -> Rect {
        let m = Self::main(area);
        let p = Self::player(area);
        // The controls a bit right of the middle: the song's name has room.
        let cx = p.x + p.w * 57 / 100;
        let y = p.y + 16;
        match b {
            Btn::PlayAll => Rect::new(m.right() - 18 - 236, m.y + 18, 120, 36),
            Btn::Shuffle => Rect::new(m.right() - 18 - 110, m.y + 18, 110, 36),
            Btn::Prev => Rect::new(cx - 72, y + 4, 40, 40),
            Btn::Play => Rect::new(cx - 24, y, 48, 48),
            Btn::Next => Rect::new(cx + 32, y + 4, 40, 40),
            Btn::Repeat => Rect::new(cx + 84, y + 6, 36, 36),
        }
    }

    /// The shuffle toggle in the player (the header's button plays at
    /// random).
    fn shuffle_toggle(area: Rect) -> Rect {
        let p = Self::player(area);
        Rect::new(p.x + p.w * 57 / 100 - 120, p.y + 22, 36, 36)
    }

    fn search_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 16, m.y + HEADER, (m.w - 32).min(320), 36)
    }

    fn list(area: Rect) -> Rect {
        let m = Self::main(area);
        let top = m.y + HEADER + 48;
        Rect::new(m.x + 12, top, m.w - 24, Self::player(area).y - 10 - top)
    }

    fn player(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 12, m.bottom() - 12 - PLAYER, m.w - 24, PLAYER)
    }

    fn seek_rect(area: Rect) -> Rect {
        let p = Self::player(area);
        let w = (p.w - 380).clamp(200, 420);
        Rect::new(p.x + p.w * 57 / 100 - w / 2, p.y + 84, w, 12)
    }

    fn volume_rect(area: Rect) -> Rect {
        let p = Self::player(area);
        Rect::new(p.right() - 22 - 110, p.y + 36, 110, 16)
    }

    fn heart_rect(row: Rect) -> Rect {
        Rect::new(row.right() - 96, row.y + (row.h - 32) / 2, 32, 32)
    }

    fn row_rect(&self, area: Rect, k: usize) -> Rect {
        let lr = Self::list(area);
        Rect::new(lr.x, lr.y + k as i32 * ROW - self.scroll, lr.w, ROW - 2)
    }

    fn max_scroll(&self, area: Rect) -> i32 {
        (self.shown().len() as i32 * ROW - Self::list(area).h).max(0)
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if let Some(i) = (0..LIBRARY.len()).find(|&i| Self::lib_rect(area, i).contains(ax, ay)) {
            return Some(Hot::Lib(i));
        }
        let btns = alloc::vec![Btn::PlayAll, Btn::Shuffle, Btn::Prev, Btn::Play, Btn::Next, Btn::Repeat];
        if let Some(b) = btns.into_iter().find(|&b| Self::btn(area, b).contains(ax, ay)) {
            return Some(Hot::Btn(b));
        }
        if Self::shuffle_toggle(area).contains(ax, ay) {
            return Some(Hot::ShuffleToggle);
        }
        if Self::search_rect(area).contains(ax, ay) {
            return Some(Hot::Search);
        }
        if Self::seek_rect(area).grow(8).contains(ax, ay) && self.current.is_some() {
            return Some(Hot::Seek);
        }
        if Self::volume_rect(area).grow(8).contains(ax, ay) {
            return Some(Hot::Volume);
        }
        let lr = Self::list(area);
        if !lr.contains(ax, ay) {
            return None;
        }
        let k = ((ay - lr.y + self.scroll) / ROW) as usize;
        let shown = self.shown();
        let &i = shown.get(k)?;
        if Self::heart_rect(self.row_rect(area, k)).contains(ax, ay) {
            return Some(Hot::Heart(i));
        }
        Some(Hot::Row(k))
    }

    /// Keeps the chosen row in view.
    fn reveal(&mut self, area: Rect) {
        let Some(k) = self.sel else { return };
        let lr = Self::list(area);
        let top = k as i32 * ROW;
        if top < self.scroll {
            self.scroll = top;
        } else if top + ROW > self.scroll + lr.h {
            self.scroll = top + ROW - lr.h;
        }
        self.scroll = self.scroll.clamp(0, self.max_scroll(area));
    }

    // ---- Drawing ------------------------------------------------------

    fn draw_sidebar(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        k.caps(c, Font::Caps, area.x + 26, area.y + 18, "Libreria", 2, ui::text_faint());
        for (i, (name, icon, tint)) in LIBRARY.iter().enumerate() {
            let r = Self::lib_rect(area, i);
            let on = self.lib == i;
            let radii = justkit::group_corners(i, LIBRARY.len(), Some(self.lib), 20, 6, false);
            k.segment(c, r, radii, "", None, on, self.hot == Some(Hot::Lib(i)), false, false);
            let ink = if on { ui::text() } else { ui::text_dim() };
            ui::nav_badge(c, r, icon, *tint);
            k.text_fit(c, if on { Font::Strong } else { Font::Body }, r.x + ui::NAV_TEXT, r.y + r.h / 2, r.w - 84, name, ink);
            let n = self.songs.iter().filter(|s| self.in_lib(i, s)).count();
            text::draw_right(
                c,
                Font::Small,
                r.right() - 14,
                r.y + r.h / 2 - 8,
                &format!("{n}"),
                if on { ui::text_dim() } else { ui::text_faint() },
            );
        }
        // What plays, small, at the bottom.
        if let Some(i) = self.loaded() {
            let s = &self.songs[i];
            let y = area.bottom() - 70;
            c.fill(Rect::new(area.x + 20, y - 12, SIDEBAR - 40, 1), ui::line());
            k.caps(c, Font::Caps, area.x + 22, y + 6, if self.playing() { "In riproduzione" } else { "In pausa" }, 2, ui::text_faint());
            k.text_fit(c, Font::Strong, area.x + 22, y + 28, SIDEBAR - 44, &s.title, ui::text());
            k.text_fit(c, Font::Small, area.x + 22, y + 47, SIDEBAR - 44, &s.album, ui::text_dim());
        }
    }

    fn draw_header(&self, c: &mut Canvas, area: Rect, focused: bool) {
        let k = ui::kit();
        let m = Self::main(area);
        let shown = self.shown();
        let all = Self::btn(area, Btn::PlayAll);
        k.text_fit(c, Font::Strong22, m.x + 22, m.y + 30, all.x - 16 - (m.x + 22), LIBRARY[self.lib].0, ui::text());
        let secs: u64 = shown.iter().map(|&i| self.songs[i].secs).sum();
        let count = format!("{} {} · {}", shown.len(), justlang::tr(if shown.len() == 1 { "brano" } else { "brani" }), minutes(secs));
        k.text_mid(c, Font::Small, m.x + 22, m.y + 52, &count, ui::text_dim());
        let hot = |b: Btn| self.hot == Some(Hot::Btn(b));
        ui::button(c, all, "Riproduci", true, hot(Btn::PlayAll));
        ui::button(c, Self::btn(area, Btn::Shuffle), "Casuale", false, hot(Btn::Shuffle));
        ui::search_field(c, Self::search_rect(area), &self.search, "Cerca un brano", self.searching && focused);
    }

    fn draw_list(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let lr = Self::list(area);
        let shown = self.shown();
        if shown.is_empty() {
            let (title, body) = if !self.search.trim().is_empty() {
                ("Nessun brano", format!("Nessun brano contiene «{}».", self.search.trim()))
            } else if self.lib == 3 {
                ("Nessun preferito", String::from("Premi il cuore accanto a un brano (o L)."))
            } else {
                ("Nessun brano", String::from("Metti i tuoi MP3, FLAC o WAV nella cartella Musica."))
            };
            k.empty(c, Rect::new(lr.x + 30, lr.y + lr.h / 2 - 90, lr.w - 60, 170), ui::symbol(LIBRARY[self.lib].1), title, Some(&body));
            return;
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&lr));
        let cur = self.loaded();
        let playing = self.playing();
        let beat = (crate::time::uptime_ms() / 180) as usize;
        for (n, &i) in shown.iter().enumerate() {
            let r = self.row_rect(area, n);
            if r.bottom() < lr.y || r.y > lr.bottom() {
                continue;
            }
            let s = &self.songs[i];
            let now = cur == Some(i);
            if self.sel == Some(n) || now {
                c.fill_round(r, 14, ui::sel());
            } else if matches!(self.hot, Some(Hot::Row(k)) if k == n) || self.hot == Some(Hot::Heart(i)) {
                c.fill_round(r, 14, ui::hover());
            }
            let mid = r.y + r.h / 2;
            if now && playing {
                // Three bars, as a level meter.
                for (k_, base) in [10, 16, 7].iter().enumerate() {
                    let h = 4 + (base + (beat + k_ * 3) * 7) % 14;
                    c.fill_round(Rect::new(r.x + 16 + k_ as i32 * 6, mid + 8 - h as i32, 4, h as i32), 2, ui::text());
                }
            } else if now {
                k.icon_mid(c, "pause", 14, r.x + 24, mid, ui::text());
            } else {
                k.text_center(c, Font::Body, r.x + 24, mid, &format!("{}", n + 1), ui::text_faint());
            }
            k.text_fit(c, Font::Strong, r.x + 56, mid - 9, r.w - 200, &s.title, ui::text());
            k.text_fit(c, Font::Small, r.x + 56, mid + 10, r.w - 200, &s.album, ui::text_dim());
            let h = Self::heart_rect(r);
            if s.favorite || self.hot == Some(Hot::Heart(i)) || matches!(self.hot, Some(Hot::Row(k)) if k == n) {
                if self.hot == Some(Hot::Heart(i)) {
                    c.fill_circle(h.x + h.w / 2, h.y + h.h / 2, 16, ui::hover());
                }
                let col = if s.favorite { ui::RED } else { ui::text_faint() };
                k.icon_mid(c, "heart", 16, h.x + h.w / 2, h.y + h.h / 2, col);
            }
            text::draw_right(c, Font::Body, r.right() - 18, mid - 9, &mmss(s.secs), ui::text_dim());
        }
        c.set_clip(saved);
    }

    fn draw_player(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let p = Self::player(area);
        ui::well_pane(c, p, 20);
        let art = Rect::new(p.x + 16, p.y + 16, 80, 80);
        c.fill_round_grad(art, 14, 0xFFFF_5E7E, 0xFFB0_2BD9);
        k.icon_mid(c, "music", 34, art.x + art.w / 2, art.y + art.h / 2, ui::WHITE);
        let state = self.state();
        let cur = self.loaded();
        let tw = Self::shuffle_toggle(area).x - 12 - (art.right() + 14);
        match cur {
            Some(i) => {
                let s = &self.songs[i];
                k.text_fit(c, Font::Strong, art.right() + 14, p.y + 36, tw, &s.title, ui::text());
                k.text_fit(c, Font::Small, art.right() + 14, p.y + 56, tw, &s.album, ui::text_dim());
            }
            None => {
                k.text_fit(c, Font::Body, art.right() + 14, p.y + 46, tw, "Scegli un brano", ui::text_dim());
            }
        }
        let hot = |b: Btn| self.hot == Some(Hot::Btn(b));
        let toggle = |c: &mut Canvas, r: Rect, icon: &str, on: bool, hover: bool| {
            if on {
                c.fill_round(r, r.h / 2, ui::sel());
            } else if hover {
                c.fill_round(r, r.h / 2, ui::hover());
            }
            k.icon_mid(c, icon, 16, r.x + r.w / 2, r.y + r.h / 2, if on { ui::text() } else { ui::text_dim() });
        };
        toggle(c, Self::shuffle_toggle(area), "shuffle", self.shuffle, self.hot == Some(Hot::ShuffleToggle));
        ui::icon_button(c, Self::btn(area, Btn::Prev), "skip-back", hot(Btn::Prev));
        let play = Self::btn(area, Btn::Play);
        let playing = state.is_some_and(|s| s.2);
        c.fill_circle(
            play.x + play.w / 2,
            play.y + play.h / 2,
            play.w / 2,
            if hot(Btn::Play) {
                if ui::is_light() {
                    0xFF3A_3A3C
                } else {
                    0xFFE6_E6EA
                }
            } else {
                ui::accent()
            },
        );
        k.icon_mid(c, if playing { "pause" } else { "play" }, 22, play.x + play.w / 2, play.y + play.h / 2, ui::ink());
        ui::icon_button(c, Self::btn(area, Btn::Next), "skip-forward", hot(Btn::Next));
        toggle(c, Self::btn(area, Btn::Repeat), "repeat", self.repeat, hot(Btn::Repeat));
        // The song's bar: where the pointer holds it, while it is dragged.
        let sr = Self::seek_rect(area);
        let (pos, len, rate) = state.map_or((0, 1, 1), |s| (s.0, s.1.max(1), s.3.max(1) as u64));
        let v = self.seeking.unwrap_or((pos * 1000 / len) as u32);
        if self.note.is_empty() {
            ui::slider(c, sr, v);
        } else {
            // Why it does not play, in the bar's place.
            let x = art.right() + 14;
            k.text_fit(c, Font::Small, x, p.y + 90, p.right() - 22 - x, &self.note, ui::WARNING);
        }
        if state.is_some() && self.note.is_empty() {
            let at = len * v as u64 / 1000;
            text::draw_right(c, Font::Small, sr.x - 12, sr.y - 3, &mmss(at / rate), ui::text_dim());
            text::draw(c, Font::Small, sr.right() + 12, sr.y - 3, &format!("-{}", mmss((len - at.min(len)) / rate)), ui::text_dim());
        }
        // The volume.
        let vr = Self::volume_rect(area);
        let vol = audio::volume();
        k.icon_mid(c, if vol == 0 { "volume-x" } else { "volume-2" }, 16, vr.x - 18, vr.y + vr.h / 2, ui::text_dim());
        ui::slider(c, vr, vol * 10);
    }
}

impl App for Music {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "Controlli",
                alloc::vec![
                    m::item("Riproduci o metti in pausa", "play", m::key(K::Char(' '))),
                    m::item("Brano successivo", "skip-forward", m::ctrl(K::Right)),
                    m::item("Brano precedente", "skip-back", m::ctrl(K::Left)),
                    m::line(),
                    m::item("Avanti di 10 secondi", "fast-forward", m::key(K::Right)),
                    m::item("Indietro di 10 secondi", "rewind", m::key(K::Left)),
                    m::line(),
                    m::item("Alza il volume", "volume-2", m::ctrl(K::Up)),
                    m::item("Abbassa il volume", "volume-1", m::ctrl(K::Down))
                ]
            ),
            m::Menu::new(
                "Brano",
                alloc::vec![
                    m::item("Casuale", "shuffle", m::key(K::Char('s'))),
                    m::item("Ripeti", "repeat", m::key(K::Char('r'))),
                    m::item("Aggiungi ai preferiti", "heart", m::key(K::Char('l'))),
                    m::line(),
                    m::item("Cerca", "search", m::ctrl(K::Char('f')))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        String::from("Musica")
    }

    fn icon(&self) -> &str {
        "music"
    }

    fn kind(&self) -> &'static str {
        "music"
    }

    fn size(&self) -> (i32, i32) {
        (940, 600)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, focused: bool) {
        self.last = area;
        self.scroll = self.scroll.clamp(0, self.max_scroll(area));
        self.draw_sidebar(c, area);
        self.draw_header(c, area, focused);
        self.draw_list(c, area);
        self.draw_player(c, area);
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        let hot = self.hot_at(area, ax, ay);
        if hot != Some(Hot::Search) {
            self.searching = false;
        }
        match hot {
            Some(Hot::ShuffleToggle) => self.shuffle = !self.shuffle,
            Some(Hot::Lib(i)) => {
                self.lib = i;
                self.sel = None;
                self.scroll = 0;
            }
            Some(Hot::Search) => self.searching = true,
            Some(Hot::Btn(b)) => match b {
                Btn::PlayAll => {
                    self.shuffle = false;
                    if let Some(&i) = self.shown().first() {
                        self.play(i, 0);
                    }
                }
                Btn::Shuffle => {
                    self.shuffle = true;
                    let shown = self.shown();
                    if !shown.is_empty() {
                        self.seed ^= self.seed << 13;
                        self.seed ^= self.seed >> 7;
                        self.seed ^= self.seed << 17;
                        let i = shown[(self.seed % shown.len() as u64) as usize];
                        self.play(i, 0);
                    }
                }
                Btn::Prev => self.skip(-1),
                Btn::Play => self.toggle(),
                Btn::Next => self.skip(1),
                Btn::Repeat => self.repeat = !self.repeat,
            },
            Some(Hot::Heart(i)) => self.toggle_fav(i),
            Some(Hot::Row(k)) => {
                self.sel = Some(k);
                if double {
                    if let Some(&i) = self.shown().get(k) {
                        self.play(i, 0);
                    }
                }
            }
            Some(Hot::Seek) => self.seeking = Some(ui::slider_value(Self::seek_rect(area), ax)),
            Some(Hot::Volume) => {
                self.volume_drag = true;
                self.set_volume((ui::slider_value(Self::volume_rect(area), ax) / 10) as i32);
            }
            None => return Action::None,
        }
        Action::Redraw
    }

    fn drag(&mut self, x: i32, _y: i32, area: Rect) -> bool {
        let ax = area.x + x;
        if self.volume_drag {
            self.set_volume((ui::slider_value(Self::volume_rect(area), ax) / 10) as i32);
            return true;
        }
        if self.seeking.is_some() {
            // Seeking restarts the sound: only on release.
            self.seeking = Some(ui::slider_value(Self::seek_rect(area), ax));
            return true;
        }
        false
    }

    fn release(&mut self, _area: Rect) -> Action {
        self.volume_drag = false;
        if let Some(v) = self.seeking.take() {
            self.seek(v);
            return Action::Redraw;
        }
        Action::None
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
                Key::Char('f' | 'F') => self.searching = true,
                Key::Left => self.skip(-1),
                Key::Right => self.skip(1),
                Key::Up => self.set_volume(audio::volume() as i32 + 10),
                Key::Down => self.set_volume(audio::volume() as i32 - 10),
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        if self.searching {
            match ev.key {
                Key::Escape => {
                    self.search.clear();
                    self.searching = false;
                }
                Key::Enter | Key::Down => {
                    self.searching = false;
                    self.sel = (!self.shown().is_empty()).then_some(0);
                }
                _ => {
                    if !ui::edit_text(&mut self.search, &ev, 40) {
                        return Action::None;
                    }
                    self.sel = None;
                    self.scroll = 0;
                }
            }
            return Action::Redraw;
        }
        let n = self.shown().len();
        match ev.key {
            Key::Char(' ') => self.toggle(),
            Key::Left => self.seek_by(-10),
            Key::Right => self.seek_by(10),
            Key::Up if n > 0 => self.sel = Some(self.sel.map_or(0, |k| k.saturating_sub(1))),
            Key::Down if n > 0 => self.sel = Some(self.sel.map_or(0, |k| (k + 1).min(n - 1))),
            Key::Enter => {
                if let Some(i) = self.sel.and_then(|k| self.shown().get(k).copied()) {
                    self.play(i, 0);
                }
            }
            Key::Char('s' | 'S') => self.shuffle = !self.shuffle,
            Key::Char('r' | 'R') => self.repeat = !self.repeat,
            Key::Char('l' | 'L') => {
                let i = self.sel.and_then(|k| self.shown().get(k).copied()).or(self.loaded());
                if let Some(i) = i {
                    self.toggle_fav(i);
                }
            }
            Key::Escape if !self.search.is_empty() => self.search.clear(),
            _ => return Action::None,
        }
        self.reveal(area);
        Action::Redraw
    }

    fn scroll(&mut self, lines: i32) -> bool {
        let old = self.scroll;
        self.scroll = (self.scroll + lines * ROW).clamp(0, self.max_scroll(self.last));
        old != self.scroll
    }

    fn tick(&mut self) -> bool {
        let found = core::mem::take(&mut *self.found.lock());
        let learnt = !found.is_empty();
        for (path, info) in found {
            if let Some(s) = self.songs.iter_mut().find(|s| s.path == path) {
                s.learn(&info);
            }
        }
        // The next song when one ends.
        if let Some((pos, len, playing, _)) = self.state() {
            if !playing && self.paused_at.is_none() && pos >= len && len > 0 && (self.songs.len() > 1 || self.repeat) {
                if self.repeat {
                    let i = self.loaded().unwrap_or(0);
                    self.play(i, 0);
                } else {
                    self.skip(1);
                }
                return true;
            }
            // The bars move while it plays; the times every second.
            if playing {
                return true;
            }
            let shown = pos / 4000;
            if shown != self.last_shown {
                self.last_shown = shown;
                return true;
            }
        }
        learnt
    }

    fn close(&mut self) {
        self.current = None;
    }

    /// The song loaded (playing or paused), for the bar's player.
    fn activity(&self) -> Option<Live> {
        let (pos, len, playing, rate) = self.state()?;
        let song = &self.songs[self.loaded()?];
        let rate = rate.max(1) as u64;
        Some(Live::Music {
            title: song.title.clone(),
            album: song.album.clone(),
            pos: (pos / rate) as u32,
            len: (len / rate) as u32,
            playing,
            shuffle: self.shuffle,
            repeat: self.repeat,
        })
    }

    fn media(&mut self, m: Media) -> bool {
        match m {
            Media::Toggle => self.toggle(),
            Media::Next => self.skip(1),
            Media::Prev => self.skip(-1),
            Media::Shuffle => self.shuffle = !self.shuffle,
            Media::Repeat => self.repeat = !self.repeat,
            Media::Seek(v) => self.seek(v),
        }
        true
    }
}
