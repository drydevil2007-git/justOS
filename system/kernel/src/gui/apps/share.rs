//! JustShare: the devices nearby, as AirDrop shows them (a circle each,
//! with a ring that fills while the files go), the files chosen to send,
//! and the transfers of the last minute. The service is [`crate::share`];
//! this is its window, and [`take_new`] the popup that asks whether to
//! accept what a device sends.

use super::picker::{Picked, Picker};
use crate::dev::input::{Key, KeyEvent};
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::res;
use crate::gui::text::{self, Font};
use crate::gui::ui;
use crate::gui::wm::{Action, App};
use crate::share::{self, State};
use crate::util::Size;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

const PAD: i32 = 20;
const TILE: i32 = 112;
const AVATAR: i32 = 30;
/// The colours of the circles, by the device's name.
const COLORS: [(u32, u32); 6] = [
    (0xFF5A_A9FF, 0xFF25_63EB),
    (0xFFFF_8A5B, 0xFFE8_4A1F),
    (0xFF6E_E7A8, 0xFF16_A34A),
    (0xFFC0_8BFF, 0xFF7C_3AED),
    (0xFFFF_D36B, 0xFFE0_9A00),
    (0xFF7D_E3F0, 0xFF08_91B2),
];

#[derive(Clone, PartialEq)]
enum Hit {
    Visible,
    Choose,
    Clear,
    Device(String),
    /// Stops a transfer.
    Stop(u32),
}

pub struct Share {
    shown: String,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Rect>,
    picker: Option<Picker>,
    /// The device chosen before the files: they go once picked.
    send_to: Option<String>,
    note: String,
}

impl Share {
    pub fn new() -> Share {
        Share { shown: String::new(), hits: Vec::new(), hover: None, picker: None, send_to: None, note: String::new() }
    }

    fn state() -> String {
        let mut s = format!("{} {:?} {:?}", share::visible(), share::staged(), crate::net::address().map(|ip| ip.0));
        for d in share::devices() {
            s.push_str(&format!("|{} {}", d.id, d.name));
        }
        for t in share::transfers() {
            s.push_str(&format!("|{} {} {} {:?}", t.id, t.done, t.code, t.state));
        }
        s
    }

    fn send(&mut self, to: &str) {
        let files = share::staged();
        if files.is_empty() {
            self.send_to = Some(to.into());
            self.picker = Some(Picker::open("sys:/home", &[]));
            return;
        }
        match share::send(to, files) {
            Ok(()) => share::unstage(),
            Err(e) => self.note = String::from(e),
        }
    }

    fn picked(&mut self, path: String) {
        self.picker = None;
        match self.send_to.take() {
            Some(to) => {
                if let Err(e) = share::send(&to, alloc::vec![path]) {
                    self.note = String::from(e);
                }
            }
            None => share::stage(alloc::vec![path]),
        }
    }
}

fn color_of(name: &str) -> (u32, u32) {
    let h = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    COLORS[h as usize % COLORS.len()]
}

fn initials(name: &str) -> String {
    let mut s: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    if s.is_empty() {
        s.push('?');
    }
    s.to_uppercase()
}

fn state_text(t: &share::Transfer) -> String {
    match t.state {
        State::Asking if t.out => String::from("In attesa…"),
        State::Asking => String::from("Da accettare"),
        State::Going if t.size > 0 => format!("{} di {}", Size(t.done), Size(t.size)),
        State::Going => String::from("Invio…"),
        State::Done if t.out => String::from("Inviato"),
        State::Done => String::from("Ricevuto"),
        State::Declined => String::from("Rifiutato"),
        State::Failed(e) => String::from(e),
    }
}

impl App for Share {
    fn title(&self) -> String {
        String::from("JustShare")
    }

    fn icon(&self) -> &str {
        "share"
    }

