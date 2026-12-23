//! Windows, in just UI: a frame of dark glass (the blurred wallpaper under
//! a dark tint, a thin white line all round, a lighter one along the top)
//! with the app's name at the top left and three round buttons at the top
//! right in a pill with a thin outline (minimise, full screen, and close,
//! always orange; as ArcBase's window decoration); the content
//! sits in a darker pane inside the frame. An app with a sidebar is a split
//! window instead (just UI's SplitWindow): two panels of glass a gap apart,
//! big corners outside and small ones where they face each other (just
//! UI's corner game), so they still read as one window; in full screen it
//! goes back to two panes in one frame. The panes have no line of their own. Eight
//! handles resize it; maximised it fills the desktop above the bar, in full
//! screen all of the screen (square corners, the bar hides). Their content
//! is an [`App`].

use super::gfx::{Canvas, Rect};
use super::text::{self, Font};
use super::ui;
use crate::dev::input::{Key, KeyEvent};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use justshell::wm::{handle_at, MIN_H, MIN_W};
pub use justshell::wm::{Handle, Mode, R};

/// The title row.
pub const TITLE_H: i32 = 60;
/// The frame around the content pane, and the gap between panes (the same
/// for programs' windows: `WIN_PANE_GAP`).
pub const GAP: i32 = justdk::syscall::WIN_PANE_GAP;
const FRAME_RAD: i32 = 26;
/// The corners of the panes: their outer ones follow the frame's, the
/// inner ones are small (just UI's 10 and 6).
const PANE_RAD: i32 = FRAME_RAD - GAP;
const PANE_TOP: i32 = 12;
const PANE_JOIN: i32 = 6;
/// The buttons: 28 across, 8 apart, in a pill 40 high.
const CTL_BTN: i32 = 28;
const CTL_GAP: i32 = 8;
/// The buttons over a program's own title row ([`App::own_title`]), and
/// that row's height when the program's is not known.
const OWN_BTN: i32 = 22;
const OWN_ROW: i32 = 36;
/// Their gap, and the pill's padding around them, to fit in that row.
const OWN_GAP: i32 = 6;
const OWN_PAD_X: i32 = 4;
const OWN_PAD_Y: i32 = 3;
const CTL_PAD_X: i32 = 6;
const CTL_PAD_Y: i32 = 6;
/// The pill: white 9 % with a white line of 12 %.
const CTL_PILL: u32 = 0x17FF_FFFF;
const CTL_PILL_EDGE: u32 = 0x1FFF_FFFF;
/// The buttons in it: dark, lighter under the pointer, with a faint line.
const CTL_FILL: u32 = 0xEB25_222C;
const CTL_FILL_HOT: u32 = 0xF540_3C4A;
const CTL_EDGE: u32 = 0x1AFF_FFFF;
/// The frame's glass over the blurred wallpaper (dark, light), a little
/// more opaque behind other windows.
const FRAME_TINT: (u32, u32) = justkit::color::FRAME_GLASS;
const FRAME_TINT_IDLE: (u32, u32) = (0xE410_121A, 0xF0F4_F4F7);
const FRAME_EDGE: u32 = 0x1FFF_FFFF;
const FRAME_SHEEN: u32 = 0x2EFF_FFFF;
/// The close button: justOS's orange, always (darker under the pointer).
const CTL_CLOSE: u32 = 0xFFFF_5A1F;
const CTL_CLOSE_HOT: u32 = 0xFFE8_4A12;
const TITLE_INK: u32 = 0xFFFF_FFFF;
const TITLE_INK_DIM: (u32, u32) = (justkit::color::FAINT, justkit::color::FAINT_LIGHT);
/// The panes: black 30 %, the sidebar's white 2.5 %, with no line of their
/// own (the frame has one).
const PANE_FILL: u32 = 0x4D00_0000;
const SIDE_FILL: u32 = 0x06FF_FFFF;
/// A window with a sidebar is split in two panels of glass of its own, as
/// just UI's SplitWindow: big corners outside, small ones (10) where they
/// face each other across the gap, so the two still read as one window.
const SPLIT_JOIN: i32 = 10;
const SIDE_RADS: [i32; 4] = [FRAME_RAD, SPLIT_JOIN, SPLIT_JOIN, FRAME_RAD];
const MAIN_RADS: [i32; 4] = [SPLIT_JOIN, FRAME_RAD, FRAME_RAD, SPLIT_JOIN];
/// Their glass, the content's a darker one, a little more opaque behind
/// other windows.
const SIDE_TINT: (u32, u32) = justkit::color::SIDE_GLASS;
const SIDE_TINT_IDLE: (u32, u32) = (0xE410_121A, 0xF0EA_EAEE);
const MAIN_TINT: (u32, u32) = justkit::color::MAIN_GLASS;
const MAIN_TINT_IDLE: (u32, u32) = (0xE80C_0E14, 0xF0F7_F7F9);

