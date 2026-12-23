//! The desktop's widgets and chips (the model is `justshell::widgets`).
//!
//! Only widgets live on the desktop: the greeting, the calendar, the next
//! events, the reminders, the last note, the song playing, the system, the
//! battery and the disks, each in the sizes it comes in, on a grid that
//! keeps out of the clock, of the chips' corner and of the dock. "Modifica i
//! widget" (the desktop's menu) arranges them: they are dragged to a free
//! place, made bigger or smaller from their corner, taken away with their
//! "−", added from the gallery. They move as the bar does: a spring that
//! goes a little past and comes back (see `justshell::anim`).
//!
//! A folder of the launchpad goes on the desktop too, as a widget with its
//! apps: its card dragged out of the launchpad, or "Aggiungi alla scrivania"
//! (its menu, or the button of the open folder). A click on an app opens it;
//! anywhere else, the folder opens in the launchpad, out of the widget.
//!
//! Chips are what comes and goes: a USB stick plugged in (open it, take it
//! out), a battery almost empty, updates to install, a disk almost full, a
//! Bluetooth device connected. They drop into the top right corner as the
//! bar's notifications drop out of it; under a full-screen app the new one
//! shows for a moment where the clock would be, then goes back.

use super::*;
use crate::sync::IrqLock;
use super::shell::th;
use super::appwidget;
use justgfx::gfx::even;
use justshell::anim::{Curve, Drop, Tween, DROP_MS, EASE, SPRING};
use justshell::round;
use justshell::widgets::{Chip, Chips, Grid, Kind, Layout, Placed, Size as WSize, CHIP_GAP, CHIP_H, CHIP_W};

// The bar's dark glass and its text: full, .62 and .42 white.
const GREEN: u32 = 0xFF30_D158;
const RED: u32 = 0xFFFF_6B61;
const ORANGE: u32 = 0xFFFF_5A14;

/// A widget's corner and the room inside its edge.
const RAD: i32 = 30;
const PAD: i32 = 18;
/// A widget gliding to its place: a little past it and back (just UI's
/// layout spring).
const GLIDE: Curve = Curve::spring(0.84, 10.0);
const GLIDE_MS: u32 = 520;
/// A widget coming (from 0.8 of its size, on the bar's spring) and going.
const POP_MS: u64 = DROP_MS as u64;
const OUT_MS: u64 = 200;
/// The arranging's buttons, where the clock is.
const TOOL_H: i32 = 38;
/// How long a chip that came under a full-screen app stays by the clock.
const PEEK_MS: u64 = 4000;

/// Around a chip, room for its shadow.
pub(super) const CHIP_ROOM: i32 = 40;

/// What a chip says and does.
#[derive(Clone, PartialEq)]
pub(super) struct ChipInfo {
    icon: &'static str,
    title: String,
    text: String,
    act: ChipAct,
}

#[derive(Clone, PartialEq)]
enum ChipAct {
    /// A volume that can be taken out: open it in File; its button ejects it.
    Volume(String),
    Updates,
    Battery,
    Disk,
    Bluetooth,
}

/// A USB stick made up for the screenshots (`desk usb <nome>`).
static FAKE_STICK: IrqLock<Option<String>> = IrqLock::new(None);

pub fn simulate_stick(name: Option<&str>) {
    *FAKE_STICK.lock() = name.map(String::from);
}

/// A widget held: which, where the pointer took it, and whether by its
/// corner (to resize it).
#[derive(Clone, Copy)]
struct Held {
    kind: Kind,
    grab: (i32, i32),
    from: (i32, i32),
    resize: bool,
    moved: bool,
}

/// Arranging the widgets.
struct Edit {
    at: u64,
    /// Done: everything goes back to rest.
    closing: Option<u64>,
    held: Option<Held>,
    /// The gallery, open since then (or closing since then).
    gallery: Option<(u64, bool)>,
    /// Begun by a folder dragged out of the launchpad: done when it is let go.
    auto: bool,
}

/// The widgets, the chips, and what moves among them.
pub(super) struct Desk {
    layout: Layout,
    grid: Grid,
    /// The monitor the grid was made for.
    mon: Rect,
    /// What the layout was read from: the settings' switch and layout.
    read: Option<(bool, Option<String>)>,
    /// Each widget's frame as it moves (x, y, w, h).
    frames: Vec<(Kind, [Tween; 4])>,
    /// Where the moving widgets were at the last frame, to draw the
    /// wallpaper there again (a slow frame can leave a gap behind).
    trail: Vec<Rect>,
    /// Widgets that came a moment ago, and those taken away (with their
    /// frame then).
    born: Vec<(Kind, u64)>,
    gone: Vec<(Placed, Rect, u64)>,
    edit: Option<Edit>,
    chips: Chips<ChipInfo>,
    /// The chip shown by the clock under a full-screen app, since then.
    peek: Option<(String, u64)>,
    /// What is lit under the pointer.
    hot: Option<Hot>,
    /// The second the widgets that change were last drawn again.
    second: u64,
    /// The launchpad's folders and their apps, for the folders' widgets.
    folders: Vec<(String, Vec<apps::Entry>)>,
}

impl Desk {
    pub(super) fn new() -> Desk {
        Desk {
            layout: Layout::default(),
            grid: Grid { cols: 0, rows: 0, kept: Vec::new() },
            mon: Rect::EMPTY,
            read: None,
            frames: Vec::new(),
            trail: Vec::new(),
            born: Vec::new(),
            gone: Vec::new(),
            edit: None,
            chips: Chips::new(),
            peek: None,
            hot: None,
            second: 0,
            folders: Vec::new(),
        }
    }
}

/// What can be pressed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hot {
    Add,
    Done,
    /// A widget's "−", its corner, the widget itself.
    Remove(Kind),
    Corner(Kind),
    Widget(Kind),
    /// An app of a folder's widget (its place in the folder).
    FolderApp(Kind, usize),
    /// The song's buttons.
    Play,
    Next,
    /// A row of the gallery.
    Gallery(Kind),
    /// A chip, and its button.
    Chip(usize),
    ChipBtn(usize),
}

fn ms() -> u64 {
    crate::gui::anim_ms()
}

fn fade(c: u32, a: u32) -> u32 {
    ((((c >> 24) * a.min(255)) / 255) << 24) | (c & 0xFF_FFFF)
}

/// `r` scaled by `k` round its centre.
fn scale_about(r: Rect, k: f32) -> Rect {
    let (w, h) = (round(r.w as f32 * k), round(r.h as f32 * k));
    Rect::new(r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, w, h)
}

/// "12,4 GB".
fn bytes(n: u64) -> String {
    format!("{}", Size(n))
}

/// What should show as chips now (key, chip).
fn wanted_chips() -> Vec<(String, ChipInfo)> {
    let mut v = Vec::new();
    for vol in fs::volumes() {
        if !vol.removable() {
            continue;
        }
        let name = if vol.label.is_empty() { vol.name.clone() } else { vol.label.clone() };
        let (total, _) = vol.space();
        v.push((
            format!("vol:{}", vol.name),
            ChipInfo { icon: "usb", title: name, text: format!("Chiavetta · {}", bytes(total)), act: ChipAct::Volume(vol.name.clone()) },
        ));
    }
    if let Some(name) = FAKE_STICK.lock().clone() {
        v.push((
            String::from("vol:fake"),
            ChipInfo { icon: "usb", title: name, text: String::from("Chiavetta · 16 GB"), act: ChipAct::Volume(String::from("fake")) },
        ));
    }
    if let Some((pct, false)) = crate::acpi::power::battery() {
        if pct <= 15 {
            v.push((
                String::from("battery"),
                ChipInfo {
                    icon: "battery-low",
                    title: format!("Batteria al {pct}%"),
                    text: String::from("Collega l'alimentatore"),
                    act: ChipAct::Battery,
                },
            ));
        }
    }
    let n = crate::appupdate::pending_count();
    if n > 0 {
        let title = if n == 1 { String::from("1 aggiornamento") } else { format!("{n} aggiornamenti") };
        v.push((
            String::from("updates"),
            ChipInfo { icon: "download", title, text: String::from("Pronti da installare"), act: ChipAct::Updates },
        ));
    }
    if let Some(sys) = fs::volume("sys") {
        let (total, free) = sys.space();
        if total > 0 && free * 100 / total < 10 {
            v.push((
                String::from("disk"),
                ChipInfo {
                    icon: "hard-drive",
                    title: String::from("Disco quasi pieno"),
                    text: format!("Liberi {}", bytes(free)),
                    act: ChipAct::Disk,
                },
            ));
        }
    }
    for d in crate::bt::devices().into_iter().filter(|d| d.connected) {
        v.push((
            format!("bt:{}", d.addr),
            ChipInfo { icon: "bluetooth", title: d.name.clone(), text: String::from("Connesso"), act: ChipAct::Bluetooth },
        ));
    }
    v
}

impl Desktop {
    // ------------------------------------------------------------------
    // Where things are

    /// The clock's place and the arranging's buttons, which no widget
    /// covers (relative to the monitor).
    fn clock_keep(&self, m: Rect) -> (i32, i32, i32, i32) {
        // As wide as the clock can get (the widest time and date, not the
        // ones of now: no widget is ever under it), or as the buttons that
        // take its place; down to the desktops' dots when there are some.
        let widest_time = ["00:00", "20:00", "22:22", "88:88"].iter().map(|t| text::width(Font::Clock22, t)).max().unwrap_or(0);
        let mut widest_date = 0;
        for wd in WEEKDAYS_SHORT {
            for mo in MONTHS_SHORT {
                widest_date = widest_date.max(text::width(Font::Clock22, &format!("{} 28 {}", capitalize(wd), capitalize(mo))));
            }
        }
        let w = (widest_time + 18 + widest_date + 32).max(self.tool_w()) + 8;
        let cb = self.clock_btn();
        let bottom = self.spaces_btn().map_or(cb.bottom(), |s| s.bottom()).max(cb.bottom());
        (m.w / 2 - w / 2, cb.y - m.y - 4, w, bottom - cb.y + 12)
    }