    fn kind(&self) -> &'static str {
        "share"
    }

    fn size(&self) -> (i32, i32) {
        (560, 480)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        self.shown = Self::state();
        self.hits.clear();
        let on = share::visible();
        let x = area.x + PAD;
        let w = area.w - 2 * PAD;
        let mut y = area.y + PAD;

        // Heading.
        res::draw_icon(c, "share", 48, x, y);
        text::draw(c, Font::Heading, x + 62, y + 2, "JustShare", ui::text());
        let sub = match (on, crate::net::address()) {
            (_, None) => String::from(justlang::tr("Nessuna rete: collegati a una rete per condividere")),
            (true, Some(_)) => format!("{} {}", justlang::tr("Visibile come"), crate::host::name()),
            (false, Some(_)) => String::from(justlang::tr("Nascosto: gli altri non vedono questo computer")),
        };
        justlang::raw(|| text::draw(c, Font::Small, x + 62, y + 28, &text::fit(Font::Small, &sub, w - 140), ui::text_dim()));
        let t = Rect::new(area.right() - PAD - 52, y + 10, 52, 30);
        ui::toggle(c, t, on);
        self.hits.push((t, Hit::Visible));
        y += 68;

        // What goes.
        let staged = share::staged();
        let card = Rect::new(x, y, w, 56);
        ui::well_pane(c, card, 14);
        let (label, button) = match staged.len() {
            0 => (String::from("Scegli un file, poi un dispositivo. O il contrario."), "Scegli file"),
            1 => (staged[0].rsplit(['/', ':']).next().unwrap_or("").into(), "Cambia"),
            n => (format!("{n} file pronti da inviare"), "Cambia"),
        };
        let bw = 120;
        let name_w = w - bw - 40 - if staged.is_empty() { 0 } else { 40 };
        if staged.len() == 1 {
            justlang::raw(|| text::draw(c, Font::Strong, card.x + 16, card.y + 18, &text::fit(Font::Strong, &label, name_w), ui::text()));
        } else {
            text::draw(c, Font::Body, card.x + 16, card.y + 18, &text::fit(Font::Body, &label, name_w), ui::text_dim());
        }
        let b = Rect::new(card.right() - bw - 12, card.y + 12, bw, 32);
        ui::button(c, b, button, staged.is_empty(), self.hover == Some(b));
        self.hits.push((b, Hit::Choose));
        if !staged.is_empty() {
            let x_btn = Rect::new(b.x - 40, card.y + 12, 32, 32);
            ui::icon_button(c, x_btn, "x", self.hover == Some(x_btn));
            self.hits.push((x_btn, Hit::Clear));
        }
        y += 72;

        // The devices nearby.
        text::draw(c, Font::Caps, x, y, "VICINI", ui::text_faint());
        y += 24;
        let devices = share::devices();
        let transfers = share::transfers();
        if devices.is_empty() {
            let hint = "Cerco dispositivi vicini… Apri JustShare sul telefono o su un altro computer con justOS, sulla stessa rete.";
            for line in text::wrap(Font::Body, hint, w) {
                text::draw(c, Font::Body, x, y, &line, ui::text_dim());
                y += 22;
            }
            y += 8;
        } else {
            let per_row = (w / TILE).max(1);
            let rows = (devices.len() as i32 + per_row - 1) / per_row;
            for (i, d) in devices.iter().enumerate() {
                let (col, row) = (i as i32 % per_row, i as i32 / per_row);
                let r = Rect::new(x + col * TILE, y + row * (TILE + 6), TILE, TILE);
                if self.hover == Some(r) {
                    c.fill_round(r, 14, ui::well());
                }
                let (cx, cy) = (r.x + TILE / 2, r.y + 12 + AVATAR);
                let (top, bottom) = color_of(&d.name);
                c.fill_round_grad(Rect::new(cx - AVATAR, cy - AVATAR, 2 * AVATAR, 2 * AVATAR), AVATAR, top, bottom);
                justlang::raw(|| text::draw_centered(c, Font::Strong, cx, cy - 10, &initials(&d.name), ui::WHITE));
                // The transfer going to it: a ring that fills.
                let going = transfers.iter().rev().find(|t| t.out && t.peer == d.name && t.ended_or_going());
                if let Some(t) = going {
                    let permille = match t.state {
                        State::Going if t.size > 0 => (t.done.min(t.size) * 1000 / t.size) as u32,
                        State::Done => 1000,
                        _ => 0,
                    };
                    c.arc(cx, cy, AVATAR + 5, 3, 1000, ui::line());
                    c.arc(cx, cy, AVATAR + 5, 3, permille, ui::ACCENT);
                }
                justlang::raw(|| {
                    text::draw_centered(c, Font::Small, cx, cy + AVATAR + 10, &text::fit(Font::Small, &d.name, TILE - 8), ui::text())
                });
                let below = match going {
                    Some(t) => state_text(t),
                    None => String::from(if d.kind == "phone" { "Telefono" } else { "Computer" }),
                };
                text::draw_centered(c, Font::Small, cx, cy + AVATAR + 28, &text::fit(Font::Small, &below, TILE - 8), ui::text_faint());
                self.hits.push((r, Hit::Device(d.id.clone())));
            }
            y += rows * (TILE + 6) + 6;
        }

        // Transfers.
        if !transfers.is_empty() && y + 60 < area.bottom() - 30 {
            text::draw(c, Font::Caps, x, y, "TRASFERIMENTI", ui::text_faint());
            y += 24;
            for t in transfers.iter().rev() {
                if y + 50 > area.bottom() - 30 {
                    break;
                }
                let arrow = if t.out { "→" } else { "←" };
                let generic = t.what == "Testo"
                    || t.what.strip_suffix(" file").is_some_and(|n| n.parse::<u32>().is_ok())
                    || t.what.ends_with(" file)");
                let what = if generic { String::from(justlang::tr(&t.what)) } else { t.what.clone() };
                let line = format!("{arrow} {what} · {}", t.peer);
                justlang::raw(|| text::draw(c, Font::Body, x, y, &text::fit(Font::Body, &line, w - 170), ui::text()));
                let mut st = state_text(t);
                if t.state == State::Asking && t.code > 0 {
                    st = format!("Codice {:03} {:03}", t.code / 1000, t.code % 1000);
                }
                // A transfer still going can be stopped, either way (one
                // coming in and waiting is answered in its popup).
                let stoppable = t.state == State::Going || (t.state == State::Asking && t.out);
                let right = if stoppable {
                    let stop = Rect::new(x + w - 26, y - 3, 26, 26);
                    ui::icon_button(c, stop, "x", self.hover == Some(stop));
                    self.hits.push((stop, Hit::Stop(t.id)));
                    x + w - 34
                } else {
                    x + w
                };
                let sw = text::width(Font::Small, &st);
                text::draw(c, Font::Small, right - sw, y + 2, &st, ui::text_dim());
                if t.state == State::Going {
                    let bar = Rect::new(x, y + 24, w, 6);
                    c.fill_round(bar, 3, ui::line());
                    let filled = if t.size > 0 { (bar.w as u64 * t.done.min(t.size) / t.size) as i32 } else { 0 };
                    c.fill_round(Rect::new(bar.x, bar.y, filled.max(6), bar.h), 3, ui::ACCENT);
                }
                y += 40;
            }
        }

        let foot = if self.note.is_empty() { "JustShare per Android e per il browser: share.justapps.it" } else { &self.note };
        text::draw(c, Font::Small, x, area.bottom() - 28, foot, ui::text_faint());

        if let Some(p) = &mut self.picker {
            p.draw(c, area);
        }
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        if let Some(p) = &mut self.picker {
            match p.press(ax, ay, double, area) {
                Picked::Nothing => {}
                Picked::Cancel => {
                    self.picker = None;
                    self.send_to = None;
                }
                Picked::Open(path) | Picked::Save(path) => self.picked(path),
            }
            return Action::Redraw;
        }
        let Some((_, hit)) = self.hits.iter().find(|(r, _)| r.contains(ax, ay)).cloned() else { return Action::None };
        self.note.clear();
        match hit {
            Hit::Visible => share::set_visible(!share::visible()),
            Hit::Choose => {
                self.send_to = None;
                self.picker = Some(Picker::open("sys:/home", &[]));
            }
            Hit::Clear => share::unstage(),
            Hit::Device(id) => self.send(&id),
            Hit::Stop(id) => share::cancel(id),
        }
        Action::Redraw
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        if let Some(p) = &mut self.picker {
            return p.hover(at.map(|(x, y)| (area.x + x, area.y + y)), area);
        }
        let h = at.and_then(|(x, y)| self.hits.iter().find(|(r, _)| r.contains(area.x + x, area.y + y)).map(|(r, _)| *r));
        let changed = h != self.hover;
        self.hover = h;
        changed
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        if let Some(p) = &mut self.picker {
            match p.key(ev) {
                Picked::Cancel => {
                    self.picker = None;
                    self.send_to = None;
                }
                Picked::Open(path) | Picked::Save(path) => self.picked(path),
                Picked::Nothing => {}
            }
            return Action::Redraw;
        }
        Action::None
    }

    fn scroll(&mut self, lines: i32) -> bool {
        match &mut self.picker {
            Some(p) => p.scroll(lines),
            None => false,
        }
    }

    fn tick(&mut self) -> bool {
        self.picker.is_none() && Self::state() != self.shown
    }
}

