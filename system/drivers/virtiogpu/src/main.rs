//! virtio GPU driver: the display (2D) and, when the host offers it, 3D
//! (virgl and Venus contexts, blob resources) for programs.
//!
//! The screen is a resource on the host backed by a framebuffer in guest
//! memory: justOS draws into that memory, and every change is copied to the
//! host and shown with two commands (transfer, flush).
//!
//! Commands go through the control queue, several at once: each slot has
//! two descriptors and its own command and answer pages. The host answers
//! a fenced command only once the work it fences is done, while it keeps
//! answering the others, so a program's fence never holds up the screen.
//! Waiting calls poll the queue; commands sent with a `done` callback (the
//! kernel's 3D fences) are reaped by a thread that polls while any is out.
//!
//! The device has up to 16 outputs (scanouts), one per monitor. They all
//! show the same resource, each its own rectangle of it: monitors side by
//! side are one wide framebuffer, a mirror is the same rectangle twice. A
//! thread watches the device's configuration for monitors coming and going
//! (the host's windows opened or closed) and tells the kernel.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use justdrv::{
    DeviceInfo, DisplayDesc, DisplayHead, DisplayMode, DisplayOutput, Dma, Event, Framebuffer, GpuDesc, GpuDone, Mutex, Status, E_BUSY, E_INVAL,
    E_IO, E_NODEV, E_NOMEM, OK, OUTPUT_CONNECTED,
};
use justvirtio::{Queue, Virtio, DESC_NEXT, DESC_WRITE};
use core::ffi::c_void;
use core::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};

justdrv::driver! {
    name: "virtiogpu",
    version: "1.3.0",
    probe: probe,
}

const GET_DISPLAY_INFO: u32 = 0x0100;
const RESOURCE_CREATE_2D: u32 = 0x0101;
const RESOURCE_UNREF: u32 = 0x0102;
const SET_SCANOUT: u32 = 0x0103;
const RESOURCE_FLUSH: u32 = 0x0104;
const TRANSFER_TO_HOST_2D: u32 = 0x0105;
const RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_DISPLAY_INFO: u32 = 0x1101;

/// Features: 3D (virgl), blob resources, context types, blob alignment.
const F_VIRGL: u64 = 1 << 0;
const F_RESOURCE_BLOB: u64 = 1 << 3;
const F_CONTEXT_INIT: u64 = 1 << 4;
const F_BLOB_ALIGNMENT: u64 = 1 << 5;
/// The host-visible shared memory region (blob resources mapped there).
const SHM_HOST_VISIBLE: u8 = 1;

/// Blue, green, red, unused: 0x00RRGGBB in a little-endian word.
const FORMAT_B8G8R8X8: u32 = 2;
const HEADER: usize = 24;
/// The largest monitor, and the largest screen of several side by side.
const MAX_SIZE: (u32, u32) = (5120, 2880);
const MAX_SCREEN: (u32, u32) = (7680, 4320);
/// Outputs in a display info answer.
const MAX_OUTPUTS: usize = 16;
/// The device's configuration: events to read and to clear, outputs,
/// capability sets, blob alignment.
const CONFIG_EVENTS_READ: usize = 0;
const CONFIG_EVENTS_CLEAR: usize = 4;
const CONFIG_SCANOUTS: usize = 8;
const CONFIG_CAPSETS: usize = 12;
const CONFIG_BLOB_ALIGNMENT: usize = 16;
/// The event of a monitor attached or taken away.
const EVENT_DISPLAY: u32 = 1;
/// How often the thread looks for monitors coming and going (ms).
const WATCH_MS: u64 = 500;
/// The PCI command register's "interrupt disable" bit.
const PCI_INTX_OFF: u16 = 1 << 10;

/// Control queue entries asked for, and the slots they make (two
/// descriptors each).
const QUEUE: u16 = 128;
/// A slot's own command and answer pages; larger ones get memory of
/// their own for the command's time.
const PAGE: usize = 4096;
/// The largest command and answer taken.
const MAX_CMD: usize = 16 << 20;
/// How long a waiting call waits for its answer (ms).
const WAIT_MS: u64 = 10_000;

