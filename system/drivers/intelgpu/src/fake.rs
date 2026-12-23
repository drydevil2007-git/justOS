//! A display engine made of a register map, with monitors plugged in: it
//! checks that what the driver writes comes in a legal order and adds up to
//! a picture. Written by the same hand as the driver: what was misread in
//! the manuals is wrong in both.

use crate::clocks::Gen;
use crate::display::{dividers, tc_of, Chip, Display, Io, Pch};
use crate::monitor::Child;
use crate::mst_fake::{Hub, Thing};
use crate::plan_planes;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

#[path = "cx0_fake.rs"]
mod cx0_fake;
use cx0_fake::aux_base;

pub struct Plug {
    pub ddi: u8,
    pub pin: u8,
    pub hpd: u32,
    pub edid: Vec<u8>,
    pub dp: bool,
    /// The fastest link the cable takes (it fails to train above).
    pub cable_khz: u32,
    /// The lanes a USB-C plug gives to DisplayPort; 0: another connector.
    pub alt: u32,
    pub tunnel: bool,
    pub hub: Option<Rc<Hub>>,
}

/// Where the model keeps that the Type-C block was woken.
const AWAKE: usize = usize::MAX;
/// That the power controller agreed to a new core clock, and the voltage it
/// was given last.
const AGREED: usize = usize::MAX - 1;
const LEVEL: usize = usize::MAX - 2;
/// The codec's buffers, 32 words for each transcoder.
const ELD: usize = 1 << 32;

pub struct Fake {
    gen: Gen,
    r: RefCell<BTreeMap<usize, u32>>,
    plugs: RefCell<Vec<Plug>>,
    /// Per DDI: the monitor's registers.
    dpcd: RefCell<BTreeMap<(u8, u32), u8>>,
    i2c_at: Cell<usize>,
    gmbus: Cell<(usize, usize)>,
    now: Cell<u64>,
    /// The pipes with time slots on a hub's link, in their order.
    slots: RefCell<Vec<(u8, usize)>>,
    pub errors: RefCell<BTreeSet<String>>,
    ref_khz: u32,
    /// Messages a Meteor Lake PHY will not answer.
    deaf: Cell<u32>,
}

fn combo_base(phy: u8) -> usize {
    [0x16_2000, 0x6_C000, 0x16_0000, 0x16_1000, 0x16_B000][phy as usize]
}

impl Fake {
    fn get(&self, r: usize) -> u32 {
        *self.r.borrow().get(&r).unwrap_or(&0)
    }
    fn put(&self, r: usize, v: u32) {
        self.r.borrow_mut().insert(r, v);
    }
    fn bad(&self, s: String) {
        self.errors.borrow_mut().insert(s);
    }

    fn new(gen: Gen, ref_khz: u32) -> Fake {
        let f = Fake {
            gen,
            r: Default::default(),
            plugs: Default::default(),
            dpcd: Default::default(),
            i2c_at: Cell::new(0),
            gmbus: Cell::new((0, 0)),
            now: Cell::new(0),
            slots: Default::default(),
            errors: Default::default(),
            ref_khz,
            deaf: Cell::new(0),
        };
        f.put(0x4_6000, 3 << 26 | 1348); // 675 MHz
        f.put(0x4_6010, 3 << 30);
        if gen == Gen::Bdw {
            f.put(0x4_6000, 0);
            f.put(0x4_6010, 0);
            // The core clock's PLL locked, at 540 MHz; B, C and D wired.
            f.put(0x13_0040, 1 << 30 | 1 << 26);
            f.put(0xC_2014, 7);
            f.put(0xC_6204, 24);
            // 1.8 us, in the new place; the old one would be too short.
            f.put(0x14_5D10, 1);
            f.put(0x14_5D14, 18 << 24);
            f.put(0x4_3408, 1 << 31);
            f.put(0x4_5108, 1 << 31 | 0x1234);
            for d in 0..5 {
                f.put(0x4_6100 + d * 4, 7 << 29);
            }
        } else if gen != Gen::Skl {
            f.put(0x4_6010, 0);
            let ratio = match ref_khz {
                24_000 => 54,
                19_200 => 68,
                _ => 34,
            };
            f.put(0x4_6070, 3 << 30 | if gen == Gen::Rkl { ratio * 2 } else { ratio });
            f.put(0x4_6000, if gen == Gen::Rkl { 2 << 22 } else { 0 } | 7 << 19 | if ref_khz == 24_000 { 1294 } else { 1304 });
            f.put(0x5_1004, match ref_khz { 24_000 => 0, 19_200 => 1, _ => 2 } << 29);
            for phy in 0..5 {
                f.put(combo_base(phy) + 0x100, 1 << 31);
            }
            // Every DDI's clock off.
            f.put(0x16_4280, 0xFC00 | 7 << 24 | 0x30);
            f.put(0x16_42BC, 0xFC00 | 7 << 24 | 0x30);
        } else {
            f.put(0x6_C05C, 0x1F << 15);
        }
        if matches!(gen, Gen::Icl | Gen::Tgl | Gen::Adlp) {
            f.put(0x16_4280, 0xFC00 | 7 << 24 | 0x30 | 7 << 12 | 7 << 21);
        }
        if gen == Gen::Adlp {
            // Every Type-C PHY held in reset by an earlier plug.
            for tc in 0..4 {
                for ln in 0..2 {
                    f.put(dkl(tc, ln, 0x14), 1 << 11);
                }
            }
        }
        for d in 0..9 {
            f.put(0x6_4000 + d * 0x100, 1 << 7);
        }
        if gen.cx0() {
            f.cx0_new();
        }
        f
    }

    fn phy(&self, ddi: u8) -> u8 {
        match (self.gen, ddi) {
            (Gen::Rkl, 3..) => ddi - 1,
            (Gen::Adls, 3..) => ddi - 2,
            _ => ddi,
        }
    }

    /// The clock a DDI gets, in kHz: the TMDS clock or the link rate.
    fn ddi_clock(&self, ddi: u8) -> Option<u32> {
        if self.gen.cx0() {
            return self.cx0_clock(ddi);
        }
        if let Some(tc) = tc_of(self.gen, ddi) {
            return self.tc_clock(ddi, tc);
        }
        let phy = self.phy(ddi);
        if self.gen == Gen::Bdw {
            let sel = self.get(0x4_6100 + ddi as usize * 4) >> 29;
            return match sel {
                0..=2 => Some([540_000, 270_000, 162_000][sel as usize]),
                4 | 5 => {
                    let v = self.get(if sel == 4 { 0x4_6040 } else { 0x4_6060 });
                    let (n, p, r) = (v >> 16 & 0x1FF, v >> 8 & 0x3F, v & 0xFF);
                    // 2 x 2700 MHz x N/2 / (R/2 x P) / 10.
                    (v >> 28 == 0xB && p * r != 0).then(|| (540_000 * n as u64 / (p * r) as u64) as u32)
                }
                _ => None,
            };
        }
        if self.gen == Gen::Skl {
            let c = self.get(0x6_C05C);
            if c & 1 << (15 + ddi) != 0 || c & 1 << (ddi * 3) == 0 {
                return None;
            }
            let id = (c >> (ddi * 3 + 1) & 3) as usize;
            if id == 0 || self.get([0, 0x4_6014, 0x4_6040, 0x4_6060][id]) >> 31 == 0 {
                return None;
            }
            let ctrl = self.get(0x6_C058) >> (id * 6);
            if ctrl & 1 == 0 {
                return None;
            }
            if ctrl & 1 << 5 == 0 {
                return Some([540_000, 270_000, 0, 162_000][(ctrl >> 1 & 3) as usize]);
            }
            let (a, b) = (self.get(0x6_C038 + id * 8) as u64, self.get(0x6_C03C + id * 8) as u64);
            let q = if b & 1 << 7 != 0 { b >> 8 & 0xFF } else { 1 };
            let p = [1, 2, 3, 0, 7][(b >> 2 & 7) as usize];
            let k = [5, 2, 3, 1][(b >> 5 & 3) as usize];
            let dco = (a & 0x1FF) * 24_000 + ((a >> 9 & 0x7FFF) * 24_000) / 0x8000;
            return Some((dco / (p * q * k * 5)) as u32);
        }
        let off = [10, 11, 24, 4, 5];
        let (r, bit, sel) = match self.gen {
            Gen::Rkl => (0x16_4280, phy + 10, [0, 2, 4, 27][phy as usize]),
            Gen::Adls if phy >= 3 => (0x16_42BC, off[phy as usize], (phy - 3) * 2),
            _ => (0x16_4280, off[phy as usize], phy * 2),
        };
        let v = self.get(r);
        if v & 1 << bit != 0 {
            return None;
        }
        let id = (v >> sel & 3) as usize;
        let enable = self.get(match (self.gen, id) {
            (Gen::Ehl, 2) => 0x4_6030,
            _ => [0x4_6010, 0x4_6014, 0x4_6018, 0x4_6030][id],
        });
        if enable >> 31 == 0 {
            return None;
        }
        let cfg = match (self.gen, id) {
            (Gen::Ehl, 2) => 0x16_4200,
            (Gen::Icl | Gen::Ehl, _) => 0x16_4000 + id * 0x80,
            (_, 3) => 0x16_42C0,
            _ => 0x16_4284 + id * 8,
        };
        let (a, b) = (self.get(cfg) as u64, self.get(cfg + 4) as u64);
        let q = if b & 1 << 9 != 0 { b >> 10 & 0xFF } else { 1 };
        let p = [0, 2, 3, 0, 5, 0, 0, 0, 7][(b >> 2 & 15) as usize];
        let k = [0, 1, 2, 0, 3][(b >> 6 & 7) as usize];
        let reference = if self.ref_khz == 38_400 { 19_200 } else { self.ref_khz } as u64;
        let double = self.ref_khz == 38_400 && !matches!(self.gen, Gen::Icl | Gen::Rkl);
        let frac = (a >> 10 & 0x7FFF) * if double { 2 } else { 1 };
        let dco = (a & 0x3FF) * reference + frac * reference / 0x8000;
        Some((dco / (p * q * k * 5)) as u32)
    }

    /// A Type-C DDI's clock, from its own PLL.
    fn tc_clock(&self, ddi: u8, tc: u8) -> Option<u32> {
        let gate = if tc < 3 { 12 + tc } else { 18 + tc };
        let pll = self.get(if self.gen == Gen::Adlp { 0x4_6038 + tc as usize * 8 } else { 0x4_6030 + tc as usize * 4 });
        if self.get(0x4_6100 + ddi as usize * 4) != 8 << 28 || self.get(0x16_4280) >> gate & 1 != 0 || pll >> 30 != 3 {
            return None;
        }
        let mg = |a: usize| self.get(0x16_8000 + tc as usize * 0x1000 + a) as u64;
        let (high, m1, m2, frac) = if self.gen == Gen::Icl {
            let v = mg(0xA00);
            (mg(0x8D4), mg(0xA04) & 15, v & 0xFF, if v >> 30 & 1 != 0 { v >> 8 & 0x3F_FFFF } else { 0 })
        } else {
            let (v, b) = (self.get(dkl(tc, 2, 0x200)) as u64, self.get(dkl(tc, 2, 0x214)) as u64);
            (self.get(dkl(tc, 2, 0xD4)) as u64, v >> 8 & 15, v & 0xFF, if b >> 30 & 1 != 0 { b >> 8 & 0x3F_FFFF } else { 0 })
        };
        let div = [2, 3, 5, 7][(high >> 12 & 3) as usize] * (high >> 8 & 15) * 5;
        let dco = (self.ref_khz as u64 * m1 * ((m2 << 22) + frac) + (1 << 21)) >> 22;
        if !(7_990_000..=10_000_000).contains(&dco) {
            self.bad(format!("DDI {ddi}: its PLL at {dco} kHz"));
        }
        Some(((dco + div / 2) / div) as u32)
    }

    /// Whether the Type-C block sleeps: its registers read as ones.
    fn cold(&self) -> bool {
        match self.gen {
            Gen::Tgl => self.get(AWAKE) == 0,
            Gen::Icl => self.get(AWAKE) == 0 && !self.plugs.borrow().iter().any(|p| p.alt != 0),
            _ => false,
        }
    }

    /// A Type-C port's FIA and place there.
    fn fia(&self, tc: u8) -> (usize, u32) {
        if self.gen == Gen::Icl {
            (0x16_3000, tc as u32)
        } else {
            ([0x16_3000, 0x16_E000, 0x16_F000][tc as usize / 2], tc as u32 % 2)
        }
    }

