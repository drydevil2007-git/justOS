//! Running programs' batches: what the kernel's i915 interface (Mesa's iris
//! and anv) calls to use the render engine.
//!
//! Every address space (a Linux i915 VM) gets its own 4-level page tables
//! and its own logical ring context, made when its first batch comes. A
//! batch is queued by the caller and run by the driver's thread, one at a
//! time: the thread writes into the context's ring a cache invalidation, a
//! jump to the program's batch and a flush that stores a sequence number in
//! the engine's status page, submits the context through the execlists and
//! watches the number. On Meteor Lake the GuC firmware takes the contexts
//! instead (`micro`). A batch that does not finish in [`HANG_MS`] resets
//! the engine.
//!
//! The buffers are mapped when their batch is queued and stay mapped until
//! something else is placed at their address: Mesa places every buffer
//! itself (softpin) and does not reuse an address while the GPU may use the
//! old buffer.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::ffi::c_void;

use intel_gt::{reg, Platform, Ppgtt, Tables};
use justdrv::{Dma, Event, GpuDone, I915Desc, I915Object, Mutex, Status, E_INVAL, E_NOMEM, OK};

use crate::micro::Micro;
use crate::{flush, Buf, Hw};

/// A batch that runs longer than this is taken as hung.
const HANG_MS: u64 = 8000;
/// The global GTT addresses of the contexts: below the driver's own 4 MiB
/// at the top, `SLOTS` slots of `SLOT_PAGES` pages (image, then ring).
const SLOTS: u32 = 256;
const SLOT_PAGES: u64 = 32;
const RING_PAGES: usize = 4;
const RING_BYTES: u32 = RING_PAGES as u32 * 4096;
/// The global GTT the contexts take.
pub const GGTT_SLOTS: u64 = SLOTS as u64 * SLOT_PAGES * 4096;
/// Status page dwords: the last sequence number done, and a scratch qword.
const SEQNO: usize = 0x80;
const SCRATCH: usize = 0x88;
/// A register saved during a context switch, and the switch's commands.
const SAVE: usize = 0x8A;
const ON_SWITCH: usize = 0x100;

struct PageTables(BTreeMap<u64, Dma>);

impl Tables for PageTables {
    fn alloc(&mut self) -> Option<u64> {
        let d = Dma::new(4096)?;
        let p = d.phys();
        self.0.insert(p, d);
        Some(p)
    }

    fn read(&self, table: u64, index: usize) -> u64 {
        self.0[&table].read::<u64>(index * 8)
    }

    fn write(&mut self, table: u64, index: usize, v: u64) {
        let t = &self.0[&table];
        t.write::<u64>(index * 8, v);
        flush(t.as_ptr().wrapping_add(index * 8), 8);
    }
}

struct Ctx {
    slot: u32,
    image: Buf,
    ring: Buf,
    tail: u32,
    /// The engine has saved the context once: later submissions load it.
    started: bool,
    /// The GuC knows the context and may run it.
    known: bool,
}

struct Vm {
    ppgtt: Ppgtt,
    tables: PageTables,
    /// What is mapped where: address -> (buffer key, pages).
    bound: BTreeMap<u64, (u64, usize)>,
    ctx: Option<Ctx>,
    dead: bool,
}

struct Job {
    vm: u32,
    batch: u64,
    done: GpuDone,
    cookie: usize,
}

enum Work {
    Run(Job),
    Destroy(u32),
}

struct State {
    vms: BTreeMap<u32, Vm>,
    next_vm: u32,
    queue: VecDeque<Work>,
    free_slots: Vec<u32>,
    seqno: u32,
}

pub struct Runner {
    hw: &'static Hw,
    plat: Platform,
    hwsp: Buf,
    /// What every context asks for.
    setup: intel_gt::ContextSetup,
    /// Where the GuC takes the work.
    micro: Option<Mutex<Micro>>,
    /// The global GTT address of the first context slot.
    slots_base: u64,
    st: Mutex<State>,
    wake: Event,
    /// Batches run, and engine resets, for the journal.
    stats: Mutex<(u64, u64)>,
}

impl Runner {
    fn lrc(&self, image: &Buf, ring: &Buf, ppgtt: &Ppgtt) {
        let state = intel_gt::lrc_state(&self.plat, ring.ggtt, RING_BYTES, 0, ppgtt.root, self.setup);
        let base = intel_gt::LRC_STATE_PAGE * 1024;
        for (i, &v) in state.iter().enumerate() {
            image.write32(base + i, v);
        }
        image.flush();
    }

