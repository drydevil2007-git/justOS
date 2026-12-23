//! /dev/dri/renderD130: an AMD GPU as Linux's amdgpu DRM driver shows it to
//! programs, for Mesa's radeonsi (OpenGL) and radv (Vulkan) drivers.
//!
//! A program allocates buffers in video memory or in the computer's (GEM
//! objects), maps them, places them itself in its GPU address space
//! (GEM_VA) and hands the GPU command buffers at addresses of it (CS), on
//! the graphics ring. Each submission has a number in its context, which
//! WAIT_CS waits for and the processor writes in the program's user fence;
//! between submissions and processes there are DRM sync objects.
//!
//! What runs the work is an AMD graphics driver ([`justdk::AmdgpuDesc`]),
//! or, for tests, [`register_test_device`]'s, which runs nothing. Jobs and
//! changes of the address space go to it in one queue: what was given
//! before is done before.
//!
//! The layouts follow Linux's include/uapi/drm/amdgpu_drm.h (MIT licensed),
//! as Mesa 26 uses them.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use justdk::{AmdgpuDesc, AmdgpuIb, AmdgpuMap, GpuDone, Status, AMDGPU_MAP_NONE, AMDGPU_MAP_SPARSE, AMDGPU_MAP_SYSTEM, AMDGPU_MAP_VIDEO};

use super::drm::{Bo, Fence};
use super::drm_core::{self, copy_in, copy_out, next_bo, read32, read64, signal, wait_until, Arg, PciIds, Shared, Syncobj, CHANGED};
use super::err;
use super::fd::{self, Desc, Kind};
use crate::sync::{IrqLock, Mutex};

/// The render node's device numbers (226:130, as glibc packs them).
pub const RDEV: u64 = 0xe282;
pub const NODE: &str = "/dev/dri/renderD130";
pub const MINOR: u32 = 130;

const PAGE: u64 = 4096;
const MAX_LIST: usize = 1 << 16;
const DOMAIN_GTT: u64 = 2;
const DOMAIN_VRAM: u64 = 4;
/// The addresses programs may use: from VA_START to VA_END, and with the
/// bits over the 48th set (the upper half) as well.
const VA_START: u64 = 0x20_0000;
const VA_BITS: u64 = (1 << 48) - 1;
const VA_END: u64 = (1 << 48) - (4 << 20);
const HOLE_START: u64 = 1 << 47;
const HOLE_END: u64 = 0xffff_8000_0000_0000;

// ----------------------------------------------------------------------------
// The device

pub struct Device {
    pub ids: PciIds,
    desc: &'static AmdgpuDesc,
    /// Bytes of video memory in use, and of the part programs map.
    used: AtomicU64,
    used_visible: AtomicU64,
    /// Work given to the driver and not yet done: what comes after it in
    /// the queue need not wait for it.
    pending: IrqLock<Vec<Arc<Fence>>>,
    /// The GPU hung: nothing runs any more.
    lost: AtomicBool,
}

static DEVICE: IrqLock<Option<Arc<Device>>> = IrqLock::new(None);
static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

pub fn device() -> Option<Arc<Device>> {
    DEVICE.lock().clone()
}

fn register(ids: PciIds, desc: &'static AmdgpuDesc) -> bool {
    let mut d = DEVICE.lock();
    if d.is_some() {
        return false;
    }
    *d = Some(Arc::new(Device {
        ids,
        desc,
        used: AtomicU64::new(0),
        used_visible: AtomicU64::new(0),
        pending: IrqLock::new(Vec::new()),
        lost: AtomicBool::new(false),
    }));
    true
}

/// An AMD graphics driver offers its GPU (`amdgpu_register`).
pub fn register_driver(dev: &justdk::DeviceInfo, desc: &'static AmdgpuDesc) -> bool {
    let ids = PciIds {
        driver: "amdgpu",
        vendor: dev.vendor,
        device: dev.device,
        subsystem_vendor: dev.subsystem_vendor,
        subsystem: dev.subsystem,
        revision: dev.revision,
        location: dev.location,
    };
    let ok = register(ids, desc);
    if ok {
        crate::info!("amdgpu", "AMD GPU {:04x} for programs at {NODE}: {} MiB of video memory", dev.device, desc.vram_size >> 20);
    }
    ok
}

/// A buffer's place in video memory.
pub struct Video {
    dev: Arc<Device>,
    offset: u64,
    /// Whether the processor reaches it.
    visible: bool,
}

impl Video {
    /// The physical address of its byte `off`, for a program's mapping.
    pub fn phys(&self, off: u64) -> Option<u64> {
        self.visible.then_some(self.dev.desc.visible_phys + self.offset + off)
    }

    pub fn free(&self, size: u64) {
        let d = &self.dev;
        // SAFETY: the driver's call with its context; nothing uses the
        // memory any more (what the GPU has mapped keeps its buffer).
        unsafe { (d.desc.mem_free)(d.desc.ctx, self.offset, size) };
        d.used.fetch_sub(size, Ordering::Relaxed);
        if self.visible {
            d.used_visible.fetch_sub(size, Ordering::Relaxed);
        }
    }
}

/// What the driver knows of a buffer, whichever process uses it.
#[derive(Default)]
pub struct Extra {
    /// The last submission that listed it.
    last: Option<Arc<Fence>>,
    /// As it was created.
    align: u64,
    domains: u64,
    flags: u64,
    /// GEM_METADATA: flags, tiling and the program's own words.
    meta_flags: u64,
    tiling: u64,
    data: Vec<u8>,
}

