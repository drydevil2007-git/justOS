//! The desktop: the clock floating at the top, the widgets, the windows,
//! the animations between them, and the dynamic bar at the bottom (the
//! dock, the launchpad, the lock screen, the control centre, the
//! notifications: see [`shell`]).
//!
//! Everything that moves is driven by time ([`ui::Anim`]), not by frames:
//! on a slow machine an animation shows fewer frames but takes as long.
//! A window that opens, closes, shrinks into the dock or zooms is drawn once
//! into a picture of its own ([`Window::snapshot`]) and that picture is
//! scaled and faded on every frame, so the app is not redrawn meanwhile.

use super::apps::{self, Launch};
use super::dnd;
use super::gfx::{Canvas, Rect};
use super::res;
use super::settings;
use super::text::{self, Font};
use super::ui::{self, Anim, Event, Looper, View};
use super::wm::{self, Action, App, Hit, Window};
use super::cursor::Shape;
use super::Display;
use crate::dev::input::{self, Key, KeyEvent};
use crate::fs;
use crate::time::{self, DateTime};
use crate::util::Size;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

mod backdrop;
mod keys;
mod snip;
mod shell;
use backdrop::Backdrop;
use keys::{draw_cheat, Cheat};
pub(super) mod widgets;
mod appwidget;
use justshell::anim::{EASE, SPRING};
use justshell::bar::BarState;
use justshell::round;
use shell::Shell;
use widgets::Desk;

const WEEKDAYS: [&str; 7] = ["Lunedì", "Martedì", "Mercoledì", "Giovedì", "Venerdì", "Sabato", "Domenica"];
const WEEKDAYS_SHORT: [&str; 7] = ["lun", "mar", "mer", "gio", "ven", "sab", "dom"];
pub const MONTHS: [&str; 12] =
    ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"];
const MONTHS_SHORT: [&str; 12] = ["gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic"];

/// The apps kept in the dock, in order, until the user changes them (the
/// settings' `dock`): app ids, and the launcher.
const PINNED: [&str; 10] = ["files", "launcher", "textedit", "notes", "calendar", "photos", "music", "calculator", "store", "settings"];

/// Light or dark overlays straight on the wallpaper (the clock under the
/// pointer, the launcher, the overview), where the theme does not reach:
/// the same in both themes.
const WALL_LIT: u32 = 0x26FF_FFFF;
const WALL_LIT_INK: u32 = 0x1F00_0000;
const WALL_PANEL: u32 = 0x40FF_FFFF;
const WALL_EDGE: u32 = 0x59FF_FFFF;
const WALL_EDGE_STRONG: u32 = 0xE6FF_FFFF;
/// The edge of where a dragged window will snap, over a dark or a light picture.
const WALL_SNAP: u32 = 0x80FF_FFFF;
const WALL_SNAP_INK: u32 = (ui::INK_DIM & 0xFF_FFFF) | 0x9900_0000;

/// "16:02" and "Gio 13 Ott".
fn clock_strings() -> (String, String) {
    let d = now();
    (
        format!("{}:{:02}", d.hour, d.min),
        format!(
            "{} {} {}",
            capitalize(WEEKDAYS_SHORT[d.weekday as usize % 7]),
            d.day,
            capitalize(MONTHS_SHORT[(d.month as usize + 11) % 12])
        ),
    )
}

/// One icon in the dock.
#[derive(Clone)]
struct DockItem {
    /// The app id ("launcher" for the launcher, "trash").
    id: String,
    icon: String,
    label: String,
    /// The window kind it stands for.
    kind: String,
    /// What it starts when nothing of its kind is open.
    launch: Option<Launch>,
    /// What keeps it in the dock (an entry of the settings' `dock`: an app
    /// id, "launcher", or "spawn:" and a program's file); empty when that
    /// is not known yet.
    pin: String,
    /// It is kept in the dock (else it is there while it runs).
    kept: bool,
}

/// The dock item that the entry `e` of the settings' `dock` stands for
/// (None for a program that is no more).
fn pin_item(e: &str) -> Option<DockItem> {
    let item = |id: &str, icon: String, label: String, kind: String, launch: Option<Launch>| DockItem {
        id: id.into(),
        icon,
        label,
        kind,
        launch,
        pin: e.into(),
        kept: true,
    };
    if e == "launcher" {
        return Some(item("launcher", "apps".into(), "Applicazioni".into(), "launcher".into(), None));
    }
    if let Some(path) = e.strip_prefix("spawn:") {
        if !fs::abs(path).is_ok_and(|p| fs::exists(&p)) {
            return None;
        }
        // Its windows' icon is their kind.
        let s = apps::start_for(path);
        let kind = s.icon?;
        return Some(item("", kind.clone(), s.name, kind, Some(Launch::Spawn(path.into()))));
    }
    let &(id, name, icon) = apps::BUILT_IN.iter().find(|(id, _, _)| *id == e && !matches!(*id, "trash" | "viewer"))?;
    Some(item(id, icon.into(), justlang::app_name(name).into(), apps::kind_of(id).into(), Some(Launch::App(id))))
}

