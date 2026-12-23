//! The screen: one framebuffer in video memory, shown on the monitors as the
//! kernel lays them out.
//!
//! `nv_gpu::card` drives the monitors; here are the memory, the calls the
//! kernel makes, and the thread that looks for monitors plugged in and out.
//! As long as the layout asked for is the firmware's own picture, nothing is
//! touched. After that the firmware's settings are gone for good: its size
//! comes back as a layout like others.

use crate::{register, Gpu};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, Ordering};
use justdrv::{DisplayHead, DisplayMode, DisplayOutput, Framebuffer, Mmio, Mutex, Pci, Status, E_INVAL, OK, OUTPUT_CONNECTED};
use nv_gpu::card::{Display, Head, Surface};
use nv_gpu::nvd::ROOM;
use nv_gpu::regs::{engine_memory, place, read_vbios, vram_size, window_mode, Regs, WINDOW_VIRTUAL};

/// The registers, all 16 MiB of them.
struct Io(Mmio);

const REGISTERS: usize = 16 << 20;

impl Regs for Io {
    fn rd(&self, reg: u32) -> u32 {
        self.0.read32(reg as usize)
    }
    fn wr(&self, reg: u32, value: u32) {
        self.0.write32(reg as usize, value);
    }
    fn rd8(&self, reg: u32) -> u8 {
        self.0.read8(reg as usize)
    }
    fn wr8(&self, reg: u32, value: u8) {
        self.0.write8(reg as usize, value);
    }
    fn delay_us(&self, us: u32) {
        if us >= 1000 {
            justdrv::sleep_ms((us as u64).div_ceil(1000) + 1);
        } else {
            for _ in 0..us {
                justdrv::port::io_wait();
            }
        }
    }
    fn now_ms(&self) -> u64 {
        justdrv::time_ms()
    }
}

struct Screen {
    display: Display<Io>,
    /// What was shown last, to go back to when a layout fails.
    last: Option<(Vec<Head>, Surface)>,
}

struct Heads {
    /// The kernel's number for this display.
    number: u32,
    /// The framebuffer's memory: where the processor sees it, mapped and not,
    /// where the GPU does, and how much there is. For the firmware's picture
    /// the place is known only if the window shows video memory straight.
    phys: u64,
    virt: *mut u8,
    address: u64,
    room: u64,
    firmware: Option<(Framebuffer, Option<Surface>)>,
    /// The register to clear for a straight view of video memory, if the
    /// firmware uses the GPU's page tables for it.
    straighten: Option<(Mmio, u32)>,
    screen: Mutex<Screen>,
}

static HEADS: AtomicPtr<Heads> = AtomicPtr::new(core::ptr::null_mut());

fn heads() -> Option<&'static Heads> {
    // SAFETY: HEADS holds a leaked Heads or null.
    unsafe { HEADS.load(Ordering::Acquire).as_ref() }
}