const MODES: &[(u32, u32)] = &[
    (800, 600),
    (1024, 768),
    (1280, 720),
    (1280, 800),
    (1280, 1024),
    (1366, 768),
    (1440, 900),
    (1600, 900),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (2560, 1600),
    (3840, 2160),
    (5120, 2880),
];

struct Screen {
    resource: u32,
    width: u32,
    height: u32,
    memory: Option<Dma>,
    /// What each monitor shows: its output and a rectangle of the screen.
    heads: Vec<DisplayHead>,
}

#[derive(Clone, Copy)]
enum Use {
    Free,
    /// A caller waits for the answer.
    Waited,
    /// Answered: the type, for the caller that waits.
    Answered(u32),
    /// The caller gave up waiting: freed once answered.
    Abandoned,
    /// Done is called once answered.
    Callback(GpuDone, *mut c_void),
}

struct Slot {
    cmd: Dma,
    answer: Dma,
    /// Memory for a command or answer larger than a page.
    big_cmd: Option<Dma>,
    big_answer: Option<Dma>,
    state: Use,
}

impl Slot {
    fn answer_page(&self) -> &Dma {
        self.big_answer.as_ref().unwrap_or(&self.answer)
    }
}

/// The control queue and its slots.
struct Ring {
    q: Queue,
    slots: Vec<Slot>,
}

// SAFETY: the cookies belong to the kernel, which takes them back from
// any thread.
unsafe impl Send for Ring {}

struct Gpu {
    vio: Virtio,
    ring: Mutex<Ring>,
    /// The current screen.
    screen: Mutex<Screen>,
    /// The number of the last screen resource made on the host.
    last_resource: AtomicU32,
    /// Commands out with a callback; the reaper polls while there are.
    callbacks: AtomicUsize,
    reaper: Event,
    /// The host's preferred size for the first output.
    preferred: (u32, u32),
    /// The features agreed on (again after sleep).
    features: u64,
    /// How many outputs the device has.
    scanouts: u32,
    /// The kernel's number for this display (for monitors coming and
    /// going), once registered.
    display: AtomicI32,
}

/// Callbacks of answered commands, called once the queue is let go.
type Answered = Vec<(GpuDone, *mut c_void, u32)>;

impl Ring {
    /// Takes the device's answers: waiting slots marked, callbacks
    /// collected into `out`.
    fn reap(&mut self, out: &mut Answered) {
        while let Some((id, _)) = self.q.take_used() {
            let Some(slot) = self.slots.get_mut(id as usize / 2) else { continue };
            let kind = slot.answer_page().read::<u32>(0);
            match slot.state {
                Use::Waited => {
                    slot.state = Use::Answered(kind);
                    continue;
                }
                Use::Callback(done, cookie) => out.push((done, cookie, kind)),
                _ => {}
            }
            slot.state = Use::Free;
            slot.big_cmd = None;
            slot.big_answer = None;
        }
    }

    /// Ends every command under way (the device was reset): waiting
    /// callers and callbacks get answer 0.
    fn drop_all(&mut self, out: &mut Answered) {
        for slot in &mut self.slots {
            match slot.state {
                Use::Waited => slot.state = Use::Answered(0),
                Use::Callback(done, cookie) => {
                    out.push((done, cookie, 0));
                    slot.state = Use::Free;
                }
                Use::Abandoned => slot.state = Use::Free,
                _ => {}
            }
        }
    }
}

impl Gpu {
    /// Calls the callbacks reaped: whoever reaps them, they are out no more.
    fn call_back(&self, list: Answered) {
        self.callbacks.fetch_sub(list.len(), Ordering::AcqRel);
        for (done, cookie, kind) in list {
            // SAFETY: the kernel's callback with its own cookie.
            unsafe { done(cookie, kind) };
        }
    }