/// Work given to the driver: its fence, and what is kept until it is done.
struct Work {
    dev: Arc<Device>,
    done: Arc<Fence>,
    /// Buffers a change took out of the address space.
    keep: Vec<Arc<Bo>>,
    /// A job's user fence: where its number is written.
    user: Option<(Arc<Bo>, u64, u64)>,
}

unsafe extern "C" fn work_done(cookie: *mut c_void, answer: u32) {
    // SAFETY: the cookie is the Work `give` leaked, given back once.
    let mut w = unsafe { Box::from_raw(cookie as *mut Work) };
    if answer != 0 && !w.dev.lost.swap(true, Ordering::AcqRel) {
        crate::warn!("amdgpu", "the GPU did not finish its work; it is not used any more");
    }
    if let Some((bo, off, seq)) = &w.user {
        if let Some((phys, _)) = bo.page(*off) {
            // SAFETY: an aligned word in a page the buffer owns (checked by
            // submit), written as the GPU would.
            unsafe { ((crate::mem::phys_to_virt(phys) + off % PAGE) as *mut u64).write_volatile(*seq) };
        }
    }
    w.dev.pending.lock().retain(|f| !Arc::ptr_eq(f, &w.done));
    signal(&w.done);
    w.keep.clear();
}

impl Device {
    /// Queues work with `call`, which passes the driver the callback and
    /// cookie; its fence.
    fn give(self: &Arc<Self>, keep: Vec<Arc<Bo>>, user: Option<(Arc<Bo>, u64, u64)>, call: impl FnOnce(GpuDone, *mut c_void) -> Status) -> Result<Arc<Fence>, i64> {
        let done = Fence::new();
        self.pending.lock().push(done.clone());
        let work = Box::into_raw(Box::new(Work { dev: self.clone(), done: done.clone(), keep, user }));
        let r = call(work_done, work as *mut c_void);
        if r < 0 {
            self.pending.lock().retain(|f| !Arc::ptr_eq(f, &done));
            // SAFETY: the driver refused it, so it will not call work_done.
            drop(unsafe { Box::from_raw(work) });
            return Err(match r {
                justdk::E_NOMEM => -err::ENOMEM,
                justdk::E_INVAL => -err::EINVAL,
                _ => -err::EIO,
            });
        }
        Ok(done)
    }

    fn map(self: &Arc<Self>, map: AmdgpuMap, keep: Vec<Arc<Bo>>) -> Result<Arc<Fence>, i64> {
        // SAFETY: the map and its pages live for the call.
        self.give(keep, None, |done, cookie| unsafe { (self.desc.vm_map)(self.desc.ctx, &map, done, cookie) })
    }

    /// Waits for a fence, unless it is of work queued before what follows.
    fn wait_foreign(&self, f: &Arc<Fence>) {
        if !self.pending.lock().iter().any(|p| Arc::ptr_eq(p, f)) {
            wait_until(u64::MAX, || f.ready());
        }
    }

    /// `bytes` of video memory.
    fn video(self: &Arc<Self>, bytes: u64, align: u64, visible: bool) -> Option<Video> {
        let mut offset = 0;
        // SAFETY: the driver's call; offset lives for it.
        let r = unsafe { (self.desc.mem_alloc)(self.desc.ctx, bytes, align, visible, &mut offset) };
        if r < 0 {
            return None;
        }
        self.used.fetch_add(bytes, Ordering::Relaxed);
        if visible {
            self.used_visible.fetch_add(bytes, Ordering::Relaxed);
        }
        Some(Video { dev: self.clone(), offset, visible })
    }
}

// ----------------------------------------------------------------------------
// The test device: runs nothing

mod test {
    use super::*;

    static NEXT_VM: AtomicU64 = AtomicU64::new(1);
    static NEXT_BYTE: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" fn vm_create(_: *mut c_void) -> Status {
        NEXT_VM.fetch_add(1, Ordering::Relaxed) as Status
    }

    unsafe extern "C" fn vm_destroy(_: *mut c_void, _: u32) {}

    /// There is no memory a program could map.
    unsafe extern "C" fn mem_alloc(_: *mut c_void, bytes: u64, align: u64, visible: bool, offset: *mut u64) -> Status {
        if visible {
            return justdk::E_NOMEM;
        }
        let at = NEXT_BYTE.fetch_add(bytes + align, Ordering::Relaxed).next_multiple_of(align);
        // SAFETY: the caller's word.
        unsafe { *offset = at };
        justdk::OK
    }

    unsafe extern "C" fn mem_free(_: *mut c_void, _: u64, _: u64) {}

    unsafe extern "C" fn vm_map(_: *mut c_void, _: *const AmdgpuMap, done: GpuDone, cookie: *mut c_void) -> Status {
        // SAFETY: as the driver's thread would.
        unsafe { done(cookie, 0) };
        justdk::OK
    }

    unsafe extern "C" fn submit(_: *mut c_void, _: u32, _: u64, _: *const AmdgpuIb, _: usize, done: GpuDone, cookie: *mut c_void) -> Status {
        // SAFETY: as above.
        unsafe { done(cookie, 0) };
        justdk::OK
    }

    unsafe extern "C" fn clock(_: *mut c_void) -> u64 {
        crate::time::uptime_ns() / 10
    }

    pub static DESC: AmdgpuDesc = AmdgpuDesc {
        ctx: core::ptr::null_mut(),
        pci_device: 0x73bf,
        pci_revision: 0xc0,
        family: 143,
        chip_revision: 1,
        external_revision: 0x29,
        gc_major: 10,
        gc_minor: 3,
        clock_khz: 100_000,
        shader_engines: 4,
        arrays_per_engine: 2,
        units_per_array: 10,
        units: [0x3ff, 0x3ff, 0, 0, 0x3ff, 0x3ff, 0, 0, 0x3ff, 0x3ff, 0, 0, 0x3ff, 0x3ff, 0, 0],
        backends_per_engine: 4,
        backends_mask: 0xffff,
        gb_addr_config: 0x444,
        tcc_blocks: 16,
        tcc_disabled: 0,
        wave_size: 32,
        gprs: 1024,
        gs_threads: 32,
        gs_table_depth: 32,
        gs_prim_depth: 1792,
        double_offchip_lds: 1,
        vram_bits: 256,
        firmware: [64, 95, 37, 118, 125, 81],
        shader_khz: 2_660_000,
        memory_khz: 1_000_000,
        vram_size: 16 << 30,
        visible_size: 256 << 20,
        visible_phys: 0,
        vm_create,
        vm_destroy,
        mem_alloc,
        mem_free,
        vm_map,
        submit,
        clock,
    };
}

