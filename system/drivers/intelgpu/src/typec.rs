//! The Type-C PHYs of the laptop chips: MG on Ice Lake, Dekel on Tiger Lake
//! and Alder/Raptor Lake-P. A Type-C DDI ends in a USB-C socket or, wired
//! straight ("legacy"), in an HDMI or DisplayPort one.
//!
//! The PHY is shared with the USB side, which decides through the "FIA" how
//! the plug's lanes are split. Before using one the driver takes it over,
//! and it hands it back once the monitor is gone.
//!
//! After the Linux i915 driver (MIT licensed): intel_tc.c, intel_ddi.c and
//! intel_dpll_mgr.c. Left out: DisplayPort tunnelled through Thunderbolt or
//! USB4, which needs a driver for the tunnels too. Meteor Lake's PHY is in
//! cx0.rs; how it is taken from the USB side is here.

use super::*;

const DDI_CLK_SEL: usize = 0x4_6100;
const CLOCK_GATES: usize = 0x16_4280;
const HPD_ISR: usize = 0x4_4470;
/// Meteor Lake's of the same meaning, and its switches, a port 0x200 apart.
const PICA_ISR: usize = 0x16_FE50;
const PICA_HOTPLUG: usize = 0x16_F270;
const TC_HOTPLUG: usize = 0x4_4038;
const TBT_HOTPLUG: usize = 0x4_4030;
/// Lunar Lake: the power of the Type-C block's display part.
const PICA_POWER: usize = 0x16_FE04;
/// From Alder Lake-P, per port, 4 apart: bit 2 the PHY is ready; on Lunar
/// Lake bits 25-28 the plug's pin assignment.
const TCSS_STATUS: usize = 0x16_1500;
/// Alder Lake-P, DDI_BUF_CTL: the PHY is the display's.
const OWNED: u32 = 1 << 6;

// In each FIA.
const FIA_PINS: usize = 0x880;
const FIA_READY: usize = 0x890;
const FIA_OWNER: usize = 0x894;
const FIA_STATE: usize = 0x8A0;
const FIA_LANES: usize = 0x8C0;

/// The first PHY, 0x1000 apart. Dekel ones show 4 KB at a time.
const PHY: usize = 0x16_8000;
const DKL_BANK: usize = 0x10_10A0;

/// The Type-C port a DDI is, from 0.
pub(crate) fn tc_of(gen: Gen, ddi: u8) -> Option<u8> {
    match (gen, ddi) {
        (Gen::Icl, 2..=5) => Some(ddi - 2),
        (Gen::Tgl, 3..=8) | (Gen::Adlp | Gen::Mtl | Gen::Lnl, 3..=6) => Some(ddi - 3),
        _ => None,
    }
}

/// What the plug carries now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Live {
    /// DisplayPort on some of the lanes.
    pub alt: bool,
    /// DisplayPort inside Thunderbolt or USB4.
    pub tunnel: bool,
}

/// A connected Type-C port's share of the plug.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Plugged {
    pub alt: bool,
    /// The pin assignment, A from 1; 0 on a legacy port.
    pub pins: u8,
    pub lanes: u32,
}

impl Default for Plugged {
    fn default() -> Plugged {
        Plugged { alt: false, pins: 0, lanes: 4 }
    }
}

/// The dividers of a Type-C PLL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TcPll {
    dco: u32,
    core: u32,
    high: u32,
}

/// Settings for a link rate or a TMDS clock.
pub(crate) fn dividers(dekel: bool, dp: bool, khz: u32) -> Option<TcPll> {
    let range = if dp { 8_100_000..=8_100_000 } else { 7_992_000..=10_000_000 };
    for (div1, code) in [(7, 3), (5, 2), (3, 1), (2, 0)] {
        for div2 in (1..=10).rev() {
            let dco = div1 * div2 * khz * 5;
            if !range.contains(&dco) {
                continue;
            }
            let (a, line) = match (div2 >= 2, dp) {
                (true, true) => (10, if dekel { 1 } else { 2 }),
                (true, false) => (5, if dekel { 1 } else { 2 }),
                (false, _) => (5, 0),
            };
            return Some(TcPll { dco, core: a << 8, high: (!dp as u32) << 16 | line << 14 | code << 12 | div2 << 8 });
        }
    }
    None
}

