//! The first start: a short guided setup shown until it has been completed
//! once. Eleven steps: welcome, keyboard, network, account, the
//! computer's name, date and time, privacy and updates, appearance (theme,
//! size, bar, wallpaper), JustOS Link, the profiles, done. Which step comes
//! next, what the Link step and the profiles do and what the setup ends
//! with is `justsetup::oobe`'s (tested on the host): this file draws it and
//! does its effects.
//! The justOS logo (`res::draw_logo`) tops a sidebar that lists the steps
//! (a just UI ButtonGroup) with a progress bar. Nothing is kept until the last step
//! ("Inizia"); an interrupted setup starts again from the beginning. Then
//! the programs of the profiles install in the background
//! (`crate::profiles`), shown on the dynamic bar.

use super::gfx::{Canvas, Rect};
use super::res;
use super::settings;
use super::text::{self, Font};
use super::ui::{self, Anim, Event, Looper, View};
use super::Display;
use crate::connect;
use crate::dev::input::{self, Key};
use crate::dev::keymap::Layout;
use crate::fs;
use crate::host;
use crate::net;
use crate::time;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};
use justsetup::oobe::{self, BarMode, Effect, Input, Oobe, Outcome, Scale, Step, Theme};
use justsetup::plan;

const STEPS: usize = Step::ALL.len();
const WELCOME: usize = 0;
const KEYS: usize = 1;
const NET: usize = 2;
const ACCOUNT: usize = 3;
const DEVICE: usize = 4;
const CLOCK: usize = 5;
const PRIVACY: usize = 6;
const APPEAR: usize = 7;
const LINK: usize = 8;
const PROFILES: usize = 9;
const DONE: usize = 10;

// The page numbers are `justsetup`'s steps.
const _: () = assert!(STEPS == 11 && DONE == STEPS - 1);

/// The sidebar: its width, where its first step is, a step's height and
/// pitch (as in the Settings' sidebar).
const SIDEBAR: i32 = 240;
const SIDE_TOP: i32 = 104;
/// The corners of the two panels: 30 outside, 10 where they meet.
const FRAME_RAD: i32 = 30;
const SIDE_RADS: [i32; 4] = [FRAME_RAD, 10, 10, FRAME_RAD];
const MAIN_RADS: [i32; 4] = [10, FRAME_RAD, FRAME_RAD, 10];
const SIDE_ROW: i32 = 34;
const SIDE_STEP: i32 = 38;

/// How long a step takes to slide in.
const SLIDE_MS: u64 = 200;

/// The internet check of the network step: 0 not started, 1 running,
/// 2 works, 3 local network only.
static CHECK: AtomicU8 = AtomicU8::new(0);

/// The keyboard layouts: each by its own name, and a line in the
/// interface's language.
const KEY_LAYOUTS: [(Layout, &str, &str); 4] = [
    (Layout::It, "Italiano", "Layout italiano"),
    (Layout::Us, "English", "US layout"),
    (Layout::De, "Deutsch", "Layout tedesco"),
    (Layout::Fa, "Persian", "Layout persiano"),
];

/// The titles and the line under them.
const HEADS: [(&str, &str); STEPS] = [
    ("", ""),
    ("Scegli la tastiera", "Potrai cambiarla dopo nelle Impostazioni."),
    ("Rete", "justOS cerca da solo la rete."),
    ("Il tuo account", "Il nome compare sulla scrivania. La password è facoltativa."),
    ("Nome del dispositivo", "Così il computer si chiama in casa e in rete."),
    ("Data e ora", "Controlla che l'orologio sia giusto."),
    ("Privacy e aggiornamenti", "Decidi che cosa può fare da solo."),
    ("Aspetto", "Tema, dimensioni, barra e sfondo: si cambiano anche dopo."),
    ("JustOS Link", "Abbina il telefono: file, notifiche e chiamate sul computer."),
    ("Scegli i profili", "Anche più d'uno: i programmi si installano da soli."),
    ("", ""),
];

/// How an interface is doing, for the network page.
#[derive(Clone, Copy, PartialEq)]
enum Link {
    Up,
    Asking,
    Down,
}

struct Row {
    title: String,
    detail: String,
    link: Link,
}

struct Setup {
    step: usize,
    /// A slide from step `.1` (direction .2: 1 forward, -1 back).
    trans: Option<(Anim, usize, i32)>,
    name: String,
    layout: Layout,
    test: String,
    password: String,
    confirm: String,
    focus: usize,
    device: String,
    device_edited: bool,
    /// Day, month, year, hour, minute as shown; changed by the user or
    /// following the clock.
    clock: [u64; 5],
    clock_edited: bool,
    clock_focus: usize,
    /// Automatic updates, startup sound, widgets.
    switches: [bool; 3],
    switch_focus: usize,
    wall: usize,
    w: i32,
    h: i32,
    sharp: Canvas,
    blur: Canvas,
    thumbs: Vec<Canvas>,
    mouse: (i32, i32),
    done: bool,
    /// The steps, the Link step and the profiles.
    oobe: Oobe,
    /// Whether JustOS Link was on before the Link step turned it on.
    link_was: Option<bool>,
    /// The phones paired before the Link step: a new one is the pairing.
    paired_before: Vec<String>,
    online: bool,
    /// The profile with the keyboard's focus.
    prof_focus: usize,
    /// How many programs the profiles chosen will install.
    todo: usize,
}

const SWITCHES: [(&str, &str); 3] = [
    ("Aggiornamenti automatici", "Le app si aggiornano da sole, senza chiederti ogni volta."),
    ("Suono all'avvio", "Un breve suono quando appare la scrivania."),
    ("Widget sulla scrivania", "Saluto, calendario e sistema; li sistemi dal menu della scrivania."),
];

fn sh(r: Rect, ox: i32) -> Rect {
    r.offset(ox, 0)
}

fn clock_now() -> [u64; 5] {
    let t = time::from_epoch(time::now());
    [t.day, t.month, t.year, t.hour, t.min]
}

fn strength(p: &str) -> (&'static str, u32) {
    let classes = [
        p.chars().any(|c| c.is_ascii_lowercase()),
        p.chars().any(|c| c.is_ascii_uppercase()),
        p.chars().any(|c| c.is_ascii_digit()),
        p.chars().any(|c| !c.is_ascii_alphanumeric()),
    ]
    .iter()
    .filter(|b| **b)
    .count();
    let n = p.chars().count();
    if n < 6 {
        ("Password debole: più lunga è meglio", ui::RED)
    } else if n < 10 || classes < 2 {
        ("Password discreta", ui::ORANGE)
    } else {
        ("Password buona", ui::GREEN)
    }
}

