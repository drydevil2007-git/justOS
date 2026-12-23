//! The touchpad stack against simulated hardware: a DesignWare controller
//! (FIFOs of 8, as Intel's are) with a precision touchpad behind it that
//! speaks HID over I²C.

use justdk::hid;
use justdk::i2c::{I2cBus, I2cTiming};
use justi2c::dw::{self, Dw, Regs};
use justi2c::hid::{Bus, HidI2c, TYPE_FEATURE};
use justi2c::touch::{Assembler, Contact, Event, Frame, Gestures, Layout, DRAG_MS};
use justi2c::{Clock, Error};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

/// The touchpad of an ELAN-like precision touchpad, two fingers per
/// report (justdk's test descriptor).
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

const ADDRESS: u16 = 0x2C;
const DESC_REG: u16 = 0x0001;

/// Time that moves a millisecond whenever code waits.
#[derive(Clone, Default)]
struct FakeClock(Rc<Cell<u64>>);

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
    fn relax(&self) {
        self.0.set(self.0.get() + 1);
    }
}

/// A HID-over-I²C touchpad.
#[derive(Default)]
struct Touchpad {
    powered: bool,
    resets: u32,
    reset_answer: bool,
    mode: u8,
    reports: VecDeque<Vec<u8>>,
    /// What the input register gives when there is no report.
    idle: Vec<u8>,
}

impl Touchpad {
    fn descriptor() -> Vec<u8> {
        let w = [30u16, 0x0100, PTP.len() as u16, 2, 3, 19, 4, 0, 5, 6, 0x04F3, 0x3195, 1];
        let mut d: Vec<u8> = w.iter().flat_map(|v| v.to_le_bytes()).collect();
        d.extend_from_slice(&[0; 4]);
        d
    }

    /// A write, then what is read after it.
    fn transaction(&mut self, write: &[u8]) -> Vec<u8> {
        if write.is_empty() {
            // The input register.
            if self.reset_answer {
                self.reset_answer = false;
                return vec![0, 0];
            }
            return match self.reports.pop_front() {
                Some(r) => {
                    let mut v = ((r.len() + 2) as u16).to_le_bytes().to_vec();
                    v.extend(r);
                    v
                }
                None => self.idle.clone(),
            };
        }
        let reg = u16::from_le_bytes([write[0], write[1]]);
        match reg {
            1 => Self::descriptor(),
            2 => PTP.to_vec(),
            5 => {
                let (low, op) = (write[2], write[3]);
                match op {
                    1 => {
                        self.resets += 1;
                        self.reset_answer = true;
                    }
                    8 => self.powered = low == 0,
                    3 => {
                        // SET_REPORT feature 3: data register, length, id, mode.
                        assert_eq!(low, 0x33, "feature report 3");
                        assert_eq!(&write[4..9], &[6, 0, 4, 0, 3]);
                        self.mode = write[9];
                    }
                    _ => panic!("command {op}"),
                }
                vec![]
            }
            r => panic!("register {r}"),
        }
    }
}

/// The DesignWare controller, with the touchpad at [`ADDRESS`].
struct SimDw {
    regs: RefCell<[u32; 64]>,
    pad: Rc<RefCell<Touchpad>>,
    written: RefCell<Vec<u8>>,
    answer: RefCell<VecDeque<u8>>,
    rx: RefCell<VecDeque<u8>>,
    raw: Cell<u32>,
    answered: Cell<bool>,
    max_rx: Cell<usize>,
}

impl SimDw {
    fn new(pad: Rc<RefCell<Touchpad>>) -> SimDw {
        let mut regs = [0u32; 64];
        regs[dw::COMP_TYPE / 4] = dw::DW_TYPE;
        regs[dw::COMP_PARAM_1 / 4] = 7 << 16 | 7 << 8;
        SimDw {
            regs: RefCell::new(regs),
            pad,
            written: RefCell::default(),
            answer: RefCell::default(),
            rx: RefCell::default(),
            raw: Cell::new(0),
            answered: Cell::new(false),
            max_rx: Cell::new(0),
        }
    }
    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow()[off / 4]
    }
}

