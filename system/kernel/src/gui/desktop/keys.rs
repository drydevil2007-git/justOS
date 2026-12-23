//! The system's shortcuts with the logo key (the Just key, Windows on most
//! keyboards): Just+Q closes the app, Just+W the window, and so on. Held
//! alone, the key shows a panel with every shortcut of the app in front.

use super::{Desktop, Looper};
use crate::dev::input::{self, Key, KeyEvent};
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui;
use crate::gui::wm;
use alloc::string::String;
use alloc::vec::Vec;

/// How long the logo key is held alone before the panel comes.
const HOLD_MS: u64 = 900;

const COL_W: i32 = 300;
const ROW_H: i32 = 28;
const HEAD_H: i32 = 32;
const GAP: i32 = 16;
const PAD: i32 = 28;
const TOP: i32 = 76;

/// The panel of shortcuts.
pub(super) struct Cheat {
    title: String,
    /// Each group: its name, then (what it does, its keys).
    groups: Vec<(String, Vec<(String, String)>)>,
    /// Where each group goes: (column, y from the top of the columns).
    places: Vec<(i32, i32)>,
    pub(super) rect: Rect,
}

/// The shortcuts of the system, the same in every app.
fn system_groups() -> Vec<(String, Vec<(String, String)>)> {
    let g =
        |name: &str, rows: &[(&str, &str)]| (String::from(name), rows.iter().map(|(a, b)| (String::from(*a), String::from(*b))).collect());
    alloc::vec![
        g(
            "Finestra",
            &[
                ("Chiudi la finestra", "Just+W"),
                ("Chiudi l'app", "Just+Q"),
                ("Riduci nel dock", "Just+M"),
                ("Schermo intero", "Just+F"),
                ("Affianca", "Just+Sinistra, Destra"),
                ("Ingrandisci, ripristina", "Just+Su, Giù"),
                ("Il primo menu", "F10"),
            ]
        ),
        g(
            "Sistema",
            &[
                ("Cerca e apri", "Just+Spazio"),
                ("Desktop e finestre", "Just+Tab"),
                ("Finestra successiva", "Alt+Tab"),
                (justlang::app_name("File"), "Just+E"),
                ("Impostazioni", "Just+,"),
                ("Queste scorciatoie", "Just+K"),
                ("Blocca", "Just+L"),
                ("Mostra la scrivania", "Just+D"),
                ("Chiudi la finestra", "Alt+F4"),
                ("Gestione attività", "Ctrl+Maiusc+Esc"),
                ("Strumento di cattura", "Just+Maiusc+S"),
                ("Emoji e simboli", "Just+."),
                ("Cronologia degli appunti", "Just+V"),
                ("Lente d'ingrandimento", "Just+ +, -, Esc"),
                ("Istantanea dello schermo", "Stamp"),
            ]
        ),
    ]
}

impl Cheat {
    fn new(title: String, menus: Vec<wm::Menu>, area: Rect) -> Cheat {
        let mut groups = Vec::new();
        for m in menus {
            let rows: Vec<(String, String)> =
                m.items.iter().filter_map(|it| it.keys.as_ref().map(|k| (it.label.clone(), wm::keys_label(k)))).collect();
            if !rows.is_empty() {
                groups.push((String::from(m.title), rows));
            }
        }
        groups.extend(system_groups());
        // Groups flow down the columns, as in a newspaper.
        let height = |g: &(String, Vec<(String, String)>)| HEAD_H + g.1.len() as i32 * ROW_H;
        let max_cols = ((area.w - 80 - 2 * PAD + GAP) / (COL_W + GAP)).max(1);
        let total: i32 = groups.iter().map(|g| height(g) + GAP).sum();
        let mut limit = (area.h - 200).clamp(260, 620);
        while total / limit + 1 > max_cols && limit < area.h - 120 {
            limit += 40;
        }
        let mut places = Vec::new();
        let (mut col, mut y, mut tallest) = (0, 0, 0);
        for g in &groups {
            let h = height(g);
            if y > 0 && y + h > limit && col + 1 < max_cols {
                col += 1;
                y = 0;
            }
            places.push((col, y));
            y += h + GAP;
            tallest = tallest.max(y - GAP);
        }
        let cols = col + 1;
        let w = 2 * PAD + cols * COL_W + (cols - 1) * GAP;
        let h = TOP + tallest + PAD;
        let rect = Rect::new(area.x + (area.w - w) / 2, area.y + (area.h - h) / 2 - 20, w, h);
        Cheat { title, groups, places, rect }
    }
}

