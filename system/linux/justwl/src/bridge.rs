//! The compositor's side of the bridge to the desktop ([`justdk::wlbridge`]):
//! windows opened, drawn and changed with ioctls, and what happens to them
//! read back and handed to the client that owns each.

use crate::sys;
use justdk::wlbridge::{self as wb, Event};
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex, OnceLock};

/// What happened to a window, for its client's thread.
pub enum Input {
    Motion(i32, i32),
    Button(u32, bool),
    Leave,
    /// A key (`key_code` with `MOD_*` bits), and the modifiers held now.
    Key(u64, u64),
    /// Wheel lines (down positive), horizontal columns (right positive).
    Scroll(i32, i32),
    Resize(i32, i32),
    /// The focus came or went; the modifiers held.
    Focus(bool, u64),
    Drawn,
    Close,
    /// The pointer, locked, moved by (dx, dy) units.
    Relative(i32, i32),
    /// The window, minimised, came back.
    Restore,
}

/// Input of all the windows of one client: the dispatcher fills it and
/// pokes the client's thread awake.
pub struct Inbox {
    queue: Mutex<VecDeque<(u32, Input)>>,
    wake: OwnedFd,
    pub woken: OwnedFd,
}

impl Inbox {
    pub fn new() -> std::io::Result<Arc<Inbox>> {
        let (r, w) = sys::pipe()?;
        Ok(Arc::new(Inbox { queue: Mutex::new(VecDeque::new()), wake: w, woken: r }))
    }

    fn push(&self, id: u32, ev: Input) {
        {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            // Moves pile up: keep only the latest.
            if let (Input::Motion(..), Some((last_id, last @ Input::Motion(..)))) = (&ev, q.back_mut()) {
                if *last_id == id {
                    *last = ev;
                    return;
                }
            }
            if q.len() < 512 {
                q.push_back((id, ev));
            }
        }
        sys::poke(self.wake.as_raw_fd());
    }