    fn make_ctx(&self, st: &mut State, vm: u32) -> Option<()> {
        let slot = st.free_slots.pop()?;
        let ggtt = self.slots_base + slot as u64 * SLOT_PAGES * 4096;
        let Some(image) = self.hw.map_at(ggtt, intel_gt::LRC_PAGES) else {
            st.free_slots.push(slot);
            return None;
        };
        let Some(ring) = self.hw.map_at(ggtt + intel_gt::LRC_PAGES as u64 * 4096, RING_PAGES) else {
            st.free_slots.push(slot);
            return None;
        };
        self.hw.flush_ggtt();
        if let Some(Err(e)) = self.micro.as_ref().map(|m| m.lock().flush_ggtt()) {
            justdrv::warn!("intelgpu: {e}");
            st.free_slots.push(slot);
            return None;
        }
        let v = st.vms.get_mut(&vm)?;
        self.lrc(&image, &ring, &v.ppgtt);
        v.ctx = Some(Ctx { slot, image, ring, tail: 0, started: false, known: false });
        Some(())
    }

    fn bind(&self, v: &mut Vm, objects: &[I915Object]) -> bool {
        for o in objects {
            let pages = o.count;
            if v.bound.get(&o.addr) == Some(&(o.key, pages)) {
                continue;
            }
            // SAFETY: the kernel passes `count` page addresses for the call.
            let list = unsafe { core::slice::from_raw_parts(o.pages, pages) };
            if !v.ppgtt.map(&mut v.tables, o.addr & !0xFFF, list) {
                return false;
            }
            v.bound.insert(o.addr, (o.key, pages));
        }
        true
    }

    fn csb_written(&self) -> u32 {
        self.hwsp.read32(intel_gt::csb_index(&self.plat).1)
    }

    /// Context switch events since the write pointer was `from`.
    fn csb_events(&self, from: u32) -> u32 {
        let n = if self.plat.graphics >= 11 { 12 } else { 6 };
        let now = self.csb_written() & 0xF;
        // Before the first event the pointer holds its reset value.
        let from = if from & 0xF >= n { n - 1 } else { from & 0xF };
        if now >= n {
            return 0;
        }
        (now + n - from) % n
    }

