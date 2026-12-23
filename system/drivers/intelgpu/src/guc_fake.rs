//! A GuC that exists only for the tests: it starts only from a description
//! of the engines it finds right, runs contexts at once and complains about
//! every register and message it does not know.

use crate::display::Io;
use crate::guc::Shared;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use core::cell::{Cell, RefCell};

pub const AT: u32 = 0xF000_0000;

#[derive(Default)]
struct State {
    regs: BTreeMap<usize, u32>,
    mem: BTreeMap<u32, u32>,
    /// Polls left before it runs.
    starting: u32,
    running: bool,
    rings: [u32; 6],
    on: bool,
    /// Context: descriptor, policies told, may run.
    contexts: BTreeMap<u32, (u64, bool, bool)>,
    runs: Vec<u32>,
    faults: Vec<String>,
    hurried: BTreeSet<u32>,
}

#[derive(Default)]
pub struct Micro {
    s: RefCell<State>,
    size: u32,
    /// Status it stops at instead of running.
    pub stuck: Cell<u32>,
    /// The request it refuses, forgets, or puts off once.
    pub refuses: Cell<u32>,
    pub mute: Cell<u32>,
    pub later: Cell<u32>,
    pub no_copy: Cell<bool>,
    pub no_reset: Cell<bool>,
    pub slow: Cell<bool>,
    /// It stops reading its ring.
    pub deaf: Cell<bool>,
    pub waited: Cell<u64>,
}

const TABLE: [u32; 5] = [7, 1, 42, 9, 0x1234_5678];

impl Micro {
    pub fn new(size: u32) -> Micro {
        let m = Micro { size, ..Default::default() };
        m.s.borrow_mut().regs.extend([(0xC050, 0x20_0001), (0xC340, 0x4001), (0xD08, 0x000F_0000), (0xC000, 0)]);
        m
    }

    pub fn set(&self, r: usize, v: u32) {
        self.s.borrow_mut().regs.insert(r, v);
    }

    pub fn get(&self, r: usize) -> u32 {
        self.s.borrow().regs.get(&r).copied().unwrap_or(0)
    }

    pub fn faults(&self) -> Vec<String> {
        self.s.borrow().faults.clone()
    }

    pub fn runs(&self) -> Vec<u32> {
        self.s.borrow().runs.clone()
    }

    pub fn contexts(&self) -> Vec<(u32, u64, bool, bool)> {
        self.s.borrow().contexts.iter().map(|(&i, &(d, p, r))| (i, d, p, r)).collect()
    }

    fn fault(&self, what: String) {
        self.s.borrow_mut().faults.push(what);
    }

    fn m(&self, a: u32) -> u32 {
        self.s.borrow().mem.get(&a).copied().unwrap_or(0)
    }

    /// Checks the description, by the offsets of the interface.
    fn describe(&self) -> Result<(), String> {
        let want = |what: &str, got: u32, right: u32| {
            if got == right { Ok(()) } else { Err(format!("{what}: {got:#x}, not {right:#x}")) }
        };
        let told: Vec<u32> = (0..15).map(|i| self.get(0xC180 + i * 4)).collect();
        want("scratch 0", told[0], 0)?;
        want("features", told[3], 0)?;
        want("debug", told[4], 0x40)?;
        want("chip", told[6], 0x7D55_0004)?;
        want("errata", told[2], 1 << 16 | 1 << 22)?;
        let ads = told[5] >> 1 << 12;
        want("shim", self.get(0xC064), 0x8602)?;
        want("doorbells", self.get(0x13_816C), 1)?;
        let (regs, count) = (self.m(ads), self.m(ads + 4));
        want("registers", regs, ads + 0x54BC)?;
        for i in 2..1024 {
            want("other engines", self.m(ads + i * 4), 0)?;
        }
        let mut last = 0;
        for i in 0..count {
            let at = |n: u32| self.m(regs + i * 16 + n * 4);
            if at(0) <= last || at(0) >= 1 << 20 {
                return Err(format!("register {:#x} after {last:#x}", at(0)));
            }
            last = at(0);
            want("value", at(1), 0)?;
            want("mask", at(3), 0)?;
        }
        let policies = self.m(ads + 0x1004);
        want("policies", policies, ads + 0x11DC)?;
        want("promotion", self.m(policies + 0x40), 500_000)?;
        want("valid", self.m(policies + 0x44), 1)?;
        want("items", self.m(policies + 0x48), 15)?;
        let system = self.m(ads + 0x1008);
        want("system", system, ads + 0x123C)?;
        want("engine 0", self.m(system), 0x2020_2000)?;
        for i in 1..128 {
            want("engine map", self.m(system + i * 4), 0x2020_2020)?;
        }
        want("engines", self.m(system + 0x200), 1)?;
        want("slices", self.m(system + 0x240), 1)?;
        want("doorbells", self.m(system + 0x248), 16)?;
        let golden = self.m(ads + 0x1014);
        want("golden", golden % 4096, 0)?;
        want("engine state", self.m(ads + 0x1054), 13 * 4096 - 384)?;
        let private = self.m(ads + 0x1094);
        if private % 4096 != 0 || private < golden + 14 * 4096 || private + 0x2000 > AT + self.size {
            return Err(format!("private memory at {private:#x}"));
        }
        let inside = |a: u32| (AT..AT + self.size).contains(&a);
        for i in 0..66 {
            let list = self.m(ads + 0x109C + i * 4);
            if !inside(list) || list % 4096 != 0 || (0..4).any(|n| self.m(list + n * 4) != 0) {
                return Err(format!("capture list {i} at {list:#x}"));
            }
        }
        let errata = self.m(ads + 0x11A4);
        if !inside(errata) {
            return Err(format!("errata at {errata:#x}"));
        }
        want("errata", self.m(errata), 0x9001_0000)?;
        want("errata high", self.m(ads + 0x11A8), 0)?;
        want("errata size", self.m(ads + 0x11AC), 4)?;
        want("private memory", (0..0x800).map(|i| self.m(private + i * 4)).fold(0, |a, b| a | b), 0)
    }

