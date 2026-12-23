//! The driver for Intel integrated graphics, Broadwell (Gen8) to Raptor Lake
//! (Xe-LP), Meteor Lake and Arrow Lake; on Lunar Lake only the monitors.
//!
//! What it does today:
//!
//! * keeps the screen the firmware set up (like `fbgeneric`), under the
//!   card's real name, until another resolution or monitor is wanted;
//! * lights monitors itself on HDMI, DVI and DisplayPort, from Broadwell to
//!   Lunar Lake, sets their modes, scales, and notices them plugged in and
//!   out (see `heads` and the library's `display`);
//! * reads the chip: its family, the global GTT and stolen memory, the
//!   execution units from the fuses, the frequencies, and what the display
//!   engine is showing;
//! * makes the render engine run commands: it builds a ring and a logical
//!   ring context, maps them in the global GTT and submits them through the
//!   execlists or, on Meteor Lake and Arrow Lake, through the GuC firmware
//!   (see `micro`), then checks the engine wrote what the commands said;
//! * offers the render engine to programs through the kernel's i915
//!   interface, so that Mesa's iris (OpenGL) and anv (Vulkan) run on it
//!   (see `run`).
//!
//! Every step writes `intelgpu stage N` in the journal, so a run on a real
//! computer (`log save` writes the journal to a USB stick) says how far it
//! got. The work runs on its own thread: a GPU that does not answer never
//! holds up the start.

#![no_std]
#![no_main]

extern crate alloc;

mod heads;
mod micro;
mod run;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::cell::Cell;
use core::ffi::c_void;
use intel_gt::guc::Chip;
use intel_gt::{reg, Platform};
use micro::Micro;
use justdrv::{DeviceInfo, DisplayDesc, DisplayMode, Dma, Framebuffer, Mmio, Pci, Status, E_INVAL, E_NODEV, OK, RES_MEMORY};

justdrv::driver! {
    name: "intelgpu",
    version: "0.10.0",
    probe: probe,
}

// ----------------------------------------------------------------------------
// The screen the firmware left

unsafe extern "C" fn modes(ctx: *mut c_void, out: *mut DisplayMode, max: usize) -> usize {
    // SAFETY: ctx is the leaked framebuffer description.
    let fb = unsafe { &*(ctx as *const Framebuffer) };
    let list = heads::modes().unwrap_or_else(|| alloc::vec![(fb.width, fb.height)]);
    for (i, &(width, height)) in list.iter().take(max).enumerate() {
        // SAFETY: out holds max modes.
        unsafe { out.add(i).write(DisplayMode { width, height }) };
    }
    list.len().min(max)
}

/// Without `set_heads` (or when it refuses): the firmware's screen.
unsafe extern "C" fn set_mode(ctx: *mut c_void, mode: DisplayMode, out: *mut Framebuffer) -> Status {
    // SAFETY: ctx is the leaked description; out is valid for the call.
    let fb = unsafe { &*(ctx as *const Framebuffer) };
    if (mode.width, mode.height) != (fb.width, fb.height) || !heads::back_to_firmware() {
        return E_INVAL;
    }
    // SAFETY: as above.
    unsafe { *out = *fb };
    OK
}

/// Registers a display whose firmware framebuffer is `fb` (empty: none).
fn register(id: u32, fb: Framebuffer, name: &str) -> Option<u32> {
    let fb: &'static Framebuffer = Box::leak(Box::new(fb));
    let desc: &'static DisplayDesc = Box::leak(Box::new(DisplayDesc {
        ctx: fb as *const Framebuffer as *mut c_void,
        modes,
        set_mode,
        flush: None,
        name: justdrv::model_name(name),
    }));
    let n = justdrv::display_register(id, desc);
    (n >= 0).then_some(n as u32)
}

/// Registers the firmware's framebuffer if it is on this card; returns the
/// display's number.
fn take_screen(dev: &DeviceInfo, name: &str) -> Option<u32> {
    let fb = justdrv::boot_framebuffer()?;
    let size = fb.pitch as u64 * fb.height as u64;
    let holds = dev.resources.iter().any(|r| r.kind == RES_MEMORY && fb.phys >= r.base && fb.phys + size <= r.base + r.size);
    if !holds {
        justdrv::info!("intelgpu: the screen is on another card (framebuffer at {:#x})", fb.phys);
        return None;
    }
    register(dev.id, fb, name)
}

// ----------------------------------------------------------------------------
// The chip

struct Gpu {
    id: u32,
    plat: Platform,
    pci: Pci,
    device: u16,
    revision: u8,
    /// Registers, then the global GTT's entries in the second half.
    bar0: u64,
    bar0_size: u64,
    /// The graphics aperture (the CPU's window on the global GTT).
    aperture: u64,
    aperture_size: u64,
    fb_phys: Option<u64>,
    /// The kernel's number for the firmware's screen, when it is ours.
    display: Option<u32>,
}

