//! The graphical interface: boot splash, first-start setup and the desktop.
//!
//! When the loader gives the kernel a framebuffer of at least 800x600, the
//! console stops drawing on the screen (it keeps writing to the serial port
//! and the journal) and the screen belongs to this module:
//!
//! 1. [`boot_start`] shows the splash as soon as the screen is up and
//!    [`boot_progress`] moves its bar as the kernel starts its parts;
//! 2. [`start`] runs the interface thread: it loads icons and wallpapers from
//!    `sys:/system/gui`, then shows the installer when the system runs from
//!    an installation medium ([`installer`]), the setup on the first start
//!    (until it is done once) and the desktop after that.
//!
//! Drawing happens in a back buffer ([`gfx::Canvas`]); only the parts that
//! changed are copied to the framebuffer, and the pointer is drawn straight
//! on the framebuffer so that moving it redraws nothing.
//!
//! Everything is laid out in units. On a high-density screen (at least
//! 2560 x 1440, unless the user chose otherwise) a unit is two pixels: the
//! interface keeps its size and is drawn with twice the detail, text from
//! fonts rendered at twice the size ([`scale`]).
//!
//! With several monitors side by side the back buffer spans all of them
//! and [`monitors`] says where each one is; one of them is the primary
//! (the clock and the dock are there). They share one scale, chosen by
//! the size of one monitor.

pub mod gfx;
pub use justgfx::qoi;
pub mod text;

mod apps;
pub use apps::debinst;
mod cursor;
mod desktop;
pub mod dnd;
mod icons;
mod installer;
pub mod magnifier;
pub mod pace;
pub(crate) mod res;
pub mod settings;
mod setup;
pub use setup::{device_name as set_device_name, done as setup_done, skip as setup_skip};
mod splash;
mod textarea;
mod thumbs;
mod ui;
pub mod window;
pub mod wm;
mod zoom;

use crate::console::FbInfo;
use crate::sync::IrqLock;
use alloc::vec::Vec;
use gfx::{Canvas, Rect};

/// The framebuffer and the back buffer shown on it.
pub struct Display {
    fb: FbInfo,
    pub scene: Canvas,
    /// Screen pixels per unit, in thousandths: the scene's scale times
    /// 1000, or less at an in-between size (1250 for 125%), when the scene
    /// is shrunk onto the screen ([`zoom`]).
    zoom: i32,
    /// For an in-between size: the weights of each screen column and row.
    cols: Vec<zoom::Tap>,
    rows: Vec<zoom::Tap>,
}

/// Pixels per unit on the screen: 1, or 2 on a high-density screen.
static SCALE: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(1);
/// Screen pixels per unit, in thousandths (1500 at 150%): [`Display::zoom`].
static ZOOM: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(1000);

/// Screen pixels per unit, in thousandths: 1000 or 2000, or in between
/// (1250, 1500, 1750) when the interface is drawn at two pixels per unit
/// and shrunk onto the screen.
pub fn zoom() -> i32 {
    ZOOM.load(core::sync::atomic::Ordering::Relaxed)
}

/// Screen pixels (a tablet's or a touch screen's position) in units.
pub fn pixels_to_units(px: i32) -> i32 {
    (px as i64 * 1000 / zoom().max(1) as i64) as i32
}

/// The interface sizes the user can choose, in percent (0: automatic),
/// for a screen of `w` x `h` pixels: those that leave it at least 800 x 600
/// units.
pub fn scale_choices(w: usize, h: usize) -> Vec<u32> {
    let mut v = alloc::vec![0, 1];
    v.extend(SIZES.iter().copied().filter(|&p| scale_for(w, h, p).1 == p as i32 * 10));
    if scale_for(w, h, 2).0 == 2 {
        v.push(2);
    }
    v
}

/// The in-between sizes, in percent.
const SIZES: [u32; 3] = [125, 150, 175];

/// The monitors (their outputs and where they are on the screen, in units,
/// left to right) and which of them is the primary.
static MONITORS: IrqLock<(Vec<(u32, Rect)>, usize)> = IrqLock::new((Vec::new(), 0));
/// The primary monitor's left edge and width, in pixels: the fatal error
/// screen puts its message there, with no lock to take.
static PRIMARY_X: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);
static PRIMARY_W: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

/// The monitors, left to right: each one's output and where it is on the
/// screen, in units. One when there is one, or when they mirror.
pub fn monitors() -> Vec<(u32, Rect)> {
    MONITORS.lock().0.clone()
}

