//! The screen: one framebuffer in video memory, shown on the monitors as the
//! kernel lays them out.
//!
//! `amd_gpu::dcn` drives the display engine; here are the video BIOS it needs,
//! the memory, the calls the kernel makes, and the thread that looks for
//! monitors plugged in and out. As long as the layout asked for is the
//! firmware's own picture, nothing is touched. After that the firmware's
//! registers are gone for good: its size comes back as a layout like others.

use crate::Regs;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use amd_gpu::atom::{Atom, Card};
use amd_gpu::dcn::{Dcn, Head, Memory, Surface};
use amd_gpu::dmub::Dmub;
use amd_gpu::hwid;
use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, Ordering};
use justdrv::{DisplayHead, DisplayMode, DisplayOutput, Framebuffer, Mmio, Mutex, Pci, Status, E_INVAL, OK, OUTPUT_CONNECTED};

/// The registers, for the display engine and the video BIOS's programs.
struct Io {
    mmio: Mmio,
    size: usize,
}

/// Registers past the window go through these two.
const PCIE_INDEX2: usize = 0xe * 4;
const PCIE_DATA2: usize = 0xf * 4;

impl Card for Io {
    fn read(&mut self, reg: u32) -> u32 {
        let at = reg as usize * 4;
        if at + 4 <= self.size {
            return self.mmio.read32(at);
        }
        self.mmio.write32(PCIE_INDEX2, at as u32);
        let _ = self.mmio.read32(PCIE_INDEX2);
        self.mmio.read32(PCIE_DATA2)
    }
    fn write(&mut self, reg: u32, v: u32) {
        let at = reg as usize * 4;
        if at + 4 <= self.size {
            return self.mmio.write32(at, v);
        }
        self.mmio.write32(PCIE_INDEX2, at as u32);
        let _ = self.mmio.read32(PCIE_INDEX2);
        self.mmio.write32(PCIE_DATA2, v);
        let _ = self.mmio.read32(PCIE_DATA2);
    }
    fn delay_us(&mut self, us: u32) {
        if us >= 1000 {
            justdrv::sleep_ms((us as u64).div_ceil(1000) + 1);
        } else {
            for _ in 0..us {
                justdrv::port::io_wait();
            }
        }
    }
    fn now_ms(&mut self) -> u64 {
        justdrv::time_ms()
    }
}

struct Screen {
    dcn: Dcn<Io>,
    /// What was shown last, to go back to when a layout fails.
    last: Option<(Vec<Head>, Surface)>,
}

struct Heads {
    /// The kernel's number for this display.
    number: u32,
    /// The framebuffer's memory: where the processor sees it, mapped and not,
    /// where the GPU does, and how much there is.
    phys: u64,
    virt: *mut u8,
    address: u64,
    room: u64,
    firmware: Option<(Framebuffer, Surface)>,
    screen: Mutex<Screen>,
}

static HEADS: AtomicPtr<Heads> = AtomicPtr::new(core::ptr::null_mut());

fn heads() -> Option<&'static Heads> {
    // SAFETY: HEADS holds a leaked Heads or null.
    unsafe { HEADS.load(Ordering::Acquire).as_ref() }
}

fn tell(d: &mut Dcn<Io>) {
    for n in d.notes.drain(..) {
        justdrv::info!("amdgpu display: {n}");
    }
}

