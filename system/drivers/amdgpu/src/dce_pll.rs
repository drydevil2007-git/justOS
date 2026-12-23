//! The pixel clocks before Polaris (DCE 6, 8, 10 and 11.0): the PHYs have no PLLs
//! of their own there. Three (two on the smaller APUs) are shared among the outputs, and
//! the driver works out their dividers, which the video BIOS programs. As in
//! Linux's `dce_clock_source.c` (MIT licensed). Never run on a real card.

use crate::atom::Card;
use crate::dcn::Dcn;
use crate::monitor::Timing;
use alloc::format;
use alloc::string::String;

/// The video BIOS's programs.
const SET_PIXEL_CLOCK: u8 = 12;
const ADJUST_PLL: u8 = 17;
const SPREAD_SPECTRUM: u8 = 65;

/// The video BIOS's names for the PLLs.
const PLL0: u8 = 2;
const PLL1: u8 = 0;
const PLL2: u8 = 1;
/// The transmitter's clock from outside, and no PLL at all.
const EXTERNAL: u8 = 3;
const NO_PLL: u32 = 0xff;

/// A PLL in use, with what comes out of it.
pub(crate) struct Pll {
    pub(crate) output: usize,
    pub(crate) id: u8,
    pub(crate) khz: u32,
    pub(crate) dp: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Dividers {
    pub reference: u32,
    pub feedback: u32,
    /// Millionths.
    pub fraction: u32,
    pub post: u32,
}

/// The dividers that make `khz` of `ref_khz`. `input` and `vco` are the
/// PLL's limits; `reference` and `post` are given when not 0.
pub(crate) fn dividers(khz: u32, ref_khz: u32, input: (u32, u32), vco: (u32, u32), reference: u32, post: u32) -> Option<Dividers> {
    if khz == 0 || ref_khz == 0 {
        return None;
    }
    let post = if post != 0 {
        post
    } else {
        let most = (vco.1 / khz).min(0x7f);
        (most >= vco.0.div_ceil(khz).max(1)).then_some(most)?
    };
    let reference = if reference != 0 {
        reference
    } else {
        let least = ref_khz.checked_div(input.1).unwrap_or(1).max(1);
        (least <= ref_khz.checked_div(input.0).unwrap_or(0x3ff).min(0x3ff)).then_some(least)?
    };
    let all = (khz as u64 * reference as u64 * post as u64 * 1_000_000 + ref_khz as u64 / 2) / ref_khz as u64;
    let feedback = all / 1_000_000;
    (1..=0xfff).contains(&feedback).then_some(Dividers { reference, feedback: feedback as u32, fraction: (all % 1_000_000) as u32, post })
}

impl<C: Card> Dcn<C> {
    pub(crate) fn shared_plls(&self) -> bool {
        matches!(self.v.name, "DCE 6.0" | "DCE 8.0" | "DCE 10.0" | "DCE 11.0")
    }

    /// Whether DisplayPort's clock comes from outside, so it needs no PLL.
    pub(crate) fn dp_external(&self) -> bool {
        // The APUs have it always.
        self.v.name == "DCE 11.0" || matches!(self.atom.table(4), Some((at, 2, 2)) if self.atom.u16(at + 86).unwrap_or(0) != 0)
    }

    /// The clock an output's transmitter runs on.
    pub(crate) fn phy_clock(&self, o: usize, dp: bool) -> u8 {
        if dp && self.dp_external() {
            return EXTERNAL;
        }
        self.plls.iter().find(|l| l.output == o).map_or(PLL1, |l| l.id)
    }

    /// Before a link at another rate is tried.
    pub(crate) fn link_clock(&mut self, o: usize, p: usize, t: &Timing, rate: u32) -> Result<(), String> {
        if self.dp_external() || self.plls.iter().any(|l| l.output == o && l.dp && l.khz == rate) {
            return Ok(());
        }
        self.pll_clock(o, p, t, Some(rate))
    }

