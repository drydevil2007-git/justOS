//! /dev/dri/renderD128: the GPU as Linux's virtio_gpu DRM driver shows it
//! to programs, for Mesa's virgl and Venus (Vulkan) drivers.
//!
//! An open is a DRM file: a GPU context (made by CONTEXT_INIT, Venus or
//! virgl) and the buffers it made (GEM handles). The commands programs
//! send go to the host as they are (SUBMIT_3D), through the driver's
//! submit call; the host runs them on its own GPU.
//!
//! Buffers are blob resources of the host's memory: a buffer a program
//! maps is shown by the host in the device's shared memory region
//! (RESOURCE_MAP_BLOB), and the program's mapping points there. A dma-buf
//! descriptor (PRIME) carries a buffer to another process.
//!
//! A command sent with FENCE_FD_OUT gives a fence descriptor (a sync_file)
//! that becomes readable once the host has done the work. Mesa simulates
//! DRM sync objects with these, so no more is needed.
//!
//! libdrm finds the device through /dev/dri and sysfs
//! (/sys/dev/char/226:128): its PCI address and ids, made up here from the
//! device's.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::fd::{self, Desc, Kind};
use super::{err, user_bytes, user_bytes_mut};
use crate::dev::gpu::{self, Gpu};
use crate::sync::{IrqLock, Mutex};
use crate::task::WaitQueue;

/// The render node's device numbers (226:128, as glibc packs them).
pub const RDEV: u64 = 0xe280;
pub const NODE: &str = "/dev/dri/renderD128";

// virtio-gpu commands and answers.
const RESOURCE_UNREF: u32 = 0x0102;
const GET_CAPSET_INFO: u32 = 0x0108;
const GET_CAPSET: u32 = 0x0109;
const RESOURCE_CREATE_BLOB: u32 = 0x010c;
const CTX_CREATE: u32 = 0x0200;
const CTX_DESTROY: u32 = 0x0201;
const CTX_ATTACH_RESOURCE: u32 = 0x0202;
const CTX_DETACH_RESOURCE: u32 = 0x0203;
const SUBMIT_3D: u32 = 0x0207;
const RESOURCE_MAP_BLOB: u32 = 0x0208;
const RESOURCE_UNMAP_BLOB: u32 = 0x0209;
const OK_NODATA: u32 = 0x1100;
const OK_CAPSET_INFO: u32 = 0x1102;
const OK_CAPSET: u32 = 0x1103;
const OK_MAP_INFO: u32 = 0x1106;
const FLAG_FENCE: u32 = 1;
const FLAG_INFO_RING_IDX: u32 = 2;
const HEADER: usize = 24;

/// Features of the device (GpuDesc::features).
const F_VIRGL: u64 = 1 << 0;
const F_RESOURCE_BLOB: u64 = 1 << 3;
const F_CONTEXT_INIT: u64 = 1 << 4;

/// Blob memory and flags (DRM_VIRTGPU_RESOURCE_CREATE_BLOB).
const BLOB_MEM_HOST3D: u32 = 2;
const BLOB_FLAG_MAPPABLE: u32 = 1;
/// How the host's mapping may be cached (RESOURCE_MAP_BLOB's answer).
const MAP_CACHE_UNCACHED: u32 = 2;
const MAP_CACHE_WC: u32 = 3;

/// The largest command a program sends at once, and buffer.
const MAX_COMMAND: usize = 16 << 20;
const MAX_BUFFER: u64 = 4 << 30;

// ----------------------------------------------------------------------------
// The device as files

/// Whether the GPU is there (a driver registered 3D).
pub fn present() -> bool {
    gpu::get().is_some()
}

/// The render nodes there are: 128 (virtio-gpu), 129 (Intel, i915)
/// and 130 (AMD, amdgpu).
fn minors() -> Vec<u32> {
    let mut v = Vec::new();
    if present() {
        v.push(128);
    }
    if super::i915::device().is_some() {
        v.push(super::i915::MINOR);
    }
    if super::amdgpu::device().is_some() {
        v.push(super::amdgpu::MINOR);
    }
    v
}

/// The PCI address of the GPU, as sysfs writes it ("0000:00:02.0").
fn slot_name(g: &Gpu) -> String {
    let loc = g.info.location;
    alloc::format!("0000:{:02x}:{:02x}.{}", loc >> 8, (loc >> 3) & 0x1f, loc & 7)
}

/// The node's minor number in a sysfs path ("/sys/dev/char/226:129/..."),
/// and the rest of the path.
fn sys_split(text: &str) -> Option<(u32, &str)> {
    let rest = text.strip_prefix("/sys/dev/char/226:")?;
    let end = rest.find('/').unwrap_or(rest.len());
    let minor: u32 = rest[..end].parse().ok()?;
    minors().contains(&minor).then_some((minor, &rest[end..]))
}