impl Regs for &SimDw {
    fn read(&self, off: usize) -> u32 {
        match off {
            dw::RAW_INTR_STAT => self.raw.get(),
            dw::RXFLR => self.rx.borrow().len() as u32,
            dw::TXFLR | dw::STATUS => 0,
            dw::DATA_CMD => self.rx.borrow_mut().pop_front().expect("read of an empty FIFO") as u32,
            dw::ENABLE_STATUS => self.reg(dw::ENABLE) & 1,
            dw::TX_ABRT_SOURCE => 1,
            dw::CLR_INTR => {
                self.raw.set(0);
                0
            }
            dw::CLR_TX_ABRT => {
                self.raw.set(self.raw.get() & !(1 << 6));
                0
            }
            dw::CLR_STOP_DET => {
                self.raw.set(self.raw.get() & !(1 << 9));
                0
            }
            _ => self.reg(off),
        }
    }

    fn write(&self, off: usize, v: u32) {
        if off == dw::ENABLE && v & 1 == 0 {
            self.written.borrow_mut().clear();
            self.answer.borrow_mut().clear();
            self.rx.borrow_mut().clear();
            self.answered.set(false);
        }
        if off != dw::DATA_CMD {
            self.regs.borrow_mut()[off / 4] = v;
            return;
        }
        assert_eq!(self.reg(dw::ENABLE) & 1, 1, "commands to a disabled controller");
        if self.reg(dw::TAR) & 0x3FF != ADDRESS as u32 {
            self.raw.set(self.raw.get() | 1 << 6);
            return;
        }
        let read = v & 1 << 8 != 0;
        if read {
            if !self.answered.get() {
                // The first read of the transaction: the device answers
                // what was written.
                let w = std::mem::take(&mut *self.written.borrow_mut());
                let a = self.pad.borrow_mut().transaction(&w);
                *self.answer.borrow_mut() = a.into();
                self.answered.set(true);
            }
            let b = self.answer.borrow_mut().pop_front().unwrap_or(0xFF);
            self.rx.borrow_mut().push_back(b);
            self.max_rx.set(self.max_rx.get().max(self.rx.borrow().len()));
            assert!(self.rx.borrow().len() <= 8, "receive FIFO overrun");
        } else {
            self.written.borrow_mut().push(v as u8);
        }
        if v & 1 << 9 != 0 {
            let w = std::mem::take(&mut *self.written.borrow_mut());
            if !self.answered.get() {
                self.pad.borrow_mut().transaction(&w);
            }
            self.answered.set(false);
            self.answer.borrow_mut().clear();
            self.raw.set(self.raw.get() | 1 << 9);
        }
    }
}

struct Slave<'a> {
    dw: Dw<&'a SimDw, FakeClock>,
    address: u16,
}

impl Bus for Slave<'_> {
    fn transfer(&mut self, write: &[u8], read: &mut [u8]) -> Result<(), Error> {
        self.dw.transfer(self.address, false, write, read)
    }
}

fn controller<'a>(sim: &'a SimDw, bus: &I2cBus) -> Dw<&'a SimDw, FakeClock> {
    Dw::new(sim, FakeClock::default(), 120_000, bus, 400_000).unwrap()
}

#[test]
fn timings() {
    let sim = SimDw::new(Rc::default());
    controller(&sim, &I2cBus::default());
    let (s, f) = dw::default_counts(120_000);
    // 4.0 µs high and 4.7 µs low at 100 kHz, 0.6 and 1.3 µs at 400 kHz.
    assert_eq!((sim.reg(dw::SS_SCL_HCNT), sim.reg(dw::SS_SCL_LCNT)), (s.high, s.low));
    assert_eq!((s.high, s.low), (472, 599));
    assert_eq!((f.high, f.low), (64, 191));
    assert_eq!(sim.reg(dw::CON) & 0x67, 0x65, "master, fast mode, restart, no slave");
    assert!(sim.reg(dw::SDA_HOLD) >= 36);
    // The firmware's timings win.
    let bus = I2cBus { fast: I2cTiming { high: 100, low: 200, hold: 30, _pad: 0 }, ..I2cBus::default() };
    controller(&sim, &bus);
    assert_eq!((sim.reg(dw::FS_SCL_HCNT), sim.reg(dw::FS_SCL_LCNT), sim.reg(dw::SDA_HOLD)), (100, 200, 30));
    // Not a DesignWare controller.
    sim.regs.borrow_mut()[dw::COMP_TYPE / 4] = 0;
    assert!(Dw::new(&sim, FakeClock::default(), 120_000, &bus, 400_000).is_err());
}

