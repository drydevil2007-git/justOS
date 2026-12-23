//! The screen: one framebuffer in memory, mapped in the global GTT, shown
//! on the monitors as the kernel lays them out.
//!
//! `intel_gt::display` lights the monitors and moves the planes; here are
//! the memory, the calls the kernel makes, and the thread that looks for
//! monitors plugged in and out. As long as the layout asked for is what the
//! firmware set up, its own framebuffer and registers stay.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, Ordering};
use intel_gt::display::{Chip, Display, Head, Io, Pch};
use intel_gt::monitor::{self, Child, VbtPlace};
use intel_gt::reg;
use justdrv::{DisplayHead, DisplayMode, DisplayOutput, Dma, Framebuffer, Mmio, Mutex, Pci, Status, E_INVAL, E_IO, E_NODEV, E_NOMEM, OK, OUTPUT_CONNECTED};

/// The global GTT window for the shared framebuffer: two 3840 x 2160
/// monitors side by side fit.
pub const WINDOW: u64 = 96 << 20;

struct Regs(Mmio);

impl Io for Regs {
    fn rd(&self, r: usize) -> u32 {
        self.0.read32(r)
    }
    fn wr(&self, r: usize, v: u32) {
        self.0.write32(r, v)
    }
    fn us(&self, n: u32) {
        if n >= 1000 {
            justdrv::sleep_ms((n as u64).div_ceil(1000) + 1);
        } else {
            for _ in 0..n {
                justdrv::port::io_wait();
            }
        }
    }
}

struct Screen {
    display: Display<Regs>,
    /// The framebuffer the planes show, once `set_heads` made one.
    memory: Option<Dma>,
}

pub struct Heads {
    /// The kernel's number for this display.
    number: u32,
    mmio: Mmio,
    gtt: Mmio,
    entries: u64,
    /// The graphics engine's generation, for the GTT's entries.
    graphics: u32,
    window: u64,
    firmware: Option<Framebuffer>,
    screen: Mutex<Screen>,
}

static HEADS: AtomicPtr<Heads> = AtomicPtr::new(core::ptr::null_mut());

fn heads() -> Option<&'static Heads> {
    // SAFETY: HEADS holds a leaked Heads or null.
    unsafe { HEADS.load(Ordering::Acquire).as_ref() }
}

fn tell(d: &mut Display<Regs>) {
    for n in d.notes.drain(..) {
        justdrv::info!("intelgpu: {n}");
    }
}

impl Heads {
    fn set_pte(&self, index: u64, v: u64) {
        if index < self.entries {
            // SAFETY: inside the mapped GTT; entries are written whole.
            unsafe { core::ptr::write_volatile((self.gtt.base() as *mut u64).add(index as usize), v) }
        }
    }

