//! A simulated I²C touchpad, for the tests.
//!
//! QEMU has no DesignWare controller and no touchpad, so `i2chid` could
//! only be tested in pieces (`cargo test -p justi2c`), never as a driver:
//! its probe, its polling thread, the events the kernel gets. This driver
//! takes QEMU's educational device (`-device edu`), which no real computer
//! has, and adds an I²C device to it that speaks HID over I²C like a
//! laptop's precision touchpad. Once `i2chid` switched it to touchpad mode
//! the "fingers" play four gestures: the pointer 10 mm to the right, two
//! fingers 10 mm down, two fingers 10 mm to the left, and a tap.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use justdrv::i2c::{I2cInterface, I2cSlave};
use justdrv::{DeviceInfo, Mutex, Status, BUS_I2C, E_IO, OK};

justdrv::driver! {
    name: "i2csim",
    version: "1.0.0",
    probe: probe,
}

const ADDRESS: u16 = 0x2C;
const DESC_REG: u16 = 1;
/// From touchpad mode to the first finger, and between gestures (ms).
const START_MS: u64 = 1500;
const PAUSE_MS: u64 = 500;
/// A report every so often (ms).
const EVERY_MS: u64 = 10;

/// The report descriptor of a two-finger precision touchpad (30 x 20 mm,
/// 3072 x 2048 units), the one justi2c's tests use.
const PTP: &[u8] = &[
    0x05, 0x0d, 0x09, 0x05, 0xa1, 0x01, 0x85, 0x04, 0x09, 0x22, 0xa1, 0x02, 0x09, 0x47, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01,
    0x95, 0x02, 0x81, 0x02, 0x95, 0x06, 0x81, 0x03, 0x09, 0x51, 0x25, 0x0f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, 0x05, 0x01, 0x15, 0x00,
    0x26, 0x00, 0x0c, 0x75, 0x10, 0x55, 0x0e, 0x65, 0x11, 0x09, 0x30, 0x35, 0x00, 0x46, 0x2c, 0x01, 0x95, 0x01, 0x81, 0x02, 0x26, 0x00,
    0x08, 0x46, 0xc8, 0x00, 0x09, 0x31, 0x81, 0x02, 0xc0, 0x05, 0x0d, 0x09, 0x22, 0xa1, 0x02, 0x09, 0x47, 0x09, 0x42, 0x15, 0x00, 0x25,
    0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02, 0x95, 0x06, 0x81, 0x03, 0x09, 0x51, 0x25, 0x0f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, 0x05,
    0x01, 0x15, 0x00, 0x26, 0x00, 0x0c, 0x75, 0x10, 0x55, 0x0e, 0x65, 0x11, 0x09, 0x30, 0x35, 0x00, 0x46, 0x2c, 0x01, 0x95, 0x01, 0x81,
    0x02, 0x26, 0x00, 0x08, 0x46, 0xc8, 0x00, 0x09, 0x31, 0x81, 0x02, 0xc0, 0x05, 0x0d, 0x55, 0x0c, 0x66, 0x01, 0x10, 0x47, 0xff, 0xff,
    0x00, 0x00, 0x27, 0xff, 0xff, 0x00, 0x00, 0x75, 0x10, 0x95, 0x01, 0x09, 0x56, 0x81, 0x02, 0x09, 0x54, 0x25, 0x7f, 0x95, 0x01, 0x75,
    0x08, 0x81, 0x02, 0x05, 0x09, 0x09, 0x01, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, 0x95, 0x07, 0x81, 0x03, 0x05, 0x0d, 0x85,
    0x02, 0x09, 0x55, 0x09, 0x59, 0x75, 0x04, 0x95, 0x02, 0x25, 0x0f, 0xb1, 0x02, 0xc0, 0x05, 0x0d, 0x09, 0x0e, 0xa1, 0x01, 0x85, 0x03,
    0x09, 0x22, 0xa1, 0x02, 0x09, 0x52, 0x15, 0x00, 0x25, 0x0a, 0x75, 0x08, 0x95, 0x01, 0xb1, 0x02, 0xc0, 0xc0, 0x05, 0x01, 0x09, 0x02,
    0xa1, 0x01, 0x85, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02,
    0x81, 0x02, 0x95, 0x06, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x02, 0x81, 0x06,
    0xc0, 0xc0,
];

struct Pad {
    reset: bool,
    /// When touchpad mode was set: the gestures start after it.
    since: Option<u64>,
    /// Reports given so far.
    given: usize,
    /// The reports to come and when, from `since`.
    play: Vec<(u64, Vec<u8>)>,
}

struct Sim {
    pad: Mutex<Pad>,
}