    /// The display has the PHY.
    fn owned(&self, ddi: u8, tc: u8) -> bool {
        if self.gen.cx0() {
            return self.cx0_owned(ddi);
        }
        if self.gen == Gen::Adlp {
            return self.get(0x6_4000 + ddi as usize * 0x100) & 1 << 6 != 0;
        }
        let (fia, i) = self.fia(tc);
        self.get(fia + 0x894) >> i & 1 != 0
    }

    /// A Type-C port's part in a picture.
    fn tc_picture(&self, ddi: u8, tc: u8, dp: bool, lanes: u32) {
        let alt = self.plugs.borrow().iter().find(|p| p.ddi == ddi).map_or(0, |p| p.alt);
        let (fia, i) = self.fia(tc);
        let mode = |ln: usize| if self.gen == Gen::Icl { self.get(0x16_83A0 + tc as usize * 0x1000 + ln * 0x400) } else { self.get(dkl(tc, ln, 0xA0)) } >> 6 & 3;
        let high = if self.gen == Gen::Icl { self.get(0x16_88D4 + tc as usize * 0x1000) } else { self.get(dkl(tc, 2, 0xD4)) };
        let split = if lanes == 1 { 1 } else { 2 };
        if !self.owned(ddi, tc) {
            self.bad(format!("DDI {ddi}: a PHY that is not the display's"));
        }
        if self.get(fia + 0x8C0) >> (i * 4) & 15 != (1 << lanes) - 1 || alt != 0 && lanes > alt {
            self.bad(format!("DDI {ddi}: {lanes} lanes of {alt}"));
        }
        if (mode(0), mode(1)) != (split, split) || (high >> 16 & 1 == 0) != dp || !dp && alt != 0 {
            self.bad(format!("DDI {ddi}: lane modes {} {}, DisplayPort {dp}", mode(0), mode(1)));
        }
    }

    fn io_power(&self, ddi: u8) -> bool {
        if self.gen == Gen::Bdw {
            return self.get(0x4_5404) >> 30 & 1 != 0;
        }
        if self.gen.cx0() {
            // The PHY has its own.
            return true;
        }
        let (r, i) = if self.gen == Gen::Skl { (0x4_5404, ddi as u32 + 1) } else { (0x4_5454, ddi as u32) };
        self.get(r) >> (i * 2) & 1 != 0
    }

    fn port_of(&self, func: u32) -> u8 {
        if self.gen.ver() >= 12 {
            (func >> 27 & 15) as u8 - 1
        } else {
            (func >> 28 & 7) as u8
        }
    }

    fn trans_clock(&self, pipe: usize, ddi: u8) -> bool {
        self.get(0x4_6140 + pipe * 4) >> if self.gen.ver() >= 12 { 28 } else { 29 } == ddi as u32 + 1
    }

    fn tp(&self, ddi: u8) -> u32 {
        if self.gen.ver() < 12 {
            return self.get(0x6_4040 + ddi as usize * 0x100);
        }
        self.leader(ddi).map_or(0, |p| self.get(0x6_0540 + p * 0x1000))
    }

    /// The transcoder that drives a port's link, from display 12.
    fn leader(&self, ddi: u8) -> Option<usize> {
        let p = (0..4).find(|p| self.get(0x6_0400 + p * 0x1000) >> 27 & 15 == ddi as u32 + 1)?;
        let func = self.get(0x6_0400 + p * 0x1000);
        Some(if func >> 24 & 7 == 3 { (func >> 10 & 3) as usize } else { p })
    }

    /// The transcoders with a picture for a hub on this port.
    fn several(&self, ddi: u8) -> Vec<usize> {
        let on = |p: &usize| {
            let f = self.get(0x6_0400 + p * 0x1000);
            f >> 31 != 0 && f >> 24 & 7 == 3 && self.port_of(f) == ddi
        };
        (0..4).filter(on).collect()
    }

    /// A transcoder's picture takes time slots or gives them back: the link
    /// changes over.
    fn change_over(&self, pipe: usize, func: u32) {
        let ddi = self.port_of(func);
        let mut slots = self.slots.borrow_mut();
        if func >> 8 & 1 != 0 {
            slots.push((ddi, pipe));
        } else {
            slots.retain(|s| *s != (ddi, pipe));
        }
        let status = if self.gen.ver() < 12 { 0x6_4044 + ddi as usize * 0x100 } else { 0x6_0544 + (func >> 10 & 3) as usize * 0x1000 };
        if self.get(status) >> 24 & 1 != 0 {
            self.bad(String::from("the link's change is not waited for"));
        }
        if func >> 31 == 0 || self.get(0x7_0008 + pipe * 0x1000) >> 30 != 0 {
            self.bad(format!("pipe {pipe}: slots changed with the transcoder on, or its port off"));
        }
        self.put(status, self.get(status) | 1 << 24);
        let sizes: Vec<u32> = slots.iter().filter(|s| s.0 == ddi).map(|s| (self.get(0x6_0030 + s.1 * 0x1000) >> 25) + 1).collect();
        if let Some(h) = self.plugs.borrow().iter().find(|p| p.ddi == ddi).and_then(|p| p.hub.clone()) {
            h.change_over(&sizes);
        }
    }

    /// The pipes that show something on a hub, and the size their monitor
    /// wants.
    fn on_hub(&self, ddi: u8) -> Vec<(usize, (u32, u32))> {
        let pipes: Vec<usize> = self.slots.borrow().iter().filter(|s| s.0 == ddi).map(|s| s.1).collect();
        let link = self.ddi_clock(ddi).unwrap() as u64;
        let clocks: Vec<u32> = pipes.iter().map(|p| (link * self.get(0x6_0040 + p * 0x1000) as u64 / self.get(0x6_0044 + p * 0x1000) as u64) as u32).collect();
        for (p, k) in pipes.iter().zip(&clocks) {
            let total = |r: usize| (self.get(r + p * 0x1000) >> 16) as u64 + 1;
            let hz = *k as u64 * 1000 / (total(0x6_0000) * total(0x6_000C));
            assert!((58..=61).contains(&hz), "pipe {p}: {k} kHz, {hz} Hz");
        }
        let hub = self.plugs.borrow().iter().find(|p| p.ddi == ddi).unwrap().hub.clone().unwrap();
        let shown = hub.shown(&clocks);
        assert_eq!(shown.len(), pipes.len());
        let size = |e: Vec<u8>| (e[56] as u32 | (e[58] as u32 >> 4) << 8, e[59] as u32 | (e[61] as u32 >> 4) << 8);
        let mut out: Vec<_> = pipes.into_iter().zip(shown).map(|(p, e)| (p, size(e.expect("a stream for nobody")))).collect();
        out.sort_unstable();
        out
    }

    /// The picture on a pipe: (DDI, active size, source size).
    /// The core clock in kHz, by what makes it, not by the number the
    /// driver writes for the hardware's timers.
    fn core_clock(&self) -> u32 {
        let v = self.get(0x4_6000);
        let khz = match self.gen {
            Gen::Bdw => return [450_000, 540_000, 337_500, 675_000][(self.get(0x13_0040) >> 26 & 3) as usize],
            Gen::Skl if v & 1 << 19 == 0 => {
                let high = matches!(self.get(0x6_C058) >> 1 & 7, 4 | 5);
                [[450_000, 540_000, 337_500, 675_000], [432_000, 540_000, 308_571, 617_143]][high as usize][(v >> 26 & 3) as usize]
            }
            Gen::Skl => 0,
            _ => {
                let pll = self.get(0x4_6070);
                if pll >> 30 != 3 || v >> 19 & 7 != 7 {
                    self.bad(format!("the core clock's PLL {pll:#x}, select {v:#x}"));
                }
                if self.gen.cx0() { self.squashed() } else { (pll & 0xFF) * self.ref_khz / [2, 3, 4, 8][(v >> 22 & 3) as usize] }
            }
        };
        // Lunar Lake says where the memory side's clock comes from instead.
        if self.gen == Gen::Lnl {
            if v != 7 << 19 | 1 << 25 {
                self.bad(format!("the core clock's select {v:#x}"));
            }
            return khz;
        }
        let said = (v & 0x7FF) * 500 + 1000;
        if khz.abs_diff(said) > 250 {
            self.bad(format!("the core clock is {khz} kHz, said to be {said}"));
        }
        khz
    }

    /// A write that changes the core clock.
    fn clock_change(&self, r: usize) {
        if self.gen.cx0() {
            return;
        }
        if self.get(AGREED) == 0 {
            self.bad(format!("core clock ({r:#x}) changed without asking"));
        }
        if self.gen != Gen::Adlp && [0, 0x1000, 0x2000, 0x3000, 0xF000].iter().any(|o| self.get(0x7_0008 + o) >> 30 != 0) {
            self.bad(format!("core clock ({r:#x}) changed under a pipe"));
        }
    }

    pub fn picture(&self, pipe: usize) -> Option<(u8, (u32, u32), (u32, u32))> {
        let o = pipe * 0x1000;
        if self.get(0x7_0008 + o) >> 31 == 0 {
            return None;
        }
        let func = self.get(0x6_0400 + o);
        let ddi = self.port_of(func);
        let size = |r: usize| (self.get(r) & 0xFFFF) + 1;
        let active = (size(0x6_0000 + o), size(0x6_000C + o));
        let total = (self.get(0x6_0000 + o) >> 16) + 1;
        let lines = (self.get(0x6_000C + o) >> 16) + 1;
        let src = self.get(0x6_001C + o);
        let src = ((src >> 16) + 1, (src & 0xFFFF) + 1);
        if func >> 31 == 0 || !self.trans_clock(pipe, ddi) || !self.io_power(ddi) {
            self.bad(format!("pipe {pipe}: a transcoder without its port, clock or power"));
        }
        if self.get(0x6_4000 + ddi as usize * 0x100) >> 31 == 0 {
            self.bad(format!("pipe {pipe}: DDI {ddi} is off"));
        }
        let core = self.core_clock();
        let Some(clock) = self.ddi_clock(ddi) else {
            self.bad(format!("DDI {ddi} has no clock"));
            return None;
        };
        let lanes = (func >> 1 & 7) + 1;
        if self.gen.cx0() {
            self.cx0_picture(ddi, func >> 24 & 7 >= 2, lanes);
            self.granted(core, clock);
        } else if let Some(tc) = tc_of(self.gen, ddi) {
            let dp = func >> 24 & 7 >= 2;
            self.tc_picture(ddi, tc, dp, if dp { lanes } else { 4 });
        }
        let hub = func >> 24 & 7 == 3;
        let slots = (self.get(0x6_0030 + o) >> 25) + 1;
        if hub {
            if func >> 8 & 1 == 0 || self.slots.borrow().iter().filter(|s| **s == (ddi, pipe)).count() != 1 {
                self.bad(format!("pipe {pipe}: a picture for a hub without time slots"));
            }
            if self.gen.ver() < 12 && func >> 10 & 3 != 0 {
                self.bad(format!("pipe {pipe}: a leader before display 12"));
            }
        } else if func >> 24 & 7 == 2 && slots != 64 {
            self.bad(format!("pipe {pipe}: transfer units of {slots}"));
        }
        let pixel = if func >> 24 & 7 >= 2 {
            // Several pictures, or enhanced framing: not both.
            if (self.tp(ddi) >> 27 & 1, self.tp(ddi) >> 18 & 1) != (hub as u32, !hub as u32) {
                self.bad(format!("DDI {ddi}: the wrong kind of link"));
            }
            if self.tp(ddi) >> 8 & 7 != 3 {
                self.bad(format!("DDI {ddi}: the link does not carry the picture"));
            }
            let (m, n) = (self.get(0x6_0040 + o) as u64, self.get(0x6_0044 + o) as u64);
            let (dm, dn) = ((self.get(0x6_0030 + o) & 0xFF_FFFF) as u64, self.get(0x6_0034 + o) as u64);
            let pixel = clock as u64 * m / n;
            let load = dm * 1000 / dn;
            if load > slots as u64 * 1000 / 64 || (pixel * 24 * 1000 / (clock as u64 * lanes as u64 * 8)).abs_diff(load) > 3 {
                self.bad(format!("DDI {ddi}: data ratio {load}"));
            }
            pixel as u32
        } else {
            clock
        };
        if pixel > core * if self.gen.ver() >= 11 { 2 } else { 1 } {
            self.bad(format!("pipe {pipe}: {pixel} kHz with the core at {core}"));
        }
        let hz = pixel as u64 * 1000 / (total as u64 * lines as u64);
        if !(29..=61).contains(&hz) {
            self.bad(format!("pipe {pipe}: {hz} Hz"));
        }
        let bdw = self.gen == Gen::Bdw;
        let (ctl, window) = if bdw { (0x6_8080, 0x6_8074) } else { (0x6_8180, 0x6_8174) };
        let scaler = self.get(ctl + pipe * 0x800) >> 31 != 0;
        if scaler != (src != active) || scaler && self.get(window + pipe * 0x800) != active.0 << 16 | active.1 {
            self.bad(format!("pipe {pipe}: {src:?} on {active:?}, scaler {scaler}"));
        }
        if bdw && self.get(0x7_0180 + o) >> 31 != 0 {
            let wm = self.get([0x4_5100, 0x4_5104, 0x4_5200][pipe]) >> 16;
            // Bytes the pipe eats in 1.8 us, in lines of 64.
            if (wm as u64) * 64 < pixel as u64 * 4 * 18 / 10_000 || wm > 255 {
                self.bad(format!("pipe {pipe}: watermark {wm}"));
            }
            if self.get(0x7_0180 + o) >> 26 & 15 != 6 || self.get(0x7_0188 + o) < src.0 * 4 || self.get(0x7_0188 + o) % 64 != 0 {
                self.bad(format!("pipe {pipe}: plane {:#x}, {} bytes a line", self.get(0x7_0180 + o), self.get(0x7_0188 + o)));
            }
        } else if self.get(0x7_0180 + o) >> 31 != 0 {
            let size = self.get(0x7_0190 + o);
            if ((size & 0xFFFF) + 1, (size >> 16) + 1) != src {
                self.bad(format!("pipe {pipe}: the plane does not cover it"));
            }
            let (buf, wm) = (self.get(0x7_027C + o), self.get(0x7_0240 + o));
            let room = (buf >> 16 & 0xFFF) + 1 - (buf & 0xFFF);
            if wm >> 31 == 0 || wm & 0xFFF > room || buf == 0 {
                self.bad(format!("pipe {pipe}: watermark {wm:#x} in {room} blocks"));
            }
            for other in (0..pipe).filter(|p| self.get(0x7_0180 + p * 0x1000) >> 31 != 0) {
                let b = self.get(0x7_027C + other * 0x1000);
                // Alder Lake-P: A and D, B and C have a half each, and both
                // halves count from zero.
                let half = |p: usize| p == 1 || p == 2;
                if self.gen.ver() >= 13 && half(other) != half(pipe) {
                    continue;
                }
                if buf & 0xFFF <= b >> 16 && b & 0xFFF <= buf >> 16 {
                    self.bad(format!("pipes {other} and {pipe} share buffer blocks"));
                }
            }
        }
        Some((ddi, active, src))
    }

