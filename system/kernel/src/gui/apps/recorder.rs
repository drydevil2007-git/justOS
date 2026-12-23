//! Registratore di suoni: records the microphone into WAV files in
//! Musica/Registrazioni, and plays them back. The first time it asks
//! whether it may use the microphone, as other apps do; the answer is in
//! Impostazioni › Privacy, where it can be changed.

use crate::dev::audio;
use crate::dev::capture::{self, Recording, Source};
use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui;
use crate::gui::wm::{self, Action, App};
use crate::sandbox::{self, Answer};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

const DIR: &str = "sys:/home/Musica/Registrazioni";
const ID: &str = "just.recorder";
const NAME: &str = "Registratore di suoni";
const RATE: u32 = 48_000;
const SIDEBAR: i32 = 280;
const ROW_H: i32 = 58;
/// How many levels the meter shows.
const LEVELS: usize = 64;
const REC: i32 = 84;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Rec,
    Item(usize),
    Play,
    Delete,
    Allow,
    Deny,
}

struct Item {
    name: String,
    /// Length in tenths of a second.
    tenths: u64,
    modified: u64,
}

pub struct Recorder {
    items: Vec<Item>,
    selected: Option<usize>,
    rec: Option<Arc<Recording>>,
    samples: Vec<i16>,
    /// The loudness of the last tenths (0..=1000), newest last.
    levels: Vec<u32>,
    /// Waiting for "Consenti" before recording.
    asking: bool,
    /// The track playing: its number from the mixer.
    playing: Option<u64>,
    hot: Option<Hot>,
    note: String,
    scroll: i32,
}

impl Recorder {
    pub fn new() -> Recorder {
        let mut r = Recorder {
            items: Vec::new(),
            selected: None,
            rec: None,
            samples: Vec::new(),
            levels: Vec::new(),
            asking: false,
            playing: None,
            hot: None,
            note: String::new(),
            scroll: 0,
        };
        r.reload();
        r
    }

