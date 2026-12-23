//! The part of the model that is only Meteor Lake's and Lunar Lake's: the two kinds of PHY
//! behind their message bus, the requests to the power controller, and the
//! Type-C block's new registers.

use super::*;
use crate::display::cx0::{setting, Setting};

// Where the model keeps what has no address: a PHY's registers as last
// written, those that wait for a commit, those in use, C20's memory, and
// the lanes' power state.
const LIVE: usize = 0x2000_0000;
const WAITING: usize = 0x3000_0000;
const USED: usize = 0x4000_0000;
const SRAM: usize = 0x5000_0000;
const STATE: usize = 0x6000_0000;
/// What the power controller granted.
const GRANTED: usize = 0x7000_0000;
const NEEDS: usize = 0x4_5230;

fn cell(kind: usize, ddi: u8, half: usize, r: u32) -> usize {
    kind + ((ddi as usize) << 20) + (half << 16) + r as usize
}

/// A port's PORT_BUF_CTL1, its message bus and its clock register.
fn regs(ddi: u8) -> (usize, usize, usize) {
    let b = ddi as usize;
    if ddi < 2 { (0x6_4004 + b * 0x100, 0x6_4040 + b * 0x100, 0x6_40E0 + b * 0x100) } else { (0x16_F200 + (b - 3) * 0x200, 0x16_F240 + (b - 3) * 0x200, 0x16_F260 + (b - 3) * 0x200) }
}

const PORTS: [u8; 6] = [0, 1, 3, 4, 5, 6];

pub(super) fn aux_base(gen: Gen, ch: u8) -> usize {
    if ch < 2 && gen == Gen::Lnl { [0x16_FA10, 0x16_FC10][ch as usize] } else if ch < 2 { 0x6_4010 + ch as usize * 0x100 } else { 0x16_F210 + (ch as usize - 3) * 0x200 }
}

impl Fake {
    pub(super) fn cx0_new(&self) {
        // 652.8 MHz.
        self.put(0x4_6070, 3 << 30 | 34);
        if self.gen == Gen::Lnl {
            self.put(0x4_6000, 7 << 19 | 1 << 25);
        }
        self.put(0x4_5780, 5);
        for ddi in PORTS {
            // Idle, the PHY's part of the chip ready, in reset, asleep.
            self.put(regs(ddi).0, 1 << 24 | 1 << 7);
            self.put(regs(ddi).0 + 4, 3 << 28);
            self.put(cell(STATE, ddi, 0, 0), 12);
            // An HDMI 2.1 picture was here, and another idea of "active".
            self.put(regs(ddi).0 + 8, 5);
            for half in 0..2 {
                self.put(cell(LIVE, ddi, half, 0xD00), 0x8A);
            }
        }
        self.put(GRANTED, 0xFFFF << 16 | 3 << 12);
        self.put(GRANTED + 4, 653 << 20);
        self.put(NEEDS, 0xFFFF << 16 | 3 << 12);
        self.put(NEEDS + 4, 653 << 20);
    }

    pub(super) fn cx0_owned(&self, ddi: u8) -> bool {
        self.get(regs(ddi).0) >> 6 & 1 != 0
    }

    /// The half whose clock makes the port's.
    fn cx0_master(&self, ddi: u8) -> usize {
        (self.get(regs(ddi).2) >> 8 & 1) as usize
    }

    fn cx0_ready(&self, ddi: u8) -> bool {
        self.get(regs(ddi).0 + 4) >> 28 & 3 == 0 && self.get(cell(STATE, ddi, 0, 0)) == 2
    }

