//! USB sound devices: headsets, speakers, USB sound cards, microphones,
//! everything that follows the USB audio class (versions 1 and 2).
//!
//! The driver takes an audio streaming interface (`proto.rs` reads what it
//! offers) and registers it with the kernel: a sound output when its
//! endpoint is OUT, an input when it is IN. Plugged in, it takes the place
//! of the speakers or the microphone in use, as Bluetooth headphones do.
//! The kernel mixes and converts to the rate and channels the device
//! runs at; the driver only widens the samples (24 and 32 bits) and sets
//! the device's own volume to 0 dB, unmuted.
//!
//! Playing switches the interface to the format's alternate setting, sets
//! the rate (on the endpoint in UAC 1, on the clock source in UAC 2) and
//! has the host controller stream the isochronous endpoint: every service
//! interval it asks for a packet, which gets as many frames as the rate
//! says (the fractions carried over) or, on asynchronous devices with a
//! feedback endpoint, as many as the device asks for. The sound waits in a
//! ring between the kernel and the stream; with nothing in it the packets
//! carry silence. Draining plays the ring out and goes back to alternate
//! setting 0, which frees the bus bandwidth.
//!
//! Recording streams the IN endpoint the same way: its packets go into
//! the ring and the kernel reads them from there.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};
use justdrv::usb::*;
use justdrv::{AudioDesc, CaptureDesc, DeviceInfo, Event, IrqLock, Mutex, Status, E_GONE, E_IO, E_NODEV, OK};
use usbaudio_proto::{self as uac, Format, Pacer, Ring, Stream};

justdrv::driver! {
    name: "usbaudio",
    version: "1.0.0",
    probe: probe,
    remove: remove,
}

/// The ring between the kernel and the stream holds this much sound.
const RING_MS: u32 = 200;
/// TDs the host controller keeps queued (xhci: up to 32 per stream).
const QUEUED_PACKETS: u32 = 32;

/// What the isochronous callbacks share with the rest.
struct Shared {
    ring: Ring,
    pacer: Pacer,
    /// Packets sent with silence for want of sound.
    starved: u32,
    /// Frames sent or received since the stream started.
    frames: u64,
}

struct Audio {
    iface: &'static UsbInterface,
    stream: Stream,
    format: Format,
    rate: u32,
    high_speed: bool,
    /// Service interval of the data endpoint, in µs.
    period: u32,
    frame_bytes: usize,
    shared: IrqLock<Shared>,
    /// Room came free in the ring (playback) or sound came in (recording).
    progress: Event,
    running: Mutex<bool>,
    dead: AtomicBool,
}

static DEVICES: IrqLock<Vec<(u32, usize)>> = IrqLock::new(Vec::new());

impl Audio {
    /// A class request to the control interface (`entity` << 8 | the
    /// interface) or to an endpoint.
    fn request(&self, request_type: u8, request: u8, value: u16, index: u16, data: &mut [u8]) -> Result<usize, Status> {
        let setup = Setup::new(request_type, request, value, index, data.len() as u16);
        // SAFETY: the interface's own control function, with a buffer of
        // `length` bytes.
        let n = unsafe { (self.iface.control)(self.iface.ctx, &setup, data.as_mut_ptr(), 1000) };
        if n < 0 { Err(n) } else { Ok(n as usize) }
    }

    fn unit(&self, entity: u8) -> u16 {
        (entity as u16) << 8 | self.stream.control as u16
    }

    /// The device's own gain: 0 dB (or its loudest, if lower), unmuted.
    fn set_gain(&self) {
        let Some(f) = self.stream.feature.clone() else { return };
        let to_unit = TYPE_CLASS | RECIP_INTERFACE;
        for &ch in &f.mute {
            let _ = self.request(to_unit, uac::SET_CUR, (uac::FU_MUTE as u16) << 8 | ch as u16, self.unit(f.unit), &mut [0]);
        }
        for &ch in &f.volume {
            let value = (uac::FU_VOLUME as u16) << 8 | ch as u16;
            // The range, in 1/256 dB.
            let (min, max) = if self.stream.uac2 {
                let mut r = [0u8; 8];
                match self.request(DIR_IN | to_unit, uac::UAC2_RANGE, value, self.unit(f.unit), &mut r) {
                    Ok(8) => (i16::from_le_bytes([r[2], r[3]]), i16::from_le_bytes([r[4], r[5]])),
                    _ => (i16::MIN, i16::MAX),
                }
            } else {
                let mut lo = [0u8; 2];
                let mut hi = [0u8; 2];
                let a = self.request(DIR_IN | to_unit, uac::GET_MIN, value, self.unit(f.unit), &mut lo);
                let b = self.request(DIR_IN | to_unit, uac::GET_MAX, value, self.unit(f.unit), &mut hi);
                match (a, b) {
                    (Ok(2), Ok(2)) => (i16::from_le_bytes(lo), i16::from_le_bytes(hi)),
                    _ => (i16::MIN, i16::MAX),
                }
            };
            let target = 0i16.clamp(min.min(max), max);
            let _ = self.request(to_unit, uac::SET_CUR, value, self.unit(f.unit), &mut target.to_le_bytes());
        }
    }