/// Intel graphics this driver does not start (Arc cards, Haswell and older,
/// Atom): the screen under the right name.
fn probe_other(dev: &DeviceInfo) -> Status {
    let name = format!("Intel {}", intel_gt::other_name(dev.device));
    let shown = take_screen(dev, &name).is_some();
    justdrv::info!(
        "intelgpu stage 1: {:04x}:{:04x}, {name}: screen {}; not started (only Broadwell to Arrow Lake for now)",
        dev.vendor,
        dev.device,
        if shown { "kept" } else { "not on this card" }
    );
    if shown {
        OK
    } else {
        E_NODEV
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    let Some(plat) = intel_gt::platform(dev.device) else {
        return probe_other(dev);
    };
    let bar0 = dev.resources[0];
    if bar0.kind != RES_MEMORY || bar0.base == 0 || bar0.size < (4 << 20) {
        justdrv::warn!("intelgpu stage 1 failed: no register BAR");
        return E_NODEV;
    }
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    let revision = pci.read8(0x08);
    let name = format!("Intel {} graphics", plat.name());
    justdrv::info!(
        "intelgpu stage 1: {:04x}:{:04x} rev {:#x}, {} ({}), Mesa {} / {}",
        dev.vendor,
        dev.device,
        revision,
        plat.name(),
        plat.graphics_name(),
        plat.mesa().0,
        plat.mesa().1
    );
    let screen = take_screen(dev, &name);
    let aperture = dev.resources[2];
    let gpu = Box::leak(Box::new(Gpu {
        id: dev.id,
        plat,
        pci,
        device: dev.device,
        revision,
        bar0: bar0.base,
        bar0_size: bar0.size,
        aperture: if aperture.kind == RES_MEMORY { aperture.base } else { 0 },
        aperture_size: if aperture.kind == RES_MEMORY { aperture.size } else { 0 },
        fb_phys: if screen.is_some() { justdrv::boot_framebuffer().map(|f| f.phys) } else { None },
        display: screen,
    }));
    // No screen at all yet: the interface waits for this one.
    if justdrv::boot_framebuffer().is_none() {
        match gpu.map() {
            Ok((mmio, gtt, entries)) => gpu.monitors(mmio, gtt, entries),
            Err(e) => justdrv::warn!("intelgpu {e}"),
        }
    }
    justdrv::spawn("intelgpu", worker, gpu as *mut Gpu as *mut c_void);
    OK
}

unsafe extern "C" fn worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Gpu.
    let gpu = unsafe { &*(ctx as *const Gpu) };
    if let Err(e) = gpu.bring_up() {
        justdrv::warn!("intelgpu {e}");
    }
}

/// The global GTT addresses the driver uses: the top 4 MiB.
const OWN_GGTT: u64 = 4 << 20;

/// The end of the global GTT the driver uses: the GuC does not see its last
/// addresses.
fn ggtt_top(plat: &Platform, entries: u64) -> u64 {
    if plat.guc() {
        (entries * 4096).min(intel_gt::guc::GGTT_TOP as u64)
    } else {
        entries * 4096
    }
}

/// What the render engine's work takes below that end: the driver's own, the
/// contexts, the GuC's memory.
fn ggtt_used(plat: &Platform) -> u64 {
    OWN_GGTT + run::GGTT_SLOTS + if plat.guc() { micro::GUC_GGTT } else { 0 }
}

/// Addresses in the test context's own page tables.
const BATCH: u64 = 0x1_0000;
const TARGET: u64 = 0x2_0000;

