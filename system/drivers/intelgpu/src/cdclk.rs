//! The display engine's core clock. The firmware leaves it as slow as its
//! own picture needs, and a clock carries one pixel (two from Ice Lake on):
//! a 4K monitor at 60 Hz may ask for more. It only changes with every pipe
//! dark, except on Alder Lake-P and Meteor Lake, whose PLL slides to the new
//! rate.
//!
//! After Linux 6.8's intel_cdclk.c (MIT).

use super::*;

const LCPLL_CTL: usize = 0x13_0040;
const PLL: usize = 0x4_6070;
/// Meteor Lake drops some of the PLL's pulses, 16 at a time.
const SQUASH: usize = 0x4_6008;
const DPLL_CTRL1: usize = 0x6_C058;
const DFSM: usize = 0x5_1000;
const SELECT: u32 = 3 << 26;
const DECIMAL: u32 = 0x7FF;

/// A rate: kHz, what divides the PLL (in halves of its output), its ratio.
pub(super) type Rate = (u32, u32, u32);

const fn r(khz: u32, div: u32, ratio: u32) -> Rate {
    (khz, div, ratio)
}

const ICL: [&[Rate]; 3] = [
    &[r(180_000, 2, 15), r(192_000, 2, 16), r(312_000, 2, 26), r(324_000, 4, 54), r(552_000, 2, 46), r(648_000, 2, 54)],
    &[r(172_800, 2, 18), r(192_000, 2, 20), r(307_200, 2, 32), r(326_400, 4, 68), r(556_800, 2, 58), r(652_800, 2, 68)],
    &[r(172_800, 2, 9), r(192_000, 2, 10), r(307_200, 2, 16), r(326_400, 4, 34), r(556_800, 2, 29), r(652_800, 2, 34)],
];
const RKL: [&[Rate]; 3] = [
    &[r(180_000, 4, 30), r(192_000, 4, 32), r(312_000, 4, 52), r(324_000, 8, 108), r(552_000, 4, 92), r(648_000, 4, 108)],
    &[r(172_800, 4, 36), r(192_000, 4, 40), r(307_200, 4, 64), r(326_400, 8, 136), r(556_800, 4, 116), r(652_800, 4, 136)],
    &[r(172_800, 4, 18), r(192_000, 4, 20), r(307_200, 4, 32), r(326_400, 8, 68), r(556_800, 4, 58), r(652_800, 4, 68)],
];
const ADLP: [&[Rate]; 3] = [
    &[r(176_000, 3, 22), r(192_000, 2, 16), r(312_000, 2, 26), r(552_000, 2, 46), r(648_000, 2, 54)],
    &[r(172_800, 3, 27), r(192_000, 2, 20), r(307_200, 2, 32), r(556_800, 2, 58), r(652_800, 2, 68)],
    &[r(179_200, 3, 14), r(192_000, 2, 10), r(307_200, 2, 16), r(556_800, 2, 29), r(652_800, 2, 34)],
];
/// Meteor Lake's, with one crystal; some go through `squash` too.
const MTL: &[Rate] = &[r(172_800, 2, 16), r(192_000, 2, 16), r(307_200, 2, 16), r(480_000, 2, 25), r(556_800, 2, 29), r(652_800, 2, 34)];
/// Lunar Lake's that drop no pulse. The memory side of the display runs on
/// the PLL itself there: with these it is at twice the core clock.
const LNL: &[Rate] = &[r(307_200, 2, 16), r(480_000, 2, 25), r(556_800, 2, 29), r(652_800, 2, 34)];
/// In each slice of the data buffer, how often it serves at least.
const TRACKER: u32 = 7 << 16;
/// Lunar Lake: the memory side's clock is the PLL's.
const FROM_PLL: u32 = 1 << 25;
/// Broadwell's, and Skylake's by its PLL (8.1 or 8.64 GHz), with the value
/// that selects each in place of the divider.
const BDW: &[Rate] = &[r(337_500, 2, 0), r(450_000, 0, 0), r(540_000, 1, 0), r(675_000, 3, 0)];
const SKL: [&[Rate]; 2] = [BDW, &[r(308_571, 2, 0), r(432_000, 0, 0), r(540_000, 1, 0), r(617_143, 3, 0)]];

