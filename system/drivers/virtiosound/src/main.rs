//! virtio sound driver: the card's first output and first input that take
//! 16-bit samples.
//!
//! Sound goes in messages of 10 ms. A message belongs to the device from
//! when it is queued until it comes back, so an output only queues whole
//! ones (or the last, filled with silence) and an input copies each one out
//! before queueing it again.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use core::ffi::c_void;
use justdrv::{AudioDesc, CaptureDesc, DeviceInfo, Dma, Event, Mutex, Status, E_IO, E_NODEV, E_NOMEM, OK};
use justvirtio::{Queue, Virtio, DESC_NEXT, DESC_WRITE};

justdrv::driver! {
    name: "virtiosound",
    version: "1.0.0",
    probe: probe,
}

// Device configuration.
const CFG_STREAMS: usize = 4;

const CONTROL_QUEUE: u16 = 0;
const EVENT_QUEUE: u16 = 1;
const TX_QUEUE: u16 = 2;
const RX_QUEUE: u16 = 3;

const PCM_INFO: u32 = 0x0100;
const PCM_SET_PARAMS: u32 = 0x0101;
const PCM_PREPARE: u32 = 0x0102;
const PCM_RELEASE: u32 = 0x0103;
const PCM_START: u32 = 0x0104;
const PCM_STOP: u32 = 0x0105;
const STATUS_OK: u32 = 0x8000;

const INFO_BYTES: usize = 32;
const FORMAT_S16: u8 = 5;
/// The rates the kernel is happiest with first, with their virtio numbers.
const RATES: [(u32, u8); 7] = [(48_000, 7), (44_100, 6), (96_000, 10), (32_000, 5), (22_050, 4), (16_000, 3), (8_000, 1)];

/// Most messages of a stream: 160 ms of sound.
const MESSAGES: usize = 16;
/// Where the answers start in the control page.
const ANSWER_AT: usize = 2048;

struct Control {
    queue: Queue,
    mem: Dma,
}

impl Control {
    /// Sends the `bytes` of the request in the page and waits for its
    /// answer, with room for `room` bytes. True if the device agreed.
    fn send(&mut self, vio: &Virtio, bytes: usize, room: usize) -> bool {
        self.mem.write::<u32>(ANSWER_AT, 0);
        self.queue.desc(0, self.mem.phys(), bytes as u32, DESC_NEXT, 1);
        self.queue.desc(1, self.mem.phys() + ANSWER_AT as u64, room as u32, DESC_WRITE, 0);
        self.queue.publish(0);
        vio.notify(&self.queue);
        justdrv::wait_until(1000, || self.queue.take_used().is_some()) && self.mem.read::<u32>(ANSWER_AT) == STATUS_OK
    }

    fn stream(&mut self, vio: &Virtio, command: u32, id: u32) -> bool {
        self.mem.write::<u32>(0, command);
        self.mem.write::<u32>(4, id);
        self.send(vio, 8, 4)
    }

    fn set_params(&mut self, vio: &Virtio, s: &Stream) -> bool {
        self.mem.write::<u32>(0, PCM_SET_PARAMS);
        self.mem.write::<u32>(4, s.id);
        self.mem.write::<u32>(8, (s.count * s.bytes) as u32);
        self.mem.write::<u32>(12, s.bytes as u32);
        self.mem.write::<u32>(16, 0);
        for (i, b) in [s.channels, FORMAT_S16, s.rate_code, 0].into_iter().enumerate() {
            self.mem.write::<u8>(20 + i, b);
        }
        self.send(vio, 24, 4)
    }
}

/// What a stream's messages are doing.
struct Flow {
    queue: Queue,
    /// Per message: the stream's number, then the device's answer.
    heads: Dma,
    data: Dma,
    /// Messages the device has.
    busy: usize,
    /// The next message to give it. They come back in order.
    next: usize,
    /// Bytes of that message already written (output) or, of the oldest one
    /// that came back, already read (input).
    part: usize,
    /// Input: messages back from the device and not read yet.
    full: usize,
    /// Prepared, and maybe started, on the device.
    open: bool,
    started: bool,
    /// The machine sleeps: the device is off.
    paused: bool,
}

struct Stream {
    id: u32,
    input: bool,
    rate: u32,
    rate_code: u8,
    channels: u8,
    /// Bytes of a frame and of a message; how many messages.
    frame: usize,
    bytes: usize,
    count: usize,
    flow: Mutex<Flow>,
    /// Signalled when messages come back.
    progress: Event,
}

struct Device {
    vio: &'static Virtio,
    features: u64,
    control: Mutex<Control>,
    event: Mutex<Queue>,
    output: Option<Stream>,
    input: Option<Stream>,
}

