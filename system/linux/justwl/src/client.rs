//! The compositor proper: one client of the Wayland socket, served by a
//! thread of its own. Clients draw into shared memory (`wl_shm` pools: a
//! memfd passed with SCM_RIGHTS); on each commit the compositor copies what
//! changed, composes the surfaces of a window (the toplevel, its
//! subsurfaces, its popups) and hands the result to the desktop through
//! the bridge ([`crate::bridge`]), which shows it in a justOS window, with
//! justOS's frame: decorations are the server's (`xdg-decoration`, and
//! KDE's protocol, which GTK reads). Pointer and keyboard come back as
//! `wl_pointer` and `wl_keyboard` events, the keys through an XKB keymap
//! of our own ([`keymap`]).
//!
//! What is there: `wl_compositor`, `wl_subcompositor`, `wl_shm` (ARGB8888,
//! XRGB8888), `wl_output` (one for each monitor, the primary first, with
//! the screen's scale, for sharp HiDPI drawing), `wl_seat` with pointer and
//! keyboard, `xdg_wm_base` with toplevels and popups (placed with their
//! positioner inside the window), `wp_viewporter` (surfaces cropped and
//! scaled: Wine's windows), and the data device's selection: the
//! clipboard, shared with justOS's own (copy and paste; no drag and drop
//! yet), and pointer constraints with relative motion (a game locks the
//! pointer, a CAD program confines it to its window). A
//! toplevel's parent (`set_parent`: a dialog's window) goes to the
//! desktop, which keeps the dialog above it; so do the owner of a Windows
//! program's window and its place over it, which Wine tells with a protocol
//! of ours (`justos_placement_v1`).

use crate::bridge::{self, Inbox, Input};
use crate::keymap;
use justdk::wlbridge as wb;
use crate::sys::{self, PollFd, Shm};
use crate::wire::{self, Args, Out};
use justgfx::gfx::{self, Canvas, Rect};
use std::collections::{BTreeMap, VecDeque};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Largest window content (units), as for justOS's own programs.
const MAX_W: i32 = 2560;
const MAX_H: i32 = 1600;
/// A client whose socket stays full this long is stuck: it is let go.
const MAX_OUT: usize = 8 << 20;
/// Most pending incoming file descriptors kept per client.
const MAX_INFDS: usize = 64;

/// A lock that a panicking thread does not spoil.
struct Mutex<T>(std::sync::Mutex<T>);

impl<T> Mutex<T> {
    fn new(v: T) -> Mutex<T> {
        Mutex(std::sync::Mutex::new(v))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A window on the desktop: its handle and what it was last told.
struct Win {
    handle: u64,
    title: String,
    size: (i32, i32),
    resizable: bool,
    /// The composed content.
    frame: Canvas,
    generation: u64,
    /// The size the desktop shows it at, and whether it has the focus.
    area: (i32, i32),
    focused: bool,
    /// The client let go of it.
    ended: bool,
    /// The parent window's handle (0: none).
    parent: u64,
    /// A title row of the program's own ([`own_title`]).
    own_title: bool,
    /// What the desktop was told last.
    sent: (String, bool, u64, bool),
}

impl Win {
    fn new(title: String, w: i32, h: i32, handle: u64, parent: u64) -> Arc<Mutex<Win>> {
        Arc::new(Mutex::new(Win {
            handle,
            sent: (title.clone(), true, parent, false),
            title,
            size: (w, h),
            resizable: true,
            frame: Canvas::new_layer(w, h),
            generation: 0,
            area: (w, h),
            focused: false,
            ended: false,
            parent,
            own_title: false,
        }))
    }

    /// Tells the desktop what changed.
    fn sync(&mut self) {
        if self.handle == 0 {
            return;
        }
        if self.ended {
            bridge::close(self.handle);
            self.handle = 0;
            return;
        }
        if self.sent.0 != self.title {
            bridge::set_title(self.handle, &self.title);
            self.sent.0 = self.title.clone();
        }
        if self.sent.1 != self.resizable {
            bridge::set_resizable(self.handle, self.resizable);
            self.sent.1 = self.resizable;
        }
        if self.sent.2 != self.parent {
            bridge::set_parent(self.handle, self.parent);
            self.sent.2 = self.parent;
        }
        if self.sent.3 != self.own_title {
            bridge::set_own_title(self.handle, self.own_title);
            self.sent.3 = self.own_title;
        }
    }
}

impl Drop for Win {
    /// The window goes with the client (or its thread, should it panic).
    fn drop(&mut self) {
        bridge::close(self.handle);
    }
}

// ----------------------------------------------------------------------------
// Objects

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Iface {
    Display,
    Registry,
    Callback,
    Compositor,
    Surface,
    Region,
    Shm,
    Pool,
    Buffer,
    Subcompositor,
    Subsurface,
    WmBase,
    Positioner,
    XdgSurface,
    Toplevel,
    Popup,
    Seat,
    Pointer,
    Keyboard,
    Touch,
    Output,
    DataManager,
    DataSource,
    DataDevice,
    DataOffer,
    DecoManager,
    Deco,
    KdeManager,
    KdeDeco,
    Viewporter,
    Viewport,
    Constraints,
    LockedPointer,
    ConfinedPointer,
    RelManager,
    RelPointer,
    Dmabuf,
    DmabufFeedback,
    DmabufParams,
    Placement,
}

/// The globals, by name (index + 1), with the versions offered.
const GLOBALS: &[(&str, u32, Iface)] = &[
    ("wl_compositor", 6, Iface::Compositor),
    ("wl_subcompositor", 1, Iface::Subcompositor),
    ("wl_shm", 1, Iface::Shm),
    ("wl_output", 4, Iface::Output),
    ("wl_seat", 7, Iface::Seat),
    ("wl_data_device_manager", 3, Iface::DataManager),
    ("xdg_wm_base", 5, Iface::WmBase),
    ("zxdg_decoration_manager_v1", 1, Iface::DecoManager),
    ("org_kde_kwin_server_decoration_manager", 1, Iface::KdeManager),
    ("wp_viewporter", 1, Iface::Viewporter),
    ("zwp_pointer_constraints_v1", 1, Iface::Constraints),
    ("zwp_relative_pointer_manager_v1", 1, Iface::RelManager),
    // Ours: Wine tells which window an owned one belongs to, and where it
    // goes over it (tools/linux/wine/winewayland-placement.patch).
    ("justos_placement_v1", 1, Iface::Placement),
    // Only offered with a GPU's render node (render_node()).
    ("zwp_linux_dmabuf_v1", 4, Iface::Dmabuf),
];

/// The GPU's render node (its device number), when the kernel has one: the
/// dma-buf feedback names it, which is how EGL finds the GPU to draw with
/// (Mesa's zink, on Vulkan through venus). The frames still come here in
/// shared memory: zink shows them through Vulkan's WSI, which on justOS
/// draws into wl_shm buffers (MESA_VK_WSI_DEBUG=sw); dma-buf buffers
/// themselves are refused.
fn render_node() -> Option<u64> {
    static NODE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *NODE.get_or_init(|| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/dev/dri/renderD128").ok().map(|m| m.rdev())
    })
}

/// DRM_FORMAT_ARGB8888 and DRM_FORMAT_XRGB8888, with the linear layout:
/// the dma-buf format table (format, padding, modifier).
const DMABUF_FORMATS: [u32; 2] = [0x3432_5241, 0x3432_5258];

/// The monitors in units, the primary first.
fn screens() -> Vec<Rect> {
    bridge::monitors()
}

/// A region: rectangles added and taken away, in order.
#[derive(Clone, Default)]
struct Region(Vec<(bool, Rect)>);

impl Region {
    fn contains(&self, x: i32, y: i32) -> bool {
        let mut inside = false;
        for (add, r) in &self.0 {
            if r.contains(x, y) {
                inside = *add;
            }
        }
        inside
    }
}

/// A buffer in a pool.
#[derive(Clone)]
struct Buf {
    shm: Option<Arc<Shm>>,
    off: u64,
    w: i32,
    h: i32,
    stride: i32,
    format: u32,
}

const FORMAT_ARGB: u32 = 0;
const FORMAT_XRGB: u32 = 1;

#[derive(Clone, Copy, Default)]
struct Positioner {
    w: i32,
    h: i32,
    anchor: Rect,
    edge: u32,
    gravity: u32,
    adjust: u32,
    off: (i32, i32),
}

enum Data {
    None,
    Region(Region),
    Pool(Option<Arc<Shm>>),
    Buffer(Buf),
    Positioner(Positioner),
    /// The wl_surface an xdg_surface, toplevel, popup, subsurface or
    /// decoration belongs to.
    Surface(u32),
    Source(Vec<String>),
}

struct Obj {
    iface: Iface,
    version: u32,
    data: Data,
}

// ----------------------------------------------------------------------------
// Surfaces

#[derive(Default)]
struct Pending {
    /// attach: a buffer, or 0 to take the content away.
    buffer: Option<u32>,
    /// Damage in surface units, and in buffer pixels.
    damage: Rect,
    bdamage: Rect,
    frames: Vec<u32>,
    scale: Option<i32>,
    /// set_input_region: Some(None) is all of the surface.
    input: Option<Option<Region>>,
    /// set_opaque_region: Some(None) is none of it.
    opaque: Option<Option<Region>>,
    /// wp_viewport's source and destination (Some(None): unset).
    view_src: Option<Option<[i32; 4]>>,
    view_dst: Option<Option<(i32, i32)>>,
}

/// An xdg_surface's part of a toplevel or popup.
#[derive(Default)]
struct Xdg {
    id: u32,
    geometry: Option<Rect>,
    /// The first configure went out, and the client answered one.
    sent: bool,
    acked: bool,
}

struct Top {
    xdg: Xdg,
    id: u32,
    win: Option<Arc<Mutex<Win>>>,
    title: String,
    /// What the program calls itself (a Windows program: its file name).
    app_id: String,
    min: (i32, i32),
    max: (i32, i32),
    /// Popups, bottom to top (their surfaces).
    popups: Vec<u32>,
    /// The size last asked for (0: the client chooses).
    asked: (i32, i32),
    /// When the desktop asked for that, and the size of the window at its
    /// last commit (see [`grows_itself`]).
    asked_at: u64,
    was: (i32, i32),
    /// The program asked to be maximised (a Windows program saved so):
    /// it is told it is, filling the desktop's window.
    maximized: bool,
    /// Minimised: [`Iconic::Asked`] by the program, [`Iconic::Small`] once
    /// it drew its iconic caption (Wine's minimised window).
    iconic: Iconic,
    /// The frame a Windows program drew around its content (left, top,
    /// right, bottom, units): left out, as the desktop frames the window.
    nc: Option<[i32; 4]>,
    /// A number of its own, for the desktop (see [`next_key`]).
    key: u64,
    /// The toplevel it belongs to (`set_parent`: a dialog's window; its
    /// wl_surface, 0 for none).
    parent: u32,
    /// The toplevel that owns it, of a Windows program (0: none), and where
    /// it goes over it (None: in its middle). Not its `parent`: an owned
    /// window can draw a title row of its own.
    owner: u32,
    at: Option<(i32, i32)>,
}

/// A toplevel's minimised state ([`Top::iconic`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Iconic {
    #[default]
    No,
    Asked,
    Small,
}

/// An iconic caption (Wine's minimised window, 160x24 or so) is this small
/// at most; a window drawn bigger after it was restored by its program.
fn iconic_size(w: i32, h: i32) -> bool {
    w <= 320 && h <= 48
}

/// Keys for toplevels: never the same twice, across clients, so that the
/// desktop can tell which window a dialog belongs to.
fn next_key() -> u64 {
    static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

struct Pop {
    xdg: Xdg,
    id: u32,
    /// The parent's wl_surface.
    parent: u32,
    /// Where it is, relative to the parent's window geometry.
    rect: Rect,
    grab: bool,
}

struct Sub {
    parent: u32,
    x: i32,
    y: i32,
}

enum Role {
    None,
    /// An xdg_surface waiting for get_toplevel or get_popup.
    Xdg(Xdg),
    Top(Top),
    Popup(Pop),
    Sub(Sub),
    Cursor,
}

struct Surface {
    pend: Pending,
    /// The content: a copy of the last buffer (straight alpha), its size
    /// in pixels and the pixels per unit.
    px: Vec<u32>,
    pw: i32,
    ph: i32,
    scale: i32,
    mapped: bool,
    /// Where it takes input; None is all of it.
    input: Option<Region>,
    /// Where the client says its content is opaque: there the buffer's
    /// alpha is not looked at, as Weston does (Wine's Direct3D windows
    /// leave it at 0 in buffers that have one, and showed nothing).
    opaque: Option<Region>,
    role: Role,
    /// Its subsurfaces and itself, bottom to top.
    stack: Vec<u32>,
    /// Frame callbacks for the next time it is shown.
    frames: Vec<u32>,
    /// wp_viewport: the part of the content shown (x, y, w, h in surface
    /// units before scaling, 24.8 fixed point) and the size it is shown at
    /// (units). Unset: all of it, at its own size.
    view_src: Option<[i32; 4]>,
    view_dst: Option<(i32, i32)>,
}

impl Surface {
    fn new(id: u32) -> Surface {
        Surface {
            pend: Pending::default(),
            px: Vec::new(),
            pw: 0,
            ph: 0,
            scale: 1,
            mapped: false,
            input: None,
            opaque: None,
            role: Role::None,
            stack: vec![id],
            frames: Vec::new(),
            view_src: None,
            view_dst: None,
        }
    }

    /// The size in units: the viewport's destination, else its source,
    /// else the content's.
    fn size(&self) -> (i32, i32) {
        if let Some(d) = self.view_dst {
            return d;
        }
        if let Some([_, _, w, h]) = self.view_src {
            return ((w >> 8).max(1), (h >> 8).max(1));
        }
        (self.pw / self.scale, self.ph / self.scale)
    }

    fn viewported(&self) -> bool {
        self.view_src.is_some() || self.view_dst.is_some()
    }

    /// The part of the content shown, in its pixels (x, y, w, h).
    fn source_px(&self) -> (i32, i32, i32, i32) {
        let Some([x, y, w, h]) = self.view_src else { return (0, 0, self.pw, self.ph) };
        let k = self.scale.max(1) as i64;
        let px = |v: i32| ((v as i64 * k) >> 8) as i32;
        let (x, y) = (px(x).clamp(0, self.pw), px(y).clamp(0, self.ph));
        (x, y, px(w).clamp(1, (self.pw - x).max(1)), px(h).clamp(1, (self.ph - y).max(1)))
    }

    /// Pixels per unit the content has where it is shown (at least 1): the
    /// frame is made with as many, to keep it sharp.
    fn pixel_scale(&self) -> i32 {
        if !self.viewported() {
            return self.scale;
        }
        let (_, _, sw, _) = self.source_px();
        let (w, _) = self.size();
        ((sw + w - 1) / w.max(1)).clamp(1, gfx::MAX_SCALE)
    }

    fn xdg(&self) -> Option<&Xdg> {
        match &self.role {
            Role::Xdg(x) => Some(x),
            Role::Top(t) => Some(&t.xdg),
            Role::Popup(p) => Some(&p.xdg),
            _ => None,
        }
    }

    fn xdg_mut(&mut self) -> Option<&mut Xdg> {
        match &mut self.role {
            Role::Xdg(x) => Some(x),
            Role::Top(t) => Some(&mut t.xdg),
            Role::Popup(p) => Some(&mut p.xdg),
            _ => None,
        }
    }

    /// Where the window geometry starts on the surface: as the client set
    /// it, else inside a Windows program's own frame.
    fn geometry_offset(&self) -> (i32, i32) {
        if let Role::Top(Top { nc: Some(n), .. }) = &self.role {
            return (n[0], n[1]);
        }
        self.client_geometry_offset()
    }

    /// The window geometry's offset as the client set it: what its popups
    /// are placed from.
    fn client_geometry_offset(&self) -> (i32, i32) {
        self.xdg().and_then(|x| x.geometry).map_or((0, 0), |g| (g.x, g.y))
    }
}

/// Clamps what clients send as "everything" (INT32_MAX) to sizes that add
/// up without overflowing.
fn sane_rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    const M: i32 = 1 << 16;
    Rect::new(x.clamp(-M, M), y.clamp(-M, M), w.clamp(0, M), h.clamp(0, M))
}

