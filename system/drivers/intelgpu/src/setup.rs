//! What the render engine needs set besides its ring: the tables of cache
//! settings programs choose from by index (MOCS), the settings Intel asks
//! for because of the chips' errata ("workarounds"), and the few registers
//! programs' batches may write themselves.
//!
//! After Linux's i915 (intel_mocs.c, intel_workarounds.c,
//! intel_clock_gating.c, MIT licensed), for the released steppings only.

use alloc::vec::Vec;

use crate::{masked_disable, masked_enable, Family, Platform};

/// A change to a register: `value = value & !clear | set`. A register
/// whose upper half says which bits change, or one written whole, clears
/// everything, and need not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub reg: u32,
    pub clear: u32,
    pub set: u32,
}

impl Change {
    pub fn needs_read(&self) -> bool {
        self.clear != u32::MAX
    }

    pub fn apply(&self, old: u32) -> u32 {
        old & !self.clear | self.set
    }

    /// Whether the register's upper half says which bits change.
    pub fn masked(&self) -> bool {
        self.clear == u32::MAX && self.set >> 16 != 0 && self.set & 0xFFFF & !(self.set >> 16) == 0
    }
}

const fn whole(reg: u32, set: u32) -> Change {
    Change { reg, clear: u32::MAX, set }
}
const fn on(reg: u32, bits: u32) -> Change {
    whole(reg, masked_enable(bits))
}
const fn off(reg: u32, bits: u32) -> Change {
    whole(reg, masked_disable(bits))
}
/// A field of a masked register.
const fn field(reg: u32, mask: u32, value: u32) -> Change {
    whole(reg, mask << 16 | value)
}
const fn or(reg: u32, bits: u32) -> Change {
    Change { reg, clear: 0, set: bits }
}
const fn change(reg: u32, clear: u32, set: u32) -> Change {
    Change { reg, clear, set }
}

const ROW_CHICKEN: u32 = 0xE4F0;
const ROW_CHICKEN2: u32 = 0xE4F4;
const ROW_CHICKEN4: u32 = 0xE48C;
const HALF_SLICE_CHICKEN1: u32 = 0xE100;
const HALF_SLICE_CHICKEN2: u32 = 0xE180;
const HALF_SLICE_CHICKEN3: u32 = 0xE184;
const HALF_SLICE_CHICKEN5: u32 = 0xE188;
const HALF_SLICE_CHICKEN7: u32 = 0xE194;
const SAMPLER_MODE: u32 = 0xE18C;
const CACHE_MODE_0: u32 = 0x7000;
const CACHE_MODE_1: u32 = 0x7004;
const GT_MODE: u32 = 0x7008;
const COMMON_SLICE_CHICKEN1: u32 = 0x7010;
const COMMON_SLICE_CHICKEN2: u32 = 0x7014;
const HIZ_CHICKEN: u32 = 0x7018;
/// HDC_CHICKEN0; COMMON_SLICE_CHICKEN4 on Gen12.
const HDC_CHICKEN0: u32 = 0x7300;
/// HDC_CHICKEN1; COMMON_SLICE_CHICKEN3 from Gen11 on.
const HDC_CHICKEN1: u32 = 0x7304;
const ECO_CHICKEN1: u32 = 0x731C;
const CS_CHICKEN1: u32 = 0x2580;
const CTX_PREEMPT: u32 = 0x2248;
const FF_THREAD_MODE: u32 = 0x20A0;
const CSFE_CHICKEN1: u32 = 0x20D4;
const FF_SLICE_CS_CHICKEN1: u32 = 0x20E0;
const CS_DEBUG_MODE1: u32 = 0x20EC;
const PSMI_CTL: u32 = 0x2050;
const GAM_ECOCHK: u32 = 0x4090;
const GAMT_ECO: u32 = 0x4AB0;
const GAMT_CHKN: u32 = 0x4AB8;
const UCGCTL4: u32 = 0x940C;
const DFR_RATIO: u32 = 0x9550;
const MISCCPCTL: u32 = 0x9424;
const GARBCNTL: u32 = 0xB004;
const L3SQCREG1: u32 = 0xB100;
const L3SQCREG4: u32 = 0xB118;
const SCRATCH1: u32 = 0xB11C;
const MCR_SELECTOR: u32 = 0x0FDC;
const MCR_SELECTOR_127: u32 = 0x0FD4;
const XEHP_HDC_CHICKEN0: u32 = 0xE5F0;
const MI_MODE: u32 = 0x209C;
const PS_INVOCATION_COUNT: u32 = 0x2348;