    fn run(&self, job: Job) {
        if self.micro.as_ref().is_some_and(|m| !m.lock().alive()) {
            self.restart();
        }
        let mut st = self.st.lock();
        st.seqno = st.seqno.wrapping_add(1);
        let seq = st.seqno;
        let ready = st.vms.get(&job.vm).is_some_and(|v| !v.dead) && (st.vms[&job.vm].ctx.is_some() || self.make_ctx(&mut st, job.vm).is_some());
        if !ready {
            drop(st);
            justdrv::warn!("intelgpu: a batch for address space {} cannot run (no context)", job.vm);
            // SAFETY: the kernel's callback with its cookie, once.
            unsafe { (job.done)(job.cookie as *mut c_void, 1) };
            return;
        }
        let ctx = st.vms.get_mut(&job.vm).and_then(|v| v.ctx.as_mut()).expect("context");
        let mut cmds: Vec<u32> = Vec::with_capacity(96);
        if !ctx.started {
            // The settings the context keeps a copy of.
            let list: Vec<(u32, u32)> =
                self.hw.alone(|| intel_gt::setup::context_changes(&self.plat).iter().map(|c| (c.reg, self.hw.changed(c))).collect());
            cmds.extend_from_slice(&intel_gt::load_registers(&list));
        }
        cmds.extend_from_slice(&intel_gt::invalidate(&self.plat, self.hwsp.ggtt + SCRATCH as u32 * 4));
        cmds.push(intel_gt::MI_ARB_ENABLE);
        cmds.extend_from_slice(&intel_gt::batch_start(job.batch));
        cmds.extend_from_slice(&intel_gt::flush_and_store(&self.plat, self.hwsp.ggtt + SEQNO as u32 * 4, seq));
        cmds.push(intel_gt::MI_USER_INTERRUPT);
        while !cmds.len().is_multiple_of(2) {
            cmds.push(intel_gt::MI_NOOP);
        }
        // No command may lie across the ring's end.
        if ctx.tail as usize + cmds.len() * 4 > RING_BYTES as usize {
            let pad = (RING_BYTES - ctx.tail) as usize / 4;
            cmds.splice(0..0, core::iter::repeat_n(intel_gt::MI_NOOP, pad));
        }
        for &c in &cmds {
            ctx.ring.write32((ctx.tail / 4) as usize, c);
            ctx.tail = (ctx.tail + 4) % RING_BYTES;
        }
        ctx.ring.flush();
        let st_page = intel_gt::LRC_STATE_PAGE * 1024;
        if ctx.started && self.micro.is_none() {
            ctx.image.write32(st_page + intel_gt::ctx::CONTEXT_CONTROL, intel_gt::context_control_restore(&self.plat));
        }
        ctx.image.write32(st_page + intel_gt::ctx::RING_TAIL, ctx.tail);
        flush(ctx.image.mem.as_ptr().wrapping_add(st_page * 4), 4096);
        let desc = intel_gt::descriptor(&self.plat, ctx.image.ggtt, ctx.slot + 1);
        let (image, tail) = (ctx.image.mem.as_ptr() as usize, ctx.tail);
        let csb = self.csb_written();
        let id = ctx.slot + 1;
        let taken = match self.micro.as_ref() {
            None => {
                self.hw.submit(desc);
                Ok(())
            }
            Some(m) if ctx.known => m.lock().run(id),
            Some(m) => {
                ctx.known = true;
                m.lock().begin(id, desc)
            }
        };
        drop(st);

        let start = justdrv::time_ms();
        let mut again = false;
        let finished = loop {
            if let Err(e) = &taken {
                justdrv::warn!("intelgpu: {e}");
                break false;
            }
            if self.hwsp.read32(SEQNO).wrapping_sub(seq) as i32 >= 0 {
                break true;
            }
            let ms = justdrv::time_ms() - start;
            if let Some(Err(e)) = self.micro.as_ref().map(|m| m.lock().watch()) {
                justdrv::warn!("intelgpu: {e}");
                break false;
            }
            if self.micro.is_none() && ms >= 200 && !again && self.csb_written() == csb {
                // The engine did not take the context: its save of the
                // previous run may have hidden the new tail. Once more.
                again = true;
                // SAFETY: the image stays mapped while its address space lives,
                // and only this thread destroys address spaces.
                unsafe { core::ptr::write_volatile((image as *mut u32).add(st_page + intel_gt::ctx::RING_TAIL), tail) };
                flush((image + (st_page + intel_gt::ctx::RING_TAIL) * 4) as *const u8, 4);
                self.hw.submit(desc);
            }
            if ms >= HANG_MS {
                break false;
            }
            if ms < 2 {
                justdrv::yield_now();
            } else {
                justdrv::sleep_ms(1);
            }
        };
        if finished && self.micro.is_some() {
            self.stats.lock().0 += 1;
            if let Err(e) = self.first_done(job.vm) {
                justdrv::warn!("intelgpu: {e}");
                self.restart();
            }
        } else if finished {
            // Let the engine save the context before it is changed again.
            // (one event when it went active, one when it went idle).
            justdrv::wait_until(10, || self.csb_events(csb) >= 2);
            if let Some(c) = self.st.lock().vms.get_mut(&job.vm).and_then(|v| v.ctx.as_mut()) {
                c.started = true;
            }
            self.stats.lock().0 += 1;
        } else {
            self.recover(job.vm, job.batch);
        }
        // SAFETY: the kernel's callback with its cookie, once.
        unsafe { (job.done)(job.cookie as *mut c_void, !finished as u32) };
    }

    /// A batch hung: reset the engine and start every context afresh.
    fn recover(&self, vm: u32, batch: u64) {
        let resets = {
            let mut s = self.stats.lock();
            s.1 += 1;
            s.1
        };
        justdrv::warn!("intelgpu: a batch (address space {vm}, at {batch:#x}) did not finish; reset {resets}");
        self.hw.dump();
        self.restart();
    }

