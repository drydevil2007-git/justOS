//! USB webcams: the USB video class (UVC).
//!
//! The driver takes a video streaming interface. It reads what the camera
//! offers (`justdk::uvc`), registers a camera with the kernel and waits:
//! the kernel starts it while a program shows its pictures. Starting
//! negotiates the format (YUY2 near 640 x 480, else Motion JPEG, else
//! NV12) with probe/commit, switches the interface to the alternate
//! setting whose isochronous endpoint carries enough bytes, and has the
//! host controller stream it; the packets are put back together into
//! pictures and handed to the kernel as they are, which converts the ones
//! it shows. Stopping goes back to alternate setting 0, which frees the
//! bus bandwidth.
//!
//! A few cameras stream over a bulk endpoint on alternate setting 0
//! instead: they start sending once the format is committed, a thread
//! reads one payload per transfer, and clearing the endpoint's halt stops
//! them.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use justdrv::usb::*;
use justdrv::uvc::{self, Assembler, Kind, ProbeResult, Stream};
use justdrv::{CameraDesc, DeviceInfo, IrqLock, Mutex, Status, CAMERA_MJPEG, CAMERA_NV12, CAMERA_YUY2, E_GONE, E_IO, E_NODEV, E_STALL, E_TIMEOUT, OK};

justdrv::driver! {
    name: "uvc",
    version: "1.0.0",
    probe: probe,
    remove: remove,
}

/// What is streaming: the endpoint and the pictures' format and size.
#[derive(Clone, Copy)]
struct Running {
    endpoint: u8,
    /// A bulk endpoint, read by the `uvc-bulk` thread.
    bulk: bool,
    /// Bytes of one bulk payload.
    payload: u32,
    format: u32,
    width: u32,
    height: u32,
}

struct Uvc {
    iface: &'static UsbInterface,
    stream: Stream,
    camera: AtomicU32,
    running: Mutex<Option<Running>>,
    /// Read by the packet callback.
    picture: IrqLock<Option<Running>>,
    assembler: Mutex<Assembler>,
    dead: AtomicBool,
    /// The bulk reader runs while this is set.
    reading: AtomicBool,
    /// The bulk reader is still in a transfer.
    reader: AtomicBool,
}

static DEVICES: IrqLock<Vec<(u32, usize)>> = IrqLock::new(Vec::new());

impl Uvc {
    /// A class request on the streaming interface.
    fn control(&self, request: u8, selector: u8, data: &mut [u8]) -> Result<usize, Status> {
        let dir = if request & 0x80 != 0 { DIR_IN } else { 0 };
        let setup = Setup::new(dir | TYPE_CLASS | RECIP_INTERFACE, request, (selector as u16) << 8, self.iface.number as u16, data.len() as u16);
        // SAFETY: the interface's own control function, with a buffer of
        // `length` bytes.
        let n = unsafe { (self.iface.control)(self.iface.ctx, &setup, data.as_mut_ptr(), 1000) };
        if n < 0 { Err(n) } else { Ok(n as usize) }
    }

    fn set_alternate(&self, alt: u8) -> Status {
        // SAFETY: the interface's own function.
        unsafe { (self.iface.set_alternate)(self.iface.ctx, self.iface.number, alt) }
    }