fn atom(p: &Platform) -> bool {
    matches!(p.family, Family::Broxton | Family::GeminiLake)
}

/// The settings every context keeps its own copy of: a new context loads
/// them from its ring before its first batch.
pub fn context_changes(p: &Platform) -> Vec<Change> {
    let mut v = Vec::new();
    match p.graphics {
        8 => {
            // INSTPM: force ordering. MI_MODE: no async flip shortcut.
            v.push(on(0x20C0, 1 << 7));
            v.push(on(0x209C, 1 << 14));
            v.push(on(ROW_CHICKEN, 1 << 8 | 1 << 5));
            v.push(on(HDC_CHICKEN0, 1 << 11 | 1 << 5 | 1 << 4));
            v.push(off(CACHE_MODE_0, 1 << 2));
            v.push(on(CACHE_MODE_1, 1 << 6));
            v.push(field(GT_MODE, 1 << 9 | 1 << 7, 1 << 9));
            v.push(on(ROW_CHICKEN2, 1 << 0));
            v.push(on(HALF_SLICE_CHICKEN3, 1 << 1));
        }
        9 => {
            if !atom(p) {
                v.push(on(COMMON_SLICE_CHICKEN2, 1 << 13));
                v.push(on(HALF_SLICE_CHICKEN7, 1 << 8));
                v.push(on(HALF_SLICE_CHICKEN3, 1 << 1));
            }
            v.push(on(ROW_CHICKEN, 1 << 15 | 1 << 8));
            v.push(on(HALF_SLICE_CHICKEN7, 1 << 4 | 1 << 2));
            v.push(on(CACHE_MODE_1, 1 << 6 | 1 << 1));
            v.push(off(HALF_SLICE_CHICKEN5, 1 << 3));
            v.push(on(HDC_CHICKEN0, 1 << 15 | 1 << 5 | 1 << 4));
            v.push(on(HALF_SLICE_CHICKEN2, 1 << 13));
            // Batches are interrupted between commands only, unless the
            // program says otherwise.
            v.push(off(CS_CHICKEN1, 1 << 0));
            v.push(field(CS_CHICKEN1, 3 << 1, 1 << 2));
            match p.family {
                Family::Broxton => {
                    v.push(on(ROW_CHICKEN, 1 << 5));
                    v.push(on(COMMON_SLICE_CHICKEN2, 1 << 8));
                }
                Family::GeminiLake => v.push(on(COMMON_SLICE_CHICKEN2, 1 << 8)),
                Family::KabyLake | Family::CoffeeLake | Family::CometLake => {
                    v.push(on(COMMON_SLICE_CHICKEN2, 1 << 8));
                    v.push(on(HALF_SLICE_CHICKEN1, 1 << 4));
                }
                _ => {}
            }
            if atom(p) {
                v.push(on(0x5588, 1 << 9));
            }
        }
        11 => {
            v.push(whole(0x7034, 1 << 9));
            v.push(on(0xE5F4, 1 << 4));
            v.push(on(0xE420, 1 << 4));
            v.push(field(CS_CHICKEN1, 3 << 1, 1 << 1));
            v.push(on(SAMPLER_MODE, 1 << 5));
            v.push(whole(0x7020, !1));
            v.push(whole(0x7024, u32::MAX));
            v.push(on(ROW_CHICKEN4, 1 << 7));
            if p.family == Family::ElkhartLake {
                v.push(on(CACHE_MODE_0, 1 << 15));
            }
        }
        12 => {
            v.push(on(HDC_CHICKEN1, 1 << 9));
            v.push(field(CS_CHICKEN1, 3 << 1, 1 << 1));
            v.push(whole(0x6604, 224 << 24 | 4 << 16));
            v.push(on(HIZ_CHICKEN, 1 << 13));
            v.push(on(HDC_CHICKEN0, 1 << 6));
            v.push(or(0x5584, 1 << 5));
        }
        127 => {
            // No nested batches; then the errata's.
            v.push(off(MI_MODE, 1 << 12));
            v.push(on(0x6208, 1 << 5));
            v.push(change(0xB158, 0x3FF, 0x7F));
            v.push(change(0x6604, 0xFF << 16, 4 << 16));
            v.push(on(CACHE_MODE_1, 1 << 11));
            v.push(on(0x7044, 1 << 5));
        }
        _ => {}
    }
    v
}