/// What an app asks the desktop to do after an event.
pub enum Action {
    None,
    /// Draw the content again.
    Redraw,
    /// Type a command line into the terminal (opening it).
    Run(String),
    /// Open a file with the app made for it.
    OpenFile(String),
    /// Open a built-in app.
    Open(&'static str),
    /// Start an installed program that opens its own window.
    Spawn(String),
    /// Show a notification: title, text, icon.
    Notify(String, String, &'static str),
    /// The wallpaper changed: draw everything again.
    Wallpaper,
    /// Bring window `id` to the front (out of the dock if minimised).
    Focus(u32),
    /// Close window `id`, as its close button would (0: the app's own).
    Close(u32),
    /// Open a file with a built-in app other than its usual one ("Apri
    /// con"): the app's id and the file.
    OpenWith(&'static str, String),
}

/// An open window, as the activity monitor lists it.
#[derive(Clone)]
pub struct OpenWindow {
    pub id: u32,
    pub title: String,
    /// The app's icon (an icon theme name).
    pub icon: String,
    /// The program that drew it, when one did (see [`App::pid`]).
    pub pid: Option<u32>,
    pub minimized: bool,
}

/// The windows open, as the desktop last told (ten times a second).
static OPEN: crate::sync::Mutex<Vec<OpenWindow>> = crate::sync::Mutex::new(Vec::new());

/// The desktop's list of its windows, for [`open_windows`].
pub fn publish(list: Vec<OpenWindow>) {
    *OPEN.lock() = list;
}

/// The windows open, bottom to top.
pub fn open_windows() -> Vec<OpenWindow> {
    OPEN.lock().clone()
}

/// What an app is doing that the dock shows while it lasts (see
/// [`App::activity`]).
#[derive(Clone, PartialEq, Eq)]
pub enum Live {
    /// A song loaded in the player: its title, its album, where it is and
    /// how long it is (seconds), whether it plays, and the player's
    /// shuffle and repeat.
    Music { title: String, album: String, pos: u32, len: u32, playing: bool, shuffle: bool, repeat: bool },
    /// A timer: the time left ("04:59"), its name, and whether it rings.
    Timer { left: String, label: String, ringing: bool },
}

/// A menu in a window's title row, as a Mac has them in its menu bar
/// ("File", "Modifica", "Vista"...): its title and its items.
pub struct Menu {
    pub title: &'static str,
    pub items: Vec<MenuItem>,
}

/// An item of a [`Menu`]: what it says, its symbol (a name of lucide.dev)
/// and the keys that do the same, which choosing it sends to the app (with
/// none, the app's [`App::command`] hears of it). An empty label is a line.
#[derive(Clone)]
pub struct MenuItem {
    pub label: String,
    pub icon: &'static str,
    pub keys: Option<KeyEvent>,
}

impl Menu {
    pub fn new(title: &'static str, items: Vec<MenuItem>) -> Menu {
        Menu { title, items }
    }
}

/// An item that sends `keys`.
pub fn item(label: &str, icon: &'static str, keys: KeyEvent) -> MenuItem {
    MenuItem { label: String::from(label), icon, keys: Some(keys) }
}

/// An item the app's [`App::command`] handles.
pub fn command(label: &str, icon: &'static str) -> MenuItem {
    MenuItem { label: String::from(label), icon, keys: None }
}

/// A line between items.
pub fn line() -> MenuItem {
    MenuItem { label: String::new(), icon: "", keys: None }
}

/// A key alone.
pub fn key(k: Key) -> KeyEvent {
    KeyEvent { key: k, ctrl: false, alt: false, shift: false }
}

/// Ctrl and `k` ("Ctrl+S": `ctrl(Key::Char('s'))`).
pub fn ctrl(k: Key) -> KeyEvent {
    KeyEvent { key: k, ctrl: true, alt: false, shift: false }
}

/// Ctrl+Maiusc and `k`.
pub fn ctrl_shift(k: Key) -> KeyEvent {
    KeyEvent { key: k, ctrl: true, alt: false, shift: true }
}

/// Keys as a program writes them for its menus ("Ctrl+S", "Ctrl+Maiusc+Z",
/// "Alt+Invio", "F5", "Canc"): the opposite of [`keys_label`]. English
/// names (Shift, Enter, Delete, Space) are read too.
pub fn parse_keys(text: &str) -> Option<KeyEvent> {
    let mut ev = KeyEvent { key: Key::Char(' '), ctrl: false, alt: false, shift: false };
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let (last, mods) = parts.split_last()?;
    for m in mods {
        match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ev.ctrl = true,
            "alt" => ev.alt = true,
            "maiusc" | "shift" => ev.shift = true,
            _ => return None,
        }
    }
    let low = last.to_ascii_lowercase();
    ev.key = match low.as_str() {
        "invio" | "enter" => Key::Enter,
        "esc" | "escape" => Key::Escape,
        "canc" | "delete" | "del" => Key::Delete,
        "⌫" | "backspace" => Key::Backspace,
        "tab" => Key::Tab,
        "spazio" | "space" => Key::Char(' '),
        "↑" | "su" | "up" => Key::Up,
        "↓" | "giù" | "down" => Key::Down,
        "←" | "sinistra" | "left" => Key::Left,
        "→" | "destra" | "right" => Key::Right,
        "inizio" | "home" => Key::Home,
        "fine" | "end" => Key::End,
        "pagsu" | "pageup" => Key::PageUp,
        "paggiù" | "pagedown" => Key::PageDown,
        _ => {
            let mut chars = last.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Char(c.to_lowercase().next().unwrap_or(c)),
                (Some('F') | Some('f'), Some(_)) => Key::F(low[1..].parse().ok().filter(|n| (1..=12).contains(n))?),
                _ => return None,
            }
        }
    };
    Some(ev)
}

/// How keys are written beside an item: "Ctrl+Maiusc+F", "Esc", "Sinistra".
pub fn keys_label(k: &KeyEvent) -> String {
    let mut s = String::new();
    if k.ctrl {
        s.push_str("Ctrl+");
    }
    if k.alt {
        s.push_str("Alt+");
    }
    if k.shift {
        s.push_str("Maiusc+");
    }
    let name: String = match k.key {
        Key::Char(' ') => String::from("Spazio"),
        Key::Char(c) => c.to_uppercase().collect(),
        Key::Enter => String::from("Invio"),
        Key::Escape => String::from("Esc"),
        Key::Backspace => String::from("Backspace"),
        Key::Delete => String::from("Canc"),
        Key::Tab => String::from("Tab"),
        // The fonts have no arrows: their names.
        Key::Up => String::from("Su"),
        Key::Down => String::from("Giù"),
        Key::Left => String::from("Sinistra"),
        Key::Right => String::from("Destra"),
        Key::Home => String::from("Inizio"),
        Key::End => String::from("Fine"),
        Key::PageUp => String::from("PagSu"),
        Key::PageDown => String::from("PagGiù"),
        Key::F(n) => format!("F{n}"),
        _ => String::new(),
    };
    s.push_str(&name);
    s
}

/// The content of a window. Positions handed to it are relative to the
/// content area unless said otherwise.
/// What the bar's music player asks of the app playing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Media {
    Toggle,
    Next,
    Prev,
    /// Go to this thousandth of the song.
    Seek(u32),
    Shuffle,
    Repeat,
}