    /// Tells the device the rate (after the alternate setting, as UAC 1
    /// wants it).
    fn set_rate(&self) {
        let st = if self.stream.uac2 {
            let Some(clock) = self.stream.clock else { return };
            self.request(TYPE_CLASS | RECIP_INTERFACE, uac::SET_CUR, (uac::SAMPLING_FREQ as u16) << 8, self.unit(clock), &mut self.rate.to_le_bytes())
        } else if self.format.freq_control {
            let r = self.rate.to_le_bytes();
            self.request(TYPE_CLASS | RECIP_ENDPOINT, uac::SET_CUR, (uac::SAMPLING_FREQ as u16) << 8, self.format.endpoint as u16, &mut [r[0], r[1], r[2]])
        } else {
            return;
        };
        if let Err(e) = st {
            justdrv::warn!("the rate {} Hz was refused ({e})", self.rate);
        }
    }

    fn set_alternate(&self, alt: u8) -> Status {
        // SAFETY: the interface's own function.
        unsafe { (self.iface.set_alternate)(self.iface.ctx, self.iface.number, alt) }
    }

    fn ctx(&self) -> *mut c_void {
        self as *const Audio as *mut c_void
    }

    fn nominal(&self) -> u32 {
        uac::nominal_q16(self.rate, self.period)
    }

    /// Starts the stream.
    fn start(&self) -> Status {
        if self.dead.load(Ordering::Acquire) {
            return E_GONE;
        }
        let mut running = self.running.lock();
        if *running {
            return OK;
        }
        let st = self.set_alternate(self.format.alt);
        if st != OK {
            justdrv::warn!("alternate setting {} refused ({st})", self.format.alt);
            return st;
        }
        self.set_rate();
        {
            let mut s = self.shared.lock();
            s.pacer = Pacer::new(self.nominal());
            s.starved = 0;
            s.frames = 0;
            if self.stream.capture {
                s.ring.clear();
            }
        }
        let ep = self.format.endpoint;
        // SAFETY: the interface's own functions; `self` is never freed.
        let st = unsafe {
            if self.stream.capture {
                (self.iface.iso_start)(self.iface.ctx, ep, captured, self.ctx())
            } else {
                (self.iface.iso_out_start)(self.iface.ctx, ep, fill, self.ctx())
            }
        };
        if st != OK {
            justdrv::warn!("streaming endpoint {ep:#04x} failed ({st})");
            self.set_alternate(0);
            return st;
        }
        if let Some(fb) = self.format.feedback {
            // SAFETY: as above.
            let st = unsafe { (self.iface.iso_start)(self.iface.ctx, fb, feedback, self.ctx()) };
            if st != OK {
                justdrv::warn!("feedback endpoint {fb:#04x} failed ({st}): playing at the nominal rate");
            }
        }
        *running = true;
        OK
    }

    fn stop(&self) {
        let mut running = self.running.lock();
        if !*running {
            return;
        }
        *running = false;
        // SAFETY: the interface's own functions; they wait for a callback
        // that runs.
        unsafe {
            (self.iface.poll_stop)(self.iface.ctx, self.format.endpoint);
            if let Some(fb) = self.format.feedback {
                (self.iface.poll_stop)(self.iface.ctx, fb);
            }
        }
        let starved = {
            let mut s = self.shared.lock();
            s.ring.clear();
            s.starved
        };
        if starved > 0 {
            justdrv::debug!("{starved} packets went out with silence");
        }
        if !self.dead.load(Ordering::Acquire) {
            self.set_alternate(0);
        }
    }

    /// Frames queued in the host controller, not played yet.
    fn in_flight(&self) -> usize {
        (self.rate as u64 * QUEUED_PACKETS as u64 * self.period as u64 / 1_000_000) as usize
    }