/// Registers the test device: a Navi 21 GPU (1002:73bf) that runs nothing.
/// For trying Mesa's AMD drivers without the hardware.
pub fn register_test_device() -> bool {
    let ids = PciIds {
        driver: "amdgpu",
        vendor: 0x1002,
        device: 0x73bf,
        subsystem_vendor: 0x1002,
        subsystem: 0x0e3a,
        revision: 0xc0,
        // Bus 0xfd, so as not to look like any real device.
        location: 0xfd00,
    };
    register(ids, &test::DESC)
}

// ----------------------------------------------------------------------------
// A DRM file

struct Ctx {
    /// Its number for the driver.
    client: u64,
    /// The number of its next submission, and the fences of those not yet
    /// done.
    next: u64,
    fences: BTreeMap<u64, Arc<Fence>>,
}

impl Ctx {
    fn fence(&self, seq: u64) -> Result<Arc<Fence>, i64> {
        let seq = if seq == u64::MAX { self.next - 1 } else { seq };
        if seq >= self.next {
            return Err(-err::EINVAL);
        }
        Ok(self.fences.get(&seq).cloned().unwrap_or_else(Fence::done))
    }
}

/// A range of the address space, in pages.
struct Range {
    pages: u64,
    /// The buffer (None: sparse) and the page of it the range starts at.
    bo: Option<Arc<Bo>>,
    at: u64,
}

#[derive(Default)]
struct State {
    ctxs: BTreeMap<u32, Ctx>,
    next_ctx: u32,
    lists: BTreeMap<u32, Vec<Arc<Bo>>>,
    next_list: u32,
    /// What is mapped, by first page.
    ranges: BTreeMap<u64, Range>,
}

impl State {
    fn overlaps(&self, first: u64, end: u64) -> bool {
        self.ranges.range(..end).next_back().is_some_and(|(s, r)| s + r.pages > first)
    }

    /// Forgets what is mapped between two pages: the parts taken out, each
    /// with its buffer. Ranges that go beyond keep the rest.
    fn take(&mut self, first: u64, end: u64) -> Vec<(u64, u64, Option<Arc<Bo>>)> {
        let mut out = Vec::new();
        while let Some((&s, r)) = self.ranges.range(..end).next_back() {
            let e = s + r.pages;
            if e <= first {
                break;
            }
            let (bo, at) = (r.bo.clone(), r.at);
            self.ranges.remove(&s);
            if e > end {
                self.ranges.insert(end, Range { pages: e - end, bo: bo.clone(), at: at + (end - s) });
            }
            if s < first {
                self.ranges.insert(s, Range { pages: first - s, bo: bo.clone(), at });
            }
            out.push((s.max(first), e.min(end), bo));
        }
        out
    }
}

pub struct Amdgpu {
    dev: Arc<Device>,
    vm: u32,
    /// Locked after `st` where both are.
    pub objs: Shared,
    st: Mutex<State>,
}

impl Amdgpu {
    /// Takes ranges out of the address space; the last change's fence.
    /// Their buffers are kept until the GPU is through with them.
    fn unmap(&self, parts: Vec<(u64, u64, Option<Arc<Bo>>)>) -> Result<Option<Arc<Fence>>, i64> {
        let mut last = None;
        for (first, end, bo) in parts {
            let map = AmdgpuMap {
                vm: self.vm,
                kind: AMDGPU_MAP_NONE,
                addr: first * PAGE,
                count: end - first,
                pages: core::ptr::null(),
                video: 0,
                flags: 0,
                _pad: 0,
            };
            // Were the driver to refuse, the GPU could still reach the
            // buffer: better to lose its memory than to give it away.
            let spare = bo.clone();
            match self.dev.map(map, bo.into_iter().collect()) {
                Ok(f) => last = Some(f),
                Err(e) => {
                    core::mem::forget(spare);
                    return Err(e);
                }
            }
        }
        Ok(last)
    }
}

impl Drop for Amdgpu {
    fn drop(&mut self) {
        let parts = self.st.lock().take(0, u64::MAX);
        let _ = self.unmap(parts);
        // SAFETY: the driver's call with its context.
        unsafe { (self.dev.desc.vm_destroy)(self.dev.desc.ctx, self.vm) }
    }
}

