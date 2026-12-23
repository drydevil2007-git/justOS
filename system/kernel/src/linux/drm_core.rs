//! What the DRM drivers for real GPUs (i915.rs, amdgpu.rs) have in common:
//! an ioctl's argument, the handles of a file's buffers, buffers between
//! processes (PRIME) and sync objects (binary and timeline).
//!
//! The layouts follow Linux's include/uapi/drm/drm.h (MIT licensed).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use super::drm::{Bo, Fence};
use super::fd::{self, Desc, Kind};
use super::{err, user_bytes, user_bytes_mut};
use crate::sync::Mutex;
use crate::task::WaitQueue;

/// Woken whenever a fence of this device is signaled or a sync object
/// changes, for those waiting on several at once.
pub static CHANGED: WaitQueue = WaitQueue::new();

/// Signals `f` and wakes those waiting on sync objects.
pub fn signal(f: &Fence) {
    f.signal();
    CHANGED.notify_all();
}

// ----------------------------------------------------------------------------
// Sync objects

/// A sync object: the fences of its timeline points, in order (a binary
/// one has at most one, at point 0).
#[derive(Default, Clone)]
pub struct Syncobj {
    points: Vec<(u64, Arc<Fence>)>,
}

impl Syncobj {
    pub fn replace(&mut self, f: Arc<Fence>) {
        self.points.clear();
        self.points.push((0, f));
    }

    pub fn add(&mut self, point: u64, f: Arc<Fence>) {
        if point == 0 {
            return self.replace(f);
        }
        // Points already done before this one need not be kept.
        let done = self.points.iter().take_while(|p| p.1.ready()).count();
        if done > 1 {
            self.points.drain(..done - 1);
        }
        self.points.push((point, f));
    }

    pub fn fence(&self) -> Option<Arc<Fence>> {
        self.points.last().map(|p| p.1.clone())
    }

    /// The last point reached (all before it done too).
    pub fn value(&self) -> u64 {
        let mut v = 0;
        for (p, f) in &self.points {
            if !f.ready() {
                break;
            }
            v = *p;
        }
        v
    }

    pub fn last_submitted(&self) -> u64 {
        self.points.last().map_or(0, |p| p.0)
    }

    /// The fence that reaching `point` waits for (None: not submitted yet).
    pub fn fence_for(&self, point: u64) -> Option<Arc<Fence>> {
        if point == 0 {
            return self.fence();
        }
        self.points.iter().find(|p| p.0 >= point).map(|p| p.1.clone())
    }
}

// ----------------------------------------------------------------------------
// A file's objects

#[derive(Default)]
pub struct Objects {
    pub handles: BTreeMap<u32, Arc<Bo>>,
    next: u32,
    pub syncobjs: BTreeMap<u32, Syncobj>,
    next_sync: u32,
}

impl Objects {
    /// A handle for a new sync object.
    pub fn sync_handle(&mut self, s: Syncobj) -> u32 {
        self.next_sync += 1;
        self.syncobjs.insert(self.next_sync, s);
        self.next_sync
    }

    pub fn add(&mut self, bo: Arc<Bo>) -> u32 {
        if let Some((&h, _)) = self.handles.iter().find(|(_, b)| Arc::ptr_eq(b, &bo)) {
            return h;
        }
        self.next += 1;
        self.handles.insert(self.next, bo);
        self.next
    }

    pub fn bo(&self, handle: u32) -> Result<Arc<Bo>, i64> {
        self.handles.get(&handle).cloned().ok_or(-err::ENOENT)
    }

    pub fn sync(&mut self, handle: u32) -> Result<&mut Syncobj, i64> {
        self.syncobjs.get_mut(&handle).ok_or(-err::ENOENT)
    }
}

/// The objects of a DRM file.
#[derive(Default)]
pub struct Shared {
    pub st: Mutex<Objects>,
}

impl Shared {
    pub fn bo(&self, handle: u32) -> Result<Arc<Bo>, i64> {
        self.st.lock().bo(handle)
    }

    /// A handle for a buffer (the one it has, if it has one).
    pub fn add(&self, bo: Arc<Bo>) -> u32 {
        self.st.lock().add(bo)
    }