/// Turns sideways scrolling into steps (the next photo, the next month):
/// one for a stroke of the fingers however long it is, and more while it
/// goes on for over [`Flick::AGAIN`].
#[derive(Default)]
pub struct Flick {
    /// The last wheel event and the last step (uptime, ms).
    event: u64,
    step: u64,
}

impl Flick {
    /// Events further apart than this are two strokes (ms).
    const PAUSE: u64 = 200;
    const AGAIN: u64 = 600;

    /// The step to take for `cols` columns at `now`: -1, 0 or 1.
    pub fn step(&mut self, cols: i32, now: u64) -> i64 {
        let new = self.event == 0 || now.saturating_sub(self.event) > Self::PAUSE || now.saturating_sub(self.step) > Self::AGAIN;
        self.event = now;
        if cols == 0 || !new {
            return 0;
        }
        self.step = now;
        cols.signum() as i64
    }
}

pub trait App {
    fn title(&self) -> String;
    fn icon(&self) -> &str;
    /// The size of the content area the app would like.
    fn size(&self) -> (i32, i32);
    /// Draws the content; `blur` is the blurred wallpaper (for glass).
    fn draw(&mut self, c: &mut Canvas, area: Rect, blur: &Canvas, focused: bool);
    fn press(&mut self, _x: i32, _y: i32, _double: bool, _area: Rect) -> Action {
        Action::None
    }
    /// The pointer moved with the button down, after a press on the content.
    fn drag(&mut self, _x: i32, _y: i32, _area: Rect) -> bool {
        false
    }
    fn release(&mut self, _area: Rect) -> Action {
        Action::None
    }
    /// The pointer moved over the content (`None`: it left).
    /// How the content holds the pointer while focused
    /// (`wlbridge::POINTER_*`: a game locks it, a CAD program confines it).
    fn pointer_mode(&self) -> u64 {
        0
    }
    /// The pointer, locked, moved by (`dx`, `dy`) units.
    fn relative(&mut self, _dx: i32, _dy: i32) {}
    fn hover(&mut self, _at: Option<(i32, i32)>, _area: Rect) -> bool {
        false
    }
    /// The right button over the content.
    fn menu(&mut self, _x: i32, _y: i32, _area: Rect) -> Action {
        Action::None
    }
    fn key(&mut self, _ev: KeyEvent) -> Action {
        Action::None
    }
    /// Called ten times a second; true if the content changed.
    fn tick(&mut self) -> bool {
        false
    }
    /// After a [`tick`](Self::tick) that returned true: the part of the
    /// content that changed, when it is not all of it (on the screen;
    /// `area` is the content area). A blinking caret is a few pixels, not
    /// a window.
    fn changed(&mut self, _area: Rect) -> Option<Rect> {
        None
    }
    /// Does the app want a call to [`frame`](Self::frame) on every frame?
    fn animating(&self) -> bool {
        false
    }
    /// A frame while [`animating`](Self::animating); true to redraw.
    fn frame(&mut self) -> bool {
        false
    }
    /// A short name, to find an open window of the same kind.
    fn kind(&self) -> &'static str;
    /// Mouse wheel over the content.
    fn scroll(&mut self, _lines: i32) -> bool {
        false
    }
    /// Horizontal wheel over the content (positive: right).
    fn hscroll(&mut self, _cols: i32) -> bool {
        false
    }
    /// Can the window be made bigger than [`size`](Self::size)?
    fn resizable(&self) -> bool {
        false
    }
    /// Width of a sidebar drawn as a card of its own at the left of the
    /// content area (0: none). The app still draws into the whole area;
    /// its main content starts at `sidebar() + GAP`.
    fn sidebar(&self) -> i32 {
        0
    }
    /// The window is closing (save what needs saving).
    fn close(&mut self) {}
    /// The menus of its title row, left to right. The desktop adds
    /// "Finestra" after them.
    fn menus(&self) -> Vec<Menu> {
        Vec::new()
    }
    /// Item `item` of menu `menu` was chosen, and it has no keys.
    fn command(&mut self, _menu: usize, _item: usize) -> Action {
        Action::None
    }
    /// The program whose window this is, if a program draws it (built-in
    /// apps are part of justOS).
    fn pid(&self) -> Option<u32> {
        None
    }
    /// False when the window should go (its program ended).
    fn alive(&self) -> bool {
        true
    }
    /// Asked after each [`drag`](Self::drag): files the user started to
    /// carry out of the window (absolute paths), if any. The desktop then
    /// carries them until the button goes up.
    fn drag_files(&mut self) -> Option<alloc::vec::Vec<String>> {
        None
    }
    /// Files are carried over the content (`None`: they left); the app may
    /// light up the place they would land. True to redraw.
    fn drop_over(&mut self, _at: Option<(i32, i32)>, _paths: &[String], _area: Rect) -> bool {
        false
    }
    /// Files were let go over the content. `None`: the app does not take
    /// them (the desktop says so); otherwise what to do next.
    fn drop_files(&mut self, _paths: &[String], _x: i32, _y: i32, _area: Rect) -> Option<Action> {
        None
    }
    /// Files changed somewhere (a drop moved or copied some): show them again.
    fn refresh(&mut self) {}
    /// Something going on that the dock shows (music playing, a timer
    /// running), asked about ten times a second; None most of the time.
    fn activity(&self) -> Option<Live> {
        None
    }
    /// The bar's player controls the song (only an app that shows
    /// [`Live::Music`]); true if it did something.
    fn media(&mut self, _m: Media) -> bool {
        false
    }
    /// A number for the window that no other window has, for
    /// [`parent`](Self::parent) to name it (0: none).
    fn ident(&self) -> u64 {
        0
    }
    /// The [`ident`](Self::ident) of the window this one belongs to (a
    /// dialog's window), or 0. It opens over that window, stays above it,
    /// and is minimised and brought back with it.
    fn parent(&self) -> u64 {
        0
    }
    /// Where the window is to go over the one it belongs to
    /// ([`parent`](Self::parent)): its top left corner from that one's.
    /// Asked for before it opens (None: in the middle) and while it is
    /// open; each is told once.
    fn take_place(&mut self) -> Option<(i32, i32)> {
        None
    }
    /// A window that floats over all the others and never takes the focus
    /// (the keyboard on the screen): a click on it leaves the keys going
    /// to the window in front, and it is on every desktop.
    fn floating(&self) -> bool {
        false
    }
    /// The program draws a title row of its own at the top of its content,
    /// with its own window buttons at the right (Microsoft Office's
    /// windows): the frame has no title row then, and its button pill
    /// sits over the top right of the content, over the program's buttons.
    fn own_title(&self) -> bool {
        false
    }
    /// The colour of that title row (opaque), when it is known: the frame
    /// and the button pill take it, light or dark, whatever the theme.
    fn title_colour(&self) -> Option<u32> {
        None
    }
    /// And its height (0: not known).
    fn title_height(&self) -> i32 {
        0
    }
    /// After a press on the content: the program asked for the window to
    /// be moved with the pointer (a press on its own title row). Asked
    /// once: true starts the move.
    fn take_move(&mut self) -> bool {
        false
    }
    /// The program asked for its window to be minimised (true) or shown
    /// again (false). Asked once.
    fn take_minimize(&mut self) -> Option<bool> {
        None
    }
    /// The window, minimised, was brought back.
    fn restored(&mut self) {}
    /// The program gave its window's content another size by itself: asked
    /// once.
    fn take_grown(&mut self) -> Option<(i32, i32)> {
        None
    }
    /// The program wants its content this size now (once). Only a
    /// program's window that opened minimised, as small as its caption.
    fn take_resize(&mut self) -> Option<(i32, i32)> {
        None
    }
}