    /// Sends `cmd` (header included). With `then` the answer goes to the
    /// callback; without, the call waits and copies the answer into
    /// `answer` (when given), returning its type (0: no answer in time).
    fn exec(&self, cmd: &[u8], answer: Option<&mut [u8]>, then: Option<(GpuDone, *mut c_void)>) -> Result<u32, Status> {
        if cmd.len() < HEADER || cmd.len() > MAX_CMD {
            return Err(E_INVAL);
        }
        let answer_len = answer.as_ref().map_or(HEADER, |a| a.len()).clamp(HEADER, MAX_CMD);
        let big_cmd = if cmd.len() > PAGE { Some(Dma::new(cmd.len()).ok_or(E_NOMEM)?) } else { None };
        let big_answer = if answer_len > PAGE { Some(Dma::new(answer_len).ok_or(E_NOMEM)?) } else { None };
        let mut answered = Answered::new();
        let mut big = Some((big_cmd, big_answer));
        let start = justdrv::time_ms();
        // A free slot, the command in it, the device told.
        let index = loop {
            let mut r = self.ring.lock();
            r.reap(&mut answered);
            if let Some(i) = r.slots.iter().position(|s| matches!(s.state, Use::Free)) {
                let (bc, ba) = big.take().unwrap_or((None, None));
                let slot = &mut r.slots[i];
                slot.big_cmd = bc;
                slot.big_answer = ba;
                let page = slot.big_cmd.as_ref().unwrap_or(&slot.cmd);
                page.as_mut_slice()[..cmd.len()].copy_from_slice(cmd);
                let ans = slot.answer_page();
                ans.as_mut_slice()[..HEADER].fill(0);
                let (cp, ap) = (page.phys(), ans.phys());
                slot.state = match then {
                    Some((done, cookie)) => {
                        // Counted before the device can answer it.
                        self.callbacks.fetch_add(1, Ordering::AcqRel);
                        Use::Callback(done, cookie)
                    }
                    None => Use::Waited,
                };
                let d = i as u16 * 2;
                r.q.desc(d, cp, cmd.len() as u32, DESC_NEXT, d + 1);
                r.q.desc(d + 1, ap, answer_len as u32, DESC_WRITE, 0);
                r.q.publish(d);
                self.vio.notify(&r.q);
                break i;
            }
            drop(r);
            self.call_back(core::mem::take(&mut answered));
            if justdrv::time_ms().saturating_sub(start) > WAIT_MS {
                return Err(E_BUSY);
            }
            justdrv::yield_now();
        };
        if then.is_some() {
            self.reaper.signal();
            self.call_back(answered);
            return Ok(0);
        }
        self.call_back(core::mem::take(&mut answered));
        // Wait for the answer.
        loop {
            let mut r = self.ring.lock();
            r.reap(&mut answered);
            let slot = &mut r.slots[index];
            if let Use::Answered(kind) = slot.state {
                if let Some(out) = answer {
                    let n = out.len().min(answer_len);
                    out[..n].copy_from_slice(&slot.answer_page().as_slice()[..n]);
                }
                slot.state = Use::Free;
                slot.big_cmd = None;
                slot.big_answer = None;
                drop(r);
                self.call_back(answered);
                return Ok(kind);
            }
            if justdrv::time_ms().saturating_sub(start) > WAIT_MS {
                slot.state = Use::Abandoned;
                drop(r);
                self.call_back(answered);
                return Ok(0);
            }
            drop(r);
            self.call_back(core::mem::take(&mut answered));
            justdrv::yield_now();
        }
    }