/// Which of [`monitors`] is the primary.
pub fn primary() -> usize {
    MONITORS.lock().1
}

/// Takes note of the monitors of the screen just set up at `zoom`, and of
/// the primary the user chose (the first output's monitor, if none).
fn note_monitors(zoom: i32, chosen: Option<u32>) {
    let u = |px: i32| (px as i64 * 1000 / zoom.max(1) as i64) as i32;
    let mons = crate::dev::display::monitors();
    let list: Vec<(u32, Rect)> = mons.iter().map(|m| (m.output, Rect::new(u(m.x), u(m.y), u(m.w), u(m.h)))).collect();
    let at = |o: u32| list.iter().position(|m| m.0 == o);
    let primary = chosen.and_then(at).or_else(|| at(0)).unwrap_or(0);
    if let Some(m) = mons.get(primary) {
        PRIMARY_X.store(m.x as i32, core::sync::atomic::Ordering::Relaxed);
        PRIMARY_W.store(m.w as i32, core::sync::atomic::Ordering::Relaxed);
    }
    *MONITORS.lock() = (list, primary);
}

/// The size of one monitor, in pixels (they all have the same).
fn monitor_pixels(fb: &FbInfo) -> (usize, usize) {
    crate::dev::display::monitor_size().unwrap_or((fb.width, fb.height))
}

/// Pixels per unit on the screen now. Canvases for the screen are made at
/// this scale.
pub fn scale() -> i32 {
    SCALE.load(core::sync::atomic::Ordering::Relaxed)
}

/// The scale and the zoom ([`zoom`]) for a screen of `w` x `h` pixels:
/// what the user chose (`choice`: 0 for automatic, 1 or 2, or a size in
/// percent, 125, 150 or 175), if the screen is big enough for it.
/// Automatic is 2 from 2560 x 1440 up (the interface then has the room of
/// 1280 x 720).
pub fn scale_for(w: usize, h: usize, choice: u32) -> (i32, i32) {
    let fits = |s: usize| w.is_multiple_of(s) && h.is_multiple_of(s) && w / s >= 800 && h / s >= 600;
    match choice {
        2 if fits(2) => (2, 2000),
        0 if w >= 2560 && h >= 1440 && fits(2) => (2, 2000),
        p if SIZES.contains(&p) && w * 100 / p as usize >= 800 && h * 100 / p as usize >= 600 => (2, p as i32 * 10),
        _ => (1, 1000),
    }
}

impl Display {
    /// The screen's width in units.
    pub fn width(&self) -> i32 {
        self.scene.w
    }

    pub fn height(&self) -> i32 {
        self.scene.h
    }

    /// Pixels per unit.
    pub fn scale(&self) -> i32 {
        self.scene.scale()
    }

    /// A back buffer for `fb` at `scale` pixels per unit, `zoom` screen
    /// pixels per unit (in thousandths).
    fn scene_for(fb: &FbInfo, scale: i32, zoom: i32) -> Canvas {
        let u = |px: usize| (px as i64 * 1000 / zoom.max(1) as i64) as i32;
        Canvas::new_at(u(fb.width), u(fb.height), 0xFF00_0000, scale)
    }

    /// A display on `fb`, drawn at `scale` and `zoom`.
    fn new(fb: FbInfo, scale: i32, zoom: i32) -> Display {
        let mut d = Display { fb, scene: Canvas::new(0, 0, 0), zoom: 1000, cols: Vec::new(), rows: Vec::new() };
        d.take(fb, scale, zoom);
        d
    }

    /// Whether the scene is shrunk onto the screen (an in-between size).
    fn shrunk(&self) -> bool {
        self.zoom != self.scene.scale() * 1000
    }

    /// The screen pixels under `r` (in units), on the screen.
    pub fn screen_rect(&self, r: Rect) -> Rect {
        let z = self.zoom as i64;
        let lo = |v: i32| (v as i64 * z / 1000) as i32;
        let hi = |v: i32| ((v as i64 * z + 999) / 1000) as i32;
        let (w, h) = (self.fb.width as i32, self.fb.height as i32);
        let (x0, y0) = (lo(r.x).clamp(0, w), lo(r.y).clamp(0, h));
        Rect::new(x0, y0, hi(r.right()).clamp(0, w) - x0, hi(r.bottom()).clamp(0, h) - y0)
    }