/// A window: its frame on the screen (title row included), its content and
/// where it is.
pub struct Window {
    pub id: u32,
    pub app: Box<dyn App>,
    pub rect: Rect,
    pub minimized: bool,
    /// Normal, maximised (the bar stays) or full screen (the bar hides).
    pub mode: Mode,
    /// Snapped to half the screen: the frame it had before.
    pub snapped: Option<Rect>,
    /// The virtual desktop it is on.
    pub space: usize,
    /// The window button under the pointer.
    pub hover: Option<usize>,
    /// The title last drawn (a program may change it at any time).
    pub drawn_title: String,
    /// The menu title under the pointer, and the one open.
    pub menu_hot: Option<usize>,
    pub menu_open: Option<usize>,
    /// Whether the frame was last fitted to a program that draws its own
    /// title row ([`Window::fit_title`]).
    pub own: bool,
    /// The colour of the program's title row the frame was last painted
    /// with ([`App::title_colour`]): when it changes, all the frame is
    /// painted again, not only the content.
    pub frame_colour: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Title,
    /// Menu `i` of the title row ("Finestra" the last).
    Menu(usize),
    Minimize,
    /// The full-screen button.
    Full,
    Close,
    /// One of the eight resize handles.
    Edge(Handle),
    Body(i32, i32),
}

/// A rectangle for the shell's geometry.
pub fn to_r(r: Rect) -> R {
    R::new(r.x, r.y, r.w, r.h)
}

pub fn from_r(r: R) -> Rect {
    Rect::new(r.x, r.y, r.w, r.h)
}

/// The two panes of a window with a sidebar: big corners outside, small
/// ones where they meet (`left`: the sidebar), small ones at the top under
/// the title.
pub fn pane(c: &mut Canvas, r: Rect, left: bool, right: bool) {
    let (o, t, j) = (PANE_RAD, PANE_TOP, PANE_JOIN);
    let radii = match (left, right) {
        (true, false) => [t, j, j, o],
        (false, true) => [j, t, o, j],
        _ => [t, t, o, o],
    };
    c.fill_round_corners(r, radii, if left && !right { th(SIDE_FILL, 0x0500_0000) } else { th(PANE_FILL, 0x73FF_FFFF) });
}

impl Window {
    pub fn new(id: u32, app: Box<dyn App>, x: i32, y: i32) -> Window {
        let (w, h) = app.size();
        let (w, h) = Window::outer_size(w, h);
        Window {
            id,
            app,
            rect: Rect::new(x, y, w, h),
            minimized: false,
            mode: Mode::Normal,
            snapped: None,
            space: 0,
            hover: None,
            drawn_title: String::new(),
            menu_hot: None,
            menu_open: None,
            own: false,
            frame_colour: None,
        }
    }

    /// A program that starts or stops drawing its own title row (Wine says
    /// which program a window is after it is open): the frame grows or
    /// shrinks by the row so that the content keeps its size. Says whether
    /// it changed.
    pub fn fit_title(&mut self) -> bool {
        let own = self.app.own_title();
        if own == self.own {
            return false;
        }
        self.own = own;
        if self.mode.free() {
            let d = TITLE_H - GAP;
            self.rect.h += if own { -d } else { d };
        }
        true
    }