    /// What the PHY's PLL is set to make, in kHz.
    fn cx0_set(&self, ddi: u8) -> u32 {
        if ddi < 2 {
            let p = |i: u32| self.get(cell(USED, ddi, 0, 0xC00 + i)) as u64;
            let (quot, rem, den) = if p(0) >> 4 & 1 != 0 { (p(12) << 8 | p(11), p(14) << 8 | p(13), p(10) << 8 | p(9)) } else { (0, 0, 1) };
            let times = ((p(3) & 15) << 8 | p(2)) / 2 + 16;
            let den = den.max(1);
            let bits = 38_400 * ((times << 16) + quot) + (38_400 * rem + den / 2) / den;
            let by = 10 << ((p(15) & 7) + 16);
            return ((bits + by / 2) / by) as u32 * if p(15) >> 3 & 7 != 0 { 2 } else { 1 };
        }
        let second = self.get(cell(LIVE, ddi, 0, 0xD00)) & 1 != 0;
        let (tx, pll) = if second { (0xCF2A, 0xCB4E) } else { (0xCF2E, 0xCB5A) };
        let w = |top: u32, i: u32| self.get(cell(SRAM, ddi, 0, 0) + (top - i) as usize) as u64;
        if w(tx, 0) >> 7 & 1 == 0 {
            self.bad(format!("DDI {ddi}: on its PHY's other PLL"));
        }
        let den = w(pll, 7).max(1);
        let frac = if w(pll, 6) >> 13 & 1 != 0 { w(pll, 8) + (w(pll, 9) + den / 2) / den } else { 0 };
        let by = 1 << (w(pll, 6) >> 10 & 7);
        let reference = (76_800 + by / 2) / by;
        let vco = (((reference * (((w(pll, 0) & 0xFFF) << 15) + frac)) >> 17) + 5) / 10;
        (vco << 1 >> (w(pll, 0) >> 13) >> (w(tx, 0) & 7)) as u32
    }

    /// The clock a port gets, in kHz.
    pub(super) fn cx0_clock(&self, ddi: u8) -> Option<u32> {
        let (_, _, clock) = regs(ddi);
        let (v, m) = (self.get(clock), self.cx0_master(ddi));
        let runs = v >> (28 - 4 * m) & 15 == 15 && v >> 12 & 15 == 8 && v >> 10 & 1 != 0;
        (runs && self.cx0_ready(ddi)).then(|| self.cx0_set(ddi))
    }

    /// A port's part in a picture.
    pub(super) fn cx0_picture(&self, ddi: u8, dp: bool, lanes: u32) {
        let (ctl, _, _) = regs(ddi);
        let v = self.get(ctl);
        let alt = self.plugs.borrow().iter().find(|p| p.ddi == ddi).map_or(0, |p| p.alt);
        if ddi >= 2 && !self.cx0_owned(ddi) || alt != 0 && lanes > alt {
            self.bad(format!("DDI {ddi}: {lanes} lanes of {alt}, or not the display's"));
        }
        let width = [0, 0, 1, 9, 3][lanes as usize];
        let way = if self.gen == Gen::Lnl { self.get(0x6_4000 + ddi as usize * 0x100) } else { v };
        if way >> 28 & 3 != 3 || v >> 1 & 7 != width || v >> 18 & 3 != 0 || v >> 11 & 1 != 0 || v >> 7 & 1 != 0 || self.get(ctl + 8) & 15 != 0 {
            self.bad(format!("DDI {ddi}: {lanes} lanes with its buffer at {v:#x}"));
        }
        let back = v >> 16 & 1;
        if back as usize != self.cx0_master(ddi) {
            self.bad(format!("DDI {ddi}: its clock from the wrong half"));
        }
        let clock = self.cx0_set(ddi);
        if self.get(0x6_4030 + ddi as usize * 0x100).abs_diff(clock) > clock / 1000 {
            self.bad(format!("DDI {ddi}: {clock} kHz, said {}", self.get(0x6_4030 + ddi as usize * 0x100)));
        }
        let in_use = |half: usize, r: u32| self.get(cell(if ddi < 2 { USED } else { LIVE }, ddi, half, r));
        let off = (0..4).fold(0, |m, i| m | (self.get(cell(LIVE, ddi, i / 2, 0x402 + i as u32 % 2 * 0x200)) >> 6 & 1) << i);
        // A plug's other half is the USB side's business.
        let ours = if alt == 2 { 3 } else { 15 };
        let want = if alt == 2 && lanes == 1 { 0b1101 } else if back != 0 { 15 >> lanes } else { 15 << lanes & 15 };
        if off & ours != want & ours {
            self.bad(format!("DDI {ddi}: {lanes} lanes, transmitters off {off:#x}"));
        }
        for ln in 0..lanes {
            let half = ln as usize / 2;
            let swing = in_use(half, 0xD81 + (ln / 2 ^ ln % 2) * 0x10);
            if swing < 20 || in_use(half, 0xD71) & 5 != 5 {
                self.bad(format!("DDI {ddi}: lane {ln} drives nothing"));
            }
            if in_use(half, 0xD02) & 3 != 0 {
                self.bad(format!("DDI {ddi}: symbols of the wrong width"));
            }
        }
        if ddi >= 2 {
            let rate = self.get(cell(LIVE, ddi, 0, 0xD00));
            let want = match (dp, clock) {
                (false, _) => 0,
                (_, ..200_000) => 0x40,
                (_, ..400_000) => 0x42,
                (_, ..700_000) => 0x44,
                _ => 0x46,
            };
            // The bit for DisplayPort may stay behind.
            if rate & if dp { 0xDE } else { 0x9E } != want {
                self.bad(format!("DDI {ddi}: rate {rate:#x} at {clock} kHz"));
            }
        }
    }