/// MG: the emphasis override's bits 11:6, 5:0 and 17:12, by level.
type Mg = [(u8, u8, u8); 10];
const MG_SLOW: Mg = [(0x18, 0, 0), (0x1D, 0, 5), (0x24, 0, 0xC), (0x2B, 0, 0x14), (0x21, 0, 0), (0x2B, 0, 8), (0x30, 0, 0xF), (0x31, 0, 3), (0x34, 0, 0xB), (0x3F, 0, 0)];
const MG_FAST: Mg = [(0x18, 0, 0), (0x1D, 0, 5), (0x24, 0, 0xC), (0x2B, 0, 0x14), (0x26, 0, 0), (0x2C, 0, 7), (0x33, 0, 0xC), (0x2E, 0, 0), (0x36, 0, 9), (0x3F, 0, 0)];
const MG_HDMI: (u8, u8, u8) = (0x36, 0, 9);

/// Dekel: the swing's code, the de-emphasis; no pre-shoot.
type Dkl = [(u8, u8); 10];
const TGL_SLOW: Dkl = [(7, 0), (5, 5), (2, 0xB), (0, 0x18), (5, 0), (2, 8), (0, 0x14), (2, 0), (0, 0xB), (0, 0)];
const TGL_FAST: Dkl = [(7, 0), (5, 5), (2, 0xB), (0, 0x19), (5, 0), (2, 8), (0, 0x14), (2, 0), (0, 0xB), (0, 0)];
const ADLP_SLOW: Dkl = [(7, 1), (5, 6), (2, 0xB), (0, 0x17), (5, 0), (2, 8), (0, 0x14), (2, 0), (0, 0xB), (0, 0)];
const ADLP_FAST: Dkl = [(7, 0), (5, 4), (2, 0xA), (0, 0x18), (5, 0), (2, 6), (0, 0x14), (2, 0), (0, 9), (0, 0)];
const DKL_HDMI: (u8, u8) = (0, 0xA);

impl<I: Io> Display<I> {
    /// A Type-C port's FIA and its place there; none while the whole block
    /// sleeps ("TC-cold"), and on Lunar Lake, that says it elsewhere.
    fn fia(&self, gen: Gen, tc: u8) -> Option<(usize, u32)> {
        const FIA: [usize; 3] = [0x16_3000, 0x16_E000, 0x16_F000];
        if gen == Gen::Lnl {
            return None;
        }
        let first = self.io.rd(FIA[0] + if gen.cx0() { FIA_PINS } else { FIA_STATE });
        if first == !0 {
            return None;
        }
        let split = gen.ver() >= 13 || gen == Gen::Tgl && first & 1 << 4 != 0;
        Some(if split { (FIA[tc as usize / 2 % 3], tc as u32 % 2) } else { (FIA[0], tc as u32) })
    }

    pub(super) fn tc_live(&self, gen: Gen, tc: u8) -> Live {
        if gen.ver() >= 13 {
            let v = self.io.rd(if gen.cx0() { PICA_ISR } else { HPD_ISR }) >> tc;
            return Live { alt: v & 1 << 16 != 0, tunnel: v & 1 != 0 };
        }
        let Some((fia, i)) = self.fia(gen, tc) else { return Live::default() };
        let v = self.io.rd(fia + FIA_STATE);
        if v == !0 {
            return Live::default();
        }
        Live { alt: v >> (i * 8) & 1 << 5 != 0, tunnel: v >> (i * 8) & 1 << 6 != 0 }
    }

    /// Lets the plugs' state be read, for good on Tiger Lake: its firmware
    /// is asked to keep the Type-C block awake.
    pub(super) fn tc_wake(&mut self, gen: Gen) {
        let ports = self.ports.iter().filter_map(|p| p.tc).fold(0, |m, t| m | 8 << (t * 4));
        if ports == 0 {
            return;
        }
        if gen == Gen::Lnl {
            // For good: the lanes and the AUX channels hang from it.
            self.io.wr(PICA_POWER, ON);
            if !self.io.wait(PICA_POWER, 1 << 30, 1 << 30, 1000) {
                self.note(String::from("the Type-C block has no power"));
            }
        }
        if gen == Gen::Tgl {
            let awake = (0..3).any(|_| {
                let ok = self.pcode(0x26, 0).is_some_and(|v| v & 1 == 0);
                if !ok {
                    self.io.us(1000);
                }
                ok
            });
            if !awake {
                self.note(String::from("the Type-C block does not wake"));
            }
        }
        if gen.cx0() {
            for tc in (0..4).filter(|t| ports & 8 << (t * 4) != 0) {
                // The status bits clear when written as ones.
                self.io.rmw(PICA_HOTPLUG + tc * 0x200, 3 << 4 | 3, 1 << 6 | 1 << 2);
            }
            return;
        }
        let status = ports >> 2 | ports >> 3;
        self.io.rmw(TC_HOTPLUG, status, ports);
        self.io.rmw(TBT_HOTPLUG, status, ports);
    }