trait Shown {
    fn ended_or_going(&self) -> bool;
}

impl Shown for share::Transfer {
    /// Worth a ring on the device's circle.
    fn ended_or_going(&self) -> bool {
        matches!(self.state, State::Asking | State::Going | State::Done)
    }
}

// ---------------------------------------------------------------------------
// The popup: accept what a device sends?

const WIDTH: i32 = 400;
const ICON: i32 = 64;
const BUTTON_H: i32 = 44;

/// The last offer a popup was opened for.
static SHOWN: AtomicU32 = AtomicU32::new(0);

/// A popup for a new offer, if there is one.
pub fn take_new() -> Vec<Box<dyn App>> {
    let Some(o) = share::offer() else { return Vec::new() };
    if SHOWN.swap(o.id, Ordering::Relaxed) == o.id {
        return Vec::new();
    }
    alloc::vec![Box::new(Incoming { offer: o, hover: None }) as Box<dyn App>]
}

struct Incoming {
    offer: share::Offer,
    hover: Option<usize>,
}

struct Layout {
    icon: Rect,
    question: Vec<String>,
    question_y: i32,
    items: Vec<String>,
    items_y: i32,
    code_y: i32,
    detail: Vec<String>,
    detail_y: i32,
    buttons: [Rect; 2],
}