    fn lanes_status(&self, ddi: u8, r: u32) -> u8 {
        let d = |a: u32| *self.dpcd.borrow().get(&(ddi, a)).unwrap_or(&0);
        let plugs = self.plugs.borrow();
        let Some(p) = plugs.iter().find(|p| p.ddi == ddi) else { return 0 };
        let rate = d(0x100) as u32 * 27_000;
        let buf = self.get(0x6_4000 + ddi as usize * 0x100);
        let lanes = (d(0x101) & 31) as u32;
        let pattern = self.tp(ddi) >> 8 & 7;
        let wire = self.ddi_clock(ddi) == Some(rate) && buf >> 31 != 0 && (buf >> 1 & 7) + 1 == lanes && self.tp(ddi) >> 31 != 0;
        let code = [162_000, 270_000, 540_000].iter().position(|r| *r == rate);
        let wire = wire && (self.gen != Gen::Adlp || ddi < 3 || code == Some((buf >> 20 & 15) as usize));
        // It wants swing 1, then pre-emphasis 1 for the symbols.
        let strong = (0..lanes).all(|l| d(0x103 + l) & 3 >= 1);
        let shaped = (0..lanes).all(|l| d(0x103 + l) >> 3 & 3 >= 1);
        let said = match d(0x102) & 15 {
            0 => 3,
            1 => 0,
            2 => 1,
            3 => 4,
            _ => 7,
        };
        let clock = wire && strong && said == pattern && rate <= p.cable_khz;
        let symbols = clock && shaped && pattern != 0;
        let lane = |l: u32| if l >= lanes { 0 } else if symbols { 7 } else { clock as u8 };
        match r {
            0x202 | 0x203 => lane((r - 0x202) * 2) | lane((r - 0x202) * 2 + 1) << 4,
            0x204 => symbols as u8,
            0x206 | 0x207 => if clock { 0x55 } else { 0x11 },
            _ => d(r),
        }
    }

    fn aux(&self, ch: u8, ctl: u32) {
        let base = match self.gen {
            Gen::Mtl | Gen::Lnl => aux_base(self.gen, ch),
            Gen::Bdw if ch > 0 => 0xE_4010 + ch as usize * 0x100,
            _ => 0x6_4010 + ch as usize * 0x100,
        };
        let done = |ok: bool, reply: &[u8]| {
            for (i, c) in reply.chunks(4).enumerate() {
                let mut w = [0; 4];
                w[..c.len()].copy_from_slice(c);
                self.put(base + 4 + i * 4, u32::from_be_bytes(w));
            }
            self.put(base, if ok { 1 << 30 | (reply.len() as u32) << 20 } else { 1 << 28 | 1 << 30 });
        };
        if self.gen == Gen::Bdw {
            // 600 us, 2 MHz from the south bridge's 24 or the core's 540;
            // a desktop's south bridge, at 125, may want 72.
            let desktop = ch > 0 && self.get(0xC_6204) == 125;
            if desktop && ctl & 0x7FF == 63 {
                return done(false, &[]);
            }
            let div = if desktop { 72 } else if ch > 0 { 12 } else { 270 };
            if ctl >> 26 & 3 != 1 || ctl & 0xF_FFFF != 3 << 16 | div {
                self.bad(format!("AUX {ch}: {ctl:#x}"));
            }
        }
        if self.gen.ver() >= 11 && !self.gen.cx0() && self.get(0x4_5444) >> (ch * 2) & 1 == 0 {
            self.bad(format!("AUX {ch} without power"));
        }
        let n = (ctl >> 20 & 31) as usize;
        let msg: Vec<u8> = (0..5).flat_map(|i| self.get(base + 4 + i * 4).to_be_bytes()).take(n).collect();
        let addr = (msg[0] as u32 & 15) << 16 | (msg[1] as u32) << 8 | msg[2] as u32;
        let plugs = self.plugs.borrow();
        let Some(p) = plugs.iter().find(|p| p.ddi == ch && p.dp) else { return done(false, &[]) };
        let len = msg.get(3).map_or(0, |l| *l as usize + 1);
        let mut edid = p.edid.clone();
        if let Some(h) = &p.hub {
            let status = matches!(addr, 0x202..=0x207 | 0x200C..=0x200E);
            match msg[0] >> 4 {
                8 if !h.wr(addr, &msg[4..]) => return done(false, &[]),
                9 if !status => {
                    let mut r = vec![0; len + 1];
                    let ok = h.rd(addr, &mut r[1..]);
                    return done(ok, if ok { &r } else { &[] });
                }
                _ => {}
            }
            if matches!(msg[0] >> 4, 1 | 4 | 5) && h.streams() {
                self.bad(String::from("a hub with several pictures asked for one description"));
            }
            edid = h.first();
        }
        match msg[0] >> 4 {
            8 => {
                for (i, b) in msg[4..].iter().enumerate() {
                    self.dpcd.borrow_mut().insert((ch, addr + i as u32), *b);
                }
                done(true, &[0]);
            }
            9 => {
                let mut r = vec![0];
                let from = if addr >= 0x200C { 0x202 + addr - 0x200C } else { addr };
                r.extend((0..len as u32).map(|i| self.lanes_status(ch, from + i)));
                done(true, &r);
            }
            4 => {
                self.i2c_at.set(msg[4] as usize);
                done(true, &[0]);
            }
            5 | 1 => {
                let at = self.i2c_at.get();
                let mut r = vec![0];
                r.extend(edid[at.min(edid.len())..].iter().take(len));
                self.i2c_at.set(at + len);
                done(true, &r);
            }
            c => self.bad(format!("AUX command {c}")),
        }
    }
}

/// Where the model keeps a Dekel PHY's register: bank and offset.
fn dkl(tc: u8, bank: usize, at: usize) -> usize {
    0x1000_0000 + ((tc as usize) << 16) + (bank << 12) + at
}

impl Fake {
    /// The Dekel register behind the 4 KB window.
    fn window(&self, r: usize) -> usize {
        let tc = (r - 0x16_8000 >> 12) as u8;
        if self.get(0x4_5444) >> ((tc + 3) * 2) & 1 == 0 {
            self.bad(format!("Type-C PHY {tc} used without power"));
        }
        let bank = self.get(0x10_10A0 + tc as usize / 4 * 4) >> (tc % 4 * 8) & 15;
        dkl(tc, bank as usize, r & 0xFFF)
    }
}

impl Io for Rc<Fake> {
    fn rd(&self, r: usize) -> u32 {
        let sum = |f: &dyn Fn(&Plug, u8) -> u32| self.plugs.borrow().iter().filter_map(|p| Some((p, tc_of(self.gen, p.ddi)?))).fold(0, |m, (p, tc)| m | f(p, tc));
        match r {
            0x16_3000..=0x16_3FFF | 0x16_E000..=0x16_EFFF if self.gen == Gen::Lnl => {
                self.bad(format!("{r:#x} is not Lunar Lake's"));
                0
            }
            0x16_3880..=0x16_38C0 | 0x16_E880..=0x16_E8C0 | 0x16_F880..=0x16_F8C0 if self.cold() => !0,
            0x16_3880 | 0x16_E880 | 0x16_F880 | 0x16_3890 | 0x16_E890 | 0x16_F890 | 0x16_38A0 | 0x16_E8A0 | 0x16_F8A0 => {
                let here = |p: &Plug, tc: u8| {
                    let (fia, i) = self.fia(tc);
                    let lanes = if p.alt == 0 { 0 } else { (1 << p.alt) - 1 };
                    if fia != r & !0xFFF {
                        return 0;
                    }
                    match r & 0xFFF {
                        // Assignments C and D.
                        0x880 => [0, 4, 4, 0, 3][p.alt as usize] << (i * 4),
                        0x890 => ((!p.tunnel) as u32) << i,
                        _ => (lanes | ((p.alt != 0) as u32) << 5 | (p.tunnel as u32) << 6) << (i * 8),
                    }
                };
                sum(&here) | if r == 0x16_38A0 && self.gen != Gen::Icl { 1 << 4 } else { 0 }
            }
            0x16_FE50 => self.pica(),
            0x4_4470 => sum(&|p, tc| if self.get(0x4_4038) >> (tc * 4) & 8 == 0 { 0 } else { ((p.alt != 0) as u32) << (16 + tc) | (p.tunnel as u32) << tc }),
            0x16_1500..=0x16_150C => sum(&|p, tc| if r == 0x16_1500 + tc as usize * 4 && !p.tunnel { 4 | self.pins(p) } else { 0 }),
            0x16_8000..=0x16_DFFF if self.gen.ver() >= 12 && !self.gen.cx0() => {
                let r = self.window(r);
                if r & 0xFFFF == 0x236C { 1 << 15 } else { self.get(r) }
            }
            0xC_4000 => self.plugs.borrow().iter().fold(0, |m, p| m | p.hpd),
            0xC_510C => {
                let (plug, at) = self.gmbus.get();
                self.gmbus.set((plug, at + 4));
                let plugs = self.plugs.borrow();
                let e = &plugs[plug].edid;
                u32::from_le_bytes([0, 1, 2, 3].map(|i| *e.get(at + i).unwrap_or(&0xFF)))
            }
            _ => self.get(r),
        }
    }