impl Gpu {
    /// The registers, the global GTT and how many entries it has.
    fn map(&self) -> Result<(Mmio, Mmio, u64), String> {
        // Stage 2: the register window and the global GTT.
        let gmch = self.pci.read16(intel_gt::GMCH_CTRL);
        let gsm = intel_gt::gsm_size(gmch);
        let stolen = intel_gt::stolen_size(gmch);
        let bdsm = if self.plat.graphics >= 11 {
            self.pci.read32(intel_gt::BDSM_GEN11) as u64 | (self.pci.read32(intel_gt::BDSM_GEN11 + 4) as u64) << 32
        } else {
            self.pci.read32(intel_gt::BDSM) as u64
        } & !0xF_FFFF;
        justdrv::info!(
            "intelgpu stage 2: registers at {:#x} ({} MiB), aperture {:#x} ({} MiB), GMCH {gmch:#06x}: GTT {} KiB of entries, stolen {} MiB at {bdsm:#x}",
            self.bar0,
            self.bar0_size >> 20,
            self.aperture,
            self.aperture_size >> 20,
            gsm >> 10,
            stolen >> 20
        );
        if gsm == 0 || gsm > self.bar0_size / 2 {
            return Err(format!("stage 2 failed: no global GTT ({gsm:#x} bytes of entries)"));
        }
        let mmio = Mmio::map(self.bar0, (self.bar0_size / 2) as usize).ok_or("stage 2 failed: cannot map the registers")?;
        let probe = mmio.read32(reg::GDRST);
        if probe == u32::MAX {
            return Err(String::from("stage 2 failed: the registers read all ones"));
        }
        // On Meteor Lake the window on the GTT can hang the machine: the
        // table is reached where it is in memory, if the BIOS allows it.
        let direct = self.plat.graphics == 127 && mmio.read32(reg::STOLEN_ACCESS) == 1;
        let table = if direct {
            (mmio.read32(reg::GSMBASE) as u64 | (mmio.read32(reg::GSMBASE + 4) as u64) << 32) & !0xF_FFFF
        } else {
            self.bar0 + self.bar0_size / 2
        };
        if self.plat.graphics == 127 {
            justdrv::info!("intelgpu stage 2: GTT entries at {table:#x} ({})", if direct { "in memory" } else { "through the registers' window" });
        }
        if table == 0 {
            return Err(String::from("stage 2 failed: the BIOS does not say where the GTT is"));
        }
        let gtt = Mmio::map(table, gsm as usize).ok_or("stage 2 failed: cannot map the GTT")?;
        Ok((mmio, gtt, gsm / 8))
    }

    /// Stage 3: what the display engine shows, as GTT ranges.
    fn shown(&self, mmio: Mmio, gtt: Mmio, entries: u64, say: bool) -> alloc::vec::Vec<(u64, u64)> {
        let pte = |i: u64| if i < entries { gtt_entry(&gtt, i) } else { 0 };
        let mut shown: alloc::vec::Vec<(u64, u64)> = alloc::vec::Vec::new();
        for pipe in 0..4usize {
            let o = pipe * reg::PIPE_STRIDE;
            let conf = mmio.read32(reg::TRANSCONF + o);
            let ctl = mmio.read32(reg::PLANE_CTL + o);
            if conf & (1 << 31) == 0 && ctl & (1 << 31) == 0 {
                continue;
            }
            let src = mmio.read32(reg::PIPESRC + o);
            let surf = mmio.read32(reg::PLANE_SURF + o) & !0xFFF;
            // In 64-byte units; in bytes on Broadwell.
            let stride = mmio.read32(reg::PLANE_STRIDE + o);
            let stride = if self.plat.graphics < 9 { stride / 64 } else { stride & 0x7FF };
            let page = intel_gt::pte_page(pte((surf >> 12) as u64));
            if ctl & (1 << 31) != 0 {
                shown.push((surf as u64, surf as u64 + (stride as u64 * 64).max(4096) * ((src & 0xFFFF) as u64 + 1)));
            }
            if !say {
                continue;
            }
            justdrv::info!(
                "intelgpu stage 3: pipe {} {}x{}, plane {} at GTT {surf:#x} (memory {}), stride {} bytes, aperture {:#x}{}",
                (b'A' + pipe as u8) as char,
                (src >> 16) + 1,
                (src & 0xFFFF) + 1,
                if ctl & (1 << 31) != 0 { "on" } else { "off" },
                page.map(|p| format!("{p:#x}")).unwrap_or_else(|| String::from("not mapped")),
                stride * 64,
                self.aperture + surf as u64,
                if self.fb_phys == Some(self.aperture + surf as u64) { " (the screen)" } else { "" }
            );
        }
        shown
    }

    /// Stage 3: the monitors, on a card that has the screen (or when there
    /// is none anywhere).
    fn monitors(&self, mmio: Mmio, gtt: Mmio, entries: u64) {
        let boot = justdrv::boot_framebuffer();
        if boot.is_some() && self.display.is_none() {
            return;
        }
        // In a window below the GTT addresses the render engine's work uses.
        let shown = self.shown(mmio, gtt, entries, false);
        let below = ggtt_top(&self.plat, entries).saturating_sub(ggtt_used(&self.plat) + heads::WINDOW) & !(intel_gt::PLANE_SURF_ALIGN - 1);
        if below < (256 << 20) || shown.iter().any(|&(a, b)| b > below && a < below + heads::WINDOW) {
            justdrv::info!("intelgpu stage 3: no room in the GTT for a screen of the driver's own");
            return;
        }
        let place = heads::Place { mmio, gtt, entries, window: below };
        heads::start(self, place, boot, || self.display.or_else(|| register(self.id, Framebuffer::default(), &format!("Intel {} graphics", self.plat.name()))));
    }

