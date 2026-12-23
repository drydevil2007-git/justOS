//! The PHYs of Meteor Lake, Arrow Lake and Lunar Lake: "C10" on the ports wired to the
//! board, "C20" behind the Type-C ones. Both are Synopsys designs, reached
//! one byte at a time over a message bus, and each makes its own clock: the
//! chip's shared PLLs are gone.
//!
//! After the Linux i915 driver (MIT licensed): intel_cx0_phy.c, intel_ddi.c
//! and intel_ddi_buf_trans.c. Left out: DisplayPort 2's rates, HDMI 2.1's,
//! spread spectrum and the tunnels.

#[path = "cx0_tables.rs"]
mod tables;

use super::*;
use tables::{C10, C20};

/// Where a port's registers are.
#[derive(Clone, Copy)]
struct At {
    /// PORT_BUF_CTL 1, then 2 and 3.
    ctl: usize,
    /// The message bus towards the PHY, lane by lane; its answers 8 on.
    bus: usize,
    timer: usize,
    clock: usize,
    /// The clock's frequency, for the port.
    khz: usize,
    c10: bool,
}

fn at(ddi: u8) -> At {
    let khz = 0x6_4030 + ddi as usize * 0x100;
    if ddi < 2 {
        let b = 0x6_4000 + ddi as usize * 0x100;
        At { ctl: b + 4, bus: b + 0x40, timer: b + 0xD8, clock: b + 0xE0, khz, c10: true }
    } else {
        let b = 0x16_F200 + (ddi as usize - 3) * 0x200;
        At { ctl: b, bus: b + 0x40, timer: b + 0x58, clock: b + 0x60, khz, c10: false }
    }
}

/// PORT_BUF_CTL1.
pub(super) fn buf_ctl(ddi: u8) -> usize {
    at(ddi).ctl
}

/// An AUX channel's control register.
pub(super) fn aux_ctl(gen: Gen, ch: u8) -> usize {
    match ch {
        // Lunar Lake has all of them in one row, the wired ports' last.
        0 | 1 if gen == Gen::Lnl => 0x16_FA10 + ch as usize * 0x200,
        0 | 1 => AUX_CTL + ch as usize * 0x100,
        _ => 0x16_F210 + (ch as usize - 3) * 0x200,
    }
}
/// Lunar Lake asks for the way to the PHY in DDI_BUF_CTL, where every write
/// has to keep it.
pub(super) fn link_bit(gen: Gen) -> u32 {
    if gen == Gen::Lnl { LINK_ON } else { 0 }
}
pub(super) const AUX_POWER: u32 = 1 << 19;

// PORT_BUF_CTL1; the first two in DDI_BUF_CTL on Lunar Lake.
const LINK_ON: u32 = 1 << 29;
const LINK_IS_ON: u32 = 1 << 28;
const SOC_READY: u32 = 1 << 24;
const DATA_WIDTH: u32 = 3 << 18;
const REVERSED: u32 = 1 << 16;
const TO_TUNNEL: u32 = 1 << 11;
const IDLE: u32 = 1 << 7;
const OWNED: u32 = 1 << 6;
const POWER_ASKED: u32 = 1 << 5;
const POWERED: u32 = 1 << 4;

// The message bus.
const PENDING: u32 = 1 << 31;
const RESET: u32 = 1 << 15;
const ANSWERED: u32 = 1 << 31;
const FAILED: u32 = 1 << 15;
const LATER: u32 = 1 << 27;
const NOW: u32 = 2 << 27;
const READ: u32 = 3 << 27;

/// The PHY's two halves of two lanes, as bits.
const BOTH: u8 = 3;

// The lanes' power states.
const READY: u32 = 2;

// C10's registers.
const VDR_PLL: u16 = 0xC00;
const VDR_CMN: u16 = 0xC20;
const VDR_TX: u16 = 0xC30;
const VDR_CONTROL: u16 = 0xC70;
const ACCESS: u8 = 1 << 2;
const MASTER: u8 = 1 << 1;
const UPDATE: u8 = 1;
// Both PHYs'.
const VDR_WIDTH: u16 = 0xD02;
const VDR_OVERRIDE: u16 = 0xD71;
// C20's.
const VDR_RATE: u16 = 0xD00;
const VDR_HDMI: u16 = 0xD01;