fn now() -> u32 {
    crate::sys::uptime_ms() as u32
}

// ----------------------------------------------------------------------------
// A client

struct Client {
    sock: UnixStream,
    pid: u32,
    /// A Windows program (Wine): it draws a frame of its own.
    windows: bool,
    inbuf: Vec<u8>,
    infds: VecDeque<OwnedFd>,
    out: Out,
    objs: BTreeMap<u32, Obj>,
    surfs: BTreeMap<u32, Surface>,
    inbox: Arc<Inbox>,
    serial: u32,
    keymap: keymap::Keymap,
    /// The surface under the pointer (and its window), and where.
    pointer: Option<(u32, u32)>,
    /// The surface with the keyboard, and the modifiers it was last told.
    keyboard: Option<u32>,
    mods: u32,
    /// The modifiers held, as the desktop last said (`MOD_*`).
    held: u64,
    /// Frame callbacks of surfaces on no window: when to answer them.
    timers: Vec<(u64, u32)>,
    clip: Clip,
    dead: bool,
}

/// The selection (the clipboard), between this client and justOS.
struct Clip {
    /// The copy on justOS's clipboard the client was last told of (or
    /// that is its own): 0, none yet.
    told: u64,
    /// The client's data source on justOS's clipboard, if any.
    source: Option<u32>,
    /// The number of the copy the client's source made, once its text is
    /// on justOS's clipboard (from the thread that reads it).
    own: Arc<AtomicU64>,
    /// The text of the copy the client was last offered.
    text: Arc<String>,
    /// The next id for an object of ours (data offers).
    next_id: u32,
}

/// Text types a data source may offer, the best first; ours are all UTF-8.
const TEXT_TYPES: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT", "STRING"];
/// How long a transfer of the clipboard's text may take (ms).
const CLIP_TIME: u64 = 5000;

/// Serves one client until it goes.
pub fn serve(sock: UnixStream) {
    let pid = sys::peer_pid(sock.as_raw_fd());
    let inbox = match Inbox::new() {
        Ok(i) => i,
        Err(e) => return crate::warn!("client {pid}: {e}"),
    };
    let name = bridge::name_of(pid);
    client(sock, pid, inbox, &name).run();
}

fn client(sock: UnixStream, pid: u32, inbox: Arc<Inbox>, name: &str) -> Client {
    let mut objs = BTreeMap::new();
    objs.insert(1, Obj { iface: Iface::Display, version: 1, data: Data::None });
    Client {
        sock,
        pid,
        windows: name.starts_with("wine"),
        inbuf: Vec::new(),
        infds: VecDeque::new(),
        out: Out::default(),
        objs,
        surfs: BTreeMap::new(),
        inbox,
        serial: 0,
        keymap: keymap::Keymap::default(),
        pointer: None,
        keyboard: None,
        mods: 0,
        held: 0,
        timers: Vec::new(),
        clip: Clip { told: 0, source: None, own: Arc::new(AtomicU64::new(0)), text: Arc::new(String::new()), next_id: 0xff00_0000 },
        dead: false,
    }
}

impl Client {
    fn run(mut self) {
        crate::debug!("client {} connected", self.pid);
        let mut checked = crate::sys::uptime_ms();
        loop {
            let wait = match self.timers.iter().map(|t| t.0).min() {
                Some(t) => t.saturating_sub(crate::sys::uptime_ms()).clamp(1, 1000),
                None => 1000,
            };
            // Asleep until the client writes or input comes.
            let mut fds = [
                PollFd { fd: self.sock.as_raw_fd(), events: sys::POLLIN, revents: 0 },
                PollFd { fd: self.inbox.woken.as_raw_fd(), events: sys::POLLIN, revents: 0 },
            ];
            sys::wait(&mut fds, wait as i32);
            let max_fds = MAX_INFDS.saturating_sub(self.infds.len());
            let mut fds_in = Vec::new();
            let open = match sys::receive(self.sock.as_raw_fd(), &mut self.inbuf, &mut fds_in, MAX_OUT, max_fds) {
                Ok(open) => open,
                Err(e) => {
                    crate::debug!("client {}: {e}", self.pid);
                    false
                }
            };
            self.infds.extend(fds_in);
            if self.inbuf.len() > MAX_OUT || self.infds.len() > MAX_INFDS {
                self.dead = true;
            }
            if !self.dead {
                self.requests();
            }
            for (id, ev) in self.inbox.take() {
                self.input(id, ev);
            }
            self.sync_clip();
            self.fire_timers();
            self.sync_windows();
            self.flush();
            if !open || self.dead {
                break;
            }
            // The process that connected ended, but the socket stayed open:
            // a descriptor of it still in flight in another socket (Wine's
            // named pipes pass socket pairs around). Its windows go anyway.
            let now = crate::sys::uptime_ms();
            if now >= checked + 2000 {
                checked = now;
                if !crate::sys::alive(self.pid) {
                    crate::debug!("client {}: its process ended", self.pid);
                    break;
                }
            }
        }
        // The windows go with the client.
        for s in self.surfs.values() {
            if let Role::Top(t) = &s.role {
                if let Some(w) = &t.win {
                    let mut w = w.lock();
                    w.ended = true;
                    w.sync();
                }
            }
        }
        crate::debug!("client {} gone", self.pid);
    }

    /// Tells the desktop of the windows' new titles, parents and sizes.
    fn sync_windows(&mut self) {
        let mut parents = Vec::new();
        for s in self.surfs.values() {
            if let Role::Top(t) = &s.role {
                if let Some(w) = &t.win {
                    let up = if t.parent != 0 { t.parent } else { t.owner };
                    parents.push((w.clone(), self.handle_of(up)));
                }
            }
        }
        for (w, p) in parents {
            let mut w = w.lock();
            w.parent = p;
            w.sync();
        }
    }

    fn flush(&mut self) {
        if self.out.data.is_empty() {
            return;
        }
        let out = core::mem::take(&mut self.out);
        if out.data.len() > MAX_OUT || !sys::send(self.sock.as_raw_fd(), &out.data, &out.fds) {
            self.dead = true;
        }
    }

    fn next_serial(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }

    fn requests(&mut self) {
        let buf = core::mem::take(&mut self.inbuf);
        let mut at = 0;
        while let Some((obj, op, body, len)) = wire::next(&buf, at) {
            at += len;
            let body = body.to_vec();
            let mut fds = core::mem::take(&mut self.infds);
            {
                let mut a = Args::new(&body, &mut fds);
                self.request(obj, op, &mut a);
            }
            self.infds = fds;
            if self.out.fds.len() >= 8 {
                self.flush();
            }
            if self.dead {
                return;
            }
        }
        // Keep the start of a message that is not all there yet.
        self.inbuf = buf[at..].to_vec();
    }

    fn iface(&self, id: u32) -> Option<Iface> {
        self.objs.get(&id).map(|o| o.iface)
    }

    fn version(&self, id: u32) -> u32 {
        self.objs.get(&id).map_or(1, |o| o.version)
    }

    fn add(&mut self, id: u32, iface: Iface, version: u32, data: Data) {
        if id != 0 {
            self.objs.insert(id, Obj { iface, version, data });
        }
    }

    /// The client destroyed `id`: it may use the number again.
    fn destroyed(&mut self, id: u32) {
        self.objs.remove(&id);
        self.out.event(1, 1).uint(id);
    }

    /// A protocol error: the client is told and let go.
    fn error(&mut self, obj: u32, code: u32, msg: &str) {
        crate::warn!("client {}: {msg}", self.pid);
        self.out.event(1, 0).object(obj).uint(code).string(msg);
        self.dead = true;
    }

    fn objects_of(&self, iface: Iface) -> Vec<(u32, u32)> {
        self.objs.iter().filter(|(_, o)| o.iface == iface).map(|(&id, o)| (id, o.version)).collect()
    }

    fn surface_of(&self, id: u32) -> Option<u32> {
        match self.objs.get(&id)?.data {
            Data::Surface(s) => Some(s),
            _ => None,
        }
    }

    // ------------------------------------------------------------------------
    // Requests

