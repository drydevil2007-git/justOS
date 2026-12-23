//! The pixel clock generators ("VPLL"), one a head. From nouveau's
//! `nvkm/subdev/clk/pllgt215.c` and `nvkm/subdev/devinit` (MIT licensed).

use crate::regs::{Chip, Regs};
use crate::vbios::PllLimits;

/// The dividers: clock = reference * (n + (frac + 4096) / 8192) / (m * p).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dividers {
    pub m: u32,
    pub n: u32,
    pub frac: u16,
    pub p: u32,
}

pub fn dividers(l: &PllLimits, khz: u32) -> Option<Dividers> {
    if khz == 0 {
        return None;
    }
    let p = (l.vco.1 / khz).clamp(l.p.0, l.p.1);
    let high = ((l.reference + l.input.0) / l.input.0).min(l.m.1);
    let low = ((l.reference + l.input.1) / l.input.1).max(l.m.0).min(high);
    for m in low..=high {
        let want = khz as u64 * p as u64 * m as u64;
        let reference = l.reference as u64;
        let mut n = want / reference;
        if want % reference < reference / 2 {
            n = n.checked_sub(1)?;
        }
        if n < l.n.0 as u64 {
            continue;
        }
        if n > l.n.1 as u64 {
            break;
        }
        let rest = want - n * reference;
        let frac = ((rest << 13) + reference / 2) / reference;
        return Some(Dividers { m, n: n as u32, frac: (frac as i64 - 4096) as u16, p });
    }
    None
}

/// Programs head `head`'s generator.
pub fn set<R: Regs>(r: &R, chip: Chip, l: &PllLimits, head: u8, khz: u32) -> bool {
    let Some(d) = dividers(l, khz) else { return false };
    let h = head as u32 * 0x40;
    let frac = (d.frac as u32) << 16;
    let pnm = d.p << 16 | d.n << 8 | d.m;
    if chip.ampere() {
        r.wr(0xef00 + h, 0x0208_0004);
        r.wr(0xef18 + h, d.n << 16 | d.frac as u32);
        r.wr(0xef04 + h, d.p << 16 | d.m);
        r.wr(0xe9c0 + head as u32 * 4, 1);
    } else if chip.turing() {
        r.wr(0xef10 + h, frac);
        r.wr(0xef04 + h, pnm);
        r.wr(0xef0c + h, 0x900);
        r.wr(0xef00 + h, 0x0200_0014);
    } else if chip.volta() {
        r.wr(0xef10 + h, frac);
        r.wr(0xef04 + h, pnm);
    } else {
        if l.reg == 0 {
            return false;
        }
        r.mask(l.reg + 0xc, 0, 0x100);
        r.wr(l.reg + 4, pnm);
        r.wr(l.reg + 0x10, frac);
    }
    true
}
