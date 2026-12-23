//! A window of the compositor as a window of the desktop: the desktop draws
//! its frame (title, buttons, glass) like every other window's, and the
//! content is the last frame the compositor presented. Pointer, keys, size
//! and focus go back to the compositor as bridge events.

use super::Bridge;
use crate::dev::input::KeyEvent;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::wm::{Action, App};
use crate::sync::{IrqLock, Mutex};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use justdk::syscall::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
use justdk::wlbridge::{self as wb, Event};

/// A window's state, shared by the desktop and the bridge.
pub struct Win {
    pub title: String,
    /// The content size the compositor drew (units).
    pub size: (i32, i32),
    pub resizable: bool,
    /// The last frame.
    pub frame: Canvas,
    /// Changes with each new frame.
    pub generation: u64,
    /// The size the desktop shows it at, and whether it has the focus.
    pub area: (i32, i32),
    pub focused: bool,
    /// The compositor closed it, or ended.
    pub ended: bool,
    /// Its handle (also its [`App::ident`]), and its parent's (0: none).
    pub handle: u64,
    pub parent: u64,
    /// Where it is to go over its parent ([`App::take_place`]).
    pub place: Option<(i32, i32)>,
    /// The process that made it (0: not known).
    pub pid: u32,
    /// It draws a title row of its own ([`App::own_title`]).
    pub own_title: bool,
    /// The client asked for a move ([`App::take_move`]).
    pub move_asked: bool,
    /// The client asked for it to be minimised, or shown again
    /// ([`App::take_minimize`]).
    pub minimize_asked: Option<bool>,
    /// Minimised while its frame was a small iconic caption (a Windows
    /// program started minimised): the window is that small on the
    /// desktop, and the first bigger frame, once it is restored, sizes it
    /// ([`App::take_resize`]).
    pub refit: bool,
    pub resize_to: Option<(i32, i32)>,
    /// The size the program gave it by itself ([`App::take_grown`]).
    pub grown: Option<(i32, i32)>,
    /// The see-through margins round the frame (left, top, right, bottom;
    /// units), of a program that draws its own title: [`margins`].
    pub inset: (i32, i32, i32, i32),
    /// How it holds the pointer (`wb::POINTER_*`): [`App::pointer_mode`].
    pub constraint: u64,
    /// The margins of the last frames, and in how many frames in a row
    /// they were the same: they become [`inset`](Self::inset) at
    /// [`MARGIN_FRAMES`].
    pub inset_seen: ((i32, i32, i32, i32), u32),
}

/// Frames in a row with the same margins before the desktop takes them.
pub const MARGIN_FRAMES: u32 = 3;

/// The see-through margins of a frame (left, top, right, bottom; units).
/// A Windows program that draws its own frame (Acrobat) keeps a band round
/// itself where Windows has its invisible resize borders, with nothing or
/// only a faint shadow in it; the desktop leaves it out and gives the
/// program that much more room, so that what it draws fills the window.
pub fn margins(frame: &Canvas) -> (i32, i32, i32, i32) {
    const MOST: i32 = 32;
    let k = frame.scale().max(1);
    let (w, h) = (frame.pixel_width() / k, frame.pixel_height() / k);
    if w < 4 * MOST || h < 4 * MOST {
        return (0, 0, 0, 0);
    }
    let clear = |x: i32, y: i32| frame.get(x, y) >> 24 < 0x80;
    // Nothing drawn yet.
    if clear(w / 2, h / 2) {
        return (0, 0, 0, 0);
    }
    let n = 16;
    let column = |x: i32| (0..n).all(|i| clear(x, h / 4 + h / 2 * i / n));
    let row = |y: i32| (0..n).all(|i| clear(w / 4 + w / 2 * i / n, y));
    let left = (0..MOST).take_while(|&x| column(x)).count() as i32;
    let right = (0..MOST).take_while(|&x| column(w - 1 - x)).count() as i32;
    let top = (0..MOST).take_while(|&y| row(y)).count() as i32;
    let bottom = (0..MOST).take_while(|&y| row(h - 1 - y)).count() as i32;
    (left, top, right, bottom)
}

/// The part of the frame the desktop shows (units).
fn inner(w: &Win) -> Rect {
    let k = w.frame.scale().max(1);
    let (fw, fh) = (w.frame.pixel_width() / k, w.frame.pixel_height() / k);
    let (l, t, r, b) = w.inset;
    Rect::new(l, t, (fw - l - r).max(0), (fh - t - b).max(0))
}

struct Opening {
    win: Arc<Mutex<Win>>,
    bridge: Weak<Bridge>,
    icon: String,
}

