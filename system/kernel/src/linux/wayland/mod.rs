//! Wayland on justOS: how Linux programs with a graphical interface (GTK,
//! Qt, SDL, Firefox, Wine...) show windows.
//!
//! The compositor is not here: it is a Linux program, `justwl`
//! (system/linux/justwl, installed at [`wb::COMPOSITOR`]), so that a bug in
//! it ends that program and not the system. The kernel starts it once the
//! desktop runs ([`start`]) and again whenever it ends. It listens at
//! `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` ([`RUNTIME_DIR`], [`DISPLAY`]),
//! serves the clients and composes their windows; what the kernel keeps is
//! the bridge between it and the desktop: the device [`wb::DEVICE`], which
//! only the compositor may open. With its ioctls the compositor opens,
//! draws and changes windows; reading it gives what happened to them
//! (pointer, keys, size, focus, close). The desktop shows each window
//! ([`window`]) with justOS's frame, like every other.

mod window;

pub use window::take_new;

use super::err;
use super::fd::{self, Desc};
use crate::gui::gfx::{Canvas, Rect, MAX_SCALE};
use crate::sync::{IrqLock, Mutex};
use crate::task::WaitQueue;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use justdk::wlbridge::{self as wb, Event};
use window::Win;

/// `XDG_RUNTIME_DIR` and `WAYLAND_DISPLAY` for Linux programs.
pub const RUNTIME_DIR: &str = "/home/tmp";
pub const DISPLAY: &str = "wayland-0";

/// Largest window content (units), as for justOS's own programs.
const MAX_W: i32 = crate::gui::window::MAX_W;
const MAX_H: i32 = crate::gui::window::MAX_H;
/// Events kept for a compositor that does not read them.
const MAX_EVENTS: usize = 4096;

/// Starts the compositor (once the desktop runs), and again when it ends.
pub fn start() {
    // The runtime folder, and /tmp, on the system volume.
    for tmp in [crate::fs::Path::root("sys").join("home").join("tmp"), crate::fs::Path::root("sys").join("tmp")] {
        if !crate::fs::exists(&tmp) {
            let _ = crate::fs::make_dir(&tmp);
        }
    }
    crate::task::spawn("wayland", supervise);
}

fn compositor_path() -> crate::fs::Path {
    let mut p = crate::fs::Path::root("sys");
    for part in wb::COMPOSITOR.split('/').filter(|s| !s.is_empty()) {
        p = p.join(part);
    }
    p
}

/// Keeps the compositor running: started again when it ends, after a
/// pause that grows while it keeps ending soon after it starts.
fn supervise() {
    let path = compositor_path();
    let mut quick = 0u32;
    loop {
        if !crate::fs::exists(&path) {
            crate::warn!("wayland", "no compositor at {}: Linux programs get no windows", wb::COMPOSITOR);
            return;
        }
        let started = crate::time::uptime_ms();
        match crate::user::spawn(&path, "", crate::fs::Path::root("sys")) {
            Ok(pid) => {
                crate::info!("wayland", "compositor started (process {pid})");
                while crate::user::alive(pid) {
                    crate::task::sleep_ms(250);
                }
                crate::warn!("wayland", "the compositor (process {pid}) ended; starting it again");
            }
            Err(e) => crate::warn!("wayland", "cannot start the compositor: {e:?}"),
        }
        quick = if crate::time::uptime_ms() - started < 5_000 { quick + 1 } else { 0 };
        crate::task::sleep_ms((500u64 << quick.min(6)).min(30_000));
    }
}

// ----------------------------------------------------------------------------
// The bridge

/// The compositor's end of the bridge: one open of [`wb::DEVICE`].
pub struct Bridge {
    /// What happened to its windows, for it to read.
    events: IrqLock<VecDeque<Event>>,
    pub wq: Arc<WaitQueue>,
    /// Its windows.
    wins: Mutex<Vec<Arc<Mutex<Win>>>>,
}

/// Handles of windows: never the same twice, as the desktop also uses them
/// to tell which window a dialog belongs to.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Is the calling process the compositor?
fn is_compositor() -> bool {
    let me = crate::task::current_pid();
    crate::user::exe_of(me).is_some_and(|p| p.volume == "sys" && p.inner == wb::COMPOSITOR)
}

/// Opens the device: only the compositor may.
pub fn open_device() -> Option<Arc<Bridge>> {
    if !is_compositor() {
        crate::warn!("wayland", "process {} may not open {}", crate::task::current_pid(), wb::DEVICE);
        return None;
    }
    Some(Arc::new(Bridge { events: IrqLock::new(VecDeque::new()), wq: Arc::new(WaitQueue::new()), wins: Mutex::new(Vec::new()) }))
}

