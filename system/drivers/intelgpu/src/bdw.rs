//! What is Broadwell's own in lighting a monitor. Its transcoders and ports
//! are Skylake's; its planes, scalers, FIFO watermarks, port clocks and AUX
//! channels are those of the generations before.
//!
//! After the Linux i915 driver (MIT licensed): intel_dpll_mgr.c (hsw_*),
//! intel_ddi_buf_trans.c, i9xx_wm.c, i9xx_plane.c, hsw_ips.c, intel_dp_aux.c
//! and intel_cdclk.c.

use super::*;

const PORT_CLK_SEL: usize = 0x4_6100;
/// PORT_CLK_SEL: no clock.
const NO_CLOCK: u8 = 7;
/// The PLLs of HDMI and DVI, as PORT_CLK_SEL numbers them.
pub(super) const WRPLLS: core::ops::Range<u8> = 4..6;
const LCPLL_CTL: usize = 0x13_0040;
const FUSE_STRAP: usize = 0x4_2014;
const SFUSE_STRAP: usize = 0xC_2014;
const PCH_RAWCLK_FREQ: usize = 0xC_6204;
/// The memory controller's latencies, 64 bits.
const MCH_SSKPD: usize = 0x14_5D10;
const IPS_CTL: usize = 0x4_3408;
const PCODE_IPS: u32 = 0x19;
const WM_LP: [usize; 3] = [0x4_5108, 0x4_510C, 0x4_5110];
const WM0: [usize; 3] = [0x4_5100, 0x4_5104, 0x4_5200];
// The panel fitter, 0x800 apart.
const PF_WIN_POS: usize = 0x6_8070;
const PF_WIN_SZ: usize = 0x6_8074;
const PF_CTL: usize = 0x6_8080;
const CUR_CTL: usize = 0x7_0080;
const CUR_BASE: usize = 0x7_0084;

/// The ports' voltage levels for DisplayPort, then HDMI's (800 mV).
pub(super) const DP_LEVELS: [(u32, u32); 9] = [
    (0x00FF_FFFF, 0x0007_000E),
    (0x00D7_5FFF, 0x000E_000A),
    (0x00BE_FFFF, 0x0014_0006),
    (0x80B2_CFFF, 0x001B_0002),
    (0x00FF_FFFF, 0x000E_000A),
    (0x00DB_6FFF, 0x0016_0005),
    (0x80C7_1FFF, 0x001A_0002),
    (0x00F7_DFFF, 0x0018_0004),
    (0x80D7_5FFF, 0x001B_0002),
];
pub(super) const HDMI_LEVEL: (u32, u32) = (0x00FF_FFFF, 0x0014_0006);

/// How far from the clock a WRPLL may be, in parts per million.
fn budget(hz: u64) -> u64 {
    match hz {
        25_175_000 | 25_200_000 | 27_000_000 | 27_027_000 | 37_762_500 | 37_800_000 | 40_500_000 | 40_541_000 | 54_000_000 | 54_054_000 | 59_341_000
        | 59_400_000 | 72_000_000 | 74_176_000 | 74_250_000 | 81_000_000 | 81_081_000 | 89_012_000 | 89_100_000 | 108_000_000 | 108_108_000
        | 111_264_000 | 111_375_000 | 148_352_000 | 148_500_000 | 162_000_000 | 162_162_000 | 222_525_000 | 222_750_000 | 296_703_000 | 297_000_000 => 0,
        233_500_000 | 245_250_000 | 247_750_000 | 253_250_000 | 298_000_000 => 1500,
        169_128_000 | 169_500_000 | 179_500_000 | 202_000_000 => 2000,
        256_250_000 | 262_500_000 | 270_000_000 | 272_500_000 | 273_750_000 | 280_750_000 | 281_250_000 | 286_000_000 | 291_750_000 => 4000,
        267_250_000 | 268_500_000 => 5000,
        _ => 1000,
    }
}