    /// The fence of a sync object's point that work is to run after. A
    /// point not submitted yet is waited for (Vulkan's queue thread submits
    /// in order; another process may still be submitting).
    pub fn fence_to_wait(&self, handle: u32, point: u64) -> Option<Arc<Fence>> {
        let mut fence = None;
        wait_until(crate::time::uptime_ns() + 10_000_000_000, || {
            fence = self.st.lock().syncobjs.get(&handle).and_then(|s| s.fence_for(point));
            fence.is_some()
        });
        fence
    }
}

static NEXT_BO: AtomicU32 = AtomicU32::new(1);

/// A number for a new buffer: its mappings are found by it.
pub fn next_bo() -> u32 {
    NEXT_BO.fetch_add(1, Ordering::Relaxed)
}

/// An ioctl's argument, copied in and (for those that answer) out.
pub struct Arg {
    pub buf: [u8; ARG_MAX],
}

impl Arg {
    pub fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.buf[at..at + 4].try_into().unwrap_or([0; 4]))
    }

    pub fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.buf[at..at + 8].try_into().unwrap_or([0; 8]))
    }

    pub fn set32(&mut self, at: usize, v: u32) {
        self.buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn set64(&mut self, at: usize, v: u64) {
        self.buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
}

/// The largest argument of an ioctl.
const ARG_MAX: usize = 512;

pub fn read32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap_or([0; 4]))
}

pub fn read64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or([0; 8]))
}

/// A copy of `n` bytes of the program's at `ptr`.
pub fn copy_in(ptr: u64, n: usize) -> Result<Vec<u8>, i64> {
    if n == 0 {
        return Ok(Vec::new());
    }
    Ok(user_bytes(ptr, n as u64)?.to_vec())
}

pub fn copy_out(ptr: u64, data: &[u8]) -> Result<(), i64> {
    if data.is_empty() {
        return Ok(());
    }
    user_bytes_mut(ptr, data.len() as u64)?.copy_from_slice(data);
    Ok(())
}

/// An ioctl of the driver `name`: `run` gets its number and argument.
pub fn ioctl(name: &str, req: u64, arg: u64, run: impl FnOnce(u64, &mut Arg) -> i64) -> i64 {
    let (dir, size, kind, nr) = (req >> 30, ((req >> 16) & 0x3fff) as usize, (req >> 8) & 0xff, req & 0xff);
    if kind != 0x64 || size > ARG_MAX {
        return -err::ENOTTY;
    }
    let mut a = Arg { buf: [0; ARG_MAX] };
    if dir & 1 != 0 && size > 0 {
        match user_bytes(arg, size as u64) {
            Ok(b) => a.buf[..size].copy_from_slice(b),
            Err(e) => return e,
        }
    }
    let r = run(nr, &mut a);
    // What a driver asked that failed, to see what Mesa misses (waits
    // that time out and busy buffers are no faults).
    if r < 0 && r != -err::ETIME && r != -err::EBUSY && r != -err::EINTR && r != -err::EAGAIN {
        crate::debug!("drm", "{}: {name} ioctl 0x{nr:02x} (size {size}) failed: {r}", crate::user::current_name());
    }
    if r >= 0 && dir & 2 != 0 && size > 0 {
        match user_bytes_mut(arg, size as u64) {
            Ok(b) => b.copy_from_slice(&a.buf[..size]),
            Err(e) => return e,
        }
    }
    r
}

/// The ioctls every driver answers alike.
pub fn common(f: &Shared, nr: u64, a: &mut Arg) -> i64 {
    match nr {
        0x0c => get_cap(a),
        0x2d => prime_export(f, a),
        0xbf => syncobj_create(f, a),
        0xc0 => f.st.lock().syncobjs.remove(&a.u32(0)).map_or(-err::EINVAL, |_| 0),
        0xc1 => syncobj_export(f, a),
        0xc2 => syncobj_import(f, a),
        0xc3 => syncobj_wait(f, a, false),
        0xc4 => syncobj_reset(f, a),
        0xc5 => syncobj_signal(f, a, false),
        0xca => syncobj_wait(f, a, true),
        0xcb => syncobj_query(f, a),
        0xcc => syncobj_transfer(f, a),
        0xcd => syncobj_signal(f, a, true),
        _ => -err::EINVAL,
    }
}