    fn set(&self, size: DisplayMode, list: &[DisplayHead], fb: &mut Framebuffer) -> Status {
        let (w, h) = (size.width, size.height);
        let heads: Vec<Head> = list.iter().map(|d| (d.output, d.x, d.y, d.width, d.height)).collect();
        let outside = |d: &DisplayHead| d.y.checked_add(d.height).is_none_or(|b| b > h) || d.x.checked_add(d.width).is_none_or(|r| r > w);
        if list.iter().any(outside) || w > 0x8000 || h > 0x4000 {
            return E_INVAL;
        }
        // Lines start at multiples of 64 bytes.
        let across = w.next_multiple_of(16);
        let bytes = (across as u64 * h as u64 * 4).next_multiple_of(4096);
        if bytes == 0 || bytes > WINDOW {
            return E_INVAL;
        }
        let mut s = self.screen.lock();
        if let Some(f) = self.firmware.filter(|f| (f.width, f.height) == (w, h)) {
            if s.display.is_firmware((w, h), &heads) && s.display.restore() {
                *fb = f;
                justdrv::sleep_ms(40);
                s.memory = None;
                return OK;
            }
        }
        let pipes = s.display.prepare(&heads);
        tell(&mut s.display);
        let Some(pipes) = pipes else { return E_INVAL };
        let Some(planes) = intel_gt::plan_planes(&pipes, across, self.window, &heads) else { return E_INVAL };
        let Some(mem) = Dma::new(bytes as usize) else { return E_NOMEM };
        mem.as_mut_slice().fill(0);
        crate::flush(mem.as_ptr(), mem.len());
        if let Some((r, v)) = intel_gt::screen_pat(self.graphics) {
            // Among the GT's registers: awake to be written.
            self.mmio.write32(reg::FORCEWAKE_GT, intel_gt::masked_enable(reg::FORCEWAKE_KERNEL));
            let awake = justdrv::wait_until(50, || self.mmio.read32(reg::FORCEWAKE_ACK_GT_127) & reg::FORCEWAKE_KERNEL != 0);
            if awake {
                self.mmio.write32(r, v);
                self.mmio.read32(r);
            }
            self.mmio.write32(reg::FORCEWAKE_GT, intel_gt::masked_disable(reg::FORCEWAKE_KERNEL));
            if !awake {
                justdrv::warn!("intelgpu: the GT does not wake, the page attributes stay as they were");
                return E_IO;
            }
        }
        for i in 0..bytes / 4096 {
            self.set_pte(self.window / 4096 + i, intel_gt::ggtt_pte(self.graphics, mem.phys() + i * 4096));
        }
        // The GPU sees the new entries only after a flush.
        // SAFETY: inside the mapped GTT.
        let _ = unsafe { core::ptr::read_volatile((self.gtt.base() as *const u64).add(self.entries as usize - 1)) };
        self.mmio.write32(reg::GFX_FLSH_CNTL, 1);
        s.display.show(&planes);
        // The kernel maps it write-combining: the display reads memory
        // without snooping the processor's caches.
        *fb = Framebuffer { phys: mem.phys(), virt: 0, width: w, height: h, pitch: across * 4, red: 16, green: 8, blue: 0, _pad: 0 };
        // The old framebuffer goes once the planes have moved on.
        justdrv::sleep_ms(40);
        s.memory = Some(mem);
        justdrv::info!("intelgpu: {}x{} on {} monitors", w, h, planes.len());
        OK
    }
}

unsafe extern "C" fn outputs(ctx: *mut c_void, out: *mut DisplayOutput, max: usize) -> usize {
    // SAFETY: ctx is the leaked Heads; out holds max outputs.
    let hs = unsafe { &*(ctx as *const Heads) };
    let list = hs.screen.lock().display.outputs();
    for (i, o) in list.iter().take(max).enumerate() {
        let (width, height) = o.unwrap_or((0, 0));
        // SAFETY: as above, i < max.
        unsafe { out.add(i).write(DisplayOutput { width, height, flags: if o.is_some() { OUTPUT_CONNECTED } else { 0 }, _pad: 0 }) };
    }
    list.len()
}

unsafe extern "C" fn set_heads(ctx: *mut c_void, size: DisplayMode, heads: *const DisplayHead, count: usize, fb: *mut Framebuffer) -> Status {
    if heads.is_null() || fb.is_null() || count == 0 || count > 4 {
        return E_INVAL;
    }
    // SAFETY: ctx is the leaked Heads; heads holds count heads and fb is
    // valid for the call.
    let (hs, list, fb) = unsafe { (&*(ctx as *const Heads), core::slice::from_raw_parts(heads, count), &mut *fb) };
    hs.set(size, list, fb)
}

/// The sizes the lit and connected monitors can show, if the driver knows.
pub fn modes() -> Option<Vec<(u32, u32)>> {
    heads().map(|h| h.screen.lock().display.modes())
}

/// The GTT range kept for the framebuffer.
pub fn window() -> Option<(u64, u64)> {
    heads().map(|h| (h.window, h.window + WINDOW))
}

/// A one-monitor mode on the firmware's screen: the planes go back to it.
/// False if its monitor has another mode by now.
pub fn back_to_firmware() -> bool {
    let Some(hs) = heads() else { return true };
    let mut s = hs.screen.lock();
    let ok = s.display.restore();
    if ok {
        justdrv::sleep_ms(40);
        s.memory = None;
    }
    ok
}