    /// A display command built by `build` (after its header); returns the
    /// answer's type, the answer in `answer`.
    fn command(&self, kind: u32, answer: Option<&mut [u8]>, build: impl FnOnce(&mut Cmd<'_>)) -> u32 {
        let mut buf = [0u8; 256];
        let mut c = Cmd { buf: &mut buf, len: 0 };
        c.u32(kind).u32(0).u64(0).u32(0).u32(0);
        build(&mut c);
        let len = c.len;
        self.exec(&buf[..len], answer, None).unwrap_or(0)
    }

    fn ok(&self, kind: u32, build: impl FnOnce(&mut Cmd<'_>)) -> bool {
        self.command(kind, None, build) == RESP_OK_NODATA
    }

    /// Shows `screen` on its monitors: a resource of its size on the host,
    /// backed by its memory, and each head's rectangle of it on that head's
    /// output. Outputs without a head go dark.
    fn show(&self, screen: &Screen) -> bool {
        let Some(memory) = &screen.memory else { return false };
        let (id, w, h) = (screen.resource, screen.width, screen.height);
        let made = self.ok(RESOURCE_CREATE_2D, |c| {
            c.u32(id).u32(FORMAT_B8G8R8X8).u32(w).u32(h);
        }) && self.ok(RESOURCE_ATTACH_BACKING, |c| {
            c.u32(id).u32(1).u64(memory.phys()).u32(memory.len() as u32).u32(0);
        });
        made && self.place(screen)
    }

    /// Points every output at its head's rectangle of `screen`.
    fn place(&self, screen: &Screen) -> bool {
        let id = screen.resource;
        let mut shown = true;
        for output in 0..self.scanouts {
            // A rectangle and resource 0 turn an output off.
            let (r, res) = match screen.heads.iter().find(|h| h.output == output) {
                Some(h) => ([h.x, h.y, h.width, h.height], id),
                None => ([0; 4], 0),
            };
            let ok = self.ok(SET_SCANOUT, |c| {
                c.u32(r[0]).u32(r[1]).u32(r[2]).u32(r[3]).u32(output).u32(res);
            });
            shown &= ok || res == 0;
        }
        shown
    }

    /// The outputs as the host sees them: for each, its preferred size and
    /// whether a monitor (a window of the host's) shows it.
    fn outputs(&self) -> Vec<DisplayOutput> {
        let n = (self.scanouts as usize).min(MAX_OUTPUTS);
        let mut page = [0u8; HEADER + MAX_OUTPUTS * 24];
        if self.command(GET_DISPLAY_INFO, Some(&mut page), |_| {}) != RESP_OK_DISPLAY_INFO {
            return alloc::vec![DisplayOutput::default(); n];
        }
        // Each output: a rectangle (x, y, width, height), enabled, flags.
        (0..n)
            .map(|i| {
                let at = HEADER + i * 24;
                let word = |o: usize| u32::from_le_bytes([page[at + o], page[at + o + 1], page[at + o + 2], page[at + o + 3]]);
                let enabled = word(16) != 0;
                DisplayOutput {
                    width: word(8),
                    height: word(12),
                    flags: if enabled { OUTPUT_CONNECTED } else { 0 },
                    _pad: 0,
                }
            })
            .collect()
    }

    fn unref(&self, resource: u32) {
        self.ok(RESOURCE_UNREF, |c| {
            c.u32(resource).u32(0);
        });
    }

    /// Makes a screen of `size` and shows it on `heads`; the old screen
    /// goes once the new one shows.
    fn set_screen(&self, size: DisplayMode, heads: Vec<DisplayHead>, fb: &mut Framebuffer) -> Status {
        let (w, h) = (size.width, size.height);
        let fits = |hd: &DisplayHead| {
            hd.output < self.scanouts
                && hd.width >= 640
                && hd.height >= 480
                && hd.width <= MAX_SIZE.0
                && hd.height <= MAX_SIZE.1
                && hd.x.checked_add(hd.width).is_some_and(|r| r <= w)
                && hd.y.checked_add(hd.height).is_some_and(|b| b <= h)
        };
        if w > MAX_SCREEN.0 || h > MAX_SCREEN.1 || heads.is_empty() || !heads.iter().all(fits) {
            return E_INVAL;
        }
        let Some(memory) = Dma::new(w as usize * h as usize * 4) else { return E_NOMEM };
        let mut screen = self.screen.lock();
        let (phys, virt) = (memory.phys(), memory.as_ptr() as u64);
        let new = Screen { resource: self.last_resource.fetch_add(1, Ordering::AcqRel) + 1, width: w, height: h, memory: Some(memory), heads };
        if !self.show(&new) {
            // The old screen stays: back on its outputs, and the new
            // resource (if it was made) goes before its memory does.
            if screen.resource != 0 {
                self.place(&screen);
            }
            self.unref(new.resource);
            return E_IO;
        }
        if screen.resource != 0 {
            self.unref(screen.resource);
        }
        *fb = Framebuffer { phys, virt, width: w, height: h, pitch: w * 4, red: 16, green: 8, blue: 0, _pad: 0 };
        *screen = new;
        OK
    }
}

/// Before sleep: the command under way ends, then the device stops.
unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Gpu.
    let g = unsafe { &*(ctx as *const Gpu) };
    let _screen = g.screen.lock();
    let mut r = g.ring.lock();
    // What is under way gets a moment to end; the rest is dropped.
    let mut answered = Answered::new();
    let start = justdrv::time_ms();
    while r.slots.iter().any(|s| !matches!(s.state, Use::Free)) && justdrv::time_ms().saturating_sub(start) < 500 {
        r.reap(&mut answered);
        justdrv::yield_now();
    }
    g.vio.reset();
    r.drop_all(&mut answered);
    drop(r);
    g.call_back(answered);
    OK
}

/// After sleep the host forgot the screen's resource: the device set up
/// again and the same screen (same memory) shown anew.
unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Gpu.
    let g = unsafe { &*(ctx as *const Gpu) };
    let screen = g.screen.lock();
    {
        let mut r = g.ring.lock();
        let mut answered = Answered::new();
        r.drop_all(&mut answered);
        if !g.vio.restore(g.features, &mut [&mut r.q]) {
            return E_IO;
        }
        r.q.quiet();
        g.vio.ready();
        drop(r);
        g.call_back(answered);
    }
    if screen.memory.is_none() {
        return OK;
    }
    if !g.show(&screen) {
        return E_IO;
    }
    let (id, w, h) = (screen.resource, screen.width, screen.height);
    let whole = g.ok(TRANSFER_TO_HOST_2D, |c| {
        c.u32(0).u32(0).u32(w).u32(h).u64(0).u32(id).u32(0);
    }) && g.ok(RESOURCE_FLUSH, |c| {
        c.u32(0).u32(0).u32(w).u32(h).u32(id).u32(0);
    });
    if whole {
        OK
    } else {
        E_IO
    }
}

