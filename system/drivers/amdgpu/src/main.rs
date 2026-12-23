//! The driver for AMD Radeon RX 6000 graphics (RDNA2: Navi 21, 22, 23, 24),
//! RX 5000 (RDNA1: Navi 10, 12, 14), RX 7000 (RDNA3), RX Vega and Radeon VII,
//! and those inside the Ryzen 2000 to 9000 and AI 9 (Strix Point).
//!
//! What it does today:
//!
//! * keeps the screen the firmware set up (like `fbgeneric`), under the
//!   card's real name;
//! * reads the chip: video memory, where the GPU sees it, and the IP
//!   discovery table that gives every block's version and register base;
//! * shows the desktop on the monitors in the size and layout asked for
//!   (display engines DCE 12 and DCN 1.0 to 3.2, so also Vega, RDNA1 and RDNA3 cards and Ryzen
//!   graphics; from 3.1 on the PSP first loads the firmware of the display
//!   microcontroller). See `heads.rs`;
//! * starts the platform security processor (PSP) if the firmware left it
//!   asleep, opens its command ring and hands it the trusted memory region
//!   and the firmware of the power manager (SMU), the SDMA engine, the
//!   command processor and the RLC, which then starts the graphics engine;
//! * makes SDMA engine 0 run commands from a ring in video memory, and
//!   checks it wrote what the commands said;
//! * starts the graphics engine and its ring, checks a command buffer runs
//!   in an address space of its own, and offers the engine to programs
//!   through the kernel's amdgpu interface (Mesa's radv and radeonsi). See
//!   `engine.rs`.
//!
//! None of this has run on a real card yet. Every step writes `amdgpu stage N` in the
//! journal, so a run on a real computer (`log save` writes the journal to a
//! USB stick) says how far it got. The work runs on its own thread: a GPU
//! that does not answer never holds up the start.

#![no_std]
#![no_main]

extern crate alloc;

mod engine;
mod heads;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use amd_gpu::atom::Atom;
use amd_gpu::dmub::{Dmub, Firmware as DmubFirmware, Ram};
use amd_gpu::{gfx, hwid, reg, Chip};
use core::cell::Cell;
use core::ffi::c_void;
use justdrv::{DeviceInfo, DisplayDesc, DisplayMode, Framebuffer, Mmio, Pci, Status, E_INVAL, E_NODEV, OK, RES_MEMORY};

justdrv::driver! {
    name: "amdgpu",
    version: "0.17.0",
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
    let vram = dev.resources[0];
    if vram.kind != RES_MEMORY || fb.phys < vram.base || fb.phys + size > vram.base + vram.size {
        justdrv::info!("amdgpu: the screen is on another card (framebuffer at {:#x})", fb.phys);
        return None;
    }
    Some((register(dev.id, fb, name)?, fb))
}

/// What the display engine needs to know of a card.
struct Card {
    device: u32,
    /// Bus, slot and function, as in [`DeviceInfo`].
    location: u32,
    name: String,
    vram: (u64, u64),
    regs: (u64, u64),
    screen: Option<(u32, Framebuffer)>,
    /// Set once the PSP has its region of memory, which it takes only once.
    psp: Cell<Option<Trusted>>,
}

/// What the PSP was given before the graphics engine's turn.
#[derive(Clone, Copy)]
struct Trusted {
    /// The [`AREA`] its ring is in.
    control: u64,
    /// Where its own region ends.
    end: u64,
    /// The last fence it wrote.
    fence: u32,
}

impl Card {
    /// The first MiB of video memory the firmware's screen does not use.
    fn free(&self) -> u64 {
        let end = |(_, f): &(u32, Framebuffer)| f.phys - self.vram.0 + f.pitch as u64 * f.height as u64;
        self.screen.as_ref().map_or(0, end).max(32 << 20).next_multiple_of(1 << 20)
    }

    /// Starts the display engine, whose `version` and whose memory hub's are
    /// given; returns where the memory it leaves free starts.
    fn monitors(&self, r: &Regs, mem: u64, version: (u8, u8, u8), hub: (u8, u8, u8)) -> Result<u64, String> {
        let memory = if hub.0 == 8 {
            let v = r.rd(amd_gpu::OLDER_FB_LOCATION);
            let (start, end) = amd_gpu::fb_range(v & 0xffff, v >> 16);
            amd_gpu::dcn::Memory { start, end, offset: (r.rd(amd_gpu::OLDER_FB_OFFSET) as u64) << 22 }
        } else {
            let (seg, base, top, offset) = amd_gpu::memory_place(hub).ok_or_else(|| format!("memory hub {hub:?} is not one this driver knows"))?;
            let get = |reg| r.r(hwid::MMHUB, seg, reg);
            let (start, end) = amd_gpu::fb_range(get(base), get(top));
            amd_gpu::dcn::Memory { start, end, offset: amd_gpu::fb_range(get(offset), 0).0 }
        };
        let (start, end) = (memory.start, memory.end);
        let mut at = self.free();
        let control = at;
        let engine = amd_gpu::display_firmware(version);
        if engine.is_some() {
            at += AREA;
        }
        let size: u64 = if self.vram.1 > 256 << 20 { 96 << 20 } else { 64 << 20 };
        // The end of video memory is the firmware's.
        if end <= start || at + size > self.vram.1.min(mem.saturating_sub(16 << 20)) {
            return Err(format!("no room for a picture ({} MiB of memory, {} MiB seen)", mem >> 20, self.vram.1 >> 20));
        }
        let dmub = match engine {
            Some(file) => {
                // Another mapping of the registers, for the shared memory's
                // cache flushes.
                let mmio = Mmio::map(self.regs.0, self.regs.1 as usize).ok_or("cannot map the registers")?;
                let mut r = Regs { mmio, size: self.regs.1 as usize, ips: r.ips.clone(), flush: None, read_cache: false, chip: None };
                r.place_flush()?;
                let tmr = (at + size, mem.saturating_sub(16 << 20));
                Some(self.display_controller(r, file, hub, &memory, control, tmr)?)
            }
            None => None,
        };
        let place = heads::Place {
            device: self.device,
            location: self.location,
            version,
            registers: self.regs,
            window: self.vram.0,
            memory,
            area: (at, size),
            screen: self.screen,
            dmub,
        };
        heads::start(r, place, || register(self.device, Framebuffer::default(), &self.name))?;
        Ok(at + size)
    }