    /// Ice Lake: a legacy port's AUX power, already asked for, wakes the
    /// block with the firmware's help.
    pub(super) fn tc_cold_exit(&self) {
        for _ in 0..3 {
            let ok = self.pcode(0x12, 0).is_some();
            self.io.us(1000);
            if ok {
                break;
            }
        }
    }

    fn tc_own(&self, gen: Gen, ddi: u8, tc: u8, take: bool) -> bool {
        if gen == Gen::Adlp {
            self.io.rmw(ddi_reg(ddi, DDI_BUF_CTL), OWNED, if take { OWNED } else { 0 });
            return true;
        }
        let Some((fia, i)) = self.fia(gen, tc) else { return false };
        if self.io.rd(fia + FIA_OWNER) == !0 {
            return false;
        }
        self.io.rmw(fia + FIA_OWNER, 1 << i, (take as u32) << i);
        true
    }

    fn tc_ready(&self, gen: Gen, tc: u8) -> bool {
        if gen.ver() >= 13 {
            let r = TCSS_STATUS + tc as usize * 4;
            // All ones: the block sleeps.
            return self.io.wait(r, 1 << 2, 1 << 2, 500_000) && self.io.rd(r) != !0;
        }
        let Some((fia, i)) = self.fia(gen, tc) else { return false };
        self.io.wait(fia + FIA_READY, 1 << i, 1 << i, 500_000) && self.io.rd(fia + FIA_READY) != !0
    }

    /// Takes the PHY of a Type-C port over from the USB side; true at once
    /// on the other ports. Harmless when it is the display's already.
    pub(super) fn tc_connect(&mut self, gen: Gen, port: usize) -> bool {
        let (ddi, Some(tc)) = (self.ports[port].ddi, self.ports[port].tc) else { return true };
        let alt = self.tc_live(gen, tc).alt;
        if gen == Gen::Icl && !alt {
            self.aux_power(gen, port);
        }
        let ok = if gen.cx0() {
            self.cx0_take(ddi, || self.tc_ready(gen, tc))
        } else if gen == Gen::Adlp {
            let had = self.io.rd(PW_DDI2) & 1 << (ddi * 2) != 0;
            self.io_power(gen, ddi, true);
            self.tc_own(gen, ddi, tc, true);
            let ready = self.tc_ready(gen, tc);
            if ready || !alt {
                self.aux_power(gen, port);
            }
            if !had {
                self.io_power(gen, ddi, false);
            }
            ready
        } else {
            self.tc_ready(gen, tc) && self.tc_own(gen, ddi, tc, true)
        };
        // A wired port's firmware may not say; its PHY has no other user.
        let mut plug = Plugged { alt, ..Plugged::default() };
        let fia = self.fia(gen, tc);
        if gen == Gen::Lnl {
            plug.pins = (self.io.rd(TCSS_STATUS + tc as usize * 4) >> 25 & 15) as u8;
            if alt {
                plug.lanes = if matches!(plug.pins, 3 | 5) { 4 } else { 2 };
            }
        } else if let Some((fia, i)) = fia {
            plug.pins = (self.io.rd(fia + FIA_PINS) >> (i * 4) & 15) as u8;
            if alt && gen.cx0() {
                // Assignments C and E have no USB beside.
                plug.lanes = if matches!(plug.pins, 3 | 5) { 4 } else { 2 };
            } else if alt {
                plug.lanes = match self.io.rd(fia + FIA_STATE) >> (i * 8) & 15 {
                    15 => 4,
                    3 | 12 => 2,
                    _ => 1,
                };
            }
        }
        if alt && !(ok && (fia.is_some() || gen == Gen::Lnl) && self.tc_live(gen, tc).alt) {
            self.tc_release(gen, port);
            return false;
        }
        let p = &mut self.ports[port];
        p.plug = plug;
        if gen == Gen::Adlp {
            // Every write of DDI_BUF_CTL has to keep it.
            p.wiring |= OWNED;
        } else if !gen.cx0() {
            // The lanes hang from this well too, not only the AUX channel.
            self.aux_power(gen, port);
        }
        true
    }