    fn load(&self) {
        let (source, size) = (self.get(0xC300), self.get(0xC310));
        let right = [
            self.get(0xC000) & 1 == 1,
            self.get(0xC304) == 8 << 16,
            self.get(0xC308) == 0x2000,
            self.get(0xC30C) == 7 << 16,
            self.m(source) == 6,
            // The code's last dword, then the signature's first and last.
            size >= 132 && self.m(source + size - 4) == 0xC0DE_00FF,
            self.m(self.get(0xC200)) == 0x5151_0000,
            self.m(self.get(0xC200) + 380) == 0x5151_005F,
        ];
        let described = self.describe();
        let mut s = self.s.borrow_mut();
        if let Some(i) = right.iter().position(|r| !r) {
            s.faults.push(format!("load {i}"));
        }
        if let Err(e) = described {
            s.faults.push(e);
        }
        s.starting = 3;
    }

    /// The answer to a request: its first dword.
    fn answer(&self, m: &[u32]) -> u32 {
        const DONE: u32 = 15 << 28;
        let action = m[0] & 0xFFFF;
        if action == self.refuses.get() {
            return 14 << 28 | 0x30;
        }
        if action == self.later.get() && self.s.borrow_mut().hurried.insert(action) {
            return 13 << 28;
        }
        let on = self.s.borrow().on;
        match (action, m.len()) {
            (0x4100, 4) if m[3] == 0 => DONE | 4 * TABLE.len() as u32,
            (0x4100, 4) if m[2] == 0 && m[3] == 20 => {
                for (i, &x) in TABLE.iter().enumerate() {
                    self.s.borrow_mut().mem.insert(m[1] + i as u32 * 4, x);
                }
                DONE | 20
            }
            (0x0508, 4) if !on && m[3] == 0 && (0x902..=0x907).contains(&(m[1] >> 16)) => {
                let key = m[1] >> 16;
                if m[1] & 0xFFFF != if key == 0x904 || key == 0x907 { 1 } else { 2 } {
                    self.fault(format!("length of setting {key:#x}"));
                }
                self.s.borrow_mut().rings[(key - 0x902) as usize] = m[2];
                DONE | 1
            }
            (0x4509, 2) if m[1] == 1 => {
                let mut s = self.s.borrow_mut();
                let right = s.rings.iter().all(|&r| r != 0) && s.rings[2] % 4096 == 0 && s.rings[5] % 4096 == 0;
                if !right {
                    let what = format!("rings {:x?}", s.rings);
                    s.faults.push(what);
                }
                s.on = true;
                DONE
            }
            (0x4502, 12) if on => {
                if m[1] != 1 || m[3..10] != [0, 1, 0, 0, 0, 0, 0] {
                    self.fault(format!("registration {m:x?}"));
                }
                if self.s.borrow_mut().contexts.insert(m[2], ((m[11] as u64) << 32 | m[10] as u64, false, false)).is_some() {
                    self.fault(format!("context {} registered twice", m[2]));
                }
                DONE
            }
            (0x100B, 8) if on => {
                let right = m[2] == 0x2003_0001 && m[3] == 2 && m[4] == 0x2001_0001 && m[5] != 0 && m[6] == 0x2002_0001 && m[7] > m[5];
                match self.s.borrow_mut().contexts.get_mut(&m[1]) {
                    Some(c) if right => c.1 = true,
                    _ => return 14 << 28 | 1,
                }
                DONE | 3
            }
            (0x1000, 2) if on => {
                let mut s = self.s.borrow_mut();
                if !s.contexts.get(&m[1]).is_some_and(|c| c.2) {
                    return 14 << 28 | 2;
                }
                s.runs.push(m[1]);
                DONE
            }
            (0x1001, 3) if on && m[2] < 2 => {
                let mut s = self.s.borrow_mut();
                match s.contexts.get_mut(&m[1]) {
                    Some(c) if c.1 && c.2 != (m[2] == 1) => c.2 = m[2] == 1,
                    _ => return 14 << 28 | 3,
                }
                if m[2] == 1 {
                    s.runs.push(m[1]);
                }
                drop(s);
                self.tell(1 << 28 | 0x1002, &[m[1], m[2]], 0);
                DONE
            }
            (0x4503, 2) if on => {
                let known = self.s.borrow_mut().contexts.remove(&m[1]);
                if known.is_none_or(|c| c.2) {
                    return 14 << 28 | 4;
                }
                self.tell(1 << 28 | 0x4600, &[m[1]], 0);
                DONE
            }
            (0x7000, 3) if on && m[2] == 1 << 31 | 3 => {
                self.tell(1 << 28 | 0x7001, &[m[1]], 0);
                DONE
            }
            _ => {
                self.fault(format!("message {m:x?}"));
                14 << 28 | 5
            }
        }
    }