/// The settings of the whole graphics and of the render engine, lost when
/// the engine is reset. `first` is the lowest slice and subslice that
/// exist: reads of the per-slice registers go there.
pub fn engine_changes(p: &Platform, first: (u32, u32)) -> Vec<Change> {
    let mut v = Vec::new();
    let (slice, subslice) = first;
    if p.graphics == 127 {
        let (reg, value) = steer_127((slice, subslice));
        v.push(whole(reg, value));
    } else if p.graphics >= 11 {
        v.push(change(MCR_SELECTOR, 0xF << 27 | 7 << 24, (slice & 0xF) << 27 | (subslice & 7) << 24));
    } else {
        v.push(change(MCR_SELECTOR, 3 << 26 | 3 << 24, (slice & 3) << 26 | (subslice & 3) << 24));
    }
    if (9..=12).contains(&p.graphics) || p.graphics == 127 {
        // Each context chooses how finely it may be interrupted.
        v.push(on(FF_SLICE_CS_CHICKEN1, 1 << 14));
    }
    match p.graphics {
        8 => {
            v.push(or(GAM_ECOCHK, 1 << 6));
            v.push(change(FF_THREAD_MODE, 1 << 19 | 1 << 15, 0));
            v.push(on(PSMI_CTL, 1 << 12));
            v.push(or(0x9430, 1 << 14));
            // The L3 queue's credits, with a clock gate held off meanwhile.
            v.push(change(MISCCPCTL, 1, 0));
            v.push(change(L3SQCREG1, 0x1F << 19 | 0x1F << 14, 15 << 19 | 1 << 14));
            v.push(or(MISCCPCTL, 1));
            v.push(or(0x9400, 1 << 16));
        }
        9 => {
            if !matches!(p.family, Family::CoffeeLake | Family::CometLake) {
                v.push(or(GAM_ECOCHK, 1 << 8));
            }
            v.push(or(GAM_ECOCHK, 1 << 25));
            if !atom(p) {
                v.push(or(0x4DDC, 1 << 31 | 1 << 27));
                v.push(or(UCGCTL4, 1 << 14));
                v.push(or(GAMT_ECO, 1 << 18));
                v.push(or(GARBCNTL, 1 << 7));
            }
            if p.family == Family::Skylake {
                v.push(change(MISCCPCTL, 1, 0));
            }
            if p.family == Family::Broxton {
                v.push(on(0x20E4, 1 << 10));
            }
            v.push(on(CSFE_CHICKEN1, 1 << 2));
            v.push(change(SCRATCH1, 1 << 8, 1 << 2));
            if atom(p) {
                v.push(change(L3SQCREG1, 0x1F << 19 | 0x1F << 14, 31 << 19 | 1 << 14));
            }
            v.push(change(0xB008, 1, 0));
            v.push(change(L3SQCREG4, 1 << 22, 1 << 21));
        }
        11 => {
            v.push(change(0x4B80, 3 << 12 | 0xF, 1 << 12 | 1));
            v.push(or(0xB43C, 1 << 9 | 1 << 7));
            v.push(or(0x4080, 1 << 7));
            v.push(or(GAMT_CHKN, 1 << 31));
            v.push(or(0x9434, 1 << 8 | 1 << 3));
            v.push(or(0x94E4, 1 << 5));
            v.push(or(0x9524, 1 << 16));
            if p.family == Family::IceLake {
                v.push(or(0x94D4, 1 << 17 | 1 << 16));
            }
            v.push(change(DFR_RATIO, 1 << 9, 0));
            v.push(on(0x2090, 1 << 5));
            v.push(change(GARBCNTL, 0x7F, 0x3F << 22 | 1));
            v.push(change(0xB404, 0x7F << 5, 1 << 5));
            v.push(or(L3SQCREG4, 1 << 6));
            v.push(or(0xB000, 1 << 30));
            v.push(change(0xB140, 1 << 19, 0));
            v.push(on(CSFE_CHICKEN1, 1 << 7));
            v.push(or(FF_THREAD_MODE, 1 << 19));
            v.push(on(CS_DEBUG_MODE1, 1 << 1));
        }
        12 => {
            v.push(or(DFR_RATIO, 1 << 9));
            v.push(change(MISCCPCTL, 1 << 1, 0));
            // The Alder Lake-N is not in these lists.
            if p.family != Family::AlderLakeN {
                v.push(on(CS_DEBUG_MODE1, 1 << 1));
                v.push(on(ROW_CHICKEN2, 1 << 14 | 1 << 8));
                v.push(or(FF_THREAD_MODE, 1 << 19));
                v.push(on(SAMPLER_MODE, 1 << 15));
                v.push(on(ROW_CHICKEN4, 1 << 9));
                if !matches!(p.family, Family::AlderLakeS | Family::RaptorLakeS) {
                    v.push(on(PSMI_CTL, 1 << 12 | 1 << 7));
                }
            }
        }
        127 => {
            v.push(or(0xCF2C, 1 << 3));
            v.push(or(0xCF30, 1 << 3));
            v.push(or(0x8718, 1 << 23));
            v.push(or(0xB188, 1 << 3));
            v.push(or(0x8724, 1 << 30));
            // The command streamer's own accesses uncached: index 9.
            v.push(field(0x20C4, 0x3FFF, (UNCACHED_127 << 1) << 7 | UNCACHED_127 << 1));
            v.push(on(XEHP_HDC_CHICKEN0, 1 << 3));
            v.push(change(0xE530, 3 << 5, 2 << 5));
            v.push(on(0xE49C, 1 << 9));
            v.push(on(SAMPLER_MODE, 1 << 0));
        }
        _ => {}
    }
    v
}

