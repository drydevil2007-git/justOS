//! HID over I²C: the touchpads, touch screens and keyboards inside laptops.
//!
//! Precision touchpads are switched to touchpad mode, where they report
//! every finger, and get Windows' gestures (`justi2c::touch`): tap to
//! click, two fingers to scroll and for the right button. Other devices
//! go through the generic HID decoder, as on USB: keyboards, mice in
//! mouse mode, touch screens as absolute pointers.
//!
//! The device's interrupt line is not used: a thread reads its input
//! register about a hundred times a second while it is touched, and
//! thirty times when idle.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};
use justdrv::hid::{self, Field};
use justdrv::i2c::{I2cInterface, NO_HID_DESCRIPTOR};
use justdrv::{DeviceInfo, IrqLock, Mutex, Status, ABS_MAX, AXIS_TOUCH, AXIS_WHEEL, AXIS_X, AXIS_Y, BUS_I2C, E_IO, E_NODEV, E_TIMEOUT, INPUT_ABS, INPUT_BUTTON};
use justdrv::{INPUT_KEY, INPUT_REL, KEY_PRESSED, KEY_RELEASED, KEY_REPEAT, OK};
use justi2c::hid::{Bus, HidI2c, TYPE_FEATURE};
use justi2c::touch::{Assembler, Event, Gestures, Layout};
use justi2c::{Clock, Error};

justdrv::driver! {
    name: "i2chid",
    version: "1.1.1",
    probe: probe,
    remove: remove,
}

const ACTIVE_MS: u64 = 8;
const IDLE_MS: u64 = 33;
/// How long after the last report the device counts as touched.
const ACTIVE_FOR_MS: u64 = 1000;
const REPEAT_DELAY_MS: u64 = 500;
const REPEAT_EVERY_MS: u64 = 33;

struct Time;

impl Clock for Time {
    fn now_ms(&self) -> u64 {
        justdrv::time_ms()
    }
    fn relax(&self) {
        justdrv::yield_now();
    }
    fn sleep_ms(&self, ms: u64) {
        justdrv::sleep_ms(ms);
    }
}