/// Opens the node: a new file with its address space.
pub fn open() -> Option<Kind> {
    let dev = device()?;
    // SAFETY: the driver's call with its context.
    let vm = unsafe { (dev.desc.vm_create)(dev.desc.ctx) };
    if vm <= 0 {
        return None;
    }
    Some(Kind::Amdgpu(Arc::new(Amdgpu { dev, vm: vm as u32, objs: Shared::default(), st: Mutex::new(State::default()) })))
}

pub fn ioctl(f: &Amdgpu, req: u64, arg: u64) -> i64 {
    drm_core::ioctl("amdgpu", req, arg, |nr, a| {
        let r = match nr {
            0x00 => Ok(drm_core::version(a, (3, 46), "amdgpu", "20150101", "AMD GPU")),
            // Its mappings keep the buffer until they go.
            0x09 => f.objs.st.lock().handles.remove(&a.u32(0)).map(|_| 0).ok_or(-err::EINVAL),
            0x2e => Ok(drm_core::prime_import(&f.objs, a, |bo| bo.is_system() || bo.is_video())),
            // amdgpu's own, from DRM_COMMAND_BASE (0x40).
            0x40 => gem_create(f, a),
            0x41 => f.objs.bo(a.u32(0)).and_then(|bo| {
                if !bo.is_mappable() {
                    return Err(-err::EPERM);
                }
                a.set64(0, (bo.id() as u64) << 32);
                Ok(0)
            }),
            0x42 => context(f, a),
            0x43 => bo_list(f, a),
            0x44 => submit(f, a),
            0x45 => info(f, a),
            0x46 => metadata(f, a),
            0x47 => wait_idle(f, a),
            0x48 => gem_va(f, a),
            0x49 => wait_cs(f, a),
            0x50 => gem_op(f, a),
            0x51 => userptr(f, a),
            0x52 => wait_fences(f, a),
            // VM: reserving a hardware address space is for debuggers.
            0x53 => {
                a.set64(0, 0);
                Ok(0)
            }
            0x54 => fence_to_handle(f, a),
            0x55 => Err(-err::EACCES),
            _ => Ok(drm_core::common(&f.objs, nr, a)),
        };
        r.unwrap_or_else(|e| e)
    })
}

/// The time an absolute timeout means (what does not fit: no end).
fn until(timeout: u64) -> u64 {
    if timeout > i64::MAX as u64 { u64::MAX } else { timeout }
}

// --- Buffers

/// GEM_CREATE {size, alignment, domains, flags} -> {handle}.
fn gem_create(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    const NO_CPU_ACCESS: u64 = 1 << 1;
    const ENCRYPTED: u64 = 1 << 10;
    let (size, align, domains, flags) = (a.u64(0), a.u64(8), a.u64(16), a.u64(24));
    let d = &f.dev;
    // GDS, GWS, OA and doorbells are not offered.
    if size == 0 || size > d.desc.vram_size.max(gtt_size()) || domains & !7 != 0 || flags & ENCRYPTED != 0 || align > 1 << 30 || !align.is_power_of_two() && align != 0 {
        return Err(-err::EINVAL);
    }
    let size = size.next_multiple_of(PAGE);
    let video = if domains & DOMAIN_VRAM != 0 { d.video(size, align.max(PAGE), flags & NO_CPU_ACCESS == 0) } else { None };
    // What does not fit in video memory goes in the computer's, as Linux
    // does.
    let bo = match video {
        Some(v) => Bo::video(next_bo(), size, v),
        None => Bo::system(next_bo(), size).ok_or(-err::ENOMEM)?,
    };
    *bo.extra.lock() = Extra { align, domains, flags, ..Extra::default() };
    let h = f.objs.add(Arc::new(bo));
    a.set64(0, h as u64);
    Ok(0)
}

/// USERPTR {addr, size, flags, handle}: a buffer of the program's pages.
fn userptr(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    const READ_ONLY: u32 = 1;
    let (addr, size, flags) = (a.u64(0), a.u64(8), a.u32(16));
    if flags & !15 != 0 {
        return Err(-err::EINVAL);
    }
    let pages = drm_core::user_pages(addr, size, flags & READ_ONLY == 0)?;
    let bo = Bo::user(next_bo(), pages);
    *bo.extra.lock() = Extra { domains: DOMAIN_GTT, ..Extra::default() };
    a.set32(20, f.objs.add(Arc::new(bo)));
    Ok(0)
}

/// GEM_METADATA {handle, op, flags, tiling, size, data[64]}: what the
/// programs that share a buffer tell each other of its layout.
fn metadata(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let bo = f.objs.bo(a.u32(0))?;
    let mut x = bo.extra.lock();
    match a.u32(4) {
        1 => {
            let n = a.u32(24) as usize;
            if n > 256 {
                return Err(-err::EINVAL);
            }
            x.meta_flags = a.u64(8);
            x.tiling = a.u64(16);
            x.data = a.buf[28..28 + n].to_vec();
        }
        2 => {
            a.set64(8, x.meta_flags);
            a.set64(16, x.tiling);
            a.set32(24, x.data.len() as u32);
            a.buf[28..28 + x.data.len()].copy_from_slice(&x.data);
        }
        _ => return Err(-err::EINVAL),
    }
    Ok(0)
}