    /// Hands the display microcontroller's firmware to the PSP, which alone
    /// may load it. `control` is where this driver's [`AREA`] is, `room` the
    /// memory the PSP's own region may take.
    fn display_controller(
        &self,
        r: Regs,
        file: &str,
        hub: (u8, u8, u8),
        memory: &amd_gpu::dcn::Memory,
        control: u64,
        room: (u64, u64),
    ) -> Result<Dmub, String> {
        // Everything that can be missing comes before the first write.
        let load = |name: &str| justdrv::firmware(&format!("amdgpu/{name}.bin")).ok_or_else(|| format!("no firmware amdgpu/{name}.bin"));
        let mp0 = amd_gpu::find_ip(&r.ips, hwid::MP0).map(|i| i.version).unwrap_or_default();
        let (seg, psp_file, whole) = amd_gpu::security_firmware(mp0).ok_or_else(|| format!("security processor {mp0:?} is not one this driver knows"))?;
        let (psp_fw, engine_fw) = (load(psp_file)?, load(file)?);
        let bad = |name: &str| format!("bad firmware amdgpu/{name}.bin");
        let engine = DmubFirmware::parse(&engine_fw).ok_or_else(|| bad(file))?;
        let sos = if whole { Some(amd_gpu::sos_parts(&psp_fw).ok_or_else(|| bad(psp_file))?) } else { None };
        let toc = sos.as_ref().map_or_else(|| amd_gpu::payload(&psp_fw), |s| s.toc).ok_or_else(|| bad(psp_file))?;
        if engine.image.len() as u64 > SHARED - TMR {
            return Err(bad(file));
        }
        let (hub_seg, _, top, offset) = amd_gpu::memory_place(hub).ok_or("unknown memory hub")?;
        let vm = Vram {
            mmio: Mmio::map(self.vram.0 + control, AREA as usize).ok_or("cannot map video memory")?,
            off: control,
            mc_base: memory.start,
            pa_base: memory.offset,
        };
        vm.zero(0, TMR);
        aperture(&r, "MM", (hwid::MMHUB, hub_seg), hub_registers(top, offset), (memory.start, memory.end), vm.pa(SCRATCH));
        if let Some(sos) = &sos {
            psp_boot(&r, &vm, seg, sos)?;
        }
        // The power manager's firmware must come before the region.
        let power = power_file(mp0, true).and_then(|name| load(name).inspect_err(|e| justdrv::warn!("amdgpu display: {e}")).ok());
        let power = power.as_deref().and_then(amd_gpu::payload);
        let mut psp = Psp::open(&r, &vm, seg)?;
        let end = psp.region(toc, power, room)?;
        self.psp.set(Some(Trusted { control, end, fence: psp.fence }));
        // The region is elsewhere here, so its place in the area is free.
        vm.put(TMR, &engine.image);
        let loaded = psp.submit("DMUB", &amd_gpu::cmd_load_ip_fw(vm.mc(TMR), engine.image.len() as u32, amd_gpu::fw::DMUB));
        self.psp.set(Some(Trusted { control, end, fence: psp.fence }));
        loaded?;
        justdrv::info!("amdgpu stage 7: PSP loaded the display microcontroller's firmware ({} KiB)", engine.image.len() >> 10);
        // Yellow Carp B0 wires two of its transmitters elsewhere.
        let muxed = Pci(self.device).read16(2) == 0x1681;
        let address = vm.mc(SHARED);
        Ok(Dmub::new(Box::new(Shared { r, vm }), address, &engine, muxed))
    }
}

/// The memory the display microcontroller shares with the driver.
struct Shared {
    r: Regs,
    vm: Vram,
}

impl Ram for Shared {
    fn put(&mut self, at: u64, bytes: &[u8]) {
        self.vm.put(SHARED + at, bytes);
    }
    fn zero(&mut self, at: u64, len: u64) {
        self.vm.zero(SHARED + at, len);
    }
    fn get32(&mut self, at: u64) -> u32 {
        self.vm.get32(SHARED + at)
    }
    fn flush(&mut self) {
        // Reading back pushes the writes out of the bus first.
        let _ = self.vm.get32(SHARED);
        self.r.hdp_flush();
    }
}

// ----------------------------------------------------------------------------
// The chip

struct Gpu {
    card: Card,
    /// PCI device and revision.
    ids: (u32, u32),
    chip: Chip,
}

/// Another generation, of which only the display engine is driven.
struct Other {
    card: Card,
    ips: Vec<amd_gpu::Ip>,
    mem: u64,
}

unsafe extern "C" fn other_worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Other.
    let o = unsafe { &*(ctx as *const Other) };
    let Some(mmio) = Mmio::map(o.card.regs.0, o.card.regs.1 as usize) else { return };
    let r = Regs { mmio, size: o.card.regs.1 as usize, ips: o.ips.clone(), flush: None, read_cache: false, chip: None };
    let version = |hw| amd_gpu::find_ip(&r.ips, hw).map(|i| i.version).unwrap_or_default();
    if let Err(e) = o.card.monitors(&r, o.mem, version(hwid::DMU), version(hwid::MMHUB)) {
        justdrv::warn!("amdgpu display: {e}");
    }
}

/// Other AMD graphics (older GCN, RDNA4): the generation from the discovery
/// table, and the screen.
fn probe_other(dev: &DeviceInfo) -> Status {
    let older = amd_gpu::older(dev.device);
    // The first GCN cards have their registers in BAR 2.
    let first = older.as_ref().and_then(|l| amd_gpu::find_ip(l, hwid::GC)).is_some_and(|i| i.version.0 == 6);
    let regs = dev.resources[if first { 2 } else { 5 }];
    let mut family = None;
    let mut found = None;
    if regs.kind == RES_MEMORY && regs.size >= (256 << 10) {
        if let Some(mmio) = Mmio::map(regs.base, regs.size as usize) {
            let r = Regs { mmio, size: regs.size as usize, ips: Vec::new(), flush: None, read_cache: false, chip: None };
            let mem_mb = r.rd(if older.is_some() { amd_gpu::OLDER_MEMSIZE } else { reg::RCC_CONFIG_MEMSIZE });
            if mem_mb != 0 && mem_mb != u32::MAX && (mem_mb as u64) << 20 > amd_gpu::DISCOVERY_OFFSET {
                let mut ips = older.or_else(|| amd_gpu::raven(dev.device, r.rd(amd_gpu::RAVEN_STRAP))).or_else(|| amd_gpu::vega(dev.device));
                if ips.is_none() {
                    let mut bin = alloc::vec![0u8; amd_gpu::DISCOVERY_SIZE];
                    r.vram_read(((mem_mb as u64) << 20) - amd_gpu::DISCOVERY_OFFSET, &mut bin);
                    ips = amd_gpu::parse_discovery(&bin).ok();
                }
                if let Some(ips) = ips {
                    family = amd_gpu::find_ip(&ips, hwid::GC).map(|i| i.version);
                    found = Some((ips, (mem_mb as u64) << 20));
                }
            }
        }
    }
    if let Some(chip) = family.and_then(amd_gpu::chip_of).map(|c| c.refine(dev.device as u32)) {
        return probe_rdna(dev, chip);
    }
    let gen = family.and_then(|v| amd_gpu::gc_family(v.0, v.1));
    let name = match gen {
        Some(g) => format!("AMD Radeon {g}"),
        None => String::from("AMD Radeon graphics"),
    };
    let screen = take_screen(dev, &name);
    let shown = screen.is_some();
    match family {
        Some((a, b, c)) => justdrv::info!(
            "amdgpu stage 1: {:04x}:{:04x}, GC {a}.{b}.{c}, {}: screen {}; only Vega and RDNA1 to RDNA3 draw for now",
            dev.vendor,
            dev.device,
            gen.unwrap_or("unknown generation"),
            if shown { "kept" } else { "not on this card" }
        ),
        None => justdrv::info!(
            "amdgpu stage 1: {:04x}:{:04x}, no discovery table (older than the HD 7700): screen {}",
            dev.vendor,
            dev.device,
            if shown { "kept" } else { "not on this card" }
        ),
    }
    let vram = dev.resources[0];
    let engine = found.filter(|(ips, _)| amd_gpu::find_ip(ips, hwid::DMU).is_some_and(|i| amd_gpu::display_engine(i.version).is_some()));
    if let (Some((ips, mem)), RES_MEMORY) = (engine, vram.kind) {
        Pci(dev.id).enable(false, true, true);
        let card = Card { device: dev.id, location: dev.location, name, vram: (vram.base, vram.size), regs: (regs.base, regs.size), screen, psp: Cell::new(None) };
        let other = Box::leak(Box::new(Other { card, ips, mem }));
        justdrv::spawn("amdgpu", other_worker, other as *mut Other as *mut c_void);
        return OK;
    }
    if shown {
        OK
    } else {
        E_NODEV
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    let Some(chip) = amd_gpu::chip(dev.device) else {
        return probe_other(dev);
    };
    probe_rdna(dev, chip)
}

fn probe_rdna(dev: &DeviceInfo, chip: Chip) -> Status {
    // BAR 0: video memory; BAR 2: doorbells; BAR 5: registers.
    let (vram, regs) = (dev.resources[0], dev.resources[5]);
    if vram.kind != RES_MEMORY || vram.size < (64 << 20) || regs.kind != RES_MEMORY || regs.size < (256 << 10) {
        justdrv::warn!("amdgpu stage 1 failed: no video memory or register BAR");
        return E_NODEV;
    }
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    let revision = pci.read8(0x08);
    let name = format!("AMD {} ({})", chip.cards(), chip.navi());
    justdrv::info!(
        "amdgpu stage 1: {:04x}:{:04x} rev {:#x}, {} {}, video memory window {} MiB, registers {} KiB",
        dev.vendor,
        dev.device,
        revision,
        chip.navi(),
        chip.cards(),
        vram.size >> 20,
        regs.size >> 10
    );
    let screen = take_screen(dev, &name);
    let gpu = Box::leak(Box::new(Gpu {
        card: Card { device: dev.id, location: dev.location, name, vram: (vram.base, vram.size), regs: (regs.base, regs.size), screen, psp: Cell::new(None) },
        ids: (dev.device as u32, revision as u32),
        chip,
    }));
    justdrv::spawn("amdgpu", worker, gpu as *mut Gpu as *mut c_void);
    OK
}

unsafe extern "C" fn worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Gpu.
    let gpu = unsafe { &*(ctx as *const Gpu) };
    match gpu.bring_up() {
        Ok(()) => {}
        Err(e) => justdrv::warn!("amdgpu {e}"),
    }
}