    /// Whether the power controller granted what a picture needs.
    pub(super) fn granted(&self, core: u32, clock: u32) {
        let (a, b) = (self.get(GRANTED), self.get(GRANTED + 4));
        let on = |r: usize| (self.get(r) >> 31 != 0) as u32;
        let pipes: u32 = (0..4).map(|p| on(0x7_0008 + p * 0x1000)).sum();
        let slices: u32 = [0x4_5008, 0x4_4FE8, 0x4_4300, 0x4_4304].map(on).iter().sum();
        let ports = PORTS.iter().filter(|d| on(0x6_4000 + **d as usize * 0x100) != 0);
        let (all, wired) = (ports.clone().count() as u32, ports.filter(|d| **d < 2).count() as u32);
        let volts = [312_000, 480_000, 556_800].iter().filter(|m| core > **m).count() as u32;
        let enough = (b >> 20 & 0x7FF) * 1000 >= core && a >> 12 & 7 >= volts && a >> 6 & 3 >= pipes.min(3) && a >> 4 & 3 >= slices.min(3) && a & 7 >= wired;
        if !enough || b >> 8 & 0x7FF < clock / 1000 || b >> 4 & 7 == 0 || b & 7 <= all || a >> 16 == 0 {
            self.bad(format!("the power controller granted {a:#x} {b:#x}: {pipes} pipes, {all} ports, core {core}, port {clock}"));
        }
        if self.gen == Gen::Lnl {
            // The memory side runs on the PLL.
            let ratio = (self.get(0x4_6070) & 0xFF) * self.ref_khz / core << (self.get(0x4_438C) >> 31);
            if let Some(r) = [0x4_5008, 0x4_4FE8, 0x4_4300, 0x4_4304].iter().find(|r| self.get(**r) >> 16 & 7 != ratio - 1) {
                self.bad(format!("the buffer's slice {r:#x} served as {:#x}, ratio {ratio}", self.get(*r)));
            }
        }
        for p in 0..4 {
            let alone = on(0x7_0008 + (3 - p) * 0x1000) == 0;
            let v = self.get(0x7_003C + p * 0x1000);
            if on(0x7_0008 + p * 0x1000) != 0 && self.get(0x4_438C) >> 31 == 0 && v & !(3 << 14) != 0x103_0A48 {
                self.bad(format!("pipe {p}: memory bus credits {v:#x}"));
            }
            if on(0x7_0008 + p * 0x1000) != 0 && !alone && v >> 14 & 3 == 3 {
                self.bad(format!("pipe {p}: takes all of a bus it shares"));
            }
        }
    }

    /// The core clock in kHz by its PLL and its pulses.
    pub(super) fn squashed(&self) -> u32 {
        let s = self.get(0x4_6008);
        let n = if s >> 31 == 0 { 16 } else { (s & 0xFFFF).count_ones() };
        if s >> 31 != 0 && s >> 24 & 15 != 15 {
            self.bad(format!("the core clock's pulses: {s:#x}"));
        }
        (self.get(0x4_6070) & 0xFF) * self.ref_khz / 2 * n / 16
    }

    /// The clock moves with the pipes on: never slower than it was, never
    /// faster than granted.
    fn core_moves(&self, r: usize, v: u32) {
        let was = self.squashed();
        self.put(r, v);
        let now = self.squashed();
        if now < was || now > (self.get(GRANTED + 4) >> 20 & 0x7FF) * 1000 {
            self.bad(format!("core clock ({r:#x}) from {was} to {now} without asking, or down"));
        }
    }