/// GEM_OP {handle, op, value}.
fn gem_op(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let bo = f.objs.bo(a.u32(0))?;
    let mut x = bo.extra.lock();
    match a.u32(4) {
        // GET_GEM_CREATE_INFO: as GEM_CREATE's argument.
        0 => {
            let mut b = Vec::with_capacity(32);
            for v in [bo.size(), x.align, x.domains, x.flags] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            drop(x);
            copy_out(a.u64(8), &b)?;
        }
        // SET_PLACEMENT: a wish; buffers stay where they are.
        1 => x.domains = a.u64(8) & 7,
        _ => return Err(-err::EINVAL),
    }
    Ok(0)
}

/// GEM_WAIT_IDLE {handle, flags, timeout} -> {busy, domain}.
fn wait_idle(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let bo = f.objs.bo(a.u32(0))?;
    let end = until(a.u64(8));
    let last = bo.extra.lock().last.clone();
    let idle = last.is_none_or(|l| wait_until(end, || l.ready()));
    a.set32(0, !idle as u32);
    a.set32(4, 0);
    Ok(0)
}

/// GEM_VA {handle, operation, flags, va, offset, size, timeline point and
/// sync object, count and handles of sync objects to wait for}.
fn gem_va(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    const MAP: u32 = 1;
    const UNMAP: u32 = 2;
    const CLEAR: u32 = 3;
    const REPLACE: u32 = 4;
    const DELAY: u32 = 1;
    const PRT: u32 = 0x10;
    const VALID: u32 = DELAY | 0xe | 0xf << 5 | 0x200;
    let (handle, op, flags, va, offset, size) = (a.u32(0), a.u32(8), a.u32(12), a.u64(16), a.u64(24), a.u64(32));
    let (point, out, count, waits) = (a.u64(40), a.u32(48), a.u32(52) as usize, a.u64(56));
    if va < VA_START || (HOLE_START..HOLE_END).contains(&va) || !(MAP..=REPLACE).contains(&op) {
        return Err(-err::EINVAL);
    }
    if flags & !VALID != 0 && flags & !(DELAY | PRT) != 0 {
        return Err(-err::EINVAL);
    }
    let va = va & VA_BITS;
    let end = va.checked_add(size).filter(|&e| e <= VA_END).ok_or(-err::EINVAL)?;
    if va % PAGE != 0 || size % PAGE != 0 || offset % PAGE != 0 || (size == 0 && op != UNMAP) {
        return Err(-err::EINVAL);
    }
    let bo = if op != CLEAR && flags & PRT == 0 { Some(f.objs.bo(handle)?) } else { None };
    if matches!(op, MAP | REPLACE) {
        if let Some(bo) = &bo {
            if offset.checked_add(size).is_none_or(|e| e > bo.size()) {
                return Err(-err::EINVAL);
            }
        }
    }
    for (h, _) in drm_core::handles(waits, 0, count)? {
        let w = f.objs.fence_to_wait(h, 0).ok_or(-err::EINVAL)?;
        f.dev.wait_foreign(&w);
    }
    if out != 0 && !f.objs.st.lock().syncobjs.contains_key(&out) {
        return Err(-err::ENOENT);
    }
    let (first, last) = (va / PAGE, end / PAGE);
    let mut st = f.st.lock();
    let mut done = None;
    match op {
        MAP if st.overlaps(first, last) => return Err(-err::EINVAL),
        UNMAP => {
            let r = st.ranges.get(&first).ok_or(-err::ENOENT)?;
            let same = match (&r.bo, &bo) {
                (Some(x), Some(y)) => Arc::ptr_eq(x, y),
                (None, None) => true,
                _ => false,
            };
            if !same {
                return Err(-err::ENOENT);
            }
            let last = first + r.pages;
            let parts = st.take(first, last);
            done = f.unmap(parts)?;
        }
        CLEAR | REPLACE => {
            let parts = st.take(first, last);
            done = f.unmap(parts)?;
        }
        _ => {}
    }
    if matches!(op, MAP | REPLACE) {
        let at = offset / PAGE;
        let mut map = AmdgpuMap {
            vm: f.vm,
            kind: AMDGPU_MAP_SPARSE,
            addr: va,
            count: last - first,
            pages: core::ptr::null(),
            video: 0,
            flags: flags & !DELAY,
            _pad: 0,
        };
        if let Some(bo) = &bo {
            if let Some(v) = bo.video_memory() {
                map.kind = AMDGPU_MAP_VIDEO;
                map.video = v.offset + offset;
            } else {
                map.kind = AMDGPU_MAP_SYSTEM;
                map.pages = bo.frames()[at as usize..].as_ptr();
            }
        }
        done = Some(f.dev.map(map, bo.iter().cloned().collect())?);
        st.ranges.insert(first, Range { pages: last - first, bo, at });
    }
    drop(st);
    if out != 0 {
        if let Some(s) = f.objs.st.lock().syncobjs.get_mut(&out) {
            s.add(point, done.unwrap_or_else(Fence::done));
        }
        CHANGED.notify_all();
    }
    Ok(0)
}

// --- Contexts and lists of buffers