    fn wr(&self, r: usize, v: u32) {
        if self.cx0_wr(r, v) {
            return;
        }
        let r = if self.gen.ver() >= 12 && (0x16_8000..=0x16_DFFF).contains(&r) { self.window(r) } else { r };
        let old = self.get(r);
        let mut v = v;
        if self.gen == Gen::Bdw {
            match r {
                0x6_C000..=0x6_CFFF | 0x4_5444 | 0x4_5454 | 0x4_5504 | 0x4_5008 | 0x4_4300..=0x4_43FF => self.bad(format!("{r:#x} is not Broadwell's")),
                0x6_8100..=0x6_8FFF if r & 0x7FF >= 0x100 => self.bad(format!("{r:#x} is not Broadwell's")),
                0x7_0190..=0x7_2FFF if matches!(r & 0xFFF, 0x190 | 0x18C | 0x240..=0x27C) => self.bad(format!("{r:#x} is not Broadwell's")),
                0x4_5100 | 0x4_5104 | 0x4_5200 if self.get(0x4_5108) >> 31 != 0 => self.bad(String::from("watermarks changed under the deep ones")),
                0x7_0180 if v >> 31 == 0 && old >> 31 != 0 && self.get(0x4_3408) >> 31 != 0 => self.bad(String::from("plane A off with IPS on")),
                0x4_6040 | 0x4_6060 => {
                    let sel = if r == 0x4_6040 { 4 } else { 5 };
                    if (0..5).any(|d| self.get(0x4_6100 + d * 4) >> 29 == sel && self.get(0x6_4000 + d * 0x100) >> 31 != 0) {
                        self.bad(format!("PLL {r:#x} changed under a port"));
                    }
                }
                0xE_4110 | 0xE_4210 | 0xE_4310 => {
                    if v >> 31 != 0 {
                        return self.aux((r - 0xE_4000 >> 8) as u8, v);
                    }
                    v = old & !(7 << 28);
                }
                0x13_8124 if v & 0xFF == 0x19 && self.get(0x13_8128) == 0 => self.put(0x4_3408, 0),
                _ => {}
            }
        }
        match r {
            0x4_6000 => self.clock_change(r),
            0x13_0040 if self.gen == Gen::Bdw => {
                self.clock_change(r);
                if (v ^ old) & 3 << 26 != 0 && old >> 19 & 1 == 0 {
                    self.bad(String::from("core clock changed off its stand-in"));
                }
                v = v & !(1 << 19) | (v >> 21 & 1) << 19;
            }
            0x4_6070 if self.gen.ver() >= 11 => {
                self.clock_change(r);
                let slides = self.gen == Gen::Adlp && v >> 23 & 1 != 0;
                if old >> 31 != 0 && v >> 31 != 0 && (v ^ old) & 0xFF != 0 && self.gen != Gen::Adlp {
                    self.bad(String::from("the core clock's PLL changed while running"));
                }
                v = v & !(1 << 30 | 1 << 22) | (v >> 31) << 30 | (slides as u32) << 22;
            }
            0x16_3880..=0x16_38C0 | 0x16_E880..=0x16_E8C0 | 0x16_F880..=0x16_F8C0 if self.cold() => self.bad(format!("{r:#x} written while it sleeps")),
            // Power wells: the state follows the request.
            0x4_5404 | 0x4_5444 | 0x4_5454 => v = v & 0xAAAA_AAAA | (v & 0xAAAA_AAAA) >> 1,
            // PLLs.
            0x4_6010 | 0x4_6014 | 0x4_6018 | 0x4_6030..=0x4_6054 if self.gen.ver() >= 11 => {
                if v >> 31 != 0 && old >> 26 & 1 == 0 {
                    self.bad(format!("PLL {r:#x} started without power"));
                }
                if v >> 27 & 1 == 0 && old >> 31 != 0 {
                    self.bad(format!("PLL {r:#x} cut off while running"));
                }
                v = v & !(1 << 30 | 1 << 26) | (v >> 31) << 30 | (v >> 27 & 1) << 26;
            }
            0x4_6014 | 0x4_6040 | 0x4_6060 if self.gen == Gen::Skl => {
                let id = [0x4_6014, 0x4_6040, 0x4_6060].iter().position(|x| *x == r).unwrap() + 1;
                let s = self.get(0x6_C060) & !(1 << (id * 8));
                self.put(0x6_C060, s | (v >> 31) << (id * 8));
            }
            0x6_4000..=0x6_4800 if r & 0xFF == 0 => {
                let ddi = (r - 0x6_4000 >> 8) as u8;
                if let Some(tc) = tc_of(self.gen, ddi).filter(|_| v >> 31 != 0 && old >> 31 == 0) {
                    let held = self.gen == Gen::Adlp && self.tp(ddi) >> 31 != 0 && (0..2).any(|ln| self.get(dkl(tc, ln, 0x14)) != 0);
                    if held || !self.owned(ddi, tc) && v & 1 << 6 == 0 {
                        self.bad(format!("DDI {ddi} on with its PHY in reset or not the display's"));
                    }
                }
                if v >> 31 == 0 && old >> 31 != 0 && !self.several(ddi).is_empty() {
                    self.bad(format!("DDI {ddi} off with a hub's pictures on"));
                }
                if v >> 31 != 0 && old >> 31 == 0 && (self.ddi_clock(ddi).is_none() || !self.io_power(ddi)) {
                    self.bad(format!("DDI {ddi} on without clock or power"));
                }
                if self.gen.cx0() && (v ^ old) >> 31 != 0 {
                    self.cx0_buffer(ddi, v >> 31 != 0);
                }
                if self.gen == Gen::Lnl {
                    // The way to the PHY is asked for here.
                    let early = v >> 29 & 1 != 0 && old >> 29 & 1 == 0 && self.cx0_clock(ddi).is_none();
                    if early || (old | v) >> 31 != 0 && (v ^ old) & 1 << 29 != 0 {
                        self.bad(format!("DDI {ddi}: the way to its PHY changed too early"));
                    }
                    v = v & !(1 << 28) | (v >> 29 & 1) << 28;
                }
                v = v & !(1 << 7) | ((v >> 31 == 0) as u32) << 7;
            }
            0x6_4010..=0x6_4810 if r & 0xFF == 0x10 && v >> 31 != 0 => {
                if self.get(r) >> 31 == 0 {
                    return self.aux((r - 0x6_4000 >> 8) as u8, v);
                }
            }
            0x6_4010..=0x6_4810 if r & 0xFF == 0x10 => v = old & !(7 << 28),
            0x7_0008 | 0x7_1008 | 0x7_2008 | 0x7_3008 => {
                let pipe = (r - 0x7_0008) / 0x1000;
                if v >> 31 != 0 && old >> 31 == 0 {
                    let func = self.get(0x6_0400 + pipe * 0x1000);
                    if func >> 24 & 7 == 3 && func >> 8 & 1 == 0 {
                        self.bad(format!("transcoder {pipe} on without time slots"));
                    }
                    if func >> 31 == 0 || !self.trans_clock(pipe, self.port_of(func)) || self.get(0x6_0000 + pipe * 0x1000) == 0 {
                        self.bad(format!("transcoder {pipe} on before it is set up"));
                    }
                }
                if v >> 31 == 0 && old >> 31 != 0 && self.gen.ver() >= 12 {
                    let func = self.get(0x6_0400 + pipe * 0x1000);
                    let others = self.several(self.port_of(func));
                    if func >> 24 & 7 == 3 && others.len() > 1 && self.leader(self.port_of(func)) == Some(pipe) {
                        self.bad(format!("transcoder {pipe} drives the link and stops before {others:?}"));
                    }
                }
                if v >> 31 == 0 && self.get(0x6_50C0) >> (pipe * 4) & 5 != 0 {
                    self.bad(format!("transcoder {pipe} off with its sound on"));
                }
                if v >> 31 == 0 && self.get(0x7_0180 + pipe * 0x1000) >> 31 != 0 {
                    self.bad(format!("transcoder {pipe} off with its plane on"));
                }
                v = v & !(1 << 30) | (v >> 31) << 30;
            }
            // What the link did: written ones clear it.
            0x6_4044 | 0x6_4144 | 0x6_4244 | 0x6_4344 | 0x6_4444 | 0x6_0544 | 0x6_1544 | 0x6_2544 | 0x6_3544 => v = old & !v,
            0x6_0400 | 0x6_1400 | 0x6_2400 | 0x6_3400 if v >> 24 & 7 == 3 && (v ^ old) >> 8 & 1 != 0 => {
                self.put(r, v);
                self.change_over((r - 0x6_0400) / 0x1000, v);
            }
            0x6_0400 | 0x6_1400 | 0x6_2400 | 0x6_3400 if old >> 8 & 1 != 0 && old >> 24 & 7 == 3 && v >> 8 & 1 == 0 => {
                self.bad(format!("{r:#x}: gone with its time slots"));
            }
            // Timings hold still while the transcoder runs.
            0x6_0000..=0x6_3014 if r & 0xFFF <= 0x14 && self.get(0x7_0008 + (r & 0xF000)) >> 31 != 0 => {
                self.bad(format!("{r:#x} changed while its transcoder runs"));
            }
            // Sound: the codec's buffer, word by word from its address.
            0x6_5050 | 0x6_5150 | 0x6_5250 | 0x6_5350 => {
                let ctl = r + 0x64;
                let i = self.get(ctl) >> 5 & 31;
                self.put(ELD + (r >> 8 & 3) * 32 + i as usize, v);
                self.put(ctl, self.get(ctl) & !(31 << 5) | (i + 1 & 31) << 5);
                if self.get(0x6_50C0) >> ((r >> 8 & 3) * 4) & 1 != 0 {
                    self.bad(String::from("the codec's buffer changed while valid"));
                }
            }
            0x6_50C0 => {
                for t in 0..4 {
                    let (new, was) = (v >> (t * 4) & 5, old >> (t * 4) & 5);
                    if new & !was != 0 && self.get(0x7_0008 + t * 0x1000) >> 31 == 0 {
                        self.bad(format!("sound on transcoder {t}, which does not run"));
                    }
                    if new == 1 {
                        self.bad(format!("transcoder {t}: a description without sound"));
                    }
                }
            }
            0xC_5100 => self.put(0xC_5108, 0),
            0xC_5104 => {
                let plugs = self.plugs.borrow();
                let plug = plugs.iter().position(|p| p.pin as u32 == self.get(0xC_5100) && !p.dp);
                if v >> 31 != 0 || v == 0 {
                    self.put(0xC_5108, 0);
                } else if v >> 25 & 7 == 4 {
                    self.put(0xC_5108, 1 << 14);
                } else if let Some(p) = plug.filter(|_| matches!(v >> 1 & 0x7F, 0x50 | 0x54)) {
                    self.gmbus.set((p, (v >> 8 & 0xFF) as usize));
                    self.put(0xC_5108, 1 << 14 | 1 << 11);
                } else {
                    self.put(0xC_5108, 1 << 10);
                }
            }
            0x13_8124 => {
                if matches!((self.gen, v & 0xFF), (Gen::Tgl, 0x26) | (Gen::Icl, 0x12)) {
                    self.put(AWAKE, 1);
                    self.put(0x13_8128, 0);
                }
                let data = self.get(0x13_8128);
                match (v & 0xFF, data) {
                    // The first memory latency, 5 us.
                    (0x6, _) => self.put(0x13_8128, 5),
                    (0x18, 0) if self.gen == Gen::Bdw => self.put(AGREED, 1),
                    (0x7, 3) if self.gen != Gen::Bdw => {
                        self.put(AGREED, 1);
                        self.put(0x13_8128, 1);
                    }
                    (0x7, _) | (0x17, _) => {
                        self.put(AGREED, 0);
                        self.put(LEVEL, data);
                    }
                    _ => {}
                }
                v &= 0x7F << 8;
            }
            _ => {}
        }
        self.put(r, v);
    }

    fn us(&self, n: u32) {
        self.now.set(self.now.get() + n as u64);
    }
}

/// A base block with one detailed timing, and an HDMI extension.
pub fn edid(khz: u32, h: [u32; 4], v: [u32; 4], hdmi: Option<(u8, bool)>) -> Vec<u8> {
    let mut b = vec![0u8; 128];
    b[1..7].fill(255);
    let (hb, vb) = (h[3] - h[0], v[3] - v[0]);
    let (hs, hw, vs, vw) = (h[1] - h[0], h[2] - h[1], v[1] - v[0], v[2] - v[1]);
    b[54..56].copy_from_slice(&((khz / 10) as u16).to_le_bytes());
    b[56..72].copy_from_slice(&[
        h[0] as u8,
        hb as u8,
        (h[0] >> 8 << 4 | hb >> 8) as u8,
        v[0] as u8,
        vb as u8,
        (v[0] >> 8 << 4 | vb >> 8) as u8,
        hs as u8,
        hw as u8,
        (vs << 4 | vw) as u8,
        (hs >> 8 << 6 | hw >> 8 << 4) as u8,
        0,
        0,
        0,
        0,
        0,
        0x1E,
    ]
    [..16]);
    // Its flags are the last byte: digital, separate syncs, both positive.
    b[71] = 0x1E;
    b[126] = hdmi.is_some() as u8;
    let end = |b: &mut [u8]| b[127] = b[..127].iter().fold(0u8, |a, x| a.wrapping_sub(*x));
    end(&mut b);
    if let Some((tmds, fast)) = hdmi {
        let mut e = vec![0u8; 128];
        e[..4].copy_from_slice(&[2, 3, 0, 0]);
        let mut at = 4;
        for d in [&[0x67u8, 3, 0x0C, 0, 0x10, 0, 0, tmds][..], &[0xE2, 0, 0x40], &[0x42, 16, 4], &[0x67, 0xD8, 0x5D, 0xC4, 1, 120, 0x80, 0]] {
            if d[1] == 0xD8 && !fast {
                continue;
            }
            e[at..at + d.len()].copy_from_slice(d);
            at += d.len();
        }
        e[2] = at as u8;
        end(&mut e);
        b.extend(e);
    }
    b
}