    /// Hands a Type-C port's PHY back.
    pub(super) fn tc_release(&mut self, gen: Gen, port: usize) {
        let (ddi, aux, Some(tc)) = (self.ports[port].ddi, self.ports[port].aux, self.ports[port].tc) else { return };
        if gen.cx0() {
            self.io.rmw(cx0::aux_ctl(gen, aux), cx0::AUX_POWER, 0);
            self.cx0_give(ddi);
            self.ports[port].plug = Plugged::default();
            return;
        }
        self.io.rmw(PW_AUX2, 2 << (aux * 2), 0);
        if gen == Gen::Adlp {
            self.io_power(gen, ddi, true);
        }
        self.tc_own(gen, ddi, tc, false);
        if gen == Gen::Adlp {
            self.io_power(gen, ddi, false);
        }
        self.ports[port].plug = Plugged::default();
        self.ports[port].wiring &= !OWNED;
    }

    /// Tells the FIA which of the plug's lanes the picture takes.
    fn tc_lanes(&self, gen: Gen, p: &Port, tc: u8, lanes: u32) {
        let Some((fia, i)) = self.fia(gen, tc) else { return };
        let which = match (lanes, p.wiring & 1 << 16 != 0) {
            (1, false) => 1,
            (1, true) => 8,
            (2, false) => 3,
            (2, true) => 12,
            _ => 15,
        };
        self.io.rmw(fia + FIA_LANES, 15 << (i * 4), which << (i * 4));
    }

    // ------------------------------------------------------------------
    // The PHY's registers

    fn dkl_at(&self, tc: u8, a: usize) -> usize {
        self.io.wr(DKL_BANK + tc as usize / 4 * 4, (a as u32 >> 12) << (tc % 4 * 8));
        PHY + tc as usize * 0x1000 + (a & 0xFFF)
    }

    fn dkl_rmw(&self, tc: u8, a: usize, clear: u32, set: u32) {
        let r = self.dkl_at(tc, a);
        self.io.rmw(r, clear, set);
    }

    fn mg_rmw(&self, tc: u8, a: usize, clear: u32, set: u32) {
        self.io.rmw(PHY + tc as usize * 0x1000 + a, clear, set);
    }

    /// The Dekel PHY's own controller is up.
    pub(super) fn tc_healthy(&self, tc: u8) -> bool {
        let r = self.dkl_at(tc, 0x236C);
        self.io.wait(r, 1 << 15, 1 << 15, 1000)
    }

    // ------------------------------------------------------------------
    // Its clock: every port has its own PLL

    fn tc_pll_reg(gen: Gen, tc: u8) -> usize {
        if gen == Gen::Adlp {
            0x4_6038 + tc as usize * 8
        } else {
            0x4_6030 + tc as usize * 4
        }
    }

    fn tc_gate(tc: u8) -> u32 {
        1 << if tc < 3 { tc + 12 } else { tc - 3 + 21 }
    }