    fn start(&self) -> Status {
        if self.dead.load(Ordering::Acquire) {
            return E_GONE;
        }
        let mut running = self.running.lock();
        if running.is_some() {
            return OK;
        }
        let Some((format, frame)) = uvc::choose(&self.stream) else { return E_NODEV };
        // Probe: ask, read what the camera makes of it, commit that.
        let mut probe = uvc::probe_control(self.stream.uvc, format.index, frame.index, frame.interval);
        self.control(uvc::SET_CUR, uvc::VS_PROBE, &mut probe).map_err(|e| justdrv::warn!("probe refused ({e})")).ok();
        let mut answer = alloc::vec![0u8; probe.len()];
        let Ok(n) = self.control(uvc::GET_CUR, uvc::VS_PROBE, &mut answer) else { return E_IO };
        let Some(got) = ProbeResult::read(&answer[..n]) else { return E_IO };
        if let Err(e) = self.control(uvc::SET_CUR, uvc::VS_COMMIT, &mut answer[..n]) {
            return e;
        }
        // The camera may have picked another format or size.
        let fmt = self.stream.formats.iter().find(|f| f.index == got.format).unwrap_or(format);
        let fr = fmt.frames.iter().find(|f| f.index == got.frame).copied().unwrap_or(frame);
        let kind = match fmt.kind {
            Kind::Yuy2 => CAMERA_YUY2,
            Kind::Nv12 => CAMERA_NV12,
            Kind::Mjpeg => CAMERA_MJPEG,
        };
        if let (true, Some(ep)) = (self.stream.alternates.is_empty(), self.stream.bulk) {
            let payload = got.max_payload.clamp(512, 512 << 10);
            let r = Running { endpoint: ep, bulk: true, payload, format: kind, width: fr.width as u32, height: fr.height as u32 };
            let limit = (got.max_frame as usize).max(r.width as usize * r.height as usize * 2) + 4096;
            *self.assembler.lock() = Assembler::new(limit);
            *self.picture.lock() = Some(r);
            self.reading.store(true, Ordering::Release);
            self.reader.store(true, Ordering::Release);
            let st = justdrv::spawn("uvc-bulk", bulk_reader, self as *const Uvc as *mut c_void);
            if st < 0 {
                self.reading.store(false, Ordering::Release);
                self.reader.store(false, Ordering::Release);
                *self.picture.lock() = None;
                return st;
            }
            justdrv::info!("streaming {}x{} ({:?}) over bulk endpoint {ep:#04x}, {payload} bytes per payload", r.width, r.height, fmt.kind);
            *running = Some(r);
            return OK;
        }
        let Some(alt) = uvc::pick_alternate(&self.stream.alternates, got.max_payload) else { return E_NODEV };
        let st = self.set_alternate(alt.alt);
        if st != OK {
            justdrv::warn!("alternate setting {} refused ({st})", alt.alt);
            return st;
        }
        let r = Running {
            endpoint: alt.endpoint,
            bulk: false,
            payload: alt.bytes,
            format: kind,
            width: fr.width as u32,
            height: fr.height as u32,
        };
        let limit = (got.max_frame as usize).max(r.width as usize * r.height as usize * 2) + 4096;
        *self.assembler.lock() = Assembler::new(limit);
        *self.picture.lock() = Some(r);
        let ctx = self as *const Uvc as *mut c_void;
        // SAFETY: the interface's own function; `self` is never freed.
        let st = unsafe { (self.iface.iso_start)(self.iface.ctx, alt.endpoint, packet, ctx) };
        if st != OK {
            *self.picture.lock() = None;
            self.set_alternate(0);
            return st;
        }
        justdrv::info!("streaming {}x{} ({:?}) on alternate {}, {} bytes per interval", r.width, r.height, fmt.kind, alt.alt, alt.bytes);
        *running = Some(r);
        OK
    }

    fn stop(&self) -> Status {
        let Some(r) = self.running.lock().take() else { return OK };
        *self.picture.lock() = None;
        if r.bulk {
            // The reader ends at its next transfer (they time out after a
            // second); clearing the halt tells the camera to stop.
            self.reading.store(false, Ordering::Release);
            let start = justdrv::time_ms();
            while self.reader.load(Ordering::Acquire) && justdrv::time_ms().saturating_sub(start) < 3000 {
                justdrv::sleep_ms(10);
            }
            if !self.dead.load(Ordering::Acquire) {
                // SAFETY: the interface's own function.
                unsafe { (self.iface.clear_halt)(self.iface.ctx, r.endpoint) };
            }
            return OK;
        }
        // SAFETY: the interface's own function; it waits for a callback
        // that runs.
        unsafe { (self.iface.poll_stop)(self.iface.ctx, r.endpoint) };
        if !self.dead.load(Ordering::Acquire) {
            self.set_alternate(0);
        }
        OK
    }

    /// One isochronous packet.
    fn packet(&self, data: &[u8]) {
        let Some(r) = *self.picture.lock() else { return };
        let camera = self.camera.load(Ordering::Relaxed);
        let need = match r.format {
            CAMERA_YUY2 => (r.width * r.height * 2) as usize,
            CAMERA_NV12 => (r.width * r.height * 3 / 2) as usize,
            _ => 4,
        };
        self.assembler.lock().push(data, |pic| {
            // A picture cut short (a lost packet) is skipped.
            if pic.len() >= need {
                justdrv::camera_frame(camera, r.format, r.width, r.height, pic);
            }
        });
    }
}

unsafe extern "C" fn packet(ctx: *mut c_void, data: *const u8, len: u32) {
    // SAFETY: the Uvc this driver passed to iso_start; never freed.
    let u = unsafe { &*(ctx as *const Uvc) };
    let data = if len == 0 || data.is_null() {
        &[][..]
    } else {
        // SAFETY: the controller passes `len` bytes.
        unsafe { core::slice::from_raw_parts(data, len as usize) }
    };
    u.packet(data);
}