/// WRPLL_CTL for a TMDS clock: 2700 MHz x N / (R x P), twice N and twice R
/// in the fields.
pub(crate) fn wrpll(clock_khz: u32) -> Pll {
    const LC: u64 = 2700;
    const LC_2K: u64 = LC * 2000;
    let budget = budget(clock_khz as u64 * 1000);
    let want = clock_khz as u64 * 10;
    let off = |(r2, n2, p): (u64, u64, u64)| (want * p * r2).abs_diff(LC_2K * n2);
    let good = |x: (u64, u64, u64)| want * budget * x.2 * x.0 >= 1_000_000 * off(x);
    let mut best: Option<(u64, u64, u64)> = None;
    // The reference between 48 and 400 MHz, the oscillator between 2400
    // and 4800.
    for r2 in LC * 2 / 400 + 1..=LC * 2 / 48 {
        for n2 in 2400 * r2 / LC + 1..=4800 * r2 / LC {
            for p in (2..=64).step_by(2) {
                let x = (r2, n2, p);
                let better = match best {
                    None => true,
                    Some(b) => match (good(x), good(b)) {
                        (false, false) => b.2 * b.0 * off(x) < p * r2 * off(b),
                        (true, false) => true,
                        // Both near enough: the faster reference and oscillator.
                        (true, true) => n2 * b.0 * b.0 > b.1 * r2 * r2,
                        (false, true) => false,
                    },
                };
                if better {
                    best = Some(x);
                }
            }
        }
    }
    let (r2, n2, p) = best.unwrap_or((14, 14, 2));
    // On, from the LCPLL.
    Pll { ctrl: 0, cfgcr0: ON | 3 << 28 | (n2 as u32) << 16 | (p as u32) << 8 | r2 as u32, cfgcr1: 0 }
}

/// PORT_CLK_SEL for a DisplayPort link: straight from the LCPLL.
pub(super) fn link_clock(rate: u32) -> u8 {
    match rate {
        540_000 => 0,
        270_000 => 1,
        _ => 2,
    }
}

impl<I: Io> Display<I> {
    /// The planes and scalers are of the old kind.
    pub(super) fn is_bdw(&self) -> bool {
        self.chip.ver == 8
    }

    /// The core clock in kHz; None if its PLL does not run.
    pub(super) fn bdw_cdclk(&self) -> Option<u32> {
        let v = self.io.rd(LCPLL_CTL);
        // Off, not locked, or its output off; or the clock is on its
        // stand-in while the PLL changes.
        if v & (ON | 1 << 30 | 1 << 25 | 1 << 21) != 1 << 30 {
            return None;
        }
        Some(if self.io.rd(FUSE_STRAP) & 1 << 24 != 0 { 450_000 } else { [450_000, 540_000, 337_500, 675_000][(v >> 26 & 3) as usize] })
    }

    /// The board has the port, by its straps.
    pub(super) fn bdw_strapped(&self, ddi: u8) -> bool {
        self.io.rd(SFUSE_STRAP) >> (3 - ddi.min(3)) & 1 != 0
    }

    pub(super) fn bdw_no_pipe_c(&self) -> bool {
        self.io.rd(FUSE_STRAP) & 1 << 28 != 0
    }

    /// A channel's register, and what to add to a message's bits: 600 us,
    /// the sync pulses and the divider to 2 MHz.
    pub(super) fn bdw_aux(&self, ch: u8, attempt: usize) -> (usize, u32) {
        let mhz = |v: u32| (v + 1) / 2;
        let (r, div) = match (ch, self.chip.pch) {
            (0, _) => (AUX_CTL, mhz(self.cdclk_khz / 1000)),
            // The desktop south bridge wants one of these two.
            (_, Some(Pch::Lpt)) => (0xE_4010, [63, 72][attempt % 2]),
            _ => (0xE_4010, mhz(match self.io.rd(PCH_RAWCLK_FREQ) & 0x3FF {
                0 => 24,
                v => v,
            })),
        };
        (r + ch as usize * 0x100, 1 << 26 | 3 << 16 | div)
    }