/// Slots for registers programs may use although they are privileged.
pub const NONPRIV_SLOTS: usize = 12;
/// The first slot, from the engine's base.
pub const FORCE_TO_NONPRIV: usize = 0x4D0;
const READ_ONLY: u32 = 1 << 28;
const RANGE_4: u32 = 1;

/// The registers programs' batches may use besides those the chip already
/// lets them: Mesa writes some of them. Unused slots point to a register
/// that does nothing.
pub fn program_registers(p: &Platform) -> [u32; NONPRIV_SLOTS] {
    let list: &[u32] = match (p.graphics, p.family) {
        (9, Family::Skylake | Family::KabyLake) => &[CTX_PREEMPT, CS_CHICKEN1, HDC_CHICKEN1, COMMON_SLICE_CHICKEN2, L3SQCREG4],
        (9, Family::GeminiLake) => &[CTX_PREEMPT, CS_CHICKEN1, HDC_CHICKEN1, COMMON_SLICE_CHICKEN2, ECO_CHICKEN1],
        (9, Family::CoffeeLake | Family::CometLake) => {
            &[CTX_PREEMPT, CS_CHICKEN1, HDC_CHICKEN1, COMMON_SLICE_CHICKEN2, PS_INVOCATION_COUNT | READ_ONLY | RANGE_4]
        }
        (9, _) => &[CTX_PREEMPT, CS_CHICKEN1, HDC_CHICKEN1, COMMON_SLICE_CHICKEN2],
        (11, _) => &[HALF_SLICE_CHICKEN7, SAMPLER_MODE, ECO_CHICKEN1, PS_INVOCATION_COUNT | READ_ONLY | RANGE_4],
        (12, _) => &[PS_INVOCATION_COUNT | READ_ONLY | RANGE_4, COMMON_SLICE_CHICKEN1, HIZ_CHICKEN, HDC_CHICKEN1],
        (127, _) => &[HDC_CHICKEN1],
        _ => &[],
    };
    let mut out = [crate::reg::RCS_BASE as u32 + 0x94; NONPRIV_SLOTS];
    out[..list.len()].copy_from_slice(list);
    out
}

// ----------------------------------------------------------------------------
// Cache settings by index

/// One index: how the last-level cache and the graphics' L3 treat it.
type Mocs = (u32, u16);