impl Incoming {
    fn question(&self) -> String {
        let o = &self.offer;
        let what = match o.files.len() {
            0 => String::from(justlang::tr("vuole condividere un testo")),
            1 => String::from(justlang::tr("vuole condividere un file")),
            n => String::from(justlang::tr(&format!("vuole condividere {n} file"))),
        };
        format!("{} {what}", o.from)
    }

    fn items(&self) -> Vec<String> {
        let o = &self.offer;
        let mut v: Vec<String> = o.files.iter().take(3).map(|(n, s)| format!("{n} · {}", Size(*s))).collect();
        if o.files.len() > 3 {
            v.push(String::from(justlang::tr(&format!("e altri {}", o.files.len() - 3))));
        }
        if let Some(t) = &o.text {
            let one: String = t.chars().map(|c| if c.is_control() { ' ' } else { c }).take(80).collect();
            v.push(format!("“{}”", one.trim()));
        }
        v
    }

    fn layout(&self, area: Rect) -> Layout {
        let inner = area.w - 2 * PAD;
        let icon = Rect::new(area.x + (area.w - ICON) / 2, area.y + PAD, ICON, ICON);
        let q = self.question();
        let question = justlang::raw(|| text::wrap(Font::Heading, &q, inner));
        let ql = text::metrics(Font::Heading).0 + 6;
        let question_y = icon.bottom() + 18;
        let mut y = question_y + question.len() as i32 * ql + 6;
        let items: Vec<String> = self.items().iter().map(|s| justlang::raw(|| text::fit(Font::Small, s, inner))).collect();
        let items_y = y;
        y += items.len() as i32 * 19 + 12;
        let code_y = y;
        y += text::metrics(Font::Title).0 + 8;
        let detail = text::wrap(Font::Small, "Accetta solo se l'altro dispositivo mostra lo stesso codice. I file vanno in Scaricati.", inner);
        let detail_y = y;
        y += detail.len() as i32 * 19 + 18;
        let half = (inner - 10) / 2;
        let buttons = [Rect::new(area.x + PAD, y, half, BUTTON_H), Rect::new(area.x + PAD + half + 10, y, half, BUTTON_H)];
        Layout { icon, question, question_y, items, items_y, code_y, detail, detail_y, buttons }
    }