    fn reload(&mut self) {
        let Ok(dir) = fs::abs(DIR) else { return };
        let mut items: Vec<Item> = fs::list_dir(&dir)
            .unwrap_or_default()
            .into_iter()
            .filter(|(e, st)| st.kind == justfs::Kind::File && e.name.to_ascii_lowercase().ends_with(".wav"))
            .map(|(e, st)| {
                let mut head = [0u8; 64];
                let n = fs::read_at(&dir.join(&e.name), 0, &mut head).unwrap_or(0);
                let tenths = audio::wav_info(&head[..n]).map_or(0, |(rate, _, _)| {
                    // The header's length is the file's: the data is all
                    // that follows it.
                    let bytes = st.size.saturating_sub(44);
                    bytes * 10 / (rate.max(1) as u64 * 2)
                });
                Item { name: e.name, tenths, modified: st.modified }
            })
            .collect();
        items.sort_by(|a, b| b.modified.cmp(&a.modified));
        self.items = items;
        if self.selected.is_some_and(|i| i >= self.items.len()) {
            self.selected = None;
        }
    }

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    fn rec_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + (m.w - REC) / 2, m.y + m.h * 55 / 100, REC, REC)
    }

    fn item_rect(&self, area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 10, area.y + 56 + i as i32 * (ROW_H + 4) - self.scroll, SIDEBAR - 20, ROW_H)
    }

    /// "Riproduci" and "Elimina", under the selected recording's name.
    fn buttons(area: Rect) -> (Rect, Rect) {
        let m = Self::main(area);
        let y = m.bottom() - 60;
        (Rect::new(m.x + m.w / 2 - 130, y, 124, 38), Rect::new(m.x + m.w / 2 + 6, y, 124, 38))
    }

    fn ask_buttons(area: Rect) -> (Rect, Rect) {
        let m = Self::main(area);
        let y = m.y + m.h / 2 + 50;
        (Rect::new(m.x + m.w / 2 - 154, y, 144, 38), Rect::new(m.x + m.w / 2 + 10, y, 144, 38))
    }

    fn hit(&self, area: Rect, x: i32, y: i32) -> Option<Hot> {
        if self.asking {
            let (a, d) = Self::ask_buttons(area);
            return if a.contains(x, y) {
                Some(Hot::Allow)
            } else if d.contains(x, y) {
                Some(Hot::Deny)
            } else {
                None
            };
        }
        if Self::rec_rect(area).grow(6).contains(x, y) {
            return Some(Hot::Rec);
        }
        if self.selected.is_some() && self.rec.is_none() {
            let (p, d) = Self::buttons(area);
            if p.contains(x, y) {
                return Some(Hot::Play);
            }
            if d.contains(x, y) {
                return Some(Hot::Delete);
            }
        }
        if x < area.x + SIDEBAR && y >= area.y + 56 {
            return (0..self.items.len()).find(|&i| self.item_rect(area, i).contains(x, y)).map(Hot::Item);
        }
        None
    }

    fn toggle(&mut self) {
        if self.rec.is_some() {
            return self.stop();
        }
        match sandbox::state(ID, "microphone") {
            Some(Answer::Allow) => self.start(),
            Some(Answer::Deny) => {
                self.note = String::from("Il microfono non è consentito: cambialo in Impostazioni › Privacy");
            }
            _ => self.asking = true,
        }
    }

    fn start(&mut self) {
        self.stop_playing();
        self.note = if capture::list().is_empty() { String::from("Nessun microfono collegato: si registra silenzio") } else { String::new() };
        self.samples.clear();
        self.levels.clear();
        self.rec = Some(capture::open_recording(Source::Mic, RATE, false));
    }

    fn take(&mut self) {
        let Some(rec) = &self.rec else { return };
        let frames = rec.take(usize::MAX);
        let mut peak = 0i32;
        for f in &frames {
            let m = ((f[0] as i32 + f[1] as i32) / 2) as i16;
            peak = peak.max((m as i32).abs());
            self.samples.push(m);
        }
        self.levels.push((peak as u32 * 1000 / 32768).min(1000));
        if self.levels.len() > LEVELS {
            self.levels.remove(0);
        }
    }

    fn stop(&mut self) {
        self.take();
        let Some(rec) = self.rec.take() else { return };
        rec.close();
        let d = crate::time::from_epoch(crate::time::now());
        let name = format!("{} {}-{:02}-{:02} {} {:02}.{:02}.{:02}.wav", justlang::tr("Registrazione"), d.year, d.month, d.day, justlang::at(), d.hour, d.min, d.sec);
        let saved = fs::abs(DIR).and_then(|p| {
            let parent = p.parent();
            if !fs::exists(&parent) {
                fs::make_dir(&parent)?;
            }
            if !fs::exists(&p) {
                fs::make_dir(&p)?;
            }
            fs::write_file(&p.join(&name), &wav(&self.samples, RATE))
        });
        self.samples = Vec::new();
        match saved {
            Ok(()) => {
                self.note = String::from("Salvata in Musica › Registrazioni");
                self.reload();
                self.selected = self.items.iter().position(|i| i.name == name);
            }
            Err(e) => self.note = format!("Non salvata: {e}"),
        }
    }

    fn play(&mut self) {
        if self.playing.is_some() {
            return self.stop_playing();
        }
        let Some(item) = self.selected.and_then(|i| self.items.get(i)) else { return };
        let sound = fs::abs(&format!("{DIR}/{}", item.name)).and_then(|p| fs::read_file(&p)).ok().and_then(|b| audio::parse_wav(&b).ok());
        match sound.map(|s| audio::play_track(Arc::new(s), 0)) {
            Some(Ok(track)) => self.playing = Some(track),
            Some(Err(e)) => self.note = format!("Non si sente: {e}"),
            None => self.note = String::from("Impossibile leggere la registrazione"),
        }
    }

    fn stop_playing(&mut self) {
        if self.playing.take().is_some() {
            audio::stop();
        }
    }

    fn delete(&mut self) {
        let Some(i) = self.selected else { return };
        self.stop_playing();
        if let Some(item) = self.items.get(i) {
            if let Ok(p) = fs::abs(&format!("{DIR}/{}", item.name)) {
                let _ = fs::remove(&p);
            }
        }
        self.selected = None;
        self.reload();
    }

    /// Is the track we started still playing?
    fn still_playing(&self) -> bool {
        let (track, _, _, playing) = audio::progress();
        self.playing.is_some_and(|t| t == track && playing)
    }
}