    /// The colours of screen row `y`, columns `x0..x1`, as the scene shows
    /// them shrunk (an in-between size).
    fn shrunk_row(&self, y: i32, x0: i32, x1: i32, out: &mut Vec<u32>) {
        let (pw, ph) = (self.scene.pixel_width() as usize, self.scene.pixel_height() as usize);
        zoom::row(&self.scene.px, pw, ph, &self.rows[y as usize], &self.cols, x0 as usize, x1 as usize, out);
    }

    /// Writes `src` to screen row `y` from column `x` (brightness and the
    /// framebuffer's colour order applied).
    fn write_row(&self, x: i32, y: i32, src: &[u32]) {
        let level = if DARK.load(core::sync::atomic::Ordering::Acquire) { 0 } else { brightness() };
        let dst = (self.fb.virt + y as u64 * self.fb.pitch as u64 + x as u64 * 4) as *mut u32;
        if level < 100 {
            // Software brightness: every channel scaled down, a chunk at a
            // time into a buffer that is then copied whole (the framebuffer
            // takes long writes best).
            let k = level * 256 / 100;
            let plain = self.fb.shift == (16, 8, 0);
            let mut chunk = [0u32; 256];
            for (n, part) in src.chunks(chunk.len()).enumerate() {
                for (out, &p) in chunk.iter_mut().zip(part) {
                    let p = justgfx::gfx::dim(p, k);
                    *out = if plain { p } else { self.convert(p) };
                }
                // SAFETY: the caller keeps row y, columns x..x + len, on
                // the mapped framebuffer; `part` is within that row.
                unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), dst.add(n * chunk.len()), part.len()) };
            }
        } else if self.fb.shift == (16, 8, 0) {
            // SAFETY: as above.
            unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len()) };
        } else {
            for (i, &p) in src.iter().enumerate() {
                let v = self.convert(p);
                // SAFETY: as above.
                unsafe { dst.add(i).write_volatile(v) };
            }
        }
    }

    /// Copies a region of the back buffer to the screen (`r` in units).
    pub fn present(&self, r: Rect) {
        let r = r.intersect(&self.scene.bounds());
        if r.is_empty() {
            return;
        }
        if self.shrunk() {
            let s = self.screen_rect(r);
            let mut line = Vec::with_capacity(s.w as usize);
            for y in s.y..s.bottom() {
                self.shrunk_row(y, s.x, s.right(), &mut line);
                self.write_row(s.x, y, &line);
            }
            crate::dev::display::flush(s.x, s.y, s.w, s.h);
            return;
        }
        let k = self.scene.scale();
        let r = Rect::new(r.x * k, r.y * k, r.w * k, r.h * k);
        let stride = self.scene.pixel_width();
        for y in r.y..r.bottom() {
            self.write_row(r.x, y, &self.scene.px[(y * stride + r.x) as usize..(y * stride + r.right()) as usize]);
        }
        crate::dev::display::flush(r.x, r.y, r.w, r.h);
    }

    /// Switches the screen to another resolution (through the display
    /// driver). The back buffer starts black at the new size.
    pub fn set_mode(&mut self, mode: justdk::DisplayMode) -> Result<(), &'static str> {
        let fb = crate::dev::display::set_mode(mode)?;
        let (w, h) = monitor_pixels(&fb);
        let (scale, zoom) = scale_for(w, h, settings::get().scale);
        self.adopt(fb, scale, zoom);
        Ok(())
    }

    /// Draws at the scale the settings ask for on this screen; true if it
    /// changed (the back buffer then starts black, like after a new mode).
    pub fn apply_scale(&mut self) -> bool {
        let (w, h) = monitor_pixels(&self.fb);
        let (scale, zoom) = scale_for(w, h, settings::get().scale);
        if scale == self.scene.scale() && zoom == self.zoom {
            return false;
        }
        let fb = self.fb;
        self.adopt(fb, scale, zoom);
        true
    }

    /// Draws on `fb` at `scale` and `zoom` from now on.
    fn adopt(&mut self, fb: FbInfo, scale: i32, zoom: i32) {
        self.take(fb, scale, zoom);
        note_monitors(zoom, settings::get().primary);
        let mut panic = Canvas::new_at(PANIC_W, PANIC_H, 0, scale);
        if let Some(p) = PANIC.lock().as_mut() {
            p.0 = fb;
            core::mem::swap(&mut p.1, &mut panic);
        }
    }

    /// The back buffer for `fb` at `scale` and `zoom` (the settings are
    /// not read: they may not be readable yet).
    fn take(&mut self, fb: FbInfo, scale: i32, zoom: i32) {
        if scale > 1 {
            text::load_sharp();
        }
        self.fb = fb;
        self.scene = Canvas::new(0, 0, 0);
        self.scene = Display::scene_for(&fb, scale, zoom);
        self.zoom = zoom;
        (self.cols, self.rows) = if self.shrunk() {
            (zoom::taps(self.scene.pixel_width(), fb.width as i32), zoom::taps(self.scene.pixel_height(), fb.height as i32))
        } else {
            (Vec::new(), Vec::new())
        };
        SCALE.store(scale, core::sync::atomic::Ordering::Relaxed);
        ZOOM.store(zoom, core::sync::atomic::Ordering::Relaxed);
    }

    /// After sleep the display driver may have set the same mode again with
    /// another framebuffer (a virtio GPU's own memory instead of the VGA
    /// window the firmware used): draw there from now on.
    pub fn follow_framebuffer(&mut self) {
        let Some(fb) = crate::console::framebuffer() else { return };
        if fb.virt == self.fb.virt || fb.width != self.fb.width || fb.height != self.fb.height {
            return;
        }
        self.fb = fb;
        if let Some(p) = PANIC.lock().as_mut() {
            p.0 = fb;
        }
    }

    /// The current resolution of each monitor (in pixels).
    pub fn mode(&self) -> justdk::DisplayMode {
        let (w, h) = monitor_pixels(&self.fb);
        justdk::DisplayMode { width: w as u32, height: h as u32 }
    }

    fn convert(&self, p: u32) -> u32 {
        let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
        r << self.fb.shift.0 | g << self.fb.shift.1 | b << self.fb.shift.2
    }

    /// Writes one pixel straight to the screen (the pointer), at pixel
    /// (`x`, `y`).
    fn put_screen(&self, x: i32, y: i32, p: u32) {
        if x < 0 || y < 0 || x >= self.scene.pixel_width() || y >= self.scene.pixel_height() {
            return;
        }
        let v = if self.fb.shift == (16, 8, 0) { p } else { self.convert(p) };
        let at = (self.fb.virt + y as u64 * self.fb.pitch as u64 + x as u64 * 4) as *mut u32;
        // SAFETY: (x, y) is on the screen.
        unsafe { at.write_volatile(v) };
    }
}