#[test]
fn nobody_at_the_address() {
    let sim = SimDw::new(Rc::default());
    let mut d = controller(&sim, &I2cBus::default());
    assert_eq!(d.transfer(0x15, false, &[1, 0], &mut [0; 4]), Err(Error::NoAck));
    // And the controller works again after.
    let mut buf = [0u8; 30];
    d.transfer(ADDRESS, false, &1u16.to_le_bytes(), &mut buf).unwrap();
    assert_eq!(buf[..4], [30, 0, 0, 1]);
}

fn report(fingers: &[(u8, u16, u16, bool)], count: u8, scan: u16, button: bool) -> Vec<u8> {
    let mut r = vec![4u8];
    for k in 0..2 {
        match fingers.get(k) {
            Some(&(id, x, y, conf)) => {
                r.push(2 | conf as u8);
                r.push(id);
                r.extend(x.to_le_bytes());
                r.extend(y.to_le_bytes());
            }
            None => r.extend([0; 6]),
        }
    }
    r.extend(scan.to_le_bytes());
    r.push(count);
    r.push(button as u8);
    r
}

#[test]
fn touchpad_end_to_end() {
    let pad = Rc::new(RefCell::new(Touchpad { idle: vec![0, 0], ..Touchpad::default() }));
    let sim = SimDw::new(pad.clone());
    let clock = FakeClock::default();
    let slave = Slave { dw: controller(&sim, &I2cBus::default()), address: ADDRESS };
    let mut dev = HidI2c::open(slave, DESC_REG, &clock).unwrap();
    assert!(pad.borrow().powered);
    assert_eq!(pad.borrow().resets, 1);
    assert_eq!(dev.desc.vendor, 0x04F3);
    assert_eq!(dev.report_desc, PTP, "read in pieces no larger than the FIFO");
    assert_eq!(sim.max_rx.get(), 8);

    let layout = Layout::find(hid::parse_all(&dev.report_desc)).unwrap();
    assert_eq!(layout.report_id, 4);
    assert_eq!((layout.x.size_um, layout.y.size_um), (30_000, 20_000));
    let (id, data) = layout.touchpad_mode().unwrap();
    dev.set_report(TYPE_FEATURE, id, &data).unwrap();
    assert_eq!(pad.borrow().mode, 3);

    // Nothing to read.
    assert_eq!(dev.read_input().unwrap(), None);
    // One finger down and moving right, then up.
    let mut asm = Assembler::default();
    let mut frames = Vec::new();
    for (k, x) in [1000u16, 1100, 1300].into_iter().enumerate() {
        pad.borrow_mut().reports.push_back(report(&[(0, x, 1000, true)], 1, k as u16 * 80, false));
    }
    pad.borrow_mut().reports.push_back(report(&[], 0, 300, false));
    while let Some(r) = dev.read_input().unwrap() {
        assert_eq!(r[0], 4);
        let r = r[1..].to_vec();
        frames.extend(asm.feed(&layout, &r));
    }
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[1].contacts, [Contact { id: 0, x: 1100 * 30_000 / 3072, y: 1000 * 20_000 / 2048, confident: true }]);
    assert!(frames[3].contacts.is_empty());
    let mut g = Gestures::new((30_000, 20_000));
    let mut ev = Vec::new();
    for (k, f) in frames.iter().enumerate() {
        g.frame(f, 1000 + k as u64 * 8, &mut ev);
    }
    let dx: i32 = ev.iter().map(|e| if let Event::Move(x, _) = e { *x } else { 0 }).sum();
    assert!(dx > 10, "{ev:?}");
    assert!(!ev.iter().any(|e| matches!(e, Event::Button(..))), "a swipe is no tap: {ev:?}");
}