    fn still_asked(&self) -> bool {
        share::offer().is_some_and(|o| o.id == self.offer.id)
    }
}

impl App for Incoming {
    fn title(&self) -> String {
        String::from("JustShare")
    }

    fn icon(&self) -> &str {
        "share"
    }

    fn kind(&self) -> &'static str {
        "prompt"
    }

    fn size(&self) -> (i32, i32) {
        let l = self.layout(Rect::new(0, 0, WIDTH, 0));
        (WIDTH, l.buttons[0].bottom() + PAD - 4)
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        let l = self.layout(area);
        res::draw_icon(c, "share", ICON, l.icon.x, l.icon.y);
        let cx = area.x + area.w / 2;
        let ql = text::metrics(Font::Heading).0 + 6;
        let _raw = justlang::Raw::begin();
        for (i, line) in l.question.iter().enumerate() {
            text::draw_centered(c, Font::Heading, cx, l.question_y + i as i32 * ql, line, ui::text());
        }
        for (i, line) in l.items.iter().enumerate() {
            text::draw_centered(c, Font::Small, cx, l.items_y + i as i32 * 19, line, ui::text_dim());
        }
        drop(_raw);
        let code = format!("{:03} {:03}", self.offer.code / 1000, self.offer.code % 1000);
        text::draw_centered(c, Font::Title, cx, l.code_y, &code, ui::text());
        for (i, line) in l.detail.iter().enumerate() {
            text::draw_centered(c, Font::Small, cx, l.detail_y + i as i32 * 19, line, ui::text_faint());
        }
        ui::button(c, l.buttons[0], "Rifiuta", false, self.hover == Some(0));
        ui::button(c, l.buttons[1], "Accetta", true, self.hover == Some(1));
    }

    fn press(&mut self, x: i32, y: i32, _double: bool, area: Rect) -> Action {
        let l = self.layout(area);
        if let Some(i) = l.buttons.iter().position(|b| b.contains(area.x + x, area.y + y)) {
            share::answer(self.offer.id, i == 1);
        }
        Action::Redraw
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let l = self.layout(area);
        let h = at.and_then(|(x, y)| l.buttons.iter().position(|b| b.contains(area.x + x, area.y + y)));
        let changed = h != self.hover;
        self.hover = h;
        changed
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        match ev.key {
            Key::Escape => share::answer(self.offer.id, false),
            _ => return Action::None,
        }
        Action::Redraw
    }

    fn close(&mut self) {
        if self.still_asked() {
            share::answer(self.offer.id, false);
        }
    }

    fn alive(&self) -> bool {
        self.still_asked()
    }
}