/// The register window, with each IP block's segment bases.
struct Regs {
    mmio: Mmio,
    size: usize,
    ips: Vec<amd_gpu::Ip>,
    /// The register that flushes the HDP's write cache on the chips after
    /// RDNA2, which have no read cache to drop.
    flush: Option<u32>,
    /// Whether there is one all the same.
    read_cache: bool,
    /// The chip whose graphics engine is driven: some have registers at other
    /// places.
    chip: Option<Chip>,
}

impl Regs {
    /// Finds the flush register of a chip after RDNA2, or gives it a place as
    /// Linux does: in the page before the first 512 KiB end.
    fn place_flush(&mut self) -> Result<(), String> {
        let place = amd_gpu::find_ip(&self.ips, hwid::NBIF).and_then(|ip| {
            let (seg, off) = amd_gpu::flush_place(ip.version);
            Some(ip.bases.get(seg)? + off)
        });
        let place = place.filter(|p| *p as usize * 4 + 4 <= self.size).ok_or("the cache flush register's place is unknown")?;
        let mut at = self.rd(place);
        if at == 0 {
            at = 0x7_f000;
            self.wr(place, at);
        }
        if at as usize + 4 > self.size {
            return Err(format!("the cache flush register is out of reach ({at:#x})"));
        }
        self.flush = Some(at / 4);
        self.read_cache = amd_gpu::find_ip(&self.ips, hwid::HDP).is_some_and(|i| amd_gpu::hdp_read_cache(i.version));
        Ok(())
    }

    /// Where the graphics engine has a register.
    fn place(&self, reg: amd_gpu::gc103::Reg) -> amd_gpu::gc103::Reg {
        self.chip.map_or(reg, |c| c.place(reg))
    }

    /// The graphics engine is GC 10.1.
    fn first(&self) -> bool {
        self.chip.is_some_and(Chip::first)
    }

    /// The graphics engine is GC 11.
    fn third(&self) -> bool {
        self.chip.is_some_and(Chip::third)
    }

    /// The graphics engine is GC 9.
    fn ninth(&self) -> bool {
        self.chip.is_some_and(Chip::ninth)
    }

    /// The block the registers of the first SDMA engine count from.
    fn sdma(&self) -> u16 {
        if self.ninth() {
            hwid::SDMA0
        } else {
            hwid::GC
        }
    }

    fn rd(&self, dw: u32) -> u32 {
        let off = dw as usize * 4;
        if off + 4 > self.size {
            return u32::MAX;
        }
        self.mmio.read32(off)
    }

    fn wr(&self, dw: u32, v: u32) {
        let off = dw as usize * 4;
        if off + 4 <= self.size {
            self.mmio.write32(off, v);
        }
    }

    fn base(&self, hw: u16, seg: usize) -> u32 {
        amd_gpu::find_ip(&self.ips, hw)
            .and_then(|ip| ip.bases.get(seg).copied())
            .or_else(|| amd_gpu::default_base(hw, seg))
            .unwrap_or(0)
    }

    fn r(&self, hw: u16, seg: usize, off: u32) -> u32 {
        self.rd(self.base(hw, seg) + off)
    }

    fn w(&self, hw: u16, seg: usize, off: u32, v: u32) {
        self.wr(self.base(hw, seg) + off, v)
    }

    /// Reads video memory through the MM_INDEX / MM_DATA window, which
    /// reaches all of it, not only what BAR 0 shows.
    fn vram_read(&self, pos: u64, out: &mut [u8]) {
        for (i, chunk) in out.chunks_mut(4).enumerate() {
            let p = pos + i as u64 * 4;
            self.wr(reg::MM_INDEX, p as u32 | 0x8000_0000);
            self.wr(reg::MM_INDEX_HI, (p >> 31) as u32);
            let v = self.rd(reg::MM_DATA).to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }

    /// Writes what the CPU put in video memory out of the HDP's write cache.
    fn hdp_flush(&self) {
        if let Some(at) = self.flush {
            self.wr(at, 0);
            let _ = self.rd(reg::RCC_CONFIG_MEMSIZE);
            return;
        }
        self.w(hwid::NBIF, 2, reg::HDP_MEM_COHERENCY_FLUSH_CNTL, 0);
        let _ = self.r(hwid::NBIF, 2, reg::HDP_MEM_COHERENCY_FLUSH_CNTL);
    }

    /// Drops what the HDP read cache holds, so the CPU sees what the GPU wrote.
    fn hdp_invalidate(&self) {
        if self.flush.is_some() && !self.read_cache {
            return;
        }
        self.w(hwid::HDP, 0, reg::HDP_READ_CACHE_INVALIDATE, 1);
        let _ = self.r(hwid::HDP, 0, reg::HDP_READ_CACHE_INVALIDATE);
    }

    fn wait(&self, hw: u16, seg: usize, off: u32, ms: u64, ok: impl Fn(u32) -> bool) -> Result<u32, u32> {
        let mut last = 0;
        if justdrv::wait_until(ms, || {
            last = self.r(hw, seg, off);
            ok(last)
        }) {
            Ok(last)
        } else {
            Err(last)
        }
    }
}

/// The driver's part of video memory, seen through BAR 0.
struct Vram {
    mmio: Mmio,
    /// Offset of the area in video memory.
    off: u64,
    /// Where the GPU sees video memory offset 0.
    mc_base: u64,
    /// The FB offset the hubs add to reach the physical memory.
    pa_base: u64,
}

impl Vram {
    fn mc(&self, at: u64) -> u64 {
        self.mc_base + self.off + at
    }

    fn pa(&self, at: u64) -> u64 {
        self.pa_base + self.off + at
    }

    fn put(&self, at: u64, data: &[u8]) {
        for (i, c) in data.chunks(4).enumerate() {
            let mut w = [0u8; 4];
            w[..c.len()].copy_from_slice(c);
            self.mmio.write32(at as usize + i * 4, u32::from_le_bytes(w));
        }
    }

    fn put32s(&self, at: u64, data: &[u32]) {
        for (i, v) in data.iter().enumerate() {
            self.mmio.write32(at as usize + i * 4, *v);
        }
    }