    fn request(&mut self, obj: u32, op: u16, a: &mut Args<'_>) {
        let Some(iface) = self.iface(obj) else {
            // A request to an object the client just destroyed: nothing to do.
            return;
        };
        let ver = self.version(obj);
        match (iface, op) {
            // wl_display
            (Iface::Display, 0) => {
                let cb = a.uint();
                self.out.event(cb, 0).uint(self.serial);
                self.out.event(1, 1).uint(cb);
            }
            (Iface::Display, 1) => {
                let id = a.uint();
                self.add(id, Iface::Registry, 1, Data::None);
                for (i, (name, v, kind)) in GLOBALS.iter().enumerate() {
                    if *kind == Iface::Dmabuf && render_node().is_none() {
                        continue;
                    }
                    self.out.event(id, 0).uint(i as u32 + 1).string(name).uint(*v);
                }
                // A wl_output more for each monitor after the primary, named
                // after the fixed globals.
                for i in 1..screens().len() {
                    self.out.event(id, 0).uint((GLOBALS.len() + i) as u32).string("wl_output").uint(4);
                }
            }
            // wl_registry.bind
            (Iface::Registry, 0) => {
                let name = a.uint();
                let _iface = a.text();
                let v = a.uint();
                let id = a.uint();
                let monitor = (name as usize).checked_sub(GLOBALS.len()).filter(|&i| i > 0 && i < screens().len());
                match (GLOBALS.get((name as usize).wrapping_sub(1)), monitor) {
                    (Some(&(_, max, kind)), _) => self.bind(id, kind, v.clamp(1, max)),
                    (None, Some(i)) => {
                        let v = v.clamp(1, 4);
                        self.add(id, Iface::Output, v, Data::None);
                        self.send_output(id, v, i);
                    }
                    (None, None) => self.error(obj, 0, "no such global"),
                }
            }
            // wl_compositor
            (Iface::Compositor, 0) => {
                let id = a.uint();
                self.add(id, Iface::Surface, ver, Data::None);
                self.surfs.insert(id, Surface::new(id));
            }
            (Iface::Compositor, 1) => {
                let id = a.uint();
                self.add(id, Iface::Region, 1, Data::Region(Region::default()));
            }
            // wl_region
            (Iface::Region, 0) => self.destroyed(obj),
            (Iface::Region, 1 | 2) => {
                let r = sane_rect(a.int(), a.int(), a.int(), a.int());
                if let Some(Obj { data: Data::Region(reg), .. }) = self.objs.get_mut(&obj) {
                    reg.0.push((op == 1, r));
                }
            }
            (Iface::Surface, _) => self.surface_request(obj, op, a),
            // wl_shm
            (Iface::Shm, 0) => {
                let id = a.uint();
                let fd = a.fd();
                let _size = a.int();
                let shm = fd.map(|f| Arc::new(Shm::new(f)));
                self.add(id, Iface::Pool, 1, Data::Pool(shm));
            }
            (Iface::Shm, 1) => self.destroyed(obj),
            // wl_shm_pool
            (Iface::Pool, 0) => {
                let id = a.uint();
                let (off, w, h, stride, format) = (a.int(), a.int(), a.int(), a.int(), a.uint());
                let shm = match &self.objs.get(&obj).map(|o| &o.data) {
                    Some(Data::Pool(s)) => s.clone(),
                    _ => None,
                };
                let ok = off >= 0 && w > 0 && h > 0 && stride >= w.saturating_mul(4) && w <= MAX_W * 4 && h <= MAX_H * 4;
                if !ok || (format != FORMAT_ARGB && format != FORMAT_XRGB) {
                    return self.error(obj, 0, "bad buffer");
                }
                self.add(id, Iface::Buffer, 1, Data::Buffer(Buf { shm, off: off as u64, w, h, stride, format }));
            }
            (Iface::Pool, 1) => self.destroyed(obj),
            (Iface::Pool, 2) => {
                // The memfd grew: map all of it.
                if let Some(Obj { data: Data::Pool(Some(s)), .. }) = self.objs.get(&obj) {
                    s.remap();
                }
            }
            (Iface::Buffer, 0) => self.destroyed(obj),
            // wl_subcompositor
            (Iface::Subcompositor, 0) => self.destroyed(obj),
            (Iface::Subcompositor, 1) => {
                let (id, surf, parent) = (a.uint(), a.uint(), a.uint());
                if !self.surfs.contains_key(&surf) || !self.surfs.contains_key(&parent) || surf == parent {
                    return self.error(obj, 0, "bad subsurface");
                }
                self.add(id, Iface::Subsurface, 1, Data::Surface(surf));
                if let Some(s) = self.surfs.get_mut(&surf) {
                    s.role = Role::Sub(Sub { parent, x: 0, y: 0 });
                }
                if let Some(p) = self.surfs.get_mut(&parent) {
                    p.stack.push(surf);
                }
            }
            (Iface::Subsurface, _) => self.subsurface_request(obj, op, a),
            // xdg_wm_base
            (Iface::WmBase, 0) => self.destroyed(obj),
            (Iface::WmBase, 1) => {
                let id = a.uint();
                self.add(id, Iface::Positioner, 1, Data::Positioner(Positioner::default()));
            }
            (Iface::WmBase, 2) => {
                let (id, surf) = (a.uint(), a.uint());
                let Some(s) = self.surfs.get_mut(&surf) else { return self.error(obj, 0, "no surface") };
                s.role = Role::Xdg(Xdg { id, ..Xdg::default() });
                self.add(id, Iface::XdgSurface, ver, Data::Surface(surf));
            }
            (Iface::WmBase, 3) => {} // pong
            (Iface::Positioner, 0) => self.destroyed(obj),
            (Iface::Positioner, _) => {
                if let Some(Obj { data: Data::Positioner(p), .. }) = self.objs.get_mut(&obj) {
                    match op {
                        1 => (p.w, p.h) = (a.int().clamp(0, MAX_W), a.int().clamp(0, MAX_H)),
                        2 => p.anchor = sane_rect(a.int(), a.int(), a.int(), a.int()),
                        3 => p.edge = a.uint(),
                        4 => p.gravity = a.uint(),
                        5 => p.adjust = a.uint(),
                        6 => p.off = (a.int().clamp(-65536, 65536), a.int().clamp(-65536, 65536)),
                        _ => {}
                    }
                }
            }
            (Iface::XdgSurface, _) => self.xdg_surface_request(obj, op, a),
            (Iface::Toplevel, _) => self.toplevel_request(obj, op, a),
            (Iface::Popup, _) => self.popup_request(obj, op, a),
            // wl_seat
            (Iface::Seat, 0) => {
                let id = a.uint();
                self.add(id, Iface::Pointer, ver, Data::None);
            }
            (Iface::Seat, 1) => {
                let id = a.uint();
                self.add(id, Iface::Keyboard, ver, Data::None);
                self.send_keymap(id);
                if ver >= 4 {
                    // justOS repeats keys itself.
                    self.out.event(id, 5).int(0).int(0);
                }
                if let Some(s) = self.keyboard {
                    let serial = self.next_serial();
                    self.out.event(id, 1).uint(serial).object(s).array(&[]);
                    self.out.event(id, 4).uint(serial).uint(self.mods).uint(0).uint(0).uint(0);
                }
            }
            (Iface::Seat, 2) => {
                let id = a.uint();
                self.add(id, Iface::Touch, ver, Data::None);
            }
            (Iface::Seat, 3) | (Iface::Pointer, 1) | (Iface::Keyboard, 0) | (Iface::Touch, 0) | (Iface::Output, 0) => {
                self.destroyed(obj)
            }
            (Iface::Pointer, 0) => {
                let (_serial, surf) = (a.uint(), a.uint());
                if let Some(s) = self.surfs.get_mut(&surf) {
                    if matches!(s.role, Role::None) {
                        s.role = Role::Cursor;
                    }
                }
            }
            // The data device: the selection (the clipboard).
            (Iface::DataManager, 0) => {
                let id = a.uint();
                self.add(id, Iface::DataSource, ver, Data::Source(Vec::new()));
            }
            (Iface::DataManager, 1) => {
                let (id, _seat) = (a.uint(), a.uint());
                self.add(id, Iface::DataDevice, ver, Data::None);
            }
            (Iface::DataSource, 0) => {
                let mime = a.text();
                if let Some(Obj { data: Data::Source(m), .. }) = self.objs.get_mut(&obj) {
                    m.push(mime);
                }
            }
            (Iface::DataSource, 1) => {
                if self.clip.source == Some(obj) {
                    self.clip.source = None;
                }
                self.destroyed(obj);
            }
            (Iface::DataDevice, 1) => {
                let (source, _serial) = (a.uint(), a.uint());
                self.set_selection(source);
            }
            (Iface::DataDevice, 2) => self.destroyed(obj),
            (Iface::DataOffer, 1) => {
                let _mime = a.text();
                if let Some(fd) = a.fd() {
                    let text = self.clip.text.clone();
                    std::thread::spawn(move || {
                        sys::write_all(fd.as_raw_fd(), text.as_bytes(), CLIP_TIME);
                    });
                }
            }
            // Ours: no delete_id.
            (Iface::DataOffer, 2) => {
                self.objs.remove(&obj);
            }
            (Iface::DataSource, _) | (Iface::DataDevice, _) | (Iface::DataOffer, _) => {}
            // Decorations: always the server's.
            // wp_viewporter
            (Iface::Viewporter, 0) => self.destroyed(obj),
            (Iface::Viewporter, 1) => {
                let (id, surf) = (a.uint(), a.uint());
                if !self.surfs.contains_key(&surf) {
                    return self.error(obj, 0, "no surface");
                }
                self.add(id, Iface::Viewport, 1, Data::Surface(surf));
            }
            (Iface::Viewport, _) => self.viewport_request(obj, op, a),
            // zwp_linux_dmabuf_v1: destroy, create_params,
            // get_default_feedback, get_surface_feedback.
            (Iface::Dmabuf, 0) => self.destroyed(obj),
            (Iface::Dmabuf, 1) => {
                let id = a.uint();
                self.add(id, Iface::DmabufParams, ver, Data::None);
            }
            (Iface::Dmabuf, 2 | 3) => {
                let id = a.uint();
                self.add(id, Iface::DmabufFeedback, ver, Data::None);
                self.send_dmabuf_feedback(id);
            }
            (Iface::DmabufFeedback, 0) => self.destroyed(obj),
            // zwp_linux_buffer_params_v1: the planes' descriptors are let
            // go; a buffer is never made (see render_node()).
            (Iface::DmabufParams, 0) => self.destroyed(obj),
            (Iface::DmabufParams, 1) => drop(a.fd()),
            (Iface::DmabufParams, 2) => {
                self.out.event(obj, 1); // failed
            }
            (Iface::DmabufParams, 3) => {
                return self.error(obj, 7, "dma-buf buffers are not taken: draw into wl_shm");
            }
            // zwp_pointer_constraints_v1: a game locks the pointer (it then
            // gets only relative motion), a CAD program confines it to its
            // window. The desktop does it, for the whole window.
            (Iface::Constraints, 0) => self.destroyed(obj),
            (Iface::Constraints, 1 | 2) => {
                let (id, surf) = (a.uint(), a.uint());
                let (iface, mode) = match op {
                    1 => (Iface::LockedPointer, wb::POINTER_LOCKED),
                    _ => (Iface::ConfinedPointer, wb::POINTER_CONFINED),
                };
                if !self.surfs.contains_key(&surf) {
                    return self.error(obj, 0, "no surface");
                }
                self.add(id, iface, 1, Data::Surface(surf));
                self.constrain(surf, mode);
                self.out.event(id, 0); // locked / confined
            }
            (Iface::LockedPointer | Iface::ConfinedPointer, 0) => {
                if let Some(surf) = self.surface_of(obj) {
                    self.constrain(surf, wb::POINTER_FREE);
                }
                self.destroyed(obj);
            }
            (Iface::LockedPointer | Iface::ConfinedPointer, _) => {}
            // zwp_relative_pointer_manager_v1
            (Iface::RelManager, 0) | (Iface::RelPointer, 0) => self.destroyed(obj),
            (Iface::RelManager, 1) => {
                let id = a.uint();
                self.add(id, Iface::RelPointer, 1, Data::None);
            }
            (Iface::RelManager, _) | (Iface::RelPointer, _) => {}
            // justos_placement_v1: place, center.
            (Iface::Placement, 0 | 1) => {
                let (surf, owner) = (a.uint(), a.uint());
                let at = (op == 0).then(|| (a.int(), a.int()));
                self.place_owned(surf, owner, at);
            }
            (Iface::Placement, _) => {}
            (Iface::DecoManager, 0) => self.destroyed(obj),
            (Iface::DecoManager, 1) => {
                let (id, top) = (a.uint(), a.uint());
                let surf = self.surface_of(top).unwrap_or(0);
                self.add(id, Iface::Deco, 1, Data::Surface(surf));
                self.out.event(id, 0).uint(2);
                self.reconfigure_shown(surf);
            }
            (Iface::Deco, 0) => self.destroyed(obj),
            (Iface::Deco, _) => {
                self.out.event(obj, 0).uint(2);
                let surf = self.surface_of(obj).unwrap_or(0);
                self.reconfigure_shown(surf);
            }
            (Iface::KdeManager, 0) => {
                let (id, surf) = (a.uint(), a.uint());
                self.add(id, Iface::KdeDeco, 1, Data::Surface(surf));
                self.out.event(id, 0).uint(2);
            }
            (Iface::KdeDeco, 0) => self.destroyed(obj),
            (Iface::KdeDeco, _) => {
                // request_mode: the mode stays the server's, as the
                // decoration was told when it was made. Nothing changed, so
                // nothing is confirmed: told it again, Firefox asks again,
                // thousands of times a second for as long as it runs.
                let _mode = a.uint();
            }
            _ => crate::debug!("client {}: {:?} request {op} ignored", self.pid, iface),
        }
        if a.bad {
            self.error(obj, 1, "malformed request");
        }
    }

    fn bind(&mut self, id: u32, kind: Iface, v: u32) {
        self.add(id, kind, v, Data::None);
        match kind {
            Iface::Shm => {
                self.out.event(id, 0).uint(FORMAT_ARGB);
                self.out.event(id, 0).uint(FORMAT_XRGB);
            }
            Iface::Seat => {
                self.out.event(id, 0).uint(3); // pointer and keyboard
                if v >= 2 {
                    self.out.event(id, 1).string("seat0");
                }
            }
            Iface::Output => self.send_output(id, v, 0),
            Iface::KdeManager => {
                self.out.event(id, 0).uint(2); // default mode: the server's
            }
            _ => {}
        }
    }

    /// A dma-buf feedback: the render node as the main device, with one
    /// tranche of the linear ARGB and XRGB formats.
    fn send_dmabuf_feedback(&mut self, id: u32) {
        let dev = render_node().unwrap_or(0).to_le_bytes();
        let mut table = Vec::new();
        for f in DMABUF_FORMATS {
            table.extend_from_slice(&f.to_le_bytes());
            table.extend_from_slice(&[0; 4]);
            table.extend_from_slice(&0u64.to_le_bytes());
        }
        let Some(d) = sys::memfd_with("dmabuf-formats", &table) else {
            crate::warn!("client {}: no memory for the dma-buf formats", self.pid);
            return;
        };
        let indices: Vec<u8> = (0..DMABUF_FORMATS.len() as u16).flat_map(|i| i.to_le_bytes()).collect();
        self.out.event(id, 1).fd(d).uint(table.len() as u32); // format_table
        self.out.event(id, 2).array(&dev); // main_device
        self.out.event(id, 4).array(&dev); // tranche_target_device
        self.out.event(id, 5).array(&indices); // tranche_formats
        self.out.event(id, 6).uint(0); // tranche_flags
        self.out.event(id, 3); // tranche_done
        self.out.event(id, 0); // done
    }

    /// What wl_output `id` (of version `v`) says about monitor `i`: where
    /// it is (in units), its size and its scale.
    fn send_output(&mut self, id: u32, v: u32, i: usize) {
        let k = bridge::info().scale;
        let all = screens();
        let r = all.get(i).or(all.first()).copied().unwrap_or(Rect::new(0, 0, 1024 / k, 768 / k));
        let (pw, ph) = (r.w * k, r.h * k);
        // About 96 dots per inch at one pixel per unit.
        let (mw, mh) = (pw * 254 / 96 / 10 / k, ph * 254 / 96 / 10 / k);
        self.out.event(id, 0).int(r.x).int(r.y).int(mw).int(mh).int(0).string("justOS").string("Display").int(0);
        self.out.event(id, 1).uint(3).int(pw).int(ph).int(60_000);
        if v >= 2 {
            self.out.event(id, 3).int(k);
        }
        if v >= 4 {
            self.out.event(id, 4).string(&format!("justOS-{}", i + 1));
            self.out.event(id, 5).string("justOS display");
        }
        if v >= 2 {
            self.out.event(id, 2);
        }
    }

    fn send_keymap(&mut self, kb: u32) {
        let text = self.keymap.text();
        let Some(d) = sys::memfd_with("xkb-keymap", &text) else {
            crate::warn!("client {}: no memory for the keymap", self.pid);
            return;
        };
        self.out.event(kb, 0).uint(1).fd(d).uint(text.len() as u32);
    }

    fn surface_request(&mut self, id: u32, op: u16, a: &mut Args<'_>) {
        if op == 0 {
            self.destroy_surface(id);
            return self.destroyed(id);
        }
        if op == 3 {
            let cb = a.uint();
            self.add(cb, Iface::Callback, 1, Data::None);
            if let Some(s) = self.surfs.get_mut(&id) {
                s.pend.frames.push(cb);
            }
            return;
        }
        let input = if op == 4 || op == 5 {
            let r = a.uint();
            Some(match self.objs.get(&r).map(|o| &o.data) {
                Some(Data::Region(reg)) => Some(reg.clone()),
                _ => None,
            })
        } else {
            None
        };
        let buffer = if op == 1 { Some(a.uint()) } else { None };
        let Some(s) = self.surfs.get_mut(&id) else { return };
        match op {
            1 => {
                let _ = (a.int(), a.int());
                s.pend.buffer = buffer;
            }
            2 => s.pend.damage = s.pend.damage.union(&sane_rect(a.int(), a.int(), a.int(), a.int())),
            4 => s.pend.opaque = input,
            5 => s.pend.input = input,
            6 => self.commit(id),
            7 => {
                let _ = a.int(); // transforms are not supported: drawn as is
            }
            8 => s.pend.scale = Some(a.int().clamp(1, gfx::MAX_SCALE)),
            9 => s.pend.bdamage = s.pend.bdamage.union(&sane_rect(a.int(), a.int(), a.int(), a.int())),
            10 => {
                let _ = (a.int(), a.int());
            }
            _ => {}
        }
    }