/// CTX {op, flags, ctx, priority}.
fn context(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let (op, id, priority) = (a.u32(0), a.u32(8), a.u32(12) as i32);
    let mut st = f.st.lock();
    if op != 1 && !st.ctxs.contains_key(&id) {
        return Err(-err::EINVAL);
    }
    let lost = f.dev.lost.load(Ordering::Acquire);
    match op {
        1 => {
            // Above normal is for privileged programs; Mesa then asks for
            // a normal one.
            if priority > 0 {
                return Err(-err::EACCES);
            }
            st.next_ctx += 1;
            let id = st.next_ctx;
            st.ctxs.insert(id, Ctx { client: NEXT_CLIENT.fetch_add(1, Ordering::Relaxed), next: 1, fences: BTreeMap::new() });
            a.set64(0, id as u64);
            a.set64(8, 0);
        }
        2 => {
            st.ctxs.remove(&id);
        }
        // QUERY_STATE: the reset, if any, of unknown cause (3).
        3 => {
            a.set64(0, 0);
            a.set32(8, lost as u32);
            a.set32(12, if lost { 3 } else { 0 });
        }
        // QUERY_STATE2: RESET and VRAMLOST.
        4 => {
            a.set64(0, if lost { 3 } else { 0 });
            a.set64(8, 0);
        }
        // The power state that is always in force (5: get it, 6: set it).
        5 => a.set64(0, 0),
        6 if a.u32(4) & 0xf == 0 => {}
        _ => return Err(-err::EINVAL),
    }
    Ok(0)
}

/// The buffers of a list {.., count, entry size, entries {handle, priority}}
/// at `at` in `b`.
fn listed(f: &Amdgpu, b: &[u8]) -> Result<Vec<Arc<Bo>>, i64> {
    let (n, size, ptr) = (read32(b, 8) as usize, read32(b, 12) as usize, read64(b, 16));
    if n > MAX_LIST || !(8..=64).contains(&size) {
        return Err(-err::EINVAL);
    }
    let raw = copy_in(ptr, n * size)?;
    let objs = f.objs.st.lock();
    (0..n).map(|i| objs.bo(read32(&raw, i * size))).collect()
}

/// BO_LIST {op, list, count, entry size, entries}.
fn bo_list(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let (op, id) = (a.u32(0), a.u32(4));
    let id = match op {
        0 => {
            let l = listed(f, &a.buf)?;
            let mut st = f.st.lock();
            st.next_list += 1;
            let id = st.next_list;
            st.lists.insert(id, l);
            id
        }
        1 => {
            f.st.lock().lists.remove(&id).ok_or(-err::ENOENT)?;
            0
        }
        2 => {
            let l = listed(f, &a.buf)?;
            *f.st.lock().lists.get_mut(&id).ok_or(-err::ENOENT)? = l;
            id
        }
        _ => return Err(-err::EINVAL),
    };
    a.set64(0, id as u64);
    Ok(0)
}

// --- Running command buffers

/// The fence {ctx, ip type, instance, ring, number} at `at` of `b` names.
fn named_fence(st: &State, ctx: u32, ring: [u32; 3], seq: u64) -> Result<Arc<Fence>, i64> {
    let c = st.ctxs.get(&ctx).ok_or(-err::EINVAL)?;
    if ring != [0; 3] {
        return Err(-err::EINVAL);
    }
    c.fence(seq)
}

/// CS {ctx, list, count, flags, chunks} -> {number}.
fn submit(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    const IB_SECURE: u32 = 1 << 5;
    let (ctx, list, count, ptr) = (a.u32(0), a.u32(4), a.u32(8) as usize, a.u64(16));
    if count == 0 || count > 1024 {
        return Err(-err::EINVAL);
    }
    let mut ibs: Vec<AmdgpuIb> = Vec::new();
    let mut buffers: Vec<Arc<Bo>> = Vec::new();
    let mut user: Option<(Arc<Bo>, u64)> = None;
    let mut waits: Vec<(u32, u64)> = Vec::new();
    let mut signals: Vec<(u32, u64)> = Vec::new();
    {
        let st = f.st.lock();
        if !st.ctxs.contains_key(&ctx) {
            return Err(-err::EINVAL);
        }
        if list != 0 {
            buffers = st.lists.get(&list).ok_or(-err::ENOENT)?.clone();
        }
    }
    let pointers = copy_in(ptr, count * 8)?;
    for i in 0..count {
        let head = copy_in(read64(&pointers, i * 8), 16)?;
        let (id, n, data) = (read32(&head, 0), read32(&head, 4) as usize * 4, read64(&head, 8));
        if n > 1 << 20 {
            return Err(-err::EINVAL);
        }
        let b = copy_in(data, n)?;
        let least = match id {
            1 => 32,
            2 => 8,
            6 => 24,
            _ => 0,
        };
        if n < least {
            return Err(-err::EINVAL);
        }
        match id {
            // IB {pad, flags, va, bytes, ip type, instance, ring}: on the
            // graphics ring, the only one.
            1 => {
                let (flags, va, bytes) = (read32(&b, 4), read64(&b, 8), read32(&b, 16));
                if flags & IB_SECURE != 0 || (20..32).step_by(4).any(|k| read32(&b, k) != 0) {
                    return Err(-err::EINVAL);
                }
                ibs.push(AmdgpuIb { addr: va & VA_BITS, dwords: bytes / 4, flags });
            }
            // FENCE {handle, offset}: the processor writes it, so it must
            // be where it can.
            2 => {
                let bo = f.objs.bo(read32(&b, 0))?;
                let off = read32(&b, 4) as u64;
                if !bo.is_system() || off % 8 != 0 || off + 8 > bo.size() || user.is_some() {
                    return Err(-err::EINVAL);
                }
                user = Some((bo, off));
            }
            // DEPENDENCIES, SCHEDULED_DEPENDENCIES {ip type, instance,
            // ring, ctx, number}: of this file's, so queued before.
            3 | 7 => {
                let st = f.st.lock();
                for d in b.chunks_exact(24) {
                    named_fence(&st, read32(d, 12), [read32(d, 0), read32(d, 4), read32(d, 8)], read64(d, 16))?;
                }
            }
            4 => waits.extend(b.chunks_exact(4).map(|d| (read32(d, 0), 0))),
            5 => signals.extend(b.chunks_exact(4).map(|d| (read32(d, 0), 0))),
            6 => buffers.extend(listed(f, &b)?),
            // TIMELINE_WAIT, TIMELINE_SIGNAL {handle, flags, point}.
            8 => waits.extend(b.chunks_exact(16).map(|d| (read32(d, 0), read64(d, 8)))),
            9 => signals.extend(b.chunks_exact(16).map(|d| (read32(d, 0), read64(d, 8)))),
            _ => return Err(-err::EINVAL),
        }
    }
    if ibs.is_empty() || ibs.len() > 256 {
        return Err(-err::EINVAL);
    }
    {
        let objs = f.objs.st.lock();
        if waits.iter().chain(&signals).any(|(h, _)| !objs.syncobjs.contains_key(h)) {
            return Err(-err::ENOENT);
        }
    }
    for (h, point) in waits {
        let w = f.objs.fence_to_wait(h, point).ok_or(-err::EINVAL)?;
        f.dev.wait_foreign(&w);
    }
    if f.dev.lost.load(Ordering::Acquire) {
        return Err(-err::ECANCELED);
    }
    let d = &f.dev;
    let (seq, done) = {
        // Numbers in the order of the queue.
        let mut st = f.st.lock();
        let c = st.ctxs.get_mut(&ctx).ok_or(-err::EINVAL)?;
        let seq = c.next;
        let user = user.map(|(bo, off)| (bo, off, seq));
        // The buffers stay while the address space has them, and changes of
        // it wait for this job.
        // SAFETY: the list lives for the call.
        let done = d.give(Vec::new(), user, |done, cookie| unsafe { (d.desc.submit)(d.desc.ctx, f.vm, c.client, ibs.as_ptr(), ibs.len(), done, cookie) })?;
        c.next += 1;
        c.fences.retain(|_, f| !f.ready());
        c.fences.insert(seq, done.clone());
        (seq, done)
    };
    for bo in buffers {
        bo.extra.lock().last = Some(done.clone());
    }
    {
        let mut objs = f.objs.st.lock();
        for (h, point) in signals {
            if let Some(s) = objs.syncobjs.get_mut(&h) {
                s.add(point, done.clone());
            }
        }
    }
    CHANGED.notify_all();
    a.set64(0, seq);
    Ok(0)
}