impl Stream {
    /// Gives the next message to the device.
    fn publish(&self, vio: &Virtio, f: &mut Flow) {
        let i = f.next;
        let head = (i * 3) as u16;
        let (hdr, data) = (f.heads.phys() + (i * 16) as u64, f.data.phys() + (i * self.bytes) as u64);
        f.heads.write::<u32>(i * 16, self.id);
        f.heads.write::<u32>(i * 16 + 8, 0);
        f.queue.desc(head, hdr, 4, DESC_NEXT, head + 1);
        f.queue.desc(head + 1, data, self.bytes as u32, DESC_NEXT | if self.input { DESC_WRITE } else { 0 }, head + 2);
        f.queue.desc(head + 2, hdr + 8, 8, DESC_WRITE, 0);
        f.queue.publish(head);
        vio.notify(&f.queue);
        f.next = (i + 1) % self.count;
        f.busy += 1;
    }

    /// Takes back the messages the device is done with.
    fn collect(&self, f: &mut Flow) {
        while f.busy > 0 && f.queue.take_used().is_some() {
            f.busy -= 1;
            if self.input {
                f.full += 1;
            }
        }
    }

    /// Prepares the device for the stream, with no messages yet.
    fn open(&self, dev: &Device, f: &mut Flow) -> bool {
        if !f.open {
            let mut c = dev.control.lock();
            f.open = c.set_params(dev.vio, self) && c.stream(dev.vio, PCM_PREPARE, self.id);
            (f.next, f.part, f.full) = (0, 0, 0);
        }
        f.open
    }

    fn start(&self, dev: &Device, f: &mut Flow) -> bool {
        if !f.started {
            f.started = dev.control.lock().stream(dev.vio, PCM_START, self.id);
        }
        f.started
    }

    /// Stops the stream; the device gives every message back.
    fn close(&self, dev: &Device, f: &mut Flow) {
        if !f.open {
            return;
        }
        let mut c = dev.control.lock();
        if f.started {
            c.stream(dev.vio, PCM_STOP, self.id);
        }
        c.stream(dev.vio, PCM_RELEASE, self.id);
        justdrv::wait_until(500, || {
            self.collect(f);
            f.busy == 0
        });
        (f.open, f.started) = (false, false);
        (f.part, f.full) = (0, 0);
    }

    fn write(&self, dev: &Device, mut samples: &[u8]) -> Status {
        let mut f = self.flow.lock();
        let mut since = justdrv::time_ms();
        while !samples.is_empty() {
            if f.paused {
                return E_IO;
            }
            if !self.open(dev, &mut f) {
                return E_IO;
            }
            let before = f.busy;
            self.collect(&mut f);
            if f.busy == self.count {
                if !self.start(dev, &mut f) || justdrv::time_ms() - since > 1000 {
                    // The device doesn't play: from the start next time.
                    self.close(dev, &mut f);
                    return E_IO;
                }
                drop(f);
                self.progress.wait(5);
                f = self.flow.lock();
                continue;
            }
            if f.busy != before {
                since = justdrv::time_ms();
            }
            let n = samples.len().min(self.bytes - f.part);
            let at = f.next * self.bytes + f.part;
            f.data.as_mut_slice()[at..at + n].copy_from_slice(&samples[..n]);
            f.part += n;
            samples = &samples[n..];
            if f.part == self.bytes {
                f.part = 0;
                self.publish(dev.vio, &mut f);
                since = justdrv::time_ms();
            }
        }
        if f.busy > 0 && !self.start(dev, &mut f) {
            self.close(dev, &mut f);
            return E_IO;
        }
        OK
    }

    /// Plays what is queued to its end, then stops the device.
    fn drain(&self, dev: &Device) {
        let mut f = self.flow.lock();
        if !f.open || f.paused {
            return;
        }
        let start = justdrv::time_ms();
        while justdrv::time_ms() - start < 1000 {
            self.collect(&mut f);
            if f.part > 0 && f.busy < self.count {
                let at = f.next * self.bytes;
                let part = f.part;
                f.data.as_mut_slice()[at + part..at + self.bytes].fill(0);
                f.part = 0;
                self.publish(dev.vio, &mut f);
            }
            if f.busy == 0 || !self.start(dev, &mut f) {
                break;
            }
            drop(f);
            self.progress.wait(5);
            f = self.flow.lock();
            if f.paused || !f.open {
                return; // the machine went to sleep meanwhile
            }
        }
        self.close(dev, &mut f);
    }

    /// Frames the device has not played yet. Those of a message still being
    /// written don't count: only more sound, or the end, sends it.
    fn queued(&self) -> usize {
        let mut f = self.flow.lock();
        self.collect(&mut f);
        if f.started {
            f.busy * self.bytes / self.frame
        } else {
            0
        }
    }

