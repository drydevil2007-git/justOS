//! virtio input driver: the mouse, the tablet and the touch screen of a
//! virtual machine (QEMU's virtio-mouse, virtio-tablet and
//! virtio-multitouch).
//!
//! The device sends Linux input events (type, code, value) in 8-byte
//! buffers on queue 0, a frame of them ended by a sync. Each frame becomes
//! the kernel's events: relative motion and the wheel, an absolute
//! position scaled to the screen, the buttons. On a touch screen the first
//! finger is the pointer and its touching the left button, as on a HID
//! touch screen; the kernel makes a long touch the right one.
//!
//! Keyboards (virtio-keyboard) are left to the PS/2 and USB keyboards.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};
use justdrv::{DeviceInfo, Dma, IrqLock, Status, ABS_MAX, AXIS_TOUCH, AXIS_WHEEL, AXIS_X, AXIS_Y, E_IO, E_NODEV, E_NOMEM, OK};
use justdrv::{INPUT_ABS, INPUT_BUTTON, INPUT_REL};
use justvirtio::{Queue, Virtio, DESC_WRITE};

justdrv::driver! {
    name: "virtioinput",
    version: "1.1.0",
    probe: probe,
}

const EVENTS: u16 = 64;
const EVENT_SIZE: usize = 8;

// The configuration: what to read is chosen with `select` and `subsel`,
// the answer is `size` bytes at `data`.
const CFG_SELECT: usize = 0;
const CFG_SUBSEL: usize = 1;
const CFG_SIZE: usize = 2;
const CFG_DATA: usize = 8;
const SEL_NAME: u8 = 0x01;
const SEL_EV_BITS: u8 = 0x11;
const SEL_ABS_INFO: u8 = 0x12;

// Linux input event types and codes.
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_TOUCH: u16 = 0x14A;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_MT_SLOT: u16 = 0x2F;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

/// An absolute axis's range.
#[derive(Clone, Copy)]
struct Range {
    min: i32,
    max: i32,
}

impl Range {
    fn read(vio: &Virtio, axis: u16) -> Range {
        vio.set_config8(CFG_SELECT, SEL_ABS_INFO);
        vio.set_config8(CFG_SUBSEL, axis as u8);
        if vio.config8(CFG_SIZE) < 8 {
            return Range { min: 0, max: ABS_MAX };
        }
        let min = vio.config32(CFG_DATA) as i32;
        let max = vio.config32(CFG_DATA + 4) as i32;
        Range { min, max: max.max(min + 1) }
    }

    /// A value scaled to `0..=ABS_MAX`.
    fn scale(&self, v: i32) -> i32 {
        ((v.clamp(self.min, self.max) - self.min) as i64 * ABS_MAX as i64 / (self.max - self.min) as i64) as i32
    }
}

/// What the events of the frame under way have said so far.
#[derive(Default)]
struct Frame {
    dx: i32,
    dy: i32,
    wheel: i32,
    hwheel: i32,
    /// The position (raw), changed in this frame.
    x: Option<i32>,
    y: Option<i32>,
    /// Left, right, middle as bits 0..=2.
    buttons: u8,
    /// The multi-touch slot the events are about.
    slot: i32,
    /// The first finger (slot 0) touches; `BTN_TOUCH` on a single-touch
    /// screen.
    touching: bool,
    /// The device has said anything about touches.
    touch: bool,
}

struct Input {
    vio: Virtio,
    events: IrqLock<Queue>,
    count: u16,
    bufs: Dma,
    device: u32,
    abs: (Range, Range),
    mt: (Range, Range),
    frame: IrqLock<Frame>,
    /// What was last sent: buttons and whether a finger touched.
    sent: IrqLock<(u8, bool)>,
    has_irq: AtomicBool,
    features: u64,
    paused: AtomicBool,
}

impl Input {
    fn fill(&self, q: &mut Queue) {
        for i in 0..self.count {
            q.desc(i, self.bufs.phys() + (i as usize * EVENT_SIZE) as u64, EVENT_SIZE as u32, DESC_WRITE, 0);
            q.publish(i);
        }
    }