    /// Whether the colour of the program's own title row changed since the
    /// frame was painted with it (Word's first frame is all black, the
    /// next ones light): the frame round the content is of that colour,
    /// and a repaint of the content alone would leave the old one there.
    pub fn fit_colour(&mut self) -> bool {
        let c = if self.app.own_title() { self.app.title_colour() } else { None };
        if c == self.frame_colour {
            return false;
        }
        self.frame_colour = c;
        true
    }

    /// Is it on desktop `space` and not minimised?
    pub fn shown(&self, space: usize) -> bool {
        !self.minimized && (self.space == space || self.app.floating())
    }

    /// The frame around a content area of `w` x `h`.
    pub fn outer_size(w: i32, h: i32) -> (i32, i32) {
        (w + 2 * GAP, h + TITLE_H + GAP)
    }

    /// Full screen (the bar hides over it).
    pub fn full(&self) -> bool {
        self.mode.is_full()
    }

    /// Maximised or full screen: it does not move or resize by hand.
    pub fn zoomed(&self) -> bool {
        !self.mode.free()
    }

    /// The height of the title row: none but the frame's edge for a
    /// program that draws its own ([`App::own_title`]).
    /// Light (true) or dark (false) by the program's own title row, for a
    /// program that draws one and whose colour is known; None: the theme.
    fn tone(&self) -> Option<bool> {
        let c = self.app.title_colour()?;
        let (r, g, b) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
        Some(r * 299 + g * 587 + b * 114 > 140_000)
    }

    pub fn top(&self) -> i32 {
        if self.app.own_title() {
            GAP
        } else {
            TITLE_H
        }
    }

    pub fn title_rect(&self) -> Rect {
        Rect::new(self.rect.x, self.rect.y, self.rect.w, self.top())
    }

    pub fn body(&self) -> Rect {
        let top = self.top();
        Rect::new(self.rect.x + GAP, self.rect.y + top, self.rect.w - 2 * GAP, self.rect.h - top - GAP)
    }

    /// The pill of window buttons at the right of the title row.
    /// A floating panel (the keyboard on the screen, the emoji) has only
    /// the close button: it is never minimised or made full screen.
    pub fn controls(&self) -> Rect {
        let n = if self.app.floating() { 1 } else { 3 };
        if self.app.own_title() {
            // A smaller pill, in the middle of the program's title row,
            // over its own buttons at the right.
            let w = n * OWN_BTN + (n - 1) * OWN_GAP + 2 * OWN_PAD_X;
            let h = OWN_BTN + 2 * OWN_PAD_Y;
            let b = self.body();
            let row = match self.app.title_height() {
                0 => OWN_ROW,
                h => h,
            };
            return Rect::new(b.right() - w - 6, b.y + (row - h) / 2, w, h);
        }
        let w = n * CTL_BTN + (n - 1) * CTL_GAP + 2 * CTL_PAD_X;
        let h = CTL_BTN + 2 * CTL_PAD_Y;
        Rect::new(self.rect.right() - GAP - w, self.rect.y + (TITLE_H - h) / 2, w, h)
    }