unsafe extern "C" fn watch(_ctx: *mut c_void) {
    let Some(hs) = heads() else { return };
    loop {
        justdrv::sleep_ms(1000);
        let mut s = hs.screen.lock();
        let changed = s.display.poll();
        tell(&mut s.display);
        drop(s);
        if changed {
            justdrv::display_changed(hs.number);
        }
    }
}

/// The south bridge, from the ISA bridge it holds.
fn pch() -> Option<Pch> {
    (0..256).map(Pci).filter(|p| p.read32(0x08) >> 16 == 0x0601 && p.read16(0) == 0x8086).find_map(|p| Pch::of(p.read16(2)))
}

/// The connectors, from the video BIOS table the firmware left in memory.
fn children(pci: &Pci) -> Vec<Child> {
    let base = pci.read32(0xFC) as u64;
    if base == 0 || base == u32::MAX as u64 {
        return Vec::new();
    }
    let read = |phys: u64, len: usize| -> Option<Vec<u8>> {
        let page = phys & !0xFFF;
        let skip = (phys - page) as usize;
        let m = Mmio::map(page, (skip + len).next_multiple_of(4096))?;
        // SAFETY: inside the mapping just made.
        Some((0..len).map(|i| unsafe { core::ptr::read_volatile((m.base() as *const u8).add(skip + i)) }).collect())
    };
    let Some(op) = read(base, monitor::OPREGION_SIZE) else { return Vec::new() };
    match monitor::vbt_place(&op, base) {
        Some(VbtPlace::Inside) => monitor::parse_vbt(monitor::vbt_inside(&op)),
        Some(VbtPlace::Apart(phys, len)) => read(phys, len as usize).map_or_else(Vec::new, |v| monitor::parse_vbt(&v)),
        None => Vec::new(),
    }
}

/// What `start` is given.
pub struct Place {
    pub mmio: Mmio,
    pub gtt: Mmio,
    pub entries: u64,
    /// The framebuffer's place in the global GTT.
    pub window: u64,
}

/// Looks at the display engine and offers its monitors to the kernel.
/// `register` gives the display's number: called only if there is something
/// to show on.
pub fn start(gpu: &crate::Gpu, place: Place, firmware: Option<Framebuffer>, register: impl FnOnce() -> Option<u32>) -> Status {
    let kids = children(&gpu.pci);
    let pch = pch();
    justdrv::info!("intelgpu stage 3: {} connectors in the firmware's table, south bridge {pch:?}", kids.len());
    for k in &kids {
        justdrv::info!("intelgpu stage 3: {k:?}");
    }
    let gen = intel_gt::clocks::Gen::of(gpu.plat.family);
    let ver = gen.map_or(if gpu.plat.graphics < 11 { 9 } else { 13 }, |g| g.ver());
    let chip = Chip { gen, ver, device: gpu.device, pch, children: kids };
    let mut display = Display::new(Regs(place.mmio), chip);
    tell(&mut display);
    let connected = display.outputs().iter().flatten().count();
    if connected == 0 && firmware.is_none() {
        justdrv::info!("intelgpu stage 3: no monitor");
    }
    let Some(number) = register() else { return E_NODEV };
    let Place { mmio, gtt, entries, window } = place;
    let hs = Box::leak(Box::new(Heads { number, mmio, gtt, entries, graphics: gpu.plat.graphics, window, firmware, screen: Mutex::new(Screen { display, memory: None }) }));
    let ctx = hs as *mut Heads;
    HEADS.store(ctx, Ordering::Release);
    let status = justdrv::display_heads(number, ctx as *mut c_void, outputs, set_heads);
    if status < 0 {
        return status;
    }
    justdrv::info!("intelgpu stage 3 ok: {connected} monitors (framebuffer window at GTT {window:#x})");
    // One monitor with the firmware's picture on it: nothing to redo.
    if connected > 1 && firmware.is_some() {
        justdrv::display_changed(number);
    }
    justdrv::spawn("intelgpu-hpd", watch, core::ptr::null_mut());
    OK
}