/// Windows opened since the desktop last looked.
static NEW: IrqLock<Vec<Opening>> = IrqLock::new(Vec::new());

/// Asks the desktop to show a window.
pub fn open(win: Arc<Mutex<Win>>, bridge: Weak<Bridge>, icon: String) {
    NEW.lock().push(Opening { win, bridge, icon });
    crate::dev::input::wake_gui_soon();
}

/// New windows for the desktop to open.
pub fn take_new() -> Vec<Box<dyn App>> {
    let list = core::mem::take(&mut *NEW.lock());
    list.into_iter()
        .map(|o| {
            let kind = crate::gui::window::intern(&o.icon);
            Box::new(WlWindow { kind, icon: o.icon, win: o.win, bridge: o.bridge, seen: u64::MAX, inside: false, button: 0 })
                as Box<dyn App>
        })
        .collect()
}

/// The modifiers held now, as `MOD_*` bits.
fn held() -> u64 {
    let (ctrl, alt, shift) = crate::dev::input::mods();
    (if ctrl { MOD_CTRL } else { 0 }) | (if alt { MOD_ALT } else { 0 }) | (if shift { MOD_SHIFT } else { 0 })
}

/// How long a program has to end by itself once its last window is closed.
const CLOSE_GRACE_MS: u64 = 8000;

struct WlWindow {
    kind: &'static str,
    icon: String,
    win: Arc<Mutex<Win>>,
    bridge: Weak<Bridge>,
    seen: u64,
    inside: bool,
    /// The button held since a press on the content.
    button: u64,
}

impl WlWindow {
    fn push(&self, kind: u64, a: u64, b: u64) {
        if let Some(bridge) = self.bridge.upgrade() {
            let handle = self.win.lock().handle;
            bridge.push(Event { handle, kind, a, b, c: 0 });
        }
    }

    fn motion(&self, x: i32, y: i32) {
        let (l, t, _, _) = self.win.lock().inset;
        let (x, y) = (x + l, y + t);
        self.push(wb::EV_MOTION, x as i64 as u64, y as i64 as u64);
    }
}

impl App for WlWindow {
    fn title(&self) -> String {
        self.win.lock().title.clone()
    }

    fn icon(&self) -> &str {
        &self.icon
    }