    /// wp_viewport: what part of the surface's content to show, and at what
    /// size; both take effect on the surface's next commit.
    fn viewport_request(&mut self, obj: u32, op: u16, a: &mut Args<'_>) {
        let Some(surf) = self.surface_of(obj) else { return };
        if op == 0 {
            self.destroyed(obj);
        }
        let Some(s) = self.surfs.get_mut(&surf) else { return };
        match op {
            0 => {
                s.pend.view_src = Some(None);
                s.pend.view_dst = Some(None);
            }
            1 => {
                let r = [a.int(), a.int(), a.int(), a.int()];
                const UNSET: i32 = -256; // -1.0
                if r == [UNSET; 4] {
                    s.pend.view_src = Some(None);
                } else if r[0] >= 0 && r[1] >= 0 && r[2] > 0 && r[3] > 0 {
                    s.pend.view_src = Some(Some(r));
                }
            }
            2 => {
                let (w, h) = (a.int(), a.int());
                if (w, h) == (-1, -1) {
                    s.pend.view_dst = Some(None);
                } else if w > 0 && h > 0 {
                    s.pend.view_dst = Some(Some((w.min(MAX_W), h.min(MAX_H))));
                }
            }
            _ => {}
        }
    }

    fn subsurface_request(&mut self, obj: u32, op: u16, a: &mut Args<'_>) {
        let Some(surf) = self.surface_of(obj) else { return };
        match op {
            0 => {
                let root = self.root(surf);
                self.unparent(surf);
                if let Some(s) = self.surfs.get_mut(&surf) {
                    s.role = Role::None;
                }
                self.destroyed(obj);
                if let Some(t) = root {
                    self.compose(t, None);
                }
            }
            1 => {
                let (x, y) = (a.int(), a.int());
                if let Some(Surface { role: Role::Sub(b), .. }) = self.surfs.get_mut(&surf) {
                    (b.x, b.y) = (x.clamp(-MAX_W, MAX_W), y.clamp(-MAX_H, MAX_H));
                }
            }
            2 | 3 => {
                let sibling = a.uint();
                let Some(Surface { role: Role::Sub(b), .. }) = self.surfs.get(&surf) else { return };
                let parent = b.parent;
                if let Some(p) = self.surfs.get_mut(&parent) {
                    p.stack.retain(|&c| c != surf);
                    let at = p.stack.iter().position(|&c| c == sibling).unwrap_or(p.stack.len().saturating_sub(1));
                    let at = if op == 2 { at + 1 } else { at };
                    p.stack.insert(at.min(p.stack.len()), surf);
                }
            }
            _ => {} // sync and desync: every commit shows at once here
        }
    }

    fn xdg_surface_request(&mut self, obj: u32, op: u16, a: &mut Args<'_>) {
        let Some(surf) = self.surface_of(obj) else { return };
        match op {
            0 => self.destroyed(obj),
            1 => {
                let id = a.uint();
                let ver = self.version(obj);
                self.add(id, Iface::Toplevel, ver, Data::Surface(surf));
                let Some(s) = self.surfs.get_mut(&surf) else { return };
                let xdg = match core::mem::replace(&mut s.role, Role::None) {
                    Role::Xdg(x) => x,
                    _ => Xdg { id: obj, ..Xdg::default() },
                };
                s.role = Role::Top(Top {
                    xdg,
                    id,
                    win: None,
                    title: String::new(),
                    app_id: String::new(),
                    min: (0, 0),
                    max: (0, 0),
                    popups: Vec::new(),
                    asked: (0, 0),
                    asked_at: 0,
                    was: (0, 0),
                    maximized: false,
                    iconic: Iconic::No,
                    nc: None,
                    key: next_key(),
                    parent: 0,
                    owner: 0,
                    at: None,
                });
            }
            2 => {
                let (id, parent_xdg, positioner) = (a.uint(), a.uint(), a.uint());
                let ver = self.version(obj);
                self.add(id, Iface::Popup, ver, Data::Surface(surf));
                let parent = self.surface_of(parent_xdg).unwrap_or(0);
                let pos = match self.objs.get(&positioner).map(|o| &o.data) {
                    Some(Data::Positioner(p)) => *p,
                    _ => Positioner::default(),
                };
                let rect = self.place(parent, &pos);
                let Some(s) = self.surfs.get_mut(&surf) else { return };
                let xdg = match core::mem::replace(&mut s.role, Role::None) {
                    Role::Xdg(x) => x,
                    _ => Xdg { id: obj, ..Xdg::default() },
                };
                s.role = Role::Popup(Pop { xdg, id, parent, rect, grab: false });
                if let Some(t) = self.root(surf) {
                    if let Some(Surface { role: Role::Top(top), .. }) = self.surfs.get_mut(&t) {
                        top.popups.push(surf);
                    }
                }
            }
            3 => {
                let g = sane_rect(a.int(), a.int(), a.int(), a.int());
                if let Some(x) = self.surfs.get_mut(&surf).and_then(|s| s.xdg_mut()) {
                    if !g.is_empty() {
                        x.geometry = Some(g);
                    }
                }
            }
            4 => {
                let _serial = a.uint();
                if let Some(x) = self.surfs.get_mut(&surf).and_then(|s| s.xdg_mut()) {
                    x.acked = true;
                }
            }
            _ => {}
        }
    }

    fn toplevel_request(&mut self, obj: u32, op: u16, a: &mut Args<'_>) {
        let Some(surf) = self.surface_of(obj) else { return };
        let Some(Surface { role: Role::Top(t), .. }) = self.surfs.get_mut(&surf) else {
            if op == 0 {
                self.destroyed(obj);
            }
            return;
        };
        match op {
            0 => {
                if let Some(w) = t.win.take() {
                    w.lock().ended = true;
                }
                let up = t.parent;
                let xdg = core::mem::take(&mut t.xdg);
                if let Some(s) = self.surfs.get_mut(&surf) {
                    s.role = Role::Xdg(xdg);
                }
                self.orphan(surf, up);
                if self.keyboard == Some(surf) {
                    self.keyboard = None;
                }
                if self.pointer.is_some_and(|p| p.1 == surf) {
                    self.pointer = None;
                }
                self.destroyed(obj);
            }
            1 => {
                let p = a.uint();
                let parent = match self.objs.get(&p) {
                    Some(Obj { iface: Iface::Toplevel, data: Data::Surface(s), .. }) => *s,
                    _ => 0,
                };
                self.set_parent(surf, parent);
            }
            2 => {
                t.title = plain_title(&a.text());
                if let Some(w) = &t.win {
                    w.lock().title = t.title.clone();
                }
            }
            3 => {
                t.app_id = a.text();
                self.update_own_title(surf);
            }
            7 => {
                t.max = (a.int(), a.int());
                self.update_resizable(surf);
            }
            8 => {
                t.min = (a.int(), a.int());
                self.update_resizable(surf);
            }
            // move: a press on a title row the program drew itself; the
            // desktop moves the window from there.
            5 => {
                if let Some(w) = &t.win {
                    bridge::request_move(w.lock().handle);
                }
            }
            // maximise, unmaximise: a Windows program takes a size only
            // in a state, and keeps its own while it thinks it is
            // maximised; it is maximised within the desktop's window.
            9 | 10 => {
                let on = op == 9;
                if t.maximized != on {
                    t.maximized = on;
                    if t.xdg.sent {
                        self.reconfigure(surf);
                    }
                }
            }
            // minimise (a Windows program's own button, or one that starts
            // minimised): the desktop minimises the window, and tells when
            // it comes back (`Input::Restore`).
            13 => {
                crate::debug!("minimise asked ({:?}, window: {})", t.iconic, t.win.is_some());
                if t.iconic == Iconic::No {
                    t.iconic = Iconic::Asked;
                    if let Some(w) = &t.win {
                        bridge::request_minimize(w.lock().handle, true);
                    }
                }
            }
            // resize, fullscreen: the desktop's frame does these.
            _ => {}
        }
    }

    /// Toplevel `surf` belongs to toplevel `parent` now (0: to none), here
    /// and on the desktop, which keeps it above that one. A loop is not
    /// made: a toplevel cannot belong to one of its own.
    fn set_parent(&mut self, surf: u32, parent: u32) {
        let mut key = match self.surfs.get(&parent).map(|s| &s.role) {
            Some(Role::Top(t)) => t.key,
            _ => 0,
        };
        let mut up = parent;
        for _ in 0..64 {
            match self.surfs.get(&up).map(|s| &s.role) {
                _ if up == surf => {
                    key = 0;
                    break;
                }
                Some(Role::Top(t)) => up = t.parent,
                _ => break,
            }
        }
        let parent = if key == 0 { 0 } else { parent };
        if let Some(Surface { role: Role::Top(t), .. }) = self.surfs.get_mut(&surf) {
            if t.parent != parent {
                crate::debug!("toplevel {surf} belongs to {parent}");
            }
            t.parent = parent;
        }
        self.update_own_title(surf);
    }

    /// The window's handle of toplevel `surf`, when it is on the desktop.
    fn handle_of(&self, surf: u32) -> u64 {
        match self.surfs.get(&surf).map(|s| &s.role) {
            Some(Role::Top(t)) => t.win.as_ref().map_or(0, |w| w.lock().handle),
            _ => 0,
        }
    }

    /// Toplevel `surf` of a Windows program is owned by toplevel `owner`,
    /// and goes to `at` over it.
    fn place_owned(&mut self, surf: u32, owner: u32, at: Option<(i32, i32)>) {
        let parent = self.handle_of(owner);
        let Some(Surface { role: Role::Top(t), .. }) = self.surfs.get_mut(&surf) else { return };
        if surf == owner {
            return;
        }
        crate::debug!("toplevel {surf} is owned by {owner}, at {at:?}");
        (t.owner, t.at) = (owner, at);
        if let Some(w) = t.win.clone().filter(|_| parent != 0) {
            let mut w = w.lock();
            (w.parent, w.sent.2) = (parent, parent);
            bridge::place(w.handle, parent, at);
        }
    }

    /// Toplevel `owner` is on the desktop, as window `handle`: the ones it
    /// owns that are there already (it came later, or was hidden) are told.
    fn adopt(&mut self, owner: u32, handle: u64) {
        for s in self.surfs.values() {
            let Role::Top(Top { win: Some(w), owner: o, at, parent: 0, .. }) = &s.role else { continue };
            if *o != owner {
                continue;
            }
            let mut w = w.lock();
            // One that had its place stays there.
            let at = if w.parent == 0 { *at } else { None };
            (w.parent, w.sent.2) = (handle, handle);
            bridge::place(w.handle, handle, at);
        }
    }

    /// Toplevel `surf` went, and `up` was its parent: the toplevels that
    /// belonged to it belong to that one now, as xdg-shell says.
    fn orphan(&mut self, surf: u32, up: u32) {
        let kids: Vec<u32> =
            self.surfs.iter().filter(|(_, s)| matches!(&s.role, Role::Top(t) if t.parent == surf)).map(|(&id, _)| id).collect();
        for k in kids {
            self.set_parent(k, up);
        }
    }

    fn update_resizable(&mut self, surf: u32) {
        if let Some(Surface { role: Role::Top(t), .. }) = self.surfs.get(&surf) {
            // A Windows window that cannot be resized has a thinner frame
            // (a dialog's 3 pixels, a sizing frame's 4).
            let fixed = (t.min.0 > 0 && t.min == t.max) || t.nc.is_some_and(|n| n[0] < 4);
            if let Some(w) = &t.win {
                w.lock().resizable = !fixed;
            }
        }
    }

    /// Whether a toplevel draws a title row of its own: a main window (no
    /// parent) of a Windows program known to draw one ([`OWN_TITLE`]),
    /// with no Windows frame on it.
    fn update_own_title(&mut self, surf: u32) {
        if let Some(Surface { role: Role::Top(t), .. }) = self.surfs.get(&surf) {
            let own = self.windows && t.nc.is_none() && t.parent == 0 && own_title(&t.app_id);
            if let Some(w) = &t.win {
                w.lock().own_title = own;
            }
        }
    }

    fn popup_request(&mut self, obj: u32, op: u16, a: &mut Args<'_>) {
        let Some(surf) = self.surface_of(obj) else { return };
        match op {
            0 => {
                self.close_popup(surf);
                self.destroyed(obj);
            }
            1 => {
                let _ = (a.uint(), a.uint());
                if let Some(Surface { role: Role::Popup(p), .. }) = self.surfs.get_mut(&surf) {
                    p.grab = true;
                }
                // Keys go to the menu now.
                self.focus_keyboard(Some(surf));
            }
            2 => {
                let (positioner, token) = (a.uint(), a.uint());
                let pos = match self.objs.get(&positioner).map(|o| &o.data) {
                    Some(Data::Positioner(p)) => *p,
                    _ => Positioner::default(),
                };
                let parent = match self.surfs.get(&surf) {
                    Some(Surface { role: Role::Popup(p), .. }) => p.parent,
                    _ => return,
                };
                let rect = self.place(parent, &pos);
                if let Some(Surface { role: Role::Popup(p), .. }) = self.surfs.get_mut(&surf) {
                    p.rect = rect;
                    self.out.event(obj, 2).uint(token);
                }
                self.configure_popup(surf);
            }
            _ => {}
        }
    }

    /// A popup goes: off its window, and the keyboard back to what is below.
    fn close_popup(&mut self, surf: u32) {
        let root = self.root(surf);
        if let Some(s) = self.surfs.get_mut(&surf) {
            let xdg = match core::mem::replace(&mut s.role, Role::None) {
                Role::Popup(p) => p.xdg,
                other => {
                    s.role = other;
                    return;
                }
            };
            s.role = Role::Xdg(xdg);
        }
        if let Some(t) = root {
            if let Some(Surface { role: Role::Top(top), .. }) = self.surfs.get_mut(&t) {
                top.popups.retain(|&p| p != surf);
            }
            if self.keyboard == Some(surf) {
                let next = self.keyboard_target(t);
                self.focus_keyboard(Some(next));
            }
            if self.pointer.is_some_and(|p| p.0 == surf) {
                self.pointer = None;
            }
            self.compose(t, None);
        }
    }

    fn destroy_surface(&mut self, id: u32) {
        let root = self.root(id);
        let mut up = None;
        if let Some(Surface { role: Role::Top(t), .. }) = self.surfs.get(&id) {
            if let Some(w) = &t.win {
                w.lock().ended = true;
            }
            up = Some(t.parent);
        }
        if matches!(self.surfs.get(&id).map(|s| &s.role), Some(Role::Popup(_))) {
            self.close_popup(id);
        }
        self.unparent(id);
        // Its subsurfaces lose their parent.
        let children: Vec<u32> = self.surfs.get(&id).map_or(Vec::new(), |s| s.stack.iter().copied().filter(|&c| c != id).collect());
        for c in children {
            if let Some(s) = self.surfs.get_mut(&c) {
                s.role = Role::None;
            }
        }
        if let Some(s) = self.surfs.remove(&id) {
            for cb in s.frames.into_iter().chain(s.pend.frames) {
                self.objs.remove(&cb);
            }
        }
        if let Some(up) = up {
            self.orphan(id, up);
        }
        // Its number may be another surface's next.
        for s in self.surfs.values_mut() {
            match &mut s.role {
                Role::Top(t) if t.owner == id => t.owner = 0,
                _ => {}
            }
        }
        if self.keyboard == Some(id) {
            self.keyboard = None;
        }
        if self.pointer.is_some_and(|p| p.0 == id || p.1 == id) {
            self.pointer = None;
        }
        if let Some(t) = root.filter(|&t| t != id) {
            self.compose(t, None);
        }
    }