impl Bridge {
    /// Hands an event to the compositor.
    pub(crate) fn push(&self, e: Event) {
        {
            let mut q = self.events.lock();
            // Moves pile up: keep only the latest of a window's.
            if e.kind == wb::EV_MOTION {
                if let Some(last) = q.back_mut() {
                    if last.kind == wb::EV_MOTION && last.handle == e.handle {
                        *last = e;
                        drop(q);
                        self.wq.notify_all();
                        return;
                    }
                }
            }
            if q.len() >= MAX_EVENTS {
                return;
            }
            q.push_back(e);
        }
        self.wq.notify_all();
    }

    pub fn ready(&self) -> bool {
        !self.events.lock().is_empty()
    }

    /// `read`: whole events only, at least one.
    pub fn read(&self, d: &Desc, buf: &mut [u8]) -> i64 {
        if buf.len() < wb::EVENT_SIZE {
            return -err::EINVAL;
        }
        if let Err(e) = fd::wait_until(d, || self.ready()) {
            return e;
        }
        let mut q = self.events.lock();
        let mut at = 0;
        while at + wb::EVENT_SIZE <= buf.len() {
            let Some(e) = q.pop_front() else { break };
            buf[at..at + wb::EVENT_SIZE].copy_from_slice(&e.to_bytes());
            at += wb::EVENT_SIZE;
        }
        at as i64
    }

    fn win(&self, handle: u64) -> Option<Arc<Mutex<Win>>> {
        self.wins.lock().iter().find(|w| w.lock().handle == handle).cloned()
    }
}

impl Drop for Bridge {
    /// The compositor ended: its windows go.
    fn drop(&mut self) {
        for w in self.wins.lock().iter() {
            w.lock().ended = true;
        }
        crate::dev::input::wake_gui_soon();
    }
}

/// A string the compositor passed (at most 1 KiB of it).
fn user_text(ptr: u64, len: u64) -> Result<String, i64> {
    if len == 0 {
        return Ok(String::new());
    }
    let b = super::user_bytes(ptr, len.min(1024))?;
    Ok(String::from_utf8_lossy(b).into_owned())
}