    fn kind(&self) -> &'static str {
        self.kind
    }

    fn size(&self) -> (i32, i32) {
        let w = self.win.lock();
        let (l, t, r, b) = w.inset;
        (w.size.0 - l - r, w.size.1 - t - b)
    }

    fn resizable(&self) -> bool {
        self.win.lock().resizable
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, focused: bool) {
        let mut evs = Vec::new();
        {
            let mut w = self.win.lock();
            // The size asked of the program: the area, with its margins.
            let (l, t, r, b) = w.inset;
            let want = (area.w + l + r, area.h + t + b);
            if w.area != want {
                w.area = want;
                evs.push((wb::EV_RESIZE, want.0.max(0) as u64, want.1.max(0) as u64));
            }
            if w.focused != focused {
                w.focused = focused;
                evs.push((wb::EV_FOCUS, focused as u64, held()));
            }
            if self.seen != w.generation {
                self.seen = w.generation;
                evs.push((wb::EV_DRAWN, 0, 0));
            }
            let old = c.clip();
            c.set_clip(old.intersect(&area));
            let (l, t, _, _) = w.inset;
            c.draw_image(&w.frame, area.x - l, area.y - t, 255);
            if w.own_title {
                let part = inner(&w);
                hide_edge(c, &w.frame, part, area);
                cover_buttons(c, &w.frame, part, area);
            }
            c.set_clip(old);
        }
        for (k, a, b) in evs {
            self.push(k, a, b);
        }
    }

    fn press(&mut self, x: i32, y: i32, _double: bool, _area: Rect) -> Action {
        self.motion(x, y);
        self.button = wb::BTN_LEFT;
        self.push(wb::EV_BUTTON, wb::BTN_LEFT, 1);
        Action::None
    }

    fn drag(&mut self, x: i32, y: i32, _area: Rect) -> bool {
        self.motion(x, y);
        false
    }

    fn release(&mut self, _area: Rect) -> Action {
        // A move asked for after the button went up is too late.
        self.win.lock().move_asked = false;
        if self.button != 0 {
            self.push(wb::EV_BUTTON, self.button, 0);
            self.button = 0;
        }
        Action::None
    }

    fn pointer_mode(&self) -> u64 {
        self.win.lock().constraint
    }

    fn relative(&mut self, dx: i32, dy: i32) {
        self.push(wb::EV_RELATIVE, dx as i64 as u64, dy as i64 as u64);
    }

    fn hover(&mut self, at: Option<(i32, i32)>, _area: Rect) -> bool {
        match at {
            Some((x, y)) => {
                self.inside = true;
                self.motion(x, y);
            }
            None if self.inside => {
                self.inside = false;
                self.push(wb::EV_LEAVE, 0, 0);
            }
            None => {}
        }
        false
    }

    fn menu(&mut self, x: i32, y: i32, _area: Rect) -> Action {
        self.motion(x, y);
        self.push(wb::EV_BUTTON, wb::BTN_RIGHT, 1);
        self.push(wb::EV_BUTTON, wb::BTN_RIGHT, 0);
        Action::None
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        let code = crate::user::key_code(ev);
        if code as u32 != 0 {
            self.push(wb::EV_KEY, code, held());
        }
        Action::None
    }

    fn scroll(&mut self, lines: i32) -> bool {
        self.push(wb::EV_SCROLL, lines as i64 as u64, 0);
        false
    }

    fn hscroll(&mut self, cols: i32) -> bool {
        self.push(wb::EV_SCROLL, 0, cols as i64 as u64);
        false
    }

    fn animating(&self) -> bool {
        self.win.lock().generation != self.seen
    }

    fn frame(&mut self) -> bool {
        true
    }

    fn close(&mut self) {
        // The desktop also lets go this way of a window its program closed
        // by itself: that program goes on (an installer after its
        // "verifying" window, silent ones above all), and is not stopped.
        let (pid, ended) = {
            let w = self.win.lock();
            (w.pid, w.ended)
        };
        if ended {
            return;
        }
        self.push(wb::EV_CLOSE, 0, 0);
        // A program that stays on once the user closes its window (in the
        // tray, or stuck) is stopped when it has no other window left.
        if pid == 0 {
            return;
        }
        let (me, bridge) = (self.win.clone(), self.bridge.clone());
        crate::task::spawn("wl-close", move || {
            crate::task::sleep_ms(CLOSE_GRACE_MS);
            let others = bridge.upgrade().is_some_and(|b| {
                b.wins.lock().iter().any(|w| !Arc::ptr_eq(w, &me) && {
                    let s = w.lock();
                    s.pid == pid && !s.ended
                })
            });
            if !others && crate::user::alive(pid) {
                crate::info!("wayland", "process {pid} still running with no window: stopped");
                crate::user::kill(pid);
            }
        });
    }

    fn alive(&self) -> bool {
        !self.win.lock().ended && self.bridge.strong_count() > 0
    }

    fn ident(&self) -> u64 {
        self.win.lock().handle
    }

    fn own_title(&self) -> bool {
        self.win.lock().own_title
    }

    fn title_colour(&self) -> Option<u32> {
        let w = self.win.lock();
        let p = inner(&w);
        (w.own_title && p.w > 8 && p.h > 8).then(|| row_colour(&w.frame, p) | 0xFF00_0000)
    }

    fn title_height(&self) -> i32 {
        let w = self.win.lock();
        if w.own_title { title_row(&w.frame, inner(&w)) } else { 0 }
    }

    fn take_move(&mut self) -> bool {
        core::mem::take(&mut self.win.lock().move_asked)
    }

    fn take_minimize(&mut self) -> Option<bool> {
        self.win.lock().minimize_asked.take()
    }

    fn take_resize(&mut self) -> Option<(i32, i32)> {
        self.win.lock().resize_to.take()
    }

    fn take_grown(&mut self) -> Option<(i32, i32)> {
        let mut w = self.win.lock();
        let (cw, ch) = w.grown.take()?;
        // Its answer to the size the desktop has now comes again: a window
        // that stays as it is asks the program for that one.
        w.area = (0, 0);
        let (l, t, r, b) = w.inset;
        Some(((cw - l - r).max(1), (ch - t - b).max(1)))
    }

    fn take_place(&mut self) -> Option<(i32, i32)> {
        self.win.lock().place.take()
    }

    fn restored(&mut self) {
        self.push(wb::EV_RESTORE, 0, 0);
    }

    fn parent(&self) -> u64 {
        self.win.lock().parent
    }
}