    /// One message to a PHY.
    fn message(&self, ddi: u8, half: usize, v: u32) {
        let (ctl, bus, _) = regs(ddi);
        let (kind, data, r) = (v >> 27 & 15, v >> 16 & 0xFF, v & 0xFFF);
        let status = bus + 8 + half * 4;
        if self.deaf.get() > 0 {
            return self.deaf.set(self.deaf.get() - 1);
        }
        if self.get(status) & (1 << 31 | 1 << 15) != 0 {
            self.bad(format!("DDI {ddi}: a message over an answer"));
        }
        if self.get(ctl + 4) >> (29 - half) & 1 != 0 || self.get(cell(STATE, ddi, 0, 0)) != 2 || ddi >= 2 && !self.cx0_owned(ddi) {
            self.bad(format!("DDI {ddi}: a message to a PHY that sleeps"));
        }
        let c10 = ddi < 2;
        let control = cell(LIVE, ddi, half, 0xC70);
        if c10 && r >= 0xC00 && r != 0xC70 && self.get(control) >> 2 & 1 == 0 {
            self.bad(format!("DDI {ddi}: register {r:#x} without access"));
        }
        match kind {
            3 => self.put(status, 1 << 31 | 4 << 27 | self.get(cell(LIVE, ddi, half, r)) << 16),
            1 => self.put(cell(WAITING, ddi, half, r), data | 1 << 8),
            2 => {
                self.put(cell(WAITING, ddi, half, r), data | 1 << 8);
                for r in 0..0x1000 {
                    let w = cell(WAITING, ddi, half, r);
                    if self.get(w) != 0 {
                        self.put(cell(LIVE, ddi, half, r), self.get(w) & 0xFF);
                        self.put(w, 0);
                    }
                }
                self.put(status, 1 << 31 | 5 << 27);
                if c10 && r == 0xC70 && data & 1 != 0 {
                    // The settings come into use; the bit goes by itself.
                    for r in 0xC00..0xE00 {
                        self.put(cell(USED, ddi, half, r), self.get(cell(LIVE, ddi, half, r)));
                    }
                    self.put(control, data & !1);
                    if half == 0 && data & 2 == 0 {
                        self.bad(format!("DDI {ddi}: no half leads"));
                    }
                }
                if !c10 && r == 0xC04 {
                    let b = |r: u32| self.get(cell(LIVE, ddi, 0, r));
                    let at = b(0xC03) << 8 | b(0xC02);
                    let second = b(0xD00) & 1 != 0;
                    let in_use = if second { [0xCF2A, 0xCDA5, 0xCB4E] } else { [0xCF2E, 0xCDAA, 0xCB5A] };
                    if half != 0 || in_use.iter().zip([3, 4, 11]).any(|(top, n)| (top - n + 1..=*top).contains(&at)) {
                        self.bad(format!("DDI {ddi}: settings in use changed, at {at:#x}"));
                    }
                    self.put(cell(SRAM, ddi, 0, 0) + at as usize, b(0xC05) << 8 | b(0xC04));
                }
            }
            _ => self.bad(format!("DDI {ddi}: message {v:#x}")),
        }
    }