    fn zero(&self, at: u64, len: u64) {
        for i in (0..len).step_by(4) {
            self.mmio.write32((at + i) as usize, 0);
        }
    }

    fn get32(&self, at: u64) -> u32 {
        self.mmio.read32(at as usize)
    }
}

// The layout of the driver's area.
const PRI: u64 = 0; // 1 MiB: the PSP bootloader's buffer
const RING: u64 = 1 << 20; // the PSP's kernel-mode ring
const FENCE: u64 = RING + 0x1000;
const CMD: u64 = RING + 0x2000;
const SDMA_RING: u64 = RING + 0x3000;
const SDMA_WB: u64 = RING + 0x4000; // read pointer, write pointer, target
const SCRATCH: u64 = RING + 0x5000; // the hubs' default page
const TMR: u64 = 2 << 20; // 4 MiB, 1 MiB aligned
const IMAGES: u64 = TMR + amd_gpu::TMR_SIZE as u64;
const AREA: u64 = 16 << 20;
/// Where `Dmub`'s memory is, in the area of a card that has one.
const SHARED: u64 = 8 << 20;
const _: () = assert!(SHARED + amd_gpu::dmub::MEMORY <= AREA);

struct Firmware {
    /// The PSP's own, or only its table of contents inside a processor.
    psp: Vec<u8>,
    smc: Option<Vec<u8>>,
    sdma: Vec<u8>,
    sdma1: Option<Vec<u8>>,
    ce: Vec<u8>,
    pfp: Vec<u8>,
    me: Vec<u8>,
    mec: Vec<u8>,
    mec2: Option<Vec<u8>>,
    rlc: Vec<u8>,
    /// What only GC 11 has: the scheduler, the one of the kernel's queues and
    /// the IMU.
    third: Option<[Vec<u8>; 3]>,
}

/// The power manager's firmware file of an RX 7000: the one the PSP must have
/// before its region (`before`), or the one that comes with the others.
fn power_file(mp0: (u8, u8, u8), before: bool) -> Option<&'static str> {
    amd_gpu::power_firmware(mp0).filter(|p| p.1 == before).map(|p| p.0)
}

/// `smu`: the version of the power manager's firmware, where it is known.
fn load_fw(chip: Chip, (device, revision): (u32, u32), mp0: (u8, u8, u8), smu: u32) -> Result<Firmware, String> {
    let get = |part: &str| justdrv::firmware(&format!("amdgpu/{}_{}.bin", chip.fw_name(), part));
    let file = |name: &str| justdrv::firmware(&format!("amdgpu/{name}.bin")).ok_or_else(|| format!("stage 4 failed: no firmware amdgpu/{name}.bin"));
    let need = |part: &str| file(&format!("{}_{part}", chip.fw_name()));
    let cp = |part: &str| file(&format!("{}_{part}{}", chip.fw_name(), chip.cp_suffix(device, revision)));
    let third = chip.third();
    let psp = if chip.inside() && chip.ninth() {
        // It runs, and has all it needs.
        Vec::new()
    } else if chip.inside() || third {
        let (_, name, _) = amd_gpu::security_firmware(mp0).ok_or_else(|| format!("stage 4 failed: security processor {mp0:?} is not one this driver knows"))?;
        file(name)?
    } else {
        need("sos")?
    };
    Ok(Firmware {
        psp,
        smc: match power_file(mp0, false) {
            Some(name) => Some(file(name)?),
            None if device == 0x687f && matches!(revision, 0xc0 | 0xc1 | 0xc3) => get("acg_smc"),
            None => get("smc"),
        },
        sdma: file(chip.sdma_fw())?,
        sdma1: if chip.first() || chip.ninth() && !chip.inside() { Some(need("sdma1")?) } else { None },
        ce: if third { Vec::new() } else { cp("ce")? },
        pfp: cp("pfp")?,
        me: cp("me")?,
        mec: cp("mec")?,
        mec2: get("mec2"),
        // One revision of the RX 7900 has its own, and some Ryzen.
        rlc: need(chip.rlc_suffix(revision, smu))?,
        third: if third { Some([need("mes_2")?, need("mes1")?, need("imu")?]) } else { None },
    })
}