    fn bring_up(&self) -> Result<(), String> {
        let (mmio, gtt, entries) = self.map()?;
        self.shown(mmio, gtt, entries, true);
        if justdrv::boot_framebuffer().is_some() {
            self.monitors(mmio, gtt, entries);
        }
        let mut shown = self.shown(mmio, gtt, entries, false);
        shown.extend(heads::window());

        // Lunar Lake: its render engine is of another kind, only the monitors.
        if !self.plat.execlists() && !self.plat.guc() {
            justdrv::info!("intelgpu stage 4: the render engine of {} is not known: only the monitors", self.plat.name());
            return Ok(());
        }

        // Stage 4: wake the GT and read what it is made of.
        let hw = Hw { mmio, gtt, plat: self.plat, entries, first: Cell::new((0, 0)) };
        hw.forcewake(true)?;
        let cap = mmio.read32(reg::RP_STATE_CAP);
        let (rp0, rp1, rpn) = (cap & 0xFF, (cap >> 8) & 0xFF, (cap >> 16) & 0xFF);
        let (ss, eu) = (mmio.read32(reg::GEN11_GT_SUBSLICE_DISABLE), mmio.read32(reg::GEN11_EU_DISABLE));
        let (topo, units) = match self.plat.graphics {
            127 => {
                // The fuse says which pairs of EUs are there, not which not.
                let t = intel_gt::topology_gen12(ss, !eu);
                let per = t.eus / t.subslices.max(1);
                (format!("{t:?}"), run::Units { slice_mask: 1, subslice_mask: ss, eu_per_subslice: per })
            }
            12 => {
                let t = intel_gt::topology_gen12(ss, eu);
                let per = t.eus / t.subslices.max(1);
                (format!("{t:?}"), run::Units { slice_mask: 1, subslice_mask: ss & 0xFF, eu_per_subslice: per })
            }
            11 => {
                let t = intel_gt::topology_gen11(ss, eu);
                let per = t.eus / t.subslices.max(1);
                (format!("{t:?}"), run::Units { slice_mask: 1, subslice_mask: !ss & 0xFF, eu_per_subslice: per })
            }
            _ => {
                let e = [0, 4, 8].map(|o| mmio.read32(reg::GEN11_EU_DISABLE + o));
                let fuse2 = mmio.read32(reg::GEN8_FUSE2);
                let (slices, subslices, eus) = intel_gt::units_gen8(&self.plat, fuse2, e);
                let text = format!("slices {slices:#x}, subslices {subslices:#x} of {eus} EUs (fuse2 {fuse2:#010x}, EUs off {e:08x?})");
                (text, run::Units { slice_mask: slices, subslice_mask: subslices, eu_per_subslice: eus })
            }
        };
        justdrv::info!(
            "intelgpu stage 4: awake; {topo}; frequencies {}-{} MHz (efficient {} MHz); engines fuse {:#010x}",
            rpn * 50,
            rp0 * 50,
            rp1 * 50,
            mmio.read32(reg::GEN11_GT_VEBOX_VDBOX_DISABLE)
        );

        // Reads of the per-slice registers go to units that exist.
        hw.first.set(if self.plat.graphics == 127 {
            intel_gt::steering_127(ss, mmio.read32(reg::FUSE4))
        } else {
            (units.slice_mask.trailing_zeros() & 31, units.subslice_mask.trailing_zeros() & 31)
        });

        // Stage 5 on: make the render engine work.
        let chip = Chip { platform: self.plat, device: self.device, revision: self.revision };
        let (hwsp, micro) = match hw.render_test(self.id, chip, &shown) {
            Ok(h) => h,
            Err(e) => {
                hw.dump();
                // Nothing may still use the test's memory.
                hw.reset_render()?;
                hw.forcewake(false)?;
                return Err(e);
            }
        };

        // Stage 10: programs' batches. The GT stays awake from now on.
        let top = ggtt_top(&self.plat, hw.entries) - OWN_GGTT;
        let hw: &'static Hw = Box::leak(Box::new(hw));
        run::start(self.id, hw, self.plat, (hwsp, micro), top, units).map_err(|e| format!("stage 10 failed: {e}"))
    }
}

/// An entry of the global GTT.
fn gtt_entry(gtt: &Mmio, index: u64) -> u64 {
    // SAFETY: the callers check the index against the mapped table.
    unsafe { core::ptr::read_volatile((gtt.base() as *const u64).add(index as usize)) }
}

struct Hw {
    mmio: Mmio,
    gtt: Mmio,
    plat: Platform,
    /// Entries in the global GTT.
    entries: u64,
    /// The first slice and subslice that exist.
    first: Cell<(u32, u32)>,
}

// SAFETY: `first` is written once, before the other thread starts.
unsafe impl Sync for Hw {}

/// Writes the CPU's cached copy of `len` bytes at `p` back to memory, which
/// the GPU reads without snooping.
fn flush(p: *const u8, len: usize) {
    let mut a = p as usize & !63;
    while a < p as usize + len {
        // SAFETY: clflush on mapped memory has no other effect.
        unsafe { core::arch::asm!("clflush [{}]", in(reg) a, options(nostack, preserves_flags)) };
        a += 64;
    }
    // SAFETY: a fence.
    unsafe { core::arch::asm!("mfence", options(nostack, preserves_flags)) };
}