/// The apps kept in the dock: those the user chose, or the usual ones.
fn load_pinned(chosen: Option<&[String]>) -> Vec<DockItem> {
    match chosen {
        Some(list) => list.iter().filter_map(|e| pin_item(e)).collect(),
        None => PINNED.iter().filter_map(|e| pin_item(e)).collect(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuAct {
    About,
    Lock,
    Screenshot,
    Settings,
    Store,
    Restart,
    /// Restart into Windows, once (the firmware's BootNext).
    RestartWindows,
    PowerOff,
    Sleep,
    NextWallpaper,
    Display,
    Activity,
    Overview,
    Widgets,
    EditWidgets,
    // The menu of a dock icon (`Desktop::dock_menu`): open it, a new
    // window, show it, one of its windows, keep it in the dock or not,
    // close it, the dock's settings; the bin's "Svuota cestino".
    DockOpen,
    DockNew,
    DockShow,
    DockWindow(u32),
    DockPin,
    DockUnpin,
    DockClose,
    DockSettings,
    TrashEmpty,
    /// The menu of a launchpad folder: open it, put it on the desktop or
    /// take it off (`Desktop::folder_menu`).
    FolderOpen,
    FolderPin,
    FolderUnpin,
    /// Item `2` of menu `1` of window `0`'s title row, with its symbol.
    App(u32, u8, u8, &'static str),
    /// The "Finestra" menu every window has.
    WinMinimize(u32),
    WinFull(u32),
    WinClose(u32),
    /// Every window of the app.
    WinQuit(u32),
    /// The panel of shortcuts for the window's app.
    WinKeys(u32),
}

impl MenuAct {
    /// Its symbol in the menu (a name of lucide.dev), as just UI's menus
    /// have one beside each item.
    fn icon(self) -> &'static str {
        match self {
            MenuAct::About => "info",
            MenuAct::Lock => "lock",
            MenuAct::Screenshot => "camera",
            MenuAct::Settings | MenuAct::DockSettings => "settings",
            MenuAct::Store => "store",
            MenuAct::Restart => "refresh-cw",
            MenuAct::RestartWindows | MenuAct::DockShow | MenuAct::DockWindow(_) => "app-window",
            MenuAct::PowerOff => "power",
            MenuAct::Sleep => "moon",
            MenuAct::NextWallpaper => "image",
            MenuAct::Display => "monitor",
            MenuAct::Activity => "activity",
            MenuAct::Overview => "layout-grid",
            MenuAct::Widgets => "eye",
            MenuAct::EditWidgets => "layout-dashboard",
            MenuAct::DockOpen => "external-link",
            MenuAct::DockNew => "plus",
            MenuAct::DockPin => "pin",
            MenuAct::DockUnpin => "pin-off",
            MenuAct::DockClose => "x",
            MenuAct::TrashEmpty => "trash-2",
            MenuAct::FolderOpen => "folder-open",
            MenuAct::FolderPin => "pin",
            MenuAct::FolderUnpin => "pin-off",
            MenuAct::App(.., icon) => icon,
            MenuAct::WinMinimize(_) => "chevron-down",
            MenuAct::WinFull(_) => "maximize-2",
            MenuAct::WinClose(_) => "x",
            MenuAct::WinQuit(_) => "power",
            MenuAct::WinKeys(_) => "keyboard",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PopupKind {
    Menu,
}

struct Popup {
    kind: PopupKind,
    rect: Rect,
    items: Vec<(String, Option<MenuAct>)>,
    anim: Anim,
    /// It unfolds upwards (it opens from the dock).
    up: bool,
    /// Drawn once more after the animation ended: a slow frame may have
    /// shown it half open.
    settled: bool,
    /// The item chosen with the arrows.
    sel: Option<usize>,
    /// A window's menu: the window and which menu (for the title row and
    /// to go on to the next menu with ← →).
    of: Option<(u32, usize)>,
}

impl Popup {
    /// A menu at (`x`, `y`), kept inside the monitor `area`.
    fn menu<S: Into<String>>(x: i32, y: i32, items: Vec<(S, Option<MenuAct>)>, area: Rect) -> Popup {
        let items: Vec<(String, Option<MenuAct>)> = items.into_iter().map(|(s, a)| (s.into(), a)).collect();
        // Wide enough for each label and the keys beside it.
        let w = items
            .iter()
            .map(|(s, _)| match s.split_once('\t') {
                Some((a, k)) => text::width(Font::Body, a) + text::width(Font::Small, k) + 90,
                None => text::width(Font::Body, s) + 66,
            })
            .max()
            .unwrap_or(0)
            .clamp(230, 420);
        let h = items.iter().map(|(_, a)| if a.is_some() { 34 } else { 11 }).sum::<i32>() + 12;
        let rect = Rect::new(x.min(area.right() - w - 10).max(area.x + 10), y, w, h);
        Popup { kind: PopupKind::Menu, rect, items, anim: Anim::new(140), up: false, settled: false, sel: None, of: None }
    }

    /// The same popup, moved to end `gap` above `top` and unfolding upwards.
    fn above(mut self, top: i32, gap: i32) -> Popup {
        self.rect.y = top - gap - self.rect.h;
        self.up = true;
        self
    }

    /// The rectangle of each item that can be chosen.
    fn item_rects(&self) -> Vec<(Rect, usize)> {
        let mut y = self.rect.y + 6;
        let mut out = Vec::new();
        for (i, (_, act)) in self.items.iter().enumerate() {
            if act.is_some() {
                out.push((Rect::new(self.rect.x + 6, y, self.rect.w - 12, 32), i));
                y += 34;
            } else {
                y += 11;
            }
        }
        out
    }

    /// The part shown so far (popups unfold from the edge they open at).
    fn shown(&self) -> Rect {
        let t = self.anim.out();
        let r = ui::with_shadow(self.rect);
        let h = ui::lerp(r.h / 3, r.h, t);
        if self.up {
            Rect::new(r.x, r.bottom() - h, r.w, h)
        } else {
            Rect::new(r.x, r.y, r.w, h)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FxKind {
    Open,
    Close,
    Minimize,
    Restore,
    /// Maximise or back: from this rectangle (the window's old bounds).
    Zoom(Rect),
}

/// A window in motion: its picture and where it goes.
struct Fx {
    id: u32,
    kind: FxKind,
    anim: Anim,
    snap: Canvas,
    /// The window's bounds when at rest.
    at: Rect,
    /// The dock icon a minimised window shrinks into.
    dock: Rect,
    /// Where it was drawn last frame.
    last: Rect,
}

impl Fx {
    fn ms(kind: FxKind) -> u64 {
        match kind {
            FxKind::Open => 420,
            FxKind::Close => 170,
            FxKind::Minimize | FxKind::Restore => 380,
            FxKind::Zoom(_) => 230,
        }
    }

    /// The dock icon it comes from or goes into; the middle of the dock's
    /// row for a window whose app has no icon there.
    fn icon(&self) -> Rect {
        if self.dock.w > 0 {
            self.dock
        } else {
            Rect::new(self.at.x + self.at.w / 2 - 24, self.at.bottom() - 48, 48, 48)
        }
    }

    /// How far into the dock it is, 0 (the window) ..= 1 (in its icon).
    fn genie_t(&self) -> f32 {
        let t = self.anim.t() as f32 / 1000.0;
        match self.kind {
            FxKind::Restore => 1.0 - t,
            _ => t,
        }
    }

    /// Where the picture goes now (all it may cover, for a genie), and how
    /// opaque it is.
    fn place(&self) -> (Rect, u32) {
        match self.kind {
            // Out of its icon in the dock: it grows from there to its place,
            // on a spring (just past its size, and back).
            FxKind::Open => {
                let t = self.anim.t() as f32 / 1000.0;
                let k = SPRING.eval(t);
                let from = self.icon();
                let mix = |a: i32, b: i32| a + round((b - a) as f32 * k);
                let (w, h) = (mix(from.w, self.at.w).max(1), mix(from.h, self.at.h).max(1));
                let (cx, cy) = (mix(from.x * 2 + from.w, self.at.x * 2 + self.at.w), mix(from.y * 2 + from.h, self.at.y * 2 + self.at.h));
                let a = ((t * 3.0).min(1.0) * 255.0) as u32;
                (Rect::new((cx - w) / 2, (cy - h) / 2, w, h), a)
            }
            FxKind::Close => {
                let t = self.anim.out();
                (ui::scale_rect(self.at, ui::lerp(1000, 900, t)), (1000 - t) * 255 / 1000)
            }
            // The genie: drawn bent (see `draw_genie`), within these.
            FxKind::Minimize | FxKind::Restore => {
                let t = self.genie_t();
                (self.at.union(&self.icon()), (255.0 * (1.0 - ((t - 0.8) / 0.2).clamp(0.0, 1.0) * 0.7)) as u32)
            }
            FxKind::Zoom(from) => (ui::lerp_rect(from, self.at, self.anim.out()), 255),
        }
    }
}

impl Fx {
    /// The genie: the window pours into its dock icon. First its bottom
    /// narrows towards the icon, the sides bending in a long S, then it
    /// slides down through that neck into the icon, narrower the lower each
    /// row is. Backwards to come out.
    fn draw_genie(&self, c: &mut Canvas, opacity: u32) {
        let t = self.genie_t();
        let smooth = |v: f32| {
            let v = v.clamp(0.0, 1.0);
            v * v * (3.0 - 2.0 * v)
        };
        let (a, d) = (self.at, self.icon());
        // The neck forms in the first half, the slide takes the rest.
        let bend = smooth(t / 0.45);
        let slide = smooth((t - 0.3) / 0.7);
        let (ay, ab, db) = (a.y as f32, a.bottom() as f32, d.bottom() as f32);
        let top = ay + (d.y as f32 - ay) * slide;
        let bottom = ab + (db - ab) * slide;
        let reach = (db - ay).max(1.0);
        let (al, ar, dl, dr) = (a.x as f32, a.right() as f32, d.x as f32, d.right() as f32);
        let span = |y: f32| {
            let k = bend * smooth((y - ay) / reach);
            (al + (dl - al) * k, ar + (dr - ar) * k)
        };
        c.draw_warped(&self.snap, top, bottom, span, opacity);
    }
}

enum Drag {
    Move(u32, i32, i32),
    /// Resizing: the window, the edge or corner held, the window's frame
    /// and the pointer when it began.
    Resize(u32, wm::Handle, wm::R, i32, i32),
    /// A press on a window's content: moves go to the app.
    Body(u32),
    /// The bar's sliders: the control centre's, the volume or brightness
    /// bar, the song's position.
    Volume,
    Brightness,
    Hud,
    Seek,
    /// The player's volume.
    MVol,
}

/// Files carried with the pointer out of a window, until the button goes up.
struct Carry {
    paths: Vec<String>,
    /// The icon drawn under the pointer.
    icon: &'static str,
    /// The window they came from.
    from: u32,
    /// The window under them that was told last.
    over: Option<u32>,
    /// The dock icon under them, when its app takes them.
    dock: Option<usize>,
    /// Ctrl or Alt held: they will be copied (a "+" on the icon).
    copy: bool,
}

/// What a carried icon may cover around the pointer.
fn carry_rect(x: i32, y: i32) -> Rect {
    Rect::new(x - 100, y - 56, 200, 140)
}

/// Does a dock icon take files dropped on it?
fn takes_files(item: &DockItem) -> bool {
    matches!(item.kind.as_str(), "trash" | "files" | "textedit" | "photos" | "viewer" | "music")
}

/// The overview (Mission Control): the desktops at the top, the windows of
/// this one side by side below.
struct Overview {
    anim: Anim,
    closing: bool,
    /// Drawn once more after coming in (see [`Popup::settled`]).
    settled: bool,
    /// A picture of every window shown on some desktop, taken on opening:
    /// the window, the picture, its bounds and its frame then.
    snaps: Vec<(u32, Canvas, Rect, Rect)>,
    /// A window pressed: which, where, and whether it is being dragged.
    held: Option<(u32, i32, i32, bool)>,
    /// Three fingers are swiping it in or out: how far it is, 0..=1000.
    follow: Option<u32>,
}

impl Overview {
    /// How far it has come in, 0..=1000.
    fn shown(&self) -> u32 {
        if let Some(p) = self.follow {
            return p;
        }
        let t = self.anim.out();
        if self.closing {
            1000 - t
        } else {
            t
        }
    }

    /// How far the windows have glided to the grid, 0..=1: with a little
    /// spring coming in, eased going back.
    fn glide(&self) -> f32 {
        if let Some(p) = self.follow {
            return p as f32 / 1000.0;
        }
        let t = self.anim.t() as f32 / 1000.0;
        if self.closing {
            1.0 - EASE.eval(t)
        } else {
            SPRING.eval(t)
        }
    }
}

const MAX_SPACES: usize = 6;
/// How long the desktop's name stays up after a switch.
const SPACE_HUD_MS: u64 = 900;

/// How far three fingers go to bring a whole desktop across (µm).
const SWIPE_ACROSS_UM: i32 = 70_000;
/// How far they go up to bring the whole overview in (µm).
const SWIPE_UP_UM: i32 = 40_000;
/// How long the desktops take to glide to their place once the fingers lift.
const SWIPE_SETTLE_MS: u64 = 300;

/// A swipe of three fingers that the desktop follows: sideways the
/// desktops move with them, up and down the overview comes and goes.
struct DeskSwipe {
    sideways: bool,
    /// Sideways: how far the desktops have moved (units; positive, the one
    /// before comes in from the left).
    off: i32,
    /// The fingers lifted: from where to where the desktops glide, and the
    /// desktop shown after.
    settle: Option<(Anim, i32, i32, usize)>,
    /// Up and down: whether the overview was open when the fingers began,
    /// and how far in it is now (0..=1000).
    was_open: bool,
    shown: u32,
}

#[derive(Clone, Copy)]
enum Ending {
    PowerOff,
    Restart,
}

/// A program launched whose first window has not come yet (Firefox takes
/// most of a minute): its icon waits in the dock where its window's icon
/// will be, and the bar shows it starting (see [`bar`]).
struct Starting {
    /// The program file: launching it again meanwhile starts no second copy.
    path: String,
    /// The window kind its windows will have (their icon), and its name.
    kind: String,
    icon: String,
    label: String,
    pid: u32,
    /// When it was launched (uptime, ms).
    since: u64,
    /// It may take minutes ([`SLOW_START_TIMEOUT_MS`]).
    slow: bool,
    /// What to say if it ends without a window (None: the usual words).
    fail: Option<String>,
}

/// How long a program may take to show its first window before its icon
/// leaves the dock; one that says it is slow (Wine making its C: drive).
const START_TIMEOUT_MS: u64 = 120_000;
const SLOW_START_TIMEOUT_MS: u64 = 420_000;

/// How far each new window goes right and down from the one opened before.
const CASCADE: i32 = 28;

struct Desktop {
    /// The whole screen, every monitor.
    w: i32,
    h: i32,
    /// The monitors, left to right, side by side with their tops at 0, and
    /// which one is the primary (see [`Desktop::main_mon`]).
    mons: Vec<Rect>,
    main_at: usize,
    sharp: Canvas,
    blur: Canvas,
    /// The wallpaper with the windows at rest on it, as one picture.
    backdrop: Backdrop,
    windows: Vec<Window>,
    next_id: u32,
    drag: Option<Drag>,
    popup: Option<Popup>,
    /// The panel of shortcuts (the logo key held, or Just+K).
    cheat: Option<Cheat>,
    /// The panel came while the logo key was held: its release is not the
    /// logo key alone.
    cheat_held: bool,
    /// The windows Just+D minimised, to bring back with Just+D again.
    peeked: Vec<u32>,
    /// The snipping tool, while it is on the screen.
    snip: Option<snip::Snip>,
    /// When a delayed snip starts (uptime in milliseconds).
    snip_at: Option<u64>,
    fx: Vec<Fx>,
    /// The launchpad's icon an app was opened from, and when: its window
    /// grows out of there instead of the dock.
    launched_from: Option<(Rect, u64)>,
    /// An icon bouncing because its app is starting.
    bounce: Option<(String, Anim)>,
    /// Programs launched that have no window yet.
    starting: Vec<Starting>,
    /// Windows programs that crashed in this tick (see check_wine).
    crashed: Vec<u32>,
    mouse: (i32, i32),
    minute: u64,
    /// The window opened last: the next one goes a step from it.
    last_new: Option<u32>,
    /// The window under the pointer that was told about it last.
    hovered: Option<u32>,
    /// The notifications shown so far (newest last), for the notification
    /// centre: title, text, icon, "hh:mm".
    history: Vec<(String, String, String, String)>,
    /// Do not disturb: notifications go to the centre without a banner.
    quiet: bool,
    /// When the user last pressed a key or moved the pointer (uptime, ms).
    last_input: u64,
    /// Where the window being dragged would snap if dropped now.
    snap_preview: Option<Rect>,
    /// The virtual desktop shown, and how many there are.
    space: usize,
    spaces: usize,
    overview: Option<Overview>,
    /// The desktop's name, shown for a moment after a switch.
    space_hud: Option<Anim>,
    /// A swipe of three fingers going on.
    swipe: Option<DeskSwipe>,
    /// Files being dragged out of a window.
    carry: Option<Carry>,
    /// The dynamic bar and what it shows.
    sh: Shell,
    /// The apps kept in the dock, and the settings' list they come from.
    pinned: Vec<DockItem>,
    pins_from: Option<Vec<String>>,
    /// How many times the settings had changed when they were last looked at.
    settings_seen: u32,
    /// The dock icon whose menu is open.
    dock_menu: Option<DockItem>,
    /// The widgets and the chips on the desktop.
    desk: Desk,
}

fn now() -> DateTime {
    time::from_epoch(time::now())
}

impl Desktop {
    /// The time and the date, floating at the top in the middle (gone
    /// under a full-screen window and the launchpad): they open the
    /// notifications.
    fn clock_btn(&self) -> Rect {
        let (clock, date) = clock_strings();
        let m = self.main_mon();
        let w = text::width(Font::Clock22, &clock) + 18 + text::width(Font::Clock22, &date) + 32;
        let (h, _) = text::metrics(Font::Clock22);
        Rect::new(m.x + (m.w - w) / 2, m.y + 26 - 8, w, h + 16)
    }

    /// A dot for each desktop under the clock, when there is more than one:
    /// it opens the overview.
    fn spaces_btn(&self) -> Option<Rect> {
        let cb = self.clock_btn();
        let w = self.spaces as i32 * 14 + 18;
        (self.spaces > 1 && self.clock_shown()).then(|| Rect::new(cb.x + cb.w / 2 - w / 2, cb.bottom() + 2, w, 20))
    }

    /// Is a window over the clock (one taller than the work area, or moved
    /// up there)? Then the clock is part of the desktop under it, and clicks
    /// there are the window's.
    fn clock_covered(&self) -> bool {
        if !self.clock_shown() {
            return false;
        }
        let mut cb = self.clock_btn();
        if let Some(sp) = self.spaces_btn() {
            cb = cb.union(&sp);
        }
        self.windows.iter().any(|w| w.shown(self.space) && w.rect.overlaps(&cb))
    }

    /// The clock is on the desktop (not under a full-screen window, the
    /// launchpad or the lock screen, which has its own).
    fn clock_shown(&self) -> bool {
        !self.full_screen() && !self.sh.locked && self.sh.bar.state != BarState::Launch && !self.desk_editing()
    }

    /// What the clock and the desktop dots may paint.
    fn clock_zone(&self) -> Rect {
        let cb = self.clock_btn();
        let mut r = cb;
        if let Some(sp) = self.spaces_btn() {
            r = r.union(&sp);
        }
        // Room for a clock that grows by a digit, and for the hover pill.
        r.grow(24)
    }

    // ------------------------------------------------------------------
    // The dock

    fn dock_items(&self) -> Vec<DockItem> {
        let mut v: Vec<DockItem> = self.pinned.clone();
        // Running apps that are not pinned (a built-in one can be kept in
        // the dock from its menu).
        for w in &self.windows {
            let kind = w.app.kind();
            if kind == "trash" || v.iter().any(|d| d.kind == kind) {
                continue;
            }
            let built_in = apps::BUILT_IN.iter().find(|(id, _, _)| *id == kind && !matches!(*id, "viewer")).map(|(id, _, _)| *id);
            v.push(DockItem {
                id: built_in.unwrap_or("").into(),
                icon: w.app.icon().into(),
                label: apps::app_name(w.app.kind(), &w.app.title()),
                kind: kind.into(),
                launch: built_in.map(Launch::App),
                pin: built_in.unwrap_or("").into(),
                kept: false,
            });
        }
        // Programs starting, where their first window's icon will go.
        for s in &self.starting {
            if v.iter().any(|d| d.kind == s.kind) {
                continue;
            }
            v.push(DockItem {
                id: String::new(),
                icon: s.icon.clone(),
                label: s.label.clone(),
                kind: s.kind.clone(),
                // Pressed again: it hops (no second copy).
                launch: Some(Launch::Spawn(s.path.clone())),
                pin: String::new(),
                kept: false,
            });
        }
        v.push(DockItem {
            id: "trash".into(),
            icon: "trash".into(),
            label: "Cestino".into(),
            kind: "trash".into(),
            launch: Some(Launch::App("trash")),
            pin: String::new(),
            kept: false,
        });
        v
    }

    /// Where windows go on monitor `m`: on the primary all of it above the
    /// bar at rest but a margin, on the others all of it but a margin.
    fn work_area_on(&self, m: Rect) -> Rect {
        if m != self.main_mon() {
            return m.grow(-8);
        }
        let k = justshell::bar::scale(m.w as f32, m.h as f32);
        let wh = justshell::wm::work_h(m.h, k);
        Rect::new(m.x + 14, m.y + 14, m.w - 28, wh - 14)
    }

    /// The whole screen: every monitor.
    fn screen(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    /// The primary monitor: the clock, the dock and the bar are there, and
    /// the launcher, the overview and the notifications.
    fn main_mon(&self) -> Rect {
        self.mons.get(self.main_at).copied().unwrap_or(self.screen())
    }

    /// The monitor with (`x`, `y`) on it (the primary for a point on none).
    fn monitor_at(&self, x: i32, y: i32) -> Rect {
        self.mons.iter().copied().find(|m| m.contains(x, y)).unwrap_or(self.main_mon())
    }

    /// The monitor a window with the frame `r` is on: the one with its
    /// centre, or the nearest when the centre is on none.
    fn monitor_of(&self, r: Rect) -> Rect {
        let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
        let away = |m: &Rect| (cx - cx.clamp(m.x, m.right() - 1)).abs() + (cy - cy.clamp(m.y, m.bottom() - 1)).abs();
        self.mons.iter().copied().min_by_key(away).unwrap_or(self.main_mon())
    }

    /// Where a window with the frame `r` goes maximised: all of its monitor.
    fn full_area(&self, r: Rect) -> Rect {
        self.monitor_of(r)
    }

    /// Is a full-screen window in front on the primary monitor? Then the
    /// dock hides (one on another monitor leaves the dock and the clock be).
    fn full_screen(&self) -> bool {
        self.sh.bar.state != BarState::Launch
            && self.focused().and_then(|id| self.window(id)).is_some_and(|w| w.full() && self.monitor_of(w.rect) == self.main_mon())
    }

    // ------------------------------------------------------------------
    // Windows

    fn window_mut(&mut self, id: u32) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    fn window(&self, id: u32) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    fn focused(&self) -> Option<u32> {
        self.windows.iter().rev().find(|w| w.shown(self.space) && !w.app.floating()).map(|w| w.id)
    }

    /// The floating windows (the keyboard on the screen) go back over the
    /// others, in the order they were.
    fn float_up(&mut self, l: &mut Looper) {
        let first = self.windows.iter().position(|w| w.app.floating());
        let Some(first) = first else { return };
        if self.windows[first..].iter().all(|w| w.app.floating()) {
            return;
        }
        let all = core::mem::take(&mut self.windows);
        let (floats, rest): (Vec<Window>, Vec<Window>) = all.into_iter().partition(|w| w.app.floating());
        for w in &floats {
            l.damage(w.bounds());
        }
        self.windows = rest;
        self.windows.extend(floats);
    }

    fn moving(&self, id: u32) -> bool {
        self.fx.iter().any(|f| f.id == id)
    }

    pub(super) fn raise(&mut self, l: &mut Looper, id: u32) {
        // A window on another desktop: go there.
        if let Some(space) = self.window(id).map(|w| w.space).filter(|&s| s != self.space) {
            self.go_to_space(l, space);
        }
        if let Some(i) = self.windows.iter().position(|w| w.id == id) {
            let before = self.focused();
            let win = self.windows.remove(i);
            // The backdrop sees by itself which windows changed places or
            // lost the focus.
            l.damage_over(win.bounds());
            self.windows.push(win);
            // Its family comes along: the window it belongs to and the
            // dialogs, which go back above it (and the top one has the
            // focus: a click on a window with a dialog open is the
            // dialog's).
            for m in self.family(id) {
                if self.window(m).is_some_and(|w| w.minimized) {
                    self.start_fx(l, m, FxKind::Restore);
                    if let Some(w) = self.window_mut(m) {
                        w.minimized = false;
                        w.app.restored();
                    }
                }
            }
            self.restack(l);
            // The window that lost focus redraws its title.
            for f in [before, self.focused()].into_iter().flatten() {
                if let Some(w) = self.window(f) {
                    l.damage_over(w.bounds());
                }
            }
            l.damage_over(self.clock_zone());
        }
    }

    // ------------------------------------------------------------------
    // Dialogs: windows that belong to another (a Linux program's
    // `xdg_toplevel.set_parent`, see [`App::parent`])

    /// The window each window belongs to, as an index into `windows`
    /// (None: its own), with loops cut.
    fn parents(&self) -> Vec<Option<usize>> {
        let keys: Vec<u64> = self.windows.iter().map(|w| w.app.ident()).collect();
        let mut up: Vec<Option<usize>> = self
            .windows
            .iter()
            .enumerate()
            .map(|(i, w)| match w.app.parent() {
                0 => None,
                k => keys.iter().position(|&o| o == k).filter(|&j| j != i),
            })
            .collect();
        let n = up.len();
        for i in 0..n {
            let mut p = up[i];
            for _ in 0..n {
                match p {
                    Some(j) if j == i => {
                        up[i] = None;
                        break;
                    }
                    Some(j) => p = up[j],
                    None => break,
                }
            }
        }
        up
    }

    /// Window `id` and its dialogs, theirs too, bottom to top.
    fn with_dialogs(&self, id: u32) -> Vec<u32> {
        let up = self.parents();
        let Some(i) = self.windows.iter().position(|w| w.id == id) else { return Vec::new() };
        (0..up.len()).filter(|&j| below(&up, j, i)).map(|j| self.windows[j].id).collect()
    }

    /// The family window `id` is in: the window at its bottom and all its
    /// dialogs, bottom to top.
    fn family(&self, id: u32) -> Vec<u32> {
        let up = self.parents();
        let Some(i) = self.windows.iter().position(|w| w.id == id) else { return Vec::new() };
        let r = family_root(&up, i);
        (0..up.len()).filter(|&j| family_root(&up, j) == r).map(|j| self.windows[j].id).collect()
    }

    /// Moves window `id` to desktop `n`, with its family.
    fn family_to_space(&mut self, id: u32, n: usize) {
        for m in self.family(id) {
            if let Some(w) = self.window_mut(m) {
                w.space = n;
            }
        }
    }

    /// Keeps every dialog right above the window it belongs to (its own
    /// dialogs above it), on that window's desktop. A family stays where
    /// its top window is, so raising any of them brings them all up.
    fn restack(&mut self, l: &mut Looper) {
        self.float_up(l);
        let up = self.parents();
        if up.iter().all(|p| p.is_none()) {
            return;
        }
        let n = up.len();
        let roots: Vec<usize> = (0..n).map(|i| family_root(&up, i)).collect();
        let mut top = alloc::vec![0; n];
        for (i, &r) in roots.iter().enumerate() {
            top[r] = top[r].max(i);
        }
        let mut families: Vec<usize> = (0..n).filter(|&i| roots[i] == i).collect();
        families.sort_by_key(|&r| top[r]);
        // Each family: its window, then each dialog (in the order they are
        // in now) followed by its own.
        let mut order = Vec::with_capacity(n);
        for r in families {
            let mut next = alloc::vec![r];
            while let Some(i) = next.pop() {
                order.push(i);
                next.extend((0..n).rev().filter(|&j| up[j] == Some(i)));
            }
        }
        let spaces: Vec<usize> = roots.iter().map(|&r| self.windows[r].space).collect();
        let same = order.iter().enumerate().all(|(k, &i)| k == i) && self.windows.iter().zip(&spaces).all(|(w, &s)| w.space == s);
        if same || order.len() != n {
            return;
        }
        let before = self.focused();
        let mut old: Vec<Option<Window>> = core::mem::take(&mut self.windows).into_iter().map(Some).collect();
        for (k, &i) in order.iter().enumerate() {
            let Some(mut w) = old[i].take() else { continue };
            if k != i || w.space != spaces[i] {
                l.damage(w.bounds());
            }
            w.space = spaces[i];
            self.windows.push(w);
        }
        self.windows.extend(old.into_iter().flatten());
        for f in [before, self.focused()].into_iter().flatten() {
            if let Some(w) = self.window(f) {
                l.damage(w.bounds());
            }
        }
        l.damage(self.clock_zone());
    }

    /// Starts an animation of window `id` (it is drawn as a picture until
    /// the end).
    fn start_fx(&mut self, l: &mut Looper, id: u32, kind: FxKind) {
        self.fx.retain(|f| f.id != id || matches!(f.kind, FxKind::Close));
        let focused = self.focused() == Some(id) || kind == FxKind::Open;
        let blur = core::mem::replace(&mut self.blur, Canvas::new(0, 0, 0));
        let mut dock = self.window(id).map(|w| self.dock_icon_of(w.app.kind())).unwrap_or_default();
        // Opened a moment ago from the launchpad: out of that icon.
        if kind == FxKind::Open {
            if let Some((r, at)) = self.launched_from.take() {
                if crate::gui::anim_ms() < at + 4000 {
                    dock = r;
                }
            }
        }
        // On the screen as it is now, if nothing is over it: most of its
        // picture is there already.
        let kept = self.window(id).is_some_and(|w| self.backdrop.shows(id, w.bounds(), focused, l.changed())).then(|| self.backdrop.take()).flatten();
        let Some(win) = self.window_mut(id) else {
            self.blur = blur;
            return;
        };
        let (snap, at) = win.snapshot(&blur, focused, kept.as_ref());
        self.blur = blur;
        if kept.is_some() {
            self.backdrop.give(kept);
        }
        l.damage_over(at);
        self.fx.push(Fx { id, kind, anim: Anim::new(Fx::ms(kind)), snap, at, dock, last: at });
    }

    fn open(&mut self, l: &mut Looper, mut app: Box<dyn App>, single: bool) -> u32 {
        if single {
            if let Some(id) = self.windows.iter().rev().find(|w| w.app.kind() == app.kind()).map(|w| w.id) {
                self.raise(l, id);
                return id;
            }
        }
        // A dialog opens over the middle of the window it belongs to, on
        // that one's desktop (minimised with it if it is).
        let parent = match app.parent() {
            0 => None,
            k => self.windows.iter().find(|w| w.app.ident() == k).map(|w| (w.rect, w.space, w.minimized)),
        };
        // On that window's monitor; any other on the pointer's, where the
        // user asked for it.
        let mon = match parent {
            Some((r, ..)) => self.monitor_of(r),
            None => self.monitor_at(self.mouse.0, self.mouse.1),
        };
        let work = self.work_area_on(mon);
        let (aw, ah) = Window::outer_size(app.size().0, app.size().1);
        // A window taller than that that cannot be made smaller (a Windows
        // dialog on a small screen) covers the clock too, rather than
        // losing its bottom; any other fits in the work area.
        let area = if ah > work.h && !app.resizable() { Rect::new(work.x, mon.y + 4, work.w, work.bottom() - mon.y - 4) } else { work };
        let (aw, full_h) = (aw.min(area.w), ah.min(area.h));
        let at = app.take_place();
        let (x, y) = match parent {
            Some((r, ..)) => match at {
                // Where its program wants it over that window.
                Some(at) => place_from(r, at, aw, full_h, area),
                None => place_over(r, aw, full_h, area),
            },
            // The keyboard on the screen: at the bottom in the middle, over
            // the dock's row, as a tablet's.
            None if app.floating() => (area.x + (area.w - aw) / 2, area.bottom() - full_h - 8),
            None => self.place_new(aw, full_h, area),
        };
        let id = self.next_id;
        self.next_id += 1;
        if parent.is_none() {
            self.last_new = Some(id);
        }
        let mut win = Window::new(id, app, x, y);
        win.space = parent.map_or(self.space, |p| p.1);
        win.minimized = parent.is_some_and(|p| p.2);
        let shown = win.shown(self.space);
        win.rect.w = aw;
        win.rect.h = full_h;
        let kind = String::from(win.app.kind());
        if let Some(prev) = self.windows.last() {
            l.damage_over(prev.bounds());
        }
        // A program that was starting has its window: its icon in the dock
        // is the window's now.
        if self.starting.iter().any(|s| s.kind == kind) {
            l.damage_over(self.dock_zone());
            self.starting.retain(|s| s.kind != kind);
        }
        self.windows.push(win);
        if shown {
            self.start_fx(l, id, FxKind::Open);
        }
        // A dialog brings its window up, right below it.
        self.restack(l);
        l.damage_over(self.dock_zone());
        l.damage_over(self.clock_zone());
        self.bounce_icon(&kind);
        id
    }

    fn bounce_icon(&mut self, kind: &str) {
        self.bounce = Some((String::from(kind), Anim::new(650)));
    }

    /// Where a new window `w` x `h` goes in `area`: in the middle (a little
    /// above it), or [`CASCADE`] right and down from the window opened
    /// before it while that one is still out on this desktop, so that the
    /// start of that one's title row still shows. Past the bottom it stays
    /// at the bottom (there is little room below most windows); past the
    /// right edge it goes back to the middle. Its title row is always
    /// inside the area.
    fn place_new(&self, w: i32, h: i32, area: Rect) -> (i32, i32) {
        // Of the room left, two fifths above and three below.
        let middle = (area.x + (area.w - w) / 2, area.y + (area.h - h) * 2 / 5);
        let prev = self.last_new.and_then(|id| self.window(id)).filter(|p| p.shown(self.space) && !p.full() && p.snapped.is_none());
        let (mut x, mut y) = match prev {
            Some(p) => (p.rect.x + CASCADE, p.rect.y + CASCADE),
            None => middle,
        };
        y = y.min(area.bottom() - h);
        if x < area.x || y < area.y || x + w > area.right() {
            (x, y) = middle;
        }
        (x.clamp(area.x, (area.right() - w).max(area.x)), y.clamp(area.y, (area.bottom() - h).max(area.y)))
    }

    fn open_id(&mut self, l: &mut Looper, id: &'static str) {
        if id == "launcher" {
            self.toggle_launcher(l);
            return;
        }
        if id == "snipping" {
            self.start_snip(l);
            return;
        }
        if id == "magnifier" {
            crate::gui::magnifier::toggle();
            return;
        }
        if let Some(app) = apps::open(id) {
            let single = apps::single(id);
            self.open(l, app, single);
        }
    }

    pub(super) fn close_window(&mut self, l: &mut Looper, id: u32) {
        if !self.windows.iter().any(|w| w.id == id) {
            return;
        }
        self.start_fx(l, id, FxKind::Close);
        if let Some(i) = self.windows.iter().position(|w| w.id == id) {
            let mut win = self.windows.remove(i);
            win.app.close();
            l.damage_over(win.bounds());
        }
        l.damage_over(self.dock_zone());
        l.damage_over(self.clock_zone());
        if let Some(top) = self.windows.last() {
            l.damage_over(top.bounds());
        }
    }

    pub(super) fn minimize(&mut self, l: &mut Looper, id: u32) {
        // Its dialogs go with it (and come back with it when it is raised).
        let space = self.space;
        let going: Vec<u32> =
            self.with_dialogs(id).into_iter().filter(|&m| m == id || self.window(m).is_some_and(|w| w.shown(space))).collect();
        for &m in &going {
            self.start_fx(l, m, FxKind::Minimize);
        }
        if let Some(top) = self.windows.iter().rev().filter(|w| !going.contains(&w.id) && w.shown(self.space)).map(|w| w.bounds()).next() {
            l.damage_over(top);
        }
        l.damage_over(self.clock_zone());
    }

    /// Where window `id` goes maximised: its monitor above the bar (on
    /// another monitor, all of it but a margin).
    fn max_area(&self, r: Rect) -> Rect {
        let m = self.monitor_of(r);
        if m != self.main_mon() {
            return m.grow(-8);
        }
        let k = justshell::bar::scale(m.w as f32, m.h as f32);
        wm::from_r(justshell::wm::maximized(m.w, m.h, k)).offset(m.x, m.y)
    }

    /// Maximises window `id`, or puts it back (the bar stays in sight).
    fn zoom(&mut self, l: &mut Looper, id: u32) {
        let Some(max) = self.window(id).map(|w| self.max_area(w.rect)) else { return };
        let Some(win) = self.window_mut(id) else { return };
        if win.full() || !win.app.resizable() && win.mode.free() {
            return;
        }
        let before = win.bounds();
        let (mode, r) = win.mode.toggle_max(wm::to_r(win.rect), wm::to_r(max));
        win.mode = mode;
        win.rect = wm::from_r(r);
        win.snapped = None;
        l.damage(before);
        let after = win.bounds();
        l.damage(after);
        self.start_fx(l, id, FxKind::Zoom(before));
        l.damage(self.clock_zone());
    }

    /// Window `id` full screen (the whole monitor, the bar hides), or back.
    fn full(&mut self, l: &mut Looper, id: u32) {
        let Some(screen) = self.window(id).map(|w| self.full_area(w.rect)) else { return };
        let Some(win) = self.window_mut(id) else { return };
        let before = win.bounds();
        let (mode, r) = win.mode.toggle_full(wm::to_r(win.rect), wm::to_r(screen));
        win.mode = mode;
        win.rect = wm::from_r(r);
        l.damage(before);
        let after = win.bounds();
        l.damage(after);
        self.start_fx(l, id, FxKind::Zoom(before));
        l.damage(self.screen());
        self.sync_hidden(l);
    }

    /// Where a window dropped at (`x`, `y`) snaps: a half at the left or
    /// right edge of a monitor, a quarter near a corner, the whole monitor
    /// at the top. An edge between two monitors does not snap: the pointer
    /// goes through it to the other one.
    fn snap_zone(&self, x: i32, y: i32) -> Option<Rect> {
        const EDGE: i32 = 4;
        let m = self.monitor_at(x, y);
        let outer = |at: i32| !self.mons.iter().any(|o| *o != m && o.contains(at, y));
        let left = x <= m.x + EDGE && outer(m.x - 1);
        let right = x >= m.right() - 1 - EDGE && outer(m.right());
        if !left && !right {
            return (y <= m.y + EDGE).then_some(m);
        }
        Some(self.snap_half(m, left, y))
    }

    /// The left (or right) half of monitor `m`'s work area, or a quarter of
    /// it when `y` is near a corner.
    fn snap_half(&self, m: Rect, left: bool, y: i32) -> Rect {
        const CORNER: i32 = 90;
        let a = self.work_area_on(m);
        let (hw, hh) = (a.w / 2 - 4, a.h / 2 - 4);
        let x0 = if left { a.x } else { a.right() - hw };
        if y < a.y + CORNER {
            Rect::new(x0, a.y, hw, hh)
        } else if y > a.bottom() - CORNER {
            Rect::new(x0, a.bottom() - hh, hw, hh)
        } else {
            Rect::new(x0, a.y, hw, a.h)
        }
    }

    /// One of the snap zones by name, for the keyboard (Ctrl+Alt with the
    /// arrows or U, I, J, K, as Rectangle does on the Mac), on the monitor
    /// of window `id`.
    fn snap_named(&self, id: u32, key: Key) -> Option<Rect> {
        let m = self.window(id).map_or(self.main_mon(), |w| self.monitor_of(w.rect));
        let a = self.work_area_on(m);
        let (top, mid, bottom) = (a.y + 1, a.y + a.h / 2, a.bottom() - 2);
        let (left, y) = match key {
            Key::Left => (true, mid),
            Key::Right => (false, mid),
            Key::Char('u') | Key::Char('U') => (true, top),
            Key::Char('i') | Key::Char('I') => (false, top),
            Key::Char('j') | Key::Char('J') => (true, bottom),
            Key::Char('k') | Key::Char('K') => (false, bottom),
            _ => return None,
        };
        Some(self.snap_half(m, left, y))
    }

    /// Fits window `id` into `zone` (a whole monitor means maximised).
    fn snap(&mut self, l: &mut Looper, id: u32, zone: Rect) {
        if self.mons.contains(&zone) {
            if self.window(id).is_some_and(|w| w.mode.free()) {
                self.zoom(l, id);
            }
            return;
        }
        let Some(win) = self.window_mut(id) else { return };
        if win.full() {
            return;
        }
        let before = win.bounds();
        if let wm::Mode::Maximized { restore } = win.mode {
            win.rect = wm::from_r(restore);
            win.mode = wm::Mode::Normal;
        }
        if win.snapped.is_none() {
            win.snapped = Some(win.rect);
        }
        win.rect = zone;
        l.damage(before);
        l.damage(win.bounds());
        self.start_fx(l, id, FxKind::Zoom(before));
        l.damage(self.clock_zone());
    }

    /// Back to the size and place it had before snapping or maximising.
    fn unsnap(&mut self, l: &mut Looper, id: u32) {
        if self.window(id).is_some_and(|w| w.full()) {
            self.full(l, id);
            return;
        }
        if self.window(id).is_some_and(|w| w.mode.is_max()) {
            self.zoom(l, id);
            return;
        }
        let Some(win) = self.window_mut(id) else { return };
        let Some(r) = win.snapped.take() else { return };
        let before = win.bounds();
        win.rect = r;
        l.damage(before);
        l.damage(win.bounds());
        self.start_fx(l, id, FxKind::Zoom(before));
    }

    // ------------------------------------------------------------------
    // Virtual desktops

    /// Shows desktop `n` (the last one if there are fewer); a window being
    /// dragged comes along.
    fn go_to_space(&mut self, l: &mut Looper, n: usize) {
        let n = n.min(self.spaces - 1);
        if let Some(Drag::Move(id, ..)) = self.drag {
            self.family_to_space(id, n);
        }
        if n != self.space {
            self.space = n;
            l.damage(self.screen());
        }
        if self.overview.is_none() {
            self.space_hud = Some(Anim::new(SPACE_HUD_MS));
            l.damage(ui::with_shadow(self.space_hud_rect()));
        }
    }

    /// Moves window `id` to desktop `n` (a new one just past the last) and
    /// follows it there.
    fn send_to_space(&mut self, l: &mut Looper, id: u32, n: usize) {
        if n >= self.spaces && self.spaces < MAX_SPACES {
            self.spaces += 1;
        }
        let n = n.min(self.spaces - 1);
        if let Some(i) = self.windows.iter().position(|w| w.id == id) {
            let w = self.windows.remove(i);
            self.windows.push(w);
            self.family_to_space(id, n);
            self.restack(l);
        }
        self.go_to_space(l, n);
    }

    /// Removes desktop `n`: its windows join the one before.
    fn remove_space(&mut self, l: &mut Looper, n: usize) {
        if self.spaces <= 1 || n >= self.spaces {
            return;
        }
        let to = n.saturating_sub(1);
        let shift = |s: usize| match s {
            s if s == n => to,
            s if s > n => s - 1,
            s => s,
        };
        for w in self.windows.iter_mut() {
            w.space = shift(w.space);
        }
        self.space = shift(self.space);
        self.spaces -= 1;
        l.damage(self.screen());
    }

    /// Three fingers moved (µm since they began): the desktops, or the
    /// overview, follow them.
    fn swipe_move(&mut self, l: &mut Looper, dx: i32, dy: i32) {
        if self.sh.ending.is_some() {
            return;
        }
        if self.swipe.as_ref().is_none_or(|s| s.settle.is_some()) {
            // A new swipe: the last one's glide jumps to its end.
            self.swipe_finish(l);
            let sideways = dx.abs() >= dy.abs();
            let open = self.overview.as_ref().is_some_and(|o| !o.closing);
            if sideways && self.overview.is_some() {
                return;
            }
            if !sideways {
                // Down with no overview: nothing to take away.
                if !open && dy > 0 {
                    return;
                }
                if !open {
                    self.open_overview(l);
                }
            }
            self.swipe = Some(DeskSwipe { sideways, off: 0, settle: None, was_open: open, shown: if open { 1000 } else { 0 } });
        }
        let (w, space, spaces) = (self.w.max(1), self.space, self.spaces);
        let Some(s) = &mut self.swipe else { return };
        if s.sideways {
            let mut off = (dx as i64 * w as i64 / SWIPE_ACROSS_UM as i64) as i32;
            let there = if off < 0 { space + 1 < spaces } else { space > 0 };
            if !there {
                // No desktop that way: it gives a little, as on a rubber band.
                off /= 6;
            }
            s.off = off.clamp(-w, w);
        } else {
            let p = (-dy as i64 * 1000 / SWIPE_UP_UM as i64) as i32;
            let shown = if s.was_open { 1000 + p } else { p };
            s.shown = shown.clamp(0, 1000) as u32;
            if let Some(o) = &mut self.overview {
                o.follow = Some(s.shown);
                o.closing = false;
                o.held = None;
            }
        }
        l.damage(self.screen());
    }

    /// The fingers lifted: the desktops glide to the nearer one (or the
    /// next, if they went a fifth of the way), the overview opens or goes.
    fn swipe_end(&mut self, l: &mut Looper) {
        let (w, space, spaces) = (self.w.max(1), self.space, self.spaces);
        let Some(s) = &mut self.swipe else { return };
        if s.settle.is_some() {
            return;
        }
        if s.sideways {
            let next = if s.off < 0 { (space + 1 < spaces).then(|| (-w, space + 1)) } else { space.checked_sub(1).map(|n| (w, n)) };
            let (to, then) = match next {
                Some(n) if s.off.abs() > w / 5 => n,
                _ => (0, space),
            };
            s.settle = Some((Anim::new(SWIPE_SETTLE_MS), s.off, to, then));
        } else {
            let open = if s.was_open { s.shown > 700 } else { s.shown > 300 };
            let shown = s.shown;
            self.swipe = None;
            if let Some(o) = &mut self.overview {
                o.follow = None;
                o.settled = false;
                if open {
                    o.closing = false;
                    o.anim = Anim::from_out(460, shown);
                } else {
                    o.closing = true;
                    o.anim = Anim::from_out(300, 1000 - shown);
                }
            }
        }
        l.damage(self.screen());
    }

    /// A frame of the desktops' glide after the fingers lifted.
    fn swipe_settle(&mut self, l: &mut Looper) {
        let Some(s) = &mut self.swipe else { return };
        let Some((a, from, to, _)) = s.settle else { return };
        s.off = from + ((to - from) as i64 * a.out() as i64 / 1000) as i32;
        l.damage(self.screen());
        if a.done() {
            self.swipe_finish(l);
        }
    }

    /// Ends a swipe at once: its desktop is shown.
    fn swipe_finish(&mut self, l: &mut Looper) {
        let Some(s) = self.swipe.take() else { return };
        if let Some((.., then)) = s.settle {
            if then != self.space {
                self.space = then;
                self.space_hud = Some(Anim::new(SPACE_HUD_MS));
            }
        }
        if !s.sideways {
            if let Some(o) = &mut self.overview {
                o.follow = None;
            }
        }
        l.damage(self.screen());
    }

    fn space_hud_rect(&self) -> Rect {
        let m = self.main_mon();
        Rect::new(m.x + (m.w - 220) / 2, m.y + (m.h - 96) / 2, 220, 96)
    }

    /// Opens the overview: every window is drawn once into a picture, at
    /// most half the screen wide.
    fn open_overview(&mut self, l: &mut Looper) {
        if self.overview.is_some() {
            return;
        }
        if self.sh.bar.state != BarState::Idle && !self.sh.locked {
            self.go(l, BarState::Idle);
        }
        self.popup = None;
        self.drag = None;
        self.snap_preview = None;
        self.space_hud = None;
        let focused = self.focused();
        let half = self.main_mon().w / 2;
        let mut snaps = Vec::new();
        for w in self.windows.iter_mut().filter(|w| !w.minimized) {
            let (pic, at) = w.snapshot(&self.blur, Some(w.id) == focused, None);
            snaps.push((w.id, shrink(pic, half), at, w.rect));
        }
        self.overview = Some(Overview { anim: Anim::new(460), closing: false, settled: false, snaps, held: None, follow: None });
        l.damage(self.screen());
    }

    fn close_overview(&mut self, l: &mut Looper) {
        if let Some(o) = &mut self.overview {
            if !o.closing {
                o.closing = true;
                o.anim = Anim::new(300);
                o.held = None;
            }
        }
        l.damage(self.screen());
    }

    /// The desktops at the top of the overview, and the button that adds
    /// one (while there is room).
    fn space_thumbs(&self) -> (Vec<Rect>, Option<Rect>) {
        let n = self.spaces as i32;
        let more = self.spaces < MAX_SPACES;
        let gap = 20;
        let m = self.main_mon();
        let tw = 180.min((m.w - 60) / (n + 1) - gap);
        // A desktop is every monitor: its picture has the whole screen's
        // shape.
        let th = tw * self.h / self.w.max(1);
        let pw = if more { th.min(56) } else { 0 };
        let total = n * tw + (n - 1) * gap + if more { gap + pw } else { 0 };
        let mut x = m.x + (m.w - total) / 2;
        let y = 24;
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(Rect::new(x, y, tw, th));
            x += tw + gap;
        }
        (v, more.then(|| Rect::new(x, y + (th - pw) / 2, pw, pw)))
    }

    /// Each window of this desktop in the overview, side by side below the
    /// desktops: its id and where its frame goes. A dialog has no place of
    /// its own: it rides on its window's, where it is over that one, as
    /// much smaller.
    fn overview_slots(&self) -> Vec<(u32, Rect)> {
        let Some(o) = &self.overview else { return Vec::new() };
        let wins: Vec<(u32, Rect)> =
            o.snaps.iter().filter(|s| self.window(s.0).is_some_and(|w| w.shown(self.space))).map(|s| (s.0, s.3)).collect();
        // For each dialog, the bottom window of its family that is here.
        let up = self.parents();
        let anchor: Vec<Option<usize>> = wins
            .iter()
            .map(|&(id, _)| {
                let mut found = None;
                let mut i = self.windows.iter().position(|w| w.id == id);
                for _ in 0..up.len() {
                    let Some(p) = i.and_then(|i| up[i]) else { break };
                    let pid = self.windows[p].id;
                    if let Some(j) = wins.iter().position(|w| w.0 == pid) {
                        found = Some(j);
                    }
                    i = Some(p);
                }
                found
            })
            .collect();
        let own: Vec<usize> = (0..wins.len()).filter(|&i| anchor[i].is_none()).collect();
        if own.is_empty() {
            return Vec::new();
        }
        let top = self.space_thumbs().0.first().map_or(24, |t| t.bottom()) + 50;
        let m = self.main_mon();
        let area = Rect::new(m.x + 40, top, m.w - 80, m.bottom() - top - 60);
        let tiles = arrange(&own.iter().map(|&i| wins[i].1).collect::<Vec<_>>(), area);
        let mut tiles = {
            let mut all = alloc::vec![Rect::EMPTY; wins.len()];
            for (k, &i) in own.iter().enumerate() {
                all[i] = tiles[k];
            }
            all
        };
        for i in 0..wins.len() {
            if let Some(a) = anchor[i] {
                let (ra, ta, r) = (wins[a].1, tiles[a], wins[i].1);
                let (sw, sh) = (ra.w.max(1), ra.h.max(1));
                tiles[i] = Rect::new(ta.x + (r.x - ra.x) * ta.w / sw, ta.y + (r.y - ra.y) * ta.h / sh, r.w * ta.w / sw, r.h * ta.h / sh);
            }
        }
        wins.iter().zip(tiles).map(|(&(id, _), t)| (id, t)).collect()
    }

    fn overview_press(&mut self, l: &mut Looper, x: i32, y: i32) {
        if self.overview.as_ref().is_none_or(|o| o.closing) {
            return;
        }
        let (thumbs, plus) = self.space_thumbs();
        if self.spaces > 1 {
            if let Some(i) = thumbs.iter().position(|t| space_close(*t).contains(x, y)) {
                self.remove_space(l, i);
                return;
            }
        }
        if let Some(i) = thumbs.iter().position(|t| t.contains(x, y)) {
            self.go_to_space(l, i);
            self.close_overview(l);
            return;
        }
        if plus.is_some_and(|p| p.contains(x, y)) {
            self.spaces += 1;
            l.damage(self.screen());
            return;
        }
        let hit = self.overview_slots().into_iter().rev().find(|(_, f)| f.contains(x, y)).map(|(id, _)| id);
        match (hit, &mut self.overview) {
            (Some(id), Some(o)) => o.held = Some((id, x, y, false)),
            _ => self.close_overview(l),
        }
    }

    /// The end of a press in the overview: a click brings the window to the
    /// front, a drag onto a desktop moves it there.
    fn overview_release(&mut self, l: &mut Looper) {
        let Some((id, _, _, dragging)) = self.overview.as_mut().and_then(|o| o.held.take()) else { return };
        l.damage(self.screen());
        if !dragging {
            self.raise(l, id);
            self.close_overview(l);
            return;
        }
        let (x, y) = self.mouse;
        let (thumbs, plus) = self.space_thumbs();
        let to = match thumbs.iter().position(|t| t.grow(8).contains(x, y)) {
            Some(i) => i,
            None if plus.is_some_and(|p| p.grow(8).contains(x, y)) => {
                self.spaces += 1;
                self.spaces - 1
            }
            None => return,
        };
        self.family_to_space(id, to);
    }

    /// Types a command line into the terminal (opening it if needed); a
    /// line break in `cmd` ends a line there too.
    fn run(&mut self, l: &mut Looper, cmd: &str) {
        self.open_id(l, "terminal");
        let plain = |key| KeyEvent { key, ctrl: false, alt: false, shift: false };
        for ch in cmd.chars() {
            input::inject(plain(if ch == '\n' { Key::Enter } else { Key::Char(ch) }));
        }
        input::inject(plain(Key::Enter));
    }

    fn notify(&mut self, l: &mut Looper, title: String, body: String, icon: String) {
        let (clock, _) = clock_strings();
        if self.history.len() >= 30 {
            self.history.remove(0);
        }
        self.history.push((title.clone(), body.clone(), icon.clone(), clock));
        // The notification centre counts it, or shows it if it is open.
        if self.sh.bar.state == BarState::Notes {
            self.damage_bar(l);
        } else {
            self.sh.unseen += 1;
        }
        // It comes out of the bar (with "Non disturbare" the bar only says
        // one came).
        self.shell_notify(l, title, body, icon);
    }

    fn act(&mut self, l: &mut Looper, from: Option<u32>, action: Action) {
        let damage_window = |s: &mut Desktop, l: &mut Looper| {
            if let Some(w) = from.and_then(|id| s.windows.iter().find(|w| w.id == id)) {
                l.damage(w.bounds());
            }
        };
        match action {
            Action::None => {}
            Action::Redraw => damage_window(self, l),
            Action::Run(cmd) => {
                damage_window(self, l);
                self.run(l, &cmd);
            }
            Action::OpenFile(path) => {
                damage_window(self, l);
                self.open_file(l, &path);
            }
            Action::OpenWith(id, path) => {
                damage_window(self, l);
                match apps::open_with(id, &path) {
                    Some(app) => {
                        self.open(l, app, false);
                    }
                    None => self.open_file(l, &path),
                }
            }
            Action::Open(id) => {
                damage_window(self, l);
                self.open_id(l, id);
            }
            Action::Spawn(path) => {
                damage_window(self, l);
                self.spawn(l, &path);
            }
            Action::Notify(title, body, icon) => {
                damage_window(self, l);
                self.notify(l, title, body, String::from(icon));
            }
            Action::Focus(id) => {
                damage_window(self, l);
                self.raise(l, id);
            }
            Action::Close(id) => {
                damage_window(self, l);
                // 0: the window that asked.
                let id = if id == 0 { from.unwrap_or(0) } else { id };
                self.close_window(l, id);
            }
            Action::Wallpaper => {
                let (s, b) = wallpapers(&settings::get().wallpaper, self.w, self.h, &self.mons);
                self.sharp = s;
                self.blur = b;
                l.damage(self.screen());
            }
        }
    }

    fn open_file(&mut self, l: &mut Looper, path: &str) {
        match apps::for_file(path) {
            apps::Opener::App(app) => {
                self.open(l, app, false);
            }
            apps::Opener::Spawn(p) => self.spawn(l, &p),
            apps::Opener::Start(s) => self.start(l, s),
            apps::Opener::Run(cmd) => self.run(l, &cmd),
            apps::Opener::Tell(title, text, icon) => self.notify(l, title, text, icon),
            apps::Opener::Prep => self.show_prep(l),
            apps::Opener::Install(file) => {
                let name = String::from(file.rsplit('/').next().unwrap_or(&file));
                self.notify(l, name, String::from("Installazione in corso…"), String::from("store"));
                let spawned = crate::task::spawn("install", move || {
                    let name = file.rsplit('/').next().unwrap_or(&file);
                    match crate::store::install_file(&file) {
                        Ok(msg) => crate::gui::notify(name, &msg, "store"),
                        Err(e) => crate::gui::notify(name, &format!("Non installato: {e}"), "store"),
                    }
                });
                if spawned.is_none() {
                    self.notify(l, String::from("Installazione"), String::from("Memoria insufficiente."), String::from("store"));
                }
            }
            // A folder: in Files.
            apps::Opener::None if fs::abs(path).is_ok_and(|p| fs::is_dir(&p)) => self.show_in_files(l, path),
            apps::Opener::None => {
                let name = String::from(path.rsplit('/').next().unwrap_or(path));
                self.notify(l, name, String::from("Nessuna app può aprire questo tipo di file."), String::from("file"));
            }
        }
    }

    /// A Files window at the folder of `path` (or at `path`, a folder).
    fn show_in_files(&mut self, l: &mut Looper, path: &str) {
        let folder = match fs::abs(path) {
            Ok(p) if fs::is_dir(&p) => format!("{p}"),
            _ => match path.rsplit_once('/') {
                Some((dir, _)) if dir.ends_with(':') => format!("{dir}/"),
                Some((dir, _)) => String::from(dir),
                None => String::from("sys:/home"),
            },
        };
        self.open(l, apps::files_at(&folder), false);
    }

    /// Starts a program that opens a window of its own.
    fn spawn(&mut self, l: &mut Looper, path: &str) {
        // A Windows program installed in Wine: its shortcut opens like a file
        // (Wine's preparation may come first).
        if apps::winapps::is_link(path) {
            return self.open_file(l, path);
        }
        if !self.hop_again(l, path) {
            self.start(l, apps::start_for(path));
        }
    }

    /// A program still starting from `key`: its capsule comes to the front
    /// and its icon hops (no second copy). Whether there was one.
    fn hop_again(&mut self, l: &mut Looper, key: &str) -> bool {
        let Some(kind) = self.starting.iter().find(|s| s.path == key).map(|s| s.kind.clone()) else { return false };
        self.bounce_icon(&kind);
        l.damage_over(self.dock_zone());
        true
    }

    /// Starts a program with its arguments in its folder: its icon waits in
    /// the dock until its first window comes. A text program is typed into
    /// the terminal instead, after a `cd` to its folder.
    fn start(&mut self, l: &mut Looper, s: apps::Start) {
        if self.hop_again(l, &s.key) {
            return;
        }
        let note_icon = s.icon.clone().unwrap_or_else(|| String::from(if s.terminal { "terminal" } else { "window" }));
        if s.terminal {
            if let Some(note) = s.note {
                self.notify(l, s.name, note, note_icon);
            }
            let dir = if s.cwd.contains(char::is_whitespace) { format!("\"{}\"", s.cwd) } else { s.cwd };
            self.run(l, &format!("cd {dir}\n{} {}", s.program, s.args));
            return;
        }
        let cwd = fs::abs(&s.cwd).unwrap_or_else(|_| Path::root("sys"));
        match fs::abs(&s.program)
            .map_err(|_| justdk::syscall::Error::NotFound)
            .and_then(|p| crate::user::spawn_desktop(&p, &s.args, cwd, s.env.clone()))
        {
            Ok(pid) => {
                if s.program == apps::WINE {
                    let file = s.key.rsplit('/').next().unwrap_or(&s.key);
                    WINE_WATCH.lock().push((pid, String::from(file), s.icon.clone().unwrap_or_else(|| String::from("file-exe"))));
                }
                // Its icon waits in the dock until its first window comes
                // (what it says meanwhile comes out of the bar). One
                // already open just hops.
                let capsule = s.icon.as_ref().is_some_and(|icon| !self.windows.iter().any(|w| w.app.kind() == icon));
                // No notification: its dock icon hops until the window comes.
                let _ = (&s.note, &note_icon);
                match s.icon {
                    Some(icon) if capsule => {
                        l.damage_over(self.dock_zone());
                        self.starting.push(Starting {
                            path: s.key,
                            kind: icon.clone(),
                            icon,
                            label: s.name,
                            pid,
                            since: time::uptime_ms(),
                            slow: s.slow,
                            fail: s.fail,
                        });
                        // Its icon comes now, not at the next tick.
                        self.sync_idle(l);
                        self.damage_bar(l);
                    }
                    Some(icon) => self.bounce_icon(&icon),
                    None => self.bounce = Some((format!("@{}", s.key), Anim::new(900))),
                }
            }
            Err(e) => self.notify(l, s.name, format!("Non si è potuto avviare: {}", e.as_str()), String::from("window")),
        }
    }

    /// Windows programs that ended: one that crashed gets a notification (the
    /// pid goes to `crashed` so that its starting capsule does not say it
    /// did not start as well).
    fn check_wine(&mut self, l: &mut Looper) {
        self.crashed.clear();
        let done: Vec<(u32, String, String, i64)> = {
            let mut w = WINE_WATCH.lock();
            if w.is_empty() {
                return;
            }
            let mut done = Vec::new();
            w.retain(|(pid, name, icon)| match crate::user::exit_code(*pid) {
                Some(code) => {
                    done.push((*pid, name.clone(), icon.clone(), code));
                    false
                }
                None => true,
            });
            done
        };
        for (pid, name, icon, code) in done {
            // Wine's loader is not waited for by anyone else.
            let _ = crate::user::wait(pid);
            if crashed(code) {
                self.crashed.push(pid);
                self.notify(l, name.clone(), format!("«{name}» si è chiuso per un errore."), icon);
            }
        }
    }

    /// Programs starting: the icon of one goes when it ended without a
    /// window (saying so) or after [`START_TIMEOUT_MS`] (a slow one
    /// [`SLOW_START_TIMEOUT_MS`]); [`Desktop::open`] takes it when its
    /// window comes.
    fn check_starting(&mut self, l: &mut Looper) {
        if self.starting.is_empty() {
            return;
        }
        let now = time::uptime_ms();
        // Which go, and whether because the program ended.
        let ended: Vec<(usize, bool)> = self
            .starting
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let gone = !crate::user::is_running(s.pid);
                let timeout = if s.slow { SLOW_START_TIMEOUT_MS } else { START_TIMEOUT_MS };
                (gone || now.saturating_sub(s.since) >= timeout).then_some((i, gone))
            })
            .collect();
        if ended.is_empty() {
            return;
        }
        l.damage_over(self.dock_zone());
        for &(i, gone) in ended.iter().rev() {
            let s = self.starting.remove(i);
            if gone && !self.crashed.contains(&s.pid) {
                let text = s.fail.unwrap_or_else(|| String::from("Non si è avviato."));
                self.notify(l, s.label, text, s.icon);
            }
        }
        l.damage_over(self.dock_zone());
    }

    fn launch(&mut self, l: &mut Looper, e: Launch) {
        match e {
            Launch::App(id) => self.open_id(l, id),
            Launch::Spawn(path) => self.spawn(l, &path),
            Launch::Run(cmd) => self.run(l, &cmd),
            Launch::File(path) => {
                // A macOS app is a folder: it says it cannot run.
                if fs::abs(&path).is_ok_and(|p| fs::is_dir(&p)) && !apps::mac_bundle(&path) {
                    self.open(l, Box::new(apps::Files::new(&path)), false);
                } else {
                    self.open_file(l, &path);
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // The launcher

    // ------------------------------------------------------------------
    // Menus and the control centre

    fn menu_act(&mut self, l: &mut Looper, act: MenuAct) {
        match act {
            MenuAct::App(id, m, i, _) => {
                let Some(win) = self.window_mut(id) else { return };
                let keys = win.app.menus().get(m as usize).and_then(|menu| menu.items.get(i as usize)).map(|it| it.keys);
                let action = match keys {
                    Some(Some(k)) => win.app.key(k),
                    Some(None) => win.app.command(m as usize, i as usize),
                    None => Action::None,
                };
                let b = win.bounds();
                l.damage(b);
                self.act(l, Some(id), action);
            }
            MenuAct::WinMinimize(id) => self.minimize(l, id),
            MenuAct::WinFull(id) => self.full(l, id),
            MenuAct::WinClose(id) => self.close_window(l, id),
            MenuAct::WinQuit(id) => self.quit_app(l, id),
            MenuAct::WinKeys(id) => self.open_cheat(l, Some(id)),
            MenuAct::Restart => self.start_ending(l, Ending::Restart),
            MenuAct::RestartWindows => {
                let set = crate::efi::windows_entry()
                    .ok_or_else(|| String::from("non trovo la voce di avvio di Windows"))
                    .and_then(crate::efi::set_boot_next);
                match set {
                    Ok(()) => {
                        crate::info!("desktop", "restarting into Windows");
                        self.start_ending(l, Ending::Restart);
                    }
                    Err(e) => {
                        crate::warn!("desktop", "restart into Windows: {e}");
                        self.shell_notify(l, String::from("Non riesco a riavviare in Windows"), e, String::from("restart"));
                    }
                }
            }
            MenuAct::PowerOff => self.go(l, BarState::Power),
            MenuAct::Sleep => crate::sleep::request("sleep chosen from the menu"),
            MenuAct::About => self.open_id(l, "about"),
            MenuAct::Lock => self.lock_screen(l),
            MenuAct::Screenshot => self.screenshot(l),
            MenuAct::Settings => self.open_id(l, "settings"),
            MenuAct::Display => {
                apps::settings_at_screen();
                self.open_id(l, "settings");
            }
            MenuAct::DockOpen | MenuAct::DockShow => {
                if let Some(item) = self.dock_menu.take() {
                    self.dock_press(l, &item);
                }
            }
            MenuAct::DockNew => {
                if let Some(app) = self.dock_menu.take().and_then(|item| apps::open(&item.id)) {
                    self.open(l, app, false);
                }
            }
            MenuAct::DockWindow(id) => self.raise(l, id),
            MenuAct::DockPin => {
                if let Some(key) = self.dock_menu.take().and_then(|item| self.pin_key(&item)) {
                    self.set_kept(l, &key, true);
                }
            }
            MenuAct::DockUnpin => {
                if let Some(item) = self.dock_menu.take() {
                    self.set_kept(l, &item.pin, false);
                }
            }
            MenuAct::DockClose => {
                if let Some(item) = self.dock_menu.take() {
                    let ids: Vec<u32> = self.windows.iter().filter(|w| w.app.kind() == item.kind).map(|w| w.id).collect();
                    for id in ids {
                        self.close_window(l, id);
                    }
                }
            }
            MenuAct::DockSettings => {
                apps::settings_at_look();
                self.open_id(l, "settings");
            }
            MenuAct::TrashEmpty => self.empty_trash(l),
            MenuAct::FolderOpen | MenuAct::FolderPin | MenuAct::FolderUnpin => self.folder_menu_act(l, act),
            MenuAct::Store => self.open_id(l, "store"),
            MenuAct::Activity => self.open_id(l, "monitor"),
            MenuAct::Overview => self.open_overview(l),
            MenuAct::Widgets => self.toggle_widgets(l),
            MenuAct::EditWidgets => self.edit_widgets(l),
            MenuAct::NextWallpaper => {
                let cur = settings::get().wallpaper;
                let i = res::WALLPAPERS.iter().position(|(n, _)| *n == cur).unwrap_or(0);
                let next = res::WALLPAPERS[(i + 1) % res::WALLPAPERS.len()].0;
                settings::update(|s| s.wallpaper = String::from(next));
                self.act(l, None, Action::Wallpaper);
            }
        }
    }

    /// Saves a picture of the screen in Immagini.
    fn screenshot(&mut self, l: &mut Looper) {
        let screen = self.screen();
        let mut shot = Canvas::new_at(self.w, self.h, 0xFF00_0000, super::scale());
        self.paint_desktop(&mut shot, screen);
        let d = now();
        let dir = "sys:/home/Immagini";
        let name = format!("{} {}-{:02}-{:02} {} {:02}.{:02}.{:02}.qoi", justlang::tr("Schermata"), d.year, d.month, d.day, justlang::at(), d.hour, d.min, d.sec);
        let saved = fs::abs(dir).and_then(|p| {
            if !fs::exists(&p) {
                fs::make_dir(&p)?;
            }
            fs::write_file(&p.join(&name), &super::qoi::encode(&shot))
        });
        match saved {
            Ok(()) => self.notify(l, String::from("Schermata salvata"), format!("In Immagini: {name}"), String::from("photos")),
            Err(e) => self.notify(l, String::from("Schermata non salvata"), format!("{e}"), String::from("photos")),
        }
    }

    fn show_popup(&mut self, l: &mut Looper, p: Popup) {
        if let Some(old) = self.popup.take() {
            l.damage_over(self.popup_area(&old));
        }
        l.damage_over(self.popup_area(&p));
        self.dock_menu = None;
        self.popup = Some(p);
    }

    /// The menu of dock icon `i` (a right click on it), above it in the
    /// dock at rest: open it or show it, a new window, its windows, keep it
    /// in the dock or not, close it, the dock's settings. The bin's empties
    /// it.
    fn dock_menu(&mut self, l: &mut Looper, items: &[DockItem], i: usize) {
        let item = items[i].clone();
        let mut menu: Vec<(String, Option<MenuAct>)> = Vec::new();
        let line = |menu: &mut Vec<(String, Option<MenuAct>)>| {
            if menu.last().is_some_and(|(_, a)| a.is_some()) {
                menu.push((String::new(), None));
            }
        };
        if item.id == "trash" {
            menu.push((String::from("Apri"), Some(MenuAct::DockShow)));
            line(&mut menu);
            menu.push((String::from("Svuota cestino"), Some(MenuAct::TrashEmpty)));
        } else {
            // Dialogs come with their window: not listed.
            let up = self.parents();
            let wins: Vec<(u32, String)> = self
                .windows
                .iter()
                .zip(&up)
                .filter(|(w, p)| w.app.kind() == item.kind && p.is_none())
                .map(|(w, _)| (w.id, w.app.title()))
                .collect();
            if wins.is_empty() {
                menu.push((String::from("Apri"), Some(MenuAct::DockOpen)));
            } else {
                menu.push((String::from("Mostra"), Some(MenuAct::DockShow)));
                if !item.id.is_empty() && !apps::single(&item.id) {
                    menu.push((String::from("Nuova finestra"), Some(MenuAct::DockNew)));
                }
            }
            if wins.len() > 1 {
                line(&mut menu);
                for (id, title) in &wins {
                    let title = if title.is_empty() { item.label.clone() } else { title.clone() };
                    menu.push((title, Some(MenuAct::DockWindow(*id))));
                }
            }
            line(&mut menu);
            if item.kept {
                menu.push((String::from("Rimuovi dal dock"), Some(MenuAct::DockUnpin)));
            } else if self.pin_key(&item).is_some() {
                menu.push((String::from("Mantieni nel dock"), Some(MenuAct::DockPin)));
            }
            if !wins.is_empty() {
                menu.push((String::from("Chiudi"), Some(MenuAct::DockClose)));
            }
            line(&mut menu);
            menu.push((String::from("Impostazioni del dock…"), Some(MenuAct::DockSettings)));
        }
        let r = self.bar_app_rect(i);
        let top = self.bar_rest().y;
        let p = Popup::menu(r.x + r.w / 2 - 115, 0, menu, self.main_mon()).above(top, 12);
        self.show_popup(l, p);
        self.dock_menu = Some(item);
    }

    /// The entry of the settings' `dock` that keeps `item` there, when it
    /// can be kept: a built-in app, the launcher, a program with a window.
    fn pin_key(&self, item: &DockItem) -> Option<String> {
        if !item.pin.is_empty() {
            return Some(item.pin.clone());
        }
        let path = match &item.launch {
            Some(Launch::Spawn(p)) => p.clone(),
            _ => apps::catalog().into_iter().find_map(|e| match e.launch {
                Launch::Spawn(p) if e.icon == item.kind => Some(p),
                _ => None,
            })?,
        };
        let key = format!("spawn:{path}");
        pin_item(&key).filter(|it| it.kind == item.kind).map(|_| key)
    }

    /// Keeps the app of entry `key` in the dock (at the end of the apps
    /// kept there), or no more.
    fn set_kept(&mut self, l: &mut Looper, key: &str, keep: bool) {
        let mut list: Vec<String> = self.pinned.iter().map(|it| it.pin.clone()).collect();
        if keep && !list.iter().any(|k| k == key) {
            list.push(String::from(key));
        } else if !keep {
            list.retain(|k| k != key);
        }
        self.damage_bar(l);
        settings::update(|s| s.dock = Some(list));
        self.reload_pinned(l);
    }

    /// The apps kept in the dock again from the settings, if they changed
    /// there.
    fn reload_pinned(&mut self, l: &mut Looper) {
        self.settings_seen = settings::changes();
        let now = settings::get();
        if now.bar_autohide != self.sh.autohide {
            self.sh.autohide = now.bar_autohide;
            self.sync_hidden(l);
        }
        let chosen = now.dock;
        if chosen != self.pins_from {
            self.damage_bar(l);
            self.pinned = load_pinned(chosen.as_deref());
            self.pins_from = chosen;
            self.damage_bar(l);
        }
    }

    /// "Svuota cestino" in the bin's menu in the dock.
    fn empty_trash(&mut self, l: &mut Looper) {
        let icon = String::from("trash");
        match dnd::empty_bin() {
            Ok(0) => self.notify(l, String::from("Cestino"), String::from("Il Cestino è già vuoto."), icon),
            Ok(n) => {
                self.refresh_all(l);
                let what = if n == 1 { String::from("1 elemento eliminato.") } else { format!("{n} elementi eliminati.") };
                self.notify(l, String::from("Cestino svuotato"), what, icon);
            }
            Err(e) => {
                self.refresh_all(l);
                self.notify(l, String::from("Cestino non svuotato"), e, icon);
            }
        }
    }

    fn close_popup(&mut self, l: &mut Looper) {
        if let Some(p) = self.popup.take() {
            l.damage_over(self.popup_area(&p));
            if let Some((id, _)) = p.of {
                if let Some(w) = self.window_mut(id) {
                    w.menu_open = None;
                    let r = ui::with_shadow(w.title_rect());
                    l.damage(r);
                }
            }
        }
    }

    /// Opens menu `m` of window `id`'s title row under its title.
    fn open_window_menu(&mut self, l: &mut Looper, id: u32, m: usize) {
        self.close_popup(l);
        let Some(w) = self.window(id) else { return };
        let rects = w.menu_rects();
        let Some(r) = rects.get(m).copied() else { return };
        let menus = w.app.menus();
        let mut items: Vec<(String, Option<MenuAct>)> = Vec::new();
        if let Some(menu) = menus.get(m) {
            for (i, it) in menu.items.iter().enumerate() {
                if it.label.is_empty() {
                    items.push((String::new(), None));
                    continue;
                }
                let label = match &it.keys {
                    Some(k) => format!("{}\t{}", it.label, wm::keys_label(k)),
                    None => it.label.clone(),
                };
                items.push((label, Some(MenuAct::App(id, m as u8, i as u8, it.icon))));
            }
        } else {
            // "Finestra", after the app's.
            let full = if w.full() { "Esci da schermo intero" } else { "Schermo intero" };
            items.push((String::from("Riduci nel dock\tJust+M"), Some(MenuAct::WinMinimize(id))));
            items.push((format!("{full}\tJust+F"), Some(MenuAct::WinFull(id))));
            items.push((String::from("Scorciatoie da tastiera\tJust+K"), Some(MenuAct::WinKeys(id))));
            items.push((String::new(), None));
            items.push((String::from("Chiudi la finestra\tJust+W"), Some(MenuAct::WinClose(id))));
            items.push((String::from("Chiudi l'app\tJust+Q"), Some(MenuAct::WinQuit(id))));
        }
        let area = self.monitor_of(w.rect);
        let mut p = Popup::menu(r.x, r.bottom() + 6, items, area);
        p.of = Some((id, m));
        if let Some(w) = self.window_mut(id) {
            w.menu_open = Some(m);
            l.damage(ui::with_shadow(w.title_rect()));
        }
        self.show_popup(l, p);
    }

    /// Keys while a menu is open: ↑ ↓ choose, Invio does it, ← → go to
    /// the menu beside (a window's), Esc closes it. True if taken.
    fn popup_key(&mut self, l: &mut Looper, k: KeyEvent) -> bool {
        let Some(p) = &mut self.popup else { return false };
        let choosable: Vec<usize> = (0..p.items.len()).filter(|&i| p.items[i].1.is_some()).collect();
        if choosable.is_empty() {
            return false;
        }
        let at = p.sel.and_then(|s| choosable.iter().position(|&i| i == s));
        match k.key {
            Key::Down => {
                p.sel = Some(choosable[at.map_or(0, |a| (a + 1) % choosable.len())]);
            }
            Key::Up => {
                p.sel = Some(choosable[at.map_or(choosable.len() - 1, |a| (a + choosable.len() - 1) % choosable.len())]);
            }
            Key::Enter | Key::Char(' ') => {
                let act = p.sel.and_then(|s| p.items[s].1);
                self.close_popup(l);
                if let Some(act) = act {
                    self.menu_act(l, act);
                }
                return true;
            }
            Key::Left | Key::Right if p.of.is_some() => {
                let (id, m) = p.of.unwrap_or((0, 0));
                let n = self.window(id).map_or(1, |w| w.menu_rects().len()).max(1);
                let next = if k.key == Key::Left { (m + n - 1) % n } else { (m + 1) % n };
                self.open_window_menu(l, id, next);
                if let Some(p) = &mut self.popup {
                    p.sel = (0..p.items.len()).find(|&i| p.items[i].1.is_some());
                }
                return true;
            }
            Key::Escape => {
                self.close_popup(l);
                return true;
            }
            _ => return false,
        }
        let r = p.rect;
        l.damage(ui::with_shadow(r));
        true
    }

    /// What a popup paints.
    fn popup_area(&self, p: &Popup) -> Rect {
        ui::with_shadow(p.rect)
    }

    // The control centre, as in the justOS design: a panel above the status
    // at the right end of the dock, with cards in it: the account and the
    // settings, the network and Bluetooth, do not disturb, brightness and
    // volume, and the buttons to lock, restart and power off.

    // ------------------------------------------------------------------
    // Input

    fn press(&mut self, l: &mut Looper, x: i32, y: i32, double: bool) {
        if self.snip.is_some() {
            return self.snip_press(l, x, y);
        }
        if self.cheat.is_some() {
            self.close_cheat(l);
            return;
        }
        if self.sh.ending.is_some() {
            return;
        }
        if self.overview.is_some() {
            self.overview_press(l, x, y);
            return;
        }
        if let Some(p) = &self.popup {
            let choice = p.item_rects().into_iter().find(|(r, _)| r.contains(x, y)).and_then(|(_, i)| p.items[i].1);
            // A window's menu: a press on another of its titles opens that
            // one; on the same title, it closes.
            if let Some((id, m)) = p.of {
                let other = self.window(id).and_then(|w| w.menu_rects().iter().position(|r| r.contains(x, y)));
                if let Some(o) = other {
                    if o == m {
                        self.close_popup(l);
                    } else {
                        self.open_window_menu(l, id, o);
                    }
                    return;
                }
            }
            self.close_popup(l);
            if let Some(act) = choice {
                self.menu_act(l, act);
            }
            return;
        }
        // The bar, and what it opened (the launchpad, the control centre,
        // the player): a press outside closes those.
        if self.shell_press(l, x, y) {
            return;
        }
        // Arranging the widgets: its buttons and the gallery are on top.
        if self.desk_press_over(l, x, y) {
            return;
        }
        let covered = self.clock_covered();
        if !covered && self.spaces_btn().is_some_and(|b| b.contains(x, y)) {
            self.open_overview(l);
            return;
        }
        if !covered && self.clock_shown() && self.clock_btn().contains(x, y) {
            // The clock and the date lock the computer again.
            self.lock_screen(l);
            return;
        }
        // Windows, the top one first.

        let hit =
            self.windows.iter().rev().filter(|w| w.shown(self.space) && !self.moving(w.id)).find_map(|w| w.hit(x, y).map(|h| (w.id, h)));
        if let Some((id, hit)) = hit {
            self.shell_window_click(l);
            let floating = self.window(id).is_some_and(|w| w.app.floating());
            if self.focused() != Some(id) && !floating {
                self.raise(l, id);
            }
            match hit {
                Hit::Menu(m) => self.open_window_menu(l, id, m),
                Hit::Close => self.close_window(l, id),
                Hit::Minimize => self.minimize(l, id),
                Hit::Full => self.full(l, id),
                Hit::Title => {
                    let floating = self.window(id).is_some_and(|w| w.app.floating());
                    if double && !floating {
                        self.zoom(l, id);
                    } else if let Some(win) = self.window(id) {
                        self.drag = Some(Drag::Move(id, x - win.rect.x, y - win.rect.y));
                    }
                }
                Hit::Edge(h) => {
                    if let Some(win) = self.window(id) {
                        self.drag = Some(Drag::Resize(id, h, wm::to_r(win.rect), x, y));
                    }
                }
                Hit::Body(bx, by) => {
                    let Some(win) = self.window_mut(id) else { return };
                    let body = win.body();
                    let action = win.app.press(bx, by, double, body);
                    self.drag = Some(Drag::Body(id));
                    self.act(l, Some(id), action);
                }
            }
            return;
        }
        // The desktop itself: the widgets and the chips.
        self.desk_press_under(l, x, y);
    }

    fn dock_press(&mut self, l: &mut Looper, item: &DockItem) {
        if item.id == "launcher" {
            self.toggle_launcher(l);
            return;
        }
        // An open window of this kind: show it (the top one).
        let kind = item.kind.as_str();
        let top = self.windows.iter().rev().find(|w| w.app.kind() == kind).map(|w| (w.id, w.minimized));
        match top {
            Some((id, minimized)) => {
                if !minimized && self.focused() == Some(id) && item.id != "trash" {
                    // Already in front: bring up any minimised sibling.
                    if let Some(other) = self.windows.iter().find(|w| w.app.kind() == kind && w.minimized).map(|w| w.id) {
                        self.raise(l, other);
                    }
                } else {
                    self.raise(l, id);
                }
            }
            None => {
                if let Some(launch) = item.launch.clone() {
                    self.launch(l, launch);
                }
            }
        }
    }

    fn key(&mut self, l: &mut Looper, k: KeyEvent) {
        if self.snip.is_some() {
            if k.key == Key::Escape {
                self.end_snip(l);
            }
            return;
        }
        if self.cheat.is_some() && !self.sh.locked {
            self.close_cheat(l);
            if matches!(k.key, Key::Escape | Key::Super) {
                return;
            }
        }
        if self.sh.ending.is_some() || self.sh.locked {
            self.shell_key(l, k);
            return;
        }
        if self.overview.is_some() {
            match k.key {
                Key::Escape | Key::Enter | Key::Overview | Key::F(3) => self.close_overview(l),
                Key::Left | Key::PrevDesktop => self.go_to_space(l, self.space.saturating_sub(1)),
                Key::Right | Key::NextDesktop => self.go_to_space(l, self.space + 1),
                _ => {}
            }
            l.damage(self.screen());
            return;
        }
        if k.ctrl && k.key == Key::Char(' ') {
            self.toggle_launcher(l);
            return;
        }
        // As on Windows: Ctrl+Shift+Esc opens Gestione attività, Alt+F4
        // closes the window in front.
        if k.ctrl && k.shift && k.key == Key::Escape {
            self.close_popup(l);
            return self.open_id(l, "monitor");
        }
        if k.alt && !k.ctrl && k.key == Key::F(4) {
            self.close_popup(l);
            if let Some(id) = self.focused() {
                self.close_window(l, id);
            }
            return;
        }
        match k.key {
            Key::Lock => return self.lock_screen(l),
            Key::PrintScreen => {
                self.close_popup(l);
                return self.screenshot(l);
            }
            Key::VolumeUp | Key::VolumeDown | Key::Mute => return self.volume_key(l, k.key),
            Key::PlayPause => return self.media(l, wm::Media::Toggle),
            Key::NextTrack => return self.media(l, wm::Media::Next),
            Key::PrevTrack => return self.media(l, wm::Media::Prev),
            _ => {}
        }
        if self.popup.is_some() && self.popup_key(l, k) {
            return;
        }
        if self.popup.is_some() && k.key == Key::Escape {
            self.close_popup(l);
            return;
        }
        // F10, as on Windows and Linux: the first menu of the window in
        // front, its first item chosen.
        if k.key == Key::F(10) && !k.ctrl && !k.alt {
            if let Some(id) = self.focused() {
                self.open_window_menu(l, id, 0);
                if let Some(p) = &mut self.popup {
                    p.sel = (0..p.items.len()).find(|&i| p.items[i].1.is_some());
                }
                return;
            }
        }
        if self.desk_key(l, k) {
            return;
        }
        if self.shell_key(l, k) {
            return;
        }
        // The overview, and the desktop beside: with the logo key as in
        // Windows, F3 as on a Mac, Ctrl+Alt+Page Up/Down.
        let page = k.ctrl && k.alt && !k.shift;
        match k.key {
            Key::Overview | Key::F(3) => return self.open_overview(l),
            Key::PrevDesktop => return self.go_to_space(l, self.space.saturating_sub(1)),
            Key::NextDesktop => return self.go_to_space(l, self.space + 1),
            Key::PageUp if page => return self.go_to_space(l, self.space.saturating_sub(1)),
            Key::PageDown if page => return self.go_to_space(l, self.space + 1),
            _ => {}
        }
        // Alt+Tab: the next window of this desktop comes to the front.
        if k.alt && k.key == Key::Tab {
            let mine = || self.windows.iter().filter(|w| w.space == self.space && !w.app.floating());
            if let Some(id) = mine().find(|w| !self.moving(w.id)).map(|w| w.id) {
                if mine().count() > 1 {
                    self.raise(l, id);
                }
            }
            return;
        }
        if let Some(id) = self.focused() {
            // Ctrl+Alt+Shift and Left or Right: the window to the desktop
            // beside (a new one after the last).
            if k.ctrl && k.alt && k.shift {
                match k.key {
                    Key::Left | Key::PageUp => {
                        if self.space > 0 {
                            self.send_to_space(l, id, self.space - 1);
                        }
                        return;
                    }
                    Key::Right | Key::PageDown => return self.send_to_space(l, id, self.space + 1),
                    _ => {}
                }
            }
            // F11: full screen and back.
            if k.key == Key::F(11) {
                self.full(l, id);
                return;
            }
            // Ctrl+Alt: snap to a half or a quarter, Up fills the screen,
            // Down puts the window back.
            if k.ctrl && k.alt && self.window(id).is_some_and(|w| w.app.resizable()) {
                match k.key {
                    Key::Up => {
                        if self.window(id).is_some_and(|w| w.mode.free()) {
                            self.zoom(l, id);
                        }
                        return;
                    }
                    Key::Down => return self.unsnap(l, id),
                    key => {
                        if let Some(zone) = self.snap_named(id, key) {
                            return self.snap(l, id, zone);
                        }
                    }
                }
            }
            if let Some(win) = self.window_mut(id) {
                let action = win.app.key(k);
                self.act(l, Some(id), action);
            }
        }
    }

    fn moved(&mut self, l: &mut Looper, x: i32, y: i32, held: bool) {
        if self.snip.is_some() {
            self.mouse = (x, y);
            return self.snip_move(l, x, y);
        }
        // The clock lights up under the pointer.
        let cb = self.clock_btn();
        let spaces = self.spaces_btn().unwrap_or(Rect::EMPTY);
        let was_on = cb.contains(self.mouse.0, self.mouse.1) || spaces.contains(self.mouse.0, self.mouse.1);
        if was_on != (cb.contains(x, y) || spaces.contains(x, y)) {
            l.damage(self.clock_zone());
        }
        let was = self.mouse;
        self.mouse = (x, y);
        if held && self.overview.is_none() && self.card_drag(l, x, y) {
            return;
        }
        if self.overview.is_none() && self.desk_move(l, x, y) {
            return;
        }
        if held && self.carry.is_some() {
            self.carry_move(l, was, x, y);
            return;
        }
        if let Some(o) = &mut self.overview {
            if let Some((_, px, py, dragging)) = &mut o.held {
                if held && ((x - *px).abs() > 6 || (y - *py).abs() > 6) {
                    *dragging = true;
                }
            }
            l.damage(self.screen());
            return;
        }
        if held {
            if let Some(Drag::Move(id, ..) | Drag::Resize(id, ..)) = self.drag {
                self.backdrop.held = Some(id);
            }
            match self.drag {
                Some(Drag::Move(id, dx, dy)) => {
                    let area = self.screen();
                    let zone = if self.window(id).is_some_and(|w| w.app.resizable()) { self.snap_zone(x, y) } else { None };
                    if zone != self.snap_preview {
                        for r in [self.snap_preview, zone].into_iter().flatten() {
                            l.damage_over(r.grow(4));
                        }
                        self.snap_preview = zone;
                    }
                    let mut new_drag = None;
                    if let Some(win) = self.window_mut(id) {
                        let before = win.bounds();
                        if let Some(prev) = win.snapped.take() {
                            // Dragging a snapped window: back to its size,
                            // under the pointer.
                            let off = (dx * prev.w / win.rect.w.max(1)).clamp(20, prev.w - 20);
                            win.rect = Rect::new(x - off, y - dy, prev.w, prev.h);
                            new_drag = Some(Drag::Move(id, off, dy));
                        } else if let wm::Mode::Maximized { restore } = win.mode {
                            // Dragging a maximised window: back to its size,
                            // under the pointer.
                            let r = wm::from_r(restore);
                            win.mode = wm::Mode::Normal;
                            let off = (dx * r.w / win.rect.w.max(1)).clamp(20, (r.w - 20).max(20));
                            win.rect = Rect::new(x - off, y - dy, r.w, r.h);
                            new_drag = Some(Drag::Move(id, off, dy));
                        } else if win.full() {
                            // Full screen: it stays.
                        } else {
                            win.rect.x = (x - dx).clamp(area.x - win.rect.w + 80, area.right() - 80);
                            win.rect.y = (y - dy).clamp(0, area.bottom() - 60);
                        }
                        let after = win.bounds();
                        l.damage_over(before.union(&after));
                    }
                    if new_drag.is_some() {
                        self.drag = new_drag;
                    }
                    return;
                }
                Some(Drag::Resize(id, h, start, mx, my)) => {
                    if let Some(win) = self.window_mut(id) {
                        let before = win.bounds();
                        let (mw, mh) = win.min_size();
                        let r = justshell::wm::resize(start, h, x - mx, y - my, (mw, mh));
                        win.rect = wm::from_r(r);
                        win.snapped = None;
                        let after = win.bounds();
                        l.damage_over(before.union(&after));
                    }
                    return;
                }
                Some(Drag::Body(id)) => {
                    let mut out = None;
                    // The program asked for a move (a press on a title row
                    // of its own): the desktop moves the window from here.
                    let moved = self.window_mut(id).and_then(|win| {
                        if !win.app.take_move() || win.zoomed() {
                            return None;
                        }
                        let body = win.body();
                        let action = win.app.release(body);
                        Some((action, x - win.rect.x, y - win.rect.y))
                    });
                    if let Some((action, dx, dy)) = moved {
                        self.drag = Some(Drag::Move(id, dx, dy));
                        self.act(l, Some(id), action);
                        return;
                    }
                    if let Some(win) = self.window_mut(id) {
                        let body = win.body();
                        if win.app.drag(x - body.x, y - body.y, body) {
                            l.damage(win.bounds());
                        }
                        // Files dragged out: the desktop carries them now.
                        out = win.app.drag_files().filter(|p| !p.is_empty());
                        if out.is_some() {
                            l.damage(win.bounds());
                        }
                    }
                    if let Some(paths) = out {
                        let icon = fs::abs(&paths[0]).map_or("file", |p| apps::icon_for(p.name(), fs::is_dir(&p)));
                        self.carry = Some(Carry { paths, icon, from: id, over: None, dock: None, copy: false });
                        self.carry_move(l, (x, y), x, y);
                    }
                    return;
                }
                Some(Drag::Volume | Drag::Brightness | Drag::Hud | Drag::Seek | Drag::MVol) => {
                    self.slide(l, x, y);
                    return;
                }
                None => {}
            }
        }
        if let Some(p) = &self.popup {
            l.damage_over(p.rect);
            // A window's menu open: over another of its titles, that one
            // opens, as in a menu bar.
            if let Some((id, m)) = p.of {
                let other = self.window(id).and_then(|w| w.menu_rects().iter().position(|r| r.contains(x, y)));
                if let Some(o) = other.filter(|&o| o != m) {
                    self.open_window_menu(l, id, o);
                }
            }
        }
        // The bar's parts light up; over a full-screen window it peeks up
        // at the bottom edge.
        self.shell_move(l, x, y);
        if self.sh.bar.state == BarState::Launch {
            return;
        }
        // Window buttons light up; the app under the pointer hears of it.
        let under =
            self.windows.iter().rev().filter(|w| w.shown(self.space) && !self.moving(w.id)).find(|w| w.rect.contains(x, y)).map(|w| w.id);
        if self.hovered != under {
            if let Some(old) = self.hovered.and_then(|id| self.windows.iter_mut().find(|w| w.id == id)) {
                let body = old.body();
                let redraw = old.app.hover(None, body) | old.hover.take().is_some() | old.menu_hot.take().is_some();
                if redraw {
                    l.damage(old.bounds());
                }
            }
            self.hovered = under;
        }
        if let Some(win) = under.and_then(|id| self.windows.iter_mut().find(|w| w.id == id)) {
            let btn = win.buttons().iter().position(|b| b.contains(x, y));
            if btn != win.hover {
                win.hover = btn;
                l.damage(ui::with_shadow(win.title_rect()));
            }
            let hot = win.menu_rects().iter().position(|r| r.contains(x, y));
            if hot != win.menu_hot {
                win.menu_hot = hot;
                l.damage(ui::with_shadow(win.title_rect()));
            }
            let body = win.body();
            let at = if body.contains(x, y) { Some((x - body.x, y - body.y)) } else { None };
            if win.app.hover(at, body) {
                l.damage(body);
            }
        }
    }

    // ------------------------------------------------------------------
    // Files carried between windows

    /// The pointer moved while carrying files: the icon follows it, and the
    /// window or dock icon under it hears of them.
    fn carry_move(&mut self, l: &mut Looper, was: (i32, i32), x: i32, y: i32) {
        l.damage_over(carry_rect(was.0, was.1));
        l.damage_over(carry_rect(x, y));
        let Some(mut carry) = self.carry.take() else { return };
        let (ctrl, alt, _) = input::mods();
        carry.copy = ctrl || alt;
        // Some of the dock's icons take files.
        let items = self.bar_items();
        let hover = self.carry_hover(l, x, y);
        let inside = self.bar_rest().contains(x, y);
        carry.dock = hover.filter(|&i| items.get(i).is_some_and(takes_files));
        // The window under the pointer, if not the dock.
        let under = if inside {
            None
        } else {
            self.windows.iter().rev().filter(|w| w.shown(self.space) && !self.moving(w.id)).find(|w| w.rect.contains(x, y)).map(|w| w.id)
        };
        if carry.over != under {
            if let Some(old) = carry.over.and_then(|id| self.windows.iter_mut().find(|w| w.id == id)) {
                let body = old.body();
                if old.app.drop_over(None, &carry.paths, body) {
                    l.damage(old.bounds());
                }
            }
            carry.over = under;
        }
        if let Some(win) = under.and_then(|id| self.windows.iter_mut().find(|w| w.id == id)) {
            let body = win.body();
            let at = body.contains(x, y).then(|| (x - body.x, y - body.y));
            if win.app.drop_over(at, &carry.paths, body) {
                l.damage(win.bounds());
            }
        }
        self.carry = Some(carry);
    }

    /// The button went up while carrying files: they go to the window or
    /// the dock icon under the pointer, or back where they were.
    fn carry_drop(&mut self, l: &mut Looper, carry: Carry) {
        let (x, y) = self.mouse;
        l.damage_over(carry_rect(x, y));
        // The window they came from forgets the press.
        if let Some(win) = self.window_mut(carry.from) {
            let body = win.body();
            let _ = win.app.release(body);
            l.damage(win.bounds());
        }
        if let Some(i) = carry.dock {
            let items = self.bar_items();
            let Some(item) = items.get(i) else { return };
            l.damage_over(self.dock_zone());
            if item.kind == "trash" {
                if let Err(e) = dnd::to_bin(&carry.paths) {
                    self.notify(l, String::from("Cestino"), e, String::from("trash"));
                }
                self.refresh_all(l);
                return;
            }
            let mut refused = Vec::new();
            for p in carry.paths.iter().take(8) {
                match apps::open_with(&item.kind, p) {
                    Some(app) => {
                        self.open(l, app, false);
                    }
                    None => refused.push(fs::abs(p).map(|p| String::from(p.name())).unwrap_or_default()),
                }
            }
            if !refused.is_empty() {
                let what = if refused.len() == 1 { refused.remove(0) } else { format!("{} elementi", refused.len()) };
                self.notify(l, item.label.clone(), format!("Non apre {what}."), item.icon.clone());
            }
            return;
        }
        let Some(id) = carry.over else { return };
        let Some(win) = self.window_mut(id) else { return };
        let body = win.body();
        let _ = win.app.drop_over(None, &carry.paths, body);
        l.damage(win.bounds());
        if !body.contains(x, y) {
            return;
        }
        if let Some(action) = win.app.drop_files(&carry.paths, x - body.x, y - body.y, body) {
            if id != carry.from && self.focused() != Some(id) {
                self.raise(l, id);
            }
            self.act(l, Some(id), action);
            self.refresh_all(l);
        }
    }

    /// Files moved or copied: every window shows them again.
    fn refresh_all(&mut self, l: &mut Looper) {
        for w in self.windows.iter_mut() {
            w.app.refresh();
            if w.shown(self.space) {
                l.damage(w.bounds());
            }
        }
    }

    fn draw_carry(&self, c: &mut Canvas, carry: &Carry) {
        let (x, y) = self.mouse;
        let (ix, iy) = (x - 26, y - 20);
        c.shadow(Rect::new(ix + 6, iy + 8, 40, 40), 12, 12, 50);
        res::draw_icon_faded(c, carry.icon, 52, ix, iy, 215);
        if carry.paths.len() > 1 {
            let n = format!("{}", carry.paths.len());
            let w = (text::width(Font::Small, &n) + 12).max(22);
            let b = Rect::new(ix + 52 - w / 2, iy - 6, w, 22);
            c.fill_round(b, 11, ui::ACCENT);
            let (sh, _) = text::metrics(Font::Small);
            text::draw_centered(c, Font::Small, b.x + b.w / 2, b.y + (b.h - sh) / 2, &n, ui::INK);
        }
        if carry.copy {
            let (cx, cy) = (ix + 48, iy + 46);
            c.fill_circle(cx, cy, 11, ui::GREEN);
            c.fill(Rect::new(cx - 5, cy - 1, 10, 2), ui::WHITE);
            c.fill(Rect::new(cx - 1, cy - 5, 2, 10), ui::WHITE);
        }
        let label = text::fit(Font::Small, &dnd::describe(&carry.paths), 170);
        let w = text::width(Font::Small, &label) + 18;
        // Under the icon, or over it at the bottom of the screen.
        let below = iy + 58;
        let pill = Rect::new(x - w / 2, if below + 22 > self.h - 2 { iy - 30 } else { below }, w, 22);
        ui::drop_shadow(c, pill, 11, 8, 50);
        ui::panel(c, pill, 11);
        let (sh, _) = text::metrics(Font::Small);
        text::draw_centered(c, Font::Small, x, pill.y + (pill.h - sh) / 2, &label, ui::text());
    }

    fn released(&mut self, l: &mut Looper) {
        if self.snip.is_some() {
            return self.snip_release(l);
        }
        if self.overview.is_some() {
            self.overview_release(l);
            return;
        }
        if self.desk_release(l) {
            return;
        }
        if let Some(carry) = self.carry.take() {
            self.drag = None;
            self.carry_drop(l, carry);
            return;
        }
        if self.shell_release(l) {
            return;
        }
        match self.drag {
            Some(Drag::Body(id)) => {
                if let Some(win) = self.window_mut(id) {
                    let body = win.body();
                    let action = win.app.release(body);
                    self.act(l, Some(id), action);
                }
            }
            Some(Drag::Move(id, ..)) => {
                if let Some(zone) = self.snap_preview.take() {
                    l.damage_over(zone.grow(4));
                    self.snap(l, id, zone);
                }
            }
            _ => {}
        }
        self.drag = None;
        self.backdrop.held = None;
    }

    // ------------------------------------------------------------------
    // Drawing

    /// The clock and the date floating at the top, in white or ink,
    /// whichever reads on the wallpaper, the digits in soft pixels (on one
    /// line in the title row of a full-screen window), and the desktops'
    /// dots under them.
    fn draw_clock(&self, c: &mut Canvas) {
        if !self.clock_shown() {
            return;
        }
        let cb = self.clock_btn();
        let (clock, date) = clock_strings();
        let lit = cb.contains(self.mouse.0, self.mouse.1) && !self.clock_covered();
        let ink = ui::luminance(&self.blur, cb) > 150;
        let (fg, hover_bg) = if ink { (0xFF15_151A, WALL_LIT_INK) } else { (ui::WHITE, WALL_LIT) };
        if lit {
            c.fill_round(cb, cb.h / 2, hover_bg);
        }
        let (_, y) = (0, cb.y + 8);
        let x = cb.x + 16;
        let w = text::draw(c, Font::Clock22, x, y, &clock, fg);
        text::draw(c, Font::Clock22, x + w + 18, y, &date, fg);
        if let Some(sp) = self.spaces_btn() {
            if sp.contains(self.mouse.0, self.mouse.1) {
                c.fill_round(sp, sp.h / 2, hover_bg);
            }
            for i in 0..self.spaces {
                let col = if i != self.space {
                    if ink {
                        ui::INK_DIM
                    } else {
                        ui::WHITE_FAINT
                    }
                } else {
                    fg
                };
                c.fill_circle(sp.x + 16 + i as i32 * 14, sp.y + sp.h / 2, 4, col);
            }
        }
    }

    fn draw_popup(&self, c: &mut Canvas, p: &Popup) {
        // Menus follow the theme, as windows do.
        let was = justkit::color::themed(true);
        self.draw_popup_themed(c, p);
        justkit::color::themed(was);
    }

    fn draw_popup_themed(&self, c: &mut Canvas, p: &Popup) {
        let saved = c.clip();
        c.set_clip(saved.intersect(&p.shown()));
        match p.kind {
            PopupKind::Menu => {
                // just UI's menu: glass with rows that light up, each with
                // its symbol.
                ui::drop_shadow(c, p.rect, 18, 14, 70);
                ui::panel(c, p.rect, 18);
                let k = ui::kit();
                let mut y = p.rect.y + 6;
                for (label, act) in &p.items {
                    let Some(act) = act else {
                        c.fill(Rect::new(p.rect.x + 14, y + 5, p.rect.w - 28, 1), ui::line());
                        y += 11;
                        continue;
                    };
                    let r = Rect::new(p.rect.x + 6, y, p.rect.w - 12, 32);
                    let index = p.items.iter().position(|it| core::ptr::eq(&it.0, label)).unwrap_or(usize::MAX);
                    let hot = r.contains(self.mouse.0, self.mouse.1) || p.sel == Some(index);
                    if hot {
                        c.fill_round(r, 12, ui::sel());
                    }
                    let ink = if hot {
                        ui::text()
                    } else if ui::is_light() {
                        0xFF3A_3A3C
                    } else {
                        ui::WHITE_DIM
                    };
                    let mid = r.y + r.h / 2;
                    k.icon(c, act.icon(), 16, r.x + 12, mid - 8, ink);
                    // The keys that do the same, at the right.
                    let (label, keys) = label.split_once('\t').unwrap_or((label.as_str(), ""));
                    let kw = if keys.is_empty() { 0 } else { text::width(Font::Small, keys) + 16 };
                    if !keys.is_empty() {
                        let (sh, _) = text::metrics(Font::Small);
                        text::draw_right(c, Font::Small, r.right() - 12, mid - sh / 2, keys, ui::text_dim());
                    }
                    // A window's title may be long (a dock icon's menu).
                    k.text_fit(c, Font::Body, r.x + 38, mid, r.w - 50 - kw, label, ui::text());
                    y += 34;
                }
            }
        }
        c.set_clip(saved);
    }

    fn draw_overview(&self, c: &mut Canvas, o: &Overview) {
        let t = o.shown();
        let cl = c.clip();
        c.blit(&self.sharp, cl.x, cl.y, cl);
        c.blit_faded(&self.blur, cl.x, cl.y, cl, t * 255 / 1000);
        c.fill(cl, ((0x66 * t / 1000) << 24) | 0x10_0A16);
        let alpha = |col: u32| (((col >> 24) * t / 1000) << 24) | (col & 0xFF_FFFF);
        let fade = t * 255 / 1000;
        let (mx, my) = self.mouse;
        let still = t >= 1000 && !o.closing;
        let dragging = o.held.filter(|h| h.3);
        // The desktops come down from the top, each with its windows.
        let drop = (1000 - t as i32) * 60 / 1000;
        let (thumbs, plus) = self.space_thumbs();
        let (sh, _) = text::metrics(Font::Small);
        for (i, th) in thumbs.iter().enumerate() {
            let th = th.offset(0, -drop);
            c.draw_scaled(&self.sharp, th, fade);
            let saved = c.clip();
            c.set_clip(saved.intersect(&th));
            for (id, pic, at, r) in &o.snaps {
                if self.window(*id).is_some_and(|w| w.shown(i)) {
                    let to = Rect::new(th.x + r.x * th.w / self.w, th.y + r.y * th.h / self.h, r.w * th.w / self.w, r.h * th.h / self.h);
                    c.draw_scaled(pic, place_snap(*at, *r, to), fade);
                }
            }
            c.set_clip(saved);
            let target = dragging.is_some() && th.grow(8).contains(mx, my);
            if target {
                c.stroke_round(th.grow(3), 8, 3, ui::ACCENT);
            } else if i == self.space {
                c.stroke_round(th.grow(3), 8, 3, alpha(WALL_EDGE_STRONG));
            } else {
                c.stroke_round(th, 6, 1, alpha(WALL_EDGE));
            }
            text::draw_centered(c, Font::Small, th.x + th.w / 2, th.bottom() + 8, &format!("Desktop {}", i + 1), alpha(ui::WHITE));
            if still && dragging.is_none() && self.spaces > 1 && th.grow(10).contains(mx, my) {
                let b = space_close(th);
                c.fill_circle(b.x + b.w / 2, b.y + b.h / 2, b.w / 2, ui::GLASS_STRONG | 0xFF00_0000);
                c.stroke_round(b, b.w / 2, 1, ui::GLASS_EDGE);
                text::draw_centered(c, Font::Small, b.x + b.w / 2, b.y + (b.h - sh) / 2, "×", ui::WHITE);
            }
        }
        if let Some(p) = plus {
            let p = p.offset(0, -drop);
            let hot = (still && p.contains(mx, my)) || (dragging.is_some() && p.grow(8).contains(mx, my));
            c.fill_round(p, 10, alpha(if hot { WALL_PANEL } else { WALL_LIT }));
            c.stroke_round(p, 10, 1, if dragging.is_some() && hot { ui::ACCENT } else { alpha(ui::GLASS_EDGE) });
            let (hh, _) = text::metrics(Font::Heading);
            text::draw_centered(c, Font::Heading, p.x + p.w / 2, p.y + (p.h - hh) / 2, "+", alpha(ui::WHITE));
        }
        // This desktop's windows glide from their places to the grid.
        let slots = self.overview_slots();
        let m = self.main_mon();
        if slots.is_empty() {
            text::draw_centered(c, Font::Body, m.x + m.w / 2, m.y + m.h / 2, "Nessuna finestra su questo desktop", alpha(ui::WHITE_DIM));
        }
        let mut lifted = None;
        let g = o.glide();
        // In the order they are stacked now, so the one picked ends on top.
        let mut slots = slots;
        slots.sort_by_key(|s| self.windows.iter().position(|w| w.id == s.0).unwrap_or(0));
        for &(id, to) in &slots {
            let Some((_, pic, at, r)) = o.snaps.iter().find(|s| s.0 == id) else { continue };
            if dragging.is_some_and(|h| h.0 == id) {
                lifted = Some((pic, *at, *r, to));
                continue;
            }
            let frame = glide_rect(*r, to, g);
            c.draw_scaled(pic, place_snap(*at, *r, frame), 255);
            if still && dragging.is_none() && to.contains(mx, my) {
                c.stroke_round(to.grow(4), 16, 3, WALL_EDGE_STRONG);
                let title = self.window(id).map(|w| w.app.title()).unwrap_or_default();
                let name = text::fit(Font::Strong, &title, to.w.max(180));
                let w = text::width(Font::Strong, &name) + 24;
                let tip = Rect::new(to.x + to.w / 2 - w / 2, to.bottom() + 10, w, 28);
                c.fill_round(tip, 14, ui::GLASS_STRONG);
                text::draw_centered(c, Font::Strong, tip.x + w / 2, tip.y + 5, &name, ui::WHITE);
            }
        }
        // The window being dragged follows the pointer, on top.
        if let (Some((pic, at, r, to)), Some((_, px, py, _))) = (lifted, dragging) {
            let frame = to.offset(mx - px, my - py);
            c.draw_scaled(pic, place_snap(at, r, frame), 220);
        }
        let hint = "Clic su una finestra per sceglierla · trascinala su un desktop per spostarla · Esc per uscire";
        text::draw_centered(c, Font::Small, m.x + m.w / 2, m.bottom() - 30, hint, alpha(ui::WHITE_FAINT));
    }

    /// "Desktop 2" and a dot for each desktop, for a moment after a switch.
    fn draw_space_hud(&self, c: &mut Canvas, a: &Anim) {
        let left = SPACE_HUD_MS.saturating_sub(a.elapsed());
        let t = if left < 250 { (left * 1000 / 250) as u32 } else { 1000 };
        let alpha = |col: u32| (((col >> 24) * t / 1000) << 24) | (col & 0xFF_FFFF);
        let r = self.space_hud_rect();
        c.fill_round(r, 22, alpha(ui::GLASS_STRONG));
        c.stroke_round(r, 22, 1, alpha(ui::GLASS_EDGE));
        text::draw_centered(c, Font::Heading, r.x + r.w / 2, r.y + 22, &format!("Desktop {}", self.space + 1), alpha(ui::WHITE));
        let n = self.spaces as i32;
        let x0 = r.x + r.w / 2 - (n - 1) * 9;
        for i in 0..n {
            let col = if i as usize == self.space { ui::WHITE } else { WALL_EDGE };
            c.fill_circle(x0 + i * 18, r.y + 68, 4, alpha(col));
        }
    }
}

/// The window at the bottom of window `i`'s family (`up`: what each window
/// belongs to, without loops; see [`Desktop::parents`]).
fn family_root(up: &[Option<usize>], mut i: usize) -> usize {
    for _ in 0..up.len() {
        match up[i] {
            Some(p) => i = p,
            None => break,
        }
    }
    i
}

/// Is window `j` window `i`, or one of its dialogs (or theirs)?
fn below(up: &[Option<usize>], mut j: usize, i: usize) -> bool {
    for _ in 0..=up.len() {
        if j == i {
            return true;
        }
        match up[j] {
            Some(p) => j = p,
            None => return false,
        }
    }
    false
}

/// Where a dialog `w` x `h` goes: over the middle of the window it belongs
/// to (`parent`), inside `area`.
fn place_over(parent: Rect, w: i32, h: i32, area: Rect) -> (i32, i32) {
    let (x, y) = (parent.x + (parent.w - w) / 2, parent.y + (parent.h - h) / 2);
    (x.clamp(area.x, (area.right() - w).max(area.x)), y.clamp(area.y, (area.bottom() - h).max(area.y)))
}

/// Where a window `w` x `h` goes that its program wants at `at` from the
/// corner of the one it belongs to (`parent`), inside `area`.
fn place_from(parent: Rect, at: (i32, i32), w: i32, h: i32, area: Rect) -> (i32, i32) {
    let (x, y) = (parent.x.saturating_add(at.0), parent.y.saturating_add(at.1));
    (x.clamp(area.x, (area.right() - w).max(area.x)), y.clamp(area.y, (area.bottom() - h).max(area.y)))
}

/// `a` on the way to `b`, `g` of the way (past 1 overshoots).
fn glide_rect(a: Rect, b: Rect, g: f32) -> Rect {
    let l = |p: i32, q: i32| round(p as f32 + (q - p) as f32 * g) as i32;
    Rect::new(l(a.x, b.x), l(a.y, b.y), l(a.w, b.w).max(1), l(a.h, b.h).max(1))
}

/// The overview's places for windows whose frames are `rs`, inside `area`:
/// in rows, by where they are on the screen, each row centred, all at the
/// one scale that fits best (never larger than they are).
fn arrange(rs: &[Rect], area: Rect) -> Vec<Rect> {
    let n = rs.len();
    const GAP: i64 = 40;
    const LABEL: i64 = 40;
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (rs[i].y + rs[i].h / 2, rs[i].x));
    let (aw, ah) = (area.w as i64, area.h as i64);
    // For each number of rows, the windows of each row and the scale, 1/1000.
    let mut best: (i64, Vec<Vec<usize>>) = (0, Vec::new());
    for nrows in 1..=n {
        let per = n.div_ceil(nrows);
        let mut rows: Vec<Vec<usize>> = order.chunks(per).map(|c| c.to_vec()).collect();
        for r in &mut rows {
            r.sort_by_key(|&i| rs[i].x + rs[i].w / 2);
        }
        let mut s = 900i64;
        for r in &rows {
            let w: i64 = r.iter().map(|&i| rs[i].w.max(1) as i64).sum();
            s = s.min((aw - GAP * (r.len() as i64 - 1)).max(1) * 1000 / w);
        }
        let h: i64 = rows.iter().map(|r| r.iter().map(|&i| rs[i].h.max(1) as i64).max().unwrap_or(1)).sum();
        let k = rows.len() as i64;
        s = s.min((ah - LABEL * k - GAP * (k - 1)).max(1) * 1000 / h).max(40);
        if s > best.0 {
            best = (s, rows);
        }
    }
    let (s, rows) = best;
    let sc = |v: i32| (v as i64 * s / 1000) as i32;
    let heights: Vec<i32> = rows.iter().map(|r| r.iter().map(|&i| sc(rs[i].h)).max().unwrap_or(0)).collect();
    let total: i32 = heights.iter().sum::<i32>() + (LABEL as i32) * rows.len() as i32 + GAP as i32 * (rows.len() as i32 - 1);
    let mut y = area.y + (area.h - total) / 2;
    let mut out = alloc::vec![Rect::EMPTY; n];
    for (r, &rh) in rows.iter().zip(&heights) {
        let w: i32 = r.iter().map(|&i| sc(rs[i].w)).sum::<i32>() + GAP as i32 * (r.len() as i32 - 1);
        let mut x = area.x + (area.w - w) / 2;
        for &i in r {
            let (tw, th) = (sc(rs[i].w), sc(rs[i].h));
            out[i] = Rect::new(x, y + (rh - th) / 2, tw, th);
            x += tw + GAP as i32;
        }
        y += rh + LABEL as i32 + GAP as i32;
    }
    out
}

/// Where a window's picture goes when its frame `r` is drawn at `to` (the
/// picture covers `at`, shadow included).
fn place_snap(at: Rect, r: Rect, to: Rect) -> Rect {
    let sx = |v: i32| (v as i64 * to.w as i64 / r.w.max(1) as i64) as i32;
    let sy = |v: i32| (v as i64 * to.h as i64 / r.h.max(1) as i64) as i32;
    Rect::new(to.x + sx(at.x - r.x), to.y + sy(at.y - r.y), sx(at.w), sy(at.h))
}

/// A picture made at most `max_w` wide.
fn shrink(pic: Canvas, max_w: i32) -> Canvas {
    if pic.w <= max_w || pic.w == 0 {
        return pic;
    }
    let mut small = Canvas::new_layer_at(max_w, (pic.h * max_w / pic.w).max(1), pic.scale());
    let all = small.bounds();
    small.draw_scaled(&pic, all, 255);
    small
}

/// The button that removes a desktop, on its thumbnail's corner.
fn space_close(thumb: Rect) -> Rect {
    Rect::new(thumb.x - 9, thumb.y - 9, 22, 22)
}

/// `s` with the bytes `mark` in `bright` and the rest in `color`: the words
/// a search found in a line. `s` may have been shortened with "…" at its
/// end, so the mark is cut to what is left of it.
fn draw_marked(c: &mut Canvas, font: Font, (x, y): (i32, i32), s: &str, mark: (usize, usize), color: u32, bright: u32) {
    let end = s.strip_suffix('…').map_or(s.len(), |t| t.len());
    let floor = |mut i: usize| {
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let to = floor(mark.1.min(end));
    let from = floor(mark.0.min(to));
    let mut at = x + text::draw(c, font, x, y, &s[..from], color);
    at += text::draw(c, font, at, y, &s[from..to], bright);
    text::draw(c, font, at, y, &s[to..], color);
}

fn capitalize(s: &str) -> String {
    let mut ch = s.chars();
    ch.next().map(|f| f.to_uppercase().chain(ch).collect()).unwrap_or_default()
}

/// The month of `d` in `g`: its name, the weekdays and the days, today on
/// an orange tile.
fn draw_month(c: &mut Canvas, g: Rect, d: &DateTime, fg: u32, dim: u32) {
    let title = format!("{} {}", capitalize(MONTHS[(d.month as usize + 11) % 12]), d.year);
    text::draw(c, Font::Heading, g.x + 20, g.y + 14, &title, fg);
    let cell = (g.w - 30) / 7;
    for (i, h) in (0..7).map(justlang::weekday_letter).enumerate() {
        let w = ui::caps_width(h);
        ui::caps(c, g.x + 15 + i as i32 * cell + (cell - w) / 2, g.y + 48, h, dim);
    }
    let first = time::from_epoch(time::to_epoch(d.year, d.month, 1, 12, 0, 0)).weekday as i32;
    let days = time::days_in_month(d.year, d.month) as i32;
    let row_h = ((g.h - 90) / 6).clamp(24, 52);
    for day in 1..=days {
        let slot = first + day - 1;
        let (col, row) = (slot % 7, slot / 7);
        let cx = g.x + 15 + col * cell + cell / 2;
        let cy = g.y + 82 + row * row_h;
        let label = format!("{day}");
        if day as u64 == d.day {
            let s = 26.min(row_h);
            ui::tile(c, Rect::new(cx - s / 2, cy - s / 2, s, s), s / 4, ui::ORANGE_GRAD);
            let (lh, _) = text::metrics(Font::Strong);
            text::draw_centered(c, Font::Strong, cx, cy - lh / 2, &label, ui::INK);
        } else {
            let (lh, _) = text::metrics(Font::Body);
            text::draw_centered(c, Font::Body, cx, cy - lh / 2, &label, if col >= 5 { dim } else { fg });
        }
    }
}
use crate::fs::Path;

/// Windows programs Wine runs, to say so when one ends in an error (Wine's
/// own debugger windows are off, see `wine_env` in apps/mod.rs): the
/// process id, the file's name and the icon.
static WINE_WATCH: crate::sync::IrqLock<Vec<(u32, String, String)>> = crate::sync::IrqLock::new(Vec::new());

/// Wine's loader ends with the program's status: an exception's (an error
/// NTSTATUS, 0xC.......; a page fault is 0xC0000005) when it crashed.
/// 0xC000013A is Ctrl+C. The status is a 32-bit number that may come
/// sign-extended; one stopped by a signal (-128 - n) is not a crash.
fn crashed(code: i64) -> bool {
    let status = code as u32;
    (0xC000_0000..=0xCFFF_FFFF).contains(&status) && status != 0xC000_013A
}

impl View for Desktop {
    /// A touch that focused a text field (or the search, in the bar) brings
    /// up the keyboard on the screen, as on a Windows tablet; it does not
    /// take the focus, so the keys go to that field.
    fn tapped(&mut self, l: &mut Looper, at: u64) {
        let typing = self.sh.bar.state == BarState::Launch || crate::gui::ui::caret_since(at);
        if typing && !self.windows.iter().any(|w| w.app.kind() == "osk") {
            self.open_id(l, "osk");
        }
    }

    fn resized(&mut self, w: i32, h: i32) {
        self.w = w;
        self.h = h;
        (self.mons, self.main_at) = screens(w, h);
        let (sharp, blur) = wallpapers(&settings::get().wallpaper, w, h, &self.mons);
        self.sharp = sharp;
        self.blur = blur;
        self.popup = None;
        self.overview = None;
        self.fx.clear();
        let m = self.main_mon();
        self.sh.bar.set_screen(m.w as f32, m.h as f32, crate::gui::anim_ms());
        // Each window stays on its monitor (the nearest one, if its monitor
        // went away), fitted into it.
        let places: Vec<(Rect, Rect, Rect)> = self
            .windows
            .iter()
            .map(|win| {
                let m = self.monitor_of(win.rect);
                (m, self.work_area_on(m), self.max_area(win.rect))
            })
            .collect();
        for (win, (full, area, max)) in self.windows.iter_mut().zip(places) {
            match &mut win.mode {
                wm::Mode::Normal => win.rect = fit_into(win.rect, area),
                wm::Mode::Maximized { restore } => {
                    win.rect = max;
                    *restore = wm::to_r(fit_into(wm::from_r(*restore), area));
                }
                wm::Mode::Fullscreen { restore, max_restore } => {
                    win.rect = full;
                    *restore = wm::to_r(fit_into(wm::from_r(*restore), area));
                    if let Some(r) = max_restore {
                        *r = wm::to_r(fit_into(wm::from_r(*r), area));
                    }
                }
            }
        }
    }

    fn animating(&self) -> bool {
        if self.sh.locked {
            return self.shell_animating();
        }
        !self.fx.is_empty()
            || self.popup.as_ref().is_some_and(|p| !p.settled)
            || self.bounce.is_some()
            // Starting programs hop in the dock.
            || (!self.starting.is_empty() && !self.sh.bar.hidden())
            || self.shell_animating()
            || self.windows.iter().any(|w| w.shown(self.space) && w.app.animating())
            || self.overview.as_ref().is_some_and(|o| !o.settled || o.closing || o.held.is_some())
            || self.space_hud.is_some()
            || self.swipe.as_ref().is_some_and(|s| s.settle.is_some())
            || self.desk_animating()
    }

    fn pointer_hold(&self) -> Option<(u64, Rect)> {
        if self.sh.locked || self.overview.is_some() || self.popup.is_some() {
            return None;
        }
        let id = self.focused()?;
        let win = self.windows.iter().find(|w| w.id == id)?;
        let mode = win.app.pointer_mode();
        (mode != 0).then(|| (mode, win.body()))
    }

    fn event(&mut self, l: &mut Looper, ev: Event) -> bool {
        let pointer = matches!(ev, Event::Move { .. } | Event::Press { .. } | Event::Release);
        let was = self.mouse;
        let quit = self.handle(l, ev);
        if pointer {
            self.pointer_shape(l, was);
        }
        // Into or out of full screen: the bar goes down or comes back.
        self.sync_hidden(l);
        quit
    }

    fn changed(&mut self, r: Rect) {
        self.backdrop.changed(r);
    }

    fn draw(&mut self, c: &mut Canvas, r: Rect) {
        self.paint(c, r);
        // The system stopped in another thread: its message stays on the
        // screen, nothing goes over it.
        while crate::console::panicked() {
            crate::task::sleep_ms(60_000);
        }
    }
}

impl Desktop {
    /// What the pointer looks like: over a window's side or corner, that
    /// edge; while resizing, the edge with the way it is being dragged.
    fn pointer_shape(&mut self, l: &mut Looper, was: (i32, i32)) {
        let (x, y) = self.mouse;
        let shape = match self.drag {
            Some(Drag::Resize(_, handle, ..)) => {
                let sign = |d: i32, kept: i8| if d > 0 { 1 } else if d < 0 { -1 } else { kept };
                // A still axis keeps the way it last went.
                let last = match l.cursor.shape() {
                    Shape::Resize { dir, .. } => dir,
                    Shape::Arrow => (0, 0),
                };
                Shape::Resize { handle, dir: (sign(x - was.0, last.0), sign(y - was.1, last.1)) }
            }
            None if self.overview.is_none()
                && self.popup.is_none()
                && self.snip.is_none()
                && self.carry.is_none()
                && !self.sh.locked
                && self.sh.bar.state == BarState::Idle =>
            {
                let hit = self
                    .windows
                    .iter()
                    .rev()
                    .filter(|w| w.shown(self.space) && !self.moving(w.id))
                    .find_map(|w| w.hit(x, y));
                match hit {
                    Some(Hit::Edge(handle)) => Shape::Resize { handle, dir: (0, 0) },
                    _ => Shape::Arrow,
                }
            }
            _ => Shape::Arrow,
        };
        l.cursor.set_shape(shape);
    }

    /// Locks the screen after the minutes chosen in the settings without
    /// input, when a password is set.
    fn idle_lock(&mut self, l: &mut Looper) {
        let s = settings::get();
        if s.lock_after == 0 || s.password.is_empty() || self.sh.ending.is_some() {
            return;
        }
        if time::uptime_ms().saturating_sub(self.last_input) > u64::from(s.lock_after) * 60_000 {
            self.lock_screen(l);
        }
    }

    fn handle(&mut self, l: &mut Looper, ev: Event) -> bool {
        if matches!(ev, Event::Press { .. } | Event::Key(_) | Event::Shortcut(_) | Event::Move { .. } | Event::Wheel { .. } | Event::HWheel { .. }) {
            self.last_input = time::uptime_ms();
        }
        if matches!(ev, Event::Tick) && !self.sh.locked {
            self.idle_lock(l);
        }
        if self.sh.locked {
            // The keypad, the keys, the clock: nothing else.
            match ev {
                Event::Press { x, y, .. } => {
                    self.shell_press(l, x, y);
                }
                Event::Move { x, y, .. } => {
                    self.mouse = (x, y);
                    self.shell_move(l, x, y);
                }
                Event::Key(k) => {
                    self.shell_key(l, k);
                }
                Event::Tick => {
                    let d = now();
                    let minute = d.hour * 60 + d.min;
                    if minute != self.minute {
                        self.minute = minute;
                        l.damage(self.screen());
                    }
                    self.shell_tick(l);
                }
                Event::Frame => self.shell_frame(l),
                _ => {}
            }
            return false;
        }
        match ev {
            Event::Press { x, y, double } => self.press(l, x, y, double),
            Event::Menu { x, y } => {
                if self.overview.is_some() || self.sh.ending.is_some() {
                    return false;
                }
                // The bar: an app's icon (or the bin's) has its menu, the
                // mark the system's.
                if self.shell_menu(l, x, y) {
                    return false;
                }
                let on_window = self
                    .windows
                    .iter()
                    .rev()
                    .filter(|w| w.shown(self.space) && !self.moving(w.id))
                    .find(|w| w.rect.contains(x, y))
                    .map(|w| w.id);
                if let Some(id) = on_window {
                    if let Some(win) = self.window_mut(id) {
                        let b = win.body();
                        if b.contains(x, y) {
                            let action = win.app.menu(x - b.x, y - b.y, b);
                            self.act(l, Some(id), action);
                        }
                    }
                    return false;
                }
                let widgets = if settings::get().widgets { "Nascondi i widget" } else { "Mostra i widget" };
                let p = Popup::menu(
                    x,
                    y,
                    alloc::vec![
                        ("Cambia sfondo", Some(MenuAct::NextWallpaper)),
                        ("Modifica i widget…", Some(MenuAct::EditWidgets)),
                        (widgets, Some(MenuAct::Widgets)),
                        ("Impostazioni Schermo…", Some(MenuAct::Display)),
                        ("", None),
                        ("Info su justOS", Some(MenuAct::About)),
                    ],
                    self.monitor_at(x, y),
                );
                self.show_popup(l, p);
            }
            Event::Release => self.released(l),
            Event::Move { x, y, held } => self.moved(l, x, y, held),
            Event::Swipe { dx, dy } => self.swipe_move(l, dx, dy),
            Event::SwipeEnd => self.swipe_end(l),
            Event::Wheel { lines } => {
                let (x, y) = self.mouse;
                if self.shell_wheel(l, lines) {
                    return false;
                }
                if self.overview.is_some() {
                    return false;
                }
                let space = self.space;
                if let Some(win) = self.windows.iter_mut().rev().find(|w| w.shown(space) && w.rect.contains(x, y)) {
                    if win.body().contains(x, y) && win.app.scroll(lines) {
                        l.damage(win.bounds());
                    }
                }
            }
            Event::HWheel { cols } => {
                let (x, y) = self.mouse;
                if self.overview.is_some() {
                    return false;
                }
                let space = self.space;
                if let Some(win) = self.windows.iter_mut().rev().find(|w| w.shown(space) && w.rect.contains(x, y)) {
                    if win.body().contains(x, y) && win.app.hscroll(cols) {
                        l.damage(win.bounds());
                    }
                }
            }
            Event::Relative { dx, dy } => {
                if let Some(id) = self.focused() {
                    if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                        win.app.relative(dx, dy);
                    }
                }
            }
            Event::Key(k) => self.key(l, k),
            Event::Shortcut(k) => self.shortcut(l, k),
            Event::Tick => {
                self.cheat_tick(l);
                self.snip_tick(l);
                self.shell_warm();
                let d = now();
                let minute = d.hour * 60 + d.min;
                if minute != self.minute {
                    self.minute = minute;
                    l.damage(self.clock_zone());
                    self.desk_minute(l);
                    // The automatic theme turns with the hour.
                    if settings::turn_theme() {
                        l.damage(self.screen());
                    }
                }
                self.desk_tick(l);
                wm::publish(
                    self.windows
                        .iter()
                        .map(|w| wm::OpenWindow {
                            id: w.id,
                            title: w.app.title(),
                            icon: String::from(w.app.icon()),
                            pid: w.app.pid(),
                            minimized: w.minimized,
                        })
                        .collect(),
                );
                for w in self.windows.iter_mut() {
                    // The clock ticks also minimised: its alarms and timer ring.
                    let ticked = (!w.minimized || w.app.kind() == "clock") && w.app.tick();
                    if ticked && !w.minimized {
                        let body = w.body();
                        l.damage(w.app.changed(body).map_or(body, |r| r.intersect(&body)));
                    }
                    let before = w.bounds();
                    if w.fit_title() {
                        l.damage(before.union(&w.bounds()));
                    }
                    if w.fit_colour() && !w.minimized && w.shown(self.space) {
                        l.damage(w.bounds());
                    }
                    // A new title (Firefox names its window after the page).
                    if !w.minimized && w.shown(self.space) && w.app.title() != w.drawn_title {
                        l.damage(w.title_rect());
                    }
                }
                // Programs that minimise their windows (a Windows program's
                // own button, or one that starts minimised), or that bring
                // them back themselves.
                let space = self.space;
                let asked: Vec<(u32, bool)> =
                    self.windows.iter_mut().filter_map(|w| w.app.take_minimize().map(|on| (w.id, on))).collect();
                for (id, on) in asked {
                    let Some(w) = self.window(id) else { continue };
                    if on && !w.minimized && w.shown(space) {
                        self.minimize(l, id);
                    } else if !on && w.minimized {
                        self.raise(l, id);
                    }
                }
                // A window that opened minimised takes its program's size
                // once it is restored.
                let sizes: Vec<(u32, (i32, i32))> =
                    self.windows.iter_mut().filter_map(|w| w.app.take_resize().map(|s| (w.id, s))).collect();
                for (id, (cw, ch)) in sizes {
                    let Some(r) = self.window(id).map(|w| w.rect) else { continue };
                    let work = self.work_area_on(self.monitor_of(r));
                    let (ow, oh) = Window::outer_size(cw, ch);
                    let (ow, oh) = (ow.min(work.w), oh.min(work.h));
                    let x = (r.x + r.w / 2 - ow / 2).clamp(work.x, work.right() - ow);
                    let y = (r.y + r.h / 2 - oh / 2).clamp(work.y, work.bottom() - oh);
                    // Its restore animation was of the small window.
                    for f in self.fx.iter().filter(|f| f.id == id) {
                        l.damage(f.last.union(&f.at));
                    }
                    self.fx.retain(|f| f.id != id);
                    if let Some(w) = self.window_mut(id) {
                        let before = w.bounds();
                        w.rect = Rect::new(x, y, ow, oh);
                        l.damage(before.union(&w.bounds()));
                    }
                }
                // A window its program made bigger or smaller by itself: its
                // top left corner stays, if there is room.
                let grown: Vec<(u32, (i32, i32))> =
                    self.windows.iter_mut().filter_map(|w| w.app.take_grown().map(|s| (w.id, s))).collect();
                for (id, (cw, ch)) in grown {
                    let Some(r) = self.window(id).map(|w| w.rect) else { continue };
                    let work = self.work_area_on(self.monitor_of(r));
                    let Some(w) = self.window_mut(id) else { continue };
                    let before = w.bounds();
                    if !w.zoomed() && w.snapped.is_none() {
                        let (ow, oh) = Window::outer_size(cw, ch);
                        let (ow, oh) = (ow.min(work.w), oh.min(work.h));
                        let x = r.x.min(work.right() - ow).max(r.x.min(work.x));
                        let y = r.y.min(work.bottom() - oh).max(r.y.min(work.y));
                        w.rect = Rect::new(x, y, ow, oh);
                    }
                    l.damage_over(before.union(&w.bounds()));
                }
                // A window its program moved over the one it belongs to.
                let moved: Vec<(u32, u64, (i32, i32))> =
                    self.windows.iter_mut().filter_map(|w| w.app.take_place().map(|at| (w.id, w.app.parent(), at))).collect();
                for (id, parent, at) in moved {
                    let Some(up) = self.windows.iter().find(|w| parent != 0 && w.app.ident() == parent).map(|w| w.rect) else { continue };
                    let Some(r) = self.window(id).filter(|w| !w.zoomed() && w.snapped.is_none()).map(|w| w.rect) else { continue };
                    let work = self.work_area_on(self.monitor_of(up));
                    let (x, y) = place_from(up, at, r.w, r.h, work);
                    if (x, y) == (r.x, r.y) {
                        continue;
                    }
                    if let Some(w) = self.window_mut(id) {
                        let before = w.bounds();
                        (w.rect.x, w.rect.y) = (x, y);
                        l.damage_over(before.union(&w.bounds()));
                    }
                }
                // Programs that ended take their windows with them.
                let gone: Vec<u32> = self.windows.iter().filter(|w| !w.app.alive()).map(|w| w.id).collect();
                for id in gone {
                    self.close_window(l, id);
                }
                // New windows of programs, and notifications from the system.
                for app in super::window::take_new() {
                    self.open(l, app, false);
                }
                // Windows of Linux programs (Wayland).
                for app in crate::linux::wayland::take_new() {
                    self.open(l, app, false);
                }
                // Questions of the sandbox, and file pickers for programs.
                for app in super::apps::prompt::take_new() {
                    self.open(l, app, false);
                }
                // What a Bluetooth pairing asks the user.
                for app in super::apps::btpair::take_new() {
                    self.open(l, app, false);
                }
                // The code for a phone pairing with Link.
                for app in super::apps::connect::take_new() {
                    self.open(l, app, false);
                }
                // What a device nearby wants to send (JustShare).
                for app in super::apps::share::take_new() {
                    self.open(l, app, false);
                }
                // A program may say later which window a dialog belongs to,
                // or change it.
                self.restack(l);
                // Wine's prefix, made ahead of time once the desktop has
                // been up a while; then the programs that waited for it.
                super::apps::winprep::warm_up();
                for path in super::apps::winprep::take_ready() {
                    self.open_file(l, &path);
                }
                // Files that Linux programs asked to open (Firefox's
                // downloads, xdg-open): as a double click in Files.
                for (show, path) in crate::linux::opener::take() {
                    if show || fs::abs(&path).is_ok_and(|p| fs::is_dir(&p)) {
                        self.show_in_files(l, &path);
                    } else {
                        self.open_file(l, &path);
                    }
                }
                self.check_wine(l);
                self.check_starting(l);
                // The apps kept in the dock, changed in the settings.
                if settings::changes() != self.settings_seen {
                    self.reload_pinned(l);
                }
                while let Some((title, body, icon)) = super::take_notification() {
                    self.notify(l, title, body, icon);
                }
                if super::take_sleep_lock() && settings::has_password() {
                    self.lock_screen(l);
                }
                self.shell_tick(l);
                self.sync_idle(l);
            }
            Event::Frame => {
                // Windows in motion.
                let mut finished = Vec::new();
                for (i, f) in self.fx.iter_mut().enumerate() {
                    let (r, _) = f.place();
                    let r = r.grow(2);
                    l.damage_over(f.last.union(&r));
                    f.last = r;
                    if f.anim.done() {
                        finished.push(i);
                    }
                }
                for &i in finished.iter().rev() {
                    let f = self.fx.remove(i);
                    l.damage_over(f.last.union(&f.at));
                    if f.kind == FxKind::Minimize {
                        if let Some(w) = self.window_mut(f.id) {
                            w.minimized = true;
                        }
                        // The next window has the focus now, and looks it.
                        if let Some(w) = self.focused().and_then(|id| self.window(id)) {
                            l.damage_over(w.bounds());
                        }
                        l.damage_over(self.dock_zone());
                    }
                }
                let area = self.popup.as_ref().map(|p| self.popup_area(p));
                if let (Some(p), Some(area)) = (self.popup.as_mut(), area) {
                    if !p.settled {
                        l.damage_over(area);
                        p.settled = p.anim.done();
                    }
                }
                if !self.starting.is_empty() {
                    self.damage_bar(l);
                }
                if let Some((_, a)) = &self.bounce {
                    self.damage_bar(l);
                    if a.done() {
                        self.bounce = None;
                    }
                }
                self.shell_frame(l);
                self.desk_frame(l);
                let space = self.space;
                for w in self.windows.iter_mut() {
                    if w.shown(space) && w.app.animating() && w.app.frame() {
                        l.damage(w.body());
                    }
                }
                if let Some(o) = &mut self.overview {
                    if !o.settled || o.closing || o.held.is_some() {
                        l.damage(Rect::new(0, 0, self.w, self.h));
                        o.settled = o.anim.done();
                    }
                    if o.closing && o.anim.done() {
                        self.overview = None;
                        l.damage(self.screen());
                    }
                }
                if self.swipe.as_ref().is_some_and(|s| s.settle.is_some()) {
                    self.swipe_settle(l);
                }
                if let Some(a) = &self.space_hud {
                    l.damage_over(ui::with_shadow(self.space_hud_rect()));
                    if a.elapsed() > SPACE_HUD_MS {
                        self.space_hud = None;
                    }
                }
            }
        }
        false
    }

    fn paint(&mut self, c: &mut Canvas, r: Rect) {
        if self.sh.locked {
            self.draw_lock_screen(c, r);
            if r.overlaps(&self.dock_zone()) {
                self.draw_bar(c);
            }
            self.draw_black(c);
            return;
        }
        if let Some(s) = &self.snip {
            return s.draw(c, r);
        }
        self.paint_kept(c, r);
    }

    /// The desktop inside `r`, all of it drawn now.
    fn paint_desktop(&mut self, c: &mut Canvas, r: Rect) {
        if let Some(o) = &self.overview {
            self.draw_overview(c, o);
            return;
        }
        match self.sliding() {
            Some(off) => self.paint_sliding(c, r, off),
            None => self.paint_under(c, r, None),
        }
        self.paint_over(c, r, None);
    }

    /// How far three fingers have moved the desktops: this one and the next
    /// are side by side.
    fn sliding(&self) -> Option<i32> {
        self.swipe.as_ref().filter(|s| s.sideways && s.off != 0).map(|s| s.off)
    }

    /// The wallpaper, the widgets and the windows of two desktops, moved by
    /// `off`.
    fn paint_sliding(&mut self, c: &mut Canvas, r: Rect, off: i32) {
        c.blit(&self.sharp, r.x, r.y, r);
        self.draw_desk(c, r);
        if self.clock_covered() && r.overlaps(&self.clock_zone()) {
            self.draw_clock(c);
        }
        let focused = self.focused();
        let (space, wide) = (self.space, self.w);
        for w in self.windows.iter_mut() {
            let dx = match off {
                _ if w.minimized => None,
                _ if w.app.floating() => Some(0),
                _ if w.space == space => Some(off),
                o if o < 0 && w.space == space + 1 => Some(off + wide),
                o if o > 0 && w.space + 1 == space => Some(off - wide),
                _ => None,
            };
            if let Some(dx) = dx {
                w.rect.x += dx;
                if r.overlaps(&w.bounds()) && !self.fx.iter().any(|f| f.id == w.id) {
                    let f = Some(w.id) == focused;
                    w.draw(c, &self.blur, f, r);
                }
                w.rect.x -= dx;
            }
        }
    }

    /// Draws what is over the windows at rest inside `r`: the one in the
    /// user's hand (`lifted`), those on their way, the menus, the launchpad,
    /// the dock.
    fn paint_over(&mut self, c: &mut Canvas, r: Rect, lifted: Option<u32>) {
        if let Some(id) = lifted {
            self.draw_lifted(c, r, id);
        }
        for f in self.fx.iter_mut() {
            let (dst, opacity) = f.place();
            if r.overlaps(&dst) {
                match f.kind {
                    FxKind::Minimize | FxKind::Restore => f.draw_genie(c, opacity),
                    _ => c.draw_scaled(&f.snap, dst, opacity),
                }
                // Time has passed since the frame event that asked for this
                // drawing: remember where the picture really went, so that
                // the next frame clears all of it.
                f.last = f.last.union(&dst.grow(2));
            }
        }
        self.draw_dim(c);
        if !self.clock_covered() && r.overlaps(&self.clock_zone()) {
            self.draw_clock(c);
        }
        self.draw_desk_over(c, r);
        // A menu of the launchpad's (a folder's) is over it.
        let over_lp = self.sh.menu_folder_open();
        if let Some(p) = self.popup.as_ref().filter(|_| !over_lp) {
            if r.overlaps(&ui::with_shadow(p.rect)) {
                self.draw_popup(c, p);
            }
        }
        self.draw_launchpad(c);
        self.draw_desk_held(c);
        if let Some(p) = self.popup.as_ref().filter(|_| over_lp) {
            if r.overlaps(&ui::with_shadow(p.rect)) {
                self.draw_popup(c, p);
            }
        }
        if r.overlaps(&self.dock_zone()) {
            self.draw_bar(c);
        }
        if let Some(a) = &self.space_hud {
            if r.overlaps(&ui::with_shadow(self.space_hud_rect())) {
                self.draw_space_hud(c, a);
            }
        }
        if let Some(carry) = &self.carry {
            if r.overlaps(&carry_rect(self.mouse.0, self.mouse.1)) {
                self.draw_carry(c, carry);
            }
        }
        if let Some(ch) = &self.cheat {
            if r.overlaps(&ui::with_shadow(ch.rect)) {
                let was = justkit::color::themed(true);
                draw_cheat(c, ch);
                justkit::color::themed(was);
            }
        }
        self.draw_black(c);
    }
}

/// The monitors of a screen of `w` x `h` units, left to right, and which
/// one is the primary (see [`super::monitors`]).
fn screens(w: i32, h: i32) -> (Vec<Rect>, usize) {
    let all = Rect::new(0, 0, w, h);
    let list: Vec<Rect> = super::monitors().iter().map(|m| m.1.intersect(&all)).filter(|r| !r.is_empty()).collect();
    if list.is_empty() {
        return (alloc::vec![all], 0);
    }
    let main = super::primary().min(list.len() - 1);
    (list, main)
}

/// The wallpaper `name` on a screen of `w` x `h` with the monitors `mons`,
/// scaled to cover each of them: sharp, and blurred for glass.
fn wallpapers(name: &str, w: i32, h: i32, mons: &[Rect]) -> (Canvas, Canvas) {
    if mons.len() <= 1 {
        return res::wallpaper(name, w, h);
    }
    let k = super::scale();
    let (mut sharp, mut blur) = (Canvas::new_at(w, h, 0xFF00_0000, k), Canvas::new_at(w, h, 0xFF00_0000, k));
    // Monitors of the same size share one picture.
    let mut made: Option<(i32, i32, Canvas, Canvas)> = None;
    for m in mons {
        if made.as_ref().is_none_or(|p| (p.0, p.1) != (m.w, m.h)) {
            let (s, b) = res::wallpaper(name, m.w, m.h);
            made = Some((m.w, m.h, s, b));
        }
        if let Some((_, _, s, b)) = &made {
            sharp.blit(s, 0, 0, *m);
            blur.blit(b, 0, 0, *m);
        }
    }
    (sharp, blur)
}

/// `r` moved (and made smaller if it must) to lie inside `area`.
fn fit_into(r: Rect, area: Rect) -> Rect {
    let (w, h) = (r.w.min(area.w), r.h.min(area.h));
    let x = r.x.clamp(area.x, (area.right() - w).max(area.x));
    let y = r.y.clamp(area.y, (area.bottom() - h).max(area.y));
    Rect::new(x, y, w, h)
}

pub fn run(d: &mut Display) {
    let (w, h) = (d.width(), d.height());
    let (mons, main_at) = screens(w, h);
    let (sharp, blur) = wallpapers(&settings::get().wallpaper, w, h, &mons);
    let pins = settings::get().dock;
    let m = mons[main_at];
    // With a password, the computer starts locked.
    let mut sh = Shell::new(settings::has_password(), m.w, m.h);
    sh.locked = settings::has_password();
    let mut desk = Desktop {
        w,
        h,
        mons,
        main_at,
        sharp,
        blur,
        backdrop: Backdrop::default(),
        windows: Vec::new(),
        next_id: 1,
        drag: None,
        popup: None,
        cheat: None,
        cheat_held: false,
        peeked: Vec::new(),
        snip: None,
        snip_at: None,
        fx: Vec::new(),
        launched_from: None,
        bounce: None,
        starting: Vec::new(),
        crashed: Vec::new(),
        mouse: (-1, -1),
        minute: u64::MAX,
        last_new: None,
        hovered: None,
        history: Vec::new(),
        quiet: false,
        last_input: time::uptime_ms(),
        snap_preview: None,
        space: 0,
        spaces: 1,
        overview: None,
        space_hud: None,
        swipe: None,
        carry: None,
        sh,
        pinned: load_pinned(pins.as_deref()),
        pins_from: pins,
        settings_seen: settings::changes(),
        dock_menu: None,
        desk: Desk::new(),
    };
    desk.sync_idle_now();
    let mut l = Looper::new(d);
    l.damage_all(d);
    startup_sound();
    // The first start: where to look, for those who come from Windows.
    if !settings::get().welcomed {
        settings::update(|s| s.welcomed = true);
        crate::gui::notify("Arrivi da Windows?", "Apri «Da Windows a justOS» con Just+Spazio", "info");
    }
    l.run(d, &mut desk);
}

/// The chime when the desktop appears, if there is a sound card and the
/// user wants it.
fn startup_sound() {
    if !settings::get().startup_sound || !crate::dev::audio::available() {
        return;
    }
    let file = fs::abs("sys:/system/sounds/avvio.wav").and_then(|p| fs::read_file(&p));
    match file.map(|b| crate::dev::audio::parse_wav(&b)) {
        Ok(Ok(sound)) => {
            let _ = crate::dev::audio::play(sound);
        }
        Ok(Err(e)) => crate::warn!("gui", "startup sound: {e}"),
        Err(e) => crate::warn!("gui", "startup sound: {e}"),
    }
}