/// Swing, pre-cursor, post-cursor by level: DisplayPort, up to 8.1 Gbit/s.
type Levels = [(u8, u8, u8); 10];
const C10_LEVELS: Levels = [(26, 0, 0), (33, 0, 6), (38, 0, 11), (43, 0, 19), (39, 0, 0), (45, 0, 7), (46, 0, 13), (46, 0, 0), (55, 0, 7), (62, 0, 0)];
const C20_LEVELS: Levels = [(20, 0, 0), (24, 0, 4), (30, 0, 9), (34, 0, 14), (29, 0, 0), (34, 0, 5), (38, 0, 10), (36, 0, 0), (40, 0, 6), (48, 0, 0)];
const C10_HDMI_LEVEL: (u8, u8, u8) = (62, 0, 0);
const C20_HDMI_LEVEL: (u8, u8, u8) = (48, 0, 0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Setting {
    C10(&'static C10),
    C20(C20),
}

/// The PLL for a link rate (`rate` not 0) or a TMDS clock.
pub(crate) fn setting(ddi: u8, rate: u32, khz: u32) -> Option<Setting> {
    let exact = |k: u32| k == rate;
    match (at(ddi).c10, rate) {
        (true, 0) => {
            // Only the settings Intel worked out; a tenth of a percent is
            // well within what a monitor follows.
            let c = tables::C10_HDMI.iter().min_by_key(|c| c.0.abs_diff(khz))?;
            (c.0.abs_diff(khz) as u64 * 1000 <= khz as u64).then_some(Setting::C10(c))
        }
        (true, _) => tables::C10_DP.iter().find(|c| exact(c.0)).map(Setting::C10),
        (false, 0) => tables::C20_HDMI.iter().find(|c| c.khz == khz).copied().or_else(|| hdmi_pll(khz)).map(Setting::C20),
        (false, _) => tables::C20_DP.iter().find(|c| exact(c.khz)).copied().map(Setting::C20),
    }
}

impl Setting {
    pub(crate) fn khz(&self) -> u32 {
        match self {
            Setting::C10(c) => c.0,
            Setting::C20(c) => c.khz,
        }
    }
}

/// C20's PLL for a TMDS clock without a setting of its own.
fn hdmi_pll(khz: u32) -> Option<C20> {
    if !(25_175..=600_000).contains(&khz) {
        return None;
    }
    let bits = khz as u64 * 10_000;
    let div = (9_999_999_999 / bits).ilog2() as u16;
    let vco = (bits << (4_999_999_999 * 256 / bits).ilog2()) >> 8;
    let ratio = (vco << 28) / (38_400_000 >> 4);
    let word = ((vco * 16 + bits / 2) / bits).min(255) as u16;
    let band = match vco {
        0..=3_000_000_000 => 3,
        ..=3_500_000_000 => 2,
        ..=4_000_000_000 => 1,
        _ => 0,
    };
    Some(C20 {
        khz,
        tx: [0xBE88, 0x9800, 0],
        cmn: [0x500, 5, 0, 0],
        pll: [
            div << 13 | (2 * (ratio >> 32)) as u16 & 0xFFF,
            31 << 10 | 1 << 8 | word,
            band << 14 | 20 << 7 | 6,
            2 << 14 | 30 << 7 | 28,
            0,
            0,
            1 << 13 | 1 << 9,
            0xFFFF,
            (ratio >> 16) as u16,
            ratio as u16,
            1,
        ],
    })
}

/// The halves of the PHY that carry the picture: USB may have the other.
fn halves(p: &Port) -> u8 {
    if p.plug.alt && p.plug.lanes <= 2 { 1 } else { BOTH }
}

fn reversed(p: &Port) -> bool {
    p.wiring & 1 << 16 != 0
}

fn each(halves: u8) -> impl Iterator<Item = usize> {
    (0..2).filter(move |l| halves & 1 << l != 0)
}

type Done = Result<(), &'static str>;

impl<I: Io> Display<I> {
    // ------------------------------------------------------------------
    // The message bus

    fn bus_reset(&self, a: At, half: usize) {
        let ctl = a.bus + half * 4;
        self.io.wr(ctl, RESET);
        self.io.wait(ctl, RESET, 0, 1000);
        self.bus_clear(a, half);
    }

    /// Written as ones, the answer's flags go.
    fn bus_clear(&self, a: At, half: usize) {
        self.io.rmw(a.bus + 8 + half * 4, 0, ANSWERED | FAILED);
    }

    /// One message; what comes back with its answer.
    fn bus_try(&self, a: At, half: usize, message: u32) -> Option<u8> {
        let io = &self.io;
        let (ctl, st) = (a.bus + half * 4, a.bus + 8 + half * 4);
        let kind = message & 15 << 27;
        let ok = io.wait(ctl, PENDING, 0, 1000) && {
            io.wr(ctl, PENDING | message);
            (kind == READ || io.wait(ctl, PENDING, 0, 1000)) && (kind == LATER || io.wait(st, ANSWERED, ANSWERED, 1000))
        };
        let got = io.rd(st);
        let ok = ok
            && match kind {
                READ => got >> 27 & 15 == 4,
                NOW => got >> 27 & 15 == 5,
                _ => got & FAILED == 0,
            };
        // It may not take the next message without a reset.
        self.bus_reset(a, half);
        ok.then_some((got >> 16) as u8)
    }

    fn bus(&self, a: At, half: usize, message: u32) -> Result<u8, &'static str> {
        (0..3).find_map(|_| self.bus_try(a, half, message)).ok_or("the PHY does not answer")
    }

    fn phy_read(&self, a: At, half: usize, r: u16) -> Result<u8, &'static str> {
        self.bus(a, half, READ | r as u32)
    }

    fn phy_write(&self, a: At, half: usize, r: u16, v: u8, when: u32) -> Done {
        self.bus(a, half, when | (v as u32) << 16 | r as u32).map(|_| ())
    }

    fn phy_rmw(&self, a: At, on: u8, r: u16, clear: u8, set: u8) -> Done {
        for half in each(on) {
            let old = self.phy_read(a, half, r)?;
            let new = old & !clear | set;
            if new != old {
                self.phy_write(a, half, r, new, NOW)?;
            }
        }
        Ok(())
    }

    /// C20 keeps its settings in a memory of its own.
    fn sram(&self, a: At, r: u16, v: u16) -> Done {
        self.phy_write(a, 0, 0xC03, (r >> 8) as u8, LATER)?;
        self.phy_write(a, 0, 0xC02, r as u8, LATER)?;
        self.phy_write(a, 0, 0xC05, (v >> 8) as u8, LATER)?;
        self.phy_write(a, 0, 0xC04, v as u8, NOW)
    }

    // ------------------------------------------------------------------
    // Clock and lanes

    /// Moves the lanes to a power state.
    fn lanes_to(&self, a: At, state: u32) -> bool {
        let io = &self.io;
        io.rmw(a.ctl + 4, 0xFF << 16, state << 20 | state << 16);
        for half in 0..2 {
            if !io.wait(a.bus + half * 4, PENDING, 0, 1000) {
                self.bus_reset(a, half);
            }
        }
        io.rmw(a.ctl + 4, 0, 3 << 24);
        io.wait(a.ctl + 4, 3 << 24, 0, 200)
    }

    /// The PHY out of reset, its PLL at the link rate or, with `rate` 0, at
    /// a TMDS clock: all that comes before the transcoder.
    pub(super) fn cx0_start(&self, p: &Port, rate: u32, khz: u32, lanes: u32) -> Done {
        let io = &self.io;
        let a = at(p.ddi);
        let want = setting(p.ddi, rate, khz).ok_or("no PLL setting")?;
        let on = halves(p);
        let back = reversed(p);
        for half in 0..2 {
            io.rmw(a.timer + half * 4, 0xFF_FFFF, 0xA000);
        }
        io.rmw(a.ctl, TO_TUNNEL | REVERSED, (back as u32) << 16);
        // The PLL's own clock, for the port too.
        io.rmw(a.clock, 1 << 8 | 15 << 12 | 3, (back as u32) << 8 | 1 << 10 | 8 << 12);
        // Out of reset. In these registers the first half is the higher bit.
        if !io.wait(a.ctl, SOC_READY, SOC_READY, 200) {
            return Err("its PHY is held in reset");
        }
        let (reset, inside) = if on == BOTH { (3 << 30, 3 << 28) } else { (1 << 31, 1 << 29) };
        io.rmw(a.ctl + 4, 0, reset);
        if !io.wait(a.ctl + 4, inside, inside, 200) {
            return Err("its PHY does not reset");
        }
        let clock_of = if back { 1 } else { 0 };
        let (asked, given) = (|h: u32| 1 << (29 - 4 * h), |h: u32| 1 << (28 - 4 * h));
        io.rmw(a.clock, asked(0) | asked(1), asked(clock_of));
        if !io.wait(a.clock, given(clock_of), given(clock_of), 100) {
            return Err("its PHY has no reference clock");
        }
        self.lanes_to(a, READY);
        // What "ready" and "on" are.
        io.rmw(a.ctl + 4, 15 << 4, READY << 4);
        io.rmw(a.ctl + 8, 15, 0);
        io.rmw(a.ctl + 4, reset, 0);
        if !io.wait(a.ctl + 4, inside, 0, 15_000) {
            return Err("its PHY does not leave the reset");
        }
        if !self.lanes_to(a, READY) {
            return Err("its lanes do not wake");
        }
        match want {
            Setting::C10(c) => self.c10_pll(a, c)?,
            Setting::C20(c) => self.c20_pll(a, &c, rate, lanes, p.tc.is_some() && !p.plug.alt)?,
        }
        // The transmitters that stay off.
        let off: u8 = match (lanes, back) {
            (1, false) if p.plug.alt => 0b1101,
            (1, true) if p.plug.alt => 0b0101,
            (_, true) => 0xF >> lanes,
            _ => 0xF << lanes & 0xF,
        };
        if a.c10 {
            self.phy_rmw(a, on, VDR_CONTROL, 0, ACCESS)?;
        }
        for i in 0..4u16 {
            let half = 1 << (i / 2);
            if on & half != 0 {
                self.phy_rmw(a, half, 0x402 + i % 2 * 0x200, 1 << 6, (off >> i & 1) << 6)?;
            }
        }
        if a.c10 {
            self.phy_rmw(a, on, VDR_CONTROL, 0, UPDATE)?;
        }
        io.wr(a.khz, want.khz());
        let (asked, given) = (|h: u32| 1 << (31 - 4 * h), |h: u32| 1 << (30 - 4 * h));
        io.rmw(a.clock, asked(0) | asked(1), asked(clock_of));
        if io.wait(a.clock, given(0) | given(1), given(clock_of), 3200) {
            Ok(())
        } else {
            Err("the PLL did not lock")
        }
    }

    fn c10_pll(&self, a: At, &(_, cmn, pll): &C10) -> Done {
        self.phy_rmw(a, BOTH, VDR_CONTROL, 0, ACCESS)?;
        for (i, &v) in pll.iter().enumerate() {
            // No spread spectrum.
            let v = if (4..=8).contains(&i) { 0 } else { v };
            self.phy_write(a, 0, VDR_PLL + i as u16, v, if i % 4 == 0 { NOW } else { LATER })?;
        }
        self.phy_write(a, 0, VDR_CMN, cmn, NOW)?;
        self.phy_write(a, 0, VDR_TX, 0x10, NOW)?;
        self.phy_rmw(a, BOTH, VDR_WIDTH, 3, 0)?;
        self.phy_rmw(a, 1, VDR_CONTROL, 0, MASTER | UPDATE)
    }

    fn c20_pll(&self, a: At, c: &C20, rate: u32, lanes: u32, wired: bool) -> Done {
        // Two sets of settings: the one not in use is written, then chosen.
        let second = self.phy_read(a, 0, VDR_RATE)? & 1 == 0;
        if wired {
            // HDMI and DisplayPort may take turns here: it calibrates again.
            for i in 0..4 {
                self.sram(a, 0x303D + i, 0)?;
            }
            self.io.us(4000);
        }
        let (tx, cmn, pll) = if second { (0xCF2A, 0xCDA5, 0xCB4E) } else { (0xCF2E, 0xCDAA, 0xCB5A) };
        for (top, words) in [(tx, &c.tx[..]), (cmn, &c.cmn[..]), (pll, &c.pll[..])] {
            for (i, &w) in words.iter().enumerate() {
                self.sram(a, top - i as u16, w)?;
            }
        }
        let on = if lanes > 2 { BOTH } else { 1 };
        self.phy_rmw(a, on, VDR_WIDTH, 3, 0)?;
        if rate != 0 {
            let code = match rate {
                162_000 => 0,
                270_000 => 1,
                540_000 => 2,
                _ => 3,
            };
            self.phy_rmw(a, on, VDR_RATE, 1 << 7 | 15 << 1, 1 << 6 | code << 1)?;
        } else {
            self.phy_rmw(a, on, VDR_RATE, 1 << 7 | 15 << 1, 0)?;
            for half in 0..2 {
                self.phy_write(a, half, VDR_HDMI, 0, NOW)?;
            }
        }
        self.phy_rmw(a, on, VDR_RATE, 1, second as u8)
    }

    /// Stops the clock and lets the lanes sleep.
    pub(super) fn cx0_stop(&self, ddi: u8) {
        let io = &self.io;
        let a = at(ddi);
        self.lanes_to(a, if a.c10 { 9 } else { 12 });
        // The PLL's requests and the reference clock's, for both halves.
        io.rmw(a.clock, 0xAA << 24, 0);
        io.wr(a.khz, 0);
        io.wait(a.clock, 0x55 << 24, 0, 100);
        io.rmw(a.clock, 15 << 12, 0);
        io.rmw(a.clock, 1 << 10, 0);
    }

    /// The link between the display engine and the PHY's part of the chip.
    pub(super) fn cx0_link(&self, gen: Gen, ddi: u8, on: bool) -> Done {
        let r = if gen == Gen::Lnl { ddi_reg(ddi, DDI_BUF_CTL) } else { at(ddi).ctl };
        self.io.rmw(r, LINK_ON, if on { LINK_ON } else { 0 });
        if self.io.wait(r, LINK_IS_ON, if on { LINK_IS_ON } else { 0 }, 200) {
            Ok(())
        } else {
            Err("the way to its PHY does not open")
        }
    }

    /// The last step before the port starts: how wide it is.
    pub(super) fn cx0_width(&self, p: &Port, lanes: u32) {
        let width = [0, 0, 1, 1, 3][lanes as usize % 5];
        self.io.rmw(at(p.ddi).ctl, 7 << 1 | DATA_WIDTH | REVERSED, width << 1 | (reversed(p) as u32) << 16);
    }

    pub(super) fn cx0_idle(&self, ddi: u8, idle: bool) -> bool {
        self.io.wait(at(ddi).ctl, IDLE, if idle { IDLE } else { 0 }, 1000)
    }

    /// Voltages, lane by lane: `levels` counts as DisplayPort does. `rate`
    /// 0: HDMI.
    pub(super) fn cx0_drive(&self, p: &Port, rate: u32, lanes: u32, levels: [usize; 4]) -> Done {
        let a = at(p.ddi);
        let on = halves(p);
        if a.c10 {
            let (boost, load) = match rate {
                0 => (5, 6),
                540_000.. => (5, 5),
                _ => (4, 2),
            };
            self.phy_rmw(a, on, VDR_CONTROL, 0, ACCESS)?;
            self.phy_rmw(a, on, VDR_CMN + 3, 7 << 5, boost << 5)?;
            self.phy_rmw(a, on, VDR_TX + 1, 7 << 5, load << 5)?;
        }
        for ln in 0..lanes as u16 {
            let half = 1 << (ln / 2);
            if on & half == 0 {
                continue;
            }
            let (swing, before, after) = match (a.c10, rate) {
                (true, 0) => C10_HDMI_LEVEL,
                (false, 0) => C20_HDMI_LEVEL,
                (true, _) => C10_LEVELS[levels[ln as usize]],
                (false, _) => C20_LEVELS[levels[ln as usize]],
            };
            let r = 0xD80 + ((ln / 2) ^ (ln % 2)) * 0x10;
            for (i, v) in [before, swing, after].into_iter().enumerate() {
                self.phy_rmw(a, half, r + i as u16, 0x3F, v)?;
            }
        }
        self.phy_rmw(a, on, VDR_OVERRIDE, 0, 1 | 1 << 2)?;
        if a.c10 {
            self.phy_rmw(a, on, VDR_CONTROL, 0, UPDATE)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // The Type-C block

    /// Takes a Type-C PHY for the display; it needs the block's power.
    pub(super) fn cx0_take(&self, ddi: u8, ready: impl Fn() -> bool) -> bool {
        let r = at(ddi).ctl;
        self.io.rmw(r, 0, POWER_ASKED);
        if ready() && self.io.wait(r, POWERED, POWERED, 5000) {
            self.io.rmw(r, 0, OWNED);
            return true;
        }
        self.io.rmw(r, POWER_ASKED, 0);
        false
    }

    pub(super) fn cx0_give(&self, ddi: u8) {
        let r = at(ddi).ctl;
        self.io.rmw(r, OWNED, 0);
        self.io.rmw(r, POWER_ASKED, 0);
        self.io.wait(r, POWERED, 0, 5000);
    }
}