impl Gpu {
    fn bring_up(&self) -> Result<(), String> {
        // Stage 2: the registers and video memory.
        let mmio = Mmio::map(self.card.regs.0, self.card.regs.1 as usize).ok_or("stage 2 failed: cannot map the registers")?;
        let mut r = Regs { mmio, size: self.card.regs.1 as usize, ips: Vec::new(), flush: None, read_cache: false, chip: Some(self.chip) };
        let mem_mb = r.rd(reg::RCC_CONFIG_MEMSIZE);
        if mem_mb == u32::MAX || mem_mb == 0 {
            return Err(format!("stage 2 failed: memory size reads {mem_mb:#x}"));
        }
        justdrv::info!("amdgpu stage 2: {} MiB of video memory, {} MiB seen through BAR 0", mem_mb, self.card.vram.1 >> 20);

        // Stage 3: the IP discovery table.
        let mut bin = alloc::vec![0u8; amd_gpu::DISCOVERY_SIZE];
        r.vram_read(((mem_mb as u64) << 20) - amd_gpu::DISCOVERY_OFFSET, &mut bin);
        // Vega and the first Ryzen have none.
        let known = if self.chip.ninth() {
            let device = self.ids.0 as u16;
            amd_gpu::raven(device, r.rd(amd_gpu::RAVEN_STRAP)).or_else(|| amd_gpu::vega(device))
        } else {
            None
        };
        match known.map_or_else(|| amd_gpu::parse_discovery(&bin), Ok) {
            Ok(ips) => {
                let v = |hw| amd_gpu::find_ip(&ips, hw).map(|i| i.version).unwrap_or_default();
                let (gc, mp0, mmhub, sdma) = (v(hwid::GC), v(hwid::MP0), v(hwid::MMHUB), v(hwid::SDMA0));
                justdrv::info!(
                    "amdgpu stage 3: {} IP blocks; GC {}.{}.{}, PSP (MP0) {}.{}.{}, MMHUB {}.{}.{}, SDMA {}.{}.{}",
                    ips.len(),
                    gc.0,
                    gc.1,
                    gc.2,
                    mp0.0,
                    mp0.1,
                    mp0.2,
                    mmhub.0,
                    mmhub.1,
                    mmhub.2,
                    sdma.0,
                    sdma.1,
                    sdma.2
                );
                let own = match self.chip {
                    c if c.first() => (10, 1),
                    Chip::Strix => (11, 5),
                    c if c.third() => (11, 0),
                    c if c.ninth() => (9, gc.1),
                    _ => (10, 3),
                };
                if gc.0 != 0 && (gc.0, gc.1) != own {
                    return Err(format!("stage 3 failed: GC {}.{} is not {}'s", gc.0, gc.1, self.chip.navi()));
                }
                r.ips = ips;
            }
            Err(e) if self.chip.inside() || self.chip.third() || self.chip.ninth() => {
                return Err(format!("stage 3 failed: discovery table unreadable ({e})"))
            }
            Err(e) => justdrv::warn!("amdgpu stage 3: discovery table unreadable ({e}), using the usual register bases"),
        }
        // The monitors, which need no firmware files.
        let (mut engine, mut hub) = self.chip.display_versions();
        for (v, hw) in [(&mut engine, hwid::DMU), (&mut hub, hwid::MMHUB)] {
            if let Some(ip) = amd_gpu::find_ip(&r.ips, hw) {
                *v = ip.version;
            }
        }
        let place = amd_gpu::memory_place(hub).ok_or_else(|| format!("stage 3 failed: memory hub {hub:?} is not one this driver knows"))?;
        let get = |reg| r.r(hwid::MMHUB, place.0, reg);
        let (fb_start, fb_end) = amd_gpu::fb_range(get(place.1), get(place.2));
        let fb_offset = ((get(place.3) & 0xff_ffff) as u64) << 24;
        justdrv::info!("amdgpu stage 3: the GPU sees video memory at {fb_start:#x}..{fb_end:#x}");
        let start = self.card.monitors(&r, (mem_mb as u64) << 20, engine, hub).unwrap_or_else(|e| {
            justdrv::warn!("amdgpu display: {e}");
            self.card.free()
        });
        // What the display already gave the PSP stays.
        let trusted = self.card.psp.get();
        let start = trusted.map_or(start, |t| start.max(t.end));
        let third = self.chip.third();
        let ninth = self.chip.ninth();
        if self.chip.inside() && !ninth || third {
            r.place_flush().map_err(|e| format!("stage 3 failed: {e}"))?;
        }

        // Stage 4: firmware.
        let mp0 = amd_gpu::find_ip(&r.ips, hwid::MP0).map(|i| i.version).unwrap_or_default();
        let smu = if ninth && self.chip.inside() { self.wake(&r) } else { 0 };
        let mut fw = load_fw(self.chip, self.ids, mp0, smu)?;
        if matches!(self.chip, Chip::Vega10 | Chip::Vega12) && smc_runs(&r) {
            fw.smc = None;
        }
        let sos = if self.chip.inside() { None } else { Some(amd_gpu::sos_parts(&fw.psp).ok_or("stage 4 failed: bad PSP firmware")?) };
        let toc = match &sos {
            None if ninth => None,
            None => Some(amd_gpu::payload(&fw.psp)),
            Some(sos) => (self.chip.first() || third).then_some(sos.toc),
        };
        let toc = match toc {
            Some(toc) => Some(toc.ok_or("stage 4 failed: bad PSP table of contents")?),
            None => None,
        };
        let power = match power_file(mp0, true) {
            Some(name) => {
                justdrv::firmware(&format!("amdgpu/{name}.bin")).ok_or_else(|| format!("stage 4 failed: no firmware amdgpu/{name}.bin"))?
            }
            None => Vec::new(),
        };
        let plan = match &fw.third {
            Some([mes, kiq, imu]) => amd_gpu::load_plan11(&amd_gpu::Files11 {
                smc: fw.smc.as_deref(),
                sdma: &fw.sdma,
                pfp: &fw.pfp,
                me: &fw.me,
                mec: &fw.mec,
                mes,
                kiq,
                imu,
                rlc: &fw.rlc,
            }),
            None => (if ninth { amd_gpu::load_plan9 } else { amd_gpu::load_plan })(&amd_gpu::Files {
                smc: fw.smc.as_deref(),
                sdma: &fw.sdma,
                sdma1: fw.sdma1.as_deref(),
                ce: &fw.ce,
                pfp: &fw.pfp,
                me: &fw.me,
                mec: &fw.mec,
                // Where there is no second file they are the same, but the Ryzen
                // 4000 and 5000 have no second one.
                mec2: fw.mec2.as_deref().or((self.chip.inside() && !ninth || self.chip.first()).then_some(&fw.mec)),
                rlc: &fw.rlc,
            }),
        };
        let plan = plan.map_err(|e| format!("stage 4 failed: {e}"))?;
        let total: usize = plan.iter().map(|l| l.data.len().next_multiple_of(4096)).sum();
        justdrv::info!(
            "amdgpu stage 4: firmware for {}: PSP {} KiB, {} images, {} KiB",
            self.chip.fw_name(),
            fw.psp.len() >> 10,
            plan.len(),
            total >> 10
        );

        // The driver's area: above the screen.
        if start + AREA > self.card.vram.1 || IMAGES + total as u64 > AREA {
            return Err(format!("stage 4 failed: no room in the BAR 0 window ({} MiB)", self.card.vram.1 >> 20));
        }
        let vm = Vram {
            mmio: Mmio::map(self.card.vram.0 + start, AREA as usize).ok_or("stage 4 failed: cannot map video memory")?,
            off: start,
            mc_base: fb_start,
            pa_base: fb_offset,
        };
        vm.zero(0, IMAGES);

        // Stage 5: the hubs see video memory through the system aperture.
        // The graphics one of GC 11 may still be off.
        self.hubs(&r, &vm, place, (fb_start, fb_end), [!third, true]);
        if ninth {
            let misc = r.r(hwid::HDP, 0, reg::HDP4_MISC_CNTL);
            r.w(hwid::HDP, 0, reg::HDP4_MISC_CNTL, misc | 1);
            r.w(hwid::HDP, 0, reg::HDP4_NONSURFACE_BASE, (fb_start >> 8) as u32);
            r.w(hwid::HDP, 0, reg::HDP4_NONSURFACE_BASE_HI, (fb_start >> 40) as u32);
        }

        // Stage 6: the PSP's own firmware.
        let seg = amd_gpu::security_firmware(mp0).map_or(0, |s| s.0);
        if let Some(sos) = &sos {
            psp_boot(&r, &vm, seg, sos)?;
        }

        // Stage 7: the ring, the trusted memory region and the firmware.
        // The PSP's region, where it is not in the area.
        let mut used = start + AREA;
        let ring = match trusted {
            Some(t) => Some(Vram {
                mmio: Mmio::map(self.card.vram.0 + t.control, AREA as usize).ok_or("stage 7 failed: cannot map video memory")?,
                off: t.control,
                mc_base: fb_start,
                pa_base: fb_offset,
            }),
            None => None,
        };
        let mut psp = match (&ring, trusted) {
            (Some(ring), Some(t)) => Psp { r: &r, vm: ring, seg, fence: t.fence },
            _ => Psp::open(&r, &vm, seg)?,
        };
        if trusted.is_none() {
            match toc {
                Some(toc) => used = psp.region(toc, amd_gpu::payload(&power), (used, ((mem_mb as u64) << 20).saturating_sub(16 << 20)))?,
                None => psp.submit("SETUP_TMR", &amd_gpu::cmd_setup_tmr(vm.mc(TMR), amd_gpu::TMR_SIZE, vm.pa(TMR)))?,
            }
        }
        psp_load(&mut psp, &vm, &plan)?;
        drop(psp);
        if third {
            self.hubs(&r, &vm, place, (fb_start, fb_end), [true, false]);
        }

        // Stage 8: SDMA engine 0.
        self.sdma_test(&r, &vm)?;

        // Stages 9 to 11: the graphics engine, offered to programs.
        let (info, clock_khz) = self.figures(&r, &bin)?;
        let version = |b: &[u8]| amd_gpu::u32_at(b, 16).unwrap_or(0);
        engine::start(
            engine::Card {
                device: self.card.device,
                pci_device: self.ids.0,
                pci_revision: self.ids.1,
                chip: self.chip,
                window: self.card.vram,
                vram: (mem_mb as u64) << 20,
                used,
                info,
                clock_khz,
                rs64: match (third, amd_gpu::rs64_start(&fw.pfp), amd_gpu::rs64_start(&fw.me), amd_gpu::rs64_start(&fw.mec)) {
                    (true, Some(pfp), Some(me), Some(mec)) => Some([pfp, me, mec]),
                    _ => None,
                },
                firmware: [version(&fw.me), version(&fw.pfp), version(&fw.ce), version(&fw.mec), version(&fw.rlc), version(&fw.sdma)],
            },
            r,
            vm,
        )
    }