/// The display during start-up (the splash). The interface thread then
/// takes it and owns it: drawing a frame must not happen under a lock, which
/// would keep interrupts off for its whole duration.
static DISPLAY: IrqLock<Option<Display>> = IrqLock::new(None);
static ACTIVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Runs `f` with the start-up display (only while the splash is shown).
pub fn with_display<T>(f: impl FnOnce(&mut Display) -> T) -> Option<T> {
    DISPLAY.lock().as_mut().map(f)
}

/// Is the screen graphical (the interface is in charge of it)?
pub fn active() -> bool {
    ACTIVE.load(core::sync::atomic::Ordering::Relaxed)
}

/// Called right after the console: takes the framebuffer and shows the splash.
pub fn boot_start() {
    let Some(fb) = crate::console::framebuffer() else { return };
    // The settings are not readable yet: the automatic scale until the
    // desktop starts.
    let (scale, zoom) = scale_for(fb.width, fb.height, 0);
    *PANIC.lock() = Some((fb, Canvas::new_at(PANIC_W, PANIC_H, 0, scale)));
    let d = Display::new(fb, scale, zoom);
    note_monitors(zoom, None);
    *DISPLAY.lock() = Some(d);
    ACTIVE.store(true, core::sync::atomic::Ordering::Relaxed);
    splash::show(0);
}

/// The screen and a picture kept ready for a fatal error: when the kernel
/// stops, the user sees a calm message, not a page of technical text (that
/// goes to the serial port and the journal).
static PANIC: IrqLock<Option<(FbInfo, Canvas)>> = IrqLock::new(None);
const PANIC_W: i32 = 760;
const PANIC_H: i32 = 260;