/// `samples` (mono, 16 bits) as a WAV file.
fn wav(samples: &[i16], rate: u32) -> Vec<u8> {
    let data = samples.len() as u32 * 2;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

/// "1:05" from tenths of a second ("1:05,3" with `tenths`).
fn clock(t: u64, tenths: bool) -> String {
    let s = t / 10;
    if tenths {
        format!("{}:{:02},{}", s / 60, s % 60, t % 10)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

impl App for Recorder {
    fn title(&self) -> String {
        String::from(NAME)
    }

    fn icon(&self) -> &str {
        "recorder"
    }

    fn kind(&self) -> &'static str {
        "recorder"
    }

    fn size(&self) -> (i32, i32) {
        (860, 540)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        let kit = ui::kit();
        // The list.
        kit.caps(c, Font::Caps, area.x + 20, area.y + 24, "Registrazioni", 2, ui::text_faint());
        let side = Rect::new(area.x, area.y + 50, SIDEBAR, area.h - 50);
        let saved = c.clip();
        c.set_clip(saved.intersect(&side));
        if self.items.is_empty() {
            kit.empty(c, Rect::new(area.x + 12, area.y + 60, SIDEBAR - 24, 130), ui::symbol("mic"), "Nessuna registrazione", Some("Premi il tasto rosso per cominciare."));
        }
        for (i, it) in self.items.iter().enumerate() {
            let r = self.item_rect(area, i);
            if self.selected == Some(i) {
                c.fill_round(r, 12, ui::sel());
            } else if self.hot == Some(Hot::Item(i)) {
                c.fill_round(r, 12, ui::hover());
            }
            let title = it.name.trim_end_matches(".wav").trim_end_matches(".WAV");
            kit.text_fit(c, Font::Strong, r.x + 14, r.y + 20, r.w - 28, title, ui::text());
            kit.text_mid(c, Font::Small, r.x + 14, r.y + 40, &clock(it.tenths, false), ui::text_dim());
        }
        c.set_clip(saved);
        // The main pane.
        let m = Self::main(area);
        if self.asking {
            let cx = m.x + m.w / 2;
            kit.icon_mid(c, "mic", 40, cx, m.y + m.h / 2 - 70, ui::text());
            text::draw_centered(c, Font::Heading, cx, m.y + m.h / 2 - 30, "Usare il microfono?", ui::text());
            text::draw_centered(c, Font::Body, cx, m.y + m.h / 2 + 4, "Registratore di suoni registra dal microfono solo mentre premi il tasto.", ui::text_dim());
            let (a, d) = Self::ask_buttons(area);
            ui::button(c, a, "Consenti", true, self.hot == Some(Hot::Allow));
            ui::button(c, d, "Non consentire", false, self.hot == Some(Hot::Deny));
            return;
        }
        let recording = self.rec.is_some();
        // The time and the meter.
        let tenths = if recording {
            self.samples.len() as u64 * 10 / RATE as u64
        } else {
            self.selected.and_then(|i| self.items.get(i)).map_or(0, |i| i.tenths)
        };
        let (th, _) = text::metrics(Font::Title);
        text::draw_centered(c, Font::Title, m.x + m.w / 2, m.y + 70, &clock(tenths, recording), ui::text());
        let mid = m.y + 70 + th + 70;
        let bars = LEVELS as i32;
        let bw = ((m.w - 80) / bars).max(3);
        let x0 = m.x + (m.w - bw * bars) / 2;
        for k in 0..bars {
            let lvl = self.levels.get(self.levels.len().wrapping_sub(bars as usize - k as usize)).copied().filter(|_| recording);
            let h = lvl.map_or(4, |v| 4 + (v as i32 * 80 / 1000));
            let col = if recording { 0xFFFF_3B30 } else { ui::cell() };
            c.fill_round(Rect::new(x0 + k * bw + 1, mid - h / 2, bw - 2, h), (bw - 2) / 2, col);
        }
        // The big button: a red dot, a red square while recording.
        let r = Self::rec_rect(area);
        let hot = self.hot == Some(Hot::Rec);
        c.fill_round(r, REC / 2, if hot { ui::hover() } else { ui::pane() });
        c.stroke_round(r, REC / 2, 3, ui::text());
        let inner = if recording { r.grow(-28) } else { r.grow(-12) };
        c.fill_round(inner, if recording { 6 } else { inner.w / 2 }, 0xFFFF_3B30);
        let label = if recording { "Interrompi" } else { "Registra" };
        text::draw_centered(c, Font::Small, r.x + r.w / 2, r.bottom() + 10, label, ui::text_dim());
        if !recording {
            if let Some(item) = self.selected.and_then(|i| self.items.get(i)) {
                let (p, d) = Self::buttons(area);
                let title = item.name.trim_end_matches(".wav");
                kit.text_fit(c, Font::Body, m.x + 20, p.y - 20, m.w - 40, title, ui::text_dim());
                let playing = self.still_playing();
                ui::button(c, p, if playing { "Ferma" } else { "Riproduci" }, true, self.hot == Some(Hot::Play));
                ui::button_danger(c, d, "Elimina", self.hot == Some(Hot::Delete));
            }
        }
        if !self.note.is_empty() {
            text::draw_centered(c, Font::Small, m.x + m.w / 2, m.y + 24, &self.note, ui::text_dim());
        }
    }

    fn press(&mut self, x: i32, y: i32, _double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        match self.hit(area, ax, ay) {
            Some(Hot::Rec) => self.toggle(),
            Some(Hot::Item(i)) => {
                self.stop_playing();
                self.selected = Some(i);
                self.note.clear();
            }
            Some(Hot::Play) => self.play(),
            Some(Hot::Delete) => self.delete(),
            Some(Hot::Allow) => {
                sandbox::set(ID, NAME, "microphone", Some(Answer::Allow));
                self.asking = false;
                self.start();
            }
            Some(Hot::Deny) => {
                sandbox::set(ID, NAME, "microphone", Some(Answer::DeniedOnce));
                self.asking = false;
                self.note = String::from("Senza il microfono non si registra");
            }
            None => return Action::None,
        }
        Action::Redraw
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let h = at.and_then(|(x, y)| self.hit(area, area.x + x, area.y + y));
        let changed = h != self.hot;
        self.hot = h;
        changed
    }

    fn scroll(&mut self, lines: i32) -> bool {
        let old = self.scroll;
        let max = (self.items.len() as i32 * (ROW_H + 4) - 300).max(0);
        self.scroll = (self.scroll + lines * (ROW_H + 4)).clamp(0, max);
        old != self.scroll
    }

    fn tick(&mut self) -> bool {
        if self.rec.is_some() {
            self.take();
            return true;
        }
        // The button turns back to "Riproduci" at the end.
        if self.playing.is_some() && !self.still_playing() {
            self.playing = None;
            return true;
        }
        false
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        match ev.key {
            Key::Char(' ') | Key::Char('r') | Key::Char('R') if !ev.ctrl => self.toggle(),
            Key::Delete if self.rec.is_none() => self.delete(),
            _ => return Action::None,
        }
        Action::Redraw
    }

    fn close(&mut self) {
        // A recording under way is kept.
        if self.rec.is_some() {
            self.stop();
        }
        self.stop_playing();
    }
}