    /// A write that only this chip understands; true when it was one.
    pub(super) fn cx0_wr(&self, r: usize, v: u32) -> bool {
        if !self.gen.cx0() {
            return false;
        }
        let old = self.get(r);
        match r {
            0x4_5444 | 0x4_5454 | 0x4_6010..=0x4_6060 | 0x4_6100..=0x4_6120 | 0x6_C000..=0x6_CFFF | 0x13_8124..=0x13_812C | 0x16_0000..=0x16_14FF | 0x16_1600..=0x16_2FFF | 0x16_3890..=0x16_38A0 | 0x16_4280..=0x16_42C0 | 0x16_8000..=0x16_DFFF | 0x4_4038..=0x4_403C => {
                self.bad(format!("{r:#x} is not Meteor Lake's"));
                return false;
            }
            // The other place of these on Lunar Lake; and what it has not.
            0x6_4010 | 0x6_4110 | 0x16_3000..=0x16_3FFF | 0x16_E000..=0x16_EFFF | 0xC_4038 | 0xC_2000 if self.gen == Gen::Lnl => {
                self.bad(format!("{r:#x} is not Lunar Lake's"));
                return false;
            }
            0x16_FE04 => {
                self.put(r, v & !(1 << 30) | v >> 31 << 30);
                return true;
            }
            0x4_6070 => {
                if v >> 31 == 0 {
                    self.bad(format!("the core clock's PLL written {v:#x} over {old:#x}"));
                }
                let slides = v >> 23 & 1;
                self.core_moves(r, v | 1 << 30 | slides << 22);
                return true;
            }
            0x4_6008 => {
                self.core_moves(r, v);
                return true;
            }
            0x4_5234 if v >> 31 != 0 => {
                self.put(GRANTED, self.get(NEEDS));
                self.put(GRANTED + 4, v & !(1 << 31));
                self.put(r, v & !(1 << 31));
                return true;
            }
            _ => {}
        }
        for ch in PORTS {
            if r == aux_base(self.gen, ch) {
                let power = v >> 19 & 1;
                if ch >= 2 && self.gen == Gen::Lnl && v >> 19 & 1 != 0 && self.get(0x16_FE04) >> 30 & 1 == 0 {
                    self.bad(format!("AUX {ch}: the Type-C block has no power"));
                }
                if v >> 31 != 0 && old >> 31 == 0 {
                    if old >> 18 & 1 == 0 {
                        self.bad(format!("AUX {ch} without power"));
                    }
                    let usb = self.plugs.borrow().iter().any(|p| p.ddi == ch && p.alt != 0);
                    if usb && !self.cx0_owned(ch) {
                        self.bad(format!("AUX {ch}: the PHY is not the display's"));
                    }
                    self.aux(ch, v);
                    self.put(r, self.get(r) | v & 0xF << 16 & !(1 << 18) | power << 18);
                } else {
                    self.put(r, v & !(7 << 28 | 1 << 18) | power << 18);
                }
                return true;
            }
            let (ctl, bus, clock) = regs(ch);
            let lit = self.get(0x6_4000 + ch as usize * 0x100) >> 31 != 0;
            if r == ctl {
                let kept = 1 << 24 | 1 << 7;
                if self.gen == Gen::Lnl && v >> 29 & 1 != 0 {
                    self.bad(format!("DDI {ch}: the way to its PHY asked in the old place"));
                }
                if v >> 6 & 1 != 0 && (old >> 4 & 1 == 0 || ch < 2) {
                    self.bad(format!("DDI {ch}: its PHY taken without power"));
                }
                if v >> 29 & 1 != 0 && old >> 29 & 1 == 0 && self.cx0_clock(ch).is_none() || lit && (v ^ old) & 1 << 29 != 0 {
                    self.bad(format!("DDI {ch}: the way to its PHY changed too early"));
                }
                if lit && (v ^ old) & (7 << 1 | 3 << 18 | 1 << 16) != 0 {
                    self.bad(format!("DDI {ch}: its width changed while on"));
                }
                self.put(r, v & !(kept | 1 << 28 | 1 << 4) | old & kept | (v >> 29 & 1) << 28 | (v >> 5 & 1) << 4);
                return true;
            }
            if r == ctl + 4 {
                let clocked = self.get(clock) >> (28 - 4 * self.cx0_master(ch)) & 1 != 0;
                if v >> 30 & 3 == 0 && old >> 30 & 3 != 0 && (!clocked || v >> 4 & 15 != 2 || self.get(ctl) >> 16 & 1 != self.cx0_master(ch) as u32) {
                    self.bad(format!("DDI {ch}: out of reset without its clock"));
                }
                if v >> 24 & 3 != 0 {
                    if v >> 16 & 15 != v >> 20 & 15 || lit {
                        self.bad(format!("DDI {ch}: lanes to {:#x}", v >> 16 & 0xFF));
                    }
                    self.put(cell(STATE, ch, 0, 0), v >> 16 & 15);
                }
                self.put(r, v & !(3 << 28 | 3 << 24) | (v >> 30 & 3) << 28);
                return true;
            }
            if r == clock {
                let asked = v & 0xAA << 24;
                if v & 0x88 << 24 & !old != 0 && !self.cx0_ready(ch) || lit && (v ^ old) & 0xAA << 24 != 0 {
                    self.bad(format!("DDI {ch}: clocks {old:#x} to {v:#x}"));
                }
                if old & 0x88 << 24 & !v != 0 && self.get(cell(STATE, ch, 0, 0)) == 2 {
                    self.bad(format!("DDI {ch}: its clock taken from lanes awake"));
                }
                if v & 0x88 << 24 & !old != 0 && self.get(GRANTED + 4) >> 8 & 0x7FF < self.cx0_set(ch) / 1000 {
                    self.bad(format!("DDI {ch}: a clock faster than granted"));
                }
                self.put(r, v & !(0x55 << 24) | asked >> 1);
                return true;
            }
            for half in 0..2 {
                if r == bus + half * 4 {
                    if v >> 31 != 0 {
                        self.message(ch, half, v);
                    }
                    self.put(r, 0);
                    return true;
                }
                if r == bus + 8 + half * 4 {
                    self.put(r, old & !(v & (1 << 31 | 1 << 15)));
                    return true;
                }
            }
        }
        false
    }