/// The ioctls of the device (see [`wb`]).
pub fn ioctl(b: &Arc<Bridge>, req: u64, arg: u64) -> i64 {
    let mut w = [0u64; 8];
    match super::user_bytes(arg, 64) {
        Ok(bytes) => {
            for (i, c) in bytes.chunks_exact(8).enumerate() {
                w[i] = u64::from_le_bytes(c.try_into().unwrap_or([0; 8]));
            }
        }
        Err(e) => return e,
    }
    let r = match req {
        wb::CREATE => create(b, &w),
        wb::PRESENT => present(b, &w),
        wb::TITLE => match (b.win(w[0]), user_text(w[1], w[2])) {
            (Some(win), Ok(t)) => {
                win.lock().title = t;
                crate::dev::input::wake_gui_soon();
                0
            }
            (None, _) => -err::ENOENT,
            (_, Err(e)) => e,
        },
        wb::PARENT => match b.win(w[0]) {
            Some(win) => {
                win.lock().parent = if w[1] == w[0] { 0 } else { w[1] };
                0
            }
            None => -err::ENOENT,
        },
        wb::PLACE => match b.win(w[0]) {
            Some(win) => {
                let mut win = win.lock();
                win.parent = if w[1] == w[0] { 0 } else { w[1] };
                win.place = place(w[2]);
                crate::dev::input::wake_gui_soon();
                0
            }
            None => -err::ENOENT,
        },
        wb::RESIZABLE => match b.win(w[0]) {
            Some(win) => {
                win.lock().resizable = w[1] != 0;
                0
            }
            None => -err::ENOENT,
        },
        wb::OWN_TITLE => match b.win(w[0]) {
            Some(win) => {
                win.lock().own_title = w[1] != 0;
                crate::dev::input::wake_gui_soon();
                0
            }
            None => -err::ENOENT,
        },
        wb::CONSTRAIN => match b.win(w[0]) {
            Some(win) if w[1] <= wb::POINTER_CONFINED => {
                win.lock().constraint = w[1];
                crate::dev::input::wake_gui_soon();
                0
            }
            Some(_) => -err::EINVAL,
            None => -err::ENOENT,
        },
        wb::MOVE => match b.win(w[0]) {
            Some(win) => {
                win.lock().move_asked = true;
                crate::dev::input::wake_gui_soon();
                0
            }
            None => -err::ENOENT,
        },
        wb::MINIMIZE => match b.win(w[0]) {
            Some(win) => {
                let mut win = win.lock();
                win.minimize_asked = Some(w[1] != 0);
                if w[1] != 0 && iconic(win.size) {
                    win.refit = true;
                }
                crate::dev::input::wake_gui_soon();
                0
            }
            None => -err::ENOENT,
        },
        wb::RESIZE => match b.win(w[0]) {
            Some(win) => {
                let (cw, ch) = ((w[1] as i32).clamp(1, MAX_W), (w[2] as i32).clamp(1, MAX_H));
                win.lock().grown = Some((cw, ch));
                crate::dev::input::wake_gui_soon();
                0
            }
            None => -err::ENOENT,
        },
        wb::CLOSE => {
            let gone = {
                let mut wins = b.wins.lock();
                wins.iter().position(|x| x.lock().handle == w[0]).map(|i| wins.remove(i))
            };
            if let Some(win) = gone {
                win.lock().ended = true;
                crate::dev::input::wake_gui_soon();
            }
            0
        }
        wb::NAME => {
            let name = crate::user::name_of(w[0] as u32);
            let n = name.len().min(w[2] as usize);
            if n > 0 {
                match super::user_bytes_mut(w[1], n as u64) {
                    Ok(out) => out.copy_from_slice(&name.as_bytes()[..n]),
                    Err(e) => return e,
                }
            }
            n as i64
        }
        wb::INFO => {
            let k = crate::gui::scale().clamp(1, MAX_SCALE);
            let (pw, ph) = crate::dev::display::monitor_size().map_or((1024, 768), |(w, h)| (w as i32, h as i32));
            let (lw, lh) = (pw / k - 2 * crate::gui::wm::GAP, ph / k - crate::gui::wm::TITLE_H - 80);
            w = [k as u64, lw.clamp(1, MAX_W) as u64, lh.clamp(1, MAX_H) as u64, crate::gui::monitors().len().max(1) as u64, 0, 0, 0, 0];
            0
        }
        wb::MONITOR => {
            // The primary first.
            let mut list: Vec<Rect> = crate::gui::monitors().iter().map(|m| m.1).collect();
            let main = crate::gui::primary();
            if main < list.len() {
                let first = list.remove(main);
                list.insert(0, first);
            }
            match list.get(w[0] as usize) {
                Some(r) => {
                    w = [r.x as i64 as u64, r.y as i64 as u64, r.w as u64, r.h as u64, 0, 0, 0, 0];
                    0
                }
                None => -err::ENOENT,
            }
        }
        wb::CLIP_GET => {
            let text = crate::gui::clipboard();
            let n = text.len().min(w[1] as usize);
            if n > 0 {
                match super::user_bytes_mut(w[0], n as u64) {
                    Ok(out) => out.copy_from_slice(&text.as_bytes()[..n]),
                    Err(e) => return e,
                }
            }
            w[2] = crate::gui::clipboard_serial();
            text.len() as i64
        }
        wb::CLIP_SET => {
            let len = w[1].min(wb::CLIP_MAX);
            let text = if len == 0 {
                Ok(String::new())
            } else {
                super::user_bytes(w[0], len).map(|b| String::from_utf8_lossy(b).into_owned())
            };
            match text {
                Ok(t) => {
                    crate::gui::set_clipboard(&t);
                    w[2] = crate::gui::clipboard_serial();
                    0
                }
                Err(e) => e,
            }
        }
        _ => -err::ENOTTY,
    };
    if r >= 0 && matches!(req, wb::INFO | wb::MONITOR | wb::CLIP_GET | wb::CLIP_SET) {
        if let Ok(bytes) = super::user_bytes_mut(arg, 64) {
            for (i, c) in bytes.chunks_exact_mut(8).enumerate() {
                c.copy_from_slice(&w[i].to_le_bytes());
            }
        }
    }
    r
}

/// Is a window of this size a minimised Windows program's caption (160 x
/// 24 or so)?
fn iconic((w, h): (i32, i32)) -> bool {
    w <= 320 && h <= 48
}