    fn tool_w(&self) -> i32 {
        text::width(Font::Strong15, "Aggiungi widget") + 56 + 8 + text::width(Font::Strong15, "Fine") + 36
    }

    /// The arranging's buttons: add, done.
    fn tool_btns(&self) -> [Rect; 2] {
        let m = self.main_mon();
        let aw = text::width(Font::Strong15, "Aggiungi widget") + 56;
        let dw = text::width(Font::Strong15, "Fine") + 36;
        let x = m.x + m.w / 2 - (aw + 8 + dw) / 2;
        let y = self.clock_btn().y;
        [Rect::new(x, y, aw, TOOL_H), Rect::new(x + aw + 8, y, dw, TOOL_H)]
    }

    /// A placed widget's rectangle on the screen.
    fn place_rect(&self, p: &Placed) -> Rect {
        let m = self.desk.mon;
        let (x, y, w, h) = self.desk.grid.rect(p);
        Rect::new(m.x + x, m.y + y, w, h)
    }

    /// Where widget `kind` is drawn now (it may be on its way).
    fn frame_of(&self, kind: Kind, now: u64) -> Option<Rect> {
        let (_, f) = self.desk.frames.iter().find(|(k, _)| *k == kind)?;
        let v = |i: usize| round(f[i].value(now));
        Some(Rect::new(v(0), v(1), v(2).max(1), v(3).max(1)))
    }

    fn widgets_on(&self) -> bool {
        settings::get().widgets && !self.desk.layout.items.is_empty()
    }

    fn editing(&self) -> bool {
        self.desk.edit.as_ref().is_some_and(|e| e.closing.is_none())
    }

    /// How far the arranging has come in (0..1, past 1 on the spring).
    fn edit_k(&self, now: u64) -> f32 {
        match &self.desk.edit {
            None => 0.0,
            Some(Edit { closing: Some(c), .. }) => 1.0 - EASE.eval(((now - c) as f32 / OUT_MS as f32).min(1.0)),
            Some(e) => SPRING.eval(((now - e.at) as f32 / POP_MS as f32).min(1.0)),
        }
    }

    /// The gallery: where it is, and its rows.
    fn gallery_rect(&self) -> (Rect, Vec<(Rect, Kind)>) {
        let m = self.main_mon();
        let apps = appwidget::all().into_iter().filter_map(|w| Kind::app(&w.app_id));
        let kinds: Vec<Kind> = Kind::ALL.into_iter().chain(apps).filter(|k| !self.desk.layout.has(*k)).collect();
        let w = 420;
        let row = 64;
        let h = 72 + (kinds.len().max(1) as i32) * row + 12;
        // Under the buttons: its rows stay where they are as it gets shorter.
        let top = self.tool_btns()[0].bottom() + 18;
        let r = Rect::new(m.x + m.w / 2 - w / 2, top, w, h);
        let rows = kinds.iter().enumerate().map(|(i, k)| (Rect::new(r.x + 10, r.y + 66 + i as i32 * row, w - 20, row - 4), *k)).collect();
        (r, rows)
    }

    /// The chips in the corner: each one's shape now and its drop.
    fn chip_rects(&self, now: u64) -> Vec<(usize, Rect, Drop)> {
        let m = self.main_mon();
        let corner = justshell::widgets::chips_corner(m.w);
        let right = m.x + corner.0 + corner.2;
        let mut out = Vec::new();
        let placed = self.desk.chips.placed(now);
        for (c, d, slot) in placed.iter() {
            let Some(i) = self.desk.chips.list.iter().position(|x| x.key == c.key) else { continue };
            if self.desk.peek.as_ref().is_some_and(|(k, _)| *k == c.key) && self.full_screen() {
                continue;
            }
            let r = chip_shape(right, m.y + corner.1 + round(slot * (CHIP_H + CHIP_GAP) as f32), *d, true);
            out.push((i, r, *d));
            if out.len() >= justshell::widgets::CHIPS_SHOWN {
                break;
            }
        }
        out
    }

    /// A window is over part of `r`: a chip there is solid, not glass.
    fn under_window(&self, r: Rect) -> bool {
        self.windows.iter().any(|w| w.shown(self.space) && w.rect.overlaps(&r))
    }

    /// The chips in the corner as they are drawn now: where, and whether
    /// solid.
    pub(super) fn chips_look(&self) -> Vec<(Rect, bool)> {
        self.chip_rects(ms()).into_iter().map(|(_, r, _)| (r, self.under_window(r))).collect()
    }

    /// The chip by the clock under a full-screen app: which, its shape and
    /// its drop.
    fn peek_rect(&self, now: u64) -> Option<(usize, Rect, Drop)> {
        let (key, at) = self.desk.peek.as_ref()?;
        if !self.full_screen() {
            return None;
        }
        let i = self.desk.chips.list.iter().position(|c| c.key == *key)?;
        let t = now.saturating_sub(*at);
        let d = if t < PEEK_MS {
            Drop::out(t.min(DROP_MS as u64) as u32)
        } else {
            Drop::back((t - PEEK_MS).min(DROP_MS as u64) as u32, Drop::out(DROP_MS))
        };
        let m = self.main_mon();
        let mid = m.x + m.w / 2 + CHIP_W / 2;
        Some((i, chip_shape(mid, m.y + 12, d, false), d))
    }

    // ------------------------------------------------------------------
    // Keeping up

    /// The grid for the primary monitor, and the layout from the settings
    /// when they changed. Called on every tick.
    pub(super) fn desk_tick(&mut self, l: &mut Looper) {
        let now = ms();
        let m = self.main_mon();
        let s = settings::get();
        let read = Some((s.widgets, s.desk.clone()));
        let keep = self.clock_keep(m);
        if m != self.desk.mon || read != self.desk.read || self.desk.grid.kept.first() != Some(&keep) {
            let fresh = self.desk.read.is_none();
            self.damage_widgets(l);
            self.desk.mon = m;
            self.desk.grid = Grid::new(m.w, m.h, keep);
            self.desk.layout = match &s.desk {
                Some(d) => Layout::parse(d, &self.desk.grid),
                None => Layout::first(&self.desk.grid),
            };
            self.desk.read = read;
            if fresh {
                self.desk.frames.clear();
            }
            self.desk_refresh_folders();
            self.desk_retarget(now, false);
            self.damage_widgets(l);
        }
        // The widgets that change by themselves, and the chips.
        let second = now / 1000;
        if second != self.desk.second {
            self.desk.second = second;
            // Apps' widgets: their files, written again when they change.
            if second % 2 == 0 && appwidget::refresh() {
                self.damage_widgets(l);
                if self.gallery_open() {
                    self.damage_edit(l);
                }
            }
            let playing = self.playing().is_some_and(|p| p.2);
            for p in self.desk.layout.items.clone() {
                let every = match p.kind {
                    Kind::Music if playing => 1,
                    Kind::System | Kind::Battery | Kind::Storage | Kind::Music => 5,
                    _ => 0,
                };
                if every > 0 && second % every == 0 {
                    l.damage(self.place_rect(&p).grow(2));
                }
            }
            let before: Vec<String> = self.desk.chips.list.iter().map(|c| c.key.clone()).collect();
            if self.desk.chips.sync(now, wanted_chips()) {
                // A new one under a full-screen app shows by the clock.
                let new =
                    self.desk.chips.list.iter().rev().find(|c| c.gone_at.is_none() && !before.contains(&c.key)).map(|c| c.key.clone());
                if let Some(k) = &new {
                    crate::info!("desk", "chip {k}{}", if self.full_screen() { " (by the clock)" } else { "" });
                }
                if let (Some(k), true) = (new, self.full_screen()) {
                    self.desk.peek = Some((k, now));
                }
                self.damage_chips(l);
            }
        }
        if self.desk.peek.as_ref().is_some_and(|(_, at)| now >= at + PEEK_MS + DROP_MS as u64) {
            self.desk.peek = None;
            self.damage_peek(l);
        }
    }

    /// The minute changed: the greeting, the calendar, the events.
    pub(super) fn desk_minute(&mut self, l: &mut Looper) {
        self.desk_refresh_folders();
        self.damage_widgets(l);
    }

    /// The folders' apps again (apps come and go), if a folder is shown.
    fn desk_refresh_folders(&mut self) {
        if self.desk.layout.items.iter().any(|p| p.kind.folder_name().is_some()) {
            self.desk.folders = self.library_now();
        }
    }

    /// The apps of folder `name` (none if it is gone).
    fn folder_apps(&self, name: &str) -> &[apps::Entry] {
        self.desk.folders.iter().find(|f| f.0 == name).map_or(&[], |f| &f.1[..])
    }

    /// Folder `name` has its widget on the desktop.
    pub(super) fn folder_pinned(&self, name: &str) -> bool {
        Kind::folder(name).is_some_and(|k| self.desk.layout.has(k))
    }

    /// "Aggiungi alla scrivania": folder `name` as a widget, where there is
    /// room.
    pub(super) fn pin_folder(&mut self, l: &mut Looper, name: &str) -> bool {
        let Some(kind) = Kind::folder(name) else { return false };
        if !settings::get().widgets {
            settings::update(|s| s.widgets = true);
        }
        self.desk_tick(l);
        if self.desk.layout.has(kind) {
            return true;
        }
        let grid = self.desk.grid.clone();
        if !self.desk.layout.add(&grid, kind) {
            self.no_room(l);
            return false;
        }
        self.desk.folders = self.library_now();
        self.desk_retarget(ms(), true);
        self.save_layout();
        self.damage_widgets(l);
        true
    }

    /// "Togli dalla scrivania".
    pub(super) fn unpin_folder(&mut self, l: &mut Looper, name: &str) {
        if let Some(k) = Kind::folder(name) {
            self.take_away(l, k);
        }
    }

    fn no_room(&mut self, l: &mut Looper) {
        self.notify(
            l,
            String::from("Widget"),
            String::from("Non c'è più spazio sulla scrivania: togli un widget o rimpiccioliscilo."),
            String::from("layout-dashboard"),
        );
    }