impl<I: Io> Display<I> {
    /// The rates the chip can have, from the slowest.
    pub(super) fn rates(&self) -> &'static [Rate] {
        let Some(gen) = self.chip.gen else { return &[] };
        let io = &self.io;
        let by_ref = match self.ref_khz {
            24_000 => 0,
            19_200 => 1,
            _ => 2,
        };
        match gen {
            Gen::Bdw => {
                // Without extra cooling the low-power chips stop earlier.
                let n = match self.chip.device & 0xF {
                    _ if io.rd(0x4_2014) & 1 << 24 != 0 => 2,
                    0xE => 2,
                    0x6 | 0xB => 3,
                    _ => 4,
                };
                &BDW[..n]
            }
            Gen::Skl => {
                // The PLL also feeds the panel's link: it keeps its rate.
                let n = 4 - (io.rd(DFSM) >> 23 & 3) as usize;
                &self.skl_table()[..n]
            }
            Gen::Rkl => RKL[by_ref],
            Gen::Adlp => ADLP[by_ref],
            Gen::Mtl => MTL,
            Gen::Lnl => LNL,
            Gen::Ehl => &ICL[by_ref][..5],
            _ => ICL[by_ref],
        }
    }

    /// The core clock in kHz; 0 when its PLL does not run.
    pub(super) fn clock_now(&self) -> u32 {
        let v = self.io.rd(CDCLK_CTL);
        match self.chip.gen {
            Some(Gen::Bdw) => self.bdw_cdclk().unwrap_or(0),
            // Some firmware leaves a wrong number beside the selection.
            Some(Gen::Skl) => self.skl_table().iter().find(|r| r.1 == v >> 26 & 3).map_or(0, |r| r.0),
            Some(Gen::Lnl) => self.lnl_core_now(v),
            _ => (v & DECIMAL) * 500 + 1000,
        }
    }

    /// Lunar Lake does not say it: from the PLL, its divider and the pulses.
    fn lnl_core_now(&self, ctl: u32) -> u32 {
        let s = self.io.rd(SQUASH);
        let pulses = if s & ON != 0 { (s & 0xFFFF).count_ones() } else { 16 };
        // In halves of the divider: 1, 1.5, 2 and 4.
        self.ref_khz * (self.io.rd(PLL) & 0xFF) / [2, 3, 4, 8][(ctl >> 22 & 3) as usize] * pulses / 16
    }

    /// Lunar Lake: tells the data buffer how much faster than the core clock
    /// the memory side runs, twice as much when both halves of the bus work
    /// for one pipe.
    pub(crate) fn track(&self, gen: Gen) {
        let io = &self.io;
        let core = self.lnl_core_now(io.rd(CDCLK_CTL));
        if gen != Gen::Lnl || core == 0 {
            return;
        }
        let ratio = (self.ref_khz * (io.rd(PLL) & 0xFF)).div_ceil(core) << (io.rd(MBUS_CTL) >> 31);
        for s in BUFFER_SLICES {
            io.rmw(s, TRACKER, (ratio - 1).min(7) << 16);
        }
    }

    fn skl_table(&self) -> &'static [Rate] {
        SKL[matches!(self.io.rd(DPLL_CTRL1) >> 1 & 7, 4 | 5) as usize]
    }

    /// The clock can change now: nothing is lit that the driver cannot
    /// light again.
    fn clock_moves(&self) -> bool {
        let again = |l: &Lit| l.port.is_some_and(|p| !self.ports[p].internal && self.ports[p].plugged.is_some());
        !self.clock_stuck && (matches!(self.chip.gen, Some(Gen::Adlp | Gen::Mtl | Gen::Lnl)) || self.lit.iter().all(again))
    }

    /// The fastest pixel clock a pipe can have, in kHz.
    pub(super) fn max_pixels(&self) -> u32 {
        let best = self.rates().last().map_or(0, |r| r.0);
        let khz = if self.clock_moves() { self.cdclk_khz.max(best) } else { self.cdclk_khz };
        khz * if self.chip.ver >= 11 { 2 } else { 1 }
    }

    /// Makes the clock fast enough for a picture of `pixels` kHz. The pipes
    /// may go dark: the caller lights them again.
    pub(super) fn raise_clock(&mut self, pixels: u32) {
        let Some(gen) = self.chip.gen else { return };
        let need = if gen.ver() >= 11 { pixels.div_ceil(2) } else { pixels };
        if need <= self.cdclk_khz || !self.clock_moves() {
            return;
        }
        let Some(&rate) = self.rates().iter().find(|r| r.0 >= need) else { return };
        if !matches!(gen, Gen::Adlp | Gen::Mtl | Gen::Lnl) {
            while let Some(p) = self.lit.iter().find_map(|l| l.port) {
                self.dark(p);
            }
            // The pipes', the panel's and the two DSI transcoders.
            let more: &[usize] = match gen {
                Gen::Bdw | Gen::Skl => &[],
                Gen::Icl | Gen::Ehl => &[0x7_B008, 0x7_B808],
                Gen::Tgl => &[0x7_3008, 0x7_B008, 0x7_B808],
                _ => &[0x7_3008],
            };
            if [0x7_0008, 0x7_1008, 0x7_2008, 0x7_F008].iter().chain(more).any(|&t| self.io.rd(t) >> 30 != 0) {
                self.clock_stuck = true;
                return self.note(String::from("core clock: a pipe still runs, not changed"));
            }
        }
        let was = self.cdclk_khz;
        self.sound_clock(gen, false);
        let done = match gen {
            Gen::Bdw => self.bdw_core(rate),
            Gen::Skl => self.skl_core(rate),
            Gen::Mtl | Gen::Lnl => self.mtl_core(gen, rate),
            _ => self.icl_core(gen, rate),
        };
        self.cdclk_khz = self.clock_now();
        self.clock_stuck = done.is_err();
        self.sound_clock(gen, true);
        let now = self.cdclk_khz;
        self.note(match done {
            Ok(()) => format!("core clock: from {} to {} MHz", was / 1000, now / 1000),
            Err(e) => format!("core clock: {e}, at {} MHz", now / 1000),
        });
    }

    /// Asks the power controller to get ready.
    fn clock_ready(&self) -> Result<(), &'static str> {
        for _ in 0..30 {
            if self.pcode(7, 3).is_some_and(|v| v & 1 != 0) {
                return Ok(());
            }
            self.io.us(100);
        }
        Err("the power controller does not allow a change")
    }

    fn level(&self, level: usize) -> Result<(), &'static str> {
        self.pcode(7, level as u32).map(|_| ()).ok_or("the power controller did not take the voltage")
    }

    fn bdw_core(&self, (khz, select, _): Rate) -> Result<(), &'static str> {
        let io = &self.io;
        // Every output on, on the PLL, and not allowed to sleep.
        if io.rd(LCPLL_CTL) & (ON | 1 << 30 | 0x1F << 21) != 1 << 30 {
            return Err("its PLL is not as expected");
        }
        self.pcode(0x18, 0).ok_or("the power controller does not allow a change")?;
        io.rmw(LCPLL_CTL, 0, 1 << 21);
        let mut ok = io.wait(LCPLL_CTL, 1 << 19, 1 << 19, 100);
        io.rmw(LCPLL_CTL, SELECT, select << 26);
        io.rmw(LCPLL_CTL, 1 << 21, 0);
        ok &= io.wait(LCPLL_CTL, 1 << 19, 0, 100);
        // 337.5 MHz is level 2, 450 is 0, 540 is 1, 675 is 3.
        let level = self.pcode(0x17, select);
        io.wr(0x4_6200, (khz + 500) / 1000 - 1);
        level.ok_or("the power controller did not take the voltage")?;
        ok.then_some(()).ok_or("the switch of its source timed out")
    }

    fn skl_core(&self, (khz, select, _): Rate) -> Result<(), &'static str> {
        let io = &self.io;
        self.clock_ready()?;
        // The divider is forced while the selection changes (workaround
        // 1183).
        let mut v = io.rd(CDCLK_CTL) | 1 << 19;
        io.wr(CDCLK_CTL, v);
        io.rd(CDCLK_CTL);
        v &= !(SELECT | DECIMAL);
        io.wr(CDCLK_CTL, v);
        v |= select << 26 | decimal(khz);
        io.wr(CDCLK_CTL, v);
        io.wr(CDCLK_CTL, v & !(1 << 19));
        io.rd(CDCLK_CTL);
        self.level([337_500, 450_000, 540_000].iter().filter(|m| khz > **m).count())
    }

    /// Moves the running PLL to another ratio.
    fn slide(&self, ratio: u32) -> Result<(), &'static str> {
        let io = &self.io;
        io.wr(PLL, ON | ratio);
        io.wr(PLL, ON | 1 << 23 | ratio);
        let ok = io.wait(PLL, 1 << 30 | 1 << 22, 1 << 30 | 1 << 22, 1000);
        io.wr(PLL, ON | ratio);
        ok.then_some(()).ok_or("its PLL did not slide")
    }

    /// Only ever faster: first every pulse the new rate wants, then the PLL.
    fn mtl_core(&self, gen: Gen, (khz, _, ratio): Rate) -> Result<(), &'static str> {
        let io = &self.io;
        self.demand(khz, None);
        let write = |ratio: u32, pulses: u32| {
            let n = if pulses == 0 { 16 } else { pulses.count_ones() };
            io.wr(SQUASH, if pulses == 0 { 0 } else { ON | 15 << 24 | pulses });
            io.wr(CDCLK_CTL, 7 << 19 | if gen == Gen::Lnl { FROM_PLL } else { decimal(self.ref_khz * ratio / 2 * n / 16) });
        };
        let had = io.rd(PLL) & 0xFF;
        let pulses = squash(khz);
        write(had, pulses);
        if had != ratio {
            self.slide(ratio)?;
            write(ratio, pulses);
        }
        self.track(gen);
        Ok(())
    }

    fn icl_core(&self, gen: Gen, (khz, div, ratio): Rate) -> Result<(), &'static str> {
        let io = &self.io;
        self.clock_ready()?;
        if io.rd(PLL) & 0xFF != ratio {
            if gen == Gen::Adlp {
                self.slide(ratio)?;
            } else {
                io.rmw(PLL, ON, 0);
                io.wait(PLL, 1 << 30, 0, 1000);
                io.wr(PLL, ratio);
                io.wr(PLL, ON | ratio);
                if !io.wait(PLL, 1 << 30, 1 << 30, 1000) {
                    return Err("its PLL did not lock");
                }
            }
        }
        let cd2x = match div {
            2 => 0,
            3 => 1,
            4 => 2,
            _ => 3,
        };
        io.wr(CDCLK_CTL, cd2x << 22 | 7 << 19 | decimal(khz));
        let steps: &[u32] = match gen {
            Gen::Icl => &[312_000, 556_800],
            Gen::Ehl => &[180_000, 312_000, 326_400],
            _ => &[312_000, 326_400, 556_800],
        };
        self.level(steps.iter().filter(|m| khz > **m).count())
    }
}

/// Which pulses of 16 a rate keeps; 0: all.
fn squash(khz: u32) -> u32 {
    match khz {
        172_800 => 0xAD5A,
        192_000 => 0xB6B6,
        _ => 0,
    }
}

fn decimal(khz: u32) -> u32 {
    (khz - 1000 + 250) / 500
}
