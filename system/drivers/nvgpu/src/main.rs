//! The driver for NVIDIA graphics, Kepler to Blackwell.
//!
//! What it does today:
//!
//! * keeps the screen the firmware set up (like `fbgeneric`), under the
//!   card's real name;
//! * reads the chip (its family and code name from the PMC_BOOT registers)
//!   and checks it is awake (the engines out of reset, the PTIMER clock
//!   running).
//! * from Kepler to Ampere drives the display engine: finds the monitors and
//!   sets their modes (`heads.rs`).
//!
//! Running commands on the GPU needs NVIDIA's GSP firmware on Turing and
//! newer, and so do the monitors from Ada on. The work runs on its own
//! thread: a GPU that does not answer never holds up the start.

#![no_std]
#![no_main]

extern crate alloc;

mod heads;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::ffi::c_void;
use justdrv::{DeviceInfo, DisplayDesc, DisplayMode, Framebuffer, Mmio, Pci, Status, E_INVAL, E_NODEV, OK, RES_MEMORY};

justdrv::driver! {
    name: "nvgpu",
    version: "0.5.0",
    probe: probe,
}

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
    if (mode.width, mode.height) != (fb.width, fb.height) || !heads::firmware_stands() {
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
/// display's number with it.
fn take_screen(dev: &DeviceInfo, name: &str) -> Option<(u32, Framebuffer)> {
    let fb = justdrv::boot_framebuffer()?;
    let size = fb.pitch as u64 * fb.height as u64;
    let holds = dev.resources.iter().any(|r| r.kind == RES_MEMORY && fb.phys >= r.base && fb.phys + size <= r.base + r.size);
    if !holds {
        justdrv::info!("nvgpu: the screen is on another card (framebuffer at {:#x})", fb.phys);
        return None;
    }
    Some((register(dev.id, fb, name)?, fb))
}

struct Gpu {
    device: u32,
    name: String,
    chip: nv_gpu::regs::Chip,
    regs: (u64, u64),
    /// The processor's window on video memory.
    window: (u64, u64),
    screen: Option<(u32, Framebuffer)>,
}

fn probe(dev: &DeviceInfo) -> Status {
    let regs = dev.resources[0];
    if regs.kind != RES_MEMORY || regs.base == 0 || regs.size < (16 << 20) {
        justdrv::warn!("nvgpu stage 1 failed: no register BAR");
        return E_NODEV;
    }
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    let Some(mmio) = Mmio::map(regs.base, 0x1_0000) else {
        justdrv::warn!("nvgpu stage 1 failed: cannot map the registers");
        return E_NODEV;
    };
    let (boot0, boot42) = (mmio.read32(nv_gpu::PMC_BOOT_0), mmio.read32(nv_gpu::PMC_BOOT_42));
    let chip = nv_gpu::chipset(boot0, boot42);
    let fam = chip.and_then(|(c, _)| nv_gpu::family(c));
    let code = chip.and_then(|(c, _)| nv_gpu::chip_name(c)).unwrap_or("unknown chip");
    let name = match fam {
        Some(f) => format!("NVIDIA {} ({code})", f.cards),
        None => String::from("NVIDIA graphics"),
    };
    justdrv::info!(
        "nvgpu stage 1: {:04x}:{:04x}, BOOT_0 {boot0:#010x}, BOOT_42 {boot42:#010x}: {} {code}, chipset {:#x} rev {:#x}",
        dev.vendor,
        dev.device,
        fam.map(|f| f.name).unwrap_or("unknown family"),
        chip.map(|c| c.0).unwrap_or(0),
        chip.map(|c| c.1).unwrap_or(0)
    );
    let screen = take_screen(dev, &name);
    justdrv::info!("nvgpu stage 2: screen {}", if screen.is_some() { "kept under the card's name" } else { "not on this card" });
    if fam.is_none() {
        // Older than Kepler, or newer than this driver: the screen is enough.
        return if screen.is_some() { OK } else { E_NODEV };
    }
    let window = dev.resources.get(1).filter(|r| r.kind == RES_MEMORY).map_or((0, 0), |r| (r.base, r.size));
    let chip = nv_gpu::regs::Chip(chip.map_or(0, |c| c.0 as u16));
    let gpu = Box::leak(Box::new(Gpu { device: dev.id, name, chip, regs: (regs.base, regs.size), window, screen }));
    justdrv::spawn("nvgpu", worker, gpu as *mut Gpu as *mut c_void);
    OK
}

unsafe extern "C" fn worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Gpu.
    let gpu = unsafe { &*(ctx as *const Gpu) };
    if let Err(e) = gpu.check() {
        justdrv::warn!("nvgpu {e}");
    }
}

impl Gpu {
    fn check(&self) -> Result<(), String> {
        let mmio = Mmio::map(self.regs.0, 0x1_0000).ok_or("stage 3 failed: cannot map the registers")?;
        let enable = mmio.read32(nv_gpu::PMC_ENABLE);
        let time = || (mmio.read32(nv_gpu::PTIMER_TIME_1) as u64) << 32 | mmio.read32(nv_gpu::PTIMER_TIME_0) as u64;
        let t0 = time();
        justdrv::sleep_ms(10);
        let t1 = time();
        if t1 <= t0 {
            return Err(format!("stage 3 failed: PTIMER is not running ({t0:#x}, then {t1:#x}); engines {enable:#x}"));
        }
        justdrv::info!(
            "nvgpu stage 3: awake: engines {enable:#010x}, PTIMER advanced {} us in 10 ms, video memory window {} MiB",
            (t1 - t0) / 1000,
            self.window.1 >> 20
        );
        if !self.chip.display() {
            justdrv::info!("nvgpu stage 4: this chip keeps the firmware's screen; its monitors cannot be driven yet");
            return Ok(());
        }
        heads::start(self).map_err(|e| format!("stage 4 failed: {e}; the firmware's screen stays"))
    }
}