/// Draws the panel (the theme is on: it follows the windows').
pub(super) fn draw_cheat(c: &mut Canvas, ch: &Cheat) {
    let r = ch.rect;
    ui::drop_shadow(c, r, 26, 24, 90);
    ui::panel(c, r, 26);
    let k = ui::kit();
    k.icon(c, "keyboard", 22, r.x + PAD, r.y + 26, ui::text());
    text::draw(c, Font::Heading, r.x + PAD + 34, r.y + 22, &ch.title, ui::text());
    // The hint at the right, where there is room beside the title.
    let hint = "Tieni premuto Just per vederle";
    if text::width(Font::Heading, &ch.title) + text::width(Font::Small, hint) + 34 + 40 < r.w - 2 * PAD {
        text::draw_right(c, Font::Small, r.right() - PAD, r.y + 30, hint, ui::text_faint());
    }
    let (sh, _) = text::metrics(Font::Small);
    for (g, &(col, gy)) in ch.groups.iter().zip(&ch.places) {
        let x = r.x + PAD + col * (COL_W + GAP);
        let mut y = r.y + TOP + gy;
        text::draw(c, Font::Small, x, y + 6, &justlang::tr(&g.0).to_uppercase(), ui::text_faint());
        c.fill(Rect::new(x, y + HEAD_H - 6, COL_W, 1), ui::line());
        y += HEAD_H;
        for (what, keys) in &g.1 {
            let kw = text::width(Font::Small, keys) + 14;
            let cap = Rect::new(x + COL_W - kw, y + (ROW_H - sh - 8) / 2, kw, sh + 8);
            c.fill_round(cap, 7, ui::cell());
            text::draw(c, Font::Small, cap.x + 7, cap.y + 4, keys, ui::text());
            k.text_fit(c, Font::Body, x, y + ROW_H / 2, COL_W - kw - 12, what, ui::text_dim());
            y += ROW_H;
        }
    }
}

impl Desktop {
    /// A key with the logo key held.
    pub(super) fn shortcut(&mut self, l: &mut Looper, k: KeyEvent) {
        if self.sh.ending.is_some() || self.sh.locked {
            return;
        }
        let ch = match k.key {
            Key::Char(ch) => Some(ch.to_ascii_lowercase()),
            _ => None,
        };
        if ch != Some('k') {
            self.close_cheat(l);
        }
        match k.key {
            // The logo key's own keys, made by the keyboard's driver.
            Key::Overview | Key::PrevDesktop | Key::NextDesktop | Key::PrintScreen | Key::Lock => return self.key(l, k),
            Key::VolumeUp | Key::VolumeDown | Key::Mute | Key::PlayPause | Key::NextTrack | Key::PrevTrack => return self.key(l, k),
            _ => {}
        }
        if self.overview.is_some() {
            return;
        }
        // The magnifier: Just and + bigger, Just and - smaller, Just and
        // Esc away.
        match (ch, k.key) {
            (Some('+') | Some('='), _) => return crate::gui::magnifier::bigger(),
            (Some('-'), _) => return crate::gui::magnifier::smaller(),
            (_, Key::Escape) if crate::gui::magnifier::on() => return crate::gui::magnifier::set(0),
            _ => {}
        }
        // Just+Maiusc+S: the snipping tool.
        if k.shift && ch == Some('s') {
            return self.start_snip(l);
        }
        match ch {
            Some(' ') => return self.toggle_launcher(l),
            Some('k') | Some('/') => {
                if self.cheat.is_some() {
                    self.close_cheat(l);
                } else {
                    let id = self.focused();
                    self.open_cheat(l, id);
                }
                return;
            }
            Some('e') => return self.open_id(l, "files"),
            // As the Windows key: L locks, D shows the desktop (and again
            // brings the windows back).
            Some('l') => return self.lock_screen(l),
            Some('d') => return self.show_desktop(l),
            // Emoji and symbols; the clipboard's history, in the bar.
            Some('.') | Some(';') => return self.toggle_picker(l, "picker-emoji"),
            Some('v') => return self.toggle_clips(l),
            Some(',') => return self.open_id(l, "settings"),
            _ => {}
        }
        if self.sh.bar.state == justshell::bar::BarState::Launch {
            return;
        }
        let Some(id) = self.focused() else { return };
        self.close_popup(l);
        match (ch, k.key) {
            (Some('q'), _) => self.quit_app(l, id),
            (Some('w'), _) => self.close_window(l, id),
            (Some('m'), _) => self.minimize(l, id),
            (Some('f'), _) => self.full(l, id),
            (_, Key::Up) => {
                if self.window(id).is_some_and(|w| w.app.resizable() && w.mode.free()) {
                    self.zoom(l, id);
                }
            }
            (_, Key::Down) => self.unsnap(l, id),
            (_, Key::Left | Key::Right) if self.window(id).is_some_and(|w| w.app.resizable()) => {
                if let Some(zone) = self.snap_named(id, k.key) {
                    self.snap(l, id, zone);
                }
            }
            _ => {}
        }
    }