/// A buffer mapped in the global GTT.
struct Buf {
    mem: Dma,
    ggtt: u32,
}

impl Buf {
    fn write32(&self, dword: usize, v: u32) {
        self.mem.write::<u32>(dword * 4, v);
    }

    fn read32(&self, dword: usize) -> u32 {
        flush(self.mem.as_ptr().wrapping_add(dword * 4), 4);
        self.mem.read::<u32>(dword * 4)
    }

    fn flush(&self) {
        flush(self.mem.as_ptr(), self.mem.len());
    }
}

impl Hw {
    fn rcs(&self, off: usize) -> usize {
        reg::RCS_BASE + off
    }

    fn pte(&self, index: u64) -> u64 {
        if index >= self.entries {
            return 0;
        }
        // SAFETY: inside the mapped GTT.
        unsafe { core::ptr::read_volatile((self.gtt.base() as *const u64).add(index as usize)) }
    }

    fn set_pte(&self, index: u64, v: u64) {
        // SAFETY: inside the mapped GTT; entries are written whole.
        unsafe { core::ptr::write_volatile((self.gtt.base() as *mut u64).add(index as usize), v) }
    }

    fn forcewake(&self, on: bool) -> Result<(), String> {
        let domains = [
            (reg::FORCEWAKE_GT, if self.plat.graphics > 12 { reg::FORCEWAKE_ACK_GT_127 } else { reg::FORCEWAKE_ACK_GT }, "GT"),
            (reg::FORCEWAKE_RENDER, reg::FORCEWAKE_ACK_RENDER, "render"),
        ];
        // Broadwell wakes as a whole.
        let domains = if self.plat.graphics < 9 { &domains[..1] } else { &domains[..] };
        for &(req, ack, what) in domains {
            let v = if on { intel_gt::masked_enable(reg::FORCEWAKE_KERNEL) } else { intel_gt::masked_disable(reg::FORCEWAKE_KERNEL) };
            self.mmio.write32(req, v);
            if on && !justdrv::wait_until(50, || self.mmio.read32(ack) & reg::FORCEWAKE_KERNEL != 0) {
                return Err(format!("stage 4 failed: the {what} domain does not wake (ack {:#010x})", self.mmio.read32(ack)));
            }
        }
        Ok(())
    }

    /// Allocates `pages` pages and maps them at the next free address of
    /// the driver's part of the global GTT.
    fn map(&self, next: &mut u64, pages: usize) -> Result<Buf, String> {
        let mem = Dma::new(pages * 4096).ok_or("stage 6 failed: out of memory")?;
        mem.as_mut_slice().fill(0);
        let ggtt = *next;
        for i in 0..pages as u64 {
            self.set_pte(ggtt / 4096 + i, intel_gt::ggtt_pte_shared(self.plat.graphics, mem.phys() + i * 4096));
        }
        *next += pages as u64 * 4096;
        Ok(Buf { mem, ggtt: ggtt as u32 })
    }

    /// Resets the render engine, so that it starts from a known state.
    fn reset_render(&self) -> Result<(), String> {
        self.mmio.write32(self.rcs(reg::RING_RESET_CTL), intel_gt::masked_enable(reg::RESET_CTL_REQUEST_RESET));
        let ready = justdrv::wait_until(50, || self.mmio.read32(self.rcs(reg::RING_RESET_CTL)) & reg::RESET_CTL_READY_TO_RESET != 0);
        self.mmio.write32(reg::GDRST, reg::GRDOM_RENDER);
        if !justdrv::wait_until(50, || self.mmio.read32(reg::GDRST) & reg::GRDOM_RENDER == 0) {
            return Err(String::from("stage 5 failed: the render engine does not come out of reset"));
        }
        self.mmio.write32(self.rcs(reg::RING_RESET_CTL), intel_gt::masked_disable(reg::RESET_CTL_REQUEST_RESET));
        justdrv::info!("intelgpu stage 5: render engine reset{}", if ready { "" } else { " (it was not ready: forced)" });
        Ok(())
    }