/// An EDID with a name, whose monitor plays plain samples in stereo.
fn with_sound(mut e: Vec<u8>) -> Vec<u8> {
    e[8..12].copy_from_slice(&[0x10, 0xAC, 0x34, 0x12]);
    e[72..90].copy_from_slice(b"\0\0\0\xFC\0Loud 27\n     ");
    if e.len() == 128 {
        e[126] = 1;
        e.extend([0; 128]);
        e[128..131].copy_from_slice(&[2, 3, 4]);
    }
    e[131] = 0x40;
    let at = 128 + e[130] as usize;
    e[at..at + 8].copy_from_slice(&[0x23, 9, 7, 7, 0x83, 1, 0, 0]);
    e[130] += 8;
    for b in e.chunks_exact_mut(128) {
        b[127] = b[..127].iter().fold(0u8, |a, x| a.wrapping_sub(*x));
    }
    e
}

const FHD: (u32, [u32; 4], [u32; 4]) = (148_500, [1920, 2008, 2052, 2200], [1080, 1084, 1089, 1125]);
const QHD: (u32, [u32; 4], [u32; 4]) = (241_500, [2560, 2608, 2640, 2720], [1440, 1443, 1448, 1481]);

fn hdmi(ddi: u8, pin: u8, hpd: u32) -> Plug {
    Plug { ddi, pin, hpd, edid: edid(FHD.0, FHD.1, FHD.2, Some((60, false))), dp: false, cable_khz: 0, alt: 0, tunnel: false, hub: None }
}

fn dp(f: &Fake, ddi: u8, hpd: u32, cable_khz: u32) -> Plug {
    for (a, v) in [(0, 0x12), (1, 0x14), (2, 0xC4)] {
        f.dpcd.borrow_mut().insert((ddi, a), v);
    }
    Plug { ddi, pin: 0, hpd, edid: edid(QHD.0, QHD.1, QHD.2, None), dp: true, cable_khz, alt: 0, tunnel: false, hub: None }
}

/// A hub with monitors of these sizes on its ports, from 1.
fn with_hub(f: &Fake, ddi: u8, hpd: u32, sizes: &[(u32, [u32; 4], [u32; 4])]) -> (Rc<Hub>, Plug) {
    let hub = Rc::new(Hub::new());
    for (i, m) in sizes.iter().enumerate() {
        hub.plug(&[i as u8 + 1], monitor(m));
    }
    (hub.clone(), Plug { hub: Some(hub), ..dp(f, ddi, hpd, 540_000) })
}

fn monitor(m: &(u32, [u32; 4], [u32; 4])) -> Thing {
    Thing::Monitor(edid(m.0, m.1, m.2, None))
}

fn chip(gen: Gen, device: u16) -> Chip {
    // Port A is a panel's unless the firmware's table says otherwise.
    let kid = Child { letter: 0, dp: true, hdmi: false, internal: false, ddc_pin: 0, aux: Some(0), lane_reversal: false };
    let children = if gen.cx0() { vec![kid, Child { letter: 1, dp: false, hdmi: true, aux: None, ..kid }] } else { Vec::new() };
    Chip { gen: Some(gen), ver: gen.ver(), device, pch: Some(Pch::usual(gen)), children }
}

fn show(d: &mut Display<Rc<Fake>>, width: u32, heads: &[crate::display::Head]) -> bool {
    let Some(pipes) = d.prepare(heads) else { return false };
    d.show(&plan_planes(&pipes, width.next_multiple_of(16), 0x1000_0000, heads).unwrap());
    true
}

fn clean(f: &Fake, notes: &[String]) {
    assert!(f.errors.borrow().is_empty(), "{:?}: {:#?}\n{notes:#?}", f.gen, f.errors.borrow());
}

/// Two external connectors per generation: (generation, device, reference,
/// HDMI's DDI, pin and hot-plug bit, DisplayPort's DDI and hot-plug bit).
const BOARDS: &[(Gen, u16, u32, u8, u8, u32, u8, u32)] = &[
    (Gen::Bdw, 0x1616, 24_000, 1, 5, 1 << 21, 2, 1 << 22),
    (Gen::Skl, 0x1912, 24_000, 1, 5, 1 << 21, 2, 1 << 22),
    (Gen::Ehl, 0x4E61, 38_400, 1, 2, 1 << 17, 2, 1 << 24),
    (Gen::Rkl, 0x4C8A, 24_000, 1, 2, 1 << 17, 3, 1 << 24),
    (Gen::Adls, 0x4680, 38_400, 3, 9, 1 << 24, 4, 1 << 25),
    (Gen::Mtl, 0x7D55, 38_400, 1, 2, 1 << 17, 0, 1 << 16),
    (Gen::Lnl, 0x64A0, 38_400, 1, 2, 1 << 17, 0, 1 << 16),
];

#[test]
fn hdmi_and_displayport_together() {
    for &(gen, device, reference, h, pin, hpin, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let plugs = vec![hdmi(h, pin, hpin), dp(&f, p, ppin, 540_000)];
        *f.plugs.borrow_mut() = plugs;
        let mut d = Display::new(f.clone(), chip(gen, device));
        let outs = d.outputs();
        let find = |s| outs.iter().position(|o| *o == Some(s)).unwrap_or_else(|| panic!("{gen:?}: {outs:?} {:#?}", d.notes)) as u32;
        let (a, b) = (find((1920, 1080)), find((2560, 1440)));
        assert!(d.modes().contains(&(2560, 1440)));
        assert!(show(&mut d, 4480, &[(a, 0, 0, 1920, 1080), (b, 1920, 0, 2560, 1440)]), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.picture(0), Some((h, (1920, 1080), (1920, 1080))), "{gen:?}");
        assert_eq!(f.picture(1), Some((p, (2560, 1440), (2560, 1440))), "{gen:?}");
        clean(&f, &d.notes);
        // Mirrored at a size neither has: both scaled.
        assert!(show(&mut d, 1280, &[(a, 0, 0, 1280, 720), (b, 0, 0, 1280, 720)]));
        assert_eq!(f.picture(0), Some((h, (1920, 1080), (1280, 720))));
        assert_eq!(f.picture(1), Some((p, (2560, 1440), (1280, 720))));
        clean(&f, &d.notes);
        // Too large for the first.
        assert!(!show(&mut d, 2560, &[(a, 0, 0, 2560, 1440)]));
    }
}

#[test]
fn sound_in_the_picture() {
    for &(gen, device, reference, h, pin, hpin, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let mut plugs = vec![hdmi(h, pin, hpin), dp(&f, p, ppin, 540_000)];
        for p in &mut plugs {
            p.edid = with_sound(p.edid.clone());
        }
        *f.plugs.borrow_mut() = plugs;
        let mut d = Display::new(f.clone(), chip(gen, device));
        if gen.ver() >= 9 {
            assert_eq!(f.get(0x6_5F10), 1 << 15);
        }
        // The buffer's address, left somewhere.
        f.put(0x6_50B4, 5 << 5);
        let outs = d.outputs();
        let find = |s| outs.iter().position(|o| *o == Some(s)).unwrap() as u32;
        let (a, b) = (find((1920, 1080)), find((2560, 1440)));
        assert_eq!(f.get(0x6_50C0), 0);
        assert!(show(&mut d, 4480, &[(a, 0, 0, 1920, 1080), (b, 1920, 0, 2560, 1440)]), "{gen:?} {:#?}", d.notes);
        clean(&f, &d.notes);
        assert_eq!(f.get(0x6_50C0), 0x55, "{gen:?} {:#?}", d.notes);
        let eld = |t: usize| (0..21).flat_map(|i| f.get(ELD + t * 32 + i).to_le_bytes()).collect::<Vec<u8>>();
        let mut want = vec![0x10, 0, 7, 0, 0x67, 0x10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0x10, 0xAC, 0x34, 0x12];
        want.extend(b"Loud 27\x09\x07\x07\0\0");
        want.resize(84, 0);
        assert_eq!(eld(0), want, "{gen:?}");
        want[5] |= 4;
        assert_eq!(eld(1), want, "{gen:?}");
        // 148.5 MHz; the link's own counting.
        assert_eq!((f.get(0x6_5000), f.get(0x6_5100)), (9 << 16, 1 << 29), "{gen:?}");
        // Unplugged: its sound goes first, the other stays.
        f.plugs.borrow_mut().remove(0);
        assert!(!d.poll() && d.poll());
        assert_eq!(f.get(0x6_50C0), 0x50, "{gen:?}");
        clean(&f, &d.notes);
    }
}

/// The slowest core clocks are too slow for sound: raised when the driver
/// lights the picture.
#[test]
fn sound_wants_a_core_clock() {
    for &(gen, device, reference, left, before, _, _) in SLOW {
        if matches!(gen, Gen::Icl | Gen::Tgl | Gen::Adlp) {
            continue;
        }
        let f = Rc::new(Fake::new(gen, reference));
        for &(r, v) in left {
            f.put(r, v);
        }
        let (h, pin, hpd) = if gen == Gen::Adls { (3, 9, 1 << 24) } else { BOARDS.iter().find(|b| b.0 == gen).map(|b| (b.3, b.4, b.5)).unwrap() };
        let mut p = hdmi(h, pin, hpd);
        p.edid = with_sound(p.edid);
        f.plugs.borrow_mut().push(p);
        let mut d = Display::new(f.clone(), chip(gen, device));
        let a = d.outputs().iter().position(|o| *o == Some((1920, 1080))).unwrap() as u32;
        assert!(show(&mut d, 1920, &[(a, 0, 0, 1920, 1080)]), "{:#?}", d.notes);
        assert_eq!(f.core_clock(), before.max(if gen == Gen::Lnl { 307_200 } else if gen.ver() >= 11 { 192_000 } else { 0 }), "{gen:?}");
        assert_eq!(f.get(0x6_50C0), 5, "{gen:?} {:#?}", d.notes);
        clean(&f, &d.notes);
    }
}

/// The firmware's own picture gets sound too, but is not taken down for it.
#[test]
fn sound_in_the_firmware_s_picture() {
    // DisplayPort at 540 and 270 MHz; HDMI; HDMI's signal as DVI. The clock
    // is Skylake's slowest, too slow for the first.
    for (mode, link, want) in [(2, 540_000, 0), (2, 270_000, 5), (0, 0, 5), (1, 0, 0)] {
        let f = Rc::new(Fake::new(Gen::Skl, 24_000));
        for &(r, v) in SLOW[1].3 {
            f.put(r, v);
        }
        let ddi = if mode == 2 { 2 } else { 1 };
        for (r, v) in [
            (0x6_0000, 2199 << 16 | 1919),
            (0x6_000C, 1124 << 16 | 1079),
            (0x6_0040, 148_500),
            (0x6_0044, link),
            (0x6_0400, 1 << 31 | ddi << 28 | mode << 24 | 3 << 1),
            (0x7_0008, 3 << 30),
            (0x6_001C, 1919 << 16 | 1079),
            (0x7_0180, 1 << 31 | 4 << 24),
        ] {
            f.put(r, v);
        }
        let mut p = if mode == 2 { dp(&f, 2, 1 << 22, 540_000) } else { hdmi(1, 5, 1 << 21) };
        p.edid = with_sound(edid(FHD.0, FHD.1, FHD.2, Some((60, false))));
        f.plugs.borrow_mut().push(p);
        let d = Display::new(f.clone(), chip(Gen::Skl, 0x1912));
        assert_eq!(f.get(0x6_50C0), want, "{mode} {link} {:#?}", d.notes);
        let cfg = if want == 0 { 0 } else if mode == 0 { 9 << 16 } else { 1 << 29 };
        assert_eq!(f.get(0x6_5000), cfg);
        assert_eq!(f.core_clock(), 337_500);
        clean(&f, &d.notes);
    }
}

#[test]
fn plugged_in_and_out() {
    for &(gen, device, reference, h, pin, hpin, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let mut d = Display::new(f.clone(), chip(gen, device));
        assert!(d.outputs().iter().all(|o| o.is_none()) && !d.poll());
        let plug = dp(&f, p, ppin, 540_000);
        f.plugs.borrow_mut().push(plug);
        assert!(!d.poll() && d.poll());
        let b = d.outputs().iter().position(|o| *o == Some((2560, 1440))).unwrap() as u32;
        assert!(show(&mut d, 2560, &[(b, 0, 0, 2560, 1440)]), "{:#?}", d.notes);
        f.plugs.borrow_mut().push(hdmi(h, pin, hpin));
        assert!(!d.poll() && d.poll());
        // The first goes; the second takes its place.
        f.plugs.borrow_mut().remove(0);
        assert!(!d.poll() && d.poll());
        assert_eq!(f.picture(0), None);
        let a = d.outputs().iter().position(|o| *o == Some((1920, 1080))).unwrap() as u32;
        assert!(show(&mut d, 1920, &[(a, 0, 0, 1920, 1080)]), "{:#?}", d.notes);
        assert_eq!(f.picture(0), Some((h, (1920, 1080), (1920, 1080))));
        assert!(!d.poll());
        clean(&f, &d.notes);
    }
}