/// VERSION: the driver's version, name, date and description.
pub fn version(a: &mut Arg, (major, minor): (u32, u32), name: &str, date: &str, about: &str) -> i64 {
    a.set32(0, major);
    a.set32(4, minor);
    a.set32(8, 0);
    for (at, s) in [(16, name), (32, date), (48, about)] {
        let (cap, ptr) = (a.u64(at), a.u64(at + 8));
        let n = (cap as usize).min(s.len());
        if ptr != 0 && n > 0 {
            if let Err(e) = copy_out(ptr, &s.as_bytes()[..n]) {
                return e;
            }
        }
        a.set64(at, s.len() as u64);
    }
    0
}

fn get_cap(a: &mut Arg) -> i64 {
    const CAP_PRIME: u64 = 5;
    const CAP_SYNCOBJ: u64 = 0x13;
    const CAP_SYNCOBJ_TIMELINE: u64 = 0x14;
    let v = match a.u64(0) {
        CAP_PRIME => 3,
        CAP_SYNCOBJ | CAP_SYNCOBJ_TIMELINE => 1,
        1..=0x15 => 0,
        _ => return -err::EINVAL,
    };
    a.set64(8, v);
    0
}

/// The physical pages of a program's memory, made present (and its own,
/// for writing) now: for a buffer of them ([`Bo::user`]).
pub fn user_pages(ptr: u64, size: u64, write: bool) -> Result<Vec<u64>, i64> {
    if ptr % 4096 != 0 || size % 4096 != 0 || size == 0 || size > (4 << 30) {
        return Err(-err::EINVAL);
    }
    if ptr.checked_add(size).is_none_or(|e| e > crate::user::USER_TOP) {
        return Err(-err::EFAULT);
    }
    let cr3 = crate::arch::cpu::read_cr3();
    let mut pages = Vec::new();
    if pages.try_reserve_exact((size / 4096) as usize).is_err() {
        return Err(-err::ENOMEM);
    }
    let mut p = ptr;
    while p < ptr + size {
        let entry = crate::mem::paging::entry_in(cr3, p);
        let ready = entry.is_some_and(|e| e & crate::mem::paging::USER != 0 && (!write || e & crate::mem::paging::WRITE != 0));
        if !ready && !super::mm::fault(p, write) {
            return Err(-err::EFAULT);
        }
        match crate::mem::paging::translate_in(cr3, p) {
            Some(phys) => pages.push(phys & !0xfff),
            None => return Err(-err::EFAULT),
        }
        p += 4096;
    }
    Ok(pages)
}

/// A mapping of the file at `off`: the buffer and where in it it starts.
pub fn mmap_target(f: &Shared, off: u64, len: u64) -> Result<(Arc<Bo>, u64), i64> {
    let id = (off >> 32) as u32;
    let inner = off & 0xffff_ffff;
    let bo = f.st.lock().handles.values().find(|b| b.id() == id).cloned().ok_or(-err::EINVAL)?;
    if inner.checked_add(len).is_none_or(|e| e > bo.size()) {
        return Err(-err::EINVAL);
    }
    Ok((bo, inner))
}

/// Waits until `ready`, or the uptime reaches `until_ns`. Whether ready.
pub fn wait_until(until_ns: u64, mut ready: impl FnMut() -> bool) -> bool {
    loop {
        if ready() {
            return true;
        }
        let now = crate::time::uptime_ns();
        if now >= until_ns {
            return false;
        }
        let ms = ((until_ns - now) / 1_000_000).clamp(1, 10);
        CHANGED.wait_for_timeout(ms, || ready().then_some(()));
    }
}

// --- Buffers between processes