    /// A Ryzen 2000 to 5000: has the power manager turn on what this driver
    /// needs, and leave it on. Returns the version of its firmware, or 0.
    fn wake(&self, r: &Regs) -> u32 {
        let send = |message| match smu_send(r, message, 0) {
            Ok(()) => r.r(hwid::MP1, 0, reg::SMU_PARAMETER),
            Err(e) => {
                justdrv::warn!("amdgpu {e}");
                0
            }
        };
        send(reg::SMU9_POWER_UP_SDMA);
        send(reg::SMU9_DISABLE_GFX_OFF);
        send(reg::SMU9_VERSION)
    }

    /// How large the graphics engine is, and its clock for timestamps in kHz.
    fn figures(&self, r: &Regs, discovery: &[u8]) -> Result<(gfx::GcInfo, u32), String> {
        let chip = self.chip;
        if !chip.ninth() || matches!(chip, Chip::Renoir | Chip::Cezanne) {
            let info = gfx::gc_info(discovery).ok_or("stage 9 failed: no graphics table in the discovery data")?;
            return Ok((info, 100_000));
        }
        let bios = heads::video_bios(r, self.card.device, self.card.location).and_then(|b| Atom::new(b.0).ok());
        let usual = if chip.inside() { 25_000 } else { 27_000 };
        let clock = bios.as_ref().and_then(|b| gfx::reference_clock(b, chip.inside()));
        if clock.is_none() {
            justdrv::warn!("amdgpu stage 9: no reference clock in the video BIOS, taking {usual} kHz");
        }
        let info = if chip == Chip::Vega20 {
            bios.as_ref().and_then(gfx::gfx_info).ok_or("stage 9 failed: the video BIOS does not tell the size of the graphics engine")?
        } else {
            let name = format!("amdgpu/{}_gpu_info.bin", chip.fw_name());
            let file = justdrv::firmware(&name).ok_or_else(|| format!("stage 9 failed: no firmware {name}"))?;
            amd_gpu::payload(&file).and_then(gfx::gpu_info).ok_or_else(|| format!("stage 9 failed: bad firmware {name}"))?
        };
        Ok((info, clock.unwrap_or(usual)))
    }

    /// `want`: the graphics hub, the memory hub.
    fn hubs(&self, r: &Regs, vm: &Vram, (seg, _, top, offset): (usize, u32, u32, u32), fb: (u64, u64), want: [bool; 2]) {
        let scratch = vm.pa(SCRATCH);
        let hubs = [
            (
                "GC",
                (hwid::GC, 0),
                [
                    reg::GCMC_VM_SYSTEM_APERTURE_LOW_ADDR,
                    reg::GCMC_VM_SYSTEM_APERTURE_HIGH_ADDR,
                    reg::GCMC_VM_AGP_BASE,
                    reg::GCMC_VM_AGP_BOT,
                    reg::GCMC_VM_AGP_TOP,
                    reg::GCMC_VM_SYSTEM_APERTURE_DEFAULT_ADDR_LSB,
                    reg::GCMC_VM_SYSTEM_APERTURE_DEFAULT_ADDR_MSB,
                    reg::GCMC_VM_MX_L1_TLB_CNTL,
                ],
            ),
            (
                "MM",
                (hwid::MMHUB, seg),
                hub_registers(top, offset),
            ),
        ];
        for (name, at, regs) in hubs.into_iter().zip(want).filter(|h| h.1).map(|h| h.0) {
            let regs = if at.0 == hwid::GC { regs.map(|off| r.place((0, off)).1) } else { regs };
            aperture(r, name, at, regs, fb, scratch);
        }
        if !want[0] {
            return;
        }
        let (_, cntl) = r.place((0, reg::GCVM_L2_CNTL));
        r.w(hwid::GC, 0, cntl, r.r(hwid::GC, 0, cntl) | reg::L2_CACHE_ENABLE);
    }

    fn sdma_test(&self, r: &Regs, vm: &Vram) -> Result<(), String> {
        let (third, ninth) = (r.third(), r.ninth());
        let hw = r.sdma();
        let at = |off| if third { r.place((0, off)) } else { (0, off) };
        let g = |off| r.r(hw, at(off).0, at(off).1);
        let s = |off, v| r.w(hw, at(off).0, at(off).1, v);
        for table in amd_gpu::gfx::golden_sdma(self.chip) {
            r.golden_of(hw, table);
        }
        // Stop and reset the engine, as Linux does before starting it (it does
        // not reset the first generation's, nor GC 9's).
        s(reg::SDMA0_GFX_RB_CNTL, g(reg::SDMA0_GFX_RB_CNTL) & !reg::RB_ENABLE);
        s(reg::SDMA0_GFX_IB_CNTL, g(reg::SDMA0_GFX_IB_CNTL) & !reg::IB_ENABLE);
        s(reg::SDMA0_F32_CNTL, g(reg::SDMA0_F32_CNTL) | reg::SDMA_F32_HALT);
        if third {
            let (_, freeze) = amd_gpu::gc110::SDMA0_FREEZE;
            s(freeze, g(freeze) | reg::SDMA6_FREEZE);
            s(reg::SDMA0_F32_CNTL, g(reg::SDMA0_F32_CNTL) | reg::SDMA_F32_HALT | reg::SDMA6_TH1_RESET);
            s(amd_gpu::gc110::SDMA0_QUEUE0_PREEMPT.1, 0);
            justdrv::sleep_ms(1);
        }
        if !r.first() && !ninth {
            let rst = g(reg::GRBM_SOFT_RESET);
            s(reg::GRBM_SOFT_RESET, rst | reg::SOFT_RESET_SDMA0);
            let _ = g(reg::GRBM_SOFT_RESET);
            justdrv::sleep_ms(1);
            s(reg::GRBM_SOFT_RESET, rst & !reg::SOFT_RESET_SDMA0);
            justdrv::sleep_ms(1);
        }

        let (ring, wb) = (vm.mc(SDMA_RING), vm.mc(SDMA_WB));
        vm.zero(SDMA_RING, 0x2000);
        s(reg::SDMA0_SEM_WAIT_FAIL_TIMER_CNTL, 0);
        let old = g(reg::SDMA0_GFX_RB_CNTL);
        let mut rb = if third { amd_gpu::sdma6_rb_cntl(old, 0x1000) } else { amd_gpu::sdma_rb_cntl(old, 0x1000) };
        s(reg::SDMA0_GFX_RB_CNTL, rb);
        for off in [reg::SDMA0_GFX_RB_RPTR, reg::SDMA0_GFX_RB_RPTR_HI, reg::SDMA0_GFX_RB_WPTR, reg::SDMA0_GFX_RB_WPTR_HI] {
            s(off, 0);
        }
        s(reg::SDMA0_GFX_RB_WPTR_POLL_ADDR_LO, (wb + 8) as u32);
        s(reg::SDMA0_GFX_RB_WPTR_POLL_ADDR_HI, ((wb + 8) >> 32) as u32);
        if !third {
            s(reg::SDMA0_GFX_RB_WPTR_POLL_CNTL, g(reg::SDMA0_GFX_RB_WPTR_POLL_CNTL) & !reg::F32_POLL_ENABLE);
        }
        s(reg::SDMA0_GFX_RB_RPTR_ADDR_HI, (wb >> 32) as u32);
        s(reg::SDMA0_GFX_RB_RPTR_ADDR_LO, wb as u32 & !3);
        rb |= reg::RPTR_WRITEBACK_ENABLE;
        s(reg::SDMA0_GFX_RB_BASE, (ring >> 8) as u32);
        s(reg::SDMA0_GFX_RB_BASE_HI, (ring >> 40) as u32);
        s(reg::SDMA0_GFX_MINOR_PTR_UPDATE, 1);
        s(reg::SDMA0_GFX_RB_WPTR, 0);
        s(reg::SDMA0_GFX_RB_WPTR_HI, 0);
        s(reg::SDMA0_GFX_DOORBELL, g(reg::SDMA0_GFX_DOORBELL) & !reg::DOORBELL_ENABLE);
        s(reg::SDMA0_GFX_MINOR_PTR_UPDATE, 0);
        let (on, old) = (g(reg::SDMA0_CNTL), g(reg::SDMA0_UTCL1_CNTL));
        if ninth {
            s(reg::SDMA0_CNTL, on | reg::SDMA4_AUTO_CTXSW_ENABLE | reg::SDMA_CNTL_UTC_L1_ENABLE);
            s(reg::SDMA4_UTCL1_TIMEOUT, 0x0080_0080);
        } else if third {
            s(reg::SDMA0_CNTL, on | reg::SDMA6_CTXEMPTY_INT_ENABLE);
            s(reg::SDMA0_UTCL1_CNTL, amd_gpu::sdma6_utcl1_cntl(old));
            let (_, page) = amd_gpu::gc110::SDMA0_UTCL1_PAGE;
            s(page, amd_gpu::sdma_utcl1_page(g(page)) | reg::SDMA6_LLC_NOALLOC);
        } else {
            s(reg::SDMA0_CNTL, on | reg::SDMA_CNTL_UTC_L1_ENABLE | reg::SDMA_CNTL_MIDCMD_PREEMPT_ENABLE);
            s(reg::SDMA0_UTCL1_CNTL, amd_gpu::sdma_utcl1_cntl(old));
        }
        if r.first() {
            let (_, page) = amd_gpu::gc101::SDMA0_UTCL1_PAGE;
            s(page, amd_gpu::sdma_utcl1_page(g(page)));
        }
        let stop = reg::SDMA_F32_HALT | if third { reg::SDMA6_TH1_RESET } else { 0 };
        s(reg::SDMA0_F32_CNTL, g(reg::SDMA0_F32_CNTL) & !stop);
        s(reg::SDMA0_GFX_RB_CNTL, rb | reg::RB_ENABLE);
        s(reg::SDMA0_GFX_IB_CNTL, g(reg::SDMA0_GFX_IB_CNTL) | reg::IB_ENABLE);
        justdrv::info!(
            "amdgpu stage 8: SDMA0 ring at {ring:#x}, F32 {:#x}, status {:#x}",
            g(reg::SDMA0_F32_CNTL),
            g(reg::SDMA0_STATUS_REG)
        );

        // The test: one WRITE_LINEAR of a known value to the target dword.
        let target = SDMA_WB + 16;
        vm.put32s(target, &[0xcafe_dead]);
        vm.put32s(SDMA_RING, &amd_gpu::sdma_write(vm.mc(target), 0xdead_beef));
        // The write pointer is in bytes.
        if third {
            vm.put32s(SDMA_WB + 8, &[8 * 4, 0]);
        }
        r.hdp_flush();
        s(reg::SDMA0_GFX_RB_WPTR, 8 * 4);
        s(reg::SDMA0_GFX_RB_WPTR_HI, 0);
        let done = justdrv::wait_until(1000, || {
            r.hdp_invalidate();
            vm.get32(target) == 0xdead_beef
        });
        if !done {
            return Err(format!(
                "stage 8 failed: SDMA0 did not write (target {:#x}, read pointer {:#x}, status {:#x})",
                vm.get32(target),
                g(reg::SDMA0_GFX_RB_RPTR),
                g(reg::SDMA0_STATUS_REG)
            ));
        }
        justdrv::info!("amdgpu stage 8: SDMA0 wrote 0xdeadbeef to video memory (read pointer {:#x})", g(reg::SDMA0_GFX_RB_RPTR));
        Ok(())
    }
}