/// The height of a program's own title row (units): down the right edge,
/// as far as the row's colour goes (Office's buttons reach the edge and
/// are of the row's colour until the pointer is on them; the desktop's
/// buttons cover them). 0: not known.
fn title_row(frame: &Canvas, part: Rect) -> i32 {
    if part.w < 200 || part.h < 80 {
        return 0;
    }
    let colour = row_colour(frame, part);
    let near = |c: u32| (0..3).all(|i| ((c >> (8 * i)) & 0xFF).abs_diff((colour >> (8 * i)) & 0xFF) <= 6);
    // Down the right edge (or just inside a frame of Wine's), or (where the program draws something dark
    // there, Acrobat's buttons on Wine's dark theme) just left of where
    // its buttons are: the longer run is the row.
    let run = |x: i32| match (0..8).find(|&y| near(frame.get(x, part.y + y))) {
        Some(top) => (top..72).take_while(|&y| near(frame.get(x, part.y + y))).count() as i32 + top,
        None => 0,
    };
    let rows = run(part.right() - 3).max(run(part.right() - 8)).max(run(part.right() - 160));
    // On a dark theme Office's tab row is of the title row's colour too:
    // past 48 units the two are one, and the title row is Office's usual.
    match rows {
        ..24 => 0,
        24..48 => rows,
        _ => 36,
    }
}

/// The program's own window buttons, at the top right of its title row,
/// covered with the row's colour: the desktop's buttons go over them.
/// Office's are 46 units across each (at the usual 96 dots per inch); the
/// cover is a little wider.
/// Windows programs that draw their own title (Office's dialogs) also draw
/// a one-pixel line around themselves; inside justOS's frame it would be a
/// second border, so it takes the colour just inside it.
fn hide_edge(c: &mut Canvas, frame: &Canvas, part: Rect, area: Rect) {
    let (w, h) = (part.w.min(area.w), part.h.min(area.h));
    if w < 48 || h < 48 {
        return;
    }
    let rgb = |x: i32, y: i32| frame.get(part.x + x, part.y + y) & 0xFF_FFFF;
    // Each side on its own, up to four lines deep (Wine's thick frame on
    // the dark theme, around Acrobat: two lines of one colour, two of
    // another): the lines of one colour all along, up to where the colour
    // changes, take the colour of what is just inside them.
    // `at(depth, i)`: the point `depth` lines in from the side, `i` along it.
    let n = 12;
    let mut side = |at: &dyn Fn(i32, i32) -> (i32, i32), len: i32| {
        let along = |k: i32| (0..=n).map(move |i| len * i / (n + 1) + len / (2 * (n + 1))).map(move |i| at(k, i));
        let colour = |k: i32| {
            let (x, y) = at(k, len / 2);
            rgb(x, y)
        };
        let even = |k: i32| along(k).all(|(x, y)| rgb(x, y) == colour(k));
        let mut depth = 0;
        for k in 1..=4 {
            if !even(k - 1) {
                break;
            }
            if colour(k - 1) != colour(k) {
                depth = k;
            }
        }
        if depth == 0 {
            return;
        }
        // In runs of one colour, not a point at a time.
        let mut i = 0;
        while i < len {
            let (x, y) = at(depth, i);
            let col = rgb(x, y);
            let mut j = i + 1;
            while j < len && {
                let (x, y) = at(depth, j);
                rgb(x, y) == col
            } {
                j += 1;
            }
            let (x0, y0) = at(0, i);
            let (x1, y1) = at(depth - 1, j - 1);
            let r = Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs() + 1, (y1 - y0).abs() + 1);
            c.fill(Rect::new(area.x + r.x, area.y + r.y, r.w, r.h), col | 0xFF00_0000);
            i = j;
        }
    };
    side(&|k, i| (i, k), w);
    side(&|k, i| (i, h - 1 - k), w);
    side(&|k, i| (k, i), h);
    side(&|k, i| (w - 1 - k, i), h);
}

fn cover_buttons(c: &mut Canvas, frame: &Canvas, part: Rect, area: Rect) {
    const W: i32 = 150;
    let shown = part.w.min(area.w);
    let h = title_row(frame, part);
    if shown < W + 40 || h == 0 {
        return;
    }
    let colour = row_colour(frame, part) | 0xFF00_0000;
    c.fill(Rect::new(area.x + shown - W, area.y, W, h), colour);
}

/// The colour of the program's own title row: the commonest along its
/// right half, a few units down (not the one at its corner, which a
/// program may draw dark, as Acrobat does on Wine's dark theme).
fn row_colour(frame: &Canvas, part: Rect) -> u32 {
    let y = part.y + 8.min(part.h - 1);
    let mut seen: Vec<(u32, u32)> = Vec::new();
    let mut x = part.x + part.w / 2;
    while x < part.right() - 1 {
        let c = frame.get(x, y) & 0xFF_FFFF;
        match seen.iter_mut().find(|(k, _)| *k == c) {
            Some((_, n)) => *n += 1,
            None => seen.push((c, 1)),
        }
        x += 3;
    }
    seen.iter().max_by_key(|(_, n)| *n).map_or(frame.get(part.right() - 3, part.y + 2) & 0xFF_FFFF, |(c, _)| *c)
}