const L3_UC: u16 = 1 << 4;
const L3_WB: u16 = 3 << 4;
/// Cacheability, target cache, age.
const fn le(cacheability: u32, target: u32, age: u32) -> u32 {
    cacheability | target << 2 | age << 4
}
const UC: u32 = 1;
const WB: u32 = 3;

/// The entries every chip from Gen11 to Gen12 shares.
fn common_mocs(i: usize) -> Option<Mocs> {
    let wb = |age| le(WB, 1, age);
    let uc = le(UC, 1, 0);
    const NO_AOM: u32 = 1 << 6;
    const RSC: u32 = 1 << 7;
    let scc = |n: u32| n << 8;
    Some(match i {
        2 => (wb(3), L3_WB),
        3 => (uc, L3_UC),
        4 => (uc, L3_WB),
        5 => (wb(3), L3_UC),
        6 => (wb(1), L3_UC),
        7 => (wb(1), L3_WB),
        8 => (wb(2), L3_UC),
        9 => (wb(2), L3_WB),
        10 => (wb(3) | NO_AOM, L3_UC),
        11 => (wb(3) | NO_AOM, L3_WB),
        12 => (wb(1) | NO_AOM, L3_UC),
        13 => (wb(1) | NO_AOM, L3_WB),
        14 => (wb(2) | NO_AOM, L3_UC),
        15 => (wb(2) | NO_AOM, L3_WB),
        16 => (uc | 1 << 14, L3_UC),
        17 => (uc | 1 << 14, L3_WB),
        18 => (wb(3) | 3 << 17, L3_WB),
        19 => (wb(3) | scc(7), L3_WB),
        20 => (wb(3) | scc(3), L3_WB),
        21 => (wb(3) | scc(1), L3_WB),
        22 => (wb(3) | RSC | scc(3), L3_WB),
        23 => (wb(3) | RSC | scc(7), L3_WB),
        62 | 63 => (wb(3), L3_UC),
        _ => return None,
    })
}

fn mocs_entry(p: &Platform, i: usize) -> Mocs {
    match p.graphics {
        9 => match i {
            0 => (le(UC, 2, 0), L3_UC),
            2 if atom(p) => (le(UC, 2, 3), L3_WB),
            2 => (le(WB, 2, 3), L3_WB),
            63 if !atom(p) => (le(WB, 1, 3), L3_UC),
            _ => (le(0, 0, 3), L3_WB),
        },
        11 => match i {
            0 => (le(UC, 1, 0), L3_UC),
            _ => common_mocs(i).unwrap_or((0, L3_WB)),
        },
        _ => match i {
            48 => (le(WB, 1, 3), L3_WB),
            49 => (le(UC, 1, 0), L3_WB),
            50 => (le(WB, 1, 3), L3_UC),
            51 => (le(UC, 1, 0), L3_UC),
            60 => (le(WB, 1, 3), L3_UC),
            61 => (le(UC, 1, 0), L3_WB),
            _ => common_mocs(i).unwrap_or(if matches!(p.family, Family::TigerLake | Family::RocketLake) {
                (0, L3_UC)
            } else {
                (le(WB, 1, 3), L3_WB)
            }),
        },
    }
}

/// Meteor Lake: the unit (group, number) reads of register `reg` must go to,
/// if there is one register for every unit. `unit` is a subslice that exists
/// (`steering_127`).
pub fn steering(reg: u32, unit: (u32, u32)) -> Option<(u32, u32)> {
    const ANY: &[(u32, u32)] = &[
        (0x0B00, 0x0BFF),
        (0x1000, 0x1FFF),
        (0x4000, 0x48FF),
        (0x8700, 0x87FF),
        (0xB000, 0xB0FF),
        (0xC800, 0xCFFF),
        (0xD880, 0xD8FF),
        (0xDD00, 0xDDFF),
    ];
    const UNITS: &[(u32, u32)] = &[
        // The L3's banks: the group is one that exists too.
        (0xB100, 0xB3FF),
        (0x5200, 0x52FF),
        (0x5500, 0x7FFF),
        (0x8140, 0x815F),
        (0x94D0, 0x955F),
        (0x9680, 0x96FF),
        (0xD800, 0xD87F),
        (0xDC00, 0xDCFF),
        (0xDE80, 0xE8FF),
    ];
    let within = |l: &[(u32, u32)]| l.iter().any(|&(a, b)| (a..=b).contains(&reg));
    if within(ANY) {
        Some((0, 0))
    } else {
        within(UNITS).then_some(unit)
    }
}