/// Shows the fatal error screen; false if the screen is not graphical.
/// Allocates nothing.
pub fn panic_screen() -> bool {
    if !active() {
        return false;
    }
    // SAFETY: the machine is stopping; nobody else holds this lock. (Text
    // takes none.)
    unsafe {
        PANIC.force_unlock();
    }
    let mut guard = PANIC.lock();
    let Some((fb, c)) = guard.as_mut() else { return false };
    let (w, h) = (fb.width as i32, fb.height as i32);
    let convert = |p: u32| {
        let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
        r << fb.shift.0 | g << fb.shift.1 | b << fb.shift.2
    };
    // The background: the splash's colours.
    for y in 0..h {
        let t = (y * 255 / h.max(1)) as u32;
        let row = convert(gfx::mix(0xFF1A_1428, 0xFF2C_1F3F, t));
        for x in 0..w {
            let at = (fb.virt + y as u64 * fb.pitch as u64 + x as u64 * 4) as *mut u32;
            // SAFETY: (x, y) is on the screen.
            unsafe { at.write_volatile(row) };
        }
    }
    // The message, drawn on the same gradient, in the middle of the
    // primary monitor.
    let k = c.scale();
    let (cw, ch) = (c.pixel_width(), c.pixel_height());
    let (px, pw) = match PRIMARY_W.load(core::sync::atomic::Ordering::Relaxed) {
        0 => (0, w),
        pw => (PRIMARY_X.load(core::sync::atomic::Ordering::Relaxed), pw),
    };
    let (ox, oy) = (px + (pw - cw) / 2, (h - ch) / 2);
    c.reset_clip();
    for y in 0..PANIC_H {
        let t = ((oy + y * k).clamp(0, h) * 255 / h.max(1)) as u32;
        c.fill(Rect::new(0, y, PANIC_W, 1), gfx::mix(0xFF1A_1428, 0xFF2C_1F3F, t));
    }
    let cx = PANIC_W / 2;
    splash::draw_mark(c, cx, 54, 44, 0xFFF2_EFE6);
    text::draw_centered(c, text::Font::Title, cx, 104, "justOS si è dovuto fermare", 0xFFF5_F2F8);
    text::draw_centered(c, text::Font::Body, cx, 156, "Si è verificato un problema che il sistema non può risolvere da solo.", 0xB3F5_F2F8);
    text::draw_centered(c, text::Font::Body, cx, 184, "Spegni e riaccendi il computer.", 0xB3F5_F2F8);
    for y in 0..ch {
        for x in 0..cw {
            let (sx, sy) = (ox + x, oy + y);
            if sx < 0 || sy < 0 || sx >= w || sy >= h {
                continue;
            }
            let at = (fb.virt + sy as u64 * fb.pitch as u64 + sx as u64 * 4) as *mut u32;
            // SAFETY: (sx, sy) is on the screen.
            unsafe { at.write_volatile(convert(c.pixel(x, y))) };
        }
    }
    crate::dev::display::flush(0, 0, w, h);
    true
}

/// Moves the splash's bar (0..=100).
pub fn boot_progress(percent: u32) {
    splash::show(percent);
}

/// Notifications waiting for the desktop: title, text, icon.
static NOTIFICATIONS: IrqLock<alloc::vec::Vec<(alloc::string::String, alloc::string::String, alloc::string::String)>> =
    IrqLock::new(alloc::vec::Vec::new());

/// The text on the clipboard (from any thread).
pub fn clipboard() -> alloc::string::String {
    ui::paste()
}

/// Puts text on the clipboard (from any thread).
pub fn set_clipboard(text: &str) {
    ui::copy(text)
}

/// The number of the clipboard's last copy: it grows with each copy.
pub fn clipboard_serial() -> u64 {
    ui::clip_serial()
}

/// The clock of the bar's animations, in milliseconds: the uptime, slowed
/// down by `anim slow` on the serial console (to film them frame by frame).
static SLOW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
static SLOW_REAL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static SLOW_SHOWN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn anim_ms() -> u64 {
    use core::sync::atomic::Ordering::Relaxed;
    let real = crate::time::uptime_ms();
    let base = SLOW_REAL.load(Relaxed);
    if base == 0 {
        return real;
    }
    SLOW_SHOWN.load(Relaxed) + real.saturating_sub(base) / u64::from(SLOW.load(Relaxed).max(1))
}

/// The animations `times` times slower (1: as they are).
pub fn set_anim_slow(times: u32) {
    use core::sync::atomic::Ordering::Relaxed;
    let shown = anim_ms();
    SLOW_REAL.store(crate::time::uptime_ms().max(1), Relaxed);
    SLOW_SHOWN.store(shown, Relaxed);
    SLOW.store(times.max(1), Relaxed);
}