    /// Opens the panel of emoji and the clipboard (`id` says on which tab),
    /// or closes it.
    pub(super) fn toggle_picker(&mut self, l: &mut Looper, id: &'static str) {
        self.close_popup(l);
        if let Some(w) = self.windows.iter().find(|w| w.app.kind() == "picker").map(|w| w.id) {
            return self.close_window(l, w);
        }
        self.open_id(l, id);
    }

    /// Minimises every window of this desktop; with none left, brings back
    /// the ones it minimised.
    pub(super) fn show_desktop(&mut self, l: &mut Looper) {
        self.close_popup(l);
        let space = self.space;
        let shown: Vec<u32> = self.windows.iter().filter(|w| w.shown(space) && !w.app.floating()).map(|w| w.id).collect();
        if shown.is_empty() {
            let back: Vec<u32> = core::mem::take(&mut self.peeked);
            for id in back {
                if self.window(id).is_some_and(|w| w.minimized && w.space == space) {
                    self.raise(l, id);
                }
            }
            return;
        }
        for &id in &shown {
            self.minimize(l, id);
        }
        self.peeked = shown;
    }

    /// Closes every window of window `id`'s app (the same symbol: the
    /// app's), as Quit does on a Mac.
    pub(super) fn quit_app(&mut self, l: &mut Looper, id: u32) {
        let Some(icon) = self.window(id).map(|w| String::from(w.app.icon())) else { return };
        let all: Vec<u32> = self.windows.iter().filter(|w| w.app.icon() == icon).map(|w| w.id).collect();
        for w in all {
            self.close_window(l, w);
        }
    }

    /// Shows the shortcuts of window `id`'s app (and the system's).
    pub(super) fn open_cheat(&mut self, l: &mut Looper, id: Option<u32>) {
        self.close_popup(l);
        let (title, menus) = match id.and_then(|id| self.window(id)) {
            Some(w) => (w.app.title(), w.app.menus()),
            None => (String::from("justOS"), Vec::new()),
        };
        let area = self.main_mon();
        let ch = Cheat::new(title, menus, area);
        l.damage(ui::with_shadow(ch.rect));
        self.cheat = Some(ch);
        self.cheat_held = false;
    }

    pub(super) fn close_cheat(&mut self, l: &mut Looper) {
        if let Some(ch) = self.cheat.take() {
            l.damage(ui::with_shadow(ch.rect));
        }
        self.cheat_held = false;
    }

    /// Ten times a second: the logo key held alone brings the panel, its
    /// release takes it away.
    pub(super) fn cheat_tick(&mut self, l: &mut Looper) {
        let held = input::logo_held();
        if self.cheat.is_some() {
            if self.cheat_held && held.is_none() {
                self.close_cheat(l);
            }
            return;
        }
        if held.is_some_and(|ms| ms >= HOLD_MS)
            && self.overview.is_none()
            && !(self.sh.bar.state == justshell::bar::BarState::Launch)
            && self.sh.ending.is_none()
        {
            let id = self.focused();
            self.open_cheat(l, id);
            self.cheat_held = true;
            // Its release is no longer the logo key alone.
            input::cancel_super();
        }
    }
}