    /// Takes a subsurface out of its parent's stack.
    fn unparent(&mut self, id: u32) {
        if let Some(Surface { role: Role::Sub(b), .. }) = self.surfs.get(&id) {
            let parent = b.parent;
            if let Some(p) = self.surfs.get_mut(&parent) {
                p.stack.retain(|&c| c != id);
            }
        }
    }

    // ------------------------------------------------------------------------
    // Commit

    fn commit(&mut self, id: u32) {
        let Some(s) = self.surfs.get_mut(&id) else { return };
        let pend = core::mem::take(&mut s.pend);
        let old_size = s.size();
        let old_scale = s.scale;
        let was_mapped = s.mapped;
        if let Some(k) = pend.scale {
            s.scale = k;
        }
        if let Some(input) = pend.input {
            s.input = input;
        }
        if let Some(opaque) = pend.opaque {
            s.opaque = opaque;
        }
        if let Some(v) = pend.view_src {
            s.view_src = v;
        }
        if let Some(v) = pend.view_dst {
            s.view_dst = v;
        }
        s.frames.extend(pend.frames);
        let mut dirty = None;
        if let Some(b) = pend.buffer {
            let buf = match self.objs.get(&b).map(|o| &o.data) {
                Some(Data::Buffer(buf)) => Some(buf.clone()),
                _ => None,
            };
            let s = self.surfs.get_mut(&id).unwrap();
            match buf {
                Some(buf) => {
                    let k = s.scale;
                    let damage = pend.bdamage.union(&Rect::new(pend.damage.x * k, pend.damage.y * k, pend.damage.w * k, pend.damage.h * k));
                    let full = import(s, &buf, damage);
                    s.mapped = true;
                    dirty = Some(if full { Rect::new(0, 0, MAX_W * 4, MAX_H * 4) } else { damage });
                    self.out.event(b, 0); // released: we have our copy
                }
                None => {
                    s.mapped = false;
                    s.px = Vec::new();
                    (s.pw, s.ph) = (0, 0);
                }
            }
        }
        let mut framed = false;
        if self.windows && dirty.is_some() {
            let s = self.surfs.get_mut(&id).unwrap();
            let nc = windows_frame(s);
            if let Role::Top(t) = &mut s.role {
                framed = t.nc != nc;
                t.nc = nc;
            }
            if framed {
                crate::debug!("windows frame {:?}", nc);
                self.update_resizable(id);
                self.update_own_title(id);
            }
        }
        let s = self.surfs.get(&id).unwrap();
        // Damage on a cropped or scaled surface is not mapped: all of it.
        let changed = framed || s.size() != old_size || s.scale != old_scale || s.mapped != was_mapped || (dirty.is_some() && s.viewported());
        // What changed, in units of the surface.
        let dirty_units = dirty.map(|d| {
            let k = s.scale.max(1);
            Rect::new(d.x / k, d.y / k, (d.right() + k - 1) / k - d.x / k, (d.bottom() + k - 1) / k - d.y / k)
        });
        match &s.role {
            Role::Top(_) => self.commit_toplevel(id, changed, dirty_units),
            Role::Popup(_) => self.commit_popup(id),
            _ => {}
        }
        let root = self.root(id);
        let shown = root.and_then(|t| match self.surfs.get(&t).map(|s| &s.role) {
            Some(Role::Top(top)) => top.win.clone(),
            _ => None,
        });
        match (root, shown) {
            (Some(t), Some(_)) => {
                let full = changed || !matches!(self.surfs.get(&id).map(|s| &s.role), Some(Role::Top(_)) | Some(Role::Sub(_)));
                if full {
                    self.compose(t, None);
                } else if let Some(d) = dirty_units {
                    let (ox, oy) = self.origin(id, 0);
                    self.compose(t, Some(Rect::new(d.x + ox, d.y + oy, d.w, d.h)));
                } else {
                    self.compose(t, Some(Rect::EMPTY));
                }
            }
            _ => {
                // Not on the screen: answer its frame callbacks soon.
                let at = crate::sys::uptime_ms() + 16;
                let frames = core::mem::take(&mut self.surfs.get_mut(&id).unwrap().frames);
                self.timers.extend(frames.into_iter().map(|cb| (at, cb)));
            }
        }
    }

    fn commit_toplevel(&mut self, id: u32, _changed: bool, _dirty: Option<Rect>) {
        // Minimised, a Windows program draws its iconic caption; drawn
        // big again, the program restored the window itself (from its
        // tray icon): the desktop shows it again.
        if let Some(s) = self.surfs.get_mut(&id) {
            let ((w, h), mapped) = (s.size(), s.mapped);
            match &mut s.role {
                Role::Top(t) if mapped && t.iconic != Iconic::No && iconic_size(w, h) => t.iconic = Iconic::Small,
                Role::Top(t) if mapped && t.iconic == Iconic::Small => {
                    crate::debug!("restored by the program: {w}x{h}");
                    t.iconic = Iconic::No;
                    if let Some(win) = &t.win {
                        bridge::request_minimize(win.lock().handle, false);
                    }
                }
                _ => {}
            }
        }
        let Some(Surface { role: Role::Top(t), mapped, .. }) = self.surfs.get(&id) else { return };
        if !t.xdg.sent {
            return self.reconfigure(id);
        }
        if t.win.is_none() && t.xdg.acked && *mapped {
            self.map_window(id);
        }
        if self.windows {
            self.grow(id);
        }
    }

    /// Tells the desktop of a Windows program that gave its window another
    /// size by itself (`SetWindowPos`: a dialog showing its details).
    fn grow(&mut self, id: u32) {
        let now = self.window_size(id);
        let Some(Surface { role: Role::Top(t), mapped: true, .. }) = self.surfs.get_mut(&id) else { return };
        let Some(win) = &t.win else { return };
        let was = core::mem::replace(&mut t.was, now);
        let still = t.iconic == Iconic::No && !t.maximized && !iconic_size(now.0, now.1);
        if still && grows_itself(was, now, t.asked, crate::sys::uptime_ms().saturating_sub(t.asked_at)) {
            crate::debug!("the program's own size: {now:?}, was {was:?}");
            bridge::resize(win.lock().handle, now.0, now.1);
        }
    }

    fn commit_popup(&mut self, id: u32) {
        let Some(Surface { role: Role::Popup(p), .. }) = self.surfs.get(&id) else { return };
        if !p.xdg.sent {
            self.configure_popup(id);
        }
    }

    /// Shows a toplevel on the desktop, the first time it has content.
    fn map_window(&mut self, id: u32) {
        let (w, h) = self.window_size(id);
        let (title, app_id, key, parent, at) = match self.surfs.get(&id).map(|s| &s.role) {
            Some(Role::Top(t)) if t.parent == 0 => (t.title.clone(), t.app_id.clone(), t.key, t.owner, t.at),
            Some(Role::Top(t)) => (t.title.clone(), t.app_id.clone(), t.key, t.parent, None),
            _ => return,
        };
        let _ = key;
        // Office draws a soft shadow around its windows with four untitled
        // windows of its own, a few pixels thick: the desktop draws its own
        // shadow, so they are not shown (and they would get a frame).
        if self.windows && title.is_empty() && own_title(&app_id) && (w < 48 || h < 48) {
            return;
        }
        // Windows programs keep hidden helper windows of a pixel or two
        // shown (Zoom: three of 1x1); Windows shows nothing for them, here
        // they would be empty frames. One that grows is shown then.
        if self.windows && title.is_empty() && (w <= 4 || h <= 4) {
            return;
        }
        let parent = self.handle_of(parent);
        // A Windows program installed from the launcher has its own icon.
        let handle = bridge::create(&self.inbox, id, self.pid, w, h, parent, &title, &app_id, at);
        if handle == 0 {
            return;
        }
        let win = Win::new(title.clone(), w, h, handle, parent);
        if let Some(Surface { role: Role::Top(t), .. }) = self.surfs.get_mut(&id) {
            t.win = Some(win.clone());
            // It started minimised.
            if t.iconic != Iconic::No {
                bridge::request_minimize(handle, true);
            }
        }
        self.adopt(id, handle);
        self.update_resizable(id);
        self.update_own_title(id);
        // It is on every monitor, as far as the program knows: they all
        // have the same scale.
        for (out, _) in self.objects_of(Iface::Output) {
            self.out.event(id, 0).object(out);
        }
        if self.version(id) >= 6 {
            self.out.event(id, 2).int(bridge::info().scale);
        }
        self.compose(id, None);
        crate::info!("window \"{title}\" {w}x{h} of process {}", self.pid);
    }

    /// The content size of a toplevel: its window geometry, or its surface
    /// (without a Windows program's frame).
    fn window_size(&self, id: u32) -> (i32, i32) {
        let Some(s) = self.surfs.get(&id) else { return (1, 1) };
        let (w, h) = match (&s.role, s.xdg().and_then(|x| x.geometry)) {
            (Role::Top(Top { nc: Some(n), .. }), _) => {
                let (w, h) = s.size();
                (w - n[0] - n[2], h - n[1] - n[3])
            }
            (_, Some(g)) => (g.w, g.h),
            _ => s.size(),
        };
        (w.clamp(1, MAX_W), h.clamp(1, MAX_H))
    }

    /// Sends a toplevel the size it should have and its state.
    fn reconfigure(&mut self, id: u32) {
        let serial = self.next_serial();
        // As big as one monitor at most.
        let largest = bridge::info().largest;
        let Some(Surface { role: Role::Top(t), .. }) = self.surfs.get_mut(&id) else { return };
        t.xdg.sent = true;
        let (tid, xid, asked, maximized) = (t.id, t.xdg.id, t.asked, t.maximized);
        // Sizes are the window's; a Windows program's frame comes on top.
        let (ew, eh) = t.nc.map_or((0, 0), |n| (n[0] + n[2], n[1] + n[3]));
        let asked = if asked == (0, 0) { asked } else { (asked.0 + ew, asked.1 + eh) };
        // Minimised, it is not active: an active one is restored.
        let focused = t.iconic == Iconic::No && t.win.as_ref().is_some_and(|w| w.lock().focused);
        let v = self.version(tid);
        if v >= 4 {
            self.out.event(tid, 2).int(largest.0 + ew).int(largest.1 + eh);
        }
        if v >= 5 {
            // The window menu and minimising are the desktop's; maximise
            // (full screen) and minimise are there.
            let caps: Vec<u8> = [2u32, 4].iter().flat_map(|c| c.to_le_bytes()).collect();
            self.out.event(tid, 3).array(&caps);
        }
        let mut states: Vec<u32> = if focused { vec![4] } else { Vec::new() };
        // Wine takes a size only with a state: else it keeps its own and a
        // program bigger than the window is cut. The desktop places and
        // sizes its windows, as tiled ones are: left, right, top, bottom.
        if self.windows && v >= 2 && asked != (0, 0) {
            states.extend([5, 6, 7, 8]);
        }
        if maximized && asked != (0, 0) {
            states.push(1);
        }
        let states: Vec<u8> = states.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.out.event(tid, 0).int(asked.0).int(asked.1).array(&states);
        self.out.event(xid, 0).uint(serial);
    }

    /// A decoration's mode applies with the next configure: sent now if
    /// the toplevel had its first one (else its initial commit sends it).
    fn reconfigure_shown(&mut self, id: u32) {
        if matches!(self.surfs.get(&id).map(|s| &s.role), Some(Role::Top(t)) if t.xdg.sent) {
            self.reconfigure(id);
        }
    }

    fn configure_popup(&mut self, id: u32) {
        let serial = self.next_serial();
        let Some(Surface { role: Role::Popup(p), .. }) = self.surfs.get_mut(&id) else { return };
        p.xdg.sent = true;
        let (pid, xid, r) = (p.id, p.xdg.id, p.rect);
        self.out.event(pid, 0).int(r.x).int(r.y).int(r.w).int(r.h);
        self.out.event(xid, 0).uint(serial);
    }

    // ------------------------------------------------------------------------
    // Where things are

    /// The toplevel a surface shows in (through subsurfaces and popups).
    fn root(&self, mut id: u32) -> Option<u32> {
        for _ in 0..32 {
            match &self.surfs.get(&id)?.role {
                Role::Top(_) => return Some(id),
                Role::Popup(p) => id = p.parent,
                Role::Sub(b) => id = b.parent,
                _ => return None,
            }
        }
        None
    }

    /// Where a surface's top-left corner is in its window (units; the
    /// window starts at the toplevel's window geometry).
    fn origin(&self, id: u32, depth: u32) -> (i32, i32) {
        let Some(s) = self.surfs.get(&id) else { return (0, 0) };
        if depth > 32 {
            return (0, 0);
        }
        let (gx, gy) = s.geometry_offset();
        match &s.role {
            Role::Top(_) => (-gx, -gy),
            Role::Popup(p) => {
                let (px, py) = self.geometry_origin(p.parent, depth + 1);
                (px + p.rect.x - gx, py + p.rect.y - gy)
            }
            Role::Sub(b) => {
                let (px, py) = self.origin(b.parent, depth + 1);
                (px + b.x, py + b.y)
            }
            _ => (0, 0),
        }
    }

    /// Where an xdg surface's window geometry starts in its window.
    fn geometry_origin(&self, id: u32, depth: u32) -> (i32, i32) {
        let (x, y) = self.origin(id, depth);
        let (gx, gy) = self.surfs.get(&id).map_or((0, 0), |s| s.client_geometry_offset());
        (x + gx, y + gy)
    }

    /// Where a popup goes, relative to its parent's window geometry: as its
    /// positioner says, then moved (flipped, slid, shrunk, as it allows) to
    /// stay inside the window.
    fn place(&self, parent: u32, p: &Positioner) -> Rect {
        let (ox, oy) = self.geometry_origin(parent, 0);
        let (ww, wh) = match self.root(parent).and_then(|t| self.surfs.get(&t)) {
            Some(Surface { role: Role::Top(t), .. }) => match &t.win {
                Some(w) => w.lock().area,
                None => self.window_size(parent),
            },
            _ => (MAX_W, MAX_H),
        };
        let bounds = Rect::new(-ox, -oy, ww, wh);
        place(p, bounds)
    }