/// Hands the graphics firmware to the PSP, through `vm`.
fn psp_load(psp: &mut Psp<'_>, vm: &Vram, plan: &[amd_gpu::Load<'_>]) -> Result<(), String> {
    let r = psp.r;
    let mut at = IMAGES;
    for l in plan {
        vm.put(at, l.data);
        r.hdp_flush();
        psp.submit(l.name, &amd_gpu::cmd_load_ip_fw(vm.mc(at), l.data.len() as u32, l.fw_type))?;
        at += (l.data.len() as u64).next_multiple_of(4096);
        if l.fw_type == amd_gpu::fw::RLC_G && !r.ninth() {
            psp.submit("AUTOLOAD_RLC", &amd_gpu::psp_cmd(amd_gpu::CMD_AUTOLOAD_RLC, &[]))?;
        }
    }
    justdrv::info!("amdgpu stage 7: PSP loaded {} firmware images", plan.len());
    if r.ninth() {
        // Nothing starts by itself.
        return Ok(());
    }
    if r.third() && r.chip.is_some_and(Chip::inside) {
        // Here the power manager turns the engine on.
        smu_send(r, reg::SMU_ENABLE_GFX_IMU, 1)?;
        justdrv::info!("amdgpu stage 7: the power manager turned the graphics engine on");
    }
    let (_, status) = r.place((1, 0x4e8d));
    let boot = |r: &Regs| r.r(hwid::GC, 1, status) & 0x8000_0000 != 0 && r.r(hwid::GC, 0, reg::CP_STAT) == 0;
    if justdrv::wait_until(1000, || boot(r)) {
        justdrv::info!("amdgpu stage 7: the RLC finished starting the graphics engine");
    } else {
        justdrv::warn!(
            "amdgpu stage 7: RLC boot not confirmed (status {:#x}, CP_STAT {:#x})",
            r.r(hwid::GC, 1, status),
            r.r(hwid::GC, 0, reg::CP_STAT)
        );
    }
    Ok(())
}

/// Whether the power manager of a Vega 10 or 12 runs: then it has its firmware.
fn smc_runs(r: &Regs) -> bool {
    r.wr(reg::PCIE_INDEX2, reg::SMC9_FLAGS);
    let _ = r.rd(reg::PCIE_INDEX2);
    r.rd(reg::PCIE_DATA2) & 1 != 0
}

/// Sends a message to the power manager of a Ryzen and waits for its
/// answer.
fn smu_send(r: &Regs, message: u32, parameter: u32) -> Result<(), String> {
    let mp1 = amd_gpu::find_ip(&r.ips, hwid::MP1).map(|i| i.version).unwrap_or_default();
    let seg = if mp1 == (13, 0, 4) { 1 } else { 0 };
    // The one before is done when there is an answer.
    let _ = r.wait(hwid::MP1, seg, reg::SMU_ANSWER, 1000, |v| v != 0);
    r.w(hwid::MP1, seg, reg::SMU_ANSWER, 0);
    r.w(hwid::MP1, seg, reg::SMU_PARAMETER, parameter);
    r.w(hwid::MP1, seg, reg::SMU_MESSAGE, message);
    match r.wait(hwid::MP1, seg, reg::SMU_ANSWER, 2000, |v| v != 0) {
        Ok(1) => Ok(()),
        Ok(v) | Err(v) => Err(format!("stage 7 failed: the power manager answered {v:#x} to message {message:#x}")),
    }
}

/// What [`aperture`] wants of the memory hub whose FB top and offset registers
/// are given.
fn hub_registers(top: u32, offset: u32) -> [u32; 8] {
    [top + 4, top + 5, top + 3, top + 2, top + 1, offset + 1, offset + 2, top + 6]
}