    /// The clock of pipe `p` for output `o`; `link` is DisplayPort's rate.
    pub(crate) fn pll_clock(&mut self, o: usize, p: usize, t: &Timing, link: Option<u32>) -> Result<(), String> {
        let dp = link.is_some();
        let khz = link.unwrap_or(t.clock_khz);
        let encoder = self.outs[o].encoder as u32;
        let mode = self.outs[o].mode();
        let mut a = [t.clock_khz / 10 | (p as u32) << 24, 0, NO_PLL | encoder << 8 | mode << 16, 0, 0];
        let lit = &self.lit;
        self.plls.retain(|l| l.output != o && lit.iter().any(|x| x.output == l.output));
        if !(dp && self.dp_external()) {
            let all: &[u8] = match (self.v.name, dp) {
                ("DCE 11.0", _) => &[PLL0, PLL1],
                // PLL0 is DisplayPort's, or else the display clock's.
                ("DCE 6.0", true) => &[PLL0],
                ("DCE 6.0", _) => &[PLL1, PLL2],
                // Kabini and Mullins.
                ("DCE 8.0", _) if self.pipes.iter().all(|&p| p < 2) => &[PLL1, PLL2],
                (_, true) => &[PLL0, PLL1, PLL2],
                _ => &[PLL1, PLL2, PLL0],
            };
            let same = self.plls.iter().find(|l| l.khz == khz && l.dp == dp).map(|l| l.id);
            let free = all.iter().copied().find(|id| self.plls.iter().all(|l| l.id != *id));
            let id = same.or(free).ok_or("all the PLLs are taken by other monitors")?;
            let (at, 2, 2) = self.atom.table(4).ok_or("the video BIOS has no firmware table")? else {
                return Err(String::from("the video BIOS's firmware table is of an unknown version"));
            };
            let word = |n: usize| self.atom.u16(at + n).unwrap_or(0) as u32 * 10;
            let long = |n: usize| self.atom.u32(at + n).unwrap_or(0).saturating_mul(10);
            // HDMI's PLL takes the crystal whole or halved.
            let input = if mode == 3 { (self.ref_khz / 2, self.ref_khz) } else { (word(74), word(76)) };
            let vco = (long(56), long(32));
            // What the PLL must give for this: the video BIOS knows.
            let mut b = [khz / 10 | encoder << 16 | mode << 24, 0, 0, 0];
            match self.atom.command(ADJUST_PLL) {
                Some((_, 3)) => self.atom.run(&mut self.c, ADJUST_PLL, &mut b).map_err(|e| format!("the video BIOS's PLL table: {e:?}"))?,
                other => return Err(format!("the video BIOS's PLL table is of an unknown version: {other:?}")),
            }
            let adjusted = (khz as u64 * b[0] as u64 / (khz as u64 / 10)) as u32;
            let d = dividers(adjusted, self.ref_khz, input, vco, b[1] & 0xff, b[1] >> 8 & 0xff).ok_or_else(|| format!("no PLL makes {adjusted} kHz"))?;
            if !dp {
                // DisplayPort's spread is the video BIOS's business.
                match self.atom.command(SPREAD_SPECTRUM) {
                    Some((_, 3)) => {
                        if let Err(e) = self.atom.run(&mut self.c, SPREAD_SPECTRUM, &mut [(id as u32) << 18, 0, 0, 0]) {
                            self.note(format!("the video BIOS's spread spectrum table: {e:?}"));
                        }
                    }
                    other => self.note(format!("the video BIOS's spread spectrum table is of an unknown version: {other:?}")),
                }
            }
            a[1] = d.feedback | d.post << 16 | d.reference << 24;
            a[2] = id as u32 | encoder << 8 | mode << 16;
            a[3] = d.fraction;
            self.plls.push(Pll { output: o, id, khz, dp });
        }
        if matches!(self.atom.command(SET_PIXEL_CLOCK), Some((_, 5))) {
            // The same, but for where the clock and the pipe are.
            a[0] = p as u32 | (t.clock_khz / 10) << 16;
        }
        self.atom.run(&mut self.c, SET_PIXEL_CLOCK, &mut a).map_err(|e| format!("the video BIOS's clock table: {e:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pll_dividers() {
        // 27 MHz times 110 is 2970 MHz, a twentieth of it 148.5.
        let d = dividers(148_500, 27_000, (13_500, 27_000), (1_500_000, 2_970_000), 0, 0);
        assert_eq!(d, Some(Dividers { reference: 1, feedback: 110, fraction: 0, post: 20 }));
        let d = dividers(154_000, 27_000, (13_500, 27_000), (1_500_000, 3_000_000), 0, 0).unwrap();
        let made = 27_000 * (d.feedback as u64 * 1_000_000 + d.fraction as u64) / 1_000_000 / (d.reference * d.post) as u64;
        assert!((153_999..=154_001).contains(&made), "{d:?}");
        // As the video BIOS says.
        assert_eq!(dividers(270_000, 100_000, (0, 0), (0, 0), 2, 4).map(|d| (d.reference, d.feedback, d.fraction, d.post)), Some((2, 21, 600_000, 4)));
        assert_eq!(dividers(4_000_000, 27_000, (13_500, 27_000), (1_500_000, 3_000_000), 0, 0), None);
        assert_eq!(dividers(0, 27_000, (0, 0), (0, 0), 0, 0), None);
    }
}