#[test]
fn a_poor_cable_gets_a_slower_link() {
    for &(gen, device, reference, _, _, _, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let plug = dp(&f, p, ppin, 270_000);
        f.plugs.borrow_mut().push(plug);
        let mut d = Display::new(f.clone(), chip(gen, device));
        let b = d.outputs().iter().position(|o| o.is_some()).unwrap() as u32;
        assert!(show(&mut d, 2560, &[(b, 0, 0, 2560, 1440)]), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.ddi_clock(p), Some(270_000));
        assert_eq!(f.picture(0), Some((p, (2560, 1440), (2560, 1440))));
        clean(&f, &d.notes);
    }
}

const UHD: (u32, [u32; 4], [u32; 4]) = (533_250, [3840, 3888, 3920, 4000], [2160, 2163, 2168, 2222]);

/// The outputs with a monitor of this size.
fn of_size(d: &Display<Rc<Fake>>, size: (u32, u32)) -> Vec<u32> {
    (0..).zip(d.outputs()).filter(|o| o.1 == Some(size)).map(|o| o.0).collect()
}

#[test]
fn several_monitors_on_one_plug() {
    for &(gen, device, reference, h, pin, hpin, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let (hub, plug) = with_hub(&f, p, ppin, &[QHD, FHD]);
        f.plugs.borrow_mut().push(plug);
        let mut d = Display::new(f.clone(), chip(gen, device));
        let (a, b) = (of_size(&d, (2560, 1440)), of_size(&d, (1920, 1080)));
        assert_eq!((a.len(), b.len()), (1, 1), "{gen:?} {:?} {:#?}", d.outputs(), d.notes);
        let (a, b) = (a[0], b[0]);
        let both = [(a, 0, 0, 2560, 1440), (b, 2560, 0, 1920, 1080)];
        assert!(show(&mut d, 4480, &both), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.picture(0), Some((p, (2560, 1440), (2560, 1440))), "{gen:?}");
        assert_eq!(f.picture(1), Some((p, (1920, 1080), (1920, 1080))), "{gen:?}");
        assert_eq!(f.on_hub(p), [(0, (2560, 1440)), (1, (1920, 1080))]);
        assert!(!d.poll() && !d.poll());
        // A monitor on another connector, and the hub's third.
        f.plugs.borrow_mut().push(hdmi(h, pin, hpin));
        assert!(!d.poll() && d.poll());
        assert_eq!(f.on_hub(p).len(), 2);
        hub.plug(&[4], monitor(&FHD));
        assert!(d.poll() && !d.poll());
        let c = *of_size(&d, (1920, 1080)).last().unwrap();
        assert!(show(&mut d, 1920, &[(a, 0, 0, 1920, 1080), (b, 0, 0, 1920, 1080), (c, 0, 0, 1920, 1080)]), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.on_hub(p), [(0, (2560, 1440)), (1, (1920, 1080)), (2, (1920, 1080))]);
        (0..3).for_each(|i| assert!(f.picture(i).is_some()));
        clean(&f, &d.notes);
        // The one that drives the link goes: the others come back.
        hub.unplug(&[1]);
        assert!(d.poll());
        assert_eq!(d.outputs()[a as usize], None);
        assert!(show(&mut d, 3840, &[(b, 0, 0, 1920, 1080), (c, 1920, 0, 1920, 1080)]), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.on_hub(p).len(), 2);
        // Another, larger, takes its place in the list.
        hub.plug(&[1], monitor(&QHD));
        assert!(d.poll());
        assert_eq!(of_size(&d, (2560, 1440)), [a]);
        assert!(show(&mut d, 4480, &both), "{gen:?} {:#?}", d.notes);
        assert!(f.on_hub(p).len() >= 2);
        // The whole hub is pulled out.
        clean(&f, &d.notes);
        hub.gone(true);
        f.plugs.borrow_mut().retain(|q| q.hub.is_none());
        assert!(!d.poll() && d.poll());
        assert_eq!(d.outputs().iter().flatten().count(), 1);
        assert!((0..3).all(|i| f.picture(i).is_none()));
        clean(&f, &d.notes);
        hub.clean();
    }
}

#[test]
fn a_hub_comes_and_the_link_is_lost() {
    for &(gen, device, reference, _, _, _, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let mut d = Display::new(f.clone(), chip(gen, device));
        let (hub, plug) = with_hub(&f, p, ppin, &[FHD, FHD]);
        f.plugs.borrow_mut().push(plug);
        assert!(!d.poll() && d.poll());
        let o = of_size(&d, (1920, 1080));
        assert_eq!(o.len(), 2, "{gen:?} {:#?}", d.notes);
        let heads = [(o[0], 0, 0, 1920, 1080), (o[1], 1920, 0, 1920, 1080)];
        assert!(show(&mut d, 3840, &heads));
        assert!(!d.poll());
        // The hub forgets the training.
        f.dpcd.borrow_mut().insert((p, 0x103), 0);
        assert!(!d.poll() && d.poll());
        assert_eq!(of_size(&d, (1920, 1080)), o);
        assert!(!hub.awake(&[1]) && !hub.awake(&[2]));
        assert!(show(&mut d, 3840, &heads));
        assert!(hub.awake(&[1]) && hub.awake(&[2]));
        assert_eq!(f.on_hub(p).len(), 2);
        // A cable for half the rate: both still fit.
        d.poll();
        hub.gone(true);
        f.plugs.borrow_mut().clear();
        assert!(!d.poll() && d.poll());
        let (slow, mut plug) = with_hub(&f, p, ppin, &[FHD, FHD]);
        plug.cable_khz = 270_000;
        f.plugs.borrow_mut().push(plug);
        assert!(!d.poll() && d.poll());
        assert!(show(&mut d, 3840, &heads), "{gen:?} {:#?}", d.notes);
        assert_eq!((f.ddi_clock(p), f.on_hub(p).len()), (Some(270_000), 2));
        assert!((0..2).all(|i| f.picture(i).is_some()));
        clean(&f, &d.notes);
        hub.clean();
        slow.clean();
    }
}

/// Another connector has the first pipe, and the hub the next ones.
#[test]
fn a_hub_after_another_monitor() {
    for &(gen, device, reference, h, pin, hpin, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let (hub, plug) = with_hub(&f, p, ppin, &[QHD, QHD]);
        *f.plugs.borrow_mut() = vec![hdmi(h, pin, hpin), plug];
        let mut d = Display::new(f.clone(), chip(gen, device));
        let (a, b) = (of_size(&d, (1920, 1080))[0], of_size(&d, (2560, 1440)));
        assert!(show(&mut d, 7040, &[(a, 0, 0, 1920, 1080), (b[0], 1920, 0, 2560, 1440), (b[1], 4480, 0, 2560, 1440)]), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.on_hub(p), [(1, (2560, 1440)), (2, (2560, 1440))]);
        assert!((0..3).all(|i| f.picture(i).is_some()));
        clean(&f, &d.notes);
        assert!(hub.awake(&[1]) && hub.awake(&[2]));
        hub.gone(true);
        f.plugs.borrow_mut().pop();
        assert!(!d.poll() && d.poll());
        assert!(f.picture(0).is_some() && f.picture(1).is_none());
        clean(&f, &d.notes);
        hub.clean();
    }
}

/// The firmware's picture on a hub stays until the driver is up, then the
/// hub is asked for what it really has; one of several is not touched.
#[test]
fn the_firmware_on_a_hub() {
    for mode in [2, 3] {
        let f = Rc::new(Fake::new(Gen::Skl, 24_000));
        for &(r, v) in SLOW[1].3 {
            f.put(r, v);
        }
        for (r, v) in [
            (0x6_0000, 2199 << 16 | 1919),
            (0x6_000C, 1124 << 16 | 1079),
            (0x6_0040, 148_500),
            (0x6_0044, 270_000),
            (0x6_0400, 1 << 31 | 2 << 28 | mode << 24 | 3 << 1),
            (0x7_0008, 3 << 30),
            (0x6_001C, 1919 << 16 | 1079),
            (0x7_0180, 1 << 31 | 4 << 24),
        ] {
            f.put(r, v);
        }
        let (hub, plug) = with_hub(&f, 2, 1 << 22, &[FHD, FHD]);
        f.plugs.borrow_mut().push(plug);
        let mut d = Display::new(f.clone(), chip(Gen::Skl, 0x1912));
        assert!(!hub.streams() && f.get(0x7_0008) >> 31 == 1, "{:#?}", d.notes);
        assert!(!d.poll());
        assert_eq!(d.poll(), mode == 2);
        assert_eq!(hub.streams(), mode == 2);
        if mode == 2 {
            let o = of_size(&d, (1920, 1080));
            assert_eq!(o.len(), 2, "{:#?}", d.notes);
            assert!(show(&mut d, 3840, &[(o[0], 0, 0, 1920, 1080), (o[1], 1920, 0, 1920, 1080)]), "{:#?}", d.notes);
            assert_eq!(f.on_hub(2).len(), 2);
            clean(&f, &d.notes);
        }
        hub.clean();
    }
}

/// Little room on the way to the monitors: their smaller mode.
#[test]
fn a_hub_with_a_narrow_way() {
    let f = Rc::new(Fake::new(Gen::Rkl, 24_000));
    let (hub, plug) = with_hub(&f, 3, 1 << 24, &[]);
    let mut e = edid(QHD.0, QHD.1, QHD.2, None);
    e[72..90].copy_from_slice(&edid(FHD.0, FHD.1, FHD.2, None)[54..72]);
    e[127] = 0;
    e[127] = e.iter().take(128).fold(0u8, |a, x| a.wrapping_sub(*x));
    hub.narrow(600);
    hub.plug(&[1], Thing::Monitor(e));
    hub.plug(&[2], monitor(&FHD));
    f.plugs.borrow_mut().push(plug);
    let d = Display::new(f.clone(), chip(Gen::Rkl, 0x4C8A));
    assert_eq!(of_size(&d, (1920, 1080)).len(), 2, "{:?} {:#?}", d.outputs(), d.notes);
    hub.clean();
}

/// Before display 12 ports A and E take one picture only.
#[test]
fn a_hub_on_a_port_for_one() {
    let f = Rc::new(Fake::new(Gen::Ehl, 38_400));
    let (hub, plug) = with_hub(&f, 0, 1 << 16, &[FHD, FHD]);
    f.plugs.borrow_mut().push(plug);
    let mut c = chip(Gen::Ehl, 0x4E61);
    c.children = vec![Child { letter: 0, dp: true, hdmi: false, internal: false, ddc_pin: 0, aux: Some(0), lane_reversal: false }];
    let d = Display::new(f.clone(), c);
    assert_eq!(of_size(&d, (1920, 1080)).len(), 1, "{:?} {:#?}", d.outputs(), d.notes);
    assert!(!hub.streams());
    hub.clean();
}

#[test]
fn sound_behind_a_hub() {
    for &(gen, device, reference, _, _, _, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let (hub, plug) = with_hub(&f, p, ppin, &[]);
        for (at, m) in [(1, QHD), (2, FHD)] {
            hub.plug(&[at], Thing::Monitor(with_sound(edid(m.0, m.1, m.2, None))));
        }
        f.plugs.borrow_mut().push(plug);
        let mut d = Display::new(f.clone(), chip(gen, device));
        let (a, b) = (of_size(&d, (2560, 1440))[0], of_size(&d, (1920, 1080))[0]);
        assert!(show(&mut d, 4480, &[(a, 0, 0, 2560, 1440), (b, 2560, 0, 1920, 1080)]), "{gen:?} {:#?}", d.notes);
        assert_eq!((f.get(0x6_50C0), f.on_hub(p).len()), (0x55, 2), "{gen:?} {:#?}", d.notes);
        clean(&f, &d.notes);
        hub.clean();
    }
}