#[test]
fn reports_read_again() {
    // A device that answers the last report again when read without one.
    let layout = Layout::find(hid::parse_all(PTP)).unwrap();
    let mut asm = Assembler::default();
    let r = report(&[(0, 100, 100, true)], 1, 10, false);
    assert!(asm.feed(&layout, &r[1..]).is_some());
    assert!(asm.feed(&layout, &r[1..]).is_none(), "same scan time: nothing new");
    let r = report(&[(0, 100, 100, true)], 1, 11, false);
    assert!(asm.feed(&layout, &r[1..]).is_some());
}

#[test]
fn hybrid_mode() {
    // Three fingers, two per report: the second report carries the third.
    let layout = Layout::find(hid::parse_all(PTP)).unwrap();
    let mut asm = Assembler::default();
    let a = report(&[(0, 100, 100, true), (1, 500, 100, true)], 3, 20, false);
    let b = report(&[(2, 900, 100, true)], 0, 20, false);
    assert_eq!(asm.feed(&layout, &a[1..]), None);
    let f = asm.feed(&layout, &b[1..]).unwrap();
    assert_eq!(f.contacts.iter().map(|c| c.id).collect::<Vec<_>>(), [0, 1, 2]);
    // A finger lifting is reported once more, not touching.
    let a = report(&[(0, 100, 100, true), (1, 500, 100, true)], 3, 21, false);
    let mut b = report(&[(2, 900, 100, true)], 0, 21, false);
    b[1] = 1; // confidence without tip
    asm.feed(&layout, &a[1..]);
    assert_eq!(asm.feed(&layout, &b[1..]).unwrap().contacts.len(), 2);
}

fn touch(fingers: &[(u32, i32, i32)]) -> Frame {
    Frame { contacts: fingers.iter().map(|&(id, x, y)| Contact { id, x, y, confident: true }).collect(), button: false, scan_time: None }
}

fn run(g: &mut Gestures, frames: &[(u64, Frame)]) -> Vec<Event> {
    let mut ev = Vec::new();
    for (t, f) in frames {
        g.frame(f, *t, &mut ev);
    }
    ev
}

#[test]
fn tap_clicks() {
    let mut g = Gestures::new((100_000, 60_000));
    let ev = run(&mut g, &[(0, touch(&[(0, 50_000, 30_000)])), (8, touch(&[(0, 50_100, 30_000)])), (60, touch(&[]))]);
    assert_eq!(ev, [Event::Button(0, true)]);
    let mut ev = Vec::new();
    g.tick(60 + DRAG_MS, &mut ev);
    assert_eq!(ev, [Event::Button(0, false)]);
    // Two fingers: the right button; three: the middle one.
    let ev = run(&mut g, &[(1000, touch(&[(0, 40_000, 30_000), (1, 55_000, 30_000)])), (1080, touch(&[]))]);
    assert_eq!(ev, [Event::Button(1, true), Event::Button(1, false)]);
    let three = touch(&[(0, 40_000, 30_000), (1, 55_000, 30_000), (2, 70_000, 30_000)]);
    let ev = run(&mut g, &[(2000, three), (2080, touch(&[]))]);
    assert_eq!(ev, [Event::Button(2, true), Event::Button(2, false)]);
    // Too long for a tap.
    let ev = run(&mut g, &[(3000, touch(&[(0, 50_000, 30_000)])), (3500, touch(&[]))]);
    assert!(ev.is_empty());
}

#[test]
fn double_tap_and_drag() {
    let mut g = Gestures::new((100_000, 60_000));
    let ev = run(
        &mut g,
        &[(0, touch(&[(0, 50_000, 30_000)])), (50, touch(&[])), (120, touch(&[(1, 50_000, 30_000)])), (170, touch(&[]))],
    );
    assert_eq!(ev, [Event::Button(0, true), Event::Button(0, false), Event::Button(0, true), Event::Button(0, false)]);
    // Tap, then touch and move: the button stays down while moving.
    let ev = run(
        &mut g,
        &[
            (1000, touch(&[(0, 50_000, 30_000)])),
            (1050, touch(&[])),
            (1100, touch(&[(1, 50_000, 30_000)])),
            (1110, touch(&[(1, 52_000, 30_000)])),
            (1120, touch(&[(1, 54_000, 30_000)])),
            (1600, touch(&[])),
        ],
    );
    assert_eq!(ev.first(), Some(&Event::Button(0, true)));
    assert_eq!(ev.last(), Some(&Event::Button(0, false)));
    assert_eq!(ev.iter().filter(|e| matches!(e, Event::Button(..))).count(), 2);
    assert!(ev.iter().any(|e| matches!(e, Event::Move(x, 0) if *x > 0)));
}