    /// Lanes, PLL, clock, power and lane modes: all that comes before the
    /// transcoder. `rate` 0: HDMI at `khz`.
    pub(super) fn tc_start(&self, gen: Gen, p: &Port, tc: u8, rate: u32, khz: u32, lanes: u32) -> Result<(), &'static str> {
        let io = &self.io;
        let dekel = gen.ver() >= 12;
        let want = dividers(dekel, rate != 0, if rate != 0 { rate } else { khz }).ok_or("no PLL setting")?;
        self.tc_lanes(gen, p, tc, lanes);
        let r = Self::tc_pll_reg(gen, tc);
        if io.rd(r) & ON != 0 {
            self.tc_pll_stop(gen, tc);
        }
        io.rmw(r, 0, 1 << 27);
        if !io.wait(r, 1 << 26, 1 << 26, 1000) {
            return Err("the PLL has no power");
        }
        self.tc_pll_write(dekel, tc, want)?;
        io.rmw(r, 0, ON);
        if !io.wait(r, 1 << 30, 1 << 30, 1000) {
            return Err("the PLL did not lock");
        }
        io.wr(DDI_CLK_SEL + p.ddi as usize * 4, 8 << 28);
        io.rmw(CLOCK_GATES, Self::tc_gate(tc), 0);
        self.io_power(gen, p.ddi, true);
        self.tc_mode(dekel, tc, p.plug.pins, lanes);
        Ok(())
    }

    fn tc_pll_stop(&self, gen: Gen, tc: u8) {
        let r = Self::tc_pll_reg(gen, tc);
        self.io.rmw(r, ON, 0);
        self.io.wait(r, 1 << 30, 0, 1000);
        self.io.rmw(r, 1 << 27, 0);
        self.io.wait(r, 1 << 26, 0, 1000);
    }

    pub(super) fn tc_clock_off(&self, gen: Gen, ddi: u8, tc: u8) {
        self.io.rmw(CLOCK_GATES, 0, Self::tc_gate(tc));
        self.io.wr(DDI_CLK_SEL + ddi as usize * 4, 0);
        self.tc_pll_stop(gen, tc);
    }

    fn tc_pll_write(&self, dekel: bool, tc: u8, want: TcPll) -> Result<(), &'static str> {
        let (dco, reference) = (want.dco, self.ref_khz);
        let mut m1 = 2;
        if dco / (reference * m1) > 255 && !dekel {
            m1 = 4;
        }
        let (m2, rest) = (dco / (reference * m1), dco % (reference * m1));
        if m2 > 255 {
            return Err("no PLL setting");
        }
        let frac = (((rest as u64) << 22) / (reference * m1) as u64) as u32;
        let (ndiv, trim, pulse) = match reference {
            19_200 => (1, 28, 1),
            24_000 => (1, 25, 2),
            _ => (2, 28, 1),
        };
        let tdc = (2_000_000_000 / (132 * reference) + 5) / 10;
        let gain = if rest > 0 { m1 * 100_000_000 / (dco * 3 / 10) } else { 0 };
        let (prop, int) = if dco >= 9_000_000 { (5, 10) } else { (4, 8) };
        if dekel {
            for (a, clear, set) in [
                (0x212C, 7 << 8, 1 << 8),
                (0x20D8, 0xFF << 8, want.core),
                (0x20D4, 1 << 16 | 3 << 14 | 3 << 12 | 15 << 8, want.high),
                (0x2200, 0x1F << 16 | 0xF << 12 | 0xF << 8 | 0xFF, int << 16 | prop << 12 | m1 << 8 | m2),
                (0x2204, 0x1F << 16 | 0xFF, trim << 16 | tdc),
                // No spread spectrum.
                (0x2210, 7 << 29 | 0xFF << 16 | 7 << 11 | 1 << 9, ndiv << 29 | 4 << 11),
                (0x2214, 1 << 30 | 0x3F_FFFF << 8, ((frac != 0) as u32) << 30 | frac << 8),
                (0x2218, 0xFFFF, gain),
            ] {
                self.dkl_rmw(tc, a, clear, set);
            }
            self.io.rd(PHY + tc as usize * 0x1000 + 0x218);
            return Ok(());
        }
        let uneven = (rest > 0) as u32;
        self.mg_rmw(tc, 0x92C, 7 << 8, 1 << 8);
        self.mg_rmw(tc, 0x8D8, 0xFF << 8, want.core);
        self.mg_rmw(tc, 0x8D4, 1 << 16 | 3 << 14 | 3 << 12 | 15 << 8, want.high);
        for (a, v) in [
            (0xA00, uneven << 30 | frac << 8 | m2),
            (0xA04, ndiv << 16 | 1 << 12 | 1 << 4 | m1),
            (0xA08, tdc << 24 | 1 << 20 | 1 << 16 | int << 8 | prop),
            (0xA0C, 1 << 18 | 1 << 16 | 10 << 11 | 1 << 10 | uneven << 8 | gain),
            (0xA10, 2 << 26 | 4 << 10 | 1 << 9),
        ] {
            self.io.wr(PHY + tc as usize * 0x1000 + a, v);
        }
        // With the 38.4 MHz crystal the PHY's own values stay.
        if reference != 38_400 {
            self.mg_rmw(tc, 0xA14, !0, 3 << 30 | 0x3F << 24 | 10 << 16 | 1 << 15 | 12 << 8 | 4 << 5 | trim);
            self.mg_rmw(tc, 0xA18, !0, 1 << 27 | pulse << 17 | 1 << 16 | 1 << 2 | 3);
        } else {
            self.mg_rmw(tc, 0xA18, 1 << 16, 1 << 16);
        }
        self.io.rd(PHY + tc as usize * 0x1000 + 0xA18);
        Ok(())
    }

    // ------------------------------------------------------------------
    // Its lanes

    /// How the two halves of the PHY share the lanes.
    fn tc_mode(&self, dekel: bool, tc: u8, pins: u8, lanes: u32) {
        const X1: u32 = 1 << 6;
        const X2: u32 = 1 << 7;
        let (a, b) = match (pins, lanes) {
            (0, 1) => (0, X1),
            (0, _) | (1, 4) | (2, 2) => (X2, X2),
            (1 | 2, _) => (0, 0),
            (_, 1) => (X1, X1),
            _ => (X2, X2),
        };
        for (ln, v) in [a, b].into_iter().enumerate() {
            if dekel {
                self.dkl_rmw(tc, 0xA0 + ln * 0x1000, X1 | X2, v);
            } else {
                self.mg_rmw(tc, 0x3A0 + ln * 0x400, X1 | X2, v);
            }
        }
    }

    /// Voltages, lane by lane: `levels` counts as DisplayPort does. `rate`
    /// 0: HDMI at `khz`.
    pub(super) fn tc_drive(&self, gen: Gen, tc: u8, rate: u32, khz: u32, levels: [usize; 4]) {
        let fast = rate > 270_000;
        if gen.ver() >= 12 {
            let table = match (gen, fast) {
                (Gen::Adlp, false) => &ADLP_SLOW,
                (Gen::Adlp, true) => &ADLP_FAST,
                (_, false) => &TGL_SLOW,
                (_, true) => &TGL_FAST,
            };
            for ln in 0..2 {
                let half = ln * 0x1000;
                let r = self.dkl_at(tc, 0xD00 + half);
                self.io.wr(r, 0);
                for tx in 0..2 {
                    let (swing, emphasis) = if rate == 0 { DKL_HDMI } else { table[levels[ln * 2 + tx]] };
                    self.dkl_rmw(tc, 0x2C0 + tx * 4 + half, 0x1F << 13 | 0x1F << 8 | 7, (emphasis as u32) << 8 | swing as u32);
                }
                self.dkl_rmw(tc, 0x2C8 + half, 1 << 2, 0);
                if gen == Gen::Adlp {
                    let load = match (rate, ln) {
                        (0, 0) => 2 << 5,
                        (0, _) => 3 << 5 | 3 << 3,
                        _ => 0,
                    };
                    self.dkl_rmw(tc, 0x2C8 + half, 15 << 3, load);
                }
            }
            return;
        }
        let clock = if rate == 0 { khz } else { rate };
        let table = if fast { &MG_FAST } else { &MG_SLOW };
        // Each register for both transmitters of both halves.
        let each = |tx1: usize, f: &dyn Fn(usize) -> (u32, u32)| {
            for n in 0..4 {
                let (clear, set) = f(n);
                self.mg_rmw(tc, tx1 - n % 2 * 0x80 + n / 2 * 0x400, clear, set);
            }
        };
        let level = |n: usize| if rate == 0 { MG_HDMI } else { table[levels[n]] };
        each(0x12C, &|_| (1 << 5, 0));
        each(0x148, &|n| (0x3F, level(n).2 as u32));
        each(0x144, &|n| (0x3F << 24 | 0x3F << 16, (level(n).0 as u32) << 24 | (level(n).1 as u32) << 16 | 1 << 22));
        for ln in 0..2 {
            self.mg_rmw(tc, 0x39C + ln * 0x400, 1 << 11, ((clock < 300_000) as u32) << 11);
        }
        each(0x110, &|_| (3 << 25 | 1 << 24, if clock > 500_000 { 1 << 25 | 1 << 24 } else { 0 }));
        each(0x14C, &|_| (0, 1 << 1));
    }

    /// Alder Lake-P: the PHY may still hold the reset a Thunderbolt plug
    /// left it in.
    pub(super) fn tc_unreset(&self, tc: u8) {
        for ln in 0..2 {
            self.dkl_rmw(tc, 0x14 + ln * 0x1000, 1 << 11, 0);
        }
    }
}