#[test]
fn a_hub_with_one_monitor_is_a_monitor() {
    for &(gen, device, reference, _, _, _, p, ppin) in BOARDS {
        let f = Rc::new(Fake::new(gen, reference));
        let (hub, plug) = with_hub(&f, p, ppin, &[QHD]);
        f.plugs.borrow_mut().push(plug);
        let mut d = Display::new(f.clone(), chip(gen, device));
        let o = of_size(&d, (2560, 1440));
        assert!(show(&mut d, 2560, &[(o[0], 0, 0, 2560, 1440)]), "{gen:?} {:#?}", d.notes);
        assert!(!hub.streams() && f.picture(0).is_some());
        assert!(!d.poll() && !d.poll() && !d.poll());
        // A second one: now the hub needs two pictures.
        hub.plug(&[2], monitor(&FHD));
        assert!(!d.poll() && d.poll());
        assert_eq!(f.picture(0), None);
        let (a, b) = (of_size(&d, (2560, 1440)), of_size(&d, (1920, 1080)));
        assert_ne!(a, o);
        assert!(hub.streams() && show(&mut d, 4480, &[(b[0], 0, 0, 1920, 1080), (a[0], 1920, 0, 2560, 1440)]), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.on_hub(p), [(0, (1920, 1080)), (1, (2560, 1440))]);
        clean(&f, &d.notes);
        hub.clean();
    }
}

#[test]
fn a_hub_shares_its_link() {
    // Two 4K monitors do not fit on four lanes of 5.4 Gbit/s; one and a
    // smaller one do. Every one can always be lit.
    let f = Rc::new(Fake::new(Gen::Rkl, 24_000));
    let low = edid(FHD.0, FHD.1, FHD.2, None);
    let mut both = edid(UHD.0, UHD.1, UHD.2, None);
    both[72..90].copy_from_slice(&low[54..72]);
    both[127] = both[..127].iter().fold(0u8, |a, x| a.wrapping_sub(*x));
    let (hub, plug) = with_hub(&f, 3, 1 << 24, &[]);
    hub.plug(&[1], Thing::Monitor(both.clone()));
    hub.plug(&[2], monitor(&FHD));
    f.plugs.borrow_mut().push(plug);
    let mut d = Display::new(f.clone(), chip(Gen::Rkl, 0x4C8A));
    assert_eq!((of_size(&d, (3840, 2160)).len(), of_size(&d, (1920, 1080)).len()), (1, 1), "{:#?}", d.notes);
    let all = |d: &Display<Rc<Fake>>| (0..).zip(d.outputs()).filter_map(|o: (u32, _)| o.1.map(|s: (u32, u32)| (o.0, 0, 0, s.0, s.1))).collect::<Vec<_>>();
    let heads = all(&d);
    assert!(show(&mut d, 3840, &heads), "{:#?}", d.notes);
    assert!(f.picture(0).is_some() && f.picture(1).is_some());
    hub.unplug(&[2]);
    hub.plug(&[2], Thing::Monitor(both));
    assert!(d.poll());
    assert_eq!(of_size(&d, (1920, 1080)).len(), 2, "{:?} {:#?}", d.outputs(), d.notes);
    let heads = all(&d);
    assert!(show(&mut d, 1920, &heads), "{:#?}", d.notes);
    assert_eq!(f.on_hub(3).len(), 2);
    // The second makes room for a smaller one: the first, which drives the
    // link, goes back to 4K and must not take the other with it.
    hub.unplug(&[2]);
    hub.plug(&[3], monitor(&FHD));
    assert!(d.poll());
    let mut heads = all(&d);
    heads.sort_by_key(|h| h.3);
    assert_eq!(heads.iter().map(|h| h.3).collect::<Vec<_>>(), [1920, 3840], "{:#?}", d.notes);
    let first = (heads[1].0, 0, 0, 1920, 1080);
    assert!(show(&mut d, 1920, &[first, heads[0]]) && show(&mut d, 3840, &heads), "{:#?}", d.notes);
    let mut sizes: Vec<_> = f.on_hub(3).iter().map(|x| x.1).collect();
    sizes.sort_unstable();
    assert_eq!(sizes, [(1920, 1080), (3840, 2160)]);
    clean(&f, &d.notes);
    hub.clean();
}

/// A laptop: the firmware lit the panel; an HDMI monitor joins and leaves.
#[test]
fn the_firmware_s_panel_stays() {
    for (gen, device, pin, hpd) in [(Gen::Icl, 0x8A52, 2, 1 << 17), (Gen::Tgl, 0x9A49, 2, 1 << 17), (Gen::Adlp, 0x46A6, 2, 1 << 17), (Gen::Mtl, 0x7D55, 2, 1 << 17), (Gen::Lnl, 0x64A0, 2, 1 << 17), (Gen::Skl, 0x5916, 5, 1 << 21), (Gen::Bdw, 0x1616, 5, 1 << 21)] {
        let f = Rc::new(Fake::new(gen, if gen.ver() < 11 { 24_000 } else { 38_400 }));
        let t = if gen.ver() < 12 { 0xF000 } else { 0 };
        for (r, v) in [
            (0x6_0000 + t, 2079 << 16 | 1919),
            (0x6_000C + t, 1110 << 16 | 1079),
            (0x6_0400 + t, 1 << 31 | 2 << 24 | 1 << 1 | if t == 0 { 1 << 27 } else { 0 }),
            (0x7_0008 + t, 3 << 30),
            (0x6_001C, 1919 << 16 | 1079),
            (0x7_0180, 1 << 31 | 4 << 24),
            (0x7_0188, 120),
            (0x7_0190, 1079 << 16 | 1919),
            (0x7_019C, 0x4_0000),
            (0x7_027C, 859 << 16),
            (0x7_0240, 1 << 31 | 1 << 14 | 40),
        ] {
            f.put(r, v);
        }
        if gen == Gen::Bdw {
            f.put(0x7_0180, 1 << 31 | 6 << 26);
            f.put(0x7_0188, 7680);
            f.put(0x4_5100, 20 << 16);
        }
        f.plugs.borrow_mut().push(hdmi(1, pin, hpd));
        let mut c = chip(gen, device);
        let kid = Child { letter: 0, dp: true, hdmi: false, internal: true, ddc_pin: 0, aux: Some(0), lane_reversal: false };
        c.children = vec![kid, Child { letter: 1, dp: false, hdmi: true, internal: false, ..kid }];
        c.children[1].aux = None;
        let mut d = Display::new(f.clone(), c);
        assert_eq!(d.outputs(), [Some((1920, 1080)); 2], "{gen:?} {:#?}", d.notes);
        assert!(d.is_firmware((1920, 1080), &[(0, 0, 0, 1920, 1080)]));
        let before = f.r.borrow().clone();
        assert!(show(&mut d, 3840, &[(0, 0, 0, 1920, 1080), (1, 1920, 0, 1920, 1080)]), "{:#?}", d.notes);
        assert_eq!(f.picture(1), Some((1, (1920, 1080), (1920, 1080))));
        assert_eq!(f.get(0x7_11A4), 1920);
        assert_eq!(f.get(0x7_0180) >> 31, 1);
        // The panel's link is as it was.
        for r in [0x6_0000, 0x6_000C, 0x6_0400, 0x7_0008] {
            assert_eq!(f.get(r + t), before[&(r + t)]);
        }
        f.plugs.borrow_mut().clear();
        assert!(!d.poll() && d.poll());
        assert_eq!(f.picture(1), None);
        assert!(d.is_firmware((1920, 1080), &[(0, 0, 0, 1920, 1080)]) && d.restore());
        for r in [0x6_001C, 0x7_0180, 0x7_0188, 0x7_0190, 0x7_019C, 0x7_027C, 0x7_0240, 0x4_5100, 0x6_8080] {
            assert_eq!(f.get(r), *before.get(&r).unwrap_or(&0), "{gen:?} {r:#x}");
        }
        clean(&f, &d.notes);
    }
}

/// The laptops' Type-C ports: (generation, device, reference, the first
/// one's letter in the firmware's table and its DDI).
const LAPTOPS: &[(Gen, u16, u32, u8, u8)] = &[
    (Gen::Icl, 0x8A52, 38_400, 2, 2),
    (Gen::Icl, 0x8A52, 24_000, 2, 2),
    (Gen::Tgl, 0x9A49, 38_400, 3, 3),
    (Gen::Tgl, 0x9A49, 19_200, 3, 3),
    (Gen::Adlp, 0x46A6, 38_400, 5, 3),
    (Gen::Mtl, 0x7D55, 38_400, 5, 3),
    (Gen::Lnl, 0x64A0, 38_400, 5, 3),
];

fn laptop(gen: Gen, device: u16, letter: u8) -> Chip {
    let kid = Child { letter, dp: false, hdmi: true, internal: false, ddc_pin: 0, aux: None, lane_reversal: false };
    let mut c = chip(gen, device);
    c.children = vec![kid, Child { letter: letter + 1, dp: true, hdmi: false, aux: Some(letter + 1), ..kid }];
    c
}

/// HDMI wired to the first Type-C port, a USB-C monitor on the second.
#[test]
fn type_c_ports() {
    for &(gen, device, reference, letter, ddi) in LAPTOPS {
        let f = Rc::new(Fake::new(gen, reference));
        let mut d = Display::new(f.clone(), laptop(gen, device, letter));
        assert!(d.outputs() == [None; 2] && !d.poll(), "{gen:?} {:#?}", d.notes);
        let usb_c = |alt, cable| Plug { alt, ..dp(&f, ddi + 1, 0, cable) };
        let plug = usb_c(4, 540_000);
        f.plugs.borrow_mut().extend([hdmi(ddi, 9, 1 << 24), plug]);
        assert!(!d.poll() && d.poll());
        assert_eq!(d.outputs(), [Some((1920, 1080)), Some((2560, 1440))], "{gen:?} {:#?}", d.notes);
        assert!(show(&mut d, 4480, &[(0, 0, 0, 1920, 1080), (1, 1920, 0, 2560, 1440)]), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.picture(0), Some((ddi, (1920, 1080), (1920, 1080))), "{gen:?}");
        assert_eq!(f.picture(1), Some((ddi + 1, (2560, 1440), (2560, 1440))), "{gen:?}");
        assert!(f.ddi_clock(ddi).unwrap().abs_diff(148_500) < 20);
        clean(&f, &d.notes);
        // The USB-C monitor goes: its PHY is the USB side's again.
        let tc = tc_of(gen, ddi + 1).unwrap();
        assert!(f.owned(ddi + 1, tc));
        f.plugs.borrow_mut().pop();
        assert!(!d.poll() && d.poll());
        assert!(f.picture(1).is_none() && !f.owned(ddi + 1, tc) && f.ddi_clock(ddi + 1).is_none());
        // A dock that keeps two lanes for USB, with a poor cable.
        let plug = usb_c(2, 540_000);
        f.plugs.borrow_mut().push(plug);
        assert!(!d.poll() && d.poll());
        assert!(show(&mut d, 2560, &[(1, 0, 0, 2560, 1440)]), "{gen:?} {:#?}", d.notes);
        assert_eq!((0..4).filter_map(|p| f.picture(p)).last(), Some((ddi + 1, (2560, 1440), (2560, 1440))));
        assert!(!d.poll() && d.poll() == false);
        clean(&f, &d.notes);
    }
}

#[test]
fn thunderbolt_is_said_and_left_alone() {
    for &(gen, device, reference, letter, ddi) in LAPTOPS {
        let f = Rc::new(Fake::new(gen, reference));
        let plug = Plug { tunnel: true, ..dp(&f, ddi + 1, 0, 540_000) };
        f.plugs.borrow_mut().push(plug);
        if gen == Gen::Icl {
            f.put(AWAKE, 1);
        }
        let mut d = Display::new(f.clone(), laptop(gen, device, letter));
        assert!(!d.poll() && !d.poll());
        assert_eq!(d.outputs(), [None; 2]);
        assert_eq!(d.notes.iter().filter(|n| n.contains("Thunderbolt")).count(), 1, "{gen:?} {:#?}", d.notes);
        clean(&f, &d.notes);
    }
}

#[test]
fn type_c_clocks() {
    for khz in [25_175, 27_000, 65_000, 74_250, 108_000, 138_500, 148_500, 154_000, 241_500, 297_000, 594_000] {
        assert!(dividers(true, false, khz).is_some() && dividers(false, false, khz).is_some(), "{khz}");
    }
    for rate in [162_000, 270_000, 540_000] {
        assert!(dividers(true, true, rate).is_some());
    }
}

#[test]
fn hdmi_4k_at_60() {
    let f = Rc::new(Fake::new(Gen::Rkl, 24_000));
    let mut p = hdmi(1, 2, 1 << 17);
    p.edid = edid(594_000, [3840, 4016, 4104, 4400], [2160, 2168, 2178, 2250], Some((68, true)));
    f.plugs.borrow_mut().push(p);
    let mut d = Display::new(f.clone(), chip(Gen::Rkl, 0x4C8A));
    let a = d.outputs().iter().position(|o| *o == Some((3840, 2160))).unwrap() as u32;
    assert!(show(&mut d, 3840, &[(a, 0, 0, 3840, 2160)]), "{:#?}", d.notes);
    assert_eq!(f.picture(0), Some((1, (3840, 2160), (3840, 2160))));
    // Scrambled, at the high character rate.
    assert_eq!(f.get(0x6_0400) & 0x11, 0x11);
    clean(&f, &d.notes);
}