/// The folders: /dev/dri and the devices' in sysfs.
pub fn dir(text: &str) -> Option<Vec<(String, bool)>> {
    let all = minors();
    if all.is_empty() {
        return None;
    }
    let list = |names: &[(&str, bool)]| {
        let mut v = vec![(String::from("."), true), (String::from(".."), true)];
        v.extend(names.iter().map(|&(n, d)| (String::from(n), d)));
        Some(v)
    };
    let dots = || vec![(String::from("."), true), (String::from(".."), true)];
    let text = text.trim_end_matches('/');
    match text {
        "/dev/dri" => {
            let mut v = dots();
            v.extend(all.iter().map(|m| (alloc::format!("renderD{m}"), false)));
            Some(v)
        }
        "/sys/dev" => list(&[("char", true)]),
        "/sys/dev/char" => {
            let mut v = dots();
            v.extend(all.iter().map(|m| (alloc::format!("226:{m}"), true)));
            Some(v)
        }
        _ => {
            let (minor, rest) = sys_split(text)?;
            let node = alloc::format!("renderD{minor}");
            match rest {
                "" => list(&[("device", true), ("subsystem", true), ("dev", false), ("uevent", false)]),
                "/device" => list(&[
                    ("drm", true),
                    ("subsystem", true),
                    ("uevent", false),
                    ("vendor", false),
                    ("device", false),
                    ("subsystem_vendor", false),
                    ("subsystem_device", false),
                    ("revision", false),
                    ("class", false),
                ]),
                "/device/drm" => {
                    let mut v = dots();
                    v.push((node, true));
                    Some(v)
                }
                r if r == alloc::format!("/device/drm/{node}") => list(&[("dev", false), ("uevent", false)]),
                // Where the links lead (the PCI bus, the DRM class).
                "/device/subsystem" | "/subsystem" => list(&[]),
                _ => None,
            }
        }
    }
}

/// The links: what a device's "subsystem" is.
pub fn link(text: &str) -> Option<String> {
    match sys_split(text.trim_end_matches('/'))?.1 {
        "/device/subsystem" => Some(String::from("../../../bus/pci")),
        "/subsystem" => Some(String::from("../../../../class/drm")),
        _ => None,
    }
}

/// The nodes themselves, opened: DRM files. The sysfs files: their text.
pub fn file(text: &str) -> Option<Kind> {
    if text == super::i915::NODE {
        return super::i915::open();
    }
    if text == super::amdgpu::NODE {
        return super::amdgpu::open();
    }
    if text == NODE {
        gpu::get()?;
        return Some(Kind::Drm(Arc::new(Drm { st: Mutex::new(State::default()) })));
    }
    let (minor, rest) = sys_split(text)?;
    let node = alloc::format!("/device/drm/renderD{minor}");
    let data = if rest == "/dev" || rest.strip_prefix(node.as_str()) == Some("/dev") {
        alloc::format!("226:{minor}\n")
    } else if rest == "/uevent" || rest.strip_prefix(node.as_str()) == Some("/uevent") {
        alloc::format!("MAJOR=226\nMINOR={minor}\nDEVNAME=dri/renderD{minor}\nDEVTYPE=drm_minor\n")
    } else if minor == super::i915::MINOR {
        super::i915::device()?.info.ids().sys_file(rest.strip_prefix("/device/")?)?
    } else if minor == super::amdgpu::MINOR {
        super::amdgpu::device()?.ids.sys_file(rest.strip_prefix("/device/")?)?
    } else {
        let g = gpu::get()?;
        let i = g.info;
        match rest {
            "/device/uevent" => alloc::format!(
                "DRIVER=virtio-pci\nPCI_CLASS={:X}{:02X}{:02X}\nPCI_ID={:04X}:{:04X}\nPCI_SUBSYS_ID={:04X}:{:04X}\nPCI_SLOT_NAME={}\nMODALIAS=pci:v{:08X}d{:08X}\n",
                i.class,
                i.subclass,
                i.prog_if,
                i.vendor,
                i.device,
                i.subsystem_vendor,
                i.subsystem,
                slot_name(&g),
                i.vendor,
                i.device
            ),
            "/device/vendor" => alloc::format!("0x{:04x}\n", i.vendor),
            "/device/device" => alloc::format!("0x{:04x}\n", i.device),
            "/device/subsystem_vendor" => alloc::format!("0x{:04x}\n", i.subsystem_vendor),
            "/device/subsystem_device" => alloc::format!("0x{:04x}\n", i.subsystem),
            "/device/revision" => alloc::format!("0x{:02x}\n", i.revision),
            "/device/class" => alloc::format!("0x{:02x}{:02x}{:02x}\n", i.class, i.subclass, i.prog_if),
            _ => return None,
        }
    };
    Some(Kind::Virtual { data: data.into_bytes(), pos: IrqLock::new(0), sink: None })
}

/// The device numbers of the node `text` (stat without opening it).
pub fn node_rdev(text: &str) -> Option<u64> {
    if text == NODE && present() {
        Some(RDEV)
    } else if text == super::i915::NODE && super::i915::device().is_some() {
        Some(super::i915::RDEV)
    } else if text == super::amdgpu::NODE && super::amdgpu::device().is_some() {
        Some(super::amdgpu::RDEV)
    } else {
        None
    }
}

// ----------------------------------------------------------------------------
// Talking to the driver

/// A command: header and body, little-endian words.
struct Cmd(Vec<u8>);

impl Cmd {
    fn new(kind: u32, flags: u32, fence: u64, ctx: u32, ring: u8) -> Cmd {
        let mut c = Cmd(Vec::with_capacity(64));
        c.u32(kind).u32(flags).u64(fence).u32(ctx).u32(ring as u32);
        c
    }