    /// The port is on or off: its buffer is busy or idle.
    pub(super) fn cx0_buffer(&self, ddi: u8, on: bool) {
        let r = regs(ddi).0;
        let way = if self.gen == Gen::Lnl { 0x6_4000 + ddi as usize * 0x100 } else { r };
        if on && self.get(way) >> 28 & 1 == 0 {
            self.bad(format!("DDI {ddi} on, its PHY out of reach"));
        }
        self.put(r, self.get(r) & !(1 << 7) | (!on as u32) << 7);
    }

    /// Where Lunar Lake says a plug's pin assignment: C, or D.
    pub(super) fn pins(&self, p: &Plug) -> u32 {
        if self.gen == Gen::Lnl { [0, 4, 4, 0, 3][p.alt as usize] << 25 } else { 0 }
    }

    /// The Type-C block's plugs, if it was told to look.
    pub(super) fn pica(&self) -> u32 {
        self.plugs.borrow().iter().filter_map(|p| Some((p, tc_of(self.gen, p.ddi)?))).fold(0, |m, (p, tc)| {
            let on = self.get(0x16_F270 + tc as usize * 0x200);
            m | ((p.alt != 0 && on >> 6 & 1 != 0) as u32) << (16 + tc) | ((p.tunnel && on >> 2 & 1 != 0) as u32) << tc
        })
    }
}

/// Every setting, read back as the hardware would, makes its clock.
#[test]
fn cx0_clocks() {
    let made = |ddi: u8, s: &Setting| {
        let f = Fake::new(Gen::Mtl, 38_400);
        match s {
            Setting::C10(c) => c.2.iter().enumerate().for_each(|(i, v)| f.put(cell(USED, ddi, 0, 0xC00 + i as u32), *v as u32)),
            Setting::C20(c) => {
                f.put(cell(SRAM, ddi, 0, 0) + 0xCF2E, c.tx[0] as u32);
                c.pll.iter().enumerate().for_each(|(i, v)| f.put(cell(SRAM, ddi, 0, 0) + 0xCB5A - i, *v as u32));
            }
        }
        let khz = f.cx0_set(ddi);
        assert!(f.errors.borrow().is_empty(), "{:?}", f.errors.borrow());
        khz
    };
    for ddi in [0, 3] {
        for rate in [162_000, 270_000, 540_000, 810_000] {
            assert!(made(ddi, &setting(ddi, rate, 0).unwrap()).abs_diff(rate) <= 20, "{ddi} {rate}");
        }
        assert_eq!(setting(ddi, 216_000, 0), None);
        for khz in [25_200, 27_000, 65_000, 74_250, 108_000, 138_500, 148_500, 154_000, 241_500, 297_000, 594_000] {
            let s = setting(ddi, 0, khz).unwrap();
            assert!(s.khz().abs_diff(khz) * 1000 <= khz && made(ddi, &s).abs_diff(khz) * 1000 <= khz, "{ddi} {khz}: {}", made(ddi, &s));
        }
    }
    // What Intel did not work out: C10 refuses, C20's comes from a formula.
    assert_eq!(setting(1, 0, 193_250), None);
    for khz in (25_175..600_000).step_by(733) {
        let s = setting(3, 0, khz).unwrap();
        assert!(made(3, &s).abs_diff(khz) * 1000 <= khz, "{khz}: {}", made(3, &s));
    }
    assert_eq!((setting(3, 0, 25_000), setting(3, 0, 600_001)), (None, None));
}