#[test]
fn pointer_acceleration() {
    // 2 mm slowly (in 200 ms) and 2 mm fast (in 10 ms).
    let moved = |steps: u64, dt: u64| {
        let mut g = Gestures::new((100_000, 60_000));
        let mut frames = vec![(0, touch(&[(0, 10_000, 30_000)]))];
        for k in 1..=steps {
            frames.push((k * dt, touch(&[(0, 10_000 + (2000 * k / steps) as i32, 30_000)])));
        }
        run(&mut g, &frames).iter().map(|e| if let Event::Move(x, _) = e { *x } else { 0 }).sum::<i32>()
    };
    let (slow, fast) = (moved(20, 10), moved(1, 10));
    // The first 1.5 mm of a touch could still be a tap.
    assert!((2..=6).contains(&slow), "{slow}");
    assert!(fast > slow * 2, "{slow} {fast}");
}

#[test]
fn two_fingers_scroll() {
    let mut g = Gestures::new((100_000, 60_000));
    let mut frames = Vec::new();
    for k in 0..=10 {
        let y = 20_000 + k * 1000;
        frames.push((k as u64 * 10, touch(&[(0, 40_000, y), (1, 55_000, y)])));
    }
    frames.push((200, touch(&[])));
    let ev = run(&mut g, &frames);
    // Fingers 10 mm down: the page moves down with them, four notches up.
    let wheel: i32 = ev.iter().map(|e| if let Event::Wheel(w) = e { *w } else { 0 }).sum();
    assert_eq!(wheel, -4);
    assert!(ev.iter().all(|e| matches!(e, Event::Wheel(_))), "no clicks, no motion: {ev:?}");
}

#[test]
fn two_fingers_scroll_sideways() {
    let mut g = Gestures::new((100_000, 60_000));
    let mut frames = Vec::new();
    for k in 0..=10 {
        let x = 50_000 - k * 1000;
        frames.push((k as u64 * 10, touch(&[(0, x, 20_000), (1, x, 35_000)])));
    }
    frames.push((200, touch(&[])));
    let ev = run(&mut g, &frames);
    // Fingers 10 mm to the left: the page follows them, four notches right.
    let cols: i32 = ev.iter().map(|e| if let Event::HWheel(w) = e { *w } else { 0 }).sum();
    assert_eq!(cols, 4);
    assert!(ev.iter().all(|e| matches!(e, Event::HWheel(_))), "no vertical scroll, no clicks: {ev:?}");
}

#[test]
fn a_slanted_scroll_stays_on_its_axis() {
    // 20 mm down, drifting 8 mm sideways: no sideways columns.
    let slant = |dx: i32, dy: i32| {
        let mut g = Gestures::new((100_000, 60_000));
        let mut frames = Vec::new();
        for k in 0..=20 {
            let (x, y) = (40_000 + k * dx, 20_000 + k * dy);
            frames.push((k as u64 * 10, touch(&[(0, x, y), (1, x + 15_000, y)])));
        }
        frames.push((300, touch(&[])));
        let ev = run(&mut g, &frames);
        (ev.iter().any(|e| matches!(e, Event::Wheel(_))), ev.iter().any(|e| matches!(e, Event::HWheel(_))))
    };
    assert_eq!(slant(400, 1000), (true, false));
    assert_eq!(slant(1000, -400), (false, true));
    // A real diagonal goes both ways.
    assert_eq!(slant(800, 1000), (true, true));
}