    /// Starts recording, all the messages waiting for sound.
    fn record(&self, dev: &Device, f: &mut Flow) -> Status {
        if f.started {
            return OK;
        }
        if !self.open(dev, f) {
            return E_IO;
        }
        while f.busy < self.count {
            self.publish(dev.vio, f);
        }
        if !self.start(dev, f) {
            self.close(dev, f);
            return E_IO;
        }
        OK
    }

    /// Copies recorded sound to `out`, waiting for some 50 ms at most.
    fn read(&self, dev: &Device, out: &mut [u8]) -> usize {
        let start = justdrv::time_ms();
        loop {
            let mut f = self.flow.lock();
            let mut done = 0;
            if f.started && !f.paused {
                self.collect(&mut f);
                while f.full > 0 && done < out.len() {
                    // The oldest message is the next to give back.
                    let at = f.next * self.bytes + f.part;
                    let n = (out.len() - done).min(self.bytes - f.part);
                    out[done..done + n].copy_from_slice(&f.data.as_slice()[at..at + n]);
                    done += n;
                    f.part += n;
                    if f.part == self.bytes {
                        f.part = 0;
                        f.full -= 1;
                        self.publish(dev.vio, &mut f);
                    }
                }
            }
            drop(f);
            if done > 0 || justdrv::time_ms() - start >= 50 {
                return done;
            }
            self.progress.wait(5);
        }
    }
}

fn device(ctx: *mut c_void) -> &'static Device {
    // SAFETY: every callback's ctx is the leaked Device.
    unsafe { &*(ctx as *const Device) }
}

unsafe extern "C" fn audio_write(ctx: *mut c_void, samples: *const i16, frames: usize) -> Status {
    let d = device(ctx);
    let Some(s) = &d.output else { return E_NODEV };
    // SAFETY: the kernel passes `frames` whole frames.
    s.write(d, unsafe { core::slice::from_raw_parts(samples as *const u8, frames * s.frame) })
}

unsafe extern "C" fn audio_drain(ctx: *mut c_void) -> Status {
    let d = device(ctx);
    if let Some(s) = &d.output {
        s.drain(d);
    }
    OK
}

unsafe extern "C" fn audio_queued(ctx: *mut c_void) -> usize {
    device(ctx).output.as_ref().map_or(0, |s| s.queued())
}

unsafe extern "C" fn capture_onoff(ctx: *mut c_void, on: u32) -> Status {
    let d = device(ctx);
    let Some(s) = &d.input else { return E_NODEV };
    let mut f = s.flow.lock();
    if f.paused {
        return E_IO;
    }
    if on != 0 {
        return s.record(d, &mut f);
    }
    s.close(d, &mut f);
    OK
}

unsafe extern "C" fn capture_read(ctx: *mut c_void, samples: *mut i16, frames: usize) -> Status {
    let d = device(ctx);
    let Some(s) = &d.input else { return E_NODEV };
    // SAFETY: the kernel gives room for `frames` whole frames.
    let out = unsafe { core::slice::from_raw_parts_mut(samples as *mut u8, frames * s.frame) };
    (s.read(d, out) / s.frame) as Status
}

unsafe extern "C" fn irq(ctx: *mut c_void) {
    let d = device(ctx);
    // Reading the status register acknowledges the interrupt line.
    if d.vio.uses_msix() || d.vio.isr() & 1 != 0 {
        for s in [&d.output, &d.input].into_iter().flatten() {
            s.progress.signal();
        }
    }
}

/// Before sleep: the streams stop, then the device.
unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    let d = device(ctx);
    for s in [&d.output, &d.input].into_iter().flatten() {
        let mut f = s.flow.lock();
        let recording = s.input && f.started;
        s.close(d, &mut f);
        // A recording goes on after sleep.
        f.started = recording;
        f.paused = true;
    }
    d.vio.reset();
    OK
}

unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    let d = device(ctx);
    if d.vio.negotiate(d.features).is_none() {
        return E_IO;
    }
    d.vio.requeue(&mut d.control.lock().queue);
    d.vio.requeue(&mut d.event.lock());
    for s in [&d.output, &d.input].into_iter().flatten() {
        let mut f = s.flow.lock();
        d.vio.requeue(&mut f.queue);
        f.busy = 0;
    }
    d.control.lock().queue.quiet();
    d.vio.reroute();
    d.vio.ready();
    let mut st = OK;
    for s in [&d.output, &d.input].into_iter().flatten() {
        let mut f = s.flow.lock();
        f.paused = false;
        if core::mem::take(&mut f.started) {
            st = s.record(d, &mut f);
        }
    }
    st
}