/// WAIT_CS {number, timeout, ip type, instance, ring, ctx} -> {busy}.
fn wait_cs(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let fence = named_fence(&f.st.lock(), a.u32(28), [a.u32(16), a.u32(20), a.u32(24)], a.u64(0))?;
    let done = wait_until(until(a.u64(8)), || fence.ready());
    a.set64(0, !done as u64);
    Ok(0)
}

/// WAIT_FENCES {fences, count, all, timeout} -> {done, first}.
fn wait_fences(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let (ptr, n, all, end) = (a.u64(0), a.u32(8) as usize, a.u32(12) != 0, until(a.u64(16)));
    if n == 0 || n > 4096 {
        return Err(-err::EINVAL);
    }
    let raw = copy_in(ptr, n * 24)?;
    let fences: Vec<Arc<Fence>> = {
        let st = f.st.lock();
        raw.chunks_exact(24)
            .map(|b| named_fence(&st, read32(b, 0), [read32(b, 4), read32(b, 8), read32(b, 12)], read64(b, 16)))
            .collect::<Result<_, _>>()?
    };
    let done = wait_until(end, || if all { fences.iter().all(|f| f.ready()) } else { fences.iter().any(|f| f.ready()) });
    let first = fences.iter().position(|f| f.ready()).filter(|_| done && !all).unwrap_or(0);
    a.set32(0, done as u32);
    a.set32(4, first as u32);
    Ok(0)
}

/// FENCE_TO_HANDLE {fence, what} -> {handle}: a submission's fence as a
/// sync object (0) or a sync_file descriptor (2).
fn fence_to_handle(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let fence = named_fence(&f.st.lock(), a.u32(0), [a.u32(4), a.u32(8), a.u32(12)], a.u64(16))?;
    let h = match a.u32(24) {
        0 => {
            let mut s = Syncobj::default();
            s.replace(fence);
            f.objs.st.lock().sync_handle(s)
        }
        2 => {
            let n = fd::install(Desc::new(Kind::Fence(fence), 0), true);
            if n < 0 {
                return Err(n);
            }
            n as u32
        }
        _ => return Err(-err::EINVAL),
    };
    a.set32(0, h);
    Ok(0)
}

// --- What the device is

/// The computer's memory the GPU may use: three quarters of it.
fn gtt_size() -> u64 {
    (crate::mem::frame::stats().1 / 4 * 3) & !(PAGE - 1)
}

/// The words of an answer, in the layout's order.
#[derive(Default)]
struct Answer(Vec<u8>);

impl Answer {
    fn u32(&mut self, v: &[u32]) -> &mut Self {
        v.iter().for_each(|v| self.0.extend_from_slice(&v.to_le_bytes()));
        self
    }

    fn u64(&mut self, v: &[u64]) -> &mut Self {
        v.iter().for_each(|v| self.0.extend_from_slice(&v.to_le_bytes()));
        self
    }
}