    /// The titles of the menus: the app's, then "Finestra" (none for a
    /// floating panel, which is a tool, not a window to arrange).
    pub fn menu_titles(&self) -> Vec<&'static str> {
        if self.app.floating() || self.app.own_title() {
            return Vec::new();
        }
        let mut v: Vec<&'static str> = self.app.menus().iter().map(|m| m.title).collect();
        v.push("Finestra");
        v
    }

    /// Where the menu titles are: after the title (in a split window, at
    /// the start of the content's panel), as many as fit before the
    /// window buttons.
    pub fn menu_rects(&self) -> Vec<Rect> {
        let t = self.title_rect();
        let pill = self.controls();
        let side = self.app.sidebar().min(self.body().w / 2);
        let x0 = if side > 0 && !self.full() {
            self.split_panels(side).1.x + 12
        } else {
            let title = text::width(Font::Strong15, &self.app.title());
            t.x + 22 + title.min(t.w / 3) + 18
        };
        let h = 30;
        let y = t.y + (TITLE_H - h) / 2;
        let mut x = x0;
        let mut out = Vec::new();
        for name in self.menu_titles() {
            let w = text::width(MENU_FONT, name) + 24;
            if x + w > pill.x - 10 {
                break;
            }
            out.push(Rect::new(x, y, w, h));
            x += w + 2;
        }
        out
    }

    /// Minimise, full screen, close.
    pub fn buttons(&self) -> [Rect; 3] {
        let p = self.controls();
        let b = |i: i32| match self.app.own_title() {
            true => Rect::new(p.x + OWN_PAD_X + i * (OWN_BTN + OWN_GAP), p.y + OWN_PAD_Y, OWN_BTN, OWN_BTN),
            false => Rect::new(p.x + CTL_PAD_X + i * (CTL_BTN + CTL_GAP), p.y + CTL_PAD_Y, CTL_BTN, CTL_BTN),
        };
        if self.app.floating() {
            // Only the close button; the other two are nowhere.
            let none = Rect::new(p.x, p.y, 0, 0);
            return [none, none, b(0)];
        }
        [b(0), b(1), b(2)]
    }

    /// What it covers on the screen, its shadow included.
    pub fn bounds(&self) -> Rect {
        if self.full() {
            self.rect
        } else {
            shadow_area(self.rect)
        }
    }

    /// The resize handle under (`x`, `y`): only for a window that can be
    /// resized and is neither maximised nor full screen.
    pub fn handle_at(&self, x: i32, y: i32) -> Option<Handle> {
        if !self.app.resizable() || self.zoomed() {
            return None;
        }
        handle_at(to_r(self.rect), x, y)
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        if let Some(h) = self.handle_at(x, y) {
            return Some(Hit::Edge(h));
        }
        let [min, full, close] = self.buttons();
        if close.contains(x, y) {
            return Some(Hit::Close);
        } else if full.contains(x, y) {
            return Some(Hit::Full);
        } else if min.contains(x, y) {
            return Some(Hit::Minimize);
        } else if let Some(i) = self.menu_rects().iter().position(|r| r.contains(x, y)) {
            return Some(Hit::Menu(i));
        } else if self.title_rect().contains(x, y) {
            return Some(Hit::Title);
        }
        let b = self.body();
        if self.rect.contains(x, y) {
            Some(Hit::Body((x - b.x).clamp(0, (b.w - 1).max(0)), (y - b.y).clamp(0, (b.h - 1).max(0))))
        } else {
            None
        }
    }

    /// The two panels of a split window with a sidebar `side` units wide:
    /// the sidebar's (with the title) and the content's (with the buttons),
    /// a pane's gap apart.
    pub fn split_panels(&self, side: i32) -> (Rect, Rect) {
        let (f, b) = (self.rect, self.body());
        let x = b.x + side + GAP;
        (Rect::new(f.x, f.y, b.x + side - f.x, f.h), Rect::new(x, f.y, f.right() - x, f.h))
    }

    pub fn draw(&mut self, c: &mut Canvas, blur: &Canvas, focused: bool, clip: Rect) {
        // Inside a window the theme chosen applies (the dock stays dark).
        let was = justkit::color::themed(true);
        self.draw_themed(c, blur, focused, clip);
        justkit::color::themed(was);
    }

    fn draw_themed(&mut self, c: &mut Canvas, blur: &Canvas, focused: bool, clip: Rect) {
        let body = self.body();
        let full = self.full();
        let frame = self.rect;
        let rad = if full { 0 } else { FRAME_RAD };
        let side = self.app.sidebar().min(body.w / 2);
        let split = (side > 0 && !full).then(|| self.split_panels(side));
        let own = self.app.own_title();
        self.note_title(c, clip);
        if clip.overlaps(&self.bounds()) {
            // Dark glass: the blurred wallpaper under the tint, a white
            // line inside the edge and a lighter one along the top; for a
            // split window, two panels of it.
            if let Some((sp, mp)) = split {
                for r in [sp, mp] {
                    c.shadow(r, FRAME_RAD, 40, if focused { 120 } else { 80 });
                    c.shadow(r, FRAME_RAD, 8, if focused { 70 } else { 45 });
                }
                let tints = if focused {
                    (glass(SIDE_TINT), glass(MAIN_TINT))
                } else {
                    (glass(SIDE_TINT_IDLE), glass(MAIN_TINT_IDLE))
                };
                for (r, rads, tint) in [(sp, SIDE_RADS, tints.0), (mp, MAIN_RADS, tints.1)] {
                    c.blit_round_corners(blur, r, rads, tint);
                    c.stroke_round_corners(r, rads, 1, th(FRAME_EDGE, 0x2400_0000));
                    c.sheen_round_corners(r, rads, 1, th(FRAME_SHEEN, 0x80FF_FFFF));
                }
            } else {
                if !full {
                    c.shadow(frame, rad, 40, if focused { 140 } else { 90 });
                    c.shadow(frame, rad, 8, if focused { 80 } else { 50 });
                }
                // A program with its own title row: the frame is of its
                // colour, so that the row seems to reach the edge.
                let tone = self.tone();
                match self.app.title_colour().filter(|_| own) {
                    Some(col) => c.fill_round(frame, rad, col),
                    None => c.blit_round(blur, frame, rad, glass(if focused { FRAME_TINT } else { FRAME_TINT_IDLE })),
                }
                if !full {
                    c.stroke_round(frame, rad, 1, pick(tone, FRAME_EDGE, 0x2400_0000));
                    c.sheen_round(frame, rad, 1, pick(tone, FRAME_SHEEN, 0x80FF_FFFF));
                }
            }
        }
        if clip.overlaps(&self.bounds()) && !own {
            let t = self.title_rect();
            let (lh, _) = text::metrics(Font::Strong15);
            let pill = self.controls();
            let title = self.app.title();
            let mut room = split.map_or(pill.x, |(sp, _)| sp.right()) - t.x - 40;
            // The menus follow a long title at a third of the row
            // ([`menu_rects`](Self::menu_rects)): it ends before them.
            if split.is_none() && !self.menu_rects().is_empty() {
                room = room.min(t.w / 3);
            }
            let name = text::fit(Font::Strong15, &title, room);
            let fg = if focused { th(TITLE_INK, 0xFF1D_1D1F) } else { th(TITLE_INK_DIM.0, TITLE_INK_DIM.1) };
            text::draw(c, Font::Strong15, t.x + 22, t.y + (TITLE_H - lh) / 2, &name, fg);
            // The menus: plain words, a soft pill under the pointer, a
            // lighter one while open.
            let titles = self.menu_titles();
            for (i, r) in self.menu_rects().into_iter().enumerate() {
                let open = self.menu_open == Some(i);
                if open {
                    c.fill_round(r, r.h / 2, th(0x2EFF_FFFF, 0x1A00_0000));
                } else if self.menu_hot == Some(i) {
                    c.fill_round(r, r.h / 2, th(0x17FF_FFFF, 0x0F00_0000));
                }
                let (mh, _) = text::metrics(MENU_FONT);
                let ink =
                    if open || self.menu_hot == Some(i) || focused { th(TITLE_INK, 0xFF1D_1D1F) } else { th(TITLE_INK_DIM.0, TITLE_INK_DIM.1) };
                let ink = if open || self.menu_hot == Some(i) { ink } else { gfx_fade(ink, 80) };
                text::draw_centered(c, MENU_FONT, r.x + r.w / 2, r.y + (r.h - mh) / 2, titles[i], ink);
            }
            if !own {
                self.draw_controls(c, focused);
            }
        }
        if clip.overlaps(&body) {
            if split.is_some() {
                // The panels are the panes.
            } else if side > 0 {
                let sb = Rect::new(body.x, body.y, side, body.h);
                let main = Rect::new(body.x + side + GAP, body.y, body.w - side - GAP, body.h);
                pane(c, sb, true, false);
                pane(c, main, false, true);
            } else if full {
                c.fill(body, th(PANE_FILL, 0x73FF_FFFF));
            } else if own && self.app.title_colour().is_some() {
                // The frame is of the program's title colour already: a
                // pane under the content would show at its corners, which
                // are rounder than the pane's top ones, as a grey arc.
            } else {
                pane(c, body, true, true);
            }
            let saved = c.clip();
            c.set_clip(saved.intersect(&body));
            crate::gui::ui::drawing_window(Some(focused));
            if side == 0 && !full {
                // The content keeps the pane's rounded corners, even a
                // picture that fills it to the edge (a Windows or Linux
                // program's window).
                let top = if own { PANE_RAD } else { PANE_TOP };
                let rads = [top, top, PANE_RAD, PANE_RAD];
                c.with_round_corners(body, rads, |c| self.app.draw(c, body, blur, focused));
            } else {
                self.app.draw(c, body, blur, focused);
            }
            crate::gui::ui::drawing_window(None);
            c.set_clip(saved);
        }
        // Over the content, for a program with a title row of its own.
        if own && clip.overlaps(&self.controls()) {
            self.draw_controls(c, focused);
        }
    }

    /// The title counts as drawn only when all of the title bar (on the
    /// screen) was: a repaint of a small part (the pointer passing over it)
    /// would otherwise put only a piece of a new title on the screen, and
    /// never repaint the bar for the rest.
    fn note_title(&mut self, c: &Canvas, clip: Rect) {
        let shown = self.title_rect().intersect(&c.bounds());
        // A program with a title row of its own has none of the frame's to
        // keep in step with the title.
        if self.app.own_title() || clip.overlaps(&self.bounds()) && clip.intersect(&shown) == shown {
            self.drawn_title = self.app.title();
        }
    }

    /// Whether the window hides all that is under `area`: inside its frame,
    /// or one of its panels, away from the round corners and the shadow.
    pub fn hides(&self, c: &Canvas, area: Rect) -> bool {
        let side = self.app.sidebar().min(self.body().w / 2);
        if side > 0 && !self.full() {
            let (sp, mp) = self.split_panels(side);
            return c.covers_round_corners(sp, SIDE_RADS, area) || c.covers_round_corners(mp, MAIN_RADS, area);
        }
        if self.app.own_title() && self.app.title_colour().is_some_and(|c| c >> 24 != 0xFF) {
            return false;
        }
        let rad = if self.full() { 0 } else { FRAME_RAD };
        c.covers_round_corners(self.rect, [rad; 4], area)
    }

    /// Instead of [`draw`](Self::draw), when other windows hide all of it
    /// inside `clip`: nothing is painted, but a program still hears its
    /// size, its focus, and that its last picture was taken (it may be
    /// waiting for that to make the next).
    pub fn draw_hidden(&mut self, c: &mut Canvas, blur: &Canvas, focused: bool, clip: Rect) {
        self.note_title(c, clip);
        let body = self.body();
        if self.app.ident() != 0 && clip.overlaps(&body) {
            let saved = c.clip();
            c.set_clip(Rect::EMPTY);
            self.app.draw(c, body, blur, focused);
            c.set_clip(saved);
        }
    }

    /// The pill of window buttons.
    fn draw_controls(&self, c: &mut Canvas, focused: bool) {
        let full = self.full();
        let pill = self.controls();
        let full_icon = if full { "win-unmax" } else { "win-max" };
        let tone = self.tone();
        let th = |d: u32, l: u32| pick(tone, d, l);
        // Over a program's own title row the pill is made of that row's
        // colour: a little lighter on a dark row, a little darker on a
        // light one, its buttons a step more.
        let own = self.app.own_title();
        let row = self.app.title_colour();
        let shade = |dark: u32, light: u32| match (row, tone) {
            (Some(c), Some(true)) => mix(c, 0xFF00_0000, light),
            (Some(c), _) => mix(c, 0xFFFF_FFFF, dark),
            (None, _) => th(0xFF2C_2C30, 0xFFE6_E6EA),
        };
        if own {
            c.fill_round(pill, pill.h / 2, shade(9, 5));
            c.stroke_round(pill, pill.h / 2, 1, shade(18, 12));
        } else {
            c.fill_round(pill, pill.h / 2, th(CTL_PILL, 0x0F00_0000));
            c.stroke_round(pill, pill.h / 2, 1, th(CTL_PILL_EDGE, 0x1400_0000));
        }
        for (i, (b, icon)) in self.buttons().iter().zip(["chev-d", full_icon, "x"]).enumerate() {
            if b.w == 0 {
                continue;
            }
            let hot = self.hover == Some(i);
            let (fill, edge, ink) = match (i == 2, hot) {
                (false, true) if own => (shade(28, 16), 0, th(0xFFFF_FFFF, 0xFF1D_1D1F)),
                (false, false) if own => (
                    shade(17, 9),
                    0,
                    if focused { th(0xFFE6_E6E8, 0xFF3A_3A3C) } else { th(0xFF8A_8A8E, 0xFF9A_9A9E) },
                ),
                (true, _) if own => (if hot { CTL_CLOSE_HOT } else { CTL_CLOSE }, 0, ui::WHITE),
                (true, true) => (CTL_CLOSE_HOT, 0x33FF_FFFF, ui::WHITE),
                (true, false) => (CTL_CLOSE, 0x33FF_FFFF, ui::WHITE),
                (_, true) => (th(CTL_FILL_HOT, 0xF5E6_E6EA), th(0x33FF_FFFF, 0x2600_0000), th(0xFFFF_FFFF, 0xFF1D_1D1F)),
                (_, false) => (
                    th(CTL_FILL, 0xEBFF_FFFF),
                    th(CTL_EDGE, 0x1A00_0000),
                    if focused { th(0xFFE4_E4E7, 0xFF3A_3A3C) } else { 0xFF88_8888 },
                ),
            };
            let (cx, cy, r) = (b.x + b.w / 2, b.y + b.h / 2, b.w / 2);
            if fill != 0 {
                c.fill_circle(cx, cy, r, fill);
            }
            if edge != 0 {
                c.stroke_round(*b, r, 1, edge);
            }
            // Thicker than the other symbols (3 of 24): they read at a
            // glance on the small buttons.
            let size = if self.app.own_title() { 13 } else { 15 };
            super::icons::draw_stroke(c, icon, size, cx - size / 2, cy - size / 2, 300, ink);
        }
    }

    /// The window drawn on its own (for the animations): the picture and
    /// where it goes on the screen. `shown` is the screen as it is with all
    /// of the window on it, when there is one: what of it nothing shows
    /// through is copied from there, and only the edges are drawn.
    pub fn snapshot(&mut self, blur: &Canvas, focused: bool, shown: Option<&Canvas>) -> (Canvas, Rect) {
        let b = self.bounds();
        let local_blur = blur.crop(b);
        let mut layer = Canvas::new_layer_at(b.w, b.h, blur.scale());
        let saved = self.rect;
        self.rect = self.rect.offset(-b.x, -b.y);
        let all = layer.bounds();
        // A program is told of each drawing: it gets one, of all of it.
        let copied = shown.filter(|_| self.app.ident() == 0).map(|s| (s, self.solid()));
        match copied {
            Some((s, solid)) if solid.iter().all(|r| self.hides(&layer, *r) && s.bounds().intersect(&r.offset(b.x, b.y)) == r.offset(b.x, b.y)) => {
                let (top, bottom) = (solid[0].y, solid[0].bottom());
                let mut edges = vec![Rect::new(0, 0, all.w, top), Rect::new(0, bottom, all.w, all.h - bottom)];
                let mut x = 0;
                for r in &solid {
                    layer.blit_opaque(s, r.x + b.x, r.y + b.y, *r);
                    edges.push(Rect::new(x, top, r.x - x, bottom - top));
                    x = r.right();
                }
                edges.push(Rect::new(x, top, all.w - x, bottom - top));
                for e in edges.into_iter().filter(|e| !e.is_empty()) {
                    layer.set_clip(e);
                    self.draw(&mut layer, &local_blur, focused, e);
                }
                layer.reset_clip();
            }
            _ => self.draw(&mut layer, &local_blur, focused, all),
        }
        self.rect = saved;
        (layer, b)
    }

    /// The parts of the frame between its round corners, left to right: the
    /// whole width of it, or of each of its two panels.
    fn solid(&self) -> Vec<Rect> {
        let side = self.app.sidebar().min(self.body().w / 2);
        let between = |r: Rect| Rect::new(r.x, r.y + FRAME_RAD, r.w, r.h - 2 * FRAME_RAD);
        if side > 0 && !self.full() {
            let (sp, mp) = self.split_panels(side);
            return vec![between(sp), between(mp)];
        }
        vec![between(self.rect)]
    }

    /// The smallest frame: 460 x 320 for a window that can be resized (or
    /// its own size, if smaller), its size for one that cannot.
    pub fn min_size(&self) -> (i32, i32) {
        let (w, mut h) = Window::outer_size(self.app.size().0, self.app.size().1);
        if self.own {
            h -= TITLE_H - GAP;
        }
        if self.app.resizable() {
            (MIN_W.min(w), MIN_H.min(h))
        } else {
            (w, h)
        }
    }
}