    fn write(&self, samples: &[i16]) -> Status {
        if self.dead.load(Ordering::Acquire) {
            return E_GONE;
        }
        let st = self.start();
        if st != OK {
            return st;
        }
        let mut bytes = Vec::with_capacity(samples.len() * self.format.subframe as usize);
        uac::encode(samples, self.format.subframe, &mut bytes);
        let mut at = 0;
        let mut waited = 0;
        while at < bytes.len() {
            at += self.shared.lock().ring.push(&bytes[at..]);
            if at < bytes.len() {
                if self.dead.load(Ordering::Acquire) {
                    return E_GONE;
                }
                if !self.progress.wait(100) {
                    waited += 100;
                    // The stream does not move: drop the sound rather
                    // than hold up the mixer.
                    if waited >= 1000 {
                        justdrv::warn!("the device takes no sound: dropped");
                        return E_IO;
                    }
                }
            }
        }
        OK
    }

    fn drain(&self) {
        if !*self.running.lock() {
            return;
        }
        let start = justdrv::time_ms();
        let limit = RING_MS as u64 * 2 + 500;
        while !self.shared.lock().ring.is_empty() && justdrv::time_ms().saturating_sub(start) < limit {
            if self.dead.load(Ordering::Acquire) {
                break;
            }
            self.progress.wait(20);
        }
        // What the host controller holds plays too.
        justdrv::sleep_ms(QUEUED_PACKETS as u64 * self.period as u64 / 1000 + 2);
        self.stop();
    }

    fn queued(&self) -> usize {
        if !*self.running.lock() {
            return 0;
        }
        self.shared.lock().ring.len() / self.frame_bytes + self.in_flight()
    }

    /// Recording: up to `frames` frames into `out`.
    fn read(&self, out: &mut [i16], frames: usize) -> usize {
        if !*self.running.lock() || self.dead.load(Ordering::Acquire) {
            return 0;
        }
        if self.shared.lock().ring.len() < self.frame_bytes {
            self.progress.wait(20);
        }
        let mut raw = alloc::vec![0u8; frames * self.frame_bytes];
        let n = {
            let mut s = self.shared.lock();
            let whole = s.ring.len() / self.frame_bytes * self.frame_bytes;
            let n = whole.min(raw.len());
            s.ring.pop(&mut raw[..n])
        };
        let mut samples = Vec::with_capacity(n / self.format.subframe as usize);
        uac::decode(&raw[..n], self.format.subframe, &mut samples);
        let k = samples.len().min(out.len());
        out[..k].copy_from_slice(&samples[..k]);
        n / self.frame_bytes
    }
}

/// The next OUT packet: the frames the pacer says, from the ring, silence
/// for what is missing.
unsafe extern "C" fn fill(ctx: *mut c_void, data: *mut u8, capacity: u32) -> u32 {
    // SAFETY: ctx is the leaked Audio; data holds `capacity` bytes.
    let a = unsafe { &*(ctx as *const Audio) };
    let out = unsafe { core::slice::from_raw_parts_mut(data, capacity as usize) };
    let fb = a.frame_bytes as u32;
    let mut s = a.shared.lock();
    let frames = s.pacer.next(capacity / fb);
    let want = (frames * fb) as usize;
    let got = s.ring.pop(&mut out[..want]);
    if got < want {
        out[got..want].fill(0);
        if got == 0 && s.frames > 0 {
            s.starved += 1;
        }
    }
    s.frames += frames as u64;
    drop(s);
    a.progress.signal();
    want as u32
}

/// A packet of recorded sound.
unsafe extern "C" fn captured(ctx: *mut c_void, data: *const u8, len: u32) {
    // SAFETY: ctx is the leaked Audio; data holds `len` bytes.
    let a = unsafe { &*(ctx as *const Audio) };
    let data = unsafe { core::slice::from_raw_parts(data, len as usize) };
    let whole = data.len() / a.frame_bytes * a.frame_bytes;
    let mut s = a.shared.lock();
    // Nobody reads fast enough: the oldest sound goes.
    let room = s.ring.room();
    if room < whole {
        let drop_bytes = (whole - room).div_ceil(a.frame_bytes) * a.frame_bytes;
        s.ring.skip(drop_bytes);
    }
    s.ring.push(&data[..whole]);
    s.frames += (whole / a.frame_bytes) as u64;
    drop(s);
    a.progress.signal();
}