fn tell(d: &mut Display<Io>) {
    for n in d.notes() {
        justdrv::info!("nvgpu display: {n}");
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
            if s.display.is_firmware(&heads) {
                *fb = f;
                return OK;
            }
        }
        if s.last.is_none() {
            // The firmware's picture, should this layout fail.
            if let (Some((f, Some(surface))), Some(on)) = (self.firmware, s.display.firmware_heads()) {
                s.last = Some((on.iter().map(|&o| (o as u32, 0, 0, f.width, f.height)).collect(), surface));
            }
        }
        if let Some((mmio, reg)) = &self.straighten {
            let v = mmio.read32(*reg as usize);
            if v & WINDOW_VIRTUAL != 0 {
                mmio.write32(*reg as usize, v & !WINDOW_VIRTUAL);
                let _ = mmio.read32(*reg as usize);
            }
        }
        // SAFETY: the mapping holds `room` bytes.
        unsafe { core::ptr::write_bytes(self.virt, 0, bytes as usize) };
        let surface = Surface { address: self.address, pitch: across, height: h };
        let shown = s.display.show(&heads, &surface);
        tell(&mut s.display);
        if let Err(e) = shown {
            justdrv::warn!("nvgpu display: {w}x{h}: {e}");
            if let Some((before, surface)) = s.last.clone() {
                if let Err(e) = s.display.show(&before, &surface) {
                    justdrv::warn!("nvgpu display: the picture before does not come back: {e}");
                }
                tell(&mut s.display);
            }
            return E_INVAL;
        }
        s.last = Some((heads, surface));
        *fb = Framebuffer { phys: self.phys, virt: 0, width: w, height: h, pitch: across * 4, red: 16, green: 8, blue: 0, _pad: 0 };
        justdrv::info!("nvgpu display: {w}x{h} on {} monitors", list.len());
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

/// The sizes the monitors can show, if the driver knows.
pub fn modes() -> Option<Vec<(u32, u32)>> {
    let hs = heads()?;
    let mut list = hs.screen.lock().display.modes();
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
    heads().is_none_or(|h| h.screen.lock().display.firmware_heads().is_some())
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

/// Looks at the display engine and offers its monitors to the kernel.
pub fn start(gpu: &Gpu) -> Result<(), String> {
    let map = || Mmio::map(gpu.regs.0, REGISTERS).ok_or("cannot map the registers");
    let io = Io(map()?);
    // Events are looked for, never delivered.
    let pci = Pci(gpu.device);
    pci.write16(4, pci.read16(4) | 1 << 10);

    let bios = read_vbios(&io, gpu.chip).ok_or("the video BIOS is nowhere to be found")?;
    let vram = vram_size(&io, gpu.chip);
    let mode = window_mode(gpu.chip);
    let straight = io.rd(mode) & WINDOW_VIRTUAL == 0;
    justdrv::info!(
        "nvgpu display: video BIOS of {} KiB (DCB {:#x}), {} MiB of memory, seen {}",
        bios.len() >> 10,
        bios.dcb_version().unwrap_or(0),
        vram >> 20,
        if straight { "straight" } else { "through page tables" }
    );
    // What the firmware still uses while its picture stands.
    let (base, size) = gpu.window;
    let mut busy = alloc::vec![engine_memory(&io, gpu.chip), ((io.rd(0x1700) as u64) << 16, 1 << 20)];
    let firmware = gpu.screen.map(|s| s.1).filter(|f| straight && f.phys >= base);
    if let Some(f) = &firmware {
        busy.push((f.phys - base, f.pitch as u64 * f.height as u64));
    }
    let (mem, picture, room) = place(vram.min(size), ROOM, &busy).ok_or("no room for a picture in video memory")?;

    let mut display = Display::new(io, gpu.chip, bios, mem)?;
    tell(&mut display);
    let connected = display.outputs().iter().flatten().count();
    let virt = justdrv::map_framebuffer(base + picture, room as usize).ok_or("cannot map the framebuffer")?;
    let number = gpu.screen.map(|s| s.0).or_else(|| register(gpu.device, Framebuffer::default(), &gpu.name)).ok_or("the kernel takes no display")?;
    let hs = Box::leak(Box::new(Heads {
        number,
        phys: base + picture,
        virt,
        address: picture,
        room,
        firmware: gpu.screen.map(|(_, f)| (f, firmware.map(|f| Surface { address: f.phys - base, pitch: f.pitch / 4, height: f.height }))),
        straighten: if straight { None } else { Some((map()?, mode)) },
        screen: Mutex::new(Screen { display, last: None }),
    }));
    let ctx = hs as *mut Heads;
    // One display engine: a second card keeps what its firmware set up.
    if HEADS.compare_exchange(core::ptr::null_mut(), ctx, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return Err(String::from("another card's monitors are already driven"));
    }
    if justdrv::display_heads(number, ctx as *mut c_void, outputs, set_heads) < 0 {
        return Err(String::from("the kernel does not take the monitors"));
    }
    justdrv::info!("nvgpu stage 4: {connected} monitors, {} MiB for the picture", room >> 20);
    // One monitor with the firmware's picture on it: nothing to redo.
    if connected > 1 || connected == 1 && gpu.screen.is_none() {
        justdrv::display_changed(number);
    }
    justdrv::spawn("nvgpu-hpd", watch, core::ptr::null_mut());
    Ok(())
}