/// `dark` or `light` as `tone` says (Some(true): light), else as the theme.
#[inline]
/// `c` moved `pct` hundredths of the way to `to` (opaque).
fn mix(c: u32, to: u32, pct: u32) -> u32 {
    let ch = |s: u32| {
        let (a, b) = ((c >> s) & 0xFF, (to >> s) & 0xFF);
        ((a * (100 - pct) + b * pct) / 100) << s
    };
    0xFF00_0000 | ch(16) | ch(8) | ch(0)
}

fn pick(tone: Option<bool>, dark: u32, light: u32) -> u32 {
    match tone {
        Some(true) => light,
        Some(false) => dark,
        None => th(dark, light),
    }
}

/// `dark` in the dark theme, `light` in the light one.
#[inline]
fn th(dark: u32, light: u32) -> u32 {
    if justkit::color::light() {
        light
    } else {
        dark
    }
}

/// A window's glass (dark, light) in the theme in use: opaque with high contrast, so nothing of
/// the wallpaper shows through behind the text.
#[inline]
fn glass(tint: (u32, u32)) -> u32 {
    let t = th(tint.0, tint.1);
    if super::ui::contrast() {
        t | 0xFF00_0000
    } else {
        t
    }
}

/// The font of the menu titles.
const MENU_FONT: Font = Font::Body;

/// `c` at `pct` percent of its opacity.
fn gfx_fade(c: u32, pct: u32) -> u32 {
    ((c >> 24) * pct / 100) << 24 | (c & 0x00FF_FFFF)
}

/// What a framed window's shadow reaches.
pub fn shadow_area(r: Rect) -> Rect {
    r.grow(42).offset(0, 14)
}