    fn render_test(&self, id: u32, chip: Chip, shown: &[(u64, u64)]) -> Result<(Buf, Option<Micro>), String> {
        // Stage 6: the engine's status page, a ring, a context image and an
        // empty top-level page table, at the top of the global GTT.
        let top = ggtt_top(&self.plat, self.entries);
        let used = ggtt_used(&self.plat);
        if top < used + OWN_GGTT {
            return Err(format!("stage 6 failed: the global GTT is only {} MiB", top >> 20));
        }
        if let Some((a, b)) = shown.iter().find(|&&(a, b)| b > top - used && a < top) {
            return Err(format!("stage 6 failed: the screen uses the top of the GTT ({a:#x}..{b:#x})"));
        }
        let mut micro = if self.plat.guc() { Some(Micro::new(self, chip, top - used)?) } else { None };
        if let Some(m) = micro.as_mut() {
            m.stop().map_err(|e| format!("stage 5 failed: {e}"))?;
        }
        self.reset_render()?;
        let mut next = top - OWN_GGTT;
        let old = self.pte(next / 4096);
        let hwsp = self.map(&mut next, 1)?;
        let ring = self.map(&mut next, 4)?;
        let ctx = self.map(&mut next, intel_gt::LRC_PAGES)?;
        // The context's own page tables: a batch buffer at BATCH and the
        // page it writes to at TARGET.
        let page = || -> Result<Dma, String> {
            let d = Dma::new(4096).ok_or("stage 6 failed: out of memory")?;
            d.as_mut_slice().fill(0);
            Ok(d)
        };
        let (pml4, pdp, pd, pt, batch, target) = (page()?, page()?, page()?, page()?, page()?, page()?);
        pml4.write::<u64>(0, intel_gt::ppgtt_entry(pdp.phys()));
        pdp.write::<u64>(0, intel_gt::ppgtt_entry(pd.phys()));
        pd.write::<u64>(0, intel_gt::ppgtt_entry(pt.phys()));
        pt.write::<u64>(intel_gt::ppgtt_indices(BATCH)[3] * 8, intel_gt::ppgtt_entry(batch.phys()) | intel_gt::page_attributes(&self.plat));
        pt.write::<u64>(intel_gt::ppgtt_indices(TARGET)[3] * 8, intel_gt::ppgtt_entry(target.phys()) | intel_gt::page_attributes(&self.plat));
        for d in [&pml4, &pdp, &pd, &pt, &target] {
            flush(d.as_ptr(), 4096);
        }
        // The GPU sees the new entries only after a flush.
        let _ = self.pte(next / 4096 - 1);
        self.mmio.write32(reg::GFX_FLSH_CNTL, 1);
        justdrv::info!(
            "intelgpu stage 6: mapped at GTT {:#x}..{next:#x} (the entry there was {old:#x}), status page {:#x}, ring {:#x}, context {:#x}",
            top - OWN_GGTT,
            hwsp.ggtt,
            ring.ggtt,
            ctx.ggtt
        );

        // The commands: store a value, then the engine's timestamp.
        const MAGIC: u32 = 0x1A7E_11C0;
        let mut cmds: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
        cmds.extend_from_slice(&intel_gt::store_dword(hwsp.ggtt + 0x100, MAGIC));
        cmds.extend_from_slice(&intel_gt::store_register((reg::RCS_BASE + reg::RING_TIMESTAMP) as u32, hwsp.ggtt + 0x104));
        cmds.extend_from_slice(&intel_gt::store_dword(hwsp.ggtt + 0x108, MAGIC + 1));
        while !cmds.len().is_multiple_of(2) {
            cmds.push(intel_gt::MI_NOOP);
        }
        for (i, &c) in cmds.iter().enumerate() {
            ring.write32(i, c);
        }
        let tail = cmds.len() as u32 * 4;
        let state = intel_gt::lrc_state(&self.plat, ring.ggtt, 4 * 4096, tail, pml4.phys(), Default::default());
        for (i, &v) in state.iter().enumerate() {
            ctx.write32(intel_gt::LRC_STATE_PAGE * 1024 + i, v);
        }
        hwsp.flush();
        ring.flush();
        ctx.flush();

        // Stage 7: the engine in execlist mode, then the submission.
        let m = &self.mmio;
        self.engine_init(hwsp.ggtt);
        let desc = intel_gt::descriptor(&self.plat, ctx.ggtt, 1);
        if let Some(m) = micro.as_mut() {
            let give = |t: &[u8]| {
                justdrv::i915_hwconfig(id, t);
            };
            m.boot(self, Some(&give)).map_err(|e| format!("stage 7 failed: {e}"))?;
            justdrv::info!("intelgpu stage 7: the GuC runs");
        }
        let start = justdrv::time_ms();
        match micro.as_mut() {
            Some(m) => m.begin(1, desc).map_err(|e| format!("stage 7 failed: {e}"))?,
            None => self.submit(desc),
        }
        justdrv::info!("intelgpu stage 7: context {desc:#018x} submitted");

        // Stage 8: the engine wrote the values.
        let done = justdrv::wait_until(1000, || hwsp.read32(0x42) == MAGIC + 1);
        let ms = justdrv::time_ms() - start;
        let (first, stamp) = (hwsp.read32(0x40), hwsp.read32(0x41));
        let (csb, wp) = intel_gt::csb_index(&self.plat);
        let events: alloc::vec::Vec<String> =
            (0..6).map(|i| format!("{:08x}:{:08x}", hwsp.read32(csb + 2 * i), hwsp.read32(csb + 2 * i + 1))).collect();
        justdrv::info!(
            "intelgpu stage 8: {} in {ms} ms; values {first:#x}, timestamp {stamp:#x}; head {:#x}, status {:#010x}, switch events (write pointer {:#x}) {}",
            if done { "the render engine ran the commands" } else { "no answer from the render engine" },
            m.read32(self.rcs(reg::RING_HEAD)),
            m.read32(self.rcs(reg::RING_EXECLIST_STATUS_LO)),
            hwsp.read32(wp),
            events.join(" ")
        );
        if !done {
            self.reset_render()?;
            return Err(String::from("stage 8 failed: the commands did not run"));
        }
        justdrv::info!("intelgpu: the GPU runs commands");

        // Stage 9: the same context again, now loading the state the engine
        // saved, with a batch buffer in its own page tables.
        let at = cmds.len();
        cmds.extend_from_slice(&intel_gt::store_dword(hwsp.ggtt + 0x10C, MAGIC + 2));
        cmds.extend_from_slice(&intel_gt::batch_start(BATCH));
        cmds.extend_from_slice(&intel_gt::store_dword(hwsp.ggtt + 0x110, MAGIC + 4));
        while !cmds.len().is_multiple_of(2) {
            cmds.push(intel_gt::MI_NOOP);
        }
        for (i, &c) in cmds.iter().enumerate().skip(at) {
            ring.write32(i, c);
        }
        ring.flush();
        let mut b: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
        b.extend_from_slice(&intel_gt::store_dword_ppgtt(TARGET, MAGIC + 3));
        b.push(intel_gt::MI_BATCH_BUFFER_END);
        b.push(intel_gt::MI_NOOP);
        for (i, &c) in b.iter().enumerate() {
            batch.write::<u32>(i * 4, c);
        }
        flush(batch.as_ptr(), 4096);
        // Wait until the engine has saved the context, then change it.
        match micro.as_mut() {
            Some(m) => {
                m.pause(1).map_err(|e| format!("stage 9 failed: {e}"))?;
                // The state of a fresh context, for the GuC's resets.
                m.fresh_context(|i| ctx.read32(i))?;
            }
            None => justdrv::sleep_ms(20),
        }
        ctx.flush();
        let st = intel_gt::LRC_STATE_PAGE * 1024;
        let saved_head = ctx.read32(st + intel_gt::ctx::RING_HEAD);
        ctx.write32(st + intel_gt::ctx::CONTEXT_CONTROL, intel_gt::context_control_restore(&self.plat));
        ctx.write32(st + intel_gt::ctx::RING_TAIL, cmds.len() as u32 * 4);
        ctx.flush();
        let start = justdrv::time_ms();
        match micro.as_mut() {
            Some(m) => m.resume(1).map_err(|e| format!("stage 9 failed: {e}"))?,
            None => self.submit(desc),
        }
        let done = justdrv::wait_until(1000, || hwsp.read32(0x44) == MAGIC + 4);
        flush(target.as_ptr(), 64);
        justdrv::info!(
            "intelgpu stage 9: {} in {} ms; saved head {saved_head:#x}; values {:#x}, batch wrote {:#x}; head {:#x}, status {:#010x}",
            if done { "the restored context ran its batch buffer" } else { "no answer" },
            justdrv::time_ms() - start,
            hwsp.read32(0x43),
            target.read::<u32>(0),
            m.read32(self.rcs(reg::RING_HEAD)),
            m.read32(self.rcs(reg::RING_EXECLIST_STATUS_LO))
        );
        if !done {
            self.reset_render()?;
            return Err(String::from("stage 9 failed: the second submission did not finish"));
        }
        if let Some(m) = micro.as_mut() {
            m.pause(1).and_then(|_| m.end(1)).map_err(|e| format!("stage 9 failed: {e}"))?;
        }
        justdrv::info!("intelgpu: the GPU works ({}, saved contexts, per-process page tables)", if micro.is_some() { "GuC" } else { "execlists" });
        // The buffers stay mapped: the engine keeps the status page.
        core::mem::forget((ring, ctx, pml4, pdp, pd, pt, batch, target));
        Ok((hwsp, micro))
    }