    /// The surface at (x, y) of a window, and the point on it.
    fn hit(&self, t: u32, x: i32, y: i32) -> Option<(u32, i32, i32)> {
        if let Some(Surface { role: Role::Top(top), .. }) = self.surfs.get(&t) {
            for &p in top.popups.iter().rev() {
                if let Some(h) = self.hit_tree(p, x, y, 0) {
                    return Some(h);
                }
            }
        }
        self.hit_tree(t, x, y, 0)
    }

    fn hit_tree(&self, id: u32, x: i32, y: i32, depth: u32) -> Option<(u32, i32, i32)> {
        let s = self.surfs.get(&id)?;
        if depth > 32 {
            return None;
        }
        for &c in s.stack.iter().rev() {
            if c != id {
                if let Some(h) = self.hit_tree(c, x, y, depth + 1) {
                    return Some(h);
                }
                continue;
            }
            if !s.mapped {
                continue;
            }
            let (ox, oy) = self.origin(id, 0);
            let (lx, ly) = (x - ox, y - oy);
            let (w, h) = s.size();
            let inside = lx >= 0 && ly >= 0 && lx < w && ly < h && s.input.as_ref().is_none_or(|r| r.contains(lx, ly));
            if inside {
                return Some((id, lx, ly));
            }
        }
        None
    }

    // ------------------------------------------------------------------------
    // Composing a window

    /// Draws a window's surfaces into its frame: all of it, or the part
    /// `dirty` (window units) of it.
    fn compose(&mut self, t: u32, dirty: Option<Rect>) {
        let (w, h) = self.window_size(t);
        let Some(s @ Surface { role: Role::Top(top), .. }) = self.surfs.get(&t) else { return };
        let Some(win) = top.win.clone() else { return };
        let k = s.pixel_scale().clamp(1, gfx::MAX_SCALE);
        let popups = top.popups.clone();
        let mut win = win.lock();
        let mut dirty = dirty;
        if win.frame.w != w || win.frame.h != h || win.frame.scale() != k {
            win.frame = Canvas::new_layer_at(w, h, k);
            dirty = None;
        }
        win.size = (w, h);
        let full = Rect::new(0, 0, win.frame.pixel_width(), win.frame.pixel_height());
        let clip = dirty.map_or(full, |d| Rect::new(d.x * k, d.y * k, d.w * k, d.h * k).intersect(&full));
        if !clip.is_empty() {
            let pw = win.frame.pixel_width();
            for y in clip.y..clip.bottom() {
                let row = (y * pw) as usize;
                win.frame.px[row + clip.x as usize..row + clip.right() as usize].fill(0);
            }
            self.paint(t, &mut win.frame, clip, 0);
            for p in popups {
                self.paint(p, &mut win.frame, clip, 0);
            }
        }
        win.generation += 1;
        let (pw, ph) = (win.frame.pixel_width(), win.frame.pixel_height());
        let d = if dirty.is_none() { full } else { clip };
        bridge::present(win.handle, &win.frame.px, pw, ph, k, (d.x, d.y, d.w, d.h));
    }

    /// Draws a surface and its subsurfaces, in their order.
    fn paint(&self, id: u32, frame: &mut Canvas, clip: Rect, depth: u32) {
        let Some(s) = self.surfs.get(&id) else { return };
        if depth > 32 {
            return;
        }
        for &c in &s.stack {
            if c != id {
                self.paint(c, frame, clip, depth + 1);
            } else if s.mapped && !(depth > 0 && self.windows && shadow(s)) {
                let (x, y) = self.origin(id, 0);
                blit(frame, clip, s, x, y);
            }
        }
    }

    // ------------------------------------------------------------------------
    // Input

    fn input(&mut self, t: u32, ev: Input) {
        // Input the desktop sent before the client closed the window (its
        // requests are read first): naming a surface the client destroyed
        // in an event is a protocol error for libwayland, and Wine then ends
        // the program with exit code 1 (the .NET installer AutoCAD runs
        // "failed" so, after installing everything).
        if !matches!(self.surfs.get(&t).map(|s| &s.role), Some(Role::Top(_))) {
            return;
        }
        let time = now();
        match ev {
            Input::Motion(x, y) => {
                let hit = self.hit(t, x, y);
                let serial = self.next_serial();
                let pointers = self.objects_of(Iface::Pointer);
                match (self.pointer, hit) {
                    (Some((old, _)), Some((s, lx, ly))) if old == s => {
                        for &(p, _) in &pointers {
                            self.out.event(p, 2).uint(time).fixed(lx).fixed(ly);
                        }
                    }
                    (old, Some((s, lx, ly))) => {
                        for &(p, _) in &pointers {
                            if let Some((o, _)) = old {
                                self.out.event(p, 1).uint(serial).object(o);
                            }
                            self.out.event(p, 0).uint(serial).object(s).fixed(lx).fixed(ly);
                        }
                        self.pointer = Some((s, t));
                    }
                    (Some((o, _)), None) => {
                        for &(p, _) in &pointers {
                            self.out.event(p, 1).uint(serial).object(o);
                        }
                        self.pointer = None;
                    }
                    (None, None) => {}
                }
                self.pointer_frame(&pointers);
            }
            Input::Leave => {
                if let Some((o, _)) = self.pointer.take() {
                    let serial = self.next_serial();
                    let pointers = self.objects_of(Iface::Pointer);
                    for &(p, _) in &pointers {
                        self.out.event(p, 1).uint(serial).object(o);
                    }
                    self.pointer_frame(&pointers);
                }
            }
            Input::Button(b, down) => {
                let in_popup = self.pointer.is_some_and(|(s, _)| self.in_popup(s));
                if down && !in_popup && self.grabbing(t) {
                    // A click beside an open menu closes it.
                    self.dismiss_popups(t);
                    return;
                }
                if self.pointer.is_none() {
                    return;
                }
                let serial = self.next_serial();
                let pointers = self.objects_of(Iface::Pointer);
                for &(p, _) in &pointers {
                    self.out.event(p, 3).uint(serial).uint(time).uint(b).uint(down as u32);
                }
                self.pointer_frame(&pointers);
            }
            Input::Scroll(lines, cols) => {
                if self.pointer.is_none() {
                    return;
                }
                let pointers = self.objects_of(Iface::Pointer);
                for &(p, v) in &pointers {
                    if v >= 5 {
                        self.out.event(p, 6).uint(0); // a wheel
                    }
                    // Axis 0 is vertical, 1 horizontal; ten units a notch.
                    for (axis, n) in [(0, lines), (1, cols)] {
                        if n == 0 {
                            continue;
                        }
                        if v >= 5 {
                            self.out.event(p, 8).uint(axis).int(n);
                        }
                        self.out.event(p, 4).uint(time).uint(axis).fixed(n * 10);
                    }
                }
                self.pointer_frame(&pointers);
            }
            Input::Key(code, held) => {
                self.held = held;
                if let Some(k) = keymap::decode(code) {
                    self.key(t, k, time);
                }
            }
            Input::Focus(on, held) => {
                self.held = held;
                if let Some(Surface { role: Role::Top(Top { win: Some(w), .. }), .. }) = self.surfs.get(&t) {
                    w.lock().focused = on;
                }
                // Losing the focus takes the keys away only from this
                // window: they may have gone to another of the client's
                // already (its dialog, raised over it).
                if on {
                    let target = self.keyboard_target(t);
                    self.focus_keyboard(Some(target));
                } else if self.keyboard.is_some_and(|k| self.root(k).is_none_or(|r| r == t)) {
                    self.focus_keyboard(None);
                }
                if let Some(Surface { role: Role::Top(top), .. }) = self.surfs.get(&t) {
                    if top.xdg.sent {
                        self.reconfigure(t);
                    }
                }
            }
            Input::Resize(w, h) => {
                let now = self.window_size(t);
                let Some(Surface { role: Role::Top(top), .. }) = self.surfs.get_mut(&t) else { return };
                let before = core::mem::replace(&mut top.asked, (w, h));
                if (before, now) != ((w, h), (w, h)) {
                    top.asked_at = crate::sys::uptime_ms();
                }
                if let Some(win) = &top.win {
                    win.lock().area = (w, h);
                }
                // A size asked before (that the program may have taken)
                // is put right as well.
                if before != (w, h) || self.window_size(t) != (w, h) {
                    self.reconfigure(t);
                }
                // Popups may need to move to stay inside.
                self.compose(t, None);
            }
            Input::Relative(dx, dy) => {
                if self.pointer.is_none() {
                    return;
                }
                let us = crate::sys::uptime_ms().wrapping_mul(1000);
                let pointers = self.objects_of(Iface::Pointer);
                for (r, _) in self.objects_of(Iface::RelPointer) {
                    self.out.event(r, 0).uint((us >> 32) as u32).uint(us as u32).fixed(dx).fixed(dy).fixed(dx).fixed(dy);
                }
                self.pointer_frame(&pointers);
            }
            Input::Drawn => self.drawn(t),
            // Back from the dock: active, which a Windows program takes
            // as its restore.
            Input::Restore => {
                crate::debug!("restore from the desktop");
                let Some(Surface { role: Role::Top(top), .. }) = self.surfs.get_mut(&t) else { return };
                top.iconic = Iconic::No;
                if let Some(w) = &top.win {
                    w.lock().focused = true;
                }
                if top.xdg.sent {
                    self.reconfigure(t);
                }
            }
            Input::Close => {
                if let Some(Surface { role: Role::Top(top), .. }) = self.surfs.get(&t) {
                    let id = top.id;
                    self.out.event(id, 1);
                }
            }
        }
    }

    /// Tells the desktop how surface `surf`'s window holds the pointer
    /// (`wb::POINTER_*`).
    fn constrain(&mut self, surf: u32, mode: u64) {
        let Some(t) = self.root(surf) else { return };
        if let Some(Surface { role: Role::Top(Top { win: Some(w), .. }), .. }) = self.surfs.get(&t) {
            bridge::constrain(w.lock().handle, mode);
        }
    }

    fn pointer_frame(&mut self, pointers: &[(u32, u32)]) {
        for &(p, v) in pointers {
            if v >= 5 {
                self.out.event(p, 5);
            }
        }
    }

    fn in_popup(&self, mut s: u32) -> bool {
        for _ in 0..32 {
            match self.surfs.get(&s).map(|x| &x.role) {
                Some(Role::Popup(_)) => return true,
                Some(Role::Sub(b)) => s = b.parent,
                _ => return false,
            }
        }
        false
    }

    /// Does a menu of window `t` hold the pointer and keyboard?
    fn grabbing(&self, t: u32) -> bool {
        match self.surfs.get(&t).map(|s| &s.role) {
            Some(Role::Top(top)) => top.popups.iter().any(|p| matches!(self.surfs.get(p).map(|s| &s.role), Some(Role::Popup(pp)) if pp.grab)),
            _ => false,
        }
    }

    /// Tells every popup of window `t` to go, the top one first.
    fn dismiss_popups(&mut self, t: u32) {
        let popups = match self.surfs.get(&t).map(|s| &s.role) {
            Some(Role::Top(top)) => top.popups.clone(),
            _ => return,
        };
        for p in popups.into_iter().rev() {
            if let Some(Surface { role: Role::Popup(pp), .. }) = self.surfs.get(&p) {
                let id = pp.id;
                self.out.event(id, 1);
            }
        }
    }

    /// Where keys go in window `t`: its top grabbing menu, or itself.
    fn keyboard_target(&self, t: u32) -> u32 {
        if let Some(Surface { role: Role::Top(top), .. }) = self.surfs.get(&t) {
            for &p in top.popups.iter().rev() {
                if matches!(self.surfs.get(&p).map(|s| &s.role), Some(Role::Popup(pp)) if pp.grab) {
                    return p;
                }
            }
        }
        t
    }

    /// The client made `source` the selection: its text goes to justOS's
    /// clipboard, read by a thread of its own.
    fn set_selection(&mut self, source: u32) {
        let mime = match self.objs.get(&source) {
            Some(Obj { data: Data::Source(m), .. }) => {
                TEXT_TYPES.iter().find(|t| m.iter().any(|x| x == *t)).map(|t| t.to_string())
            }
            _ => None,
        };
        if let Some(old) = self.clip.source.take() {
            if old != source && self.objs.contains_key(&old) {
                self.out.event(old, 2);
            }
        }
        let Some(mime) = mime else { return };
        let Ok((r, w)) = sys::transfer_pipe() else { return };
        self.clip.source = Some(source);
        self.clip.own.store(0, Ordering::Relaxed);
        self.out.event(source, 1).string(&mime).fd(w);
        let own = self.clip.own.clone();
        let pid = self.pid;
        std::thread::spawn(move || {
            match sys::read_all(r.as_raw_fd(), wb::CLIP_MAX as usize, CLIP_TIME) {
                Some(b) => {
                    let text = String::from_utf8_lossy(&b);
                    let text = text.trim_end_matches('\0');
                    // 0: justOS did not take it (u64::MAX: no copy of its).
                    let n = bridge::clip_set(text);
                    own.store(if n == 0 { u64::MAX } else { n }, Ordering::Relaxed);
                }
                None => {
                    crate::debug!("client {pid}: the selection's text did not come");
                    own.store(u64::MAX, Ordering::Relaxed);
                }
            }
        });
    }

    /// Follows justOS's clipboard: a new copy cancels the client's source,
    /// and is offered to it, with the keyboard or not: Wine keeps the
    /// clipboard in its desktop process (explorer.exe), which has no window.
    fn sync_clip(&mut self) {
        if self.objects_of(Iface::DataDevice).is_empty() && self.clip.source.is_none() {
            return;
        }
        let serial = bridge::clip_serial();
        if serial == 0 || serial == self.clip.told {
            return;
        }
        let own = self.clip.own.load(Ordering::Relaxed);
        if self.clip.source.is_some() && own == 0 {
            // Its text is on the way: nothing to tell yet.
            return;
        }
        if own == serial {
            // The client's own copy.
            self.clip.told = serial;
            return;
        }
        if let Some(src) = self.clip.source.take() {
            if self.objs.contains_key(&src) {
                self.out.event(src, 2);
            }
        }
        let (text, serial) = bridge::clip_get();
        self.clip.told = serial;
        self.clip.text = Arc::new(text);
        for (dev, ver) in self.objects_of(Iface::DataDevice) {
            if self.clip.text.is_empty() {
                self.out.event(dev, 5).object(0);
                continue;
            }
            let id = self.clip.next_id;
            self.clip.next_id = if id == u32::MAX { 0xff00_0000 } else { id + 1 };
            self.objs.insert(id, Obj { iface: Iface::DataOffer, version: ver, data: Data::None });
            self.out.event(dev, 0).uint(id);
            for t in TEXT_TYPES {
                self.out.event(id, 0).string(t);
            }
            self.out.event(dev, 5).object(id);
        }
    }