/// Shows a notification banner on the desktop (from any thread).
/// A USB stick made up for the screenshots: its chip on the desktop.
pub fn simulate_stick(name: Option<&str>) {
    desktop::widgets::simulate_stick(name);
}

pub fn notify(title: &str, body: &str, icon: &str) {
    if !active() {
        return;
    }
    let mut q = NOTIFICATIONS.lock();
    if q.len() < 8 {
        q.push((title.into(), body.into(), icon.into()));
    }
}

/// Asks the user whether `app` may have permission `perm`, in the system's
/// popup over the window of the asking process (`pids`: it and the ones
/// it came from); waits for the answer.
pub fn ask_permission(app: &crate::sandbox::App, perm: &str, pids: &[u32]) -> crate::sandbox::Choice {
    apps::prompt::permission(app, perm, pids)
}

/// The permission popup on the screen, if one is: the app's id and name,
/// and the permission.
pub fn permission_pending() -> Option<(alloc::string::String, alloc::string::String, alloc::string::String)> {
    apps::prompt::pending()
}

/// Answers the permission popup on the screen as its button would (false
/// if there is none).
pub fn answer_permission(choice: crate::sandbox::Choice) -> bool {
    apps::prompt::answer(choice)
}

/// The name and icon the desktop gives a Linux program (from its .desktop
/// file, `exe` as "sys:/usr/lib/firefox-esr/firefox-esr") or, with
/// `class`, a Windows program (its window class, "notepad.exe").
pub fn program_face(exe: &str, class: Option<&str>) -> Option<(alloc::string::String, alloc::string::String)> {
    match class {
        Some(class) => apps::winapps::face_for_class(class),
        None => apps::linux_face(exe),
    }
}

/// The system's file picker, for a program (`app` names it): a file to
/// open, or (`save`) where to save `name`. None if the user closed it.
pub fn pick_file(app: &str, save: bool, name: &str) -> Option<alloc::string::String> {
    apps::prompt::pick(app, save, name)
}

fn take_notification() -> Option<(alloc::string::String, alloc::string::String, alloc::string::String)> {
    let mut q = NOTIFICATIONS.lock();
    if q.is_empty() {
        None
    } else {
        Some(q.remove(0))
    }
}

/// The computer is about to sleep: the desktop locks (with a password).
static SLEEP_LOCK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The computer woke up: the display lost its picture, everything is
/// drawn again.
static REDRAW: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The computer is going to sleep: the screen is drawn black (across
/// s2idle the display keeps its power and would go on showing the desktop).
static DARK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn before_sleep() {
    SLEEP_LOCK.store(true, core::sync::atomic::Ordering::Release);
    DARK.store(true, core::sync::atomic::Ordering::Release);
    REDRAW.store(true, core::sync::atomic::Ordering::Release);
    crate::dev::input::wake_gui_soon();
}

pub fn after_sleep() {
    DARK.store(false, core::sync::atomic::Ordering::Release);
    REDRAW.store(true, core::sync::atomic::Ordering::Release);
    crate::dev::input::wake_gui_soon();
}

fn take_sleep_lock() -> bool {
    SLEEP_LOCK.swap(false, core::sync::atomic::Ordering::AcqRel)
}

fn take_redraw() -> bool {
    REDRAW.swap(false, core::sync::atomic::Ordering::AcqRel)
}

/// A resolution the user chose, applied by the interface thread.
static MODE_REQUEST: IrqLock<Option<justdk::DisplayMode>> = IrqLock::new(None);

/// Asks the interface to switch the screen to `mode`.
pub fn request_mode(mode: justdk::DisplayMode) {
    *MODE_REQUEST.lock() = Some(mode);
    crate::dev::input::wake_gui_soon();
}

/// Changes the resolution and remembers it (from the shell or the
/// settings).
pub fn change_resolution(mode: justdk::DisplayMode) -> Result<(), &'static str> {
    if !active() {
        return Err("the resolution can change only with the graphical interface");
    }
    if crate::dev::display::controller().is_none() {
        return Err("no display driver: the screen stays in the mode the firmware chose");
    }
    if !crate::dev::display::modes().contains(&mode) {
        return Err("the display does not offer this resolution");
    }
    // Side by side, it is the primary's: remembered for its output too, for
    // when another monitor becomes the primary.
    let side = !settings::get().mirror && crate::dev::display::outputs().len() > 1;
    let main = monitors().get(primary()).map(|m| m.0);
    settings::update(|s| {
        s.resolution = Some((mode.width, mode.height));
        if let (true, Some(o)) = (side, main) {
            s.sizes.retain(|e| e.0 != o);
            s.sizes.push((o, mode.width, mode.height));
        }
    });
    request_mode(mode);
    Ok(())
}