/// Writes little-endian words into a command buffer.
struct Cmd<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Cmd<'_> {
    fn u32(&mut self, v: u32) -> &mut Self {
        self.buf[self.len..self.len + 4].copy_from_slice(&v.to_le_bytes());
        self.len += 4;
        self
    }

    fn u64(&mut self, v: u64) -> &mut Self {
        self.buf[self.len..self.len + 8].copy_from_slice(&v.to_le_bytes());
        self.len += 8;
        self
    }
}

unsafe extern "C" fn modes(ctx: *mut c_void, out: *mut DisplayMode, max: usize) -> usize {
    // SAFETY: ctx is the leaked Gpu; out holds max modes.
    let g = unsafe { &*(ctx as *const Gpu) };
    let mut list: Vec<(u32, u32)> = MODES.to_vec();
    if g.preferred.0 >= 640 && !list.contains(&g.preferred) {
        list.push(g.preferred);
    }
    let n = list.len().min(max);
    for (i, &(width, height)) in list.iter().take(n).enumerate() {
        // SAFETY: i < max.
        unsafe { out.add(i).write(DisplayMode { width, height }) };
    }
    n
}

/// One monitor: the first output shows all of the screen.
unsafe extern "C" fn set_mode(ctx: *mut c_void, mode: DisplayMode, fb: *mut Framebuffer) -> Status {
    // SAFETY: ctx is the leaked Gpu; fb is valid for the call.
    let (g, fb) = unsafe { (&*(ctx as *const Gpu), &mut *fb) };
    let head = DisplayHead { output: 0, x: 0, y: 0, width: mode.width, height: mode.height };
    g.set_screen(mode, alloc::vec![head], fb)
}

unsafe extern "C" fn outputs(ctx: *mut c_void, out: *mut DisplayOutput, max: usize) -> usize {
    // SAFETY: ctx is the leaked Gpu; out holds max outputs.
    let g = unsafe { &*(ctx as *const Gpu) };
    let list = g.outputs();
    for (i, o) in list.iter().take(max).enumerate() {
        // SAFETY: i < max.
        unsafe { out.add(i).write(*o) };
    }
    list.len()
}