    pub fn take(&self) -> VecDeque<(u32, Input)> {
        sys::drain(self.woken.as_raw_fd());
        core::mem::take(&mut *self.queue.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

pub struct Bridge {
    dev: File,
    /// Each window's client and toplevel surface.
    owners: Mutex<BTreeMap<u64, (std::sync::Weak<Inbox>, u32)>>,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

/// Opens the device and starts reading it.
pub fn open() -> std::io::Result<()> {
    let dev = std::fs::OpenOptions::new().read(true).write(true).open(wb::DEVICE)?;
    let _ = BRIDGE.set(Bridge { dev, owners: Mutex::new(BTreeMap::new()) });
    std::thread::Builder::new().name("justwl-events".into()).spawn(dispatch)?;
    Ok(())
}

fn get() -> &'static Bridge {
    BRIDGE.get().expect("bridge not open")
}

fn fd() -> RawFd {
    get().dev.as_raw_fd()
}

#[cfg(not(test))]
fn call(req: u64, w: &mut [u64; 8]) -> i64 {
    sys::ioctl8(fd(), req, w)
}

/// The bridge of the tests, to a desktop that keeps what it was asked.
#[cfg(test)]
pub fn open_test() {
    BRIDGE.get_or_init(|| Bridge { dev: File::open("/dev/null").unwrap(), owners: Mutex::new(BTreeMap::new()) });
}

/// What the tests' desktop was asked; windows get the handles 1, 2...
#[cfg(test)]
pub static CALLS: Mutex<Vec<(u64, [u64; 8])>> = Mutex::new(Vec::new());

#[cfg(test)]
fn call(req: u64, w: &mut [u64; 8]) -> i64 {
    let mut calls = CALLS.lock().unwrap();
    calls.push((req, *w));
    if req == wb::CREATE { calls.iter().filter(|c| c.0 == req).count() as i64 } else { 0 }
}

/// Reads events for as long as the device is open.
fn dispatch() {
    let mut dev = &get().dev;
    let mut buf = vec![0u8; wb::EVENT_SIZE * 256];
    loop {
        let n = match dev.read(&mut buf) {
            Ok(0) => {
                eprintln!("justwl: the desktop closed the bridge");
                std::process::exit(1);
            }
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                eprintln!("justwl: reading the bridge: {e}");
                std::process::exit(1);
            }
        };
        for chunk in buf[..n].chunks_exact(wb::EVENT_SIZE) {
            if let Some(e) = Event::from_bytes(chunk) {
                route(e);
            }
        }
    }
}

fn route(e: Event) {
    let owner = get().owners.lock().unwrap_or_else(|e| e.into_inner()).get(&e.handle).cloned();
    let Some((inbox, surface)) = owner else { return };
    let Some(inbox) = inbox.upgrade() else { return };
    let (a, b) = (e.a as i64 as i32, e.b as i64 as i32);
    let ev = match e.kind {
        wb::EV_MOTION => Input::Motion(a, b),
        wb::EV_BUTTON => Input::Button(e.a as u32, e.b != 0),
        wb::EV_LEAVE => Input::Leave,
        wb::EV_KEY => Input::Key(e.a, e.b),
        wb::EV_SCROLL => Input::Scroll(a, b),
        wb::EV_RESIZE => Input::Resize(a, b),
        wb::EV_FOCUS => Input::Focus(e.a != 0, e.b),
        wb::EV_DRAWN => Input::Drawn,
        wb::EV_CLOSE => Input::Close,
        wb::EV_RELATIVE => Input::Relative(a, b),
        wb::EV_RESTORE => Input::Restore,
        _ => return,
    };
    inbox.push(surface, ev);
}

/// Opens a window of process `pid`'s, for toplevel `surface` of the
/// client with `inbox`: its handle (0 if the desktop said no).
pub fn create(inbox: &Arc<Inbox>, surface: u32, pid: u32, w: i32, h: i32, parent: u64, title: &str, app_id: &str, at: Option<(i32, i32)>) -> u64 {
    let lens = title.len() as u64 | (app_id.len() as u64) << 32;
    let mut a = [pid as u64, w as u64, h as u64, parent, title.as_ptr() as u64, lens, app_id.as_ptr() as u64, place_word(at)];
    let r = call(wb::CREATE, &mut a);
    if r <= 0 {
        eprintln!("justwl: no window for process {pid} ({r})");
        return 0;
    }
    let h = r as u64;
    get().owners.lock().unwrap_or_else(|e| e.into_inner()).insert(h, (Arc::downgrade(inbox), surface));
    h
}

/// A new frame of window `h`: `px` is `pw` x `ph` pixels at `scale`, of
/// which `dirty` (pixels: x, y, w, h) changed.
pub fn present(h: u64, px: &[u32], pw: i32, ph: i32, scale: i32, dirty: (i32, i32, i32, i32)) {
    if h == 0 || px.len() < (pw.max(0) as usize) * (ph.max(0) as usize) {
        return;
    }
    let pack = |a: i32, b: i32| (a as u32 as u64) | ((b as u32 as u64) << 32);
    let mut a = [h, px.as_ptr() as u64, pw as u64, ph as u64, scale as u64, pack(dirty.0, dirty.1), pack(dirty.2, dirty.3), 0];
    call(wb::PRESENT, &mut a);
}

pub fn set_title(h: u64, title: &str) {
    if h != 0 {
        call(wb::TITLE, &mut [h, title.as_ptr() as u64, title.len() as u64, 0, 0, 0, 0, 0]);
    }
}

pub fn set_parent(h: u64, parent: u64) {
    if h != 0 {
        call(wb::PARENT, &mut [h, parent, 0, 0, 0, 0, 0, 0]);
    }
}

fn place_word(at: Option<(i32, i32)>) -> u64 {
    at.map_or(wb::NO_PLACE, |(x, y)| (x as u32 as u64) | ((y as u32 as u64) << 32))
}

/// Window `h` belongs to `parent`, with its corner at `at` from that
/// one's (None: where the desktop has it).
pub fn place(h: u64, parent: u64, at: Option<(i32, i32)>) {
    if h != 0 {
        call(wb::PLACE, &mut [h, parent, place_word(at), 0, 0, 0, 0, 0]);
    }
}

pub fn set_resizable(h: u64, on: bool) {
    if h != 0 {
        call(wb::RESIZABLE, &mut [h, on as u64, 0, 0, 0, 0, 0, 0]);
    }
}

pub fn set_own_title(h: u64, on: bool) {
    if h != 0 {
        call(wb::OWN_TITLE, &mut [h, on as u64, 0, 0, 0, 0, 0, 0]);
    }
}

/// How window `h` holds the pointer (`wb::POINTER_*`).
pub fn constrain(h: u64, mode: u64) {
    if h != 0 {
        call(wb::CONSTRAIN, &mut [h, mode, 0, 0, 0, 0, 0, 0]);
    }
}

/// The client asked to move window `h` with the pointer.
pub fn request_move(h: u64) {
    if h != 0 {
        call(wb::MOVE, &mut [h, 0, 0, 0, 0, 0, 0, 0]);
    }
}

/// The program gave its window another size.
pub fn resize(h: u64, w: i32, ht: i32) {
    if h != 0 {
        call(wb::RESIZE, &mut [h, w as u64, ht as u64, 0, 0, 0, 0, 0]);
    }
}

pub fn request_minimize(h: u64, on: bool) {
    if h != 0 {
        call(wb::MINIMIZE, &mut [h, on as u64, 0, 0, 0, 0, 0, 0]);
    }
}

pub fn close(h: u64) {
    if h != 0 {
        get().owners.lock().unwrap_or_else(|e| e.into_inner()).remove(&h);
        call(wb::CLOSE, &mut [h, 0, 0, 0, 0, 0, 0, 0]);
    }
}

/// The name process `pid` runs as.
pub fn name_of(pid: u32) -> String {
    let mut buf = [0u8; 256];
    let r = call(wb::NAME, &mut [pid as u64, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0, 0]);
    if r <= 0 {
        return String::new();
    }
    String::from_utf8_lossy(&buf[..(r as usize).min(buf.len())]).into_owned()
}

/// The screen: pixels per unit, the biggest content a window should ask
/// for (units), and the number of monitors.
pub struct Info {
    pub scale: i32,
    pub largest: (i32, i32),
    pub monitors: usize,
}

pub fn info() -> Info {
    let mut a = [0u64; 8];
    if call(wb::INFO, &mut a) < 0 {
        return Info { scale: 1, largest: (1000, 700), monitors: 1 };
    }
    Info { scale: (a[0] as i32).clamp(1, justgfx::gfx::MAX_SCALE), largest: (a[1] as i32, a[2] as i32), monitors: a[3] as usize }
}

/// The monitors in units, the primary first.
pub fn monitors() -> Vec<justgfx::gfx::Rect> {
    let n = info().monitors.clamp(1, 16);
    let mut list = Vec::new();
    for i in 0..n {
        let mut a = [i as u64, 0, 0, 0, 0, 0, 0, 0];
        if call(wb::MONITOR, &mut a) >= 0 {
            list.push(justgfx::gfx::Rect::new(a[0] as i64 as i32, a[1] as i64 as i32, a[2] as i32, a[3] as i32));
        }
    }
    list
}

/// The number of justOS's clipboard's last copy (0: not known).
pub fn clip_serial() -> u64 {
    let mut a = [0u64; 8];
    if call(wb::CLIP_GET, &mut a) < 0 {
        return 0;
    }
    a[2]
}

/// The text on justOS's clipboard, and the number of its copy.
pub fn clip_get() -> (String, u64) {
    let mut buf = vec![0u8; 64 << 10];
    for _ in 0..3 {
        let mut a = [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0, 0, 0];
        let r = call(wb::CLIP_GET, &mut a);
        if r < 0 {
            break;
        }
        let n = r as usize;
        if n <= buf.len() {
            buf.truncate(n);
            return (String::from_utf8_lossy(&buf).into_owned(), a[2]);
        }
        // Longer than the room: again, with room for all of it.
        buf = vec![0u8; n.min(wb::CLIP_MAX as usize)];
    }
    (String::new(), 0)
}

/// Puts text on justOS's clipboard: the number of that copy.
pub fn clip_set(text: &str) -> u64 {
    let mut a = [text.as_ptr() as u64, text.len() as u64, 0, 0, 0, 0, 0, 0];
    if call(wb::CLIP_SET, &mut a) < 0 {
        return 0;
    }
    a[2]
}