fn net_rows() -> Vec<Row> {
    let mut rows = Vec::new();
    for (n, i) in crate::dev::net::list().into_iter().enumerate() {
        let card = crate::dev::get(i.device).map(|d| d.description()).unwrap_or_default();
        let title = if card.is_empty() { format!("Rete cablata {}", n + 1) } else { format!("Rete cablata · {card}") };
        let (detail, link) = match net::lease(i.index) {
            Some(net::Lease::Bound(c)) => (format!("Connesso · indirizzo {} (DHCP)", c.ip), Link::Up),
            Some(net::Lease::GaveUp) => (String::from("Nessuna risposta: il cavo è collegato?"), Link::Down),
            _ => (String::from("Cerco la rete…"), Link::Asking),
        };
        rows.push(Row { title, detail, link });
    }
    rows
}

fn start_check() {
    if CHECK.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        let started = crate::task::spawn("setup-net", || {
            let ok = net::internet().is_ok();
            CHECK.store(if ok { 2 } else { 3 }, Ordering::Release);
        });
        if started.is_none() {
            CHECK.store(3, Ordering::Release);
        }
    }
}

impl Setup {
    /// The whole window: the sidebar with the steps, then the page.
    fn frame(&self) -> Rect {
        let (fw, fh) = ((SIDEBAR + 660).min(self.w - 40), 600.min(self.h - 40));
        Rect::new((self.w - fw) / 2, (self.h - fh) / 2, fw, fh)
    }

    /// The sidebar's panel of glass: the frame is split in two, as an
    /// app's window with a sidebar, a pane's gap apart.
    fn side_panel(&self) -> Rect {
        let f = self.frame();
        Rect::new(f.x, f.y, SIDEBAR - crate::gui::wm::GAP / 2, f.h)
    }

    /// The page of the step: the other panel, right of the sidebar.
    fn card(&self) -> Rect {
        let f = self.frame();
        let x = self.side_panel().right() + crate::gui::wm::GAP;
        Rect::new(x, f.y, f.right() - x, f.h)
    }

    /// Step `i` in the sidebar.
    fn side_rect(&self, i: usize) -> Rect {
        let f = self.frame();
        Rect::new(f.x + 14, f.y + SIDE_TOP + i as i32 * SIDE_STEP, self.side_panel().w - 28, SIDE_ROW)
    }

    /// The step of the sidebar under (`x`, `y`) that can be opened: one
    /// already done.
    fn side_hit(&self, x: i32, y: i32) -> Option<usize> {
        (0..self.step).find(|&i| self.side_rect(i).contains(x, y))
    }

    fn cx(&self) -> i32 {
        let c = self.card();
        c.x + c.w / 2
    }

    fn buttons(&self) -> (Rect, Option<Rect>) {
        let card = self.card();
        let cx = self.cx();
        let by = card.bottom() - 92;
        match self.step {
            WELCOME | DONE => (Rect::new(cx - 110, by, 220, 48), None),
            _ => (Rect::new(cx + 8, by, 190, 46), Some(Rect::new(cx - 198, by, 170, 46))),
        }
    }