    /// Writes a message for the driver.
    pub fn tell(&self, header: u32, data: &[u32], fence: u32) {
        let mut s = self.s.borrow_mut();
        let (ring, desc, size) = (s.rings[3], s.rings[4], s.rings[5] / 4);
        let mut tail = s.mem[&(desc + 4)];
        let head = s.mem[&desc];
        let len = data.len() as u32 + 1;
        assert!((head + size - tail - 1) % size > len, "the driver does not read");
        for v in [fence << 16 | len, 1 << 31 | header].iter().chain(data) {
            s.mem.insert(ring + tail * 4, *v);
            tail = (tail + 1) % size;
        }
        s.mem.insert(desc + 4, tail);
    }

    /// Says that `n` dwords of answers follow, which are not messages.
    pub fn babble(&self, n: u32) {
        let mut s = self.s.borrow_mut();
        let (ring, desc) = (s.rings[3], s.rings[4]);
        let tail = s.mem[&(desc + 4)];
        s.mem.insert(ring + tail * 4, 200);
        s.mem.insert(desc + 4, tail + n);
    }

    /// Breaks the ring of the answers, or of the requests.
    pub fn break_ring(&self, answers: bool) {
        let mut s = self.s.borrow_mut();
        let desc = s.rings[if answers { 4 } else { 1 }];
        s.mem.insert(desc + 8, 2);
    }

    fn read_ring(&self) {
        loop {
            let (message, fence) = {
                let mut s = self.s.borrow_mut();
                let (ring, desc, size) = (s.rings[0], s.rings[1], s.rings[2] / 4);
                let (head, tail) = (s.mem[&desc], s.mem[&(desc + 4)]);
                if head == tail || self.deaf.get() {
                    return;
                }
                let first = s.mem[&(ring + head * 4)];
                let len = first & 0xFF;
                if first >> 8 & 0xFF != 0 || len == 0 || (tail + size - head) % size < len + 1 {
                    s.faults.push(format!("cut message {first:#x}"));
                    return;
                }
                let m: Vec<u32> = (1..=len).map(|i| s.mem[&(ring + (head + i) % size * 4)]).collect();
                s.mem.insert(desc, (head + len + 1) % size);
                (m, first >> 16)
            };
            let kind = message[0] >> 28;
            if message[0] & 0xFFFF == self.mute.get() {
                continue;
            }
            if self.slow.get() && kind == 0 {
                self.tell(3 << 28, &[], fence);
            }
            let answer = self.answer(&message);
            match kind {
                0 => self.tell(answer & !(1 << 31), &[], fence),
                // Only failures of those that nobody waits for.
                2 if answer >> 28 == 14 => self.tell(answer & !(1 << 31), &[], fence),
                2 => {}
                _ => self.fault(format!("kind {kind}")),
            }
        }
    }