/// Meteor Lake: the register that chooses the unit, and its value: writes go
/// to all of them.
pub fn steer_127(unit: (u32, u32)) -> (u32, u32) {
    (MCR_SELECTOR_127, 1 << 31 | (unit.0 & 0xF) << 8 | unit.1 & 0xF)
}

/// Meteor Lake's index of uncached memory.
const UNCACHED_127: u32 = 9;

/// Meteor Lake's 16 entries: whether the page's attributes or the index
/// say how the fourth level caches, and the L3.
const MOCS_127: [Mocs; 16] = {
    const PAGE: u32 = 1 << 8;
    const L4_WT: u32 = PAGE | 1 << 2;
    const L4_UC: u32 = PAGE | 3 << 2;
    const LOOKUP: u16 = 1 << 7;
    const GLOBAL: u16 = 1 << 6;
    [
        (0, LOOKUP | L3_WB),
        (PAGE, LOOKUP | L3_WB),
        (PAGE, LOOKUP | L3_UC),
        (L4_UC, LOOKUP | L3_UC),
        (PAGE, LOOKUP | GLOBAL | L3_UC),
        (L4_UC, LOOKUP | GLOBAL | L3_UC),
        (PAGE, L3_UC),
        (L4_UC, L3_UC),
        (PAGE, GLOBAL | L3_UC),
        (L4_UC, GLOBAL | L3_UC),
        // 10 to 13 are not used: as 1.
        (PAGE, LOOKUP | L3_WB),
        (PAGE, LOOKUP | L3_WB),
        (PAGE, LOOKUP | L3_WB),
        (PAGE, LOOKUP | L3_WB),
        (L4_WT, LOOKUP | L3_WB),
        (PAGE, GLOBAL | L3_UC),
    ]
};