    /// A register's value after `c`.
    fn changed(&self, c: &intel_gt::setup::Change) -> u32 {
        if !c.needs_read() {
            return c.apply(0);
        }
        let unit = intel_gt::setup::steering(c.reg, self.first.get()).filter(|_| self.plat.graphics == 127);
        if let Some(unit) = unit {
            let (r, v) = intel_gt::setup::steer_127(unit);
            self.mmio.write32(r as usize, v);
        }
        c.apply(self.mmio.read32(c.reg as usize))
    }

    /// Meteor Lake: does `f` with the choice of the unit to talk to kept
    /// from the firmware, which uses it too.
    fn alone<T>(&self, f: impl FnOnce() -> T) -> T {
        if self.plat.graphics != 127 {
            return f();
        }
        // Reading 1 takes the lock.
        if !justdrv::wait_until(100, || self.mmio.read32(reg::MCR_LOCK) == 1) {
            justdrv::warn!("intelgpu: the firmware keeps the lock of the units' registers");
        }
        let r = f();
        self.mmio.write32(reg::MCR_LOCK, 1);
        r
    }

    /// The engine in execlist mode, with its status page at `hwsp` and the
    /// page attributes programs' buffers are mapped with, the cache settings
    /// by index, the errata's settings and the registers programs may write.
    fn engine_init(&self, hwsp: u32) {
        self.alone(|| self.engine_setup(hwsp));
    }