/// An input report with the fingers down ((x, y) in units).
fn report(at: u64, fingers: &[(u16, u16)]) -> Vec<u8> {
    let mut r = Vec::with_capacity(17);
    r.push(4);
    for i in 0..2 {
        match fingers.get(i) {
            Some(&(x, y)) => {
                // Confident, touching; the finger's number.
                r.extend_from_slice(&[3, i as u8]);
                r.extend_from_slice(&x.to_le_bytes());
                r.extend_from_slice(&y.to_le_bytes());
            }
            None => r.extend_from_slice(&[0; 6]),
        }
    }
    r.extend_from_slice(&((at * 10) as u16).to_le_bytes());
    r.push(fingers.len().max(1) as u8);
    r.push(0);
    r
}

fn gestures() -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = START_MS;
    // `steps` frames 51 units (half a millimetre) apart, then a lift;
    // 21 of them are just over 10 mm: four notches of 2.5.
    let mut stroke = |two: bool, from: (i32, i32), step: (i32, i32), steps: i32| {
        for k in 0..=steps {
            let (x, y) = ((from.0 + k * step.0) as u16, (from.1 + k * step.1) as u16);
            let both = [(x, y), (x + 700, y)];
            out.push((at, report(at, if two { &both } else { &both[..1] })));
            at += EVERY_MS;
        }
        out.push((at, report(at, &[])));
        at += PAUSE_MS;
    };
    stroke(false, (500, 1000), (51, 0), 20);
    stroke(true, (1000, 400), (0, 51), 21);
    stroke(true, (1800, 1000), (-51, 0), 21);
    stroke(false, (1500, 1000), (0, 0), 3);
    out
}

impl Pad {
    /// A write, and the answer read after it.
    fn transaction(&mut self, w: &[u8], out: &mut [u8]) -> Status {
        out.fill(0);
        let mut give = |b: &[u8]| {
            let n = b.len().min(out.len());
            out[..n].copy_from_slice(&b[..n]);
            OK
        };
        if w.is_empty() {
            // The input register: the answer to a reset, or a report.
            if core::mem::take(&mut self.reset) {
                return OK;
            }
            let Some(since) = self.since else { return OK };
            let Some((at, r)) = self.play.get(self.given) else { return OK };
            if justdrv::time_ms() < since + at {
                return OK;
            }
            self.given += 1;
            if self.given == self.play.len() {
                justdrv::info!("the last gesture is over");
            }
            let mut v = Vec::with_capacity(r.len() + 2);
            v.extend_from_slice(&(r.len() as u16 + 2).to_le_bytes());
            v.extend_from_slice(r);
            return give(&v);
        }
        match (w[0], w.get(2), w.get(3)) {
            (1, ..) => {
                let words = [30u16, 0x0100, PTP.len() as u16, 2, 3, 19, 4, 0, 5, 6, 0x04F3, 0x3195, 1, 0, 0];
                let b: Vec<u8> = words.iter().flat_map(|v| v.to_le_bytes()).collect();
                give(&b)
            }
            (2, ..) => give(PTP),
            // Commands: reset, power, set report 3 (the input mode).
            (5, _, Some(1)) => {
                self.reset = true;
                OK
            }
            (5, _, Some(8)) => OK,
            (5, _, Some(3)) => {
                if w.get(9) == Some(&3) {
                    justdrv::info!("touchpad mode set");
                    self.since = Some(justdrv::time_ms());
                }
                OK
            }
            _ => E_IO,
        }
    }
}

unsafe extern "C" fn transfer(ctx: *mut c_void, address: u16, _flags: u16, write: *const u8, wlen: usize, read: *mut u8, rlen: usize) -> Status {
    // SAFETY: the Sim given as the interface's context; never freed.
    let s = unsafe { &*(ctx as *const Sim) };
    // SAFETY: the caller passes buffers of the lengths given.
    let (w, r) = unsafe {
        (
            if wlen == 0 { &[][..] } else { core::slice::from_raw_parts(write, wlen) },
            if rlen == 0 { &mut [][..] } else { core::slice::from_raw_parts_mut(read, rlen) },
        )
    };
    if address != ADDRESS {
        return E_IO;
    }
    s.pad.lock().transaction(w, r)
}

fn probe(dev: &DeviceInfo) -> Status {
    let sim: &'static Sim = Box::leak(Box::new(Sim { pad: Mutex::new(Pad { reset: false, since: None, given: 0, play: gestures() }) }));
    let mut slave = I2cSlave::empty();
    slave.address = ADDRESS;
    slave.speed_hz = 400_000;
    slave.hid_descriptor = DESC_REG;
    slave.set_id("PNP0C50");
    slave.set_hardware_id("SIMTP01");
    let iface: &'static I2cInterface = Box::leak(Box::new(I2cInterface { ctx: sim as *const Sim as *mut c_void, transfer, slave }));
    let mut info = DeviceInfo::empty();
    info.bus = BUS_I2C;
    info.set_name(slave.id());
    info.location = ADDRESS as u32;
    info.interface = iface as *const I2cInterface as u64;
    let id = justdrv::device_add(dev.id, &info, "simulated touchpad (I2C 0x2c)", 0);
    if id < 0 {
        return id;
    }
    OK
}