/// The registers' values: 64 for the last-level cache, then 32 for the L3
/// with two entries each. Broadwell has no such tables.
pub fn mocs_setup(p: &Platform) -> Vec<(usize, u32)> {
    let mut v = Vec::new();
    if p.graphics == 127 {
        v.extend(MOCS_127.iter().enumerate().map(|(i, m)| (0x4000 + i * 4, m.0)));
        v.extend(MOCS_127.chunks(2).enumerate().map(|(i, m)| (0xB020 + i * 4, m[0].1 as u32 | (m[1].1 as u32) << 16)));
        return v;
    }
    if !(9..=12).contains(&p.graphics) {
        return v;
    }
    let base = if p.graphics >= 12 { 0x4000 } else { 0xC800 };
    for i in 0..64 {
        v.push((base + i * 4, mocs_entry(p, i).0));
    }
    for i in 0..32 {
        let (low, high) = (mocs_entry(p, 2 * i).1, mocs_entry(p, 2 * i + 1).1);
        v.push((0xB020 + i * 4, low as u32 | (high as u32) << 16));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform;

    #[test]
    fn mocs() {
        let skl = mocs_setup(&platform(0x1916).unwrap());
        assert_eq!(skl.len(), 96);
        // Linux's values: uncached 0x9, by page 0x30, cached 0x3b, 63 0x37.
        assert_eq!(&skl[..3], &[(0xC800, 0x9), (0xC804, 0x30), (0xC808, 0x3B)]);
        assert_eq!(skl[63], (0xC8FC, 0x37));
        assert_eq!(skl[64], (0xB020, 0x0030_0010));
        assert_eq!(skl[95], (0xB09C, 0x0010_0030));
        let tgl = mocs_setup(&platform(0x9A49).unwrap());
        assert_eq!(tgl[0], (0x4000, 0));
        assert_eq!(tgl[2], (0x4008, 0x37));
        assert_eq!(tgl[3], (0x400C, 0x5));
        assert_eq!(tgl[61].1, 0x5);
        let adl = mocs_setup(&platform(0x46A6).unwrap());
        assert_eq!(adl[0], (0x4000, 0x37));
        assert_eq!(adl[64], (0xB020, 0x0030_0030));
        assert!(mocs_setup(&platform(0x1616).unwrap()).is_empty());
    }

    #[test]
    fn meteor_lake() {
        let mtl = platform(0x7D55).unwrap();
        let m = mocs_setup(&mtl);
        assert_eq!(m.len(), 24);
        let at = |r: usize| m.iter().find(|x| x.0 == r).unwrap().1;
        // By page and cached, uncached, uncached in the L3 alone, written
        // through in the fourth level.
        assert_eq!([at(0x4000), at(0x4004), at(0x4024), at(0x4038), at(0x403C)], [0, 0x100, 0x10C, 0x104, 0x100]);
        assert_eq!([at(0xB020), at(0xB024), at(0xB030), at(0xB03C)], [0x00B0_00B0, 0x0090_0090, 0x0050_0050, 0x0050_00B0]);

        // First the unit the reads that follow go to.
        let e = engine_changes(&mtl, (1, 2));
        assert_eq!((e[0].reg, e[0].apply(0)), (0xFD4, 0x8000_0102));
        let done = |r: u32, old: u32| e.iter().find(|c| c.reg == r).map(|c| c.apply(old));
        assert_eq!(done(0xCF2C, 1), Some(9));
        assert_eq!(done(0x8718, 0), Some(1 << 23));
        assert_eq!(done(0x20C4, 0), Some(0x3FFF_0912));
        assert_eq!(done(0xE530, 0x7F), Some(0x5F));
        assert_eq!(done(0xE49C, 0), Some(1 << 25 | 1 << 9));
        let c = context_changes(&mtl);
        let done = |r: u32, old: u32| c.iter().find(|c| c.reg == r).map(|c| c.apply(old));
        assert_eq!(done(0x209C, 0), Some(1 << 28));
        assert_eq!(done(0xB158, 0xFFFF_FFFF), Some(0xFFFF_FC7F));
        assert_eq!(done(0x6604, 0xFFFF_FFFF), Some(0xFF04_FFFF));
        assert_eq!(program_registers(&mtl)[..2], [0x7304, 0x2094]);

        // Registers there is one of, one a unit, one a bank.
        assert_eq!(steering(0x2080, (1, 2)), None);
        assert_eq!(steering(0x6604, (1, 2)), Some((1, 2)));
        assert_eq!(steering(0xB158, (1, 2)), Some((1, 2)));
        assert_eq!(steering(0xB020, (1, 2)), Some((0, 0)));
        assert_eq!(steering(0xCF2C, (1, 2)), Some((0, 0)));
        assert!(on(0x10, 4).masked() && off(0x10, 4).masked() && !change(0x10, 1, 1).masked());
        assert!(!whole(0x10, 0x100).masked() && !change(0x10, 3 << 16, 1 << 16).masked());
    }

    #[test]
    fn changes() {
        let c = change(0x10, 0xF0, 0x20);
        assert!(c.needs_read());
        assert_eq!(c.apply(0x1FF), 0x12F);
        assert!(!on(0x10, 4).needs_read());
        assert_eq!(on(0x10, 4).apply(0xFFFF), 0x0004_0004);
        assert_eq!(off(0x10, 4).set, 0x0004_0000);
        for (id, _) in crate::IDS {
            let p = platform(*id).unwrap();
            let v = context_changes(&p);
            assert_eq!(v.is_empty(), p.graphics == 20, "{id:#x}");
            // The registers fit one LOAD_REGISTER_IMM.
            assert!(v.len() < 32);
            assert!(engine_changes(&p, (0, 0)).iter().chain(&v).all(|c| c.reg % 4 == 0));
        }
        let skl = platform(0x1916).unwrap();
        assert_eq!(engine_changes(&skl, (1, 2))[0].apply(0xFFFF_FFFF), 0xF6FF_FFFF);
    }

    #[test]
    fn registers_for_programs() {
        let r = program_registers(&platform(0x9A49).unwrap());
        assert_eq!(&r[..5], &[0x1000_2349, 0x7010, 0x7018, 0x7304, 0x2094]);
        assert!(program_registers(&platform(0x1616).unwrap()).iter().all(|&x| x == 0x2094));
    }
}