    /// Widget `k` taken away: it shrinks and fades where it is.
    fn take_away(&mut self, l: &mut Looper, k: Kind) {
        let now = ms();
        if let Some(i) = self.desk.layout.items.iter().position(|p| p.kind == k) {
            let p = self.desk.layout.items[i];
            let r = self.frame_of(k, now).unwrap_or(self.place_rect(&p));
            self.desk.layout.remove(i);
            self.desk.gone.push((p, r, now));
            self.desk_retarget(now, false);
            self.save_layout();
            self.damage_edit(l);
            l.damage(ui::with_shadow(r).grow(14));
        }
    }

    /// A folder's card dragged out of the launchpad: from `from` (the card)
    /// it becomes the folder's widget under the pointer, held as when the
    /// widgets are arranged; let go, it goes to the free place nearest.
    pub(super) fn desk_carry_in(&mut self, l: &mut Looper, name: &str, from: Rect, x: i32, y: i32) {
        let Some(kind) = Kind::folder(name) else { return };
        if !settings::get().widgets {
            settings::update(|s| s.widgets = true);
        }
        self.desk_tick(l);
        let now = ms();
        let m = self.desk.mon;
        let new = !self.desk.layout.has(kind);
        if new {
            let (c, r) = kind.first_size().cells();
            let (w, h) = (c * jw_cell(c), r * jw_cell(r));
            let (col, row) = self.desk.grid.cell_near(x - m.x - w / 2, y - m.y - h / 2);
            let grid = self.desk.grid.clone();
            if !self.desk.layout.add_near(&grid, kind, col, row) {
                self.no_room(l);
                return;
            }
            self.desk.folders = self.library_now();
            self.desk_retarget(now, false);
        }
        let Some(p) = self.desk.layout.items.iter().find(|p| p.kind == kind).copied() else { return };
        let to = self.place_rect(&p);
        let grab = (to.w / 2, to.h / 2);
        if let Some((_, f)) = self.desk.frames.iter_mut().find(|(k, _)| *k == kind) {
            if new {
                // It was the card: it grows into the widget.
                *f = [from.x, from.y, from.w, from.h].map(|v| Tween::at(v as f32, GLIDE_MS, GLIDE));
                f[2].set_along(now, 0, to.w as f32, GLIDE);
                f[3].set_along(now, 0, to.h as f32, GLIDE);
            }
            f[0].jump((x - grab.0) as f32);
            f[1].jump((y - grab.1) as f32);
        }
        let held = Held { kind, grab, from: (x, y), resize: false, moved: true };
        match self.desk.edit.as_mut() {
            Some(e) if e.closing.is_none() => e.held = Some(held),
            _ => self.desk.edit = Some(Edit { at: now, closing: None, held: Some(held), gallery: None, auto: true }),
        }
        l.damage(self.clock_zone());
        self.damage_edit(l);
        l.damage(ui::with_shadow(from).grow(14));
    }

    /// Each widget's frame glides to its place (or is there at once).
    fn desk_retarget(&mut self, now: u64, born: bool) {
        let items = self.desk.layout.items.clone();
        self.desk.frames.retain(|(k, _)| items.iter().any(|p| p.kind == *k));
        for p in &items {
            let r = self.place_rect(p);
            let to = [r.x as f32, r.y as f32, r.w as f32, r.h as f32];
            match self.desk.frames.iter_mut().find(|(k, _)| *k == p.kind) {
                Some((_, f)) => {
                    for (t, v) in f.iter_mut().zip(to) {
                        t.set_along(now, 0, v, GLIDE);
                    }
                }
                None => {
                    self.desk.frames.push((p.kind, to.map(|v| Tween::at(v, GLIDE_MS, GLIDE))));
                    if born {
                        self.desk.born.push((p.kind, now));
                    }
                }
            }
        }
    }

    fn save_layout(&mut self) {
        let s = self.desk.layout.to_setting();
        settings::update(|st| {
            st.desk = Some(s.clone());
            st.widgets = true;
        });
        self.desk.read = Some((true, Some(s)));
    }

    fn damage_widgets(&self, l: &mut Looper) {
        let now = ms();
        for p in &self.desk.layout.items {
            l.damage(ui::with_shadow(self.place_rect(p)).grow(14));
            if let Some(f) = self.frame_of(p.kind, now) {
                l.damage(ui::with_shadow(f).grow(14));
            }
        }
    }

    fn damage_chips(&self, l: &mut Looper) {
        let m = self.main_mon();
        let (x, y, w, h) = justshell::widgets::chips_corner(m.w);
        l.damage(Rect::new(m.x + x - 40, m.y + y - 12, w + 60, h + 60));
        self.damage_peek(l);
    }

    fn damage_peek(&self, l: &mut Looper) {
        let m = self.main_mon();
        l.damage(Rect::new(m.x + m.w / 2 - CHIP_W / 2 - 40, m.y, CHIP_W + 80, CHIP_H + 60));
    }

    fn damage_edit(&self, l: &mut Looper) {
        // The free cells, shown while arranging.
        let m = self.desk.mon;
        let (x, y, w, h) = self.desk.grid.bounds();
        l.damage(Rect::new(m.x + x, m.y + y, w, h).grow(4));
        l.damage(self.clock_zone().union(&self.tool_btns()[0].union(&self.tool_btns()[1]).grow(30)));
        let (g, _) = self.gallery_rect();
        l.damage(ui::with_shadow(g).grow(30));
        self.damage_widgets(l);
    }

    pub(super) fn desk_animating(&self) -> bool {
        let now = ms();
        self.desk.frames.iter().any(|(_, f)| f.iter().any(|t| t.moving(now)))
            || self.desk.born.iter().any(|(_, at)| now < at + POP_MS)
            || !self.desk.gone.is_empty()
            || self.desk.chips.moving(now)
            || self.desk.peek.is_some()
            || self.desk.edit.as_ref().is_some_and(|e| {
                now < e.at + POP_MS || e.closing.is_some() || e.held.is_some() || e.gallery.is_some_and(|(at, _)| now < at + POP_MS)
            })
    }