    fn focus_keyboard(&mut self, to: Option<u32>) {
        if self.keyboard == to {
            return;
        }
        let serial = self.next_serial();
        let keyboards = self.objects_of(Iface::Keyboard);
        if let Some(old) = self.keyboard.take() {
            for &(k, _) in &keyboards {
                self.out.event(k, 2).uint(serial).object(old);
            }
        }
        if let Some(new) = to {
            let (ctrl, alt, shift) = keymap::mods_of(self.held);
            self.mods = (shift as u32 * keymap::SHIFT) | (ctrl as u32 * keymap::CTRL) | (alt as u32 * keymap::ALT);
            for &(k, _) in &keyboards {
                self.out.event(k, 1).uint(serial).object(new).array(&[]);
                self.out.event(k, 4).uint(serial).uint(self.mods).uint(0).uint(0).uint(0);
            }
            self.keyboard = Some(new);
        }
    }

    fn set_mods(&mut self, mods: u32, keyboards: &[(u32, u32)]) {
        if mods == self.mods {
            return;
        }
        self.mods = mods;
        let serial = self.next_serial();
        for &(k, _) in keyboards {
            self.out.event(k, 4).uint(serial).uint(mods).uint(0).uint(0).uint(0);
        }
    }

    fn key(&mut self, t: u32, ev: keymap::KeyEvent, time: u32) {
        let Some((press, grew)) = self.keymap.press(ev.key) else { return };
        let target = self.keyboard_target(t);
        self.focus_keyboard(Some(target));
        let keyboards = self.objects_of(Iface::Keyboard);
        if grew {
            for &(k, _) in &keyboards {
                self.send_keymap(k);
            }
        }
        let shift = if matches!(ev.key, keymap::Key::Char(_)) { press.shift } else { ev.shift };
        let mods = (shift as u32 * keymap::SHIFT) | (ev.ctrl as u32 * keymap::CTRL) | (ev.alt as u32 * keymap::ALT);
        // The modifier keys go down before the key and up after it, as on a
        // keyboard: programs that keep a key state of their own from key
        // events (Windows programs, through Wine) see Shift held too.
        let modkeys: Vec<u32> = [(keymap::SHIFT, keymap::KEY_SHIFT), (keymap::CTRL, keymap::KEY_CTRL), (keymap::ALT, keymap::KEY_ALT)]
            .iter()
            .filter(|&&(m, _)| mods & m != 0)
            .map(|&(_, key)| key - 8)
            .collect();
        let send = |this: &mut Self, code: u32, state: u32| {
            let serial = this.next_serial();
            for &(k, _) in &keyboards {
                this.out.event(k, 3).uint(serial).uint(time).uint(code).uint(state);
            }
        };
        for &m in &modkeys {
            send(self, m, 1);
        }
        self.set_mods(mods, &keyboards);
        let code = press.code - 8;
        for state in [1u32, 0] {
            send(self, code, state);
        }
        for &m in modkeys.iter().rev() {
            send(self, m, 0);
        }
        // Back to what is held now.
        let (ctrl, alt, shift) = keymap::mods_of(self.held);
        let held = (shift as u32 * keymap::SHIFT) | (ctrl as u32 * keymap::CTRL) | (alt as u32 * keymap::ALT);
        self.set_mods(held, &keyboards);
    }

    /// The desktop showed window `t`: its frame callbacks are answered.
    fn drawn(&mut self, t: u32) {
        let ids: Vec<u32> = self.surfs.keys().copied().filter(|&s| self.root(s) == Some(t)).collect();
        let time = now();
        for s in ids {
            let frames = core::mem::take(&mut self.surfs.get_mut(&s).unwrap().frames);
            for cb in frames {
                self.done(cb, time);
            }
        }
    }

    fn done(&mut self, cb: u32, time: u32) {
        if self.objs.get(&cb).is_some_and(|o| o.iface == Iface::Callback) {
            self.out.event(cb, 0).uint(time);
            self.destroyed(cb);
        }
    }

    fn fire_timers(&mut self) {
        let t = crate::sys::uptime_ms();
        let due: Vec<u32> = self.timers.iter().filter(|x| x.0 <= t).map(|x| x.1).collect();
        self.timers.retain(|x| x.0 > t);
        let time = now();
        for cb in due {
            self.done(cb, time);
        }
    }
}

/// Copies a buffer into a surface's content: what `damage` covers (buffer
/// pixels), or all of it when its size changed. True when it was all.
fn import(s: &mut Surface, b: &Buf, damage: Rect) -> bool {
    let Some(shm) = &b.shm else { return false };
    let size = shm.remap();
    let full = s.pw != b.w || s.ph != b.h || s.px.len() != (b.w * b.h) as usize;
    if full {
        s.px = vec![0; (b.w * b.h) as usize];
        (s.pw, s.ph) = (b.w, b.h);
    }
    let all = Rect::new(0, 0, b.w, b.h);
    let r = if full { all } else { damage.intersect(&all) };
    if r.is_empty() {
        return full;
    }
    // The damaged rows in one read (one syscall, not one per row): from the
    // first damaged pixel to the last, as far as the pool goes.
    let stride = b.stride as u64;
    let width = r.w as usize * 4;
    let first = b.off + r.y as u64 * stride + r.x as u64 * 4;
    let span = (r.h as u64 - 1) * stride + width as u64;
    let mut block = vec![0u8; span.min(size.saturating_sub(first)) as usize];
    let got = shm.read_at(first, &mut block, size);
    block.truncate(got);
    let mut row = vec![0u8; width];
    // Pixels to units, for the opaque region.
    let (sx0, sy0, sw, sh) = s.source_px();
    let (uw, uh) = s.size();
    let viewported = s.viewported();
    let k = s.scale.max(1);
    let opaque = s.opaque.take();
    let unit = |x: i32, y: i32| {
        if viewported {
            ((x - sx0) as i64 * uw as i64 / sw.max(1) as i64, (y - sy0) as i64 * uh as i64 / sh.max(1) as i64)
        } else {
            ((x / k) as i64, (y / k) as i64)
        }
    };
    for y in r.y..r.bottom() {
        let at = ((y - r.y) as u64 * stride) as usize;
        let have = block.get(at..).map_or(&[][..], |b| &b[..b.len().min(width)]);
        row[..have.len()].copy_from_slice(have);
        row[have.len()..].fill(0);
        let dst = &mut s.px[(y * b.w + r.x) as usize..(y * b.w + r.right()) as usize];
        for (i, (d, p)) in dst.iter_mut().zip(row.as_chunks::<4>().0).enumerate() {
            let v = u32::from_le_bytes(*p);
            let solid = b.format == FORMAT_XRGB
                || opaque.as_ref().is_some_and(|o| {
                    let (ux, uy) = unit(r.x + i as i32, y);
                    o.contains(ux as i32, uy as i32)
                });
            *d = if solid { v | 0xff00_0000 } else { unpremultiply(v) };
        }
    }
    s.opaque = opaque;
    full
}

/// Whether a window that was `was` big and is `now` got that size from its
/// program: not the size the desktop asked for, `ago` ms before, nor the one
/// a program with sizes of its own (a terminal's cells) makes of it.
fn grows_itself(was: (i32, i32), now: (i32, i32), asked: (i32, i32), ago: u64) -> bool {
    const ANSWER_MS: u64 = 1500;
    was != (0, 0) && was != now && now != asked && (asked == (0, 0) || ago > ANSWER_MS)
}

/// The frame a Windows program draws around a window, as Wine does under
/// Wayland (it has no other way): borders, and a title bar in the colours
/// justOS's Wine settings give it (tools/linux/winelook.py), active and
/// not. Found on the content, it is left out of the window: the desktop
/// frames it, with its own title and buttons. Returns its edges in units
/// (left, top, right, bottom), None when there is none: windows without a
/// title bar, or programs that set a window geometry of their own (one
/// that is all of the surface, as Wine's, is none).
fn windows_frame(s: &Surface) -> Option<[i32; 4]> {
    const ACTIVE: u32 = 0x1b_1a1e;
    const INACTIVE: u32 = 0x1b_1a1d;
    if let Some(g) = s.xdg().and_then(|x| x.geometry) {
        if (g.x, g.y) != (0, 0) || (g.w, g.h) != s.size() {
            return None;
        }
    }
    // Only the part of the content that is shown (Wine's buffers are larger
    // than its windows, a viewport source cutting them).
    let (x0, y0, w, h) = s.source_px();
    let title = |x: i32, y: i32| {
        x >= 0
            && y >= 0
            && x < w
            && y < h
            && s.px.get(((y0 + y) * s.pw + x0 + x) as usize).is_some_and(|&v| matches!(v & 0xff_ffff, ACTIVE | INACTIVE))
    };
    // The border is as wide on every side; the title bar's two ends (the
    // icon is a little inside the left one, the buttons inside the right).
    let Some(b) = (0..12).find(|&b| title(b, b + 1) && title(w - 1 - b, b + 1)) else {
        // No title bar of Wine's: a frame of its alone, round a window
        // that has no caption (Office's installer, a dialog drawn as a
        // popup), unless the program draws its own title row there.
        if matches!(&s.role, Role::Top(t) if own_title(&t.app_id)) {
            return None;
        }
        return bare_frame(s);
    };
    let r = w - 1 - b;
    let mut bottom = b;
    while bottom < h && title(r, bottom) {
        bottom += 1;
    }
    if !(8..=96).contains(&(bottom - b)) || bottom + b >= h {
        return None;
    }
    let (uw, _) = s.size();
    let units = |v: i32| (v as i64 * uw as i64 / w.max(1) as i64) as i32;
    Some([units(b), units(bottom), units(b), units(b)])
}

/// The frame Wine draws round a window without a caption, in the colours
/// winelook.py gives Windows's 3D elements (tools/linux/winelook.py): the
/// desktop frames the window, so it is left out, as a frame with a title
/// bar is ([`windows_frame`]). Known by its lines, each of one colour all
/// along its side:
///  - a thin border (`WS_BORDER`): one line of WindowFrame;
///  - a dialog frame (`WS_DLGFRAME`, `DS_MODALFRAME`): a raised edge
///    (ButtonLight then ButtonHilight at the left and top, ButtonDkShadow
///    then ButtonShadow at the right and bottom) and a line of ButtonFace;
///  - a sizing frame (`WS_THICKFRAME`): the same with two of ButtonFace.
/// Returns the frame's width on each side (left, top, right, bottom;
/// units), as [`windows_frame`].
fn bare_frame(s: &Surface) -> Option<[i32; 4]> {
    const FRAME: u32 = 0x0e_0d10;
    const LIGHT: u32 = 0x3c_3a42;
    const HILIGHT: u32 = 0x4e_4c54;
    const FACE: u32 = 0x2c_2b31;
    const SHADOW: u32 = 0x16_1519;
    const DARK: u32 = 0x0e_0d10;
    if let Some(g) = s.xdg().and_then(|x| x.geometry) {
        if (g.x, g.y) != (0, 0) || (g.w, g.h) != s.size() {
            return None;
        }
    }
    let (x0, y0, w, h) = s.source_px();
    if w < 48 || h < 32 {
        return None;
    }
    let px = |x: i32, y: i32| s.px.get(((y0 + y) * s.pw + x0 + x) as usize).map_or(u32::MAX, |&v| v & 0xff_ffff);
    // Line `k` in from a side (0: the outermost) is all of `colour`,
    // checked at 16 points along the side, away from its corners.
    let n = 16;
    let line = |side: usize, k: i32, colour: u32| {
        (0..n).all(|i| {
            let (x, y) = match side {
                0 => (k, 8 + (h - 16) * i / (n - 1)),
                1 => (8 + (w - 16) * i / (n - 1), k),
                2 => (w - 1 - k, 8 + (h - 16) * i / (n - 1)),
                _ => (8 + (w - 16) * i / (n - 1), h - 1 - k),
            };
            px(x, y) == colour
        })
    };
    let all = |k: i32, lt: u32, rb: u32| line(0, k, lt) && line(1, k, lt) && line(2, k, rb) && line(3, k, rb);
    let width = if all(0, LIGHT, DARK) && all(1, HILIGHT, SHADOW) && all(2, FACE, FACE) {
        // Two lines of ButtonFace: a sizing frame, unless the window's own
        // content goes on in that colour (a dialog's), where one line more
        // or less is not seen.
        if all(3, FACE, FACE) && !all(4, FACE, FACE) {
            4
        } else {
            3
        }
    } else if all(0, FRAME, FRAME) && !all(1, FRAME, FRAME) {
        1
    } else {
        return None;
    };
    let (uw, _) = s.size();
    let u = (width as i64 * uw as i64 / w.max(1) as i64) as i32;
    Some([u, u, u, u])
}

/// A title as it is shown: without the invisible marks that set the
/// direction of text (U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069),
/// which Office puts round its windows' titles ("\u{202a}Microsoft 365 e
/// Office\u{202c}") and the desktop's typeface would draw as boxes.
fn plain_title(t: &str) -> String {
    t.chars().filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).collect()
}

/// Windows programs (as Wine names them: the program's file) whose main
/// windows draw their own title row, with their own window buttons at the
/// right: Microsoft Office's, and Adobe Acrobat's (Reader's too, which is
/// the same program).
const OWN_TITLE: &[&str] = &[
    "acrobat.exe",
    "acrord32.exe",
    "winword.exe",
    "excel.exe",
    "powerpnt.exe",
    "outlook.exe",
    "onenote.exe",
    "msaccess.exe",
    "mspub.exe",
    "visio.exe",
    "winproj.exe",
    // Programs with a title row of their own on Windows: Qt's frameless
    // windows, Electron's and Chromium's.
    "telegram.exe",
    "discord.exe",
    "code.exe",
    "cursor.exe",
    "spotify.exe",
    "slack.exe",
    "ms-teams.exe",
    "notion.exe",
    "obsidian.exe",
    "figma.exe",
    "whatsapp.exe",
    "signal.exe",
    "postman.exe",
    "githubdesktop.exe",
    "steamwebhelper.exe",
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    // WPF windows with a title row of their own (WindowChrome).
    "screentogif.exe",
    "flow.launcher.exe",
    // WinMerge 2.16 draws its title row and its menu in one.
    "winmergeu.exe",
];