/// The device says how fast it plays.
unsafe extern "C" fn feedback(ctx: *mut c_void, data: *const u8, len: u32) {
    // SAFETY: ctx is the leaked Audio; data holds `len` bytes.
    let a = unsafe { &*(ctx as *const Audio) };
    let data = unsafe { core::slice::from_raw_parts(data, len as usize) };
    if let Some(q) = uac::feedback_q16(data, a.high_speed, a.period, a.nominal()) {
        a.shared.lock().pacer.q16 = q;
    }
}

unsafe extern "C" fn audio_write(ctx: *mut c_void, samples: *const i16, frames: usize) -> Status {
    // SAFETY: ctx is the leaked Audio; samples hold frames x channels.
    let a = unsafe { &*(ctx as *const Audio) };
    let samples = unsafe { core::slice::from_raw_parts(samples, frames * a.format.channels as usize) };
    a.write(samples)
}

unsafe extern "C" fn audio_drain(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Audio.
    unsafe { &*(ctx as *const Audio) }.drain();
    OK
}

unsafe extern "C" fn audio_queued(ctx: *mut c_void) -> usize {
    // SAFETY: ctx is the leaked Audio.
    unsafe { &*(ctx as *const Audio) }.queued()
}

unsafe extern "C" fn capture_onoff(ctx: *mut c_void, on: u32) -> Status {
    // SAFETY: ctx is the leaked Audio.
    let a = unsafe { &*(ctx as *const Audio) };
    if on != 0 {
        a.start()
    } else {
        a.stop();
        OK
    }
}

unsafe extern "C" fn capture_read(ctx: *mut c_void, samples: *mut i16, frames: usize) -> Status {
    // SAFETY: ctx is the leaked Audio; samples has room for frames x
    // channels.
    let a = unsafe { &*(ctx as *const Audio) };
    let out = unsafe { core::slice::from_raw_parts_mut(samples, frames * a.format.channels as usize) };
    a.read(out, frames) as Status
}

/// The product name from the device descriptor.
fn product_name(iface: &UsbInterface) -> Option<String> {
    let mut dd = [0u8; 18];
    let get = Setup::get_descriptor(DESC_DEVICE, 0, 18);
    // SAFETY: the interface's own control function and an 18-byte buffer.
    if unsafe { (iface.control)(iface.ctx, &get, dd.as_mut_ptr(), 1000) } < 18 {
        return None;
    }
    let d = DeviceDescriptor::parse(&dd)?;
    if d.product_string == 0 {
        return None;
    }
    let mut s = [0u8; 255];
    // English (US).
    let get = Setup::new(DIR_IN, REQ_GET_DESCRIPTOR, (DESC_STRING as u16) << 8 | d.product_string as u16, 0x0409, 255);
    // SAFETY: as above, with a 255-byte buffer.
    let n = unsafe { (iface.control)(iface.ctx, &get, s.as_mut_ptr(), 1000) };
    if n <= 2 {
        return None;
    }
    let mut name = [0u8; 64];
    let len = decode_string(&s[..n as usize], &mut name);
    (len > 0).then(|| String::from_utf8_lossy(&name[..len]).into_owned())
}