    /// A frame: what moves is drawn again.
    pub(super) fn desk_frame(&mut self, l: &mut Looper) {
        let now = ms();
        let moving = self.desk.frames.iter().any(|(_, f)| f.iter().any(|t| t.moving(now) || now < t.end() + 40));
        for r in core::mem::take(&mut self.desk.trail) {
            l.damage(r);
        }
        if moving || self.desk.born.iter().any(|(_, at)| now < at + POP_MS + 40) || !self.desk.gone.is_empty() {
            self.damage_widgets(l);
            if moving {
                self.desk.trail = self.desk.frames.iter().filter_map(|(k, _)| self.frame_of(*k, now)).map(|f| ui::with_shadow(f).grow(14)).collect();
            }
            for (p, r, _) in &self.desk.gone {
                let _ = p;
                l.damage(ui::with_shadow(*r).grow(14));
            }
        }
        self.desk.born.retain(|(_, at)| now < at + POP_MS + 60);
        self.desk.gone.retain(|(_, _, at)| now < at + OUT_MS + 40);
        if self.desk.chips.moving(now) {
            self.damage_chips(l);
        }
        if self.desk.peek.is_some() {
            self.damage_peek(l);
        }
        if let Some(e) = &self.desk.edit {
            if now < e.at + POP_MS + 40 || e.closing.is_some() || e.gallery.is_some_and(|(at, _)| now < at + POP_MS + 40) {
                self.damage_edit(l);
            }
            if e.closing.is_some_and(|c| now >= c + OUT_MS) {
                self.desk.edit = None;
                self.damage_edit(l);
                l.damage(self.clock_zone());
            } else if let Some((at, false)) = e.gallery {
                if now >= at + OUT_MS {
                    if let Some(e) = self.desk.edit.as_mut() {
                        e.gallery = None;
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Arranging

    /// "Modifica i widget": the widgets show their handles, the clock
    /// gives way to the buttons.
    pub(super) fn edit_widgets(&mut self, l: &mut Looper) {
        if !settings::get().widgets {
            settings::update(|s| s.widgets = true);
        }
        self.desk_tick(l);
        self.desk.edit = Some(Edit { at: ms(), closing: None, held: None, gallery: None, auto: false });
        if self.desk.layout.items.is_empty() {
            self.open_gallery();
        }
        l.damage(self.clock_zone());
        self.damage_edit(l);
    }

    fn end_edit(&mut self, l: &mut Looper) {
        if let Some(e) = self.desk.edit.as_mut() {
            e.closing = Some(ms());
            e.held = None;
            if let Some((_, true)) = e.gallery {
                e.gallery = Some((ms(), false));
            }
        }
        self.damage_edit(l);
    }

    fn open_gallery(&mut self) {
        if let Some(e) = self.desk.edit.as_mut() {
            e.gallery = Some((ms(), true));
        }
    }

    fn gallery_open(&self) -> bool {
        self.desk.edit.as_ref().is_some_and(|e| matches!(e.gallery, Some((_, true))))
    }

    /// What is under the pointer.
    fn desk_hit(&self, x: i32, y: i32) -> Option<Hot> {
        let now = ms();
        if self.editing() {
            if self.gallery_open() {
                let (g, rows) = self.gallery_rect();
                if g.contains(x, y) {
                    return rows.into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, k)| Hot::Gallery(k));
                }
            }
            let [add, done] = self.tool_btns();
            if add.contains(x, y) {
                return Some(Hot::Add);
            }
            if done.contains(x, y) {
                return Some(Hot::Done);
            }
        }
        if let Some((i, r, _)) = self.peek_rect(now) {
            if r.contains(x, y) {
                return Some(if chip_btn(r).contains(x, y) { Hot::ChipBtn(i) } else { Hot::Chip(i) });
            }
        }
        None
    }

    /// What is under the pointer on the desktop itself (no window there).
    fn desk_hit_under(&self, x: i32, y: i32) -> Option<Hot> {
        let now = ms();
        if self.sh.locked || self.full_screen() {
            return None;
        }
        for (i, r, _) in self.chip_rects(now) {
            if r.contains(x, y) {
                return Some(if chip_btn(r).contains(x, y) { Hot::ChipBtn(i) } else { Hot::Chip(i) });
            }
        }
        if !self.widgets_on() && !self.editing() {
            return None;
        }
        for p in self.desk.layout.items.iter().rev() {
            let r = self.place_rect(p);
            if self.editing() {
                if badge(r).grow(4).contains(x, y) {
                    return Some(Hot::Remove(p.kind));
                }
                if p.kind.sizes().len() > 1 && corner(r).contains(x, y) {
                    return Some(Hot::Corner(p.kind));
                }
            }
            if r.contains(x, y) {
                if !self.editing() && p.kind == Kind::Music {
                    let [play, next] = music_btns(r, p.size);
                    if play.contains(x, y) {
                        return Some(Hot::Play);
                    }
                    if next.contains(x, y) && p.size != WSize::Small {
                        return Some(Hot::Next);
                    }
                }
                if let (false, Some(name)) = (self.editing(), p.kind.folder_name()) {
                    let n = self.folder_apps(name).len();
                    if let Some((i, _)) = folder_slots(p.size, r, n).0.into_iter().find(|(_, s)| s.grow(6).contains(x, y)) {
                        return Some(Hot::FolderApp(p.kind, i));
                    }
                }
                return Some(Hot::Widget(p.kind));
            }
        }
        None
    }

    /// A press over the windows (the arranging's buttons, the gallery,
    /// the chip by the clock): true if it was one of those.
    pub(super) fn desk_press_over(&mut self, l: &mut Looper, x: i32, y: i32) -> bool {
        if self.gallery_open() {
            let (g, _) = self.gallery_rect();
            if !g.contains(x, y) {
                if let Some(e) = self.desk.edit.as_mut() {
                    e.gallery = Some((ms(), false));
                }
                self.damage_edit(l);
                return true;
            }
        }
        match self.desk_hit(x, y) {
            Some(h) => {
                self.desk_act(l, h, x, y);
                true
            }
            None => self.gallery_open(),
        }
    }

    /// A press on the desktop where no window is: true if it was a
    /// widget's or a chip's.
    pub(super) fn desk_press_under(&mut self, l: &mut Looper, x: i32, y: i32) -> bool {
        match self.desk_hit_under(x, y) {
            Some(h) => {
                self.desk_act(l, h, x, y);
                true
            }
            None => {
                if self.editing() {
                    // A press on the bare desktop ends the arranging.
                    self.end_edit(l);
                    return true;
                }
                false
            }
        }
    }

    fn desk_act(&mut self, l: &mut Looper, h: Hot, x: i32, y: i32) {
        let now = ms();
        match h {
            Hot::Add => {
                let open = self.gallery_open();
                if let Some(e) = self.desk.edit.as_mut() {
                    e.gallery = Some((now, !open));
                }
                self.damage_edit(l);
            }
            Hot::Done => self.end_edit(l),
            Hot::Gallery(k) => {
                let grid = self.desk.grid.clone();
                if self.desk.layout.add(&grid, k) {
                    self.desk_retarget(now, true);
                    self.save_layout();
                    if let Some(e) = self.desk.edit.as_mut() {
                        e.gallery = Some((now, false));
                    }
                } else {
                    self.no_room(l);
                }
                self.damage_edit(l);
            }
            Hot::Remove(k) => self.take_away(l, k),
            Hot::FolderApp(k, i) => {
                let app = k.folder_name().and_then(|n| self.folder_apps(n).get(i).cloned());
                if let Some(e) = app {
                    self.launch_entry(l, &e);
                }
            }
            Hot::Corner(k) | Hot::Widget(k) if self.editing() => {
                let Some(p) = self.desk.layout.items.iter().find(|p| p.kind == k).copied() else { return };
                let r = self.place_rect(&p);
                if let Some(e) = self.desk.edit.as_mut() {
                    e.held =
                        Some(Held { kind: k, grab: (x - r.x, y - r.y), from: (x, y), resize: matches!(h, Hot::Corner(_)), moved: false });
                }
            }
            Hot::Widget(k) => self.open_widget(l, k),
            Hot::Corner(_) => {}
            Hot::Play => {
                if self.playing().is_some() {
                    self.media(l, wm::Media::Toggle);
                } else {
                    self.open_id(l, "music");
                }
                self.damage_widgets(l);
            }
            Hot::Next => {
                self.media(l, wm::Media::Next);
                self.damage_widgets(l);
            }
            Hot::Chip(i) => {
                let Some(c) = self.desk.chips.list.get(i).cloned() else { return };
                match &c.data.act {
                    ChipAct::Volume(name) if name != "fake" => self.show_in_files(l, &format!("{name}:/")),
                    ChipAct::Volume(_) => self.open_id(l, "files"),
                    ChipAct::Updates => self.open_id(l, "store"),
                    ChipAct::Battery | ChipAct::Bluetooth => {
                        apps::settings_at_look();
                        self.open_id(l, "settings");
                    }
                    ChipAct::Disk => self.open_id(l, "files"),
                }
            }
            Hot::ChipBtn(i) => {
                let Some(c) = self.desk.chips.list.get(i).cloned() else { return };
                if let ChipAct::Volume(name) = &c.data.act {
                    // Taken out: written to the stick first.
                    let ok = if name == "fake" {
                        simulate_stick(None);
                        true
                    } else {
                        fs::unmount(name).is_ok()
                    };
                    let (title, body) = if ok {
                        (format!("{} espulsa", c.data.title), String::from("Ora puoi scollegarla."))
                    } else {
                        (c.data.title.clone(), String::from("Non si può espellere: qualcosa la sta usando."))
                    };
                    self.notify(l, title, body, String::from("usb"));
                    if !ok {
                        return;
                    }
                }
                self.desk.chips.close(now, &c.key);
                self.damage_chips(l);
            }
        }
    }

    /// A widget clicked: the app it comes from.
    fn open_widget(&mut self, l: &mut Looper, k: Kind) {
        match k {
            Kind::Greeting => {}
            Kind::Calendar | Kind::Events => self.open_id(l, "calendar"),
            Kind::Notes => self.open_id(l, "notes"),
            Kind::Reminders => self.open_id(l, "reminders"),
            Kind::System => self.open_id(l, "monitor"),
            Kind::Storage => self.open_id(l, "files"),
            Kind::Battery => {
                apps::settings_at_look();
                self.open_id(l, "settings");
            }
            Kind::Music => match self.playing().map(|p| p.5) {
                Some(id) => self.raise(l, id),
                None => self.open_id(l, "music"),
            },
            Kind::App(id) => {
                if let Some(p) = appwidget::app_of(id.as_str()) {
                    let launch = if p.gui { apps::Launch::Spawn(crate::store::program_path(&p)) } else { apps::Launch::Run(p.open.clone()) };
                    let e = apps::Entry { icon: apps::package_icon(&p.id), name: p.name.clone(), launch, group: String::new() };
                    self.launch_entry(l, &e);
                }
            }
            // The folder opens in the launchpad, out of its widget.
            Kind::Folder(name) => {
                let from = self.frame_of(k, ms()).unwrap_or(Rect::EMPTY);
                self.open_folder_named(l, name.as_str(), from);
            }
        }
    }

    /// The pointer moved: a widget held follows it; what is lit changes.
    /// True if the move was the desk's.
    pub(super) fn desk_move(&mut self, l: &mut Looper, x: i32, y: i32) -> bool {
        let held = self.desk.edit.as_ref().and_then(|e| e.held);
        if let Some(mut h) = held {
            if !h.moved && (x - h.from.0).abs() + (y - h.from.1).abs() < 4 {
                return true;
            }
            h.moved = true;
            let now = ms();
            let Some(p) = self.desk.layout.items.iter().find(|p| p.kind == h.kind).copied() else { return true };
            let r = self.place_rect(&p);
            if h.resize {
                // The size whose corner is nearest the pointer.
                let (w, hh) = (x - r.x + CORNER_GRAB, y - r.y + CORNER_GRAB);
                let best = p.kind.sizes().iter().copied().min_by_key(|s| {
                    let (c, rr) = s.cells();
                    let (sw, sh) = (c * jw_cell(c), rr * jw_cell(rr));
                    (sw - w).abs() + (sh - hh).abs()
                });
                if let Some(s) = best.filter(|s| *s != p.size) {
                    let grid = self.desk.grid.clone();
                    if let Some(i) = self.desk.layout.items.iter().position(|q| q.kind == h.kind) {
                        if self.desk.layout.resize(&grid, i, s) {
                            self.desk_retarget(now, false);
                        }
                    }
                }
            } else {
                // The widget follows the pointer; the others make no room
                // (it goes to the nearest free place when let go).
                let at = (x - h.grab.0, y - h.grab.1);
                if let Some((_, f)) = self.desk.frames.iter_mut().find(|(k, _)| *k == h.kind) {
                    f[0].jump(at.0 as f32);
                    f[1].jump(at.1 as f32);
                }
            }
            if let Some(e) = self.desk.edit.as_mut() {
                e.held = Some(h);
            }
            self.damage_widgets(l);
            l.damage(Rect::new(x - 400, y - 400, 800, 800));
            return true;
        }
        let hot = if self.desk_hit(x, y).is_some() { self.desk_hit(x, y) } else { None };
        let hot = hot.or_else(|| {
            let on_window = self.windows.iter().any(|w| w.shown(self.space) && w.rect.contains(x, y));
            if on_window {
                None
            } else {
                self.desk_hit_under(x, y)
            }
        });
        if hot != self.desk.hot {
            self.desk.hot = hot;
            self.damage_widgets(l);
            self.damage_chips(l);
            if self.desk.edit.is_some() {
                self.damage_edit(l);
            }
        }
        false
    }

    /// The button went up: a widget held goes to the free place nearest.
    pub(super) fn desk_release(&mut self, l: &mut Looper) -> bool {
        let Some(h) = self.desk.edit.as_mut().and_then(|e| e.held.take()) else { return false };
        let now = ms();
        if h.moved && !h.resize {
            if let (Some(i), Some(f)) = (self.desk.layout.items.iter().position(|p| p.kind == h.kind), self.frame_of(h.kind, now)) {
                let m = self.desk.mon;
                let (c, r) = self.desk.grid.cell_near(f.x - m.x, f.y - m.y);
                let grid = self.desk.grid.clone();
                self.desk.layout.move_to(&grid, i, c, r);
            }
        }
        self.desk_retarget(now, false);
        if h.moved {
            self.save_layout();
        }
        self.damage_widgets(l);
        // Brought from the launchpad: it is in its place, that is all.
        if self.desk.edit.as_ref().is_some_and(|e| e.auto) {
            self.end_edit(l);
        }
        true
    }

    pub(super) fn desk_key(&mut self, l: &mut Looper, k: KeyEvent) -> bool {
        if self.editing() && matches!(k.key, Key::Escape | Key::Enter) {
            if self.gallery_open() {
                if let Some(e) = self.desk.edit.as_mut() {
                    e.gallery = Some((ms(), false));
                }
                self.damage_edit(l);
            } else {
                self.end_edit(l);
            }
            return true;
        }
        false
    }

    /// "Mostra / Nascondi i widget".
    pub(super) fn toggle_widgets(&mut self, l: &mut Looper) {
        self.damage_widgets(l);
        settings::update(|s| s.widgets = !s.widgets);
        self.desk_tick(l);
        if settings::get().widgets {
            let now = ms();
            for p in self.desk.layout.items.clone() {
                self.desk.born.push((p.kind, now));
            }
        }
        self.damage_widgets(l);
    }

    pub(super) fn desk_editing(&self) -> bool {
        self.desk.edit.is_some()
    }

    // ------------------------------------------------------------------
    // Drawing

    /// The widgets and the chips, on the wallpaper.
    pub(super) fn draw_desk(&self, c: &mut Canvas, r: Rect) {
        // In the light theme too, as the dock is.
        let was = justkit::color::themed(true);
        self.draw_desk_themed(c, r);
        justkit::color::themed(was);
    }

    fn draw_desk_themed(&self, c: &mut Canvas, r: Rect) {
        let now = ms();
        let held = self.desk.edit.as_ref().and_then(|e| e.held).filter(|h| h.moved && !h.resize).map(|h| h.kind);
        let edit_k = self.edit_k(now);
        let shown = self.widgets_on() || self.desk.edit.is_some();
        if shown {
            // Arranging: the free cells of the grid, faintly.
            if edit_k > 0.01 {
                let a = (edit_k.clamp(0.0, 1.0) * 255.0) as u32;
                let g = &self.desk.grid;
                for row in 0..g.rows {
                    for col in 0..g.cols {
                        if !self.desk.layout.free(g, WSize::Small, col, row, None) {
                            continue;
                        }
                        let cell = self.place_rect(&Placed { kind: Kind::Battery, size: WSize::Small, col, row });
                        if r.overlaps(&cell) {
                            c.fill_squircle(cell, even(RAD), fade(0x0FFF_FFFF, a));
                            c.stroke_squircle(cell, even(RAD), 1, fade(0x24FF_FFFF, a));
                        }
                    }
                }
            }
            // Where the widget held will go.
            if let Some(k) = held {
                if let (Some(i), Some(f)) = (self.desk.layout.items.iter().position(|p| p.kind == k), self.frame_of(k, now)) {
                    let p = self.desk.layout.items[i];
                    let m = self.desk.mon;
                    let (cc, rr) = self.desk.grid.cell_near(f.x - m.x, f.y - m.y);
                    if let Some((c2, r2)) = self.desk.layout.nearest(&self.desk.grid, p.size, cc, rr, Some(i)) {
                        let g = self.place_rect(&Placed { col: c2, row: r2, ..p });
                        c.fill_squircle(g, even(RAD), th::w(0x1FFF_FFFF));
                        c.stroke_squircle(g, even(RAD), 2, th::w(0x59FF_FFFF));
                    }
                }
            }
            for p in &self.desk.layout.items {
                if Some(p.kind) == held {
                    continue;
                }
                let Some(f) = self.frame_of(p.kind, now) else { continue };
                if !r.overlaps(&ui::with_shadow(f).grow(14)) {
                    continue;
                }
                let pop = self.desk.born.iter().find(|(k, _)| *k == p.kind).map(|(_, at)| ((now - at) as f32 / POP_MS as f32).min(1.0));
                let (k, a) = match pop {
                    Some(t) => (0.8 + 0.2 * SPRING.eval(t), EASE.eval((t * 2.0).min(1.0))),
                    None => (1.0, 1.0),
                };
                self.draw_widget(c, p, f, k, a, edit_k);
            }
            for (p, f, at) in &self.desk.gone {
                let t = ((now - at) as f32 / OUT_MS as f32).min(1.0);
                let e = EASE.eval(t);
                self.draw_widget(c, p, *f, 1.0 - 0.2 * e, 1.0 - e, 0.0);
            }
        }
        if !self.sh.locked {
            for (i, cr, d) in self.chip_rects(now) {
                if r.overlaps(&cr.grow(CHIP_ROOM)) {
                    self.draw_chip(c, i, cr, d);
                }
            }
        }
    }

    /// Over the windows: the widget held, the arranging's buttons, the
    /// gallery, the chip by the clock.
    pub(super) fn draw_desk_over(&self, c: &mut Canvas, _r: Rect) {
        // In the light theme too, as the dock is.
        let was = justkit::color::themed(true);
        self.draw_desk_over_themed(c, _r);
        justkit::color::themed(was);
    }

    fn draw_desk_over_themed(&self, c: &mut Canvas, _r: Rect) {
        let now = ms();
        if let Some(e) = &self.desk.edit {
            let k = self.edit_k(now);
            if k > 0.01 {
                self.draw_tools(c, k);
            }
            if let Some((at, open)) = e.gallery {
                let t = (now.saturating_sub(at)) as f32;
                let g = if open { SPRING.eval((t / POP_MS as f32).min(1.0)) } else { 1.0 - EASE.eval((t / OUT_MS as f32).min(1.0)) };
                if g > 0.01 {
                    self.draw_gallery(c, g);
                }
            }
        }
        if let Some((i, r, d)) = self.peek_rect(now) {
            self.draw_chip(c, i, r, d);
        }
    }

    /// The widget held, over everything but the bar (over the launchpad
    /// too, as it goes, when it is a folder brought out of it).
    pub(super) fn draw_desk_held(&self, c: &mut Canvas) {
        // In the light theme too, as the dock is.
        let was = justkit::color::themed(true);
        self.draw_desk_held_themed(c);
        justkit::color::themed(was);
    }

    fn draw_desk_held_themed(&self, c: &mut Canvas) {
        let now = ms();
        let Some(e) = &self.desk.edit else { return };
        if let Some(h) = e.held.filter(|h| h.moved && !h.resize) {
            if let (Some(p), Some(f)) = (self.desk.layout.items.iter().find(|p| p.kind == h.kind), self.frame_of(h.kind, now)) {
                // Lifted: a little bigger.
                self.draw_widget(c, p, scale_about(f, 1.04), 1.0, 1.0, self.edit_k(now));
            }
        }
    }

    /// The dark glass, as the bar's.
    fn desk_glass(&self, c: &mut Canvas, r: Rect, rad: i32, a: u32, solid: bool) {
        c.shadow(r, rad, 26, a * 90 / 255);
        let rr = even(rad);
        if solid {
            c.fill_squircle(r, rr, fade(th::glass_solid(), a));
        } else {
            c.blit_squircle(&self.blur, r, rr, fade(th::glass(), a));
        }
        c.stroke_squircle(r, rr, 1, fade(th::line(), a));
    }

    /// Widget `p` at `f`, `k` times its size, `a` opaque, with its handles
    /// `edit` of the way in.
    fn draw_widget(&self, c: &mut Canvas, p: &Placed, f: Rect, k: f32, a: f32, edit: f32) {
        let g = scale_about(f, k);
        if g.w < 8 || g.h < 8 || a <= 0.0 {
            return;
        }
        let alpha = (a.clamp(0.0, 1.0) * 255.0) as u32;
        let rad = round(RAD as f32 * k);
        self.desk_glass(c, g, rad, alpha, false);
        let hot = self.desk.hot;
        if hot == Some(Hot::Widget(p.kind)) && !self.editing() && p.kind != Kind::Greeting {
            c.fill_squircle(g, even(rad), th::w(0x0DFF_FFFF));
        }
        let saved = c.clip();
        if (k - 1.0).abs() < 0.002 && a >= 0.999 {
            c.set_clip(saved.intersect(&g));
            self.widget_body(c, p, g);
        } else {
            // Coming or going: drawn at its size, scaled, out of focus.
            let mut layer = Canvas::new_layer_at(f.w, f.h, c.scale());
            self.widget_body(&mut layer, p, Rect::new(0, 0, f.w, f.h));
            let blur = round((1.0 - a.clamp(0.0, 1.0)) * 6.0);
            if blur >= 1 {
                layer.blur(blur);
            }
            c.set_clip(saved.intersect(&g));
            c.draw_scaled(&layer, g, alpha);
        }
        c.set_clip(saved);
        if edit > 0.01 {
            // The "−" in the corner and, for those that change size, the
            // corner's arc: they pop in on the spring.
            let s = edit.max(0.0);
            let b = scale_about(badge(g), s);
            if b.w > 2 {
                let lit = hot == Some(Hot::Remove(p.kind));
                c.shadow(b, b.w / 2, 10, 70);
                c.fill_circle(b.x + b.w / 2, b.y + b.h / 2, b.w / 2, if lit { 0xFFFF_FFFF } else { 0xFFE9_E9EE });
                let bar = Rect::new(b.x + b.w / 2 - b.w / 4, b.y + b.h / 2 - 1, b.w / 2, 3);
                c.fill_round(bar, 1, th::ink());
            }
            if p.kind.sizes().len() > 1 {
                let cr = corner(g);
                let lit = hot == Some(Hot::Corner(p.kind))
                    || self.desk.edit.as_ref().and_then(|e| e.held).is_some_and(|h| h.resize && h.kind == p.kind);
                let col = fade(if lit { th::white() } else { th::w(0xC8FF_FFFF) }, (s.min(1.0) * 255.0) as u32);
                // A quarter of a ring hugging the corner.
                let rr = RAD - 8;
                c.arc_span(g.right() - 8 - rr, g.bottom() - 8 - rr, rr, 4, 0, 250, col);
                let _ = cr;
            }
        }
    }

    /// What a widget shows, inside `g`.
    fn widget_body(&self, c: &mut Canvas, p: &Placed, g: Rect) {
        let kit = ui::kit();
        let d = now();
        let inner = g.grow(-PAD);
        match p.kind {
            Kind::Greeting => {
                let (hello, icon) = match d.hour {
                    5..=11 => ("Buongiorno", "sunrise"),
                    12..=17 => ("Buon pomeriggio", "sun"),
                    18..=20 => ("Buonasera", "sunset"),
                    _ => ("Buonanotte", "moon"),
                };
                let date = format!("{} {} {}", WEEKDAYS[d.weekday as usize % 7], d.day, MONTHS[(d.month as usize + 11) % 12]);
                ui::caps(c, inner.x + 2, inner.y + 2, &date, th::t2());
                kit.icon(c, icon, 26, inner.right() - 26, inner.y - 2, ORANGE);
                text::draw(c, Font::Title, inner.x, inner.y + 26, &text::fit(Font::Title, hello, inner.w), th::white());
                let name = settings::get().name;
                if !name.is_empty() {
                    // The owner's name as written ("Prova" is not a word to translate).
                    let _raw = justlang::Raw::begin();
                    text::draw(c, Font::Text20, inner.x + 1, inner.bottom() - 26, &text::fit(Font::Text20, &name, inner.w), th::t2());
                }
            }
            Kind::Calendar if p.size == WSize::Large => draw_month(c, g.grow(-4), &d, th::white(), th::t2()),
            Kind::Calendar => {
                ui::caps(c, inner.x + 2, inner.y + 2, WEEKDAYS[d.weekday as usize % 7], ORANGE);
                text::draw(c, Font::LockClock, inner.x - 4, inner.y + 6, &format!("{}", d.day), th::white());
                let month = capitalize(MONTHS[(d.month as usize + 11) % 12]);
                let next = crate::gui::apps::calendar::next_event();
                match next {
                    Some((_, what)) => {
                        text::draw(c, Font::Label13, inner.x + 2, inner.bottom() - 16, &text::fit(Font::Label13, &what, inner.w), th::t2())
                    }
                    None => text::draw(c, Font::Label13, inner.x + 2, inner.bottom() - 16, &month, th::t2()),
                };
            }
            Kind::Events => {
                let n = if p.size == WSize::Large { 5 } else { 2 };
                ui::caps(c, inner.x + 2, inner.y + 2, "Prossimi eventi", th::t2());
                kit.icon(c, "calendar-clock", 18, inner.right() - 18, inner.y - 2, th::t2());
                let ev = crate::gui::apps::calendar::upcoming(n);
                if ev.is_empty() {
                    text::draw(c, Font::Body, inner.x + 2, inner.y + 40, "Nessun evento questa settimana", th::t3());
                }
                let mut y = inner.y + 30;
                for (when, what) in ev {
                    c.fill_round(Rect::new(inner.x, y + 4, 4, 38), 2, ORANGE);
                    text::draw(c, Font::Strong15, inner.x + 14, y, &text::fit(Font::Strong15, &what, inner.w - 14), th::white());
                    text::draw(c, Font::Label13, inner.x + 14, y + 22, &when, th::t2());
                    y += 50;
                }
            }
            Kind::Reminders => {
                let all = crate::gui::apps::reminders::open_items();
                let n = if p.size == WSize::Large { 7 } else { 3 };
                ui::caps(c, inner.x + 2, inner.y + 2, "Promemoria", th::t2());
                text::draw_right(c, Font::Strong15, inner.right(), inner.y - 2, &format!("{}", all.len()), ORANGE);
                if all.is_empty() {
                    text::draw(c, Font::Body, inner.x + 2, inner.y + 40, "Niente da fare", th::t3());
                }
                let mut y = inner.y + 28;
                for t in all.iter().take(n) {
                    c.stroke_round(Rect::new(inner.x, y + 1, 18, 18), 9, 2, th::t3());
                    text::draw(c, Font::Body, inner.x + 28, y, &text::fit(Font::Body, t, inner.w - 28), th::white());
                    y += 34;
                }
            }
            Kind::Notes => match crate::gui::apps::notes::latest() {
                Some((title, lines, when)) => {
                    ui::caps(c, inner.x + 2, inner.y + 2, "Nota", ORANGE);
                    text::draw_right(c, Font::Label13, inner.right(), inner.y, &when, th::t3());
                    text::draw(c, Font::Strong18, inner.x, inner.y + 24, &text::fit(Font::Strong18, &title, inner.w), th::white());
                    let n = if p.size == WSize::Large { 9 } else { 2 };
                    let mut y = inner.y + 54;
                    let mut shown = 0;
                    'out: for l in &lines {
                        for w in text::wrap(Font::Body, l, inner.w) {
                            if shown >= n {
                                break 'out;
                            }
                            text::draw(c, Font::Body, inner.x, y, &w, th::t2());
                            y += 24;
                            shown += 1;
                        }
                    }
                }
                None => {
                    ui::caps(c, inner.x + 2, inner.y + 2, "Note", th::t2());
                    text::draw(c, Font::Body, inner.x + 2, inner.y + 40, "Nessuna nota", th::t3());
                }
            },
            Kind::Music => self.music_body(c, p, g),
            Kind::Folder(name) => self.folder_body(c, p, g, name.as_str()),
            Kind::App(id) => app_body(c, p, g, id.as_str()),
            Kind::System => {
                let (used, _, total) = crate::mem::usage();
                let pct = (used * 100).checked_div(total).unwrap_or(0) as u32;
                if p.size == WSize::Small {
                    ring(c, inner, pct * 10, th::white(), &format!("{pct}%"), "memoria");
                } else {
                    ui::caps(c, inner.x + 2, inner.y + 2, "Sistema", th::t2());
                    kit.icon(c, "activity", 18, inner.right() - 18, inner.y - 2, th::t2());
                    let bar = Rect::new(inner.x, inner.y + 34, inner.w, 8);
                    c.fill_round(bar, 4, th::track());
                    c.fill_round(Rect::new(bar.x, bar.y, (bar.w * pct as i32 / 100).max(8), bar.h), 4, th::white());
                    text::draw(c, Font::Label13, inner.x, inner.y + 50, &format!("Memoria {} su {}", Size(used), Size(total)), th::t2());
                    let up = time::uptime_ms() / 60_000;
                    let net = if crate::net::online() { "connessa" } else { "assente" };
                    text::draw(c, Font::Label13, inner.x, inner.y + 74, &format!("Acceso da {} h {} min", up / 60, up % 60), th::t2());
                    text::draw(c, Font::Label13, inner.x, inner.y + 96, &format!("Rete {net}"), th::t2());
                }
            }
            Kind::Battery => match crate::acpi::power::battery() {
                Some((pct, charging)) => {
                    let col = if charging {
                        GREEN
                    } else if pct <= 15 {
                        RED
                    } else {
                        th::white()
                    };
                    let what = if charging { "in carica" } else { "batteria" };
                    if p.size == WSize::Small {
                        ring(c, inner, pct as u32 * 10, col, &format!("{pct}%"), what);
                    } else {
                        let rr = Rect::new(inner.x, inner.y, inner.h, inner.h);
                        ring(c, rr, pct as u32 * 10, col, &format!("{pct}%"), "");
                        let tx = rr.right() + 18;
                        ui::caps(c, tx, inner.y + 18, "Batteria", th::t2());
                        text::draw(c, Font::Strong20, tx, inner.y + 40, if charging { "In carica" } else { "Con la batteria" }, th::white());
                        let tail = if charging {
                            "Collegata all'alimentatore"
                        } else if pct <= 15 {
                            "Quasi scarica"
                        } else {
                            "Carica sufficiente"
                        };
                        text::draw(c, Font::Label13, tx, inner.y + 70, tail, th::t2());
                    }
                }
                None => {
                    kit.icon_mid(c, "plug", 30, inner.x + inner.w / 2, inner.y + inner.h / 2 - 14, th::t2());
                    text::draw_centered(c, Font::Label13, inner.x + inner.w / 2, inner.y + inner.h / 2 + 14, "Alimentazione di rete", th::t2());
                }
            },
            Kind::Storage => {
                let vols: Vec<(String, u64, u64)> = fs::volumes()
                    .iter()
                    .filter(|v| v.source != "memory")
                    .map(|v| {
                        let (t, f) = v.space();
                        (if v.label.is_empty() { v.name.clone() } else { v.label.clone() }, t, f)
                    })
                    .filter(|v| v.1 > 0)
                    .collect();
                if p.size == WSize::Small {
                    match vols.first() {
                        Some((_, t, f)) => {
                            let used = ((t - f) * 1000 / t) as u32;
                            ring(c, inner, used, th::white(), &bytes(*f), "liberi");
                        }
                        None => {
                            text::draw_centered(c, Font::Label13, inner.x + inner.w / 2, inner.y + inner.h / 2 - 8, "Nessun disco", th::t2());
                        }
                    }
                } else {
                    ui::caps(c, inner.x + 2, inner.y + 2, "Spazio", th::t2());
                    kit.icon(c, "hard-drive", 18, inner.right() - 18, inner.y - 2, th::t2());
                    let mut y = inner.y + 28;
                    for (name, t, f) in vols.iter().take(2) {
                        text::draw(c, Font::Strong15, inner.x, y, &text::fit(Font::Strong15, name, inner.w - 110), th::white());
                        text::draw_right(c, Font::Label13, inner.right(), y + 2, &format!("{} liberi", bytes(*f)), th::t2());
                        let bar = Rect::new(inner.x, y + 24, inner.w, 6);
                        c.fill_round(bar, 3, th::track());
                        let used = ((t - f) * bar.w as u64 / t) as i32;
                        c.fill_round(Rect::new(bar.x, bar.y, used.max(6), bar.h), 3, if f * 10 < *t { RED } else { th::white() });
                        y += 46;
                    }
                }
            }
        }
    }

    /// A folder's widget: its name, and its apps as in the launchpad's card
    /// (with their names when there is room); more than fit: the last place
    /// holds four small ones.
    fn folder_body(&self, c: &mut Canvas, p: &Placed, g: Rect, name: &str) {
        let apps = self.folder_apps(name);
        let inner = g.grow(-folder_pad(p.size));
        ui::caps(c, inner.x + 2, inner.y + 2, &text::fit(Font::Label13, name, inner.w - 50), th::t2());
        if p.size != WSize::Small && !apps.is_empty() {
            let n = if apps.len() == 1 { String::from("1 app") } else { format!("{} app", apps.len()) };
            text::draw_right(c, Font::Label13, inner.right(), inner.y, &n, th::t3());
        }
        if apps.is_empty() {
            ui::kit().icon_mid(c, "folder", 30, inner.x + inner.w / 2, inner.y + inner.h / 2 - 2, th::t3());
            text::draw_centered(c, Font::Label13, inner.x + inner.w / 2, inner.y + inner.h / 2 + 24, "Nessuna app", th::t3());
            return;
        }
        let (slots, more) = folder_slots(p.size, g, apps.len());
        let hot = self.desk.hot;
        let names = p.size != WSize::Small;
        for (i, r) in &slots {
            let lift = if hot == Some(Hot::FolderApp(p.kind, *i)) { -3 } else { 0 };
            res::draw_icon(c, &apps[*i].icon, r.w, r.x, r.y + lift);
            if names {
                let cw = r.w + 18;
                let label = text::fit(Font::Small, &apps[*i].name, cw);
                text::draw_centered(c, Font::Small, r.x + r.w / 2, r.bottom() + 5, &label, th::white());
            }
        }
        if let Some(r) = more {
            let gap = (r.w / 12).max(3);
            let mini = (r.w - gap) / 2;
            c.fill_squircle(r, even(r.w * 215 / 824), th::fill());
            for (k, e) in apps.iter().skip(slots.len()).take(4).enumerate() {
                let (cx, cy) = ((k % 2) as i32, (k / 2) as i32);
                res::draw_icon(c, &e.icon, mini, r.x + cx * (mini + gap), r.y + cy * (mini + gap));
            }
            if names {
                let label = format!("Altre {}", apps.len() - slots.len());
                text::draw_centered(c, Font::Small, r.x + r.w / 2, r.bottom() + 5, &label, th::t2());
            }
        }
    }

    fn music_body(&self, c: &mut Canvas, p: &Placed, g: Rect) {
        let inner = g.grow(-PAD);
        let kit = ui::kit();
        let [play, next] = music_btns(g, p.size);
        let hot = self.desk.hot;
        let song = self.playing();
        let (title, album, playing, pos, len) = match song {
            Some((t, a, pl, pos, len, _)) => (String::from(t), String::from(a), pl, pos, len),
            None => (String::from("Niente in riproduzione"), String::from("Musica"), false, 0, 0),
        };
        let art = if p.size == WSize::Small { Rect::new(inner.x, inner.y, 64, 64) } else { Rect::new(inner.x, inner.y, inner.h, inner.h) };
        if song.is_some() {
            Self::cover(c, art, &title);
        } else {
            c.fill_squircle(art, even(art.w * 215 / 824), th::fill());
            kit.icon_mid(c, "music", art.w / 3, art.x + art.w / 2, art.y + art.h / 2, th::t3());
        }
        if p.size == WSize::Small {
            text::draw(c, Font::Strong15, inner.x, inner.bottom() - 40, &text::fit(Font::Strong15, &title, inner.w), th::white());
            text::draw(c, Font::Label13, inner.x, inner.bottom() - 18, &text::fit(Font::Label13, &album, inner.w), th::t2());
        } else {
            let tx = art.right() + 16;
            let tw = inner.right() - tx;
            text::draw(c, Font::Strong16, tx, inner.y + 2, &text::fit(Font::Strong16, &title, tw), th::white());
            text::draw(c, Font::Label13, tx, inner.y + 26, &text::fit(Font::Label13, &album, tw), th::t2());
            if len > 0 {
                let bar = Rect::new(tx, inner.y + 52, tw, 4);
                c.fill_round(bar, 2, th::track());
                c.fill_round(Rect::new(bar.x, bar.y, (bar.w as u64 * pos.min(len) as u64 / len as u64) as i32, bar.h), 2, th::white());
            }
            let rr = even(next.h / 2);
            c.fill_squircle(next, rr, if hot == Some(Hot::Next) { th::fill_h() } else { th::fill() });
            crate::gui::icons::centered(c, "next", 15, next.x + next.w / 2, next.y + next.h / 2, th::white());
        }
        c.fill_squircle(play, even(play.h / 2), if hot == Some(Hot::Play) { 0xFFE6_E6EA } else { th::white() });
        crate::gui::icons::centered(c, if playing { "pause" } else { "play" }, 16, play.x + play.w / 2, play.y + play.h / 2, th::ink());
    }

    /// Chip `i` at `r`, `d` of its drop.
    fn draw_chip(&self, c: &mut Canvas, i: usize, r: Rect, d: Drop) {
        let Some(chip) = self.desk.chips.list.get(i) else { return };
        self.desk_glass(c, r, r.h / 2, 255, self.under_window(r));
        let a = d.show.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        // What it holds, at its full width from its right end, cut to it.
        let mut layer = Canvas::new_layer_at(CHIP_W, CHIP_H, c.scale());
        chip_body(&mut layer, chip, self.desk.hot == Some(Hot::ChipBtn(i)), self.desk.hot == Some(Hot::Chip(i)));
        let blur = round((1.0 - a) * 6.0);
        if blur >= 1 {
            layer.blur(blur);
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&r));
        let full = Rect::new(r.right() - CHIP_W, r.y + r.h / 2 - CHIP_H / 2, CHIP_W, CHIP_H);
        c.draw_scaled(&layer, full, (a * 255.0) as u32);
        c.set_clip(saved);
    }

    fn draw_tools(&self, c: &mut Canvas, k: f32) {
        let [add, done] = self.tool_btns();
        let hot = self.desk.hot;
        let a = (k.clamp(0.0, 1.0) * 255.0) as u32;
        for (r, label, icon, primary, lit) in
            [(add, "Aggiungi widget", Some("plus"), false, hot == Some(Hot::Add)), (done, "Fine", None, true, hot == Some(Hot::Done))]
        {
            let g = scale_about(r, 0.6 + 0.4 * k);
            if g.w < 4 {
                continue;
            }
            if primary {
                c.shadow(g, g.h / 2, 20, a * 80 / 255);
                c.fill_squircle(g, even(g.h / 2), fade(if lit { 0xFFE6_E6EA } else { th::white() }, a));
            } else {
                self.desk_glass(c, g, g.h / 2, a, false);
                if lit {
                    c.fill_squircle(g, even(g.h / 2), fade(th::fill(), a));
                }
            }
            let ink = if primary { fade(th::ink(), a) } else { fade(th::white(), a) };
            let saved = c.clip();
            c.set_clip(saved.intersect(&g));
            let mut x = g.x + (g.w - text::width(Font::Strong15, label) - if icon.is_some() { 24 } else { 0 }) / 2;
            if let Some(i) = icon {
                ui::kit().icon(c, i, 16, x, g.y + g.h / 2 - 8, ink);
                x += 24;
            }
            let (th, _) = text::metrics(Font::Strong15);
            text::draw(c, Font::Strong15, x, g.y + (g.h - th) / 2, label, ink);
            c.set_clip(saved);
        }
    }

    fn draw_gallery(&self, c: &mut Canvas, k: f32) {
        let (g, rows) = self.gallery_rect();
        let a = k.clamp(0.0, 1.0);
        let mut layer = Canvas::new_layer_at(g.w, g.h, c.scale());
        let o = (g.x, g.y);
        let kit = ui::kit();
        text::draw(&mut layer, Font::Strong18, 22, 20, "Aggiungi un widget", th::white());
        text::draw_right(&mut layer, Font::Label13, g.w - 22, 24, "Clic per aggiungerlo", th::t3());
        if rows.is_empty() {
            text::draw(&mut layer, Font::Body, 22, 78, "Sulla scrivania ci sono già tutti.", th::t2());
        }
        for (r, kind) in &rows {
            let r = r.offset(-o.0, -o.1);
            if self.desk.hot == Some(Hot::Gallery(*kind)) {
                layer.fill_squircle(r, even(18), th::fill_h());
            }
            let tile = Rect::new(r.x + 10, r.y + (r.h - 40) / 2, 40, 40);
            layer.fill_squircle(tile, even(12), th::fill_h());
            match kind.app_id().and_then(appwidget::get) {
                Some(w) => {
                    // An app's: its own icon, title and colour, as written.
                    layer.fill_squircle(tile, even(12), w.accent);
                    kit.icon_mid(&mut layer, &w.icon, 20, tile.x + 20, tile.y + 20, th::white());
                    let _raw = justlang::Raw::begin();
                    text::draw(&mut layer, Font::Strong15, tile.right() + 14, r.y + 10, &text::fit(Font::Strong15, &w.title, r.w - 120), th::white());
                    let from = appwidget::app_of(&w.app_id).map(|p| p.name).unwrap_or_else(|| w.app_id.clone());
                    drop(_raw);
                    // "Widget di {}" is translated, the app's name stays.
                    let sub = format!("Widget di {from}");
                    text::draw(&mut layer, Font::Label13, tile.right() + 14, r.y + 32, &text::fit(Font::Label13, &sub, r.w - 120), th::t2());
                }
                None => {
                    kit.icon_mid(&mut layer, kind.icon(), 20, tile.x + 20, tile.y + 20, th::white());
                    text::draw(&mut layer, Font::Strong15, tile.right() + 14, r.y + 10, kind.title(), th::white());
                    text::draw(&mut layer, Font::Label13, tile.right() + 14, r.y + 32, &text::fit(Font::Label13, kind.subtitle(), r.w - 120), th::t2());
                }
            }
            let plus = Rect::new(r.right() - 40, r.y + (r.h - 28) / 2, 28, 28);
            layer.fill_circle(plus.x + 14, plus.y + 14, 14, th::white());
            kit.icon_mid(&mut layer, "plus", 16, plus.x + 14, plus.y + 14, th::ink());
        }
        let blur = round((1.0 - a) * 6.0);
        if blur >= 1 {
            layer.blur(blur);
        }
        let s = scale_about(g, 0.9 + 0.1 * k);
        let solid = self.windows.iter().any(|w| w.shown(self.space) && w.rect.overlaps(&g));
        self.desk_glass(c, s, 30, (a * 255.0) as u32, solid);
        c.draw_scaled(&layer, s, (a * 255.0) as u32);
    }
}

/// The room inside a folder widget's edge.
fn folder_pad(size: WSize) -> i32 {
    if size == WSize::Small {
        16
    } else {
        PAD
    }
}

/// The icons of a folder's widget `g` with `n` apps: (app, icon) for those
/// shown, and the place of the small ones when they are more than fit.
fn folder_slots(size: WSize, g: Rect, n: usize) -> (Vec<(usize, Rect)>, Option<Rect>) {
    let inner = g.grow(-folder_pad(size));
    let top = inner.y + 26;
    let (cols, rows, icon, label) = match size {
        WSize::Small => (2, 2, ((inner.bottom() - top - 10) / 2).min((inner.w - 12) / 2), 0),
        WSize::Medium => (4, 1, 52, 20),
        WSize::Large => (4, 3, 52, 20),
    };
    let cell_w = inner.w / cols;
    let cell_h = if size == WSize::Small { icon + 10 } else { (inner.bottom() - top) / rows };
    let left = if size == WSize::Small { inner.x + (inner.w - 2 * icon - 10) / 2 } else { inner.x };
    let place = |k: usize| {
        let (c, r) = ((k % cols as usize) as i32, (k / cols as usize) as i32);
        let x = if size == WSize::Small { left + c * (icon + 10) } else { left + c * cell_w + (cell_w - icon) / 2 };
        let y = top + r * cell_h + if size == WSize::Small { 0 } else { (cell_h - icon - label) / 2 };
        Rect::new(x, y, icon, icon)
    };
    let room = (cols * rows) as usize;
    let shown = if n > room { room - 1 } else { n };
    let slots = (0..shown).map(|k| (k, place(k))).collect();
    (slots, (n > room).then(|| place(room - 1)))
}

/// A widget's "−": over its top left corner.
fn badge(g: Rect) -> Rect {
    Rect::new(g.x - 7, g.y - 7, 24, 24)
}

/// The corner a widget is resized from.
const CORNER_GRAB: i32 = 18;
fn corner(g: Rect) -> Rect {
    Rect::new(g.right() - 36, g.bottom() - 36, 44, 44)
}

/// How wide `n` cells are.
fn jw_cell(n: i32) -> i32 {
    let w = n * justshell::widgets::CELL + (n - 1) * justshell::widgets::GAP;
    w / n.max(1)
}

/// The song widget's buttons: play, next.
fn music_btns(g: Rect, size: WSize) -> [Rect; 2] {
    let inner = g.grow(-PAD);
    if size == WSize::Small {
        let play = Rect::new(inner.right() - 40, inner.y, 40, 40);
        return [play, Rect::EMPTY];
    }
    let y = inner.bottom() - 36;
    let tx = inner.x + inner.h + 16;
    [Rect::new(tx, y, 46, 36), Rect::new(tx + 52, y, 38, 36)]
}

/// A ring `permille` full round `big` and `small` in the middle of `r`.
fn ring(c: &mut Canvas, r: Rect, permille: u32, col: u32, big: &str, small: &str) {
    let rad = r.w.min(r.h) / 2 - 4;
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    c.arc(cx, cy, rad, 9, 1000, th::track());
    c.arc(cx, cy, rad, 9, permille.clamp(10, 1000), col);
    let (bh, _) = text::metrics(Font::Strong20);
    let (sh, _) = text::metrics(Font::Label13);
    let total = if small.is_empty() { bh } else { bh + sh };
    text::draw_centered(c, Font::Strong20, cx, cy - total / 2, big, th::white());
    if !small.is_empty() {
        text::draw_centered(c, Font::Label13, cx, cy - total / 2 + bh, small, th::t2());
    }
}

/// A chip's shape at `d` of its drop: a bubble that grows from its right
/// end (or its middle, by the clock) into a pill.
fn chip_shape(anchor: i32, y: i32, d: Drop, right: bool) -> Rect {
    let lift = d.lift.max(0.0);
    let h = round(CHIP_H as f32 * (0.55 + 0.45 * lift.min(1.04)));
    let w = h + round((CHIP_W - h).max(0) as f32 * d.widen.max(0.0));
    let cy = y + CHIP_H / 2 - round((1.0 - lift.min(1.0)) * 18.0);
    let x = if right { anchor - w } else { anchor - CHIP_W / 2 - w / 2 };
    Rect::new(x, cy - h / 2, w.max(1), h.max(1))
}

/// A chip's button (open or eject; close).
fn chip_btn(r: Rect) -> Rect {
    Rect::new(r.right() - 36, r.y + 4, 32, r.h - 8)
}

fn chip_body(c: &mut Canvas, chip: &Chip<ChipInfo>, btn_lit: bool, lit: bool) {
    let kit = ui::kit();
    let info = &chip.data;
    let tile = Rect::new(6, 6, CHIP_H - 12, CHIP_H - 12);
    let tint = match info.act {
        ChipAct::Battery | ChipAct::Disk => RED,
        ChipAct::Updates => ORANGE,
        _ => th::white(),
    };
    c.fill_circle(tile.x + tile.w / 2, tile.y + tile.h / 2, tile.w / 2, if lit { th::w(0x33FF_FFFF) } else { th::fill_h() });
    kit.icon_mid(c, info.icon, 16, tile.x + tile.w / 2, tile.y + tile.h / 2, tint);
    let tx = tile.right() + 10;
    let tw = CHIP_W - tx - 44;
    let (h1, _) = text::metrics(Font::Strong13);
    let (h2, _) = text::metrics(Font::Label13);
    let ty = (CHIP_H - h1 - h2) / 2;
    text::draw(c, Font::Strong13, tx, ty, &text::fit(Font::Strong13, &info.title, tw), th::white());
    text::draw(c, Font::Label13, tx, ty + h1, &text::fit(Font::Label13, &info.text, tw), th::t2());
    let b = chip_btn(Rect::new(0, 0, CHIP_W, CHIP_H));
    if btn_lit {
        c.fill_circle(b.x + b.w / 2, b.y + b.h / 2, b.h / 2, th::fill_h());
    }
    let icon = if matches!(info.act, ChipAct::Volume(_)) { "eject" } else { "x" };
    kit.icon_mid(c, icon, 15, b.x + b.w / 2, b.y + b.h / 2, th::t2());
}

/// An app's widget, from its `widget.json`: the header (icon and title in
/// the app's colour), the value, the caption, the bar and the lines, as
/// many as its size has room for. The app's words are drawn as written.
fn app_body(c: &mut Canvas, p: &Placed, g: Rect, app_id: &str) {
    let kit = ui::kit();
    let inner = g.grow(-PAD);
    let Some(w) = appwidget::get(app_id) else {
        ui::caps(c, inner.x + 2, inner.y + 2, "Widget", th::t2());
        text::draw(c, Font::Body, inner.x + 2, inner.y + 40, &text::fit(Font::Body, "L'app non lo mostra più", inner.w), th::t3());
        return;
    };
    let _raw = justlang::Raw::begin();
    kit.icon(c, &w.icon, 18, inner.x, inner.y - 1, w.accent);
    text::draw(c, Font::Label13, inner.x + 26, inner.y, &text::fit(Font::Label13, &w.title.to_uppercase(), inner.w - 26), th::t2());
    let mut y = inner.y + 26;
    // Small: value and caption under each other; wider, the lines go on
    // the right (medium) or under (large).
    let left_w = if p.size == WSize::Medium && !w.lines.is_empty() { inner.w / 2 - 8 } else { inner.w };
    if !w.value.is_empty() {
        let f = if p.size == WSize::Small { Font::Title } else { Font::LockClock };
        let f = if text::width(f, &w.value) > left_w { Font::Title } else { f };
        text::draw(c, f, inner.x, y, &text::fit(f, &w.value, left_w), th::white());
        y += text::metrics(f).0 + 4;
    }
    if !w.caption.is_empty() {
        text::draw(c, Font::Body, inner.x + 1, y, &text::fit(Font::Body, &w.caption, left_w), th::t2());
        y += 24;
    }
    if let Some(pr) = w.progress {
        let bar = Rect::new(inner.x, y + 4, left_w, 6);
        c.fill_round(bar, 3, th::w(0x22FF_FFFF));
        let fw = (bar.w as f32 * pr) as i32;
        if fw > 0 {
            c.fill_round(Rect::new(bar.x, bar.y, fw.max(6), 6), 3, w.accent);
        }
        y += 18;
    }
    let (lx, lw, mut ly, room) = match p.size {
        WSize::Small => return,
        WSize::Medium => (inner.x + inner.w / 2 + 8, inner.w / 2 - 8, inner.y + 26, inner.bottom()),
        WSize::Large => (inner.x, inner.w, y + 8, inner.bottom()),
    };
    for (t, d) in &w.lines {
        if ly + 22 > room + 4 {
            break;
        }
        // The detail takes at most three fifths of the row, the text the rest.
        let d = text::fit(Font::Strong15, d, lw * 3 / 5);
        let dw = if d.is_empty() { 0 } else { text::width(Font::Strong15, &d) + 10 };
        text::draw(c, Font::Body, lx, ly, &text::fit(Font::Body, t, lw - dw), th::white());
        if !d.is_empty() {
            text::draw_right(c, Font::Strong15, lx + lw, ly, &d, w.accent);
        }
        ly += 26;
    }
}