/// The firmware left the core clock too slow for 4K at 60 Hz (or, where a
/// clock carries two pixels, at its slowest): (generation, device,
/// reference, the registers as left, the clock before and after, the
/// voltage).
const SLOW: &[(Gen, u16, u32, &[(usize, u32)], u32, u32, u32)] = &[
    (Gen::Bdw, 0x1612, 24_000, &[(0x13_0040, 1 << 30 | 2 << 26)], 337_500, 540_000, 1),
    (Gen::Skl, 0x1912, 24_000, &[(0x4_6000, 2 << 26 | 673), (0x6_C058, 0)], 337_500, 540_000, 2),
    (Gen::Skl, 0x3E92, 24_000, &[(0x4_6000, 862), (0x6_C058, 4 << 1)], 432_000, 540_000, 2),
    (Gen::Icl, 0x8A52, 38_400, &[(0x4_6000, 7 << 19 | 344), (0x4_6070, 3 << 30 | 9)], 172_800, 307_200, 0),
    (Gen::Ehl, 0x4E61, 24_000, &[(0x4_6000, 7 << 19 | 358), (0x4_6070, 3 << 30 | 15)], 180_000, 312_000, 1),
    (Gen::Tgl, 0x9A49, 19_200, &[(0x4_6000, 7 << 19 | 382), (0x4_6070, 3 << 30 | 20)], 192_000, 307_200, 0),
    (Gen::Rkl, 0x4C8A, 24_000, &[(0x4_6000, 2 << 22 | 7 << 19 | 358), (0x4_6070, 3 << 30 | 30)], 180_000, 312_000, 0),
    (Gen::Adls, 0x4680, 38_400, &[(0x4_6000, 7 << 19 | 344), (0x4_6070, 3 << 30 | 9)], 172_800, 307_200, 0),
    (Gen::Adlp, 0x46A6, 38_400, &[(0x4_6000, 1 << 22 | 7 << 19 | 356), (0x4_6070, 3 << 30 | 14)], 179_200, 307_200, 0),
    (Gen::Mtl, 0x7D55, 38_400, &[(0x4_6000, 7 << 19 | 344), (0x4_6070, 3 << 30 | 16), (0x4_6008, 1 << 31 | 0xF << 24 | 0xAD5A)], 172_800, 307_200, 0),
    (Gen::Lnl, 0x64A0, 38_400, &[(0x4_6070, 3 << 30 | 16), (0x4_6008, 1 << 31 | 0xF << 24 | 0xAAAA)], 153_600, 307_200, 0),
];

#[test]
fn a_faster_core_clock() {
    for &(gen, device, reference, left, before, after, level) in SLOW {
        let make = |limit: u32| {
            let f = Rc::new(Fake::new(gen, reference));
            for &(r, v) in left {
                f.put(r, v);
            }
            f.put(0x5_1000, limit << 23);
            let (a, pin, hpd, b) = match gen {
                Gen::Bdw | Gen::Skl => (1, 5, 1 << 21, (2, 1 << 22)),
                Gen::Adls => (3, 9, 1 << 24, (4, 1 << 25)),
                Gen::Ehl => (1, 2, 1 << 17, (2, 1 << 24)),
                Gen::Rkl => (1, 2, 1 << 17, (3, 1 << 24)),
                _ => (1, 2, 1 << 17, (0, 1 << 16)),
            };
            let mut big = dp(&f, b.0, b.1, 540_000);
            big.edid = edid(533_250, [3840, 3888, 3920, 4000], [2160, 2163, 2168, 2222], None);
            *f.plugs.borrow_mut() = vec![hdmi(a, pin, hpd), big];
            let mut c = chip(gen, device);
            if matches!(gen, Gen::Icl | Gen::Tgl | Gen::Adlp | Gen::Mtl | Gen::Lnl) {
                let kid = Child { letter: 0, dp: true, hdmi: false, internal: false, ddc_pin: 0, aux: Some(0), lane_reversal: false };
                c.children = vec![kid, Child { letter: 1, dp: false, hdmi: true, aux: None, ..kid }];
            }
            let d = Display::new(f.clone(), c);
            (f, d)
        };
        let (f, mut d) = make(0);
        assert_eq!(f.core_clock(), before);
        let find = |d: &Display<Rc<Fake>>, s| d.outputs().iter().position(|o| *o == Some(s)).unwrap_or_else(|| panic!("{gen:?}: {:?} {:#?}", d.outputs(), d.notes)) as u32;
        let (small, big) = (find(&d, (1920, 1080)), find(&d, (3840, 2160)));
        // What the clock carries does not touch it.
        assert!(show(&mut d, 1920, &[(small, 0, 0, 1920, 1080)]), "{gen:?} {:#?}", d.notes);
        assert_eq!(f.core_clock(), before);
        // The first monitor is lit again after the change.
        assert!(show(&mut d, 5760, &[(small, 0, 0, 1920, 1080), (big, 1920, 0, 3840, 2160)]), "{gen:?} {:#?}", d.notes);
        let shown: Vec<_> = (0..3).filter_map(|p| f.picture(p)).map(|p| p.1).collect();
        assert!(shown.len() == 2 && shown.contains(&(1920, 1080)) && shown.contains(&(3840, 2160)), "{gen:?} {shown:?}");
        assert_eq!((f.core_clock(), f.get(LEVEL)), (after, level), "{gen:?} {:#?}", d.notes);
        clean(&f, &d.notes);
        let said = format!("core clock: from {} to {} MHz", before / 1000, after / 1000);
        assert!(gen != Gen::Skl || d.notes.contains(&said), "{gen:?} {:#?}", d.notes);
        // Rocket Lake's PLL runs twice as fast.
        assert!(gen != Gen::Rkl || f.get(0x4_6070) & 0xFF == 52);
        // A chip whose clock stops at 450 MHz.
        if gen == Gen::Skl {
            assert!(!make(2).1.outputs().contains(&Some((3840, 2160))));
        }
    }
    // Low-power Broadwells stop at 540 MHz, the smallest at 450.
    for (device, fuse, ok) in [(0x1616, 0, true), (0x161E, 0, false), (0x1612, 1 << 24, false)] {
        let f = Rc::new(Fake::new(Gen::Bdw, 24_000));
        f.put(0x13_0040, 1 << 30);
        f.put(0x4_2014, fuse);
        let mut big = dp(&f, 2, 1 << 22, 540_000);
        big.edid = edid(533_250, [3840, 3888, 3920, 4000], [2160, 2163, 2168, 2222], None);
        f.plugs.borrow_mut().push(big);
        assert_eq!(Display::new(f.clone(), chip(Gen::Bdw, device)).outputs().contains(&Some((3840, 2160))), ok, "{device:#x}");
    }
}

#[test]
fn broadwell_s_boards() {
    let board = |set: &[(usize, u32)], pch| {
        let f = Rc::new(Fake::new(Gen::Bdw, 24_000));
        for &(r, v) in set {
            f.put(r, v);
        }
        let plugs = vec![hdmi(1, 5, 1 << 21), dp(&f, 2, 1 << 22, 540_000)];
        *f.plugs.borrow_mut() = plugs;
        let d = Display::new(f.clone(), Chip { pch: Some(pch), ..chip(Gen::Bdw, 0x1612) });
        (f, d)
    };
    // By its straps only B is wired, then only C.
    let (_, d) = board(&[(0xC_2014, 1 << 2)], Pch::LptLp);
    assert_eq!(d.outputs(), [Some((1920, 1080))]);
    let (_, d) = board(&[(0xC_2014, 1 << 1)], Pch::LptLp);
    assert_eq!(d.outputs(), [Some((2560, 1440))]);
    // A desktop, with the other divider for AUX and pipe C fused off.
    let (f, mut d) = board(&[(0xC_6204, 125), (0x4_2014, 1 << 28)], Pch::Lpt);
    assert!(show(&mut d, 4480, &[(0, 0, 0, 1920, 1080), (1, 1920, 0, 2560, 1440)]), "{:#?}", d.notes);
    assert!(f.picture(0).is_some() && f.picture(1).is_some());
    clean(&f, &d.notes);
    // The core clock's PLL off, or not locked: nothing is touched.
    for pll in [1 << 31 | 1 << 30, 0, 1 << 30 | 1 << 21] {
        let (f, d) = board(&[(0x13_0040, pll)], Pch::LptLp);
        assert!(d.outputs().is_empty() && d.notes.iter().any(|n| n.contains("did not start")), "{:#?}", d.notes);
        clean(&f, &d.notes);
    }
}

#[test]
fn pll_clocks() {
    use crate::clocks::{combo_hdmi_pll, skl_hdmi_pll};
    use crate::display::wrpll;
    // Every pixel clock a monitor may ask for comes out within 0.1 %.
    for khz in [25_175, 27_000, 65_000, 74_250, 108_000, 138_500, 148_500, 154_000, 241_500, 297_000] {
        let f = Fake::new(Gen::Bdw, 24_000);
        let v = wrpll(khz).cfgcr0;
        f.put(0x4_6040, v);
        f.put(0x4_6104, 4 << 29);
        assert!(f.ddi_clock(1).unwrap().abs_diff(khz) * 1000 <= khz, "{khz} {:?}", f.ddi_clock(1));
        // The reference and the oscillator inside their ranges, in MHz.
        let (n2, r2) = (v >> 16 & 0x1FF, v & 0xFF);
        assert!((48..=400).contains(&(5400 / r2)) && (2400..=4800).contains(&(2700 * n2 / r2)), "{khz} {v:#x}");
        let f = Fake::new(Gen::Skl, 24_000);
        let p = skl_hdmi_pll(khz).unwrap();
        f.put(0x6_C05C, 1 << 3 | 1 << 4);
        f.put(0x4_6014, 1 << 31);
        f.put(0x6_C058, p.ctrl << 6);
        f.put(0x6_C040, p.cfgcr0);
        f.put(0x6_C044, p.cfgcr1);
        assert!(f.ddi_clock(1).unwrap().abs_diff(khz) * 1000 <= khz, "{khz} {:?}", f.ddi_clock(1));
        for (gen, r) in [(Gen::Icl, 24_000), (Gen::Icl, 38_400), (Gen::Tgl, 19_200), (Gen::Tgl, 38_400), (Gen::Rkl, 24_000)] {
            let f = Fake::new(gen, r);
            let p = combo_hdmi_pll(gen, r, khz).unwrap();
            f.put(0x16_4280, 0);
            f.put(0x4_6010, 1 << 31);
            let at = if gen == Gen::Icl { 0x16_4000 } else { 0x16_4284 };
            f.put(at, p.cfgcr0);
            f.put(at + 4, p.cfgcr1);
            assert!(f.ddi_clock(1).unwrap().abs_diff(khz) * 1000 <= khz, "{gen:?} {r} {khz} {:?}", f.ddi_clock(1));
        }
    }
}

#[test]
fn the_firmware_s_table() {
    let child = |kind: u16, port: u8, pin: u8, aux: u8| {
        let mut c = [0u8; 39];
        c[2..4].copy_from_slice(&kind.to_le_bytes());
        (c[16], c[19], c[25]) = (port, pin, aux);
        c
    };
    let mut general = vec![0, 0, 0, 0, 39];
    // An internal panel on A, HDMI and DisplayPort on B, an empty slot.
    for c in [child(0x1806, 10, 0, 0x40), child(0x60D2, 1, 2, 0), child(0x68C6, 7, 0, 0x10), child(0, 0, 0, 0)] {
        general.extend(c);
    }
    let mut bdb = b"BIOS_DATA_BLOCK ".to_vec();
    bdb.extend([228, 0, 22, 0, 0, 0]);
    bdb.extend([1, 2, 0, 9, 9, 2]);
    bdb.extend((general.len() as u16).to_le_bytes());
    bdb.extend(&general);
    let end = (bdb.len() as u16).to_le_bytes();
    bdb[20..22].copy_from_slice(&end);
    let mut vbt = b"$VBT".to_vec();
    vbt.resize(48, 0);
    vbt[28] = 48;
    vbt.extend(&bdb);
    let kids = crate::monitor::parse_vbt(&vbt);
    assert_eq!(kids.len(), 2, "{kids:?}");
    assert!(kids[0].internal && kids[0].dp && kids[0].letter == 0 && kids[0].aux == Some(0));
    assert!(kids[1].dp && kids[1].hdmi && !kids[1].internal && kids[1].letter == 1);
    assert_eq!((kids[1].ddc_pin, kids[1].aux), (2, Some(1)));
    // Cut short anywhere, it is refused or shorter, never read past the end.
    for n in 0..vbt.len() {
        assert!(crate::monitor::parse_vbt(&vbt[..n]).len() <= 2);
    }
}