    fn u32(&mut self, v: u32) -> &mut Cmd {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn u64(&mut self, v: u64) -> &mut Cmd {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
}

/// Sends a command and waits: the answer's type (0 for none), the answer
/// in `answer`.
fn call(g: &Gpu, cmd: &Cmd, answer: &mut [u8]) -> u32 {
    // SAFETY: the driver's submit with buffers valid for the call.
    let r = unsafe { (g.desc.submit)(g.desc.ctx, cmd.0.as_ptr(), cmd.0.len(), answer.as_mut_ptr(), answer.len(), None, core::ptr::null_mut()) };
    if r < 0 {
        0
    } else {
        r as u32
    }
}

fn ok(g: &Gpu, cmd: &Cmd) -> bool {
    let mut a = [0u8; HEADER];
    call(g, cmd, &mut a) == OK_NODATA
}

unsafe extern "C" fn nothing(_: *mut c_void, _: u32) {}

/// Sends a command without waiting; `done(cookie)` once answered.
fn send(g: &Gpu, cmd: &Cmd, done: justdk::GpuDone, cookie: *mut c_void) -> bool {
    // SAFETY: the driver copies the command before it returns.
    unsafe { (g.desc.submit)(g.desc.ctx, cmd.0.as_ptr(), cmd.0.len(), core::ptr::null_mut(), 0, Some(done), cookie) >= 0 }
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The capability sets: (id, max version, max size), asked once.
static CAPSETS: Mutex<Option<Vec<(u32, u32, u32)>>> = Mutex::new(None);
/// Their contents, by id and version.
static CAPSET_DATA: Mutex<BTreeMap<(u32, u32), Vec<u8>>> = Mutex::new(BTreeMap::new());

fn capsets(g: &Gpu) -> Vec<(u32, u32, u32)> {
    let mut known = CAPSETS.lock();
    if let Some(list) = &*known {
        return list.clone();
    }
    let mut list = Vec::new();
    for i in 0..g.desc.capsets.min(32) {
        let mut a = [0u8; HEADER + 16];
        let mut c = Cmd::new(GET_CAPSET_INFO, 0, 0, 0, 0);
        c.u32(i).u32(0);
        if call(g, &c, &mut a) == OK_CAPSET_INFO {
            list.push((word(&a, HEADER), word(&a, HEADER + 4), word(&a, HEADER + 8)));
        }
    }
    crate::info!("drm", "capsets {:?}", list);
    *known = Some(list.clone());
    list
}

fn capset(g: &Gpu, id: u32, version: u32) -> Option<Vec<u8>> {
    let (_, max_version, size) = capsets(g).into_iter().find(|c| c.0 == id)?;
    if version > max_version || size as usize > MAX_COMMAND {
        return None;
    }
    let mut cache = CAPSET_DATA.lock();
    if let Some(d) = cache.get(&(id, version)) {
        return Some(d.clone());
    }
    let mut a = vec![0u8; HEADER + size as usize];
    let mut c = Cmd::new(GET_CAPSET, 0, 0, 0, 0);
    c.u32(id).u32(version);
    if call(g, &c, &mut a) != OK_CAPSET {
        return None;
    }
    let d = a.split_off(HEADER);
    cache.insert((id, version), d.clone());
    Some(d)
}

// ----------------------------------------------------------------------------
// The shared memory region

/// Its free ranges (offset, size); None until first used.
static SHM_FREE: IrqLock<Option<Vec<(u64, u64)>>> = IrqLock::new(None);

fn shm_alloc(g: &Gpu, size: u64) -> Option<u64> {
    let align = (g.desc.blob_alignment as u64).max(4096).next_power_of_two();
    let mut free = SHM_FREE.lock();
    let list = free.get_or_insert_with(|| if g.desc.shm_size > 0 { vec![(0, g.desc.shm_size)] } else { Vec::new() });
    for i in 0..list.len() {
        let (start, len) = list[i];
        let at = start.next_multiple_of(align);
        if at + size > start + len {
            continue;
        }
        let end = start + len;
        list.remove(i);
        if at > start {
            list.push((start, at - start));
        }
        if at + size < end {
            list.push((at + size, end - at - size));
        }
        list.sort_unstable();
        return Some(at);
    }
    None
}

fn shm_free(at: u64, size: u64) {
    let mut free = SHM_FREE.lock();
    let Some(list) = free.as_mut() else { return };
    list.push((at, size));
    list.sort_unstable();
    // Neighbours become one.
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(list.len());
    for &(s, l) in list.iter() {
        match merged.last_mut() {
            Some((ms, ml)) if *ms + *ml == s => *ml += l,
            _ => merged.push((s, l)),
        }
    }
    *list = merged;
}

/// The range a buffer was shown in, given back once the host let it go.
unsafe extern "C" fn unmapped(cookie: *mut c_void, _: u32) {
    // SAFETY: the box made in Bo::drop.
    let range = unsafe { alloc::boxed::Box::from_raw(cookie as *mut (u64, u64)) };
    shm_free(range.0, range.1);
}

// ----------------------------------------------------------------------------
// Buffers and fences

/// A buffer: a blob resource of the host's, or (for a GPU that reads the
/// computer's memory, such as Intel's) pages of memory of its own.
pub struct Bo {
    res: u32,
    size: u64,
    blob_mem: u32,
    flags: u32,
    /// Where the host shows it once mapped: its offset in the shared
    /// region and the paging flags for its caching.
    map: Mutex<Option<(u64, u64)>>,
    /// The frames of a buffer in the computer's memory (empty for a
    /// host's).
    pages: Vec<u64>,
    /// Its place in an AMD GPU's video memory.
    video: Option<super::amdgpu::Video>,
    /// What amdgpu.rs keeps of it.
    pub extra: Mutex<super::amdgpu::Extra>,
}

impl Bo {
    /// A buffer in an AMD GPU's video memory.
    pub fn video(id: u32, size: u64, video: super::amdgpu::Video) -> Bo {
        Bo { res: id, size, blob_mem: 0, flags: 0, map: Mutex::new(None), pages: Vec::new(), video: Some(video), extra: Mutex::default() }
    }

    pub fn is_video(&self) -> bool {
        self.video.is_some()
    }

    pub fn video_memory(&self) -> Option<&super::amdgpu::Video> {
        self.video.as_ref()
    }

    /// Whether a program may map it.
    pub fn is_mappable(&self) -> bool {
        self.is_system() || self.video.as_ref().map_or_else(|| self.map.lock().is_some(), |v| v.phys(0).is_some())
    }

    /// Has the host show the buffer in the shared region (once).
    fn mapped(&self, g: &Gpu) -> Result<(u64, u64), i64> {
        let mut m = self.map.lock();
        if let Some(v) = *m {
            return Ok(v);
        }
        if self.flags & BLOB_FLAG_MAPPABLE == 0 || g.desc.shm_size == 0 {
            return Err(-err::EINVAL);
        }
        let at = shm_alloc(g, self.size).ok_or(-err::ENOMEM)?;
        let mut a = [0u8; HEADER + 8];
        let mut c = Cmd::new(RESOURCE_MAP_BLOB, 0, 0, 0, 0);
        c.u32(self.res).u32(0).u64(at);
        if call(g, &c, &mut a) != OK_MAP_INFO {
            shm_free(at, self.size);
            return Err(-err::EINVAL);
        }
        let cache = match word(&a, HEADER) & 0xf {
            MAP_CACHE_UNCACHED => crate::mem::paging::NO_CACHE,
            MAP_CACHE_WC => crate::mem::paging::WRITE_COMBINE,
            _ => 0,
        };
        *m = Some((at, cache));
        Ok((at, cache))
    }

    /// A buffer of `size` bytes of zeroed memory, numbered `id` (the
    /// number its mappings are found by); None without the memory.
    pub fn system(id: u32, size: u64) -> Option<Bo> {
        let n = size.div_ceil(4096) as usize;
        let mut pages = Vec::new();
        pages.try_reserve_exact(n).ok()?;
        for _ in 0..n {
            match crate::mem::frame::alloc() {
                Some(p) => pages.push(p),
                None => {
                    pages.into_iter().for_each(crate::mem::frame::free);
                    return None;
                }
            }
        }
        Some(Bo { res: id, size: n as u64 * 4096, blob_mem: 0, flags: 0, map: Mutex::new(None), pages, video: None, extra: Mutex::default() })
    }

    /// A buffer of pages a program already has (i915's USERPTR): each
    /// frame is kept until the buffer goes, whatever the program does
    /// with its mapping meanwhile.
    pub fn user(id: u32, pages: Vec<u64>) -> Bo {
        pages.iter().for_each(|&p| crate::mem::frame::share(p));
        Bo { res: id, size: pages.len() as u64 * 4096, blob_mem: 0, flags: 0, map: Mutex::new(None), pages, video: None, extra: Mutex::default() }
    }

    /// The physical pages of a buffer of the computer's memory.
    pub fn frames(&self) -> &[u64] {
        &self.pages
    }

    pub fn is_system(&self) -> bool {
        !self.pages.is_empty()
    }

    /// Its number (the resource's, or the one given to [`Bo::system`]).
    pub fn id(&self) -> u32 {
        self.res
    }

    /// The page at `off` for a mapping: its physical address and caching.
    pub fn page(&self, off: u64) -> Option<(u64, u64)> {
        if off >= self.size {
            return None;
        }
        if self.is_system() {
            return Some((self.pages[(off / 4096) as usize], 0));
        }
        if let Some(v) = &self.video {
            return v.phys(off).map(|p| (p, crate::mem::paging::WRITE_COMBINE));
        }
        let g = gpu::get()?;
        let (at, cache) = (*self.map.lock())?;
        Some((g.desc.shm_phys + at + off, cache))
    }

    pub fn size(&self) -> u64 {
        self.size
    }
}

impl Drop for Bo {
    fn drop(&mut self) {
        if self.is_system() {
            core::mem::take(&mut self.pages).into_iter().for_each(crate::mem::frame::free);
            return;
        }
        if let Some(v) = &self.video {
            return v.free(self.size);
        }
        let Some(g) = gpu::get() else { return };
        if let Some((at, _)) = *self.map.lock() {
            let mut c = Cmd::new(RESOURCE_UNMAP_BLOB, 0, 0, 0, 0);
            c.u32(self.res).u32(0);
            let cookie = alloc::boxed::Box::into_raw(alloc::boxed::Box::new((at, self.size)));
            if !send(&g, &c, unmapped, cookie as *mut c_void) {
                // SAFETY: not handed over.
                drop(unsafe { alloc::boxed::Box::from_raw(cookie) });
            }
        }
        let mut c = Cmd::new(RESOURCE_UNREF, 0, 0, 0, 0);
        c.u32(self.res).u32(0);
        send(&g, &c, nothing, core::ptr::null_mut());
    }
}

/// A fence: readable once the host did the work before it.
pub struct Fence {
    signaled: AtomicBool,
    pub wq: Arc<WaitQueue>,
}

impl Fence {
    /// A fence not yet signaled.
    pub fn new() -> Arc<Fence> {
        Arc::new(Fence { signaled: AtomicBool::new(false), wq: Arc::new(WaitQueue::new()) })
    }

    /// A fence already signaled.
    pub fn done() -> Arc<Fence> {
        Arc::new(Fence { signaled: AtomicBool::new(true), wq: Arc::new(WaitQueue::new()) })
    }

    /// Marks the work done and wakes those waiting.
    pub fn signal(&self) {
        self.signaled.store(true, Ordering::Release);
        self.wq.notify_all();
    }

    pub fn ready(&self) -> bool {
        self.signaled.load(Ordering::Acquire)
    }
}

unsafe extern "C" fn fence_done(cookie: *mut c_void, _: u32) {
    // SAFETY: the reference made when the command was sent.
    let f = unsafe { Arc::from_raw(cookie as *const Fence) };
    f.signaled.store(true, Ordering::Release);
    f.wq.notify_all();
}

static NEXT_RES: AtomicU32 = AtomicU32::new(0x1000);
static NEXT_CTX: AtomicU32 = AtomicU32::new(1);
static NEXT_FENCE: AtomicU64 = AtomicU64::new(1);

// ----------------------------------------------------------------------------
// A DRM file

#[derive(Default)]
struct State {
    /// The context on the host (0: none yet).
    ctx: u32,
    handles: BTreeMap<u32, Arc<Bo>>,
    next: u32,
    /// The handles of buffers another file made: the host lets this file's
    /// context use them only once they are attached to it.
    foreign: BTreeSet<u32>,
}

impl State {
    fn add(&mut self, bo: Arc<Bo>) -> u32 {
        if let Some((&h, _)) = self.handles.iter().find(|(_, b)| Arc::ptr_eq(b, &bo)) {
            return h;
        }
        self.next += 1;
        self.handles.insert(self.next, bo);
        self.next
    }

    /// Tells the host that this file's context uses (or no longer uses)
    /// the buffer of a foreign handle.
    fn attach(&self, g: &Gpu, handle: u32, kind: u32) {
        if let (Some(bo), true) = (self.handles.get(&handle), self.ctx != 0 && self.foreign.contains(&handle)) {
            let mut c = Cmd::new(kind, 0, 0, self.ctx, 0);
            c.u32(bo.res).u32(0);
            send(g, &c, nothing, core::ptr::null_mut());
        }
    }

    /// The file has its context: what was imported before it is attached.
    fn set_context(&mut self, g: &Gpu, ctx: u32) {
        self.ctx = ctx;
        self.foreign.iter().for_each(|&h| self.attach(g, h, CTX_ATTACH_RESOURCE));
    }

    fn bo(&self, handle: u32) -> Result<Arc<Bo>, i64> {
        self.handles.get(&handle).cloned().ok_or(-err::ENOENT)
    }
}

pub struct Drm {
    st: Mutex<State>,
}

impl Drop for Drm {
    fn drop(&mut self) {
        let ctx = self.st.lock().ctx;
        if let (Some(g), true) = (gpu::get(), ctx != 0) {
            send(&g, &Cmd::new(CTX_DESTROY, 0, 0, ctx, 0), nothing, core::ptr::null_mut());
        }
    }
}

/// An ioctl's argument, copied in and (for those that answer) out.
struct Arg {
    buf: [u8; 128],
}

impl Arg {
    fn u32(&self, at: usize) -> u32 {
        word(&self.buf, at)
    }

    fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.buf[at..at + 8].try_into().unwrap_or([0; 8]))
    }

    fn set32(&mut self, at: usize, v: u32) {
        self.buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn set64(&mut self, at: usize, v: u64) {
        self.buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
}

/// Copies `s` to a program's buffer of `cap` bytes at `ptr` (cut short).
fn put_string(ptr: u64, cap: u64, s: &str) -> Result<(), i64> {
    let n = (cap as usize).min(s.len());
    if ptr != 0 && n > 0 {
        user_bytes_mut(ptr, n as u64)?.copy_from_slice(&s.as_bytes()[..n]);
    }
    Ok(())
}

pub fn ioctl(f: &Drm, req: u64, arg: u64) -> i64 {
    let (dir, size, kind, nr) = (req >> 30, ((req >> 16) & 0x3fff) as usize, (req >> 8) & 0xff, req & 0xff);
    if kind != 0x64 || size > 128 {
        return -err::ENOTTY;
    }
    let Some(g) = gpu::get() else { return -err::ENODEV };
    let mut a = Arg { buf: [0; 128] };
    if dir & 1 != 0 && size > 0 {
        match user_bytes(arg, size as u64) {
            Ok(b) => a.buf[..size].copy_from_slice(b),
            Err(e) => return e,
        }
    }
    let r = match nr {
        0x00 => version(&mut a),
        0x09 => close(f, &g, a.u32(0)),
        0x0c => get_cap(&mut a),
        0x0d => -err::EINVAL,
        0x2d => prime_export(f, &mut a),
        0x2e => prime_import(f, &g, &mut a),
        0x41 => map(f, &g, &mut a),
        0x42 => execbuffer(f, &g, &mut a),
        0x43 => getparam(&g, &a),
        0x45 => resource_info(f, &mut a),
        // Buffers are the host's: nothing to wait for here.
        0x48 => f.st.lock().bo(a.u32(0)).map_or_else(|e| e, |_| 0),
        0x49 => get_caps(&g, &a),
        0x4a => create_blob(f, &g, &mut a),
        0x4b => context_init(f, &g, &a),
        _ => -err::EINVAL,
    };
    if r >= 0 && dir & 2 != 0 && size > 0 {
        match user_bytes_mut(arg, size as u64) {
            Ok(b) => b.copy_from_slice(&a.buf[..size]),
            Err(e) => return e,
        }
    }
    r
}

fn version(a: &mut Arg) -> i64 {
    // major, minor, patch; then the lengths and buffers of name, date and
    // description.
    a.set32(0, 0);
    a.set32(4, 1);
    a.set32(8, 0);
    for (at, s) in [(16, "virtio_gpu"), (32, "0"), (48, "virtio GPU")] {
        if let Err(e) = put_string(a.u64(at + 8), a.u64(at), s) {
            return e;
        }
        a.set64(at, s.len() as u64);
    }
    0
}

fn get_cap(a: &mut Arg) -> i64 {
    const CAP_PRIME: u64 = 5;
    let v = match a.u64(0) {
        // Import and export.
        CAP_PRIME => 3,
        1..=0x15 => 0,
        _ => return -err::EINVAL,
    };
    a.set64(8, v);
    0
}

fn getparam(g: &Gpu, a: &Arg) -> i64 {
    let f = g.desc.features;
    let v: u32 = match a.u64(0) {
        1 => (f & F_VIRGL != 0) as u32,
        2 => 1,
        3 => (f & F_RESOURCE_BLOB != 0) as u32,
        4 => (g.desc.shm_size > 0) as u32,
        5 => 0,
        6 => (f & F_CONTEXT_INIT != 0) as u32,
        7 => capsets(g).iter().filter(|c| c.0 < 32).fold(0, |m, c| m | 1 << c.0),
        8 => 1,
        9 => g.desc.blob_alignment.max(4096),
        _ => return -err::EINVAL,
    };
    match user_bytes_mut(a.u64(8), 4) {
        Ok(b) => {
            b.copy_from_slice(&v.to_le_bytes());
            0
        }
        Err(e) => e,
    }
}

fn get_caps(g: &Gpu, a: &Arg) -> i64 {
    let (id, version, addr, size) = (a.u32(0), a.u32(4), a.u64(8), a.u32(16) as usize);
    let Some(data) = capset(g, id, version) else { return -err::EINVAL };
    let n = size.min(data.len());
    if n == 0 {
        return 0;
    }
    match user_bytes_mut(addr, n as u64) {
        Ok(b) => {
            b.copy_from_slice(&data[..n]);
            0
        }
        Err(e) => e,
    }
}

/// Makes the file's context on the host (CTX_CREATE).
fn make_context(g: &Gpu, capset: u32, name: &[u8]) -> Result<u32, i64> {
    let ctx = NEXT_CTX.fetch_add(1, Ordering::Relaxed);
    let mut c = Cmd::new(CTX_CREATE, 0, 0, ctx, 0);
    let n = name.len().min(64);
    c.u32(n as u32).u32(capset & 0xff);
    let mut debug = [0u8; 64];
    debug[..n].copy_from_slice(&name[..n]);
    c.0.extend_from_slice(&debug);
    if !ok(g, &c) {
        return Err(-err::EIO);
    }
    Ok(ctx)
}

fn context_init(f: &Drm, g: &Gpu, a: &Arg) -> i64 {
    let (count, ptr) = (a.u32(0) as u64, a.u64(8));
    if count > 16 {
        return -err::EINVAL;
    }
    let mut capset = 0;
    let mut name = Vec::new();
    if count > 0 {
        let params = match user_bytes(ptr, count * 16) {
            Ok(b) => b.to_vec(),
            Err(e) => return e,
        };
        for p in params.chunks_exact(16) {
            let (key, value) = (u64::from_le_bytes(p[..8].try_into().unwrap_or([0; 8])), u64::from_le_bytes(p[8..].try_into().unwrap_or([0; 8])));
            match key {
                1 => capset = value as u32,
                2 if value > 64 => return -err::EINVAL,
                2 => {}
                // Fence events on the file are not offered.
                3 if value != 0 => return -err::EINVAL,
                3 => {}
                4 => {
                    if let Ok(b) = user_bytes(value, 64) {
                        name = b.iter().take_while(|&&c| c != 0).copied().collect();
                    }
                }
                _ => return -err::EINVAL,
            }
        }
    }
    if capset != 0 && !capsets(g).iter().any(|c| c.0 == capset) {
        return -err::EINVAL;
    }
    let mut st = f.st.lock();
    if st.ctx != 0 {
        return -err::EEXIST;
    }
    match make_context(g, capset, &name) {
        Ok(ctx) => {
            st.set_context(g, ctx);
            0
        }
        Err(e) => e,
    }
}

/// The file's context, made (as virgl's) if the program made none.
fn context(f: &Drm, g: &Gpu) -> Result<u32, i64> {
    let mut st = f.st.lock();
    if st.ctx == 0 {
        let ctx = make_context(g, 0, b"")?;
        st.set_context(g, ctx);
    }
    Ok(st.ctx)
}

/// Commands as the program wrote them, sent to its context.
fn submit(g: &Gpu, ctx: u32, data: &[u8], ring: Option<u32>, fence: Option<Arc<Fence>>) -> Result<(), i64> {
    let mut flags = 0;
    let mut id = 0;
    if fence.is_some() {
        flags |= FLAG_FENCE;
        id = NEXT_FENCE.fetch_add(1, Ordering::Relaxed);
    }
    if ring.is_some() {
        flags |= FLAG_INFO_RING_IDX;
    }
    let mut c = Cmd::new(SUBMIT_3D, flags, id, ctx, ring.unwrap_or(0) as u8);
    c.u32(data.len() as u32).u32(0);
    c.0.extend_from_slice(data);
    let sent = match fence {
        Some(f) => {
            let cookie = Arc::into_raw(f) as *mut c_void;
            let sent = send(g, &c, fence_done, cookie);
            if !sent {
                // SAFETY: not handed over.
                drop(unsafe { Arc::from_raw(cookie as *const Fence) });
            }
            sent
        }
        None => send(g, &c, nothing, core::ptr::null_mut()),
    };
    if sent {
        Ok(())
    } else {
        Err(-err::EIO)
    }
}

fn execbuffer(f: &Drm, g: &Gpu, a: &mut Arg) -> i64 {
    const FENCE_FD_IN: u32 = 1;
    const FENCE_FD_OUT: u32 = 2;
    const RING_IDX: u32 = 4;
    let (flags, size, cmd) = (a.u32(0), a.u32(4) as usize, a.u64(8));
    if flags & !(FENCE_FD_IN | FENCE_FD_OUT | RING_IDX) != 0 || size > MAX_COMMAND || size % 4 != 0 {
        return -err::EINVAL;
    }
    let ring = (flags & RING_IDX != 0).then(|| a.u32(40));
    if ring.is_some_and(|r| r >= 64) {
        return -err::EINVAL;
    }
    // A fence to wait for first: the host keeps order on a ring, so only
    // one from elsewhere needs waiting here.
    if flags & FENCE_FD_IN != 0 {
        let Some(d) = fd::get(a.u32(36) as i32) else { return -err::EINVAL };
        let Kind::Fence(fence) = &d.kind else { return -err::EINVAL };
        let mut fence = Some(fence.clone());
        drop(d);
        while let Some(f) = &fence {
            if f.wq.wait_for_timeout(50, || f.ready().then_some(())).is_some() {
                break;
            }
            if let Some(e) = super::signal::interrupted_then(|| fence = None) {
                return e;
            }
        }
    }
    let data = if size > 0 {
        match user_bytes(cmd, size as u64) {
            Ok(b) => b.to_vec(),
            Err(e) => return e,
        }
    } else {
        Vec::new()
    };
    let ctx = match context(f, g) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let fence = (flags & FENCE_FD_OUT != 0).then(|| Arc::new(Fence { signaled: AtomicBool::new(false), wq: Arc::new(WaitQueue::new()) }));
    if let Err(e) = submit(g, ctx, &data, ring, fence.clone()) {
        return e;
    }
    if let Some(fence) = fence {
        let n = fd::install(Desc::new(Kind::Fence(fence), 0), true);
        if n < 0 {
            return n;
        }
        a.set32(36, n as u32);
    }
    0
}

fn create_blob(f: &Drm, g: &Gpu, a: &mut Arg) -> i64 {
    // blob_mem, blob_flags, bo_handle, res_handle, size, pad, cmd_size,
    // cmd, blob_id.
    let (blob_mem, blob_flags, size) = (a.u32(0), a.u32(4), a.u64(16));
    let (cmd_size, cmd, blob_id) = (a.u32(28) as usize, a.u64(32), a.u64(40));
    if blob_mem != BLOB_MEM_HOST3D || blob_flags & !7 != 0 || size == 0 || size > MAX_BUFFER || cmd_size > MAX_COMMAND || cmd_size % 4 != 0 {
        return -err::EINVAL;
    }
    let size = size.next_multiple_of(4096);
    let ctx = match context(f, g) {
        Ok(c) => c,
        Err(e) => return e,
    };
    if cmd_size > 0 {
        let data = match user_bytes(cmd, cmd_size as u64) {
            Ok(b) => b.to_vec(),
            Err(e) => return e,
        };
        if let Err(e) = submit(g, ctx, &data, None, None) {
            return e;
        }
    }
    let res = NEXT_RES.fetch_add(1, Ordering::Relaxed);
    let mut c = Cmd::new(RESOURCE_CREATE_BLOB, 0, 0, ctx, 0);
    c.u32(res).u32(blob_mem).u32(blob_flags).u32(0).u64(blob_id).u64(size);
    if !ok(g, &c) {
        return -err::EINVAL;
    }
    let bo = Arc::new(Bo { res, size, blob_mem, flags: blob_flags, map: Mutex::new(None), pages: Vec::new(), video: None, extra: Mutex::default() });
    let handle = f.st.lock().add(bo);
    a.set32(8, handle);
    a.set32(12, res);
    0
}

fn resource_info(f: &Drm, a: &mut Arg) -> i64 {
    match f.st.lock().bo(a.u32(0)) {
        Ok(bo) => {
            a.set32(4, bo.res);
            a.set32(8, bo.size as u32);
            a.set32(12, bo.blob_mem);
            0
        }
        Err(e) => e,
    }
}

/// The offset to mmap a buffer at: its resource number, in the high half.
fn map(f: &Drm, g: &Gpu, a: &mut Arg) -> i64 {
    let bo = match f.st.lock().bo(a.u32(8)) {
        Ok(b) => b,
        Err(e) => return e,
    };
    if let Err(e) = bo.mapped(g) {
        return e;
    }
    a.set64(0, (bo.res as u64) << 32);
    0
}

fn prime_export(f: &Drm, a: &mut Arg) -> i64 {
    const DRM_CLOEXEC: u32 = 0o2000000;
    let bo = match f.st.lock().bo(a.u32(0)) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let flags = a.u32(4);
    let n = fd::install(Desc::new(Kind::DmaBuf(bo), flags & 3), flags & DRM_CLOEXEC != 0);
    if n < 0 {
        return n;
    }
    a.set32(8, n as u32);
    0
}

/// GEM_CLOSE: a handle goes, and the buffer with its last user.
fn close(f: &Drm, g: &Gpu, handle: u32) -> i64 {
    let mut st = f.st.lock();
    st.attach(g, handle, CTX_DETACH_RESOURCE);
    st.foreign.remove(&handle);
    let bo = st.handles.remove(&handle);
    drop(st);
    bo.map_or(-err::EINVAL, |_| 0)
}

fn prime_import(f: &Drm, g: &Gpu, a: &mut Arg) -> i64 {
    let Some(d) = fd::get(a.u32(8) as i32) else { return -err::EBADF };
    let Kind::DmaBuf(bo) = &d.kind else { return -err::EINVAL };
    // Memory of the system's or of another device's driver is no resource
    // of this host.
    if bo.is_system() || bo.is_video() {
        return -err::EINVAL;
    }
    let mut st = f.st.lock();
    let known = st.next;
    let handle = st.add(bo.clone());
    if handle > known {
        st.foreign.insert(handle);
        st.attach(g, handle, CTX_ATTACH_RESOURCE);
    }
    a.set32(0, handle);
    0
}

/// A mapping of the DRM file at `off` (from VIRTGPU_MAP): the buffer and
/// where in it the mapping starts.
pub fn mmap_target(f: &Drm, off: u64, len: u64) -> Result<(Arc<Bo>, u64), i64> {
    let res = (off >> 32) as u32;
    let inner = off & 0xffff_ffff;
    let bo = f.st.lock().handles.values().find(|b| b.res == res).cloned().ok_or(-err::EINVAL)?;
    check_range(&bo, inner, len)?;
    Ok((bo, inner))
}

/// A mapping of a dma-buf descriptor at `off`.
pub fn mmap_dmabuf(bo: &Arc<Bo>, off: u64, len: u64) -> Result<u64, i64> {
    if bo.is_system() || bo.is_video() {
        check_range(bo, off, len)?;
        return Ok(off);
    }
    let g = gpu::get().ok_or(-err::ENODEV)?;
    bo.mapped(&g)?;
    check_range(bo, off, len)?;
    Ok(off)
}

/// A dma-buf's own ioctls: its fences as sync_files (EXPORT_SYNC_FILE,
/// IMPORT_SYNC_FILE). The work on a buffer is waited for where it is
/// used, so the fence handed out is one already done.
pub fn dmabuf_ioctl(req: u64, arg: u64) -> i64 {
    let (kind, nr) = ((req >> 8) & 0xff, req & 0xff);
    if kind != b'b' as u64 {
        return -err::ENOTTY;
    }
    match nr {
        // SYNC (begin and end of the processor's access): coherent.
        0 => 0,
        2 => {
            let b = match user_bytes_mut(arg, 8) {
                Ok(b) => b,
                Err(e) => return e,
            };
            let n = fd::install(Desc::new(Kind::Fence(Fence::done()), 0), true);
            if n < 0 {
                return n;
            }
            b[4..8].copy_from_slice(&(n as i32).to_le_bytes());
            0
        }
        3 => {
            let b = match user_bytes(arg, 8) {
                Ok(b) => b,
                Err(e) => return e,
            };
            let n = i32::from_le_bytes(b[4..8].try_into().unwrap_or([0; 4]));
            match fd::get(n).map(|d| matches!(d.kind, Kind::Fence(_))) {
                Some(true) => 0,
                Some(false) => -err::EINVAL,
                None => -err::EBADF,
            }
        }
        _ => -err::ENOTTY,
    }
}

fn check_range(bo: &Bo, off: u64, len: u64) -> Result<(), i64> {
    if !bo.is_mappable() || off.checked_add(len).is_none_or(|e| e > bo.size) {
        return Err(-err::EINVAL);
    }
    Ok(())
}