const BOTH: [(Gen, u16); 2] = [(Gen::Mtl, 0x7D55), (Gen::Lnl, 0x64A0)];

fn on_type_c((gen, device): (Gen, u16), plug: Plug, wiring: u32) -> (Rc<Fake>, Display<Rc<Fake>>) {
    let f = Rc::new(Fake::new(gen, 38_400));
    let r = regs(plug.ddi).0;
    f.put(r, f.get(r) | wiring);
    let kid = Child { letter: plug.ddi + 2, dp: plug.dp, hdmi: !plug.dp, internal: false, ddc_pin: 0, aux: plug.dp.then_some(plug.ddi + 2), lane_reversal: false };
    f.plugs.borrow_mut().push(plug);
    let d = Display::new(f.clone(), Chip { children: vec![kid], ..chip(gen, device) });
    (f, d)
}

/// 4K at 60 Hz on a wired Type-C port, its lanes the right way and turned.
#[test]
fn cx0_hdmi_4k_at_60() {
    for (card, wiring) in BOTH.iter().flat_map(|c| [(*c, 0), (*c, 1 << 16)]) {
        let mut p = hdmi(3, 9, 1 << 24);
        p.edid = edid(594_000, [3840, 4016, 4104, 4400], [2160, 2168, 2178, 2250], Some((68, true)));
        let (f, mut d) = on_type_c(card, p, wiring);
        assert!(show(&mut d, 3840, &[(0, 0, 0, 3840, 2160)]), "{:#?}", d.notes);
        assert_eq!(f.picture(0), Some((3, (3840, 2160), (3840, 2160))));
        assert_eq!(f.get(0x6_0400) & 0x11, 0x11);
        assert_eq!(f.cx0_master(3) as u32, wiring >> 16);
        // And again at another clock: the other set of settings.
        f.plugs.borrow_mut()[0].edid = hdmi(3, 9, 0).edid;
        f.plugs.borrow_mut()[0].hpd = 0;
        assert!(!d.poll() && d.poll());
        assert!(f.picture(0).is_none() && f.get(regs(3).2) & 0xFF00_FC00 == 0);
        f.plugs.borrow_mut()[0].hpd = 1 << 24;
        assert!(!d.poll() && d.poll());
        assert!(show(&mut d, 1920, &[(0, 0, 0, 1920, 1080)]), "{:#?}", d.notes);
        assert!(f.picture(0).is_some() && f.cx0_clock(3).unwrap().abs_diff(148_500) < 100);
        clean(&f, &d.notes);
    }
}

/// A PHY that misses a few messages is asked again; one that never answers
/// leaves the port dark, and is said.
#[test]
fn cx0_hard_of_hearing() {
    for (card, deaf, lit) in BOTH.iter().flat_map(|c| [(*c, 2, true), (*c, u32::MAX, false)]) {
        let (f, mut d) = on_type_c(card, hdmi(3, 9, 1 << 24), 0);
        f.deaf.set(deaf);
        show(&mut d, 1920, &[(0, 0, 0, 1920, 1080)]);
        assert_eq!(f.picture(0).is_some(), lit, "{:#?}", d.notes);
        assert_eq!(d.notes.iter().any(|n| n.contains("does not answer")), !lit, "{:#?}", d.notes);
        assert_eq!(f.get(0x6_4300) >> 31 != 0, lit);
        clean(&f, &d.notes);
    }
}

/// A hub on a USB-C plug.
#[test]
fn cx0_hub_on_type_c() {
    for card in BOTH {
        let f = Fake::new(card.0, 38_400);
        let (hub, plug) = with_hub(&f, 4, 0, &[QHD, FHD]);
        let (g, mut d) = on_type_c(card, Plug { alt: 4, ..plug }, 0);
        g.dpcd.borrow_mut().extend(f.dpcd.borrow().iter());
        d.poll();
        d.poll();
        let (a, b) = (of_size(&d, (2560, 1440))[0], of_size(&d, (1920, 1080))[0]);
        assert!(show(&mut d, 4480, &[(a, 0, 0, 2560, 1440), (b, 2560, 0, 1920, 1080)]), "{:#?}", d.notes);
        assert_eq!(g.on_hub(4), [(0, (2560, 1440)), (1, (1920, 1080))]);
        assert!(g.picture(0).is_some() && g.picture(1).is_some());
        hub.gone(true);
        g.plugs.borrow_mut().clear();
        assert!(!d.poll() && d.poll());
        assert!(g.picture(0).is_none() && !g.cx0_owned(4));
        clean(&g, &d.notes);
    }
}