/// Lets a hub see video memory through its system aperture, unless it does.
/// `regs`: aperture low and high, AGP base, bottom and top, default page low
/// and high, TLB control; `scratch` is that page.
fn aperture(r: &Regs, name: &str, (hw, seg): (u16, usize), regs: [u32; 8], (start, end): (u64, u64), scratch: u64) {
    let [low, high, agp_base, agp_bot, agp_top, def_lo, def_hi, tlb] = regs;
    let t = r.r(hw, seg, tlb);
    // Some Ryzen need it one step further, or the end of memory faults.
    let further = matches!(r.chip, Some(Chip::Raven2 | Chip::Renoir | Chip::Cezanne)) as u32;
    if further == 0 && amd_gpu::aperture_covers(r.r(hw, seg, low), r.r(hw, seg, high), start, end) && t & 1 != 0 {
        justdrv::info!("amdgpu stage 5: {name} hub already sees video memory (TLB control {t:#x})");
        return;
    }
    // Linux's order: AGP off, the aperture, the default page, the TLB.
    r.w(hw, seg, agp_base, 0);
    r.w(hw, seg, agp_bot, 0xff_ffff);
    r.w(hw, seg, agp_top, 0);
    r.w(hw, seg, low, (start >> 18) as u32);
    r.w(hw, seg, high, (end >> 18) as u32 + further);
    r.w(hw, seg, def_lo, (scratch >> 12) as u32);
    r.w(hw, seg, def_hi, (scratch >> 44) as u32);
    // GC 9 also has a cache for the processor's own translations.
    r.w(hw, seg, tlb, amd_gpu::l1_tlb_cntl(t) | (r.ninth() as u32) << 13);
    justdrv::info!("amdgpu stage 5: {name} hub: system aperture set to video memory");
}

/// Starts the PSP's secure OS, if the firmware left it asleep.
fn psp_boot(r: &Regs, vm: &Vram, seg: usize, sos: &amd_gpu::Sos<'_>) -> Result<(), String> {
    let alive = r.r(hwid::MP0, seg, reg::C2PMSG_81);
    if alive != 0 {
        justdrv::info!("amdgpu stage 6: the PSP's secure OS already runs ({alive:#x})");
        return Ok(());
    }
    for (name, cmd, data) in sos.steps() {
        if data.len() > 1 << 20 {
            return Err(format!("stage 6 failed: PSP {name} too big"));
        }
        r.wait(hwid::MP0, seg, reg::C2PMSG_35, 1000, amd_gpu::psp_ready)
            .map_err(|v| format!("stage 6 failed: the PSP bootloader is not ready ({v:#x})"))?;
        vm.zero(PRI, 1 << 20);
        vm.put(PRI, data);
        r.hdp_flush();
        r.w(hwid::MP0, seg, reg::C2PMSG_36, (vm.mc(PRI) >> 20) as u32);
        r.w(hwid::MP0, seg, reg::C2PMSG_35, cmd);
        if cmd == amd_gpu::bl::LOAD_SOSDRV {
            justdrv::sleep_ms(20);
            r.wait(hwid::MP0, seg, reg::C2PMSG_81, 2000, |v| v != 0)
                .map_err(|_| String::from("stage 6 failed: the PSP's secure OS did not start"))?;
        } else {
            r.wait(hwid::MP0, seg, reg::C2PMSG_35, 1000, amd_gpu::psp_ready)
                .map_err(|v| format!("stage 6 failed: the PSP refused the {name} ({v:#x})"))?;
        }
        justdrv::info!("amdgpu stage 6: PSP took the {name} ({} KiB)", data.len() >> 10);
    }
    Ok(())
}

/// Commands on the PSP's kernel-mode ring.
struct Psp<'a> {
    r: &'a Regs,
    vm: &'a Vram,
    /// The segment of the PSP's mailbox registers.
    seg: usize,
    fence: u32,
}

impl<'a> Psp<'a> {
    /// Opens the ring.
    fn open(r: &'a Regs, vm: &'a Vram, seg: usize) -> Result<Psp<'a>, String> {
        // Some of GC 9's do not say it.
        match r.wait(hwid::MP0, seg, reg::C2PMSG_64, 1000, amd_gpu::psp_ready) {
            Err(v) if !r.ninth() => return Err(format!("stage 7 failed: the PSP is not ready for a ring ({v:#x})")),
            _ => {}
        }
        let ring = vm.mc(RING);
        r.w(hwid::MP0, seg, reg::C2PMSG_69, ring as u32);
        r.w(hwid::MP0, seg, reg::C2PMSG_70, (ring >> 32) as u32);
        r.w(hwid::MP0, seg, reg::C2PMSG_71, amd_gpu::RING_BYTES);
        r.w(hwid::MP0, seg, reg::C2PMSG_64, amd_gpu::RING_TYPE_KM << 16);
        justdrv::sleep_ms(20);
        r.wait(hwid::MP0, seg, reg::C2PMSG_64, 1000, amd_gpu::psp_ready)
            .map_err(|v| format!("stage 7 failed: the PSP did not take the ring ({v:#x})"))?;
        justdrv::info!("amdgpu stage 7: PSP ring at {ring:#x}");
        Ok(Psp { r, vm, seg, fence: 0 })
    }

    /// Loads the table of contents and gives the PSP the region it asks for,
    /// in `room`; returns where it ends. `power`: the power manager's firmware,
    /// where it must come before the region.
    fn region(&mut self, toc: &[u8], power: Option<&[u8]>, room: (u64, u64)) -> Result<u64, String> {
        let vm = self.vm;
        if toc.len() > 1 << 20 || power.is_some_and(|p| p.len() > 1 << 20) {
            return Err(String::from("the PSP's table of contents or the power manager's firmware is too long"));
        }
        vm.zero(PRI, 1 << 20);
        vm.put(PRI, toc);
        let at = vm.mc(PRI);
        self.submit("LOAD_TOC", &amd_gpu::psp_cmd(amd_gpu::CMD_LOAD_TOC, &[at as u32, (at >> 32) as u32, toc.len() as u32]))?;
        let size = (vm.get32(CMD + amd_gpu::RESP_TMR_SIZE as u64) as u64).next_multiple_of(1 << 20);
        let tmr = room.0.next_multiple_of(1 << 20);
        if size == 0 || size > u32::MAX as u64 || tmr + size > room.1 {
            return Err(format!("the PSP wants {} MiB of memory, there are {}", size >> 20, room.1.saturating_sub(tmr) >> 20));
        }
        if let Some(power) = power {
            vm.put(PRI, power);
            self.r.hdp_flush();
            self.submit("SMC", &amd_gpu::cmd_load_ip_fw(at, power.len() as u32, amd_gpu::fw::SMU))?;
        }
        self.submit("SETUP_TMR", &amd_gpu::cmd_setup_tmr(vm.mc_base + tmr, size as u32, vm.pa_base + tmr))?;
        Ok(tmr + size)
    }

    fn submit(&mut self, name: &str, cmd: &[u32]) -> Result<(), String> {
        let (r, vm) = (self.r, self.vm);
        self.fence += 1;
        vm.zero(CMD, 0x1000);
        vm.put32s(CMD, cmd);
        let (slot, next) = amd_gpu::ring_slot(r.r(hwid::MP0, self.seg, reg::C2PMSG_67));
        vm.put32s(RING + slot as u64 * 4, &amd_gpu::rb_frame(vm.mc(CMD), vm.mc(FENCE), self.fence));
        r.hdp_flush();
        r.w(hwid::MP0, self.seg, reg::C2PMSG_67, next);
        let fence = self.fence;
        let done = justdrv::wait_until(2000, || {
            r.hdp_invalidate();
            vm.get32(FENCE) == fence
        });
        let status = vm.get32(CMD + amd_gpu::RESP_STATUS as u64);
        if !done {
            return Err(format!("stage 7 failed: PSP did not answer {name} (fence {:#x})", vm.get32(FENCE)));
        }
        if status != 0 {
            // Some PSP firmware leaves a non-zero status on success, so
            // Linux only warns too.
            justdrv::warn!("amdgpu stage 7: PSP answered {name} with status {status:#x}");
        }
        Ok(())
    }
}