    /// After a context's first batch: off the engine, so that its saved state
    /// can be told to be loaded from now on, and on again.
    fn first_done(&self, vm: u32) -> Result<(), alloc::string::String> {
        let mut st = self.st.lock();
        let ctx = st.vms.get_mut(&vm).and_then(|v| v.ctx.as_mut());
        let (Some(c), Some(m)) = (ctx.filter(|c| !c.started), self.micro.as_ref()) else { return Ok(()) };
        let mut m = m.lock();
        m.pause(c.slot + 1)?;
        let control = intel_gt::LRC_STATE_PAGE * 1024 + intel_gt::ctx::CONTEXT_CONTROL;
        c.image.write32(control, intel_gt::context_control_restore(&self.plat));
        c.started = true;
        m.resume(c.slot + 1)
    }

    /// Resets the engine, and every context to its beginning.
    fn restart(&self) {
        if let Some(Err(e)) = self.micro.as_ref().map(|m| m.lock().stop()) {
            justdrv::warn!("intelgpu: {e}");
        }
        if let Err(e) = self.hw.reset_render() {
            justdrv::warn!("intelgpu {e}");
        }
        self.hw.engine_init(self.hwsp.ggtt);
        if let Some(Err(e)) = self.micro.as_ref().map(|m| m.lock().boot(self.hw, None)) {
            justdrv::warn!("intelgpu: {e}; no more batches run");
        }
        let mut st = self.st.lock();
        for v in st.vms.values_mut() {
            if let Some(c) = v.ctx.as_mut() {
                c.tail = 0;
                c.started = false;
                c.known = false;
                self.lrc(&c.image, &c.ring, &v.ppgtt);
            }
        }
    }

    fn work(&self) {
        loop {
            self.wake.wait(1000);
            loop {
                let Some(w) = self.st.lock().queue.pop_front() else { break };
                match w {
                    Work::Run(job) => self.run(job),
                    Work::Destroy(vm) => {
                        let gone = self.st.lock().vms.remove(&vm);
                        let Some(c) = gone.as_ref().and_then(|v| v.ctx.as_ref()) else { continue };
                        if let Some(m) = self.micro.as_ref().filter(|_| c.known) {
                            let mut m = m.lock();
                            let done = m.pause(c.slot + 1).and_then(|_| m.end(c.slot + 1));
                            drop(m);
                            if let Err(e) = done {
                                justdrv::warn!("intelgpu: {e}");
                                self.restart();
                            }
                        }
                        self.st.lock().free_slots.push(c.slot);
                    }
                }
            }
        }
    }
}

// ----------------------------------------------------------------------------
// The kernel's calls

unsafe fn runner<'a>(ctx: *mut c_void) -> &'a Runner {
    // SAFETY: ctx is the leaked Runner.
    unsafe { &*(ctx as *const Runner) }
}

unsafe extern "C" fn vm_create(ctx: *mut c_void) -> Status {
    // SAFETY: the kernel passes the descriptor's context.
    let r = unsafe { runner(ctx) };
    let mut tables = PageTables(BTreeMap::new());
    let Some(ppgtt) = Ppgtt::new(&mut tables, intel_gt::page_attributes(&r.plat)) else { return E_NOMEM };
    let mut st = r.st.lock();
    let id = st.next_vm;
    st.next_vm += 1;
    st.vms.insert(id, Vm { ppgtt, tables, bound: BTreeMap::new(), ctx: None, dead: false });
    id as Status
}

unsafe extern "C" fn vm_destroy(ctx: *mut c_void, vm: u32) {
    // SAFETY: as above.
    let r = unsafe { runner(ctx) };
    let mut st = r.st.lock();
    if let Some(v) = st.vms.get_mut(&vm) {
        v.dead = true;
        st.queue.push_back(Work::Destroy(vm));
    }
    drop(st);
    r.wake.signal();
}

unsafe extern "C" fn submit(
    ctx: *mut c_void,
    vm: u32,
    engine: u32,
    objects: *const I915Object,
    count: usize,
    batch: u64,
    _len: u64,
    done: GpuDone,
    cookie: *mut c_void,
) -> Status {
    // SAFETY: as above.
    let r = unsafe { runner(ctx) };
    if engine != 0 {
        return E_INVAL;
    }
    // SAFETY: the kernel passes `count` objects for the call.
    let objects = unsafe { core::slice::from_raw_parts(objects, count) };
    let mut st = r.st.lock();
    let Some(v) = st.vms.get_mut(&vm).filter(|v| !v.dead) else { return E_INVAL };
    if !r.bind(v, objects) {
        return E_NOMEM;
    }
    st.queue.push_back(Work::Run(Job { vm, batch, done, cookie: cookie as usize }));
    drop(st);
    r.wake.signal();
    OK
}