unsafe extern "C" fn set_heads(ctx: *mut c_void, size: DisplayMode, heads: *const DisplayHead, count: usize, fb: *mut Framebuffer) -> Status {
    if heads.is_null() || count == 0 || count > MAX_OUTPUTS {
        return E_INVAL;
    }
    // SAFETY: ctx is the leaked Gpu; heads holds count heads and fb is
    // valid for the call.
    let (g, list, fb) = unsafe { (&*(ctx as *const Gpu), core::slice::from_raw_parts(heads, count), &mut *fb) };
    g.set_screen(size, list.to_vec(), fb)
}

/// Watches the device's configuration for monitors attached or taken
/// away. The device would raise an interrupt for it, but commands are
/// polled and nothing else needs one: a look twice a second is enough.
unsafe extern "C" fn watch(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Gpu.
    let g = unsafe { &*(ctx as *const Gpu) };
    loop {
        justdrv::sleep_ms(WATCH_MS);
        let events = g.vio.config32(CONFIG_EVENTS_READ);
        if events & EVENT_DISPLAY == 0 {
            continue;
        }
        g.vio.set_config32(CONFIG_EVENTS_CLEAR, events);
        let n = g.display.load(Ordering::Acquire);
        if n >= 0 {
            justdrv::info!("monitors changed");
            justdrv::display_changed(n as u32);
        }
    }
}

unsafe extern "C" fn flush(ctx: *mut c_void, x: u32, y: u32, w: u32, h: u32) {
    // SAFETY: ctx is the leaked Gpu.
    let g = unsafe { &*(ctx as *const Gpu) };
    let screen = g.screen.lock();
    if screen.memory.is_none() || x >= screen.width || y >= screen.height {
        return;
    }
    let (w, h) = (w.min(screen.width - x), h.min(screen.height - y));
    let (id, pitch) = (screen.resource, screen.width as u64 * 4);
    g.ok(TRANSFER_TO_HOST_2D, |c| {
        c.u32(x).u32(y).u32(w).u32(h).u64(y as u64 * pitch + x as u64 * 4).u32(id).u32(0);
    });
    g.ok(RESOURCE_FLUSH, |c| {
        c.u32(x).u32(y).u32(w).u32(h).u32(id).u32(0);
    });
}

/// Takes the answers of commands sent with a callback, polling while any
/// is out (the device's interrupt line stays down).
unsafe extern "C" fn reap(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Gpu.
    let g = unsafe { &*(ctx as *const Gpu) };
    loop {
        if g.callbacks.load(Ordering::Acquire) == 0 {
            g.reaper.wait(1000);
            continue;
        }
        let mut answered = Answered::new();
        g.ring.lock().reap(&mut answered);
        g.call_back(answered);
        justdrv::sleep_ms(1);
    }
}