/// A monitor with two lanes, on both kinds of PHY, turned or not.
#[test]
fn cx0_two_lanes() {
    for (gen, device) in BOTH {
        for (ddi, hpd) in [(1, 1 << 17), (3, 1 << 24)] {
            // Turned by the board (the register says so) or by the firmware's table.
            for (wiring, lane_reversal) in [(0, false), (1 << 16, false), (0, true)] {
                let f = Rc::new(Fake::new(gen, 38_400));
                let r = regs(ddi).0;
                f.put(r, f.get(r) | wiring);
                let plug = Plug { edid: edid(FHD.0, FHD.1, FHD.2, None), ..dp(&f, ddi, hpd, 540_000) };
                f.dpcd.borrow_mut().insert((ddi, 2), 0xC2);
                f.plugs.borrow_mut().push(plug);
                let letter = if ddi < 2 { ddi } else { ddi + 2 };
                let kid = Child { letter, dp: true, hdmi: false, internal: false, ddc_pin: 0, aux: Some(letter), lane_reversal };
                let mut d = Display::new(f.clone(), Chip { children: vec![kid], ..chip(gen, device) });
                assert!(show(&mut d, 1920, &[(0, 0, 0, 1920, 1080)]), "{:#?}", d.notes);
                assert!(f.picture(0).is_some());
                assert_eq!(f.get(0x6_0400) >> 1 & 7, 1);
                clean(&f, &d.notes);
            }
        }
    }
}

/// 640 MHz: the core clock's PLL slides under the picture that is on.
#[test]
fn cx0_core_slides() {
    for (gen, device) in BOTH {
        let f = Rc::new(Fake::new(gen, 38_400));
        for (r, v) in [(0x4_6000, 7 << 19 | if gen == Gen::Lnl { 1 << 25 } else { 612 }), (0x4_6070, 3 << 30 | 16)] {
            f.put(r, v);
        }
        let big = edid(640_000, [3840, 3888, 3920, 4800], [2160, 2163, 2168, 2222], None);
        let plugs = [hdmi(1, 2, 1 << 17), Plug { edid: big, ..dp(&f, 0, 1 << 16, 540_000) }];
        f.plugs.borrow_mut().extend(plugs);
        let mut d = Display::new(f.clone(), chip(gen, device));
        let (a, b) = (of_size(&d, (1920, 1080))[0], of_size(&d, (3840, 2160))[0]);
        assert!(show(&mut d, 1920, &[(a, 0, 0, 1920, 1080)]));
        assert!(show(&mut d, 5760, &[(a, 0, 0, 1920, 1080), (b, 1920, 0, 3840, 2160)]), "{:#?}", d.notes);
        assert!(f.picture(0).is_some() && f.picture(1).is_some());
        assert_eq!(f.core_clock(), 480_000);
        clean(&f, &d.notes);
    }
}

/// Lunar Lake's data buffer is told how the memory side's clock compares
/// with the core's.
#[test]
fn the_memory_side_s_clock() {
    let f = Rc::new(Fake::new(Gen::Lnl, 38_400));
    let d = Display::new(f.clone(), chip(Gen::Lnl, 0x64A0));
    // (Pulses dropped, bus joined, what the slices are told.)
    for (squash, joined, want) in [(0, 0, 1), (0, 1 << 31, 3), (1 << 31 | 15 << 24 | 0xAAAA, 0, 3), (1 << 31 | 15 << 24 | 0xB6B6, 1 << 31, 7)] {
        f.put(0x4_6008, squash);
        f.put(0x4_438C, joined);
        d.track(Gen::Lnl);
        assert!([0x4_5008, 0x4_4FE8, 0x4_4300, 0x4_4304].iter().all(|r| f.get(*r) >> 16 & 7 == want), "{squash:#x} {joined:#x}");
    }
}