unsafe extern "C" fn reg_read(ctx: *mut c_void, offset: u64, out: *mut u64) -> Status {
    // SAFETY: as above.
    let r = unsafe { runner(ctx) };
    if offset & !1 != (reg::RCS_BASE + reg::RING_TIMESTAMP) as u64 {
        return E_INVAL;
    }
    let m = &r.hw.mmio;
    let lo_reg = reg::RCS_BASE + reg::RING_TIMESTAMP;
    let mut hi = m.read32(lo_reg + 4);
    let mut lo = m.read32(lo_reg);
    let hi2 = m.read32(lo_reg + 4);
    if hi2 != hi {
        hi = hi2;
        lo = m.read32(lo_reg);
    }
    // SAFETY: the kernel passes a valid out pointer.
    unsafe { *out = (hi as u64) << 32 | lo as u64 };
    OK
}

unsafe extern "C" fn worker(ctx: *mut c_void) {
    // SAFETY: as above.
    unsafe { runner(ctx) }.work();
}

/// What the topology of the execution units is, for programs.
pub struct Units {
    pub slice_mask: u32,
    pub subslice_mask: u32,
    pub eu_per_subslice: u32,
}

/// Offers the render engine to programs. `hwsp` is the engine's status page,
/// already set up; `top` the end of the global GTT the driver may use for
/// its contexts (they go just below it).
pub fn start(device: u32, hw: &'static Hw, plat: Platform, (hwsp, micro): (Buf, Option<Micro>), top: u64, units: Units) -> Result<(), &'static str> {
    let slots_base = top.checked_sub(GGTT_SLOTS).ok_or("the global GTT is too small")?;
    let subslices = units.subslice_mask.count_ones();
    let switch = intel_gt::on_switch(&plat, hwsp.ggtt + SCRATCH as u32 * 4, hwsp.ggtt + SAVE as u32 * 4, subslices == 3 && !plat.llc());
    for (i, &x) in switch.iter().enumerate() {
        hwsp.write32(ON_SWITCH + i, x);
    }
    let setup = intel_gt::ContextSetup {
        units: intel_gt::units_request(&plat, units.slice_mask.count_ones(), subslices),
        on_switch: (hwsp.ggtt + ON_SWITCH as u32 * 4, switch.len() as u32 * 4),
    };
    let timestamp_hz = if plat.graphics == 127 {
        let [mode, over, config] = [reg::CTC_MODE, reg::TIMESTAMP_OVERRIDE, reg::RPM_CONFIG0].map(|r| hw.mmio.read32(r));
        intel_gt::timestamp_hz_127(&plat, mode, over, config)
    } else {
        intel_gt::timestamp_hz(&plat, hw.mmio.read32(reg::RPM_CONFIG0))
    };
    let r: &'static Runner = Box::leak(Box::new(Runner {
        hw,
        plat,
        hwsp,
        setup,
        micro: micro.map(Mutex::new),
        slots_base,
        st: Mutex::new(State { vms: BTreeMap::new(), next_vm: 1, queue: VecDeque::new(), free_slots: (0..SLOTS).rev().collect(), seqno: 0 }),
        wake: Event::new(),
        stats: Mutex::new((0, 0)),
    }));
    r.hwsp.write32(SEQNO, 0);
    r.hwsp.flush();
    let ctx = r as *const Runner as *mut c_void;
    let desc: &'static I915Desc = Box::leak(Box::new(I915Desc {
        ctx,
        timestamp_hz,
        slice_mask: units.slice_mask,
        subslice_mask: units.subslice_mask,
        eu_per_subslice: units.eu_per_subslice,
        llc: plat.llc() as u32,
        vm_create,
        vm_destroy,
        submit,
        reg_read,
    }));
    if justdrv::spawn("intelgpu-run", worker, ctx) < 0 {
        return Err("cannot start the submission thread");
    }
    if justdrv::i915_register(device, desc) < 0 {
        return Err("the kernel did not take the GPU");
    }
    justdrv::info!(
        "intelgpu stage 10: render engine offered to programs (Mesa {} / {}), timestamp {} Hz, contexts at GTT {slots_base:#x}",
        plat.mesa().0,
        plat.mesa().1,
        timestamp_hz
    );
    Ok(())
}