#[test]
fn a_tap_then_a_scroll_is_no_drag() {
    let mut g = Gestures::new((100_000, 60_000));
    let mut frames = vec![
        (0, touch(&[(0, 50_000, 30_000)])),
        (50, touch(&[])),
        // Within the time of a drag; the second finger comes a frame later.
        (120, touch(&[(1, 40_000, 20_000)])),
    ];
    for k in 0..=10 {
        let y = 20_000 + k * 1000;
        frames.push((130 + k as u64 * 10, touch(&[(1, 40_000, y), (2, 55_000, y)])));
    }
    frames.push((400, touch(&[])));
    let ev = run(&mut g, &frames);
    assert_eq!(&ev[..2], [Event::Button(0, true), Event::Button(0, false)]);
    assert!(ev[2..].iter().all(|e| matches!(e, Event::Wheel(_))), "{ev:?}");
    assert_eq!(ev[2..].len(), 4);
}

#[test]
fn the_last_finger_of_a_scroll_moves_nothing() {
    let mut g = Gestures::new((100_000, 60_000));
    let mut frames = Vec::new();
    for k in 0..=10 {
        let y = 20_000 + k * 1000;
        frames.push((k as u64 * 10, touch(&[(0, 40_000, y), (1, 55_000, y)])));
    }
    // One finger lifts first, the other still slides a little.
    for k in 0..3 {
        frames.push((110 + k * 10, touch(&[(0, 40_000, 30_500 + k as i32 * 500)])));
    }
    let ev = run(&mut g, &frames);
    assert!(!ev.iter().any(|e| matches!(e, Event::Move(..))), "{ev:?}");
    // It takes the pointer when it goes on.
    let ev = run(&mut g, &[(300, touch(&[(0, 42_000, 32_000)])), (310, touch(&[(0, 46_000, 32_000)]))]);
    assert!(ev.iter().any(|e| matches!(e, Event::Move(x, _) if *x > 0)), "{ev:?}");
}

#[test]
fn three_fingers_swipe() {
    let mut g = Gestures::new((100_000, 60_000));
    let mut frames = Vec::new();
    for k in 0..=20 {
        let x = 30_000 - k * 1000;
        frames.push((k as u64 * 10, touch(&[(0, x, 30_000), (1, x + 12_000, 30_000), (2, x + 24_000, 30_000)])));
    }
    frames.push((300, touch(&[])));
    let ev = run(&mut g, &frames);
    // 20 mm to the left: a swipe that ends where the fingers did, with no
    // click, scroll or motion of the pointer.
    let swipes: Vec<(i32, i32)> = ev.iter().filter_map(|e| if let Event::Swipe(x, y) = e { Some((*x, *y)) } else { None }).collect();
    assert_eq!(swipes.first(), Some(&(-2000, 0)));
    assert_eq!(swipes.last(), Some(&(-20_000, 0)));
    assert_eq!(ev.last(), Some(&Event::SwipeEnd));
    assert!(ev.iter().all(|e| matches!(e, Event::Swipe(..) | Event::SwipeEnd)), "{ev:?}");
}

#[test]
fn clickpad_and_palms() {
    let mut g = Gestures::new((100_000, 60_000));
    let mut press = touch(&[(0, 30_000, 30_000)]);
    press.button = true;
    let ev = run(&mut g, &[(0, press), (100, touch(&[(0, 30_000, 30_000)])), (150, touch(&[]))]);
    assert_eq!(ev, [Event::Button(0, true), Event::Button(0, false)]);
    // The bottom right corner, and two fingers: the right button.
    let mut corner = touch(&[(0, 90_000, 55_000)]);
    corner.button = true;
    let ev = run(&mut g, &[(1000, corner), (1100, touch(&[]))]);
    assert_eq!(ev, [Event::Button(1, true), Event::Button(1, false)]);
    let mut two = touch(&[(0, 30_000, 30_000), (1, 45_000, 30_000)]);
    two.button = true;
    let ev = run(&mut g, &[(2000, two), (2100, touch(&[]))]);
    assert_eq!(ev, [Event::Button(1, true), Event::Button(1, false)]);
    // A palm alongside a finger: the finger alone counts (a tap, not two).
    let mut palm = touch(&[(0, 50_000, 30_000), (1, 10_000, 50_000)]);
    palm.contacts[1].confident = false;
    let ev = run(&mut g, &[(3000, palm), (3050, touch(&[]))]);
    assert_eq!(ev, [Event::Button(0, true)]);
}