/// Reads a bulk camera's payloads while it streams.
unsafe extern "C" fn bulk_reader(ctx: *mut c_void) {
    // SAFETY: the Uvc this driver passed to spawn; never freed.
    let u = unsafe { &*(ctx as *const Uvc) };
    let Some(r) = *u.picture.lock() else {
        u.reader.store(false, Ordering::Release);
        return;
    };
    let mut buf = alloc::vec![0u8; r.payload as usize];
    while u.reading.load(Ordering::Acquire) && !u.dead.load(Ordering::Acquire) {
        // SAFETY: the interface's own function, with a buffer of its length.
        let n = unsafe { (u.iface.transfer)(u.iface.ctx, r.endpoint, buf.as_mut_ptr(), buf.len() as u32, 1000) };
        match n {
            n if n > 0 => u.packet(&buf[..n as usize]),
            E_GONE => break,
            E_STALL => {
                // SAFETY: as above.
                unsafe { (u.iface.clear_halt)(u.iface.ctx, r.endpoint) };
            }
            0 | E_TIMEOUT => {}
            // An error that comes back at once must not keep a processor busy.
            _ => justdrv::sleep_ms(20),
        }
    }
    u.reader.store(false, Ordering::Release);
}

unsafe extern "C" fn cam_start(ctx: *mut c_void) -> Status {
    // SAFETY: the Uvc behind the camera descriptor; never freed.
    unsafe { &*(ctx as *const Uvc) }.start()
}

unsafe extern "C" fn cam_stop(ctx: *mut c_void) -> Status {
    // SAFETY: as above.
    unsafe { &*(ctx as *const Uvc) }.stop()
}

/// The product name from the device descriptor, if the camera has one.
fn product_name(iface: &UsbInterface, out: &mut [u8; 40]) -> bool {
    let mut dd = [0u8; 18];
    let get = Setup::get_descriptor(DESC_DEVICE, 0, 18);
    // SAFETY: the interface's own control function and an 18-byte buffer.
    if unsafe { (iface.control)(iface.ctx, &get, dd.as_mut_ptr(), 1000) } < 18 {
        return false;
    }
    let Some(d) = DeviceDescriptor::parse(&dd) else { return false };
    if d.product_string == 0 {
        return false;
    }
    let mut s = [0u8; 255];
    // English (US).
    let get = Setup::new(DIR_IN, REQ_GET_DESCRIPTOR, (DESC_STRING as u16) << 8 | d.product_string as u16, 0x0409, 255);
    // SAFETY: as above, with a 255-byte buffer.
    let n = unsafe { (iface.control)(iface.ctx, &get, s.as_mut_ptr(), 1000) };
    if n <= 2 {
        return false;
    }
    let mut name = [0u8; 39];
    let len = decode_string(&s[..n as usize], &mut name);
    out[..len].copy_from_slice(&name[..len]);
    len > 0
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.interface == 0 || dev.class != CLASS_VIDEO || dev.subclass != 2 {
        return E_NODEV;
    }
    // SAFETY: the host controller driver keeps the interface alive while
    // the device exists.
    let iface: &'static UsbInterface = unsafe { &*(dev.interface as *const UsbInterface) };
    // SAFETY: as above.
    let config = unsafe { iface.config() };
    let stream = uvc::parse(config, iface.number, iface.speed);
    if (stream.alternates.is_empty() && stream.bulk.is_none()) || uvc::choose(&stream).is_none() {
        justdrv::info!("video interface {} has no format or streaming endpoint this driver takes", iface.number);
        return E_NODEV;
    }
    let mut name = [0u8; 40];
    if !product_name(iface, &mut name) {
        name[..11].copy_from_slice(b"Webcam USB\0");
    }
    let u: &'static Uvc = Box::leak(Box::new(Uvc {
        iface,
        stream,
        camera: AtomicU32::new(0),
        running: Mutex::new(None),
        picture: IrqLock::new(None),
        assembler: Mutex::new(Assembler::new(0)),
        dead: AtomicBool::new(false),
        reading: AtomicBool::new(false),
        reader: AtomicBool::new(false),
    }));
    let desc: &'static CameraDesc =
        Box::leak(Box::new(CameraDesc { ctx: u as *const Uvc as *mut c_void, start: cam_start, stop: cam_stop, name }));
    let id = justdrv::camera_register(dev.id, desc);
    if id < 0 {
        return id;
    }
    u.camera.store(id as u32, Ordering::Relaxed);
    DEVICES.lock().push((dev.id, u as *const Uvc as usize));
    let formats: Vec<Kind> = u.stream.formats.iter().map(|f| f.kind).collect();
    let how = match u.stream.bulk {
        Some(ep) if u.stream.alternates.is_empty() => alloc::format!("bulk endpoint {ep:#04x}"),
        _ => alloc::format!("{} alternates", u.stream.alternates.len()),
    };
    justdrv::info!("camera {id}: UVC {:x}.{:02x}, formats {:?}, {how}", u.stream.uvc >> 8, u.stream.uvc & 0xFF, formats);
    OK
}

fn remove(device: u32) {
    let ptr = {
        let mut d = DEVICES.lock();
        let Some(i) = d.iter().position(|(id, _)| *id == device) else { return };
        d.remove(i).1
    };
    // SAFETY: the Uvc leaked in probe; it stays, as the kernel's camera
    // thread may still hold its descriptor.
    let u = unsafe { &*(ptr as *const Uvc) };
    u.dead.store(true, Ordering::Release);
    u.stop();
}