/// struct drm_amdgpu_info_device.
fn device_info(d: &AmdgpuDesc) -> Vec<u8> {
    let mut b = Answer::default();
    let cus = d.units.iter().map(|u| u.count_ones()).sum();
    b.u32(&[d.pci_device, d.chip_revision, d.external_revision, d.pci_revision, d.family, d.shader_engines, d.arrays_per_engine, d.clock_khz]);
    b.u64(&[d.shader_khz, d.memory_khz]);
    b.u32(&[cus, 0]).u32(&d.units);
    // Inside a processor (AMDGPU_FAMILY_RV, _VGH, _YC, _GC_10_3_6, _GC_10_3_7, _GC_11_0_1, _GC_11_5_0).
    let fused = matches!(d.family, 142 | 144 | 146 | 148 | 149 | 150 | 151);
    // Hardware contexts: 8; the PCI Express generation is not known.
    b.u32(&[d.backends_mask, d.backends_per_engine * d.shader_engines, 8, 0]);
    // AMDGPU_IDS_FLAGS_FUSION: video memory is a part of the computer's.
    b.u64(&[fused as u64, VA_START, HOLE_START]);
    // Alignment, fragment and GART page sizes, CE RAM, GDDR6 (9), DDR5 (10) or HBM (6).
    let kind = match d.vram_bits {
        _ if fused => 10,
        1024.. => 6,
        _ => 9,
    };
    b.u32(&[PAGE as u32, 2 << 20, PAGE as u32, 0, kind, d.vram_bits, 0, d.double_offchip_lds]);
    b.u64(&[0; 4]).u32(&[0; 4]);
    b.u32(&[d.wave_size, d.gprs, d.units_per_array, d.tcc_blocks, d.gs_table_depth, d.gs_prim_depth, d.gs_threads, 0]);
    b.u32(&[0; 16]);
    b.u64(&[HOLE_END, HOLE_END | VA_END]);
    b.u32(&[d.gc_minor & !0xff, 0]).u64(&[d.tcc_disabled as u64, 0, 0]);
    // Cache sizes, for interfaces newer than 3.46.
    b.u32(&[0; 6]).u64(&[0]).u32(&[0; 6]);
    b.0
}

/// INFO {answer, its size, query, query's own}.
fn info(f: &Amdgpu, a: &mut Arg) -> Result<i64, i64> {
    let (ptr, size, query) = (a.u64(0), a.u32(8) as usize, a.u32(12));
    let d = f.dev.desc;
    let mut b = Answer::default();
    let used = f.dev.used.load(Ordering::Relaxed);
    let used_visible = f.dev.used_visible.load(Ordering::Relaxed);
    let gtt = gtt_size();
    let (free, total) = crate::mem::frame::stats();
    let used_gtt = (total - free).min(gtt);
    match query {
        // ACCEL_WORKING.
        0x00 => b.u32(&[!f.dev.lost.load(Ordering::Acquire) as u32]),
        // HW_IP_INFO: {major, minor, capabilities, start and size alignment,
        // rings, version, user queues}: the graphics ring only.
        0x02 => match a.u32(16) {
            0 => {
                let minor = d.gc_minor & 0xff;
                b.u32(&[d.gc_major, minor, 0, 0, 32, 32, 1, d.gc_major << 16 | minor << 8, 0, 0])
            }
            1..=9 => b.u32(&[0; 10]),
            _ => return Err(-err::EINVAL),
        },
        0x03 => match a.u32(16) {
            t @ 0..=9 => b.u32(&[(t == 0) as u32]),
            _ => return Err(-err::EINVAL),
        },
        // SAFETY: the driver's call with its context.
        0x05 => b.u64(&[unsafe { (d.clock)(d.ctx) }]),
        // FW_VERSION {version, feature}.
        0x0e => {
            let [me, pfp, ce, mec, rlc, sdma] = d.firmware;
            let v = match a.u32(16) {
                4 => me,
                5 => pfp,
                6 => ce,
                7 => rlc,
                8 => mec,
                0x0b => sdma,
                1..=0x20 => 0,
                _ => return Err(-err::EINVAL),
            };
            b.u32(&[v, 0])
        }
        // NUM_BYTES_MOVED, NUM_EVICTIONS and those like them: none.
        0x0f | 0x18 | 0x1e => b.u64(&[0]),
        0x10 => b.u64(&[used]),
        0x11 => b.u64(&[used_gtt]),
        0x13 => b.u32(&[0; 8]),
        0x14 => b.u64(&[d.vram_size, d.visible_size, gtt]),
        // READ_MMR_REG: GB_ADDR_CONFIG, the one Mesa reads.
        0x15 if a.u32(16) == 0x263e && a.u32(20) == 1 => b.u32(&[d.gb_addr_config]),
        0x15 => return Err(-err::EFAULT),
        0x16 => {
            b.0 = device_info(d);
            &mut b
        }
        0x17 => b.u64(&[used_visible]),
        // MEMORY {size, usable, used, largest buffer}: video memory, what
        // programs map of it, the computer's.
        0x19 => {
            for (all, used) in [(d.vram_size, used), (d.visible_size, used_visible), (gtt, used_gtt)] {
                b.u64(&[all, all, used, all / 4 * 3]);
            }
            &mut b
        }
        0x1f => b.u32(&[f.dev.lost.load(Ordering::Acquire) as u32]),
        // VIDEO_CAPS: nothing is decoded or encoded.
        0x21 => b.u32(&[0; 48]),
        0x22 => b.u32(&[192, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        _ => return Err(-err::EINVAL),
    };
    let n = b.0.len().min(size);
    copy_out(ptr, &b.0[..n])?;
    Ok(0)
}