struct Link(&'static I2cInterface);

impl Bus for Link {
    fn transfer(&mut self, write: &[u8], read: &mut [u8]) -> Result<(), Error> {
        match self.0.transfer(write, read) {
            OK => Ok(()),
            E_TIMEOUT => Err(Error::Timeout),
            E_IO => Err(Error::NoAck),
            s => Err(Error::Aborted(s as u32)),
        }
    }
}

// One per device: the size of the touchpad's variant does not matter.
#[allow(clippy::large_enum_variant)]
enum Mode {
    Touchpad { layout: Layout, frames: Assembler, gestures: Gestures },
    Generic { fields: Vec<Field> },
}

#[derive(Default)]
struct Keys {
    held: Vec<u8>,
    buttons: u8,
    repeat: Option<(u8, u64)>,
}

struct Device {
    id: u32,
    hid: HidI2c<Link>,
    mode: Mode,
    keys: Keys,
}

struct Running {
    id: u32,
    dead: AtomicBool,
    stopped: AtomicBool,
    /// Held during transfers, which take milliseconds: interrupts stay on.
    device: Mutex<Option<Device>>,
}

static DEVICES: IrqLock<Vec<(u32, usize)>> = IrqLock::new(Vec::new());

impl Device {
    fn report(&mut self, data: &[u8], now: u64) {
        let dev = self.id;
        match &mut self.mode {
            Mode::Touchpad { layout, frames, gestures } => {
                let body = if layout.report_id != 0 {
                    if data.first() != Some(&layout.report_id) {
                        return;
                    }
                    &data[1..]
                } else {
                    data
                };
                if let Some(frame) = frames.feed(layout, body) {
                    let mut events = Vec::new();
                    gestures.frame(&frame, now, &mut events);
                    send(dev, &events);
                }
            }
            Mode::Generic { fields } => {
                let r = hid::decode(fields, data, ABS_MAX);
                if r.has_keys {
                    let k = &mut self.keys;
                    let pressed: Vec<u8> = r.keys.iter().copied().filter(|c| !k.held.contains(c)).collect();
                    let released: Vec<u8> = k.held.iter().copied().filter(|c| !r.keys.contains(c)).collect();
                    for &c in &pressed {
                        if c < 0xE0 {
                            k.repeat = Some((c, now + REPEAT_DELAY_MS));
                        }
                    }
                    if k.repeat.is_some_and(|(c, _)| released.contains(&c)) {
                        k.repeat = None;
                    }
                    k.held = r.keys.clone();
                    for c in released {
                        justdrv::input_event(dev, INPUT_KEY, c as u32, KEY_RELEASED);
                    }
                    for c in pressed {
                        justdrv::input_event(dev, INPUT_KEY, c as u32, KEY_PRESSED);
                    }
                }
                if r.has_pointer {
                    if r.dx != 0 {
                        justdrv::input_event(dev, INPUT_REL, AXIS_X, r.dx);
                    }
                    if r.dy != 0 {
                        justdrv::input_event(dev, INPUT_REL, AXIS_Y, r.dy);
                    }
                    if r.wheel != 0 {
                        justdrv::input_event(dev, INPUT_REL, AXIS_WHEEL, -r.wheel);
                    }
                    if r.hwheel != 0 {
                        justdrv::input_event(dev, INPUT_REL, justdrv::AXIS_HWHEEL, r.hwheel);
                    }
                    if let Some(x) = r.abs_x {
                        justdrv::input_event(dev, INPUT_ABS, AXIS_X, x);
                    }
                    if let Some(y) = r.abs_y {
                        justdrv::input_event(dev, INPUT_ABS, AXIS_Y, y);
                    }
                    if let Some(t) = r.touch {
                        justdrv::input_event(dev, INPUT_ABS, AXIS_TOUCH, t as i32);
                    }
                    let changed = self.keys.buttons ^ r.buttons;
                    self.keys.buttons = r.buttons;
                    for b in 0..3 {
                        if changed & (1 << b) != 0 {
                            justdrv::input_event(dev, INPUT_BUTTON, b, (r.buttons >> b & 1) as i32);
                        }
                    }
                }
            }
        }
    }

    /// Time passing: a tap's click ends, keys repeat.
    fn tick(&mut self, now: u64) {
        if let Mode::Touchpad { gestures, .. } = &mut self.mode {
            let mut events = Vec::new();
            gestures.tick(now, &mut events);
            send(self.id, &events);
        }
        if let Some((c, at)) = self.keys.repeat {
            if now >= at && self.keys.held.contains(&c) {
                self.keys.repeat = Some((c, now + REPEAT_EVERY_MS));
                justdrv::input_event(self.id, INPUT_KEY, c as u32, KEY_REPEAT);
            }
        }
    }

    /// Lets go of everything held.
    fn release(&mut self) {
        for c in core::mem::take(&mut self.keys.held) {
            justdrv::input_event(self.id, INPUT_KEY, c as u32, KEY_RELEASED);
        }
        for b in 0..3 {
            justdrv::input_event(self.id, INPUT_BUTTON, b, 0);
        }
    }
}

fn send(dev: u32, events: &[Event]) {
    for e in events {
        match *e {
            Event::Move(x, y) => {
                if x != 0 {
                    justdrv::input_event(dev, INPUT_REL, AXIS_X, x);
                }
                if y != 0 {
                    justdrv::input_event(dev, INPUT_REL, AXIS_Y, y);
                }
            }
            Event::Button(b, down) => justdrv::input_event(dev, INPUT_BUTTON, b as u32, down as i32),
            Event::Wheel(n) => justdrv::input_event(dev, INPUT_REL, AXIS_WHEEL, n),
            Event::HWheel(n) => justdrv::input_event(dev, INPUT_REL, justdrv::AXIS_HWHEEL, n),
            Event::Swipe(x, y) => {
                justdrv::input_event(dev, justdrv::INPUT_GESTURE, justdrv::GESTURE_X, x);
                justdrv::input_event(dev, justdrv::INPUT_GESTURE, justdrv::GESTURE_Y, y);
            }
            Event::SwipeEnd => justdrv::input_event(dev, justdrv::INPUT_GESTURE, justdrv::GESTURE_END, 0),
        }
    }
}

unsafe extern "C" fn poll(ctx: *mut c_void) {
    // SAFETY: the Running of a device; freed only once `stopped` is set.
    let r = unsafe { &*(ctx as *const Running) };
    let mut last_report = 0u64;
    let mut failures = 0u32;
    while !r.dead.load(Ordering::Acquire) {
        let now = justdrv::time_ms();
        {
            let mut guard = r.device.lock();
            let Some(d) = guard.as_mut() else { break };
            // At most a few reports at a time: one per finger frame.
            for _ in 0..4 {
                match d.hid.read_input() {
                    Ok(Some(data)) => {
                        let data = data.to_vec();
                        d.report(&data, now);
                        last_report = now;
                        failures = 0;
                    }
                    Ok(None) => break,
                    Err(_) => {
                        failures += 1;
                        break;
                    }
                }
            }
            d.tick(now);
        }
        let pause = if now.saturating_sub(last_report) < ACTIVE_FOR_MS { ACTIVE_MS } else { IDLE_MS };
        // A device that stopped answering is asked less often.
        justdrv::sleep_ms(if failures > 10 { 500 } else { pause });
    }
    r.stopped.store(true, Ordering::Release);
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.bus != BUS_I2C || dev.interface == 0 {
        return E_NODEV;
    }
    // SAFETY: the controller's driver keeps the interface while the device
    // exists.
    let iface: &'static I2cInterface = unsafe { &*(dev.interface as *const I2cInterface) };
    let reg = iface.slave.hid_descriptor;
    if reg == NO_HID_DESCRIPTOR {
        justdrv::warn!("{}: the firmware gives no HID descriptor", iface.slave.hardware_id());
        return E_NODEV;
    }
    let hid = match HidI2c::open(Link(iface), reg, &Time) {
        Ok(h) => h,
        Err(_) => {
            // Some wake up slowly from the firmware's power-on.
            justdrv::sleep_ms(100);
            match HidI2c::open(Link(iface), reg, &Time) {
                Ok(h) => h,
                Err(e) => {
                    justdrv::warn!("{}: does not answer ({e:?})", iface.slave.hardware_id());
                    return E_NODEV;
                }
            }
        }
    };
    let mut hid = hid;
    let all = hid::parse_all(&hid.report_desc);
    let (mode, what) = match Layout::find(all) {
        Some(layout) => {
            if let Some((id, data)) = layout.touchpad_mode() {
                if hid.set_report(TYPE_FEATURE, id, &data).is_err() {
                    justdrv::warn!("touchpad mode refused: it stays a mouse");
                }
            }
            let size = (layout.x.size_um, layout.y.size_um);
            let what = alloc::format!("touchpad of {} x {} mm", size.0 / 1000, size.1 / 1000);
            (Mode::Touchpad { layout, frames: Assembler::default(), gestures: Gestures::new(size) }, what)
        }
        None => {
            let fields = hid::parse(&hid.report_desc);
            let keyboard = fields.iter().any(|f| f.page == hid::PAGE_KEYBOARD || f.usage(0).0 == hid::PAGE_KEYBOARD);
            let absolute = fields.iter().any(|f| f.page == hid::PAGE_DESKTOP && !f.relative && f.usage(0).1 == hid::USAGE_X);
            let what = match (keyboard, absolute) {
                (true, _) => "keyboard",
                (false, true) => "touch screen or pen",
                (false, false) => "mouse",
            };
            (Mode::Generic { fields }, alloc::string::String::from(what))
        }
    };
    let (vendor, product) = (hid.desc.vendor, hid.desc.product);
    let device = Device { id: dev.id, hid, mode, keys: Keys::default() };
    let running: &'static Running = Box::leak(Box::new(Running {
        id: dev.id,
        dead: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
        device: Mutex::new(Some(device)),
    }));
    let ctx = running as *const Running as *mut c_void;
    // The thread's number, or an error below zero.
    if justdrv::spawn("i2chid", poll, ctx) < 0 {
        // SAFETY: never shared: no thread started.
        drop(unsafe { Box::from_raw(ctx as *mut Running) });
        return E_NODEV;
    }
    DEVICES.lock().push((dev.id, ctx as usize));
    justdrv::info!("{} {vendor:04x}:{product:04x}: {what}", iface.slave.hardware_id());
    OK
}

fn remove(device: u32) {
    let ptr = {
        let mut d = DEVICES.lock();
        let Some(i) = d.iter().position(|(id, _)| *id == device) else { return };
        d.remove(i).1
    };
    // SAFETY: the Running leaked in probe.
    let r = unsafe { &*(ptr as *const Running) };
    r.dead.store(true, Ordering::Release);
    while !r.stopped.load(Ordering::Acquire) {
        justdrv::sleep_ms(5);
    }
    if let Some(mut d) = r.device.lock().take() {
        d.release();
        let _ = d.hid.set_power(false);
    }
    let _ = r.id;
    // SAFETY: the thread ended.
    drop(unsafe { Box::from_raw(ptr as *mut Running) });
}