impl Heads {
    fn set(&self, size: DisplayMode, list: &[DisplayHead], fb: &mut Framebuffer) -> Status {
        let (w, h) = (size.width, size.height);
        let heads: Vec<Head> = list.iter().map(|d| (d.output, d.x, d.y, d.width, d.height)).collect();
        let outside = |d: &DisplayHead| d.y.checked_add(d.height).is_none_or(|b| b > h) || d.x.checked_add(d.width).is_none_or(|r| r > w);
        // Lines are multiples of 256 bytes, at most 16384 pixels.
        let across = w.checked_next_multiple_of(64).unwrap_or(u32::MAX);
        let bytes = across as u64 * h as u64 * 4;
        if list.iter().any(outside) || across > 0x4000 || h > 0x4000 || bytes == 0 || bytes > self.room {
            return E_INVAL;
        }
        let mut s = self.screen.lock();
        if let Some((f, _)) = self.firmware.filter(|(f, _)| (f.width, f.height) == (w, h)) {
            if s.dcn.is_firmware(&heads) {
                *fb = f;
                return OK;
            }
        }
        if s.last.is_none() {
            // The firmware's picture, should this layout fail.
            if let (Some((f, surface)), Some(on)) = (self.firmware, s.dcn.firmware_heads()) {
                s.last = Some((on.iter().map(|&o| (o as u32, 0, 0, f.width, f.height)).collect(), surface));
            }
        }
        // SAFETY: the mapping holds `room` bytes.
        unsafe { core::ptr::write_bytes(self.virt, 0, bytes as usize) };
        let surface = Surface { address: self.address, pitch: across, height: h };
        let shown = s.dcn.show(&heads, &surface);
        tell(&mut s.dcn);
        if let Err(e) = shown {
            justdrv::warn!("amdgpu display: {w}x{h}: {e}");
            if let Some((before, surface)) = s.last.clone() {
                if let Err(e) = s.dcn.show(&before, &surface) {
                    justdrv::warn!("amdgpu display: the picture before does not come back: {e}");
                }
                tell(&mut s.dcn);
            }
            return E_INVAL;
        }
        s.last = Some((heads, surface));
        *fb = Framebuffer { phys: self.phys, virt: 0, width: w, height: h, pitch: across * 4, red: 16, green: 8, blue: 0, _pad: 0 };
        justdrv::info!("amdgpu display: {w}x{h} on {} monitors", list.len());
        OK
    }
}