    fn primary_label(&self) -> &'static str {
        match self.step {
            WELCOME => "Iniziamo",
            DONE => "Inizia",
            NET if !net::online() => "Continua senza rete",
            LINK if !matches!(self.oobe.link(), oobe::Link::Paired { .. }) => "Salta",
            _ => "Avanti",
        }
    }

    fn can_go_on(&self) -> bool {
        match self.step {
            ACCOUNT => !self.name.trim().is_empty() && self.password == self.confirm,
            DEVICE => host::problem(&self.device).is_none(),
            _ => true,
        }
    }

    /// The pieces of step `step` that react to the pointer.
    fn parts(&self, step: usize) -> Vec<Rect> {
        let card = self.card();
        let cx = self.cx();
        let top = card.y + 142;
        let mut v = Vec::new();
        match step {
            // The languages, side by side under the welcome.
            WELCOME => {
                let n = justlang::Lang::ALL.len() as i32;
                let w = 124;
                let x0 = cx - (n * w + (n - 1) * 8) / 2;
                for i in 0..n {
                    v.push(Rect::new(x0 + i * (w + 8), top + 168, w, 36));
                }
            }
            KEYS => {
                let start = cx - (KEY_LAYOUTS.len() as i32 * 160 - 8) / 2;
                for i in 0..KEY_LAYOUTS.len() as i32 {
                    v.push(Rect::new(start + i * 160, top + 6, 152, 74));
                }
                v.push(Rect::new(cx - 190, top + 130, 380, 54));
            }
            NET => {
                let n = net_rows().len().clamp(1, 3) as i32;
                v.push(Rect::new(card.right() - 40 - 130, top + n * 70 + 2, 130, 38));
            }
            ACCOUNT => {
                for i in 0..3 {
                    v.push(Rect::new(cx - 190, top + 4 + i * 70, 380, 54));
                }
            }
            DEVICE => v.push(Rect::new(cx - 190, top + 20, 380, 54)),
            CLOCK => {
                for i in 0..5 {
                    let x = cx - 241 + i * 98;
                    v.push(Rect::new(x, top + 70, 90, 34));
                    v.push(Rect::new(x, top + 160, 90, 34));
                }
            }
            PRIVACY => {
                for i in 0..3 {
                    v.push(Rect::new(card.x + 40, top + i * 72, card.w - 80, 62));
                }
            }
            APPEAR => {
                // Theme and size side by side, the bar under the theme,
                // the wallpapers in a row.
                let (x0, w) = (card.x + 40, card.w - 80);
                let half = (w - 20) / 2;
                v.extend(ui::segments(Rect::new(x0, top + 22, half, 40), 3));
                v.extend(ui::segments(Rect::new(x0 + half + 20, top + 22, half, 40), 3));
                v.extend(ui::segments(Rect::new(x0, top + 112, half, 40), 2));
                let n = res::WALLPAPERS.len() as i32;
                let tw = (w - (n - 1) * 8) / n;
                for i in 0..n {
                    v.push(Rect::new(x0 + i * (tw + 8), top + 202, tw, tw * 64 / 100));
                }
            }
            PROFILES => {
                for i in 0..self.oobe.profiles().len() as i32 {
                    v.push(Rect::new(card.x + 40, top + i * 82, card.w - 80, 72));
                }
            }
            _ => {}
        }
        v
    }

    fn enter(&mut self, step: usize) {
        match step {
            KEYS => input::set_layout(self.layout),
            NET => {
                if net::online() {
                    start_check();
                }
            }
            ACCOUNT => self.focus = 0,
            DEVICE => {
                if !self.device_edited {
                    self.device = host::suggest(&self.name);
                }
            }
            CLOCK => {
                if !self.clock_edited {
                    self.clock = clock_now();
                }
            }
            PROFILES => self.count_todo(),
            _ => {}
        }
    }

    /// What the user typed, for the steps' checks and the outcome.
    fn sync_account(&mut self) {
        let a = &mut self.oobe.account;
        a.name.clone_from(&self.name);
        a.password.clone_from(&self.password);
        a.confirm.clone_from(&self.confirm);
        a.device.clone_from(&self.device);
    }

    /// Gives `input` to the steps, does what it asks and slides to the
    /// step it leads to.
    fn drive(&mut self, input: Input<'_>) {
        self.sync_account();
        let from = self.step;
        let Ok(fx) = self.oobe.handle(input) else { return };
        for e in fx {
            self.effect(e);
        }
        self.moved(from);
    }

    fn moved(&mut self, from: usize) {
        let to = self.oobe.step().index();
        if to == from || self.done {
            return;
        }
        if from == CLOCK && to > CLOCK {
            self.apply_clock();
        }
        self.step = to;
        self.enter(to);
        self.trans = Some((Anim::new(SLIDE_MS), from, if to > from { 1 } else { -1 }));
    }

    fn effect(&mut self, e: Effect) {
        match e {
            Effect::LinkOn => {
                if self.link_was.is_none() {
                    self.link_was = Some(connect::enabled());
                }
                connect::set_enabled(true);
                self.paired_before = connect::paired().into_iter().map(|(id, _)| id).collect();
            }
            Effect::LinkRestore => {
                if let Some(was) = self.link_was.take() {
                    connect::set_enabled(was);
                }
            }
            Effect::Finish(o) => self.finish(o),
        }
    }

    /// Back to step `to`, one already done (the sidebar).
    fn go(&mut self, to: usize) {
        if to >= self.step || self.trans.is_some() {
            return;
        }
        self.sync_account();
        let from = self.step;
        while self.oobe.step().index() > to {
            match self.oobe.handle(Input::Back) {
                Ok(fx) => {
                    for e in fx {
                        self.effect(e);
                    }
                }
                Err(_) => break,
            }
        }
        self.moved(from);
    }

    fn next(&mut self) {
        if !self.can_go_on() || self.trans.is_some() {
            return;
        }
        if self.step == LINK && !matches!(self.oobe.link(), oobe::Link::Paired { .. }) {
            self.drive(Input::Skip);
        } else {
            self.drive(Input::Next);
        }
    }

    fn back(&mut self) {
        if self.trans.is_none() {
            self.drive(Input::Back);
        }
    }

    /// What JustOS Link says, for the Link step: a phone that asked, its
    /// code gone, a phone paired. Only Link's public calls.
    fn poll_link(&mut self) {
        let link = self.oobe.link().clone();
        if matches!(link, oobe::Link::Paired { .. } | oobe::Link::Idle | oobe::Link::Offline) {
            return;
        }
        if let Some((_, name)) = connect::paired().into_iter().find(|(id, _)| !self.paired_before.contains(id)) {
            return self.drive(Input::LinkPaired { phone: &name });
        }
        match (connect::pairing_code(), &link) {
            (Some((code, _)), oobe::Link::Code { code: shown, .. }) if code == *shown => {}
            (Some((code, phone)), _) => self.drive(Input::LinkCode { code: &code, phone: &phone }),
            (None, oobe::Link::Code { .. }) => self.drive(Input::LinkCodeGone),
            _ => {}
        }
    }

    fn set_theme(&mut self, t: Theme) {
        self.oobe.appearance.theme = t;
        // Seen at once: the setup itself turns light or dark.
        let light = match t {
            Theme::Light => true,
            Theme::Dark => false,
            Theme::Auto => (7..19).contains(&time::from_epoch(time::now()).hour),
        };
        justkit::color::set_light(light);
    }

    fn toggle_profile(&mut self, i: usize) {
        let Some(id) = self.oobe.profiles().get(i).map(|p| p.id.clone()) else { return };
        self.prof_focus = i;
        let _ = self.oobe.handle(Input::Toggle(&id));
        self.count_todo();
    }

    fn chosen(&self) -> Vec<String> {
        self.oobe.profiles().iter().filter(|p| self.oobe.is_chosen(&p.id)).map(|p| p.id.clone()).collect()
    }

    fn count_todo(&mut self) {
        self.todo = plan::plan(self.oobe.profiles(), &self.chosen(), crate::profiles::installed).len();
    }

    fn set_wallpaper(&mut self, i: usize) {
        self.oobe.appearance.wallpaper = i;
        if i != self.wall {
            self.wall = i;
            let (s, b) = res::wallpaper(res::WALLPAPERS[i].0, self.w, self.h);
            self.sharp = s;
            self.blur = b;
        }
    }

    /// The language of the interface, at once; Italian brings the
    /// Italian keyboard along, the others the US one (German has none yet).
    fn set_language(&mut self, lang: justlang::Lang) {
        justlang::set(lang);
        self.set_layout(match lang {
            justlang::Lang::It => Layout::It,
            justlang::Lang::En => Layout::Us,
            justlang::Lang::De => Layout::De,
        });
    }

    fn set_layout(&mut self, l: Layout) {
        self.layout = l;
        input::set_layout(l);
    }

    /// Sets the computer's clock if the user corrected it.
    fn apply_clock(&mut self) {
        if !self.clock_edited {
            return;
        }
        let [d, mo, y, h, mi] = self.clock;
        time::set_clock(time::to_epoch(y, mo, d.min(time::days_in_month(y, mo)), h, mi, 0));
        self.clock_edited = false;
    }

    fn adjust_clock(&mut self, i: usize, delta: i64) {
        let wrap = |v: u64, lo: u64, hi: u64| -> u64 {
            let span = (hi - lo + 1) as i64;
            (((v - lo) as i64 + delta).rem_euclid(span)) as u64 + lo
        };
        let c = &mut self.clock;
        match i {
            0 => c[0] = wrap(c[0], 1, time::days_in_month(c[2], c[1])),
            1 => c[1] = wrap(c[1], 1, 12),
            2 => c[2] = wrap(c[2], 2000, 2099),
            3 => c[3] = wrap(c[3], 0, 23),
            _ => c[4] = wrap(c[4], 0, 59),
        }
        c[0] = c[0].min(time::days_in_month(c[2], c[1]));
        self.clock_edited = true;
    }

    fn finish(&mut self, o: Outcome) {
        let layout = self.layout;
        let wall = res::WALLPAPERS[o.appearance.wallpaper.min(res::WALLPAPERS.len() - 1)].0;
        let name = String::from(o.account.name.trim());
        let device = o.account.device.clone();
        let hash = settings::password_hash(&o.account.password);
        let pin = settings::pin_len(&o.account.password);
        let [_, sound, widgets] = self.switches;
        let a = o.appearance.clone();
        let profiles = o.profiles.clone();
        let features = o.features.to_text();
        settings::update(|s| {
            s.light = a.theme == Theme::Light;
            s.auto_theme = a.theme == Theme::Auto;
            s.scale = a.scale.setting();
            s.bar_autohide = a.bar == BarMode::AutoHide;
            s.profiles = profiles;
            s.features = features;
            s.name = name;
            s.layout = layout;
            s.language = justlang::current();
            s.wallpaper = String::from(wall);
            s.password = hash;
            s.pin = pin;
            s.device_name = device;
            s.startup_sound = sound;
            s.widgets = widgets;
            s.setup_done = true;
        });
        crate::appupdate::set_auto(self.switches[0]);
        for dir in ["Scrivania", "Documenti", "Scaricati", "Immagini", "Musica", "Video", "Progetti"] {
            if let Ok(p) = fs::abs(&format!("sys:/home/{dir}")) {
                if !fs::exists(&p) {
                    let _ = fs::make_dir(&p);
                }
            }
        }
        welcome_in_language();
        crate::profiles::install(self.oobe.profiles(), &o.profiles);
        self.done = true;
    }

    fn retry(&mut self) {
        net::retry();
        CHECK.store(0, Ordering::Release);
    }

    /// The text of the field with focus on the account page.
    fn account_field(&mut self) -> (&mut String, usize) {
        match self.focus {
            0 => (&mut self.name, 32),
            1 => (&mut self.password, 64),
            _ => (&mut self.confirm, 64),
        }
    }

    fn key(&mut self, k: input::KeyEvent) {
        match k.key {
            Key::Enter => return self.next(),
            Key::Escape => return self.back(),
            _ => {}
        }
        match self.step {
            WELCOME => {
                let all = justlang::Lang::ALL;
                let at = all.iter().position(|l| *l == justlang::current()).unwrap_or(0);
                match k.key {
                    Key::Left => self.set_language(all[(at + all.len() - 1) % all.len()]),
                    Key::Right => self.set_language(all[(at + 1) % all.len()]),
                    _ => {}
                }
            }
            KEYS => match k.key {
                Key::Left if self.test.is_empty() || k.alt => {
                    let at = KEY_LAYOUTS.iter().position(|l| l.0 == self.layout).unwrap_or(0);
                    self.set_layout(KEY_LAYOUTS[at.saturating_sub(1)].0);
                }
                Key::Right if self.test.is_empty() || k.alt => {
                    let at = KEY_LAYOUTS.iter().position(|l| l.0 == self.layout).unwrap_or(0);
                    self.set_layout(KEY_LAYOUTS[(at + 1).min(KEY_LAYOUTS.len() - 1)].0);
                }
                _ => {
                    ui::edit_text(&mut self.test, &k, 40);
                }
            },
            NET => {
                if matches!(k.key, Key::Char(' ') | Key::Char('r')) {
                    self.retry();
                }
            }
            ACCOUNT => match k.key {
                Key::Tab if k.shift => self.focus = (self.focus + 2) % 3,
                Key::Tab | Key::Down => self.focus = (self.focus + 1) % 3,
                Key::Up => self.focus = (self.focus + 2) % 3,
                _ => {
                    let (f, max) = self.account_field();
                    ui::edit_text(f, &k, max);
                }
            },
            DEVICE => match k.key {
                Key::Backspace => {
                    self.device.pop();
                    self.device_edited = true;
                }
                Key::Char(ch) if !k.ctrl && self.device.len() < host::MAX => {
                    if let Some(ch) = host::name_char(ch) {
                        self.device.push(ch);
                        self.device_edited = true;
                    }
                }
                _ => {}
            },
            CLOCK => match k.key {
                Key::Left => self.clock_focus = (self.clock_focus + 4) % 5,
                Key::Right => self.clock_focus = (self.clock_focus + 1) % 5,
                Key::Tab if k.shift => self.clock_focus = (self.clock_focus + 4) % 5,
                Key::Tab => self.clock_focus = (self.clock_focus + 1) % 5,
                Key::Up => self.adjust_clock(self.clock_focus, 1),
                Key::Down => self.adjust_clock(self.clock_focus, -1),
                _ => {}
            },
            PRIVACY => match k.key {
                Key::Up => self.switch_focus = (self.switch_focus + 2) % 3,
                Key::Down | Key::Tab => self.switch_focus = (self.switch_focus + 1) % 3,
                Key::Char(' ') => self.switches[self.switch_focus] ^= true,
                _ => {}
            },
            APPEAR => {
                let n = res::WALLPAPERS.len();
                match k.key {
                    Key::Left if self.wall > 0 => self.set_wallpaper(self.wall - 1),
                    Key::Right if self.wall + 1 < n => self.set_wallpaper(self.wall + 1),
                    _ => {}
                }
            }
            PROFILES => {
                let n = self.oobe.profiles().len().max(1);
                match k.key {
                    Key::Up => self.prof_focus = (self.prof_focus + n - 1) % n,
                    Key::Down | Key::Tab => self.prof_focus = (self.prof_focus + 1) % n,
                    Key::Char(' ') => self.toggle_profile(self.prof_focus),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn press(&mut self, x: i32, y: i32) {
        if let Some(i) = self.side_hit(x, y) {
            return self.go(i);
        }
        let (primary, back) = self.buttons();
        if primary.contains(x, y) {
            return self.next();
        }
        if back.is_some_and(|b| b.contains(x, y)) {
            return self.back();
        }
        let hit = self.parts(self.step).iter().position(|r| r.contains(x, y));
        let Some(i) = hit else { return };
        match self.step {
            WELCOME => self.set_language(justlang::Lang::ALL[i.min(justlang::Lang::ALL.len() - 1)]),
            KEYS if i < KEY_LAYOUTS.len() => self.set_layout(KEY_LAYOUTS[i].0),
            NET => {
                if Self::can_retry(&net_rows()) {
                    self.retry();
                }
            }
            ACCOUNT => self.focus = i,
            CLOCK => {
                self.clock_focus = i / 2;
                self.adjust_clock(i / 2, if i % 2 == 0 { 1 } else { -1 });
            }
            PRIVACY => {
                self.switch_focus = i;
                self.switches[i] ^= true;
            }
            APPEAR => match i {
                0..=2 => self.set_theme([Theme::Dark, Theme::Light, Theme::Auto][i]),
                3..=5 => self.oobe.appearance.scale = [Scale::Auto, Scale::Normal, Scale::Large][i - 3],
                6 | 7 => self.oobe.appearance.bar = if i == 6 { BarMode::Fixed } else { BarMode::AutoHide },
                _ => self.set_wallpaper(i - 8),
            },
            PROFILES => self.toggle_profile(i),
            _ => {}
        }
    }

    fn damage(&self, l: &mut Looper) {
        l.damage(ui::with_shadow(self.frame()));
    }

    /// Whether the retry button of the network page shows.
    fn can_retry(rows: &[Row]) -> bool {
        !rows.is_empty() && (rows.iter().any(|r| r.link == Link::Down) || CHECK.load(Ordering::Acquire) == 3)
    }
}

impl View for Setup {
    fn resized(&mut self, w: i32, h: i32) {
        self.w = w;
        self.h = h;
        let (sharp, blur) = res::wallpaper(res::WALLPAPERS[self.wall].0, w, h);
        self.sharp = sharp;
        self.blur = blur;
    }

    fn animating(&self) -> bool {
        self.trans.is_some()
    }

    fn event(&mut self, l: &mut Looper, ev: Event) -> bool {
        let before_wall = self.wall;
        match ev {
            Event::Move { x, y, .. } => {
                let (primary, back) = self.buttons();
                let hit = |s: &Self, p: (i32, i32)| {
                    (primary.contains(p.0, p.1), back.is_some_and(|b| b.contains(p.0, p.1)), s.side_hit(p.0, p.1))
                };
                let was = hit(self, self.mouse);
                self.mouse = (x, y);
                if was != hit(self, self.mouse) {
                    self.damage(l);
                }
            }
            Event::Press { x, y, .. } if self.trans.is_none() => {
                self.press(x, y);
                self.damage(l);
            }
            Event::Key(k) if self.trans.is_none() => {
                self.key(k);
                self.damage(l);
            }
            Event::Frame => {
                if self.trans.as_ref().is_some_and(|t| t.0.done()) {
                    self.trans = None;
                }
                self.damage(l);
            }
            Event::Tick => {
                // The network and the clock change by themselves; Link
                // answers the phone.
                let on = net::online();
                if on != self.online {
                    self.online = on;
                    self.drive(Input::Online(on));
                    self.damage(l);
                }
                if self.step == LINK && self.trans.is_none() {
                    let before = self.oobe.link().clone();
                    self.poll_link();
                    if *self.oobe.link() != before {
                        self.damage(l);
                    }
                }
                match self.step {
                    NET => {
                        if net::online() {
                            start_check();
                        }
                        self.damage(l);
                    }
                    CLOCK if !self.clock_edited => {
                        let now = clock_now();
                        if now != self.clock {
                            self.clock = now;
                            self.damage(l);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if before_wall != self.wall {
            l.damage(Rect::new(0, 0, self.w, self.h));
        }
        self.done
    }

    fn draw(&mut self, c: &mut Canvas, r: Rect) {
        // The wallpaper, softened and darkened, behind the card.
        c.blit(&self.blur, r.x, r.y, r);
        c.fill(r, 0x5014_0E1C);
        let frame = self.frame();
        let card = self.card();
        if !r.overlaps(&ui::with_shadow(frame)) {
            return;
        }
        // Two panels, as an app with a sidebar: big corners outside, small
        // ones where they face each other across the gap.
        let side = self.side_panel();
        for (p, rads, tint) in [(side, SIDE_RADS, 0xDA1A_1422), (card, MAIN_RADS, 0xDC23_1A2E)] {
            ui::drop_shadow(c, p, FRAME_RAD, 30, 110);
            c.blit_round_corners(&self.blur, p, rads, tint);
            c.stroke_round_corners(p, rads, 1, ui::GLASS_EDGE);
            c.sheen_round_corners(p, rads, 1, ui::sheen());
        }
        self.draw_sidebar(c);
        let saved = c.clip();
        c.set_clip(saved.intersect(&Rect::new(card.x + 2, card.y + 2, card.w - 4, card.h - 4)));
        match self.trans {
            Some((a, from, dir)) if !a.done() => {
                let slide = (card.w * a.out() as i32) / 1000;
                self.draw_step(c, from, -dir * slide);
                self.draw_step(c, self.step, dir * (card.w - slide));
            }
            _ => self.draw_step(c, self.step, 0),
        }
        c.set_clip(saved);
        self.draw_chrome(c);
    }
}

impl Setup {
    /// Small print, wrapped and centred; returns where the next line goes.
    fn note(&self, c: &mut Canvas, cx: i32, y: i32, width: i32, s: &str, color: u32) -> i32 {
        let (lh, _) = text::metrics(Font::Small);
        let mut y = y;
        for line in text::wrap(Font::Small, s, width) {
            text::draw_centered(c, Font::Small, cx, y, &line, color);
            y += lh + 4;
        }
        y
    }

    fn draw_step(&self, c: &mut Canvas, step: usize, ox: i32) {
        let card = self.card();
        let cx = self.cx() + ox;
        let top = card.y + 142;
        let parts: Vec<Rect> = self.parts(step).into_iter().map(|r| sh(r, ox)).collect();
        if matches!(step, WELCOME | DONE) {
            let h = 52;
            let w = res::logo_width(h);
            res::draw_logo(c, cx - w / 2, card.y + 92, h);
        } else {
            let (title, sub) = HEADS[step];
            text::draw_centered(c, Font::Title, cx, card.y + 34, title, ui::text());
            let sub = text::fit(Font::Body, sub, card.w - 60);
            text::draw_centered(c, Font::Body, cx, card.y + 92, &sub, ui::text_dim());
        }
        match step {
            WELCOME => {
                let y = card.y + 176;
                text::draw_centered(c, Font::Title, cx, y, "Benvenuto in justOS", ui::text());
                text::draw_centered(c, Font::Body, cx, y + 64, "Prepariamo il computer in pochi passi.", ui::text_dim());
                text::draw_centered(c, Font::Body, cx, y + 88, "Ci vuole meno di un minuto.", ui::text_dim());
                // The language, each by its own name: the whole setup
                // follows it at once.
                let now = justlang::current();
                for (r, lang) in parts.iter().zip(justlang::Lang::ALL) {
                    let sel = lang == now;
                    c.fill_round(*r, 18, if sel { ui::accent() } else { ui::well() });
                    if !sel {
                        c.stroke_round(*r, 18, 1, ui::line());
                    }
                    let _raw = justlang::Raw::begin();
                    text::draw_centered(c, Font::Small, r.x + r.w / 2, r.y + 10, lang.name(), if sel { justkit::color::on_accent() } else { ui::text_dim() });
                }
            }
            KEYS => {
                for (i, (layout, name, sub)) in KEY_LAYOUTS.iter().enumerate() {
                    let sub = justlang::tr(sub);
                    let _raw = justlang::Raw::begin();
                    option_tile(c, parts[i], name, &sub, *layout == self.layout);
                }
                let field = parts[KEY_LAYOUTS.len()];
                ui::caps(c, field.x + 4, field.y - 26, "Prova a scrivere qui", ui::text_faint());
                ui::text_field(c, field, &self.test, "Scrivi qualcosa", true);
            }
            NET => self.draw_net(c, cx, top, card, &parts, ox),
            ACCOUNT => {
                let dots = |s: &str| -> String { s.chars().map(|_| '•').collect() };
                ui::text_field(c, parts[0], &self.name, "Il tuo nome", self.focus == 0);
                ui::text_field(c, parts[1], &dots(&self.password), "Password (facoltativa)", self.focus == 1);
                ui::text_field(c, parts[2], &dots(&self.confirm), "Ripeti la password", self.focus == 2);
                let y = parts[2].bottom() + 14;
                let (msg, color) = if self.password.is_empty() && self.confirm.is_empty() {
                    ("Senza password: chiunque può aprire il computer.", ui::text_faint())
                } else if self.password != self.confirm {
                    ("Le password non coincidono.", ui::RED)
                } else {
                    strength(&self.password)
                };
                text::draw_centered(c, Font::Small, cx, y, msg, color);
            }
            DEVICE => {
                ui::text_field(c, parts[0], &self.device, host::DEFAULT, true);
                let y = parts[0].bottom() + 16;
                match host::problem(&self.device) {
                    Some(p) => text::draw_centered(c, Font::Small, cx, y, p, ui::RED),
                    None => {
                        let line = format!("Nome in rete: {}", self.device.to_ascii_lowercase());
                        text::draw_centered(c, Font::Strong, cx, y, &line, ui::text());
                    }
                }
                self.note(
                    c,
                    cx,
                    y + 44,
                    card.w - 140,
                    "Lettere senza accenti, cifre e trattini. Lo vedono il router, gli altri computer e i programmi Linux.",
                    ui::text_dim(),
                );
            }
            CLOCK => {
                let [d, mo, y, h, mi] = self.clock;
                let now = format!("{d:02}/{mo:02}/{y}   {h:02}:{mi:02}");
                text::draw_centered(c, Font::Title, cx, top - 6, &now, ui::text());
                const LABELS: [&str; 5] = ["Giorno", "Mese", "Anno", "Ore", "Minuti"];
                for i in 0..5 {
                    let (up, down) = (parts[2 * i], parts[2 * i + 1]);
                    let focused = self.clock_focus == i;
                    ui::caps(c, up.x + 4, up.y - 26, LABELS[i], ui::text_faint());
                    ui::button(c, up, "+", false, false);
                    let val = Rect::new(up.x, up.bottom() + 6, up.w, down.y - up.bottom() - 12);
                    c.fill_round(val, 14, ui::well());
                    c.stroke_round(val, 14, if focused { 2 } else { 1 }, if focused { ui::ACCENT } else { ui::line() });
                    let s = if i == 2 { format!("{}", self.clock[i]) } else { format!("{:02}", self.clock[i]) };
                    let (lh, _) = text::metrics(Font::Heading);
                    text::draw_centered(c, Font::Heading, val.x + val.w / 2, val.y + (val.h - lh) / 2, &s, ui::text());
                    ui::button(c, down, "-", false, false);
                }
                self.note(
                    c,
                    cx,
                    top + 226,
                    card.w - 140,
                    "justOS non ha ancora i fusi orari: l'orologio del computer è l'ora locale. Se è sbagliato, correggilo con + e -.",
                    ui::text_dim(),
                );
            }
            PRIVACY => {
                for (i, r) in parts.iter().enumerate() {
                    let focus = self.switch_focus == i;
                    c.fill_round(*r, 18, ui::well());
                    c.stroke_round(*r, 18, if focus { 2 } else { 1 }, if focus { ui::ACCENT } else { ui::line() });
                    text::draw(c, Font::Strong, r.x + 20, r.y + 10, SWITCHES[i].0, ui::text());
                    let sub = text::fit(Font::Small, SWITCHES[i].1, r.w - 110);
                    text::draw(c, Font::Small, r.x + 20, r.y + 36, &sub, ui::text_dim());
                    ui::toggle(c, Rect::new(r.right() - 76, r.y, 56, r.h), self.switches[i]);
                }
                self.note(
                    c,
                    cx,
                    top + 228,
                    card.w - 140,
                    "Le app del Negozio vedono solo la propria cartella: ti chiedono il permesso quando serve altro (Impostazioni, Privacy).",
                    ui::text_dim(),
                );
            }
            APPEAR => self.draw_appearance(c, card, &parts),
            LINK => self.draw_link(c, cx, top, card, ox),
            PROFILES => self.draw_profiles(c, cx, card, &parts),
            _ => {
                let title = format!("Tutto pronto, {}!", self.name.trim());
                let y = card.y + 168;
                text::draw_centered(c, Font::Title, cx, y, &text::fit(Font::Title, &title, card.w - 60), ui::text());
                let rows = [
                    ("Dispositivo", self.device.clone()),
                    ("Password", String::from(if self.password.is_empty() { "Nessuna" } else { "Impostata" })),
                    ("Sfondo", String::from(res::WALLPAPERS[self.wall].1)),
                    ("Tastiera", String::from(KEY_LAYOUTS.iter().find(|l| l.0 == self.layout).map_or("", |l| l.1))),
                    ("Rete", String::from(if net::online() { "Connesso" } else { "Nessuna rete" })),
                    ("Telefono", match self.oobe.link() {
                        oobe::Link::Paired { phone } => phone.clone(),
                        _ => String::from("Non abbinato"),
                    }),
                    ("Profili", self.oobe.profiles().iter().filter(|p| self.oobe.is_chosen(&p.id)).map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")),
                ];
                let mut ry = y + 70;
                for (k, v) in rows {
                    text::draw(c, Font::Body, cx - 150, ry, k, ui::text_dim());
                    let v = text::fit(Font::Strong, &v, 190);
                    text::draw_right(c, Font::Strong, cx + 150, ry, &v, ui::text());
                    ry += 32;
                }
            }
        }
    }

    fn draw_appearance(&self, c: &mut Canvas, card: Rect, parts: &[Rect]) {
        let a = &self.oobe.appearance;
        let group = |from: usize, to: usize| {
            let (f, l) = (parts[from], parts[to - 1]);
            Rect::new(f.x, f.y, l.right() - f.x, f.h)
        };
        let theme = match a.theme {
            Theme::Dark => 0,
            Theme::Light => 1,
            Theme::Auto => 2,
        };
        let scale = match a.scale {
            Scale::Auto => 0,
            Scale::Normal => 1,
            Scale::Large => 2,
        };
        let (g0, g1, g2) = (group(0, 3), group(3, 6), group(6, 8));
        ui::caps(c, g0.x + 4, g0.y - 24, "Tema", ui::text_faint());
        ui::segmented(c, g0, &["Scuro", "Chiaro", "Auto"], theme);
        ui::caps(c, g1.x + 4, g1.y - 24, "Dimensioni", ui::text_faint());
        ui::segmented(c, g1, &["Auto", "Normali", "Grandi"], scale);
        ui::caps(c, g2.x + 4, g2.y - 24, "Barra", ui::text_faint());
        let bar = usize::from(a.bar == BarMode::AutoHide);
        ui::segmented(c, g2, &["Sempre visibile", "Si nasconde"], bar);
        // What the bar choice means, right of it.
        let why = if bar == 0 {
            "Resta in basso; le finestre si fermano sopra di lei."
        } else {
            "Si fa da parte sotto una finestra: torna col puntatore in basso."
        };
        let (lh, _) = text::metrics(Font::Small);
        let nx = g1.x;
        let lines = text::wrap(Font::Small, why, card.right() - 40 - nx);
        let mut y = g2.y + (g2.h - lh * lines.len() as i32) / 2 - 2;
        for line in lines {
            text::draw(c, Font::Small, nx + 4, y, &line, ui::text_dim());
            y += lh + 2;
        }
        let thumbs = &parts[8..];
        if let Some(first) = thumbs.first() {
            let label = format!("Sfondo · {}", res::WALLPAPERS[self.wall].1);
            ui::caps(c, first.x + 4, first.y - 24, &label, ui::text_faint());
        }
        for (i, o) in thumbs.iter().enumerate() {
            if i == self.wall {
                c.stroke_round(o.grow(3), 12, 3, ui::ACCENT);
            }
            draw_thumb(c, &self.thumbs[i], *o, 10);
        }
    }

    fn draw_link(&self, c: &mut Canvas, cx: i32, top: i32, card: Rect, ox: i32) {
        let r = Rect::new(card.x + 40 + ox, top, card.w - 80, 210);
        c.fill_round(r, 22, ui::well());
        c.stroke_round(r, 22, 1, ui::line());
        let (icon, color, title, sub) = match self.oobe.link() {
            oobe::Link::Offline => (
                "wifi-off",
                ui::ORANGE,
                String::from("Nessuna rete"),
                String::from("Il telefono cerca il computer nella rete di casa: collega il cavo, poi torna qui."),
            ),
            oobe::Link::Code { phone, .. } => (
                "smartphone",
                ui::ACCENT,
                format!("Scrivi questo codice su «{phone}»"),
                String::from("Così il telefono sa che è proprio questo computer."),
            ),
            oobe::Link::Paired { phone } => (
                "circle-check",
                ui::GREEN,
                format!("Abbinato a «{phone}»"),
                String::from("File, notifiche e chiamate del telefono arrivano qui."),
            ),
            _ => (
                "smartphone",
                ui::text(),
                String::from("Apri JustOS Link sul telefono"),
                format!("Tocca «{}» nell'elenco dei computer: qui compare un codice.", self.device),
            ),
        };
        ui::glyph(c, icon, 34, cx - 17, r.y + 24, color);
        let title = text::fit(Font::Heading, &title, r.w - 40);
        text::draw_centered(c, Font::Heading, cx, r.y + 72, &title, ui::text());
        if let oobe::Link::Code { code, .. } = self.oobe.link() {
            // Two groups of three: easier to copy.
            let shown: String = code.chars().enumerate().flat_map(|(i, ch)| [if i == 3 { Some(' ') } else { None }, Some(ch)]).flatten().collect();
            text::draw_centered(c, Font::Title, cx, r.y + 110, &shown, ui::text());
            self.note(c, cx, r.y + 168, r.w - 60, &sub, ui::text_dim());
        } else {
            self.note(c, cx, r.y + 112, r.w - 80, &sub, ui::text_dim());
        }
        self.note(c, cx, r.bottom() + 18, card.w - 120, "Puoi farlo anche dopo, dalle Impostazioni.", ui::text_faint());
    }

    fn draw_profiles(&self, c: &mut Canvas, cx: i32, card: Rect, parts: &[Rect]) {
        let profiles = self.oobe.profiles();
        if profiles.is_empty() {
            let msg = "Non trovo i profili sul disco: c'è solo il sistema di base.";
            self.note(c, cx, card.y + 170, card.w - 120, msg, ui::text_dim());
            return;
        }
        let (lh, _) = text::metrics(Font::Small);
        for (i, (p, r)) in profiles.iter().zip(parts).enumerate() {
            let on = self.oobe.is_chosen(&p.id);
            let focus = self.prof_focus == i;
            c.fill_round(*r, 18, if on { ui::sel() } else { ui::well() });
            c.stroke_round(*r, 18, if focus { 2 } else { 1 }, if focus { ui::ACCENT } else { ui::line() });
            ui::glyph(c, &p.icon, 26, r.x + 22, r.y + (r.h - 26) / 2, if on { ui::ACCENT } else { ui::text_dim() });
            text::draw(c, Font::Strong, r.x + 66, r.y + 14, &text::fit(Font::Strong, &p.name, r.w - 190), ui::text());
            let sub = text::fit(Font::Small, &p.summary, r.w - 190);
            text::draw(c, Font::Small, r.x + 66, r.y + 40, &sub, ui::text_dim());
            if p.required {
                text::draw_right(c, Font::Small, r.right() - 22, r.y + (r.h - lh) / 2, "Sempre incluso", ui::text_faint());
            } else {
                ui::toggle(c, Rect::new(r.right() - 76, r.y, 56, r.h), on);
            }
        }
        let y = parts.last().map_or(card.y + 170, |r| r.bottom() + 16);
        let line = match self.todo {
            0 => String::from("Niente da scaricare: è già tutto sul computer."),
            1 => String::from("1 programma si installerà da solo, in sottofondo."),
            n => format!("{n} programmi si installeranno da soli, in sottofondo."),
        };
        let line = if self.todo > 0 && !self.online { format!("{line} Appena c'è la rete.") } else { line };
        self.note(c, cx, y, card.w - 100, &line, ui::text_dim());
    }

    fn draw_net(&self, c: &mut Canvas, cx: i32, top: i32, card: Rect, parts: &[Rect], ox: i32) {
        let rows = net_rows();
        let n = rows.len().clamp(1, 3) as i32;
        let (x, w) = (card.x + 40 + ox, card.w - 80);
        if rows.is_empty() {
            let r = Rect::new(x, top, w, 62);
            c.fill_round(r, 18, ui::well());
            c.stroke_round(r, 18, 1, ui::line());
            c.fill_circle(r.x + 28, r.y + 31, 7, ui::RED);
            text::draw(c, Font::Strong, r.x + 52, r.y + 10, "Nessuna scheda di rete", ui::text());
            text::draw(c, Font::Small, r.x + 52, r.y + 36, "Manca il driver, oppure il computer non ne ha una.", ui::text_dim());
        }
        for (i, row) in rows.iter().take(3).enumerate() {
            let r = Rect::new(x, top + i as i32 * 70, w, 62);
            c.fill_round(r, 18, ui::well());
            c.stroke_round(r, 18, 1, ui::line());
            let color = match row.link {
                Link::Up => ui::GREEN,
                Link::Asking => ui::ORANGE,
                Link::Down => ui::RED,
            };
            c.fill_circle(r.x + 28, r.y + 31, 7, color);
            text::draw(c, Font::Strong, r.x + 52, r.y + 10, &text::fit(Font::Strong, &row.title, w - 72), ui::text());
            text::draw(c, Font::Small, r.x + 52, r.y + 36, &text::fit(Font::Small, &row.detail, w - 72), ui::text_dim());
        }
        let y = top + n * 70 + 10;
        let up = rows.iter().any(|r| r.link == Link::Up);
        let (line, color) = if !up {
            ("Nessuna connessione", ui::text_dim())
        } else {
            match CHECK.load(Ordering::Acquire) {
                2 => ("Internet funziona", ui::GREEN),
                3 => ("Rete locale soltanto", ui::ORANGE),
                _ => ("Controllo Internet…", ui::text_dim()),
            }
        };
        text::draw(c, Font::Strong, x + 4, y, line, color);
        if Self::can_retry(&rows) {
            ui::button(c, parts[0], "Riprova", false, false);
        }
        let mut ny = y + 36;
        if !up {
            ny = self.note(c, cx, ny, card.w - 100, "Il Wi-Fi non è ancora supportato: collega un cavo di rete.", ui::text_dim());
        }
        self.note(c, cx, ny, card.w - 100, "Puoi continuare anche senza rete: la colleghi più tardi.", ui::text_faint());
    }

    /// The sidebar: the justOS mark and name, the steps as a just UI
    /// ButtonGroup (done ones with a check, and they can be opened again;
    /// the current one the pill; the ones to come dimmed), and how far
    /// along the setup is.
    fn draw_sidebar(&self, c: &mut Canvas) {
        let f = self.frame();
        res::draw_logo(c, f.x + 26, f.y + 50, 30);
        ui::caps(c, f.x + 26, f.y + SIDE_TOP - 26, "Configurazione", ui::text_faint());
        let k = ui::kit();
        let (mx, my) = self.mouse;
        for (i, (name, icon)) in Step::ALL.iter().map(|s| s.label()).enumerate() {
            let r = self.side_rect(i);
            let radii = justkit::group_corners(i, STEPS, Some(self.step), 20, justkit::kit::size::SEGMENT_RADIUS, false);
            let done = i < self.step;
            let icon = if done { "circle-check" } else { icon };
            let hover = done && r.contains(mx, my);
            k.segment(c, r, radii, name, ui::symbol(icon), i == self.step, hover, i > self.step, false);
        }
        // How far along: the bar fills step by step.
        let side = self.side_panel();
        let y = f.bottom() - 58;
        let line = format!("Passo {} di {}", self.step + 1, STEPS);
        text::draw(c, Font::Small, f.x + 26, y, &line, ui::text_dim());
        let pct = format!("{}%", self.step * 100 / (STEPS - 1));
        text::draw_right(c, Font::Small, side.right() - 26, y, &pct, ui::text_faint());
        let bar = Rect::new(f.x + 26, y + 26, side.w - 52, 6);
        c.fill_round(bar, 3, ui::cell());
        let w = bar.w * self.step as i32 / (STEPS as i32 - 1);
        if w > 0 {
            c.fill_round(Rect::new(bar.x, bar.y, w.max(6), 6), 3, ui::ACCENT);
        }
    }

    /// The buttons: the same for every step.
    fn draw_chrome(&self, c: &mut Canvas) {
        let (primary, back) = self.buttons();
        let (mx, my) = self.mouse;
        if let Some(b) = back {
            ui::button(c, b, "Indietro", false, b.contains(mx, my));
        }
        if self.can_go_on() {
            ui::button(c, primary, self.primary_label(), true, primary.contains(mx, my));
        } else {
            c.fill_round(primary, primary.h / 2, ui::cell());
            let (lh, _) = text::metrics(Font::Strong);
            text::draw_centered(
                c,
                Font::Strong,
                primary.x + primary.w / 2,
                primary.y + (primary.h - lh) / 2,
                self.primary_label(),
                ui::text_faint(),
            );
        }
    }
}

fn option_tile(c: &mut Canvas, r: Rect, title: &str, sub: &str, selected: bool) {
    c.fill_round(r, 18, if selected { ui::sel() } else { ui::pane() });
    c.stroke_round(r, 18, if selected { 2 } else { 1 }, if selected { ui::ACCENT } else { ui::line() });
    // Up to the dot (26 from the right, 11 its radius) with 8 of air, chosen
    // or not: the text must not change when the choice does.
    let w = r.w - 20 - 26 - 11 - 8;
    text::draw(c, Font::Heading, r.x + 20, r.y + 14, &text::fit(Font::Heading, title, w), ui::text());
    text::draw(c, Font::Small, r.x + 20, r.y + 42, &text::fit(Font::Small, sub, w), ui::text_dim());
    if selected {
        c.fill_circle(r.right() - 26, r.y + r.h / 2, 11, ui::ACCENT);
        c.fill_circle(r.right() - 26, r.y + r.h / 2, 5, ui::INK);
    }
}

/// A picture with rounded corners.
pub fn draw_thumb(c: &mut Canvas, img: &Canvas, r: Rect, rad: i32) {
    c.blit_round_from(img, 0, 0, r, rad, 0);
}

/// Whether the first-start setup has been completed.
pub fn done() -> bool {
    settings::get().setup_done
}

/// The welcome text in the home, in the language chosen (the system has it
/// in Italian): replaced only if the user has not touched it.
fn welcome_in_language() {
    let lang = match justlang::current() {
        justlang::Lang::It => return,
        justlang::Lang::En => "en",
        justlang::Lang::De => "de",
    };
    let (Ok(home), Ok(src)) = (fs::abs("sys:/home/welcome.txt"), fs::abs(&format!("sys:/system/welcome/{lang}.txt"))) else { return };
    let Ok(text) = fs::read_file(&src) else { return };
    if fs::read_file(&home).is_ok_and(|t| t.starts_with("Benvenuto in justOS!".as_bytes())) {
        let _ = fs::write_file(&home, &text);
    }
}

/// Marks the setup as completed without asking anything (for automation: the
/// shell's `setup skip`); the name stays as it is, or "justOS" if none.
pub fn skip() {
    settings::update(|s| {
        if s.name.trim().is_empty() {
            s.name = String::from("justOS");
        }
        s.setup_done = true;
    });
    welcome_in_language();
}

/// Changes the computer's name and keeps it with the settings.
pub fn device_name(name: &str) {
    settings::update(|s| s.device_name = String::from(name));
}

pub fn run(d: &mut Display) {
    let (w, h) = (d.width(), d.height());
    let s = settings::get();
    let wall = res::WALLPAPERS.iter().position(|(n, _)| *n == s.wallpaper).unwrap_or(0);
    let (sharp, blur) = res::wallpaper(res::WALLPAPERS[wall].0, w, h);
    let thumbs = res::WALLPAPERS.iter().map(|(n, _)| res::wallpaper_thumb(n, 100, 64)).collect();
    let mut setup = Setup {
        step: 0,
        trans: None,
        name: s.name.clone(),
        layout: s.layout,
        test: String::new(),
        password: String::new(),
        confirm: String::new(),
        focus: 0,
        device: host::name(),
        device_edited: false,
        clock: clock_now(),
        clock_edited: false,
        clock_focus: 3,
        switches: [crate::appupdate::auto(), s.startup_sound, s.widgets],
        switch_focus: 0,
        wall,
        w,
        h,
        sharp,
        blur,
        thumbs,
        mouse: (-1, -1),
        done: false,
        oobe: Oobe::new(crate::profiles::load(), net::online()),
        link_was: None,
        paired_before: Vec::new(),
        online: net::online(),
        prof_focus: 0,
        todo: 0,
    };
    setup.oobe.appearance = oobe::Appearance {
        theme: if s.auto_theme {
            Theme::Auto
        } else if s.light {
            Theme::Light
        } else {
            Theme::Dark
        },
        scale: [Scale::Auto, Scale::Normal, Scale::Large][s.scale.min(2) as usize],
        bar: if s.bar_autohide { BarMode::AutoHide } else { BarMode::Fixed },
        wallpaper: wall,
    };
    let mut l = Looper::new(d);
    l.damage_all(d);
    l.run(d, &mut setup);
    let _ = &setup.sharp;
}