/// Side by side, the monitor on `output` shows the screen at `mode` (None:
/// the one it prefers); for the primary, as [`change_resolution`].
pub fn change_monitor_size(output: u32, mode: Option<justdk::DisplayMode>) -> Result<(), &'static str> {
    if !active() {
        return Err("monitors can be arranged only with the graphical interface");
    }
    if !crate::dev::display::outputs().iter().any(|o| o.0 == output) {
        return Err("no monitor on that output");
    }
    if settings::get().mirror {
        return Err("mirrored monitors all show one resolution");
    }
    let main = monitors().get(primary()).map(|m| m.0);
    if let Some(m) = mode {
        if !crate::dev::display::modes().contains(&m) {
            return Err("the display does not offer this resolution");
        }
        if main == Some(output) {
            return change_resolution(m);
        }
    }
    settings::update(|s| {
        s.sizes.retain(|e| e.0 != output);
        if let Some(m) = mode {
            s.sizes.push((output, m.width, m.height));
        }
    });
    crate::dev::display::arrange(arrangement_of(&settings::get()));
    let Some((w, h)) = crate::dev::display::monitor_size() else { return Err("no screen") };
    request_mode(justdk::DisplayMode { width: w as u32, height: h as u32 });
    Ok(())
}

/// The monitors as the settings arrange them.
fn arrangement_of(s: &settings::Settings) -> crate::dev::display::Arrangement {
    crate::dev::display::Arrangement {
        order: s.monitors.clone().unwrap_or_default(),
        mirror: s.mirror,
        primary: s.primary,
        sizes: s.sizes.iter().map(|&(o, width, height)| (o, justdk::DisplayMode { width, height })).collect(),
    }
}

/// Arranges several monitors: `order` the outputs from left to right,
/// `primary` the output of the one with the clock and the dock, `mirror`
/// all showing the same. Remembers it and applies it.
pub fn change_monitors(order: Vec<u32>, primary: u32, mirror: bool) -> Result<(), &'static str> {
    if !active() {
        return Err("monitors can be arranged only with the graphical interface");
    }
    let Some((w, h)) = crate::dev::display::monitor_size() else { return Err("no screen") };
    // The new primary keeps its own resolution: the one chosen for it, or
    // the one it shows now.
    let chosen = settings::get().sizes.iter().find(|e| e.0 == primary).map(|e| (e.1, e.2));
    let now = crate::dev::display::monitors().iter().find(|m| m.output == primary).map(|m| (m.w as u32, m.h as u32));
    let (mw, mh) = if mirror { (w as u32, h as u32) } else { chosen.or(now).unwrap_or((w as u32, h as u32)) };
    let mode = justdk::DisplayMode { width: mw, height: mh };
    let mode = if crate::dev::display::modes().contains(&mode) { mode } else { justdk::DisplayMode { width: w as u32, height: h as u32 } };
    settings::update(|s| {
        s.monitors = Some(order.clone());
        s.primary = Some(primary);
        s.mirror = mirror;
        if s.resolution.is_some() || (mode.width, mode.height) != (w as u32, h as u32) {
            s.resolution = Some((mode.width, mode.height));
        }
    });
    crate::dev::display::arrange(arrangement_of(&settings::get()));
    request_mode(mode);
    Ok(())
}

/// How the user arranged the monitors: the outputs from left to right, the
/// primary's output (None: the first output's monitor) and the mirror.
pub fn monitor_choice() -> (Vec<u32>, Option<u32>, bool) {
    let s = settings::get();
    (s.monitors.unwrap_or_default(), s.primary, s.mirror)
}

/// The screen's brightness, 20..=100 (applied in software).
static BRIGHTNESS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(100);