/// The first stream in one direction that this driver can use, from the
/// descriptions of all `streams` in the control page.
fn find(infos: &[u8], input: bool, queue: &mut Option<Queue>) -> Option<Stream> {
    for (id, info) in infos.as_chunks::<INFO_BYTES>().0.iter().enumerate() {
        let word = |at: usize| u64::from_le_bytes(info[at..at + 8].try_into().unwrap_or_default());
        let (formats, rates, least, most) = (word(8), word(16), info[25], info[26]);
        if (info[24] == 1) != input || formats & 1 << FORMAT_S16 == 0 {
            continue;
        }
        let channels = match (least, most) {
            (0..=2, 2..) => 2,
            (0..=1, 1) => 1,
            _ => continue,
        };
        let Some(&(rate, rate_code)) = RATES.iter().find(|r| rates & 1 << r.1 != 0) else { continue };
        let count = MESSAGES.min(queue.as_ref()?.size as usize / 3);
        let frame = channels as usize * 2;
        let bytes = rate as usize / 100 * frame;
        let (Some(heads), Some(data)) = (Dma::new(MESSAGES * 16), Dma::new(count * bytes)) else { return None };
        if count < 2 {
            return None;
        }
        let queue = queue.take()?;
        let flow = Flow { queue, heads, data, busy: 0, next: 0, part: 0, full: 0, open: false, started: false, paused: false };
        return Some(Stream {
            id: id as u32,
            input,
            rate,
            rate_code,
            channels,
            frame,
            bytes,
            count,
            flow: Mutex::new(flow),
            progress: Event::new(),
        });
    }
    None
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.vendor != 0x1AF4 || dev.device != 0x1059 {
        return E_NODEV;
    }
    let Some(vio) = Virtio::open(dev) else {
        justdrv::warn!("no usable virtio registers");
        return E_IO;
    };
    let Some(features) = vio.negotiate(0) else { return E_IO };
    let max = MESSAGES as u16 * 4;
    let (Some(control), Some(event), mut tx, mut rx) =
        (vio.queue(CONTROL_QUEUE, 16), vio.queue(EVENT_QUEUE, 16), vio.queue(TX_QUEUE, max), vio.queue(RX_QUEUE, max))
    else {
        vio.set_status(justvirtio::STATUS_FAILED);
        return E_IO;
    };
    let Some(mem) = Dma::new(4096) else {
        vio.reset();
        return E_NOMEM;
    };
    control.quiet();
    let vio: &'static Virtio = Box::leak(Box::new(vio));
    vio.ready();

    // The answer is a status, then the streams' descriptions.
    let streams = (vio.config32(CFG_STREAMS) as usize).min((4096 - ANSWER_AT - 4) / INFO_BYTES);
    let mut control = Control { queue: control, mem };
    for (i, v) in [PCM_INFO, 0, streams as u32, INFO_BYTES as u32].into_iter().enumerate() {
        control.mem.write::<u32>(i * 4, v);
    }
    if streams == 0 || !control.send(vio, 16, 4 + streams * INFO_BYTES) {
        justdrv::warn!("no streams");
        vio.reset();
        return E_IO;
    }
    let infos = control.mem.as_slice()[ANSWER_AT + 4..ANSWER_AT + 4 + streams * INFO_BYTES].to_vec();
    let (output, input) = (find(&infos, false, &mut tx), find(&infos, true, &mut rx));
    // The device knows the memory of a queue nobody uses, too.
    core::mem::forget((tx, rx));
    if output.is_none() && input.is_none() {
        justdrv::warn!("no stream of 16-bit samples");
        vio.reset();
        return E_NODEV;
    }

    let d: &'static Device =
        Box::leak(Box::new(Device { vio, features, control: Mutex::new(control), event: Mutex::new(event), output, input }));
    let ctx = d as *const Device as *mut c_void;
    // Without interrupts the streams look for themselves every 5 ms.
    vio.attach_irq(dev, irq, ctx);
    if let Some(s) = &d.output {
        let name = justdrv::model_name("virtio sound");
        let desc: &'static AudioDesc =
            Box::leak(Box::new(AudioDesc { ctx, rate: s.rate, channels: s.channels as u32, write: audio_write, drain: audio_drain, name }));
        let n = justdrv::audio_register(dev.id, desc);
        justdrv::audio_queued(n, audio_queued);
    }
    if let Some(s) = &d.input {
        let name = justdrv::model_name("virtio sound, mic");
        let desc: &'static CaptureDesc = Box::leak(Box::new(CaptureDesc {
            ctx,
            rate: s.rate,
            channels: s.channels as u32,
            capture: capture_onoff,
            read: capture_read,
            name,
        }));
        justdrv::capture_register(dev.id, desc);
    }
    justdrv::power_hooks(dev.id, ctx, Some(suspend), resume);
    OK
}