/// UAC 2: the rates the stream's clock runs at.
fn clock_ranges(iface: &UsbInterface, stream: &Stream) -> Vec<(u32, u32, u32)> {
    let Some(clock) = stream.clock else { return Vec::new() };
    let index = (clock as u16) << 8 | stream.control as u16;
    let value = (uac::SAMPLING_FREQ as u16) << 8;
    let ask = |len: usize| -> Option<Vec<u8>> {
        let mut b = alloc::vec![0u8; len];
        let setup = Setup::new(DIR_IN | TYPE_CLASS | RECIP_INTERFACE, uac::UAC2_RANGE, value, index, len as u16);
        // SAFETY: the interface's own control function and `len` bytes.
        let n = unsafe { (iface.control)(iface.ctx, &setup, b.as_mut_ptr(), 1000) };
        (n >= 2).then(|| {
            b.truncate(n as usize);
            b
        })
    };
    let Some(head) = ask(2) else { return Vec::new() };
    let count = u16::from_le_bytes([head[0], head[1]]) as usize;
    ask(2 + count.min(64) * 12).map(|b| uac::parse_ranges(&b)).unwrap_or_default()
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.interface == 0 || dev.class != uac::CLASS_AUDIO || dev.subclass != uac::SUBCLASS_STREAMING {
        return E_NODEV;
    }
    // SAFETY: the host controller driver keeps the interface alive while
    // the device exists.
    let iface: &'static UsbInterface = unsafe { &*(dev.interface as *const UsbInterface) };
    // SAFETY: as above.
    let config = unsafe { iface.config() };
    let Some(stream) = uac::parse(config, iface.number) else {
        justdrv::info!("audio interface {} has no PCM format this driver takes", iface.number);
        return E_NODEV;
    };
    // The format and the rate.
    let ranges = if stream.uac2 { clock_ranges(iface, &stream) } else { Vec::new() };
    let (format, rate) = if stream.uac2 {
        let Some(f) = uac::choose(&stream.formats, |_| true) else { return E_NODEV };
        let rate = if ranges.is_empty() {
            48_000
        } else {
            let all: Vec<u32> = ranges.iter().flat_map(|r| [r.0, r.1]).collect();
            uac::pick_rate(|r| uac::ranges_have_rate(&ranges, r), &all).unwrap_or(48_000)
        };
        (f.clone(), rate)
    } else {
        let ok = |f: &Format| uac::PREFERRED_RATES.iter().any(|&r| uac::format_has_rate(f, r));
        let Some(f) = uac::choose(&stream.formats, ok) else { return E_NODEV };
        let mut all = f.rates.clone();
        if let Some((lo, hi)) = f.range {
            all.extend([lo, hi]);
        }
        let Some(rate) = uac::pick_rate(|r| uac::format_has_rate(f, r), &all) else { return E_NODEV };
        (f.clone(), rate)
    };
    let high_speed = iface.speed >= SPEED_HIGH;
    let period = uac::period_us(high_speed, format.interval);
    let frame_bytes = format.channels as usize * format.subframe as usize;
    let ring_bytes = (rate * RING_MS / 1000) as usize * frame_bytes;
    let capture = stream.capture;
    let a: &'static Audio = Box::leak(Box::new(Audio {
        iface,
        rate,
        high_speed,
        period,
        frame_bytes,
        shared: IrqLock::new(Shared { ring: Ring::new(ring_bytes), pacer: Pacer::new(0), starved: 0, frames: 0 }),
        progress: Event::new(),
        running: Mutex::new(false),
        dead: AtomicBool::new(false),
        format,
        stream,
    }));
    a.set_gain();

    let product = product_name(iface).unwrap_or_else(|| String::from("USB audio"));
    let what = match (capture, a.stream.far_end) {
        (true, _) => "microphone",
        (false, 0x0302) => "headphones",
        (false, 0x0402..=0x0405) => "headset",
        (false, 0x0301) => "speaker",
        _ => "output",
    };
    let label = alloc::format!("{product}, {what}");
    let name = justdrv::model_name(&label);
    let fmt = &a.format;
    let how = alloc::format!(
        "UAC {}, {} Hz, {} channels, {} bits, alternate {}, endpoint {:#04x}{}",
        if a.stream.uac2 { 2 } else { 1 },
        rate,
        fmt.channels,
        fmt.bits,
        fmt.alt,
        fmt.endpoint,
        match fmt.feedback {
            Some(f) => alloc::format!(", feedback {f:#04x}"),
            None => String::new(),
        }
    );
    let n = if capture {
        let desc: &'static CaptureDesc = Box::leak(Box::new(CaptureDesc {
            ctx: a.ctx(),
            rate,
            channels: fmt.channels as u32,
            capture: capture_onoff,
            read: capture_read,
            name,
        }));
        justdrv::capture_register(dev.id, desc)
    } else {
        let desc: &'static AudioDesc = Box::leak(Box::new(AudioDesc {
            ctx: a.ctx(),
            rate,
            channels: fmt.channels as u32,
            write: audio_write,
            drain: audio_drain,
            name,
        }));
        let n = justdrv::audio_register(dev.id, desc);
        justdrv::audio_queued(n, audio_queued);
        n
    };
    if n < 0 {
        return n;
    }
    DEVICES.lock().push((dev.id, a as *const Audio as usize));
    justdrv::info!("{} {n}: {label}: {how}", if capture { "mic" } else { "audio" });
    OK
}

fn remove(device: u32) {
    let ptr = {
        let mut d = DEVICES.lock();
        let Some(i) = d.iter().position(|(id, _)| *id == device) else { return };
        d.remove(i).1
    };
    // SAFETY: the Audio leaked in probe; it stays, as the kernel's mixer
    // may still hold its descriptor.
    let a = unsafe { &*(ptr as *const Audio) };
    a.dead.store(true, Ordering::Release);
    a.progress.signal();
    a.stop();
}