unsafe extern "C" fn outputs(ctx: *mut c_void, out: *mut DisplayOutput, max: usize) -> usize {
    // SAFETY: ctx is the leaked Heads; out holds max outputs.
    let hs = unsafe { &*(ctx as *const Heads) };
    let list = hs.screen.lock().dcn.outputs();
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

/// The sizes the monitors can show, if the driver knows.
pub fn modes() -> Option<Vec<(u32, u32)>> {
    let hs = heads()?;
    let mut list = hs.screen.lock().dcn.modes();
    if let Some((f, _)) = &hs.firmware {
        if !list.contains(&(f.width, f.height)) {
            list.push((f.width, f.height));
        }
    }
    list.retain(|m| m.0.next_multiple_of(64) as u64 * m.1 as u64 * 4 <= hs.room);
    Some(list)
}

/// Whether the firmware's picture still stands.
pub fn firmware_stands() -> bool {
    heads().is_none_or(|h| h.screen.lock().dcn.firmware_heads().is_some())
}

unsafe extern "C" fn watch(_ctx: *mut c_void) {
    let Some(hs) = heads() else { return };
    loop {
        justdrv::sleep_ms(1000);
        let mut s = hs.screen.lock();
        let changed = s.dcn.poll();
        tell(&mut s.dcn);
        drop(s);
        if changed {
            justdrv::display_changed(hs.number);
        }
    }
}

/// The card's video BIOS: from the ACPI tables, from the start of video
/// memory (where a legacy start leaves it), from the card's flash.
pub fn video_bios(r: &Regs, device: u32, at: u32) -> Option<(Vec<u8>, &'static str)> {
    let good = |b: &Vec<u8>| Atom::new(b.clone()).is_ok();
    let pci = Pci(device);
    let place = (at >> 8 & 0xff, at >> 3 & 31, at & 7);
    let ids = (pci.read16(0), pci.read16(2));
    if let Some(b) = justdrv::acpi_table(b"VFCT").and_then(|t| amd_gpu::vfct_image(t, place, ids)).filter(good) {
        return Some((b, "the ACPI tables"));
    }
    let mut start = [0u8; 4];
    r.vram_read(0, &mut start);
    if let Some(n) = amd_gpu::bios_len(&start) {
        let mut b = alloc::vec![0u8; n];
        r.vram_read(0, &mut b);
        if good(&b) {
            return Some((b, "video memory"));
        }
    }
    let (index, data) = amd_gpu::rom_place(amd_gpu::find_ip(&r.ips, hwid::SMUIO)?.version)?;
    if index == 0x1ac || index == 0x80 {
        // Through the SMU's registers before Vega.
        r.wr(index, amd_gpu::OLDER_ROM_INDEX);
        r.wr(data, 0);
        r.wr(index, amd_gpu::OLDER_ROM_DATA);
    } else {
        r.w(hwid::SMUIO, 0, index, 0);
    }
    let mut b = Vec::new();
    b.extend_from_slice(&r.r(hwid::SMUIO, 0, data).to_le_bytes());
    let n = amd_gpu::bios_len(&b)?;
    while b.len() < n {
        b.extend_from_slice(&r.r(hwid::SMUIO, 0, data).to_le_bytes());
    }
    good(&b).then_some((b, "the card's flash"))
}

/// What `start` is given.
pub struct Place {
    /// The kernel's handle of the PCI device, and where it is.
    pub device: u32,
    pub location: u32,
    /// The display engine's version.
    pub version: (u8, u8, u8),
    pub registers: (u64, u64),
    /// Video memory as the processor sees it, and where the GPU does.
    pub window: u64,
    pub memory: Memory,
    /// The framebuffer's part of it: offset and size.
    pub area: (u64, u64),
    /// The kernel's number for the firmware's screen, and that screen.
    pub screen: Option<(u32, Framebuffer)>,
    /// The display microcontroller, for the engines that need it.
    pub dmub: Option<Dmub>,
}

/// Looks at the display engine and offers its monitors to the kernel.
/// `register` gives a display's number when the firmware left none.
pub fn start(r: &Regs, p: Place, register: impl FnOnce() -> Option<u32>) -> Result<(), String> {
    let version = p.version;
    let (regs, pipes) = amd_gpu::display_engine(version).ok_or_else(|| format!("display engine {version:?} is not one this driver knows"))?;
    let (bios, from) = video_bios(r, p.device, p.location).ok_or("the video BIOS is nowhere to be found")?;
    justdrv::info!("amdgpu display: engine {version:?}, video BIOS of {} KiB from {from}", bios.len() >> 10);
    let mmio = Mmio::map(p.registers.0, p.registers.1 as usize).ok_or("cannot map the registers")?;
    let io = Io { mmio, size: p.registers.1 as usize };
    let base = core::array::from_fn(|i| r.base(hwid::DMU, i));
    let mut dcn = Dcn::new(io, regs, base, pipes, bios, p.memory, p.dmub)?;
    tell(&mut dcn);
    let connected = dcn.outputs().iter().flatten().count();
    let virt = justdrv::map_framebuffer(p.window + p.area.0, p.area.1 as usize).ok_or("cannot map the framebuffer")?;
    let firmware = p.screen.map(|(_, f)| (f, Surface { address: p.memory.start + (f.phys - p.window), pitch: f.pitch / 4, height: f.height }));
    let number = p.screen.map(|s| s.0).or_else(register).ok_or("the kernel takes no display")?;
    let hs = Box::leak(Box::new(Heads {
        number,
        phys: p.window + p.area.0,
        virt,
        address: p.memory.start + p.area.0,
        room: p.area.1,
        firmware,
        screen: Mutex::new(Screen { dcn, last: None }),
    }));
    let ctx = hs as *mut Heads;
    // One display engine: a second card keeps what its firmware set up.
    if HEADS.compare_exchange(core::ptr::null_mut(), ctx, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return Err(String::from("another card's monitors are already driven"));
    }
    if justdrv::display_heads(number, ctx as *mut c_void, outputs, set_heads) < 0 {
        return Err(String::from("the kernel does not take the monitors"));
    }
    justdrv::info!("amdgpu display: {connected} monitors, {} MiB for the picture", p.area.1 >> 20);
    // One monitor with the firmware's picture on it: nothing to redo.
    if connected > 1 || connected == 1 && firmware.is_none() {
        justdrv::display_changed(number);
    }
    justdrv::spawn("amdgpu-hpd", watch, core::ptr::null_mut());
    Ok(())
}