    fn engine_setup(&self, hwsp: u32) {
        let m = &self.mmio;
        for (r, v) in intel_gt::pat_setup(&self.plat) {
            m.write32(r, v);
        }
        for c in intel_gt::setup::engine_changes(&self.plat, self.first.get()) {
            m.write32(c.reg as usize, self.changed(&c));
        }
        for (r, v) in intel_gt::setup::mocs_setup(&self.plat) {
            m.write32(r, v);
        }
        for (i, r) in intel_gt::setup::program_registers(&self.plat).into_iter().enumerate() {
            m.write32(self.rcs(intel_gt::setup::FORCE_TO_NONPRIV) + i * 4, r);
        }
        m.write32(self.rcs(reg::RING_HWSTAM), !0);
        m.write32(self.rcs(reg::RING_HWS_PGA), hwsp);
        let _ = m.read32(self.rcs(reg::RING_HWS_PGA));
        m.write32(
            self.rcs(reg::RING_MODE),
            intel_gt::masked_enable(if self.plat.graphics >= 11 { reg::GEN11_GFX_DISABLE_LEGACY_MODE } else { reg::GFX_RUN_LIST_ENABLE }),
        );
        m.write32(self.rcs(reg::RING_MI_MODE), intel_gt::masked_disable(reg::STOP_RING));
    }

    /// Allocates `pages` pages and maps them at global GTT address `ggtt`.
    fn map_at(&self, ggtt: u64, pages: usize) -> Option<Buf> {
        let mem = Dma::new(pages * 4096)?;
        for i in 0..pages as u64 {
            self.set_pte(ggtt / 4096 + i, intel_gt::ggtt_pte_shared(self.plat.graphics, mem.phys() + i * 4096));
        }
        Some(Buf { mem, ggtt: ggtt as u32 })
    }

    /// Makes the GPU see the global GTT entries written.
    fn flush_ggtt(&self) {
        let _ = self.pte(self.entries - 1);
        self.mmio.write32(reg::GFX_FLSH_CNTL, 1);
    }

    fn submit(&self, desc: u64) {
        let m = &self.mmio;
        if self.plat.graphics >= 11 {
            m.write32(self.rcs(reg::RING_EXECLIST_SQ_LO), desc as u32);
            m.write32(self.rcs(reg::RING_EXECLIST_SQ_HI), (desc >> 32) as u32);
            m.write32(self.rcs(reg::RING_EXECLIST_CONTROL), 1);
        } else {
            // Two elements, the second first; the second is empty.
            m.write32(self.rcs(reg::RING_ELSP), 0);
            m.write32(self.rcs(reg::RING_ELSP), 0);
            m.write32(self.rcs(reg::RING_ELSP), (desc >> 32) as u32);
            m.write32(self.rcs(reg::RING_ELSP), desc as u32);
        }
    }

    /// The engine's state, for the journal, when something went wrong.
    fn dump(&self) {
        let m = &self.mmio;
        justdrv::info!(
            "intelgpu render engine: head {:#x} tail {:#x} start {:#x} ctl {:#x} acthd {:#x} ipehr {:#x} instdone {:#x} mi_mode {:#x} mode {:#x} el_status {:#010x}:{:#010x} csb_ptr {:#x}",
            m.read32(self.rcs(reg::RING_HEAD)),
            m.read32(self.rcs(reg::RING_TAIL)),
            m.read32(self.rcs(reg::RING_START)),
            m.read32(self.rcs(reg::RING_CTL)),
            m.read32(self.rcs(reg::RING_ACTHD)),
            m.read32(self.rcs(reg::RING_IPEHR)),
            m.read32(self.rcs(reg::RING_INSTDONE)),
            m.read32(self.rcs(reg::RING_MI_MODE)),
            m.read32(self.rcs(reg::RING_MODE)),
            m.read32(self.rcs(reg::RING_EXECLIST_STATUS_HI)),
            m.read32(self.rcs(reg::RING_EXECLIST_STATUS_LO)),
            m.read32(self.rcs(reg::RING_CONTEXT_STATUS_PTR))
        );
    }
}