pub fn brightness() -> u32 {
    BRIGHTNESS.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn set_brightness(level: u32) {
    BRIGHTNESS.store(level.clamp(20, 100), core::sync::atomic::Ordering::Relaxed);
}

/// Sets the volume and remembers it.
pub fn change_volume(v: u32) {
    if active() {
        settings::update(|s| s.volume = v.min(100));
    } else {
        crate::dev::audio::set_volume(v);
    }
}

fn take_mode_request() -> Option<justdk::DisplayMode> {
    MODE_REQUEST.lock().take()
}

/// The user chose another size for the interface.
static SCALE_REQUEST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Draws everything again: the theme or the accent changed.
pub fn restyle() {
    SCALE_REQUEST.store(true, core::sync::atomic::Ordering::Release);
    crate::dev::input::wake_gui_soon();
}

/// Sets the size of the interface (0: automatic, 1: normal, 2: double, or
/// 125, 150, 175 percent),
/// remembers it and applies it.
pub fn change_scale(choice: u32) -> Result<(), &'static str> {
    if !active() {
        return Err("the interface size can change only with the graphical interface");
    }
    if choice > 2 && !SIZES.contains(&choice) {
        return Err("the size is 0 (automatic), 1, 2, 125, 150 or 175");
    }
    settings::update(|s| s.scale = choice);
    SCALE_REQUEST.store(true, core::sync::atomic::Ordering::Release);
    crate::dev::input::wake_gui_soon();
    Ok(())
}

/// The interface size the user chose (0: automatic).
pub fn scale_choice() -> u32 {
    settings::get().scale
}

/// Sets the most frames a second ("Fluidità": 60, 120, 144, 240 Hz, or 0
/// for automatic) and remembers it.
pub fn set_fluidity(hz: u32) -> Result<(), &'static str> {
    if !pace::CHOICES.contains(&hz) {
        return Err("the rate is 60, 120, 144 or 240 Hz, or automatic");
    }
    if active() {
        settings::update(|s| s.fluidity = hz);
    } else {
        pace::set_choice(hz);
    }
    Ok(())
}

fn take_scale_request() -> bool {
    SCALE_REQUEST.swap(false, core::sync::atomic::Ordering::AcqRel)
}

/// The resolution saved in the settings, if a driver can set it and the
/// screen is not in it already.
fn apply_saved_mode(d: &mut Display) {
    let Some((w, h)) = settings::get().resolution else { return };
    let mode = justdk::DisplayMode { width: w, height: h };
    if crate::dev::display::controller().is_some() && d.mode() != mode {
        if let Err(e) = d.set_mode(mode) {
            crate::warn!("gui", "{w}x{h}: {e}");
        }
    }
}

/// The desktop spreads over the monitors as the user arranged them (until
/// then, the splash and the setup showed the same picture on all).
fn arrange_monitors(d: &mut Display) {
    let s = settings::get();
    let a = arrangement_of(&s);
    if crate::dev::display::arrangement() == a {
        return;
    }
    crate::dev::display::arrange(a);
    if crate::dev::display::outputs().len() > 1 {
        let mode = d.mode();
        if let Err(e) = d.set_mode(mode) {
            crate::warn!("gui", "monitors: {e}");
        }
    }
}

/// Starts the interface thread once the system is up.
pub fn start() {
    if !active() && !leave_text_mode() {
        return;
    }
    crate::task::spawn("gui", run);
    crate::linux::wayland::start();
}

/// The firmware left a text screen (an old VESA BIOS without 32-bit modes),
/// but a display driver is loaded: switch to a graphics mode with it and
/// start the interface there. False if there is no driver or no mode.
fn leave_text_mode() -> bool {
    if crate::dev::display::controller().is_none() {
        return false;
    }
    // The largest mode up to 1280x800 (modes come largest first).
    let modes = crate::dev::display::modes();
    let Some(mode) = modes.iter().copied().find(|m| m.width <= 1280 && m.height <= 800 && m.width >= 800).or(modes.first().copied())
    else {
        return false;
    };
    if let Err(e) = crate::dev::display::set_mode(mode) {
        crate::warn!("gui", "no graphics mode: {e}");
        return false;
    }
    crate::console::leave_text_mode();
    boot_start();
    true
}

fn run() {
    // Loading the pictures is the last stretch of the bar.
    splash::show(85);
    res::load(|p| splash::show(85 + p * 15 / 100));
    splash::show(100);
    crate::task::sleep_ms(250);
    let Some(mut d) = DISPLAY.lock().take() else { return };
    apply_saved_mode(&mut d);
    d.apply_scale();
    if crate::install::offer_at_start() {
        installer::run(&mut d);
    }
    if !settings::get().setup_done {
        setup::run(&mut d);
    }
    arrange_monitors(&mut d);
    desktop::run(&mut d);
}