fn create(b: &Arc<Bridge>, w: &[u64; 8]) -> i64 {
    let pid = w[0] as u32;
    let (cw, ch) = ((w[1] as i32).clamp(1, MAX_W), (w[2] as i32).clamp(1, MAX_H));
    let title = match user_text(w[4], w[5] & 0xffff_ffff) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let app_id = match user_text(w[6], w[5] >> 32) {
        Ok(t) => t,
        Err(e) => return e,
    };
    // The program's icon; a Windows program installed from the launcher
    // has its own. Wine names its processes after the Windows program
    // ("Acrobat.exe", cut to 15 characters), and its window class is the
    // program's file name.
    let name = crate::user::name_of(pid);
    let program = crate::gui::window::icon_for(&name);
    let windows = name.starts_with("wine") || [&name, &app_id].iter().any(|s| s.to_ascii_lowercase().ends_with(".exe"));
    let icon = if windows { crate::gui::window::icon_for_class(&app_id).unwrap_or(program) } else { program };
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    let win = Arc::new(Mutex::new(Win {
        title,
        size: (cw, ch),
        resizable: true,
        frame: Canvas::new_layer(cw, ch),
        generation: 0,
        area: (cw, ch),
        focused: false,
        ended: false,
        handle,
        parent: w[3],
        place: place(w[7]),
        pid,
        own_title: false,
        move_asked: false,
        minimize_asked: None,
        refit: false,
        resize_to: None,
        grown: None,
        inset: (0, 0, 0, 0),
        inset_seen: ((0, 0, 0, 0), 0),
        constraint: wb::POINTER_FREE,
    }));
    b.wins.lock().push(win.clone());
    window::open(win, Arc::downgrade(b), icon);
    handle as i64
}

/// A place over the parent, as the bridge has it ([`wb::PLACE`]).
fn place(v: u64) -> Option<(i32, i32)> {
    (v != wb::NO_PLACE).then_some((v as u32 as i32, (v >> 32) as u32 as i32))
}

/// A new frame: the dirty rows copied from the compositor's memory.
fn present(b: &Arc<Bridge>, w: &[u64; 8]) -> i64 {
    let Some(win) = b.win(w[0]) else { return -err::ENOENT };
    let (ptr, pw, ph, k) = (w[1], w[2] as i64, w[3] as i64, (w[4] as i32).clamp(1, MAX_SCALE));
    let kk = k as i64;
    let (cw, ch) = (pw / kk, ph / kk);
    if cw < 1 || ch < 1 || cw > MAX_W as i64 || ch > MAX_H as i64 || pw % kk != 0 || ph % kk != 0 {
        return -err::EINVAL;
    }
    let (pw, ph, cw, ch) = (pw as i32, ph as i32, cw as i32, ch as i32);
    let unpack = |v: u64| (v as u32 as i32, (v >> 32) as u32 as i32);
    let (dx, dy) = unpack(w[5]);
    let (dw, dh) = unpack(w[6]);
    // Which rows: all of them when the size changes.
    let mut r = Rect::new(dx, dy, dw.max(0), dh.max(0));
    {
        let f = &win.lock().frame;
        if f.w != cw || f.h != ch || f.scale() != k {
            r = Rect::new(0, 0, pw, ph);
        }
    }
    let r = r.intersect(&Rect::new(0, 0, pw, ph));
    // Copied out first, with no lock held: reading the compositor's memory
    // may fault pages in, and the desktop locks the window to draw it.
    let mut px: Vec<u32> = Vec::new();
    if !r.is_empty() {
        px.reserve_exact(r.w as usize * r.h as usize);
        for y in r.y..r.bottom() {
            let at = ptr + ((y as u64 * pw as u64) + r.x as u64) * 4;
            let src = match super::user_bytes(at, r.w as u64 * 4) {
                Ok(s) => s,
                Err(e) => return e,
            };
            px.extend(src.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)));
        }
    }
    let mut win = win.lock();
    if win.frame.w != cw || win.frame.h != ch || win.frame.scale() != k {
        win.frame = Canvas::new_layer_at(cw, ch, k);
    }
    win.size = (cw, ch);
    if win.refit && !iconic(win.size) {
        win.refit = false;
        win.resize_to = Some(win.size);
        crate::dev::input::wake_gui_soon();
    }
    let stride = win.frame.pixel_width();
    for (i, row) in px.chunks_exact(r.w.max(1) as usize).enumerate() {
        let at = ((r.y + i as i32) * stride + r.x) as usize;
        win.frame.px[at..at + row.len()].copy_from_slice(row);
    }
    let inset = if win.own_title { window::margins(&win.frame) } else { (0, 0, 0, 0) };
    // New margins count once the program has drawn them in a few frames
    // in a row: a frame drawn halfway (Word's, with its top rows still
    // empty while it redraws) would change them, the size asked of the
    // program with them, and the program would redraw at the other size,
    // back and forth.
    let seen = if inset == win.inset_seen.0 { win.inset_seen.1.saturating_add(1) } else { 1 };
    win.inset_seen = (inset, seen);
    if inset != win.inset && (seen >= window::MARGIN_FRAMES || !win.own_title) {
        crate::debug!("wayland", "window {}: margins {inset:?}", win.handle);
        win.inset = inset;
    }
    win.generation += 1;
    // The desktop shows it at its next frame, not at its next look.
    crate::dev::input::wake_gui_soon();
    0
}