    fn notified(&self) {
        let first = self.get(0x19_0240);
        if first != 0 && first >> 31 == 0 {
            if first & 0xFFFF == self.mute.get() {
                return;
            }
            let len = match first & 0xFFFF {
                0x4509 => 2,
                _ => 4,
            };
            let m: Vec<u32> = (0..len).map(|i| self.get(0x19_0240 + i * 4)).collect();
            let answer = self.answer(&m);
            self.set(0x19_0240, if self.slow.get() { 11 << 28 } else { answer });
            self.set(0x19_0250, answer);
        } else if self.s.borrow().on {
            self.read_ring();
        } else {
            self.fault(String::from("a notice without a message"));
        }
    }
}

impl Io for Micro {
    fn rd(&self, r: usize) -> u32 {
        let v = self.get(r);
        match r {
            0x941C => return if self.no_reset.get() { 1 << 3 } else { 0 },
            0xC000 => {
                let mut s = self.s.borrow_mut();
                if s.starting > 0 {
                    s.starting -= 1;
                    s.running = s.starting == 0;
                    let status = match (s.running, self.stuck.get()) {
                        (false, _) => 0x76 << 1,
                        (true, 0) => 2 << 30 | 0xF0 << 8 | 0x76 << 1,
                        (true, x) => x,
                    };
                    s.regs.insert(r, status);
                }
            }
            // The late answer comes after a few looks.
            0x19_0240 if v >> 28 == 11 => self.set(r, if v & 0xF == 5 { self.get(0x19_0250) } else { v + 1 }),
            0xD08 | 0xC050 | 0xC340 | 0xC314 | 0x19_0240 => {}
            _ => self.fault(format!("read of {r:#x}")),
        }
        v
    }

    fn wr(&self, r: usize, v: u32) {
        match r {
            0x941C if v == 1 << 3 => {
                let mut s = self.s.borrow_mut();
                (s.running, s.on) = (false, false);
                s.contexts.clear();
                s.regs.insert(0xC000, 1);
                s.regs.remove(&0x19_0240);
                return;
            }
            0xC314 => {
                let old = self.get(r);
                let new = old & !(v >> 16) | v & (v >> 16) & 0xFFFF;
                self.set(r, new);
                if new & 0x11 == 0x11 {
                    self.load();
                    if !self.no_copy.get() {
                        self.set(r, new & !1);
                    }
                }
                return;
            }
            0x19_01F0 if v == 1 => return self.notified(),
            0xC180..=0xC1B8 | 0xC200 | 0xC300..=0xC310 | 0xC064 | 0x13_816C | 0xC71C | 0xCEE8 | 0x19_0240..=0x19_024C => {}
            _ => self.fault(format!("write of {v:#x} to {r:#x}")),
        }
        self.set(r, v);
    }

    fn us(&self, n: u32) {
        self.waited.set(self.waited.get() + n as u64);
    }
}

impl Shared for Micro {
    fn peek(&self, a: u32) -> u32 {
        assert!(a % 4 == 0 && (AT..AT + self.size).contains(&a), "{a:#x}");
        self.m(a)
    }
    fn poke(&self, a: u32, v: u32) {
        assert!(a % 4 == 0 && (AT..AT + self.size).contains(&a), "{a:#x}");
        self.s.borrow_mut().mem.insert(a, v);
    }
}

/// A file of the firmware's shape, with `code` dwords of code and 8 KiB of
/// private memory.
pub fn file(code: u32) -> Vec<u8> {
    let mut d = vec![0u32; 32];
    (d[0], d[1], d[2], d[4]) = (6, 225, 0x10000, 0x8086);
    (d[6], d[7], d[8], d[9]) = (225 + code, 96, 96, 1);
    (d[16], d[30]) = (70 << 16 | 83 << 8, 0x2000);
    d.extend((0..code).map(|i| if i == code - 1 { 0xC0DE_00FF } else { 0xC0DE_0000 }));
    d.extend((0..96).map(|i| 0x5151_0000 | i));
    d.iter().flat_map(|x| x.to_le_bytes()).collect()
}