    pub(super) fn bdw_clock_of(&self, ddi: u8) -> Option<u8> {
        let v = (self.io.rd(PORT_CLK_SEL + ddi as usize * 4) >> 29) as u8;
        (v != NO_CLOCK).then_some(v)
    }

    pub(super) fn bdw_clock(&self, ddi: u8, id: Option<u8>) {
        self.io.wr(PORT_CLK_SEL + ddi as usize * 4, (id.unwrap_or(NO_CLOCK) as u32) << 29);
    }

    /// The registers of a plane and its pipe, in the order to write them.
    pub(super) fn bdw_registers(pipe: u8) -> Vec<usize> {
        let mut regs = vec![pi(pipe, reg::PIPESRC)];
        regs.extend([PF_CTL, PF_WIN_POS, PF_WIN_SZ].map(|r| ps(pipe, r)));
        regs.push(WM0[pipe as usize % 3]);
        regs.extend([reg::PLANE_STRIDE, reg::PLANE_OFFSET, reg::PLANE_CTL, reg::PLANE_SURF].map(|r| pi(pipe, r)));
        regs
    }

    /// Shows a rectangle; the plane has the pipe's size by itself.
    pub(super) fn bdw_plane(&self, pipe: u8, ctl: u32, q: &PlaneSetting) {
        let io = &self.io;
        io.wr(pi(pipe, reg::PLANE_STRIDE), q.stride * 64);
        io.wr(pi(pipe, reg::PLANE_OFFSET), q.offset);
        io.wr(pi(pipe, reg::PLANE_CTL), ctl | reg::PLANE_ENABLE);
        io.wr(pi(pipe, reg::PLANE_SURF), q.surf);
    }

    /// Before a plane goes off: no compressed line buffer in pipe A, no
    /// deep watermarks, which are for one pipe alone.
    pub(super) fn bdw_calm(&self, pipe: u8) {
        let io = &self.io;
        for r in WM_LP {
            if io.rd(r) & ON != 0 {
                io.rmw(r, ON, 0);
            }
        }
        if pipe == 0 && io.rd(IPS_CTL) & ON != 0 {
            self.pcode(PCODE_IPS, 0);
            io.wait(IPS_CTL, ON, 0, 100_000);
            io.us(20_000);
        }
    }

    /// The panel fitter: to `size`, or off.
    pub(super) fn bdw_fit(&self, pipe: u8, size: Option<(u32, u32)>) {
        let io = &self.io;
        // Its built-in 3x3 filter.
        io.wr(ps(pipe, PF_CTL), if size.is_some() { ON | 1 << 23 } else { 0 });
        io.wr(ps(pipe, PF_WIN_POS), 0);
        io.wr(ps(pipe, PF_WIN_SZ), size.map_or(0, |s| s.0 << 16 | s.1));
    }

    /// How early each pipe refills its FIFO. The planes are off.
    pub(super) fn bdw_watermarks(&self) {
        let io = &self.io;
        let (lo, hi) = (io.rd(MCH_SSKPD), io.rd(MCH_SSKPD + 4));
        // In tenths of a microsecond; 2 us when it does not say.
        let latency = [hi >> 24, lo & 15].into_iter().find(|&v| v != 0).unwrap_or(20);
        for l in &self.lit {
            let bytes = (l.clock_khz as u64 * 4 * latency as u64).div_ceil(10_000);
            let lines = (bytes.div_ceil(64) + 2).min(255) as u32;
            io.wr(pi(l.pipe, CUR_CTL), 0);
            io.wr(pi(l.pipe, CUR_BASE), 0);
            io.wr(WM0[l.pipe as usize % 3], lines << 16);
            io.wr(WM_LINETIME + l.pipe as usize * 4, linetime(l.htotal, l.clock_khz));
        }
    }
}
