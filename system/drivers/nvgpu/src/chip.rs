//! NVIDIA's chips by the chipset number in the PMC_BOOT registers, as
//! nouveau (`nvkm/engine/device/base.c`) names them; kept free of hardware
//! access so that it is tested on the build machine.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod bus;
pub mod card;
pub mod dp;
pub mod evo;
#[cfg(test)]
mod fake;
mod hub;
pub mod init;
#[path = "../../intelgpu/src/monitor.rs"]
pub mod monitor;
#[path = "../../intelgpu/src/mst.rs"]
pub mod mst;
#[cfg(test)]
#[path = "../../intelgpu/src/mst_fake.rs"]
mod mst_fake;
pub mod nvd;
pub mod pll;
pub mod regs;
pub mod sor;
pub mod vbios;

/// PMC_BOOT_0: the chip's id since the first GeForce.
pub const PMC_BOOT_0: usize = 0x0;
/// PMC_BOOT_42: the same on newer chips, where BOOT_0 may read differently.
pub const PMC_BOOT_42: usize = 0xa00;
/// PMC_ENABLE: which engines are out of reset.
pub const PMC_ENABLE: usize = 0x200;
/// PTIMER: a nanosecond clock, low then high word.
pub const PTIMER_TIME_0: usize = 0x9400;
pub const PTIMER_TIME_1: usize = 0x9410;

/// The chipset number (for example 0x194 for AD104) and the revision.
pub fn chipset(boot0: u32, boot42: u32) -> Option<(u16, u8)> {
    let pick = |v: u32| (v != 0 && v != u32::MAX && v & 0x1f00_0000 != 0).then_some(v);
    let v = pick(boot42).or_else(|| pick(boot0))?;
    Some((((v & 0x1ff0_0000) >> 20) as u16, (v & 0xff) as u8))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Family {
    pub name: &'static str,
    pub cards: &'static str,
    /// Whether the chip runs its firmware on the GSP, the way open drivers
    /// (nouveau with GSP, nova, NVIDIA's open kernel modules) drive it.
    pub gsp: bool,
}

/// The family of a chipset number.
pub fn family(chipset: u16) -> Option<Family> {
    let f = |name, cards, gsp| Some(Family { name, cards, gsp });
    match chipset & 0x1f0 {
        0x0e0 | 0x0f0 | 0x100 => f("Kepler", "GeForce GTX 600/700", false),
        0x110 | 0x120 => f("Maxwell", "GeForce GTX 750/900", false),
        0x130 => f("Pascal", "GeForce GTX 10", false),
        0x140 => f("Volta", "Titan V", false),
        0x160 => f("Turing", "GeForce GTX 16 / RTX 20", true),
        0x170 => f("Ampere", "GeForce RTX 30", true),
        0x180 => f("Hopper", "H100", true),
        0x190 => f("Ada Lovelace", "GeForce RTX 40", true),
        0x1a0 | 0x1b0 => f("Blackwell", "GeForce RTX 50", true),
        _ => None,
    }
}

/// The chip's code name, for the chips nouveau knows.
pub fn chip_name(chipset: u16) -> Option<&'static str> {
    Some(match chipset {
        0x0e4 => "GK104",
        0x0e6 => "GK106",
        0x0e7 => "GK107",
        0x0ea => "GK20A",
        0x0f0 => "GK110",
        0x0f1 => "GK110B",
        0x106 => "GK208B",
        0x108 => "GK208",
        0x117 => "GM107",
        0x118 => "GM108",
        0x120 => "GM200",
        0x124 => "GM204",
        0x126 => "GM206",
        0x130 => "GP100",
        0x132 => "GP102",
        0x134 => "GP104",
        0x136 => "GP106",
        0x137 => "GP107",
        0x138 => "GP108",
        0x140 => "GV100",
        0x162 => "TU102",
        0x164 => "TU104",
        0x166 => "TU106",
        0x167 => "TU117",
        0x168 => "TU116",
        0x170 => "GA100",
        0x172 => "GA102",
        0x173 => "GA103",
        0x174 => "GA104",
        0x176 => "GA106",
        0x177 => "GA107",
        0x180 => "GH100",
        0x192 => "AD102",
        0x193 => "AD103",
        0x194 => "AD104",
        0x196 => "AD106",
        0x197 => "AD107",
        0x1a2 => "GB102",
        0x1b2 => "GB202",
        0x1b3 => "GB203",
        0x1b5 => "GB205",
        0x1b6 => "GB206",
        0x1b7 => "GB207",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_registers() {
        // An AD104 (RTX 4070) reads 0x194000a1 in BOOT_42.
        assert_eq!(chipset(0, 0x1940_00a1), Some((0x194, 0xa1)));
        // Older chips leave BOOT_42 empty: BOOT_0 is used.
        assert_eq!(chipset(0x1340_00a1, 0), Some((0x134, 0xa1)));
        assert_eq!(chipset(0x1340_00a1, u32::MAX), Some((0x134, 0xa1)));
        assert_eq!(chipset(u32::MAX, u32::MAX), None);
        assert_eq!(chipset(0x0000_00a1, 0), None);
    }

    #[test]
    fn families() {
        assert_eq!(family(0x194).unwrap().name, "Ada Lovelace");
        assert!(family(0x194).unwrap().gsp);
        assert!(!family(0x134).unwrap().gsp);
        assert_eq!(family(0x0e4).unwrap().name, "Kepler");
        assert_eq!(family(0x1b2).unwrap().cards, "GeForce RTX 50");
        assert_eq!(family(0x050), None);
        assert_eq!(chip_name(0x166), Some("TU106"));
        assert_eq!(chip_name(0x199), None);
    }
}