/// The kernel's 3D commands (`GpuDesc::submit`).
unsafe extern "C" fn submit(
    ctx: *mut c_void,
    cmd: *const u8,
    len: usize,
    answer: *mut u8,
    answer_len: usize,
    done: Option<GpuDone>,
    cookie: *mut c_void,
) -> Status {
    if cmd.is_null() || !(HEADER..=MAX_CMD).contains(&len) || answer_len > MAX_CMD {
        return E_INVAL;
    }
    // SAFETY: ctx is the leaked Gpu; the kernel passes `len` bytes at cmd
    // and room for `answer_len` at answer.
    let (g, cmd) = unsafe { (&*(ctx as *const Gpu), core::slice::from_raw_parts(cmd, len)) };
    let out = if done.is_none() && !answer.is_null() && answer_len > 0 {
        // SAFETY: as above.
        Some(unsafe { core::slice::from_raw_parts_mut(answer, answer_len) })
    } else {
        None
    };
    match g.exec(cmd, out, done.map(|d| (d, cookie))) {
        Ok(kind) => kind as Status,
        Err(e) => e,
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    let Some(vio) = Virtio::open(dev) else {
        justdrv::warn!("no usable virtio registers");
        return E_NODEV;
    };
    let Some(features) = vio.negotiate(F_VIRGL | F_RESOURCE_BLOB | F_CONTEXT_INIT | F_BLOB_ALIGNMENT) else {
        return E_IO;
    };
    let Some(q) = vio.queue(0, QUEUE) else {
        vio.set_status(justvirtio::STATUS_FAILED);
        return E_IO;
    };
    let mut slots = Vec::new();
    for _ in 0..q.size / 2 {
        let (Some(cmd), Some(answer)) = (Dma::new(PAGE), Dma::new(PAGE)) else { break };
        slots.push(Slot { cmd, answer, big_cmd: None, big_answer: None, state: Use::Free });
    }
    if slots.is_empty() {
        vio.set_status(justvirtio::STATUS_FAILED);
        return E_NOMEM;
    }
    q.quiet();
    // Commands are polled and a thread watches the monitors: the device's
    // interrupt line stays down. A monitor attached or taken away (or a
    // host window resized) raises the configuration interrupt, and a line
    // nobody takes keeps the processor in interrupts.
    let pci = justdrv::Pci(dev.id);
    pci.write16(0x04, pci.read16(0x04) | PCI_INTX_OFF);
    vio.ready();
    let scanouts = vio.config32(CONFIG_SCANOUTS).clamp(1, MAX_OUTPUTS as u32);
    let mut g = Gpu {
        vio,
        ring: Mutex::new(Ring { q, slots }),
        screen: Mutex::new(Screen { resource: 0, width: 0, height: 0, memory: None, heads: Vec::new() }),
        last_resource: AtomicU32::new(0),
        callbacks: AtomicUsize::new(0),
        reaper: Event::new(),
        preferred: (0, 0),
        features,
        scanouts,
        display: AtomicI32::new(-1),
    };
    let list = g.outputs();
    for (i, o) in list.iter().enumerate() {
        justdrv::info!("output {i}: {}x{} preferred{}", o.width, o.height, if o.flags & OUTPUT_CONNECTED != 0 { "" } else { ", off" });
    }
    g.preferred = list.first().filter(|o| o.flags & OUTPUT_CONNECTED != 0).map_or((0, 0), |o| (o.width, o.height));
    let g: &'static Gpu = Box::leak(Box::new(g));
    let desc: &'static DisplayDesc = Box::leak(Box::new(DisplayDesc {
        ctx: g as *const Gpu as *mut c_void,
        modes,
        set_mode,
        flush: Some(flush),
        name: justdrv::model_name("virtio GPU"),
    }));
    let n = justdrv::display_register(dev.id, desc);
    if n < 0 {
        return n;
    }
    let ctx = g as *const Gpu as *mut c_void;
    if g.scanouts > 1 {
        justdrv::display_heads(n as u32, ctx, outputs, set_heads);
        g.display.store(n, Ordering::Release);
        justdrv::spawn("virtiogpu-watch", watch, ctx);
    }
    justdrv::power_hooks(dev.id, ctx, Some(suspend), resume);
    if g.features & F_VIRGL != 0 {
        three_d(dev, g, ctx);
    }
    OK
}

/// Offers the device's 3D to programs: the kernel's render node.
fn three_d(dev: &DeviceInfo, g: &'static Gpu, ctx: *mut c_void) {
    let capsets = g.vio.config32(CONFIG_CAPSETS);
    let blob_alignment = if g.features & F_BLOB_ALIGNMENT != 0 { g.vio.config32(CONFIG_BLOB_ALIGNMENT) } else { 0 };
    let (shm_phys, shm_size) = if g.features & F_RESOURCE_BLOB != 0 { g.vio.shared_memory(dev, SHM_HOST_VISIBLE).unwrap_or((0, 0)) } else { (0, 0) };
    justdrv::info!(
        "3D: {capsets} capsets, blob {}, contexts {}, host memory {} MiB",
        g.features & F_RESOURCE_BLOB != 0,
        g.features & F_CONTEXT_INIT != 0,
        shm_size >> 20
    );
    if justdrv::spawn("virtiogpu-reap", reap, ctx) < 0 {
        return;
    }
    let desc: &'static GpuDesc = Box::leak(Box::new(GpuDesc { ctx, features: g.features, capsets, blob_alignment, shm_phys, shm_size, submit }));
    let n = justdrv::gpu_register(dev.id, desc);
    if n < 0 {
        justdrv::warn!("3D not offered: {n}");
    }
}