    fn receive(&self) {
        if self.paused.load(Ordering::Acquire) {
            return;
        }
        let mut q = self.events.lock();
        let mut returned = false;
        while let Some((id, len)) = q.take_used() {
            if id >= self.count {
                continue;
            }
            if len as usize >= EVENT_SIZE {
                let at = id as usize * EVENT_SIZE;
                let b = &self.bufs.as_slice()[at..at + EVENT_SIZE];
                let kind = u16::from_le_bytes([b[0], b[1]]);
                let code = u16::from_le_bytes([b[2], b[3]]);
                let value = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                self.event(kind, code, value);
            }
            q.publish(id);
            returned = true;
        }
        if returned {
            self.vio.notify(&q);
        }
    }

    fn event(&self, kind: u16, code: u16, value: i32) {
        let mut f = self.frame.lock();
        match (kind, code) {
            (EV_REL, REL_X) => f.dx += value,
            (EV_REL, REL_Y) => f.dy += value,
            (EV_REL, REL_WHEEL) => f.wheel += value,
            (EV_REL, REL_HWHEEL) => f.hwheel += value,
            (EV_ABS, ABS_X) => f.x = Some(self.abs.0.scale(value)),
            (EV_ABS, ABS_Y) => f.y = Some(self.abs.1.scale(value)),
            (EV_ABS, ABS_MT_SLOT) => f.slot = value,
            (EV_ABS, ABS_MT_TRACKING_ID) if f.slot == 0 => {
                f.touch = true;
                f.touching = value >= 0;
            }
            (EV_ABS, ABS_MT_POSITION_X) if f.slot == 0 => f.x = Some(self.mt.0.scale(value)),
            (EV_ABS, ABS_MT_POSITION_Y) if f.slot == 0 => f.y = Some(self.mt.1.scale(value)),
            (EV_KEY, BTN_TOUCH) => {
                f.touch = true;
                f.touching = value != 0;
            }
            (EV_KEY, BTN_LEFT | BTN_RIGHT | BTN_MIDDLE) => {
                let bit = match code {
                    BTN_LEFT => 1,
                    BTN_RIGHT => 2,
                    _ => 4,
                };
                if value != 0 {
                    f.buttons |= bit;
                } else {
                    f.buttons &= !bit;
                }
            }
            (EV_SYN, SYN_REPORT) => {
                let (dx, dy, wheel, hwheel, x, y) = (f.dx, f.dy, f.wheel, f.hwheel, f.x.take(), f.y.take());
                (f.dx, f.dy, f.wheel, f.hwheel) = (0, 0, 0, 0);
                // A finger is the left button.
                let buttons = f.buttons | (f.touch && f.touching) as u8;
                let touch = f.touch.then_some(f.touching);
                drop(f);
                if hwheel != 0 {
                    // Linux's horizontal wheel counts right, as the ABI's.
                    justdrv::input_event(self.device, INPUT_REL, justdrv::AXIS_HWHEEL, hwheel);
                }
                self.send(dx, dy, wheel, x, y, buttons, touch);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn send(&self, dx: i32, dy: i32, wheel: i32, x: Option<i32>, y: Option<i32>, buttons: u8, touch: Option<bool>) {
        let dev = self.device;
        if dx != 0 {
            justdrv::input_event(dev, INPUT_REL, AXIS_X, dx);
        }
        if dy != 0 {
            justdrv::input_event(dev, INPUT_REL, AXIS_Y, dy);
        }
        if wheel != 0 {
            // Linux wheels count up away from the user; screens scroll down.
            justdrv::input_event(dev, INPUT_REL, AXIS_WHEEL, -wheel);
        }
        if let Some(x) = x {
            justdrv::input_event(dev, INPUT_ABS, AXIS_X, x);
        }
        if let Some(y) = y {
            justdrv::input_event(dev, INPUT_ABS, AXIS_Y, y);
        }
        let mut sent = self.sent.lock();
        if let Some(t) = touch {
            if t != sent.1 || x.is_some() || y.is_some() {
                justdrv::input_event(dev, INPUT_ABS, AXIS_TOUCH, t as i32);
            }
            sent.1 = t;
        }
        let changed = sent.0 ^ buttons;
        sent.0 = buttons;
        drop(sent);
        for b in 0..3 {
            if changed & (1 << b) != 0 {
                justdrv::input_event(dev, INPUT_BUTTON, b, (buttons >> b & 1) as i32);
            }
        }
    }
}

/// The device's name, from its configuration.
fn name(vio: &Virtio) -> String {
    vio.set_config8(CFG_SELECT, SEL_NAME);
    vio.set_config8(CFG_SUBSEL, 0);
    let n = (vio.config8(CFG_SIZE) as usize).min(128);
    (0..n).map(|i| vio.config8(CFG_DATA + i)).filter(|b| b.is_ascii_graphic() || *b == b' ').map(|b| b as char).collect()
}

/// Whether the device sends events of `kind` (and, with `code`, that one).
fn sends(vio: &Virtio, kind: u16, code: Option<u16>) -> bool {
    vio.set_config8(CFG_SELECT, SEL_EV_BITS);
    vio.set_config8(CFG_SUBSEL, kind as u8);
    let size = vio.config8(CFG_SIZE) as usize;
    match code {
        None => size > 0,
        Some(c) => (c as usize / 8) < size && vio.config8(CFG_DATA + c as usize / 8) & (1 << (c % 8)) != 0,
    }
}

unsafe extern "C" fn irq(ctx: *mut c_void) {
    // SAFETY: the leaked Input.
    let me = unsafe { &*(ctx as *const Input) };
    if !me.vio.uses_msix() && me.vio.isr() == 0 {
        return; // not ours (shared line)
    }
    me.receive();
}

unsafe extern "C" fn poller(ctx: *mut c_void) {
    // SAFETY: the leaked Input.
    let me = unsafe { &*(ctx as *const Input) };
    loop {
        me.receive();
        // Interrupts can be routed wrongly: poll anyway, often enough for
        // a pointer without them.
        justdrv::sleep_ms(if me.has_irq.load(Ordering::Relaxed) { 50 } else { 8 });
    }
}

unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    // SAFETY: the leaked Input.
    let me = unsafe { &*(ctx as *const Input) };
    me.paused.store(true, Ordering::Release);
    drop(me.events.lock());
    me.vio.reset();
    OK
}

unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    // SAFETY: the leaked Input.
    let me = unsafe { &*(ctx as *const Input) };
    if me.vio.negotiate(me.features).is_none() {
        return E_IO;
    }
    {
        let mut q = me.events.lock();
        me.vio.requeue(&mut q);
        me.fill(&mut q);
    }
    *me.frame.lock() = Frame::default();
    me.vio.reroute();
    me.vio.ready();
    me.vio.notify(&me.events.lock());
    me.paused.store(false, Ordering::Release);
    OK
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.vendor != 0x1AF4 || dev.device != 0x1052 {
        return E_NODEV;
    }
    let Some(vio) = Virtio::open(dev) else {
        justdrv::warn!("no usable virtio registers");
        return E_IO;
    };
    let Some(features) = vio.negotiate(0) else { return E_IO };
    let label = name(&vio);
    // A keyboard only: nothing for this driver.
    if !sends(&vio, EV_REL, None) && !sends(&vio, EV_ABS, None) {
        justdrv::info!("{label}: a keyboard, left alone");
        vio.set_status(justvirtio::STATUS_FAILED);
        return E_NODEV;
    }
    let what = if sends(&vio, EV_ABS, Some(ABS_MT_SLOT)) || sends(&vio, EV_KEY, Some(BTN_TOUCH)) {
        "touch screen"
    } else if sends(&vio, EV_ABS, None) {
        "tablet"
    } else {
        "mouse"
    };
    let abs = (Range::read(&vio, ABS_X), Range::read(&vio, ABS_Y));
    let mt = (Range::read(&vio, ABS_MT_POSITION_X), Range::read(&vio, ABS_MT_POSITION_Y));
    let Some(q) = vio.queue(0, EVENTS) else {
        vio.set_status(justvirtio::STATUS_FAILED);
        return E_IO;
    };
    let count = q.size.min(EVENTS);
    let Some(bufs) = Dma::new(count as usize * EVENT_SIZE) else { return E_NOMEM };
    let me: &'static Input = Box::leak(Box::new(Input {
        vio,
        events: IrqLock::new(q),
        count,
        bufs,
        device: dev.id,
        abs,
        mt,
        frame: IrqLock::new(Frame::default()),
        sent: IrqLock::new((0, false)),
        has_irq: AtomicBool::new(false),
        features,
        paused: AtomicBool::new(false),
    }));
    me.fill(&mut me.events.lock());
    let ctx = me as *const Input as *mut c_void;
    me.has_irq.store(me.vio.attach_irq(dev, irq, ctx), Ordering::Relaxed);
    me.vio.ready();
    me.vio.notify(&me.events.lock());
    justdrv::spawn("virtioinput", poller, ctx);
    justdrv::power_hooks(dev.id, ctx, Some(suspend), resume);
    justdrv::info!("{label}: {what}");
    OK
}