fn prime_export(f: &Shared, a: &mut Arg) -> i64 {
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

/// `fits`: whether the device can use the buffer.
pub fn prime_import(f: &Shared, a: &mut Arg, fits: impl FnOnce(&Bo) -> bool) -> i64 {
    let Some(d) = fd::get(a.u32(8) as i32) else { return -err::EBADF };
    let Kind::DmaBuf(bo) = &d.kind else { return -err::EINVAL };
    if !fits(bo) {
        return -err::EINVAL;
    }
    let handle = f.st.lock().add(bo.clone());
    a.set32(0, handle);
    0
}

// --- Sync objects

fn syncobj_create(f: &Shared, a: &mut Arg) -> i64 {
    const SIGNALED: u32 = 1;
    let flags = a.u32(4);
    let mut s = Syncobj::default();
    if flags & SIGNALED != 0 {
        s.replace(Fence::done());
    }
    let h = f.st.lock().sync_handle(s);
    a.set32(0, h);
    0
}

/// HANDLE_TO_FD: only as a sync_file (EXPORT_SYNC_FILE).
fn syncobj_export(f: &Shared, a: &mut Arg) -> i64 {
    const EXPORT_SYNC_FILE: u32 = 1;
    const DRM_CLOEXEC: u32 = 0o2000000;
    let (h, flags) = (a.u32(0), a.u32(4));
    if flags & EXPORT_SYNC_FILE == 0 {
        return -err::EINVAL;
    }
    let fence = match f.st.lock().sync(h) {
        Ok(s) => s.fence(),
        Err(e) => return e,
    };
    let Some(fence) = fence else { return -err::EINVAL };
    let n = fd::install(Desc::new(Kind::Fence(fence), 0), flags & DRM_CLOEXEC != 0);
    if n < 0 {
        return n;
    }
    a.set32(8, n as u32);
    0
}

/// FD_TO_HANDLE: only a sync_file into a sync object (IMPORT_SYNC_FILE).
fn syncobj_import(f: &Shared, a: &mut Arg) -> i64 {
    const IMPORT_SYNC_FILE: u32 = 1;
    let (h, flags, n) = (a.u32(0), a.u32(4), a.u32(8) as i32);
    if flags & IMPORT_SYNC_FILE == 0 {
        return -err::EINVAL;
    }
    let Some(d) = fd::get(n) else { return -err::EBADF };
    let Kind::Fence(fence) = &d.kind else { return -err::EINVAL };
    match f.st.lock().sync(h) {
        Ok(s) => {
            s.replace(fence.clone());
            CHANGED.notify_all();
            0
        }
        Err(e) => e,
    }
}

/// The handles (and points) of an array argument.
pub fn handles(ptr: u64, points: u64, n: usize) -> Result<Vec<(u32, u64)>, i64> {
    if n > 4096 {
        return Err(-err::EINVAL);
    }
    let h = copy_in(ptr, n * 4)?;
    let p = if points != 0 { copy_in(points, n * 8)? } else { vec![0; n * 8] };
    Ok((0..n).map(|i| (read32(&h, i * 4), read64(&p, i * 8))).collect())
}

fn syncobj_wait(f: &Shared, a: &mut Arg, timeline: bool) -> i64 {
    const WAIT_ALL: u32 = 1;
    const WAIT_FOR_SUBMIT: u32 = 2;
    const WAIT_AVAILABLE: u32 = 4;
    // {handles, timeout_nsec, count, flags, first_signaled, pad,
    // deadline} or, for timelines, {handles, points, timeout_nsec, count,
    // flags, first_signaled, pad, deadline}.
    let (ptr, points, timeout, n, flags, first) =
        if timeline { (a.u64(0), a.u64(8), a.u64(16) as i64, a.u32(24) as usize, a.u32(28), 32) } else { (a.u64(0), 0, a.u64(8) as i64, a.u32(16) as usize, a.u32(20), 24) };
    let list = match handles(ptr, points, n) {
        Ok(l) => l,
        Err(e) => return e,
    };
    if n == 0 {
        return -err::EINVAL;
    }
    // Each one: done (Some(true)), not yet (Some(false)), or missing a
    // fence it may not wait for (None).
    let state = |i: usize| -> Option<bool> {
        let st = f.st.lock();
        let s = st.syncobjs.get(&list[i].0)?;
        let point = list[i].1;
        if flags & WAIT_AVAILABLE != 0 {
            let ok = if point == 0 { s.fence().is_some() } else { s.last_submitted() >= point };
            return Some(ok);
        }
        match s.fence_for(point) {
            Some(fence) => Some(if point == 0 { fence.ready() } else { s.value() >= point }),
            None if flags & WAIT_FOR_SUBMIT != 0 => Some(false),
            None => None,
        }
    };
    for i in 0..n {
        if !f.st.lock().syncobjs.contains_key(&list[i].0) {
            return -err::ENOENT;
        }
    }
    let until = if timeout <= 0 { 0 } else { timeout as u64 };
    let mut bad = false;
    let mut which = 0u32;
    let ok = wait_until(until, || {
        let mut all = true;
        for i in 0..n {
            match state(i) {
                Some(true) => {
                    if flags & WAIT_ALL == 0 {
                        which = i as u32;
                        return true;
                    }
                }
                Some(false) => all = false,
                None => {
                    bad = true;
                    return true;
                }
            }
        }
        all
    });
    if bad {
        return -err::EINVAL;
    }
    if !ok {
        return -err::ETIME;
    }
    a.set32(first, which);
    0
}

fn syncobj_reset(f: &Shared, a: &Arg) -> i64 {
    let list = match handles(a.u64(0), 0, a.u32(8) as usize) {
        Ok(l) => l,
        Err(e) => return e,
    };
    let mut st = f.st.lock();
    for (h, _) in list {
        match st.sync(h) {
            Ok(s) => s.points.clear(),
            Err(e) => return e,
        }
    }
    0
}

fn syncobj_signal(f: &Shared, a: &Arg, timeline: bool) -> i64 {
    let (ptr, points, n) = if timeline { (a.u64(0), a.u64(8), a.u32(16)) } else { (a.u64(0), 0, a.u32(8)) };
    let list = match handles(ptr, points, n as usize) {
        Ok(l) => l,
        Err(e) => return e,
    };
    let mut st = f.st.lock();
    for (h, p) in list {
        match st.sync(h) {
            Ok(s) => s.add(p, Fence::done()),
            Err(e) => return e,
        }
    }
    drop(st);
    CHANGED.notify_all();
    0
}

fn syncobj_query(f: &Shared, a: &Arg) -> i64 {
    const LAST_SUBMITTED: u32 = 1;
    let (ptr, points, n, flags) = (a.u64(0), a.u64(8), a.u32(16) as usize, a.u32(20));
    let list = match handles(ptr, 0, n) {
        Ok(l) => l,
        Err(e) => return e,
    };
    let mut out = Vec::with_capacity(n * 8);
    {
        let st = f.st.lock();
        for (h, _) in &list {
            let Some(s) = st.syncobjs.get(h) else { return -err::ENOENT };
            let v = if flags & LAST_SUBMITTED != 0 { s.last_submitted() } else { s.value() };
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    match copy_out(points, &out) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn syncobj_transfer(f: &Shared, a: &Arg) -> i64 {
    // {src_handle, dst_handle, src_point, dst_point, flags, pad}
    let (src, dst, sp, dp) = (a.u32(0), a.u32(4), a.u64(8), a.u64(16));
    let mut st = f.st.lock();
    let fence = match st.sync(src) {
        Ok(s) => s.fence_for(sp),
        Err(e) => return e,
    };
    let Some(fence) = fence else { return -err::EINVAL };
    match st.sync(dst) {
        Ok(d) => d.add(dp, fence),
        Err(e) => return e,
    }
    drop(st);
    CHANGED.notify_all();
    0
}

// ----------------------------------------------------------------------------
// The device as files (with drm.rs's)

/// A graphics card's PCI numbers and place.
pub struct PciIds {
    pub driver: &'static str,
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem: u16,
    pub revision: u8,
    pub location: u32,
}

impl PciIds {
    /// The text a sysfs file of the device holds.
    pub fn sys_file(&self, name: &str) -> Option<String> {
        let loc = self.location;
        let (v, d, sv, sd) = (self.vendor, self.device, self.subsystem_vendor, self.subsystem);
        Some(match name {
            "uevent" => alloc::format!(
                "DRIVER={}\nPCI_CLASS=30000\nPCI_ID={v:04X}:{d:04X}\nPCI_SUBSYS_ID={sv:04X}:{sd:04X}\nPCI_SLOT_NAME=0000:{:02x}:{:02x}.{}\nMODALIAS=pci:v{v:08X}d{d:08X}sv{sv:08X}sd{sd:08X}bc03sc00i00\n",
                self.driver,
                loc >> 8,
                (loc >> 3) & 0x1f,
                loc & 7
            ),
            "vendor" => alloc::format!("0x{v:04x}\n"),
            "device" => alloc::format!("0x{d:04x}\n"),
            "subsystem_vendor" => alloc::format!("0x{sv:04x}\n"),
            "subsystem_device" => alloc::format!("0x{sd:04x}\n"),
            "revision" => alloc::format!("0x{:02x}\n", self.revision),
            "class" => String::from("0x030000\n"),
            _ => return None,
        })
    }
}