fn own_title(app_id: &str) -> bool {
    OWN_TITLE.iter().any(|n| app_id.eq_ignore_ascii_case(n))
}

/// Wayland's ARGB is premultiplied; justOS's pictures are not.
fn unpremultiply(v: u32) -> u32 {
    let a = v >> 24;
    if a == 255 || a == 0 {
        return if a == 0 { 0 } else { v };
    }
    let ch = |c: u32| ((c * 255 + a / 2) / a).min(255);
    (a << 24) | (ch((v >> 16) & 0xff) << 16) | (ch((v >> 8) & 0xff) << 8) | ch(v & 0xff)
}

/// Draws a surface's content at (x, y) (units) of a frame, inside `clip`
/// (pixels of the frame).
/// A Windows program's drop shadow (Office draws one around its windows
/// and menus, in windows of its own): its alpha is lost on the way, so it
/// would be a solid black frame around an empty middle. Not drawn.
fn shadow(s: &Surface) -> bool {
    let (w, h) = (s.pw, s.ph);
    let (sw, sh) = s.size();
    if w < 8 || h < 8 || sw.min(sh) > 24 || s.px.len() < (w * h) as usize {
        return false;
    }
    // Shown as a thin strip, with a buffer all opaque black (Office crops
    // it with a viewport): checked on a 9 by 9 grid, corners included.
    let n = 8;
    (0..=n).all(|j| (0..=n).all(|i| s.px[((h - 1) * j / n * w + (w - 1) * i / n) as usize] == 0xFF00_0000))
}

fn blit(frame: &mut Canvas, clip: Rect, s: &Surface, x: i32, y: i32) {
    let k = frame.scale();
    let ss = s.scale.max(1);
    let (w, h) = s.size();
    let dst = Rect::new(x * k, y * k, w * k, h * k).intersect(&clip);
    if dst.is_empty() {
        return;
    }
    let fw = frame.pixel_width();
    if s.viewported() {
        // Cropped and scaled: each pixel of the frame from the nearest one
        // of the part shown.
        let (sx0, sy0, sw, sh) = s.source_px();
        let (dw, dh) = ((w * k).max(1) as i64, (h * k).max(1) as i64);
        for dy in dst.y..dst.bottom() {
            let sy = sy0 + ((dy - y * k) as i64 * sh as i64 / dh) as i32;
            if sy < 0 || sy >= s.ph {
                continue;
            }
            let src_row = (sy * s.pw) as usize;
            let dst_row = (dy * fw) as usize;
            for dx in dst.x..dst.right() {
                let sx = sx0 + ((dx - x * k) as i64 * sw as i64 / dw) as i32;
                if sx < 0 || sx >= s.pw {
                    continue;
                }
                let p = s.px[src_row + sx as usize];
                let a = p >> 24;
                let d = &mut frame.px[dst_row + dx as usize];
                if a == 255 {
                    *d = p;
                } else if a != 0 {
                    *d = gfx::over(*d, p, a);
                }
            }
        }
        return;
    }
    if ss == k {
        // Pixel for pixel: whole rows.
        for dy in dst.y..dst.bottom() {
            let at = ((dy - y * k) * s.pw + dst.x - x * k) as usize;
            let Some(src) = s.px.get(at..at + dst.w as usize) else { continue };
            let row = (dy * fw + dst.x) as usize;
            for (d, &p) in frame.px[row..row + dst.w as usize].iter_mut().zip(src) {
                let a = p >> 24;
                if a == 255 {
                    *d = p;
                } else if a != 0 {
                    *d = gfx::over(*d, p, a);
                }
            }
        }
        return;
    }
    for dy in dst.y..dst.bottom() {
        let sy = (dy - y * k) * ss / k;
        if sy < 0 || sy >= s.ph {
            continue;
        }
        let src_row = (sy * s.pw) as usize;
        let dst_row = (dy * fw) as usize;
        for dx in dst.x..dst.right() {
            let sx = (dx - x * k) * ss / k;
            if sx < 0 || sx >= s.pw {
                continue;
            }
            let p = s.px[src_row + sx as usize];
            let a = p >> 24;
            let d = &mut frame.px[dst_row + dx as usize];
            if a == 255 {
                *d = p;
            } else if a != 0 {
                *d = gfx::over(*d, p, a);
            }
        }
    }
}

/// xdg_positioner's anchors and gravities: none, top, bottom, left, right,
/// top left, bottom left, top right, bottom right.
fn edge_point(r: Rect, e: u32) -> (i32, i32) {
    let x = match e {
        3 | 5 | 6 => r.x,
        4 | 7 | 8 => r.right(),
        _ => r.x + r.w / 2,
    };
    let y = match e {
        1 | 5 | 7 => r.y,
        2 | 6 | 8 => r.bottom(),
        _ => r.y + r.h / 2,
    };
    (x, y)
}

fn flip_x(e: u32) -> u32 {
    match e {
        3 => 4,
        4 => 3,
        5 => 7,
        7 => 5,
        6 => 8,
        8 => 6,
        e => e,
    }
}

fn flip_y(e: u32) -> u32 {
    match e {
        1 => 2,
        2 => 1,
        5 => 6,
        6 => 5,
        7 => 8,
        8 => 7,
        e => e,
    }
}

fn place_at(p: &Positioner, edge: u32, gravity: u32, off: (i32, i32)) -> Rect {
    let (w, h) = (p.w.max(1), p.h.max(1));
    let (ax, ay) = edge_point(p.anchor, edge);
    let x = match gravity {
        3 | 5 | 6 => ax - w,
        4 | 7 | 8 => ax,
        _ => ax - w / 2,
    };
    let y = match gravity {
        1 | 5 | 7 => ay - h,
        2 | 6 | 8 => ay,
        _ => ay - h / 2,
    };
    Rect::new(x + off.0, y + off.1, w, h)
}

fn place(p: &Positioner, b: Rect) -> Rect {
    const SLIDE_X: u32 = 1;
    const SLIDE_Y: u32 = 2;
    const FLIP_X: u32 = 4;
    const FLIP_Y: u32 = 8;
    const RESIZE_X: u32 = 16;
    const RESIZE_Y: u32 = 32;
    let (edge, gravity, off) = (p.edge, p.gravity, p.off);
    let mut r = place_at(p, edge, gravity, off);
    let out_x = |r: &Rect| r.x < b.x || r.right() > b.right();
    let out_y = |r: &Rect| r.y < b.y || r.bottom() > b.bottom();
    if p.adjust & FLIP_X != 0 && out_x(&r) {
        let f = place_at(p, flip_x(edge), flip_x(gravity), (-off.0, off.1));
        if !out_x(&f) {
            r.x = f.x;
        }
    }
    if p.adjust & FLIP_Y != 0 && out_y(&r) {
        let f = place_at(p, flip_y(edge), flip_y(gravity), (off.0, -off.1));
        if !out_y(&f) {
            r.y = f.y;
        }
    }
    if p.adjust & SLIDE_X != 0 && out_x(&r) {
        r.x = r.x.min(b.right() - r.w).max(b.x);
    }
    if p.adjust & SLIDE_Y != 0 && out_y(&r) {
        r.y = r.y.min(b.bottom() - r.h).max(b.y);
    }
    if p.adjust & RESIZE_X != 0 && out_x(&r) {
        let x0 = r.x.max(b.x);
        r.w = (r.right().min(b.right()) - x0).max(1);
        r.x = x0;
    }
    if p.adjust & RESIZE_Y != 0 && out_y(&r) {
        let y0 = r.y.max(b.y);
        r.h = (r.bottom().min(b.bottom()) - y0).max(1);
        r.y = y0;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window `w` x `h` of `fill`, with lines round it: `lt[k]` and
    /// `rb[k]` the colours of line `k` from the outside, at the left and
    /// top and at the right and bottom.
    fn framed(w: i32, h: i32, fill: u32, lt: &[u32], rb: &[u32]) -> Surface {
        let mut s = Surface::new(1);
        (s.pw, s.ph) = (w, h);
        s.px = vec![0xff00_0000 | fill; (w * h) as usize];
        for (k, (&a, &b)) in lt.iter().zip(rb).enumerate() {
            let k = k as i32;
            for x in k..w - k {
                s.px[(k * w + x) as usize] = 0xff00_0000 | a;
                s.px[((h - 1 - k) * w + x) as usize] = 0xff00_0000 | b;
            }
            for y in k..h - k {
                s.px[(y * w + k) as usize] = 0xff00_0000 | a;
                s.px[(y * w + w - 1 - k) as usize] = 0xff00_0000 | b;
            }
        }
        s
    }

    const LT: [u32; 4] = [0x3c_3a42, 0x4e_4c54, 0x2c_2b31, 0x2c_2b31];
    const RB: [u32; 4] = [0x0e_0d10, 0x16_1519, 0x2c_2b31, 0x2c_2b31];

    #[test]
    fn dialog_frame() {
        // Office's installer: a dialog frame round white content.
        let s = framed(659, 403, 0xff_ffff, &LT[..3], &RB[..3]);
        assert_eq!(bare_frame(&s), Some([3, 3, 3, 3]));
        assert_eq!(windows_frame(&s), Some([3, 3, 3, 3]));
    }

    #[test]
    fn sizing_frame() {
        let s = framed(400, 300, 0xff_ffff, &LT, &RB);
        assert_eq!(bare_frame(&s), Some([4, 4, 4, 4]));
        // A dialog of ButtonFace: three lines, the rest is its content.
        let s = framed(400, 300, 0x2c_2b31, &LT[..3], &RB[..3]);
        assert_eq!(bare_frame(&s), Some([3, 3, 3, 3]));
    }

    #[test]
    fn thin_border() {
        let s = framed(300, 200, 0x24_2329, &[0x0e_0d10], &[0x0e_0d10]);
        assert_eq!(bare_frame(&s), Some([1, 1, 1, 1]));
    }

    #[test]
    fn no_frame() {
        // Content to the edge, or an edge of colours Wine does not use.
        assert_eq!(bare_frame(&framed(300, 200, 0xff_ffff, &[], &[])), None);
        assert_eq!(bare_frame(&framed(300, 200, 0xff_ffff, &[0xd0_d0d0], &[0xd0_d0d0])), None);
        // A raised edge on one side only.
        let mut s = framed(300, 200, 0xff_ffff, &LT[..3], &RB[..3]);
        for y in 0..200 {
            s.px[y * 300 + 299] = 0xffff_ffff;
        }
        assert_eq!(bare_frame(&s), None);
    }

    #[test]
    fn own_title_keeps_its_edge() {
        let mut s = framed(659, 403, 0xff_ffff, &LT[..3], &RB[..3]);
        s.role = Role::Top(Top {
            xdg: Xdg::default(),
            id: 2,
            win: None,
            title: String::new(),
            app_id: String::from("WINWORD.EXE"),
            min: (0, 0),
            max: (0, 0),
            popups: Vec::new(),
            asked: (0, 0),
            asked_at: 0,
            was: (0, 0),
            maximized: false,
            iconic: Iconic::No,
            nc: None,
            key: 1,
            parent: 0,
            owner: 0,
            at: None,
        });
        assert_eq!(windows_frame(&s), None);
    }

    #[test]
    fn titles_without_direction_marks() {
        assert_eq!(plain_title("\u{202a}Microsoft 365 e Office\u{202c}"), "Microsoft 365 e Office");
        assert_eq!(plain_title("\u{200f}Documento1 - Word"), "Documento1 - Word");
        assert_eq!(plain_title("Senza titolo"), "Senza titolo");
    }

    /// Sends a request with arguments of four bytes each.
    fn send(c: &mut Client, obj: u32, op: u16, args: &[u32]) {
        let body: Vec<u8> = args.iter().flat_map(|a| a.to_le_bytes()).collect();
        let mut fds = VecDeque::new();
        c.request(obj, op, &mut Args::new(&body, &mut fds));
        assert!(!c.dead);
    }

    /// A toplevel of surface `id`, as Wine makes it.
    fn toplevel(c: &mut Client, id: u32) {
        send(c, 3, 0, &[id]);
        send(c, 4, 2, &[id + 1, id]);
        send(c, id + 1, 1, &[id + 2]);
    }

    fn show(c: &mut Client, id: u32) {
        let s = c.surfs.get_mut(&id).unwrap();
        (s.pw, s.ph) = (200, 100);
        s.px = vec![0xffff_ffff; 200 * 100];
        s.mapped = true;
        c.map_window(id);
    }

    #[test]
    fn owned_windows_go_over_their_owner() {
        use justdk::wlbridge as wb;
        bridge::open_test();
        let mut c = client(UnixStream::pair().unwrap().0, 1, Inbox::new().unwrap(), "wine64");
        c.bind(3, Iface::Compositor, 4);
        c.bind(4, Iface::WmBase, 1);
        c.bind(5, Iface::Placement, 1);
        for id in [10, 20, 30] {
            toplevel(&mut c, id);
        }
        show(&mut c, 10);
        send(&mut c, 5, 0, &[20, 10, 40, -80i32 as u32]);
        show(&mut c, 20);
        send(&mut c, 5, 1, &[30, 10]);
        show(&mut c, 30);
        c.sync_windows();
        send(&mut c, 5, 0, &[20, 10, 300, 250]);
        c.sync_windows();
        let calls = bridge::CALLS.lock().unwrap().clone();
        let made: Vec<_> = calls.iter().filter(|c| c.0 == wb::CREATE).map(|c| (c.1[3], c.1[7])).collect();
        assert_eq!(made, [(0, wb::NO_PLACE), (1, 40 | (-80i32 as u32 as u64) << 32), (1, wb::NO_PLACE)]);
        let moved: Vec<_> = calls.iter().filter(|c| c.0 == wb::PLACE).map(|c| (c.1[0], c.1[1], c.1[2])).collect();
        assert_eq!(moved, [(2, 1, 300 | 250 << 32)]);
        assert!(calls.iter().all(|c| c.0 != wb::PARENT), "still its owner's");
    }

    #[test]
    fn sizes_of_the_programs_own() {
        assert!(!grows_itself((0, 0), (200, 100), (0, 0), 9000), "it just opened");
        assert!(grows_itself((200, 100), (200, 300), (200, 100), 9000));
        assert!(grows_itself((200, 100), (200, 300), (0, 0), 9000), "before the desktop asked for any");
        assert!(!grows_itself((200, 100), (640, 480), (640, 480), 9000), "a late answer");
        assert!(!grows_itself((200, 100), (640, 476), (640, 480), 20), "whole lines of text");
    }
}
