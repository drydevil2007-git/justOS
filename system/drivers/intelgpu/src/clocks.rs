//! Arithmetic for lighting a monitor: the PLLs' dividers, the DisplayPort
//! link's ratios, the drivers' voltage tables, how the pipes share the
//! display's data buffer and how early each starts to refill it.
//!
//! Follows the Intel Programmer's Reference Manuals (Display volumes) and
//! the Linux i915 driver (intel_dpll_mgr.c, intel_ddi_buf_trans.c,
//! skl_watermark.c, MIT licensed), written again in Rust for justOS.

use alloc::vec::Vec;

/// The display engines whose modes the driver can set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gen {
    /// Broadwell (display 8).
    Bdw,
    /// Skylake, Kaby Lake, Coffee Lake, Comet Lake (display 9).
    Skl,
    /// Ice Lake (display 11).
    Icl,
    /// Elkhart Lake and Jasper Lake (display 11).
    Ehl,
    /// Tiger Lake (display 12).
    Tgl,
    /// Rocket Lake (display 12).
    Rkl,
    /// Alder Lake-S and Raptor Lake-S (display 12).
    Adls,
    /// Alder Lake-P/N and Raptor Lake-P (display 13).
    Adlp,
    /// Meteor Lake and Arrow Lake, display 14.
    Mtl,
    /// Lunar Lake, display 20.
    Lnl,
}

impl Gen {
    pub fn ver(self) -> u32 {
        match self {
            Gen::Bdw => 8,
            Gen::Skl => 9,
            Gen::Icl | Gen::Ehl => 11,
            Gen::Tgl | Gen::Rkl | Gen::Adls => 12,
            Gen::Adlp => 13,
            Gen::Mtl => 14,
            Gen::Lnl => 20,
        }
    }
    pub fn of(f: crate::Family) -> Option<Gen> {
        use crate::Family::*;
        Some(match f {
            Broadwell => Gen::Bdw,
            Skylake | KabyLake | CoffeeLake | CometLake => Gen::Skl,
            IceLake => Gen::Icl,
            ElkhartLake => Gen::Ehl,
            TigerLake => Gen::Tgl,
            RocketLake => Gen::Rkl,
            AlderLakeS | RaptorLakeS => Gen::Adls,
            AlderLakeP | AlderLakeN | RaptorLakeP => Gen::Adlp,
            // Two names, one display engine.
            MeteorLake | ArrowLake => Gen::Mtl,
            LunarLake => Gen::Lnl,
            _ => return None,
        })
    }
    /// Its PHYs are Synopsys's and its power controller has no mailbox:
    /// Meteor Lake and after.
    pub fn cx0(self) -> bool {
        matches!(self, Gen::Mtl | Gen::Lnl)
    }
}

// ----------------------------------------------------------------------------
// PLLs

/// What a PLL is programmed with. Two outputs with equal settings can share
/// one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pll {
    /// Skylake's DPLL_CTRL1 bits for this PLL, not shifted; 0 elsewhere.
    pub ctrl: u32,
    pub cfgcr0: u32,
    pub cfgcr1: u32,
}

/// Skylake, HDMI and DVI: dividers for a TMDS clock from the 24 MHz crystal.
pub fn skl_hdmi_pll(clock_khz: u32) -> Option<Pll> {
    const EVEN: &[u64] = &[
        4, 6, 8, 10, 12, 14, 16, 18, 20, 24, 28, 30, 32, 36, 40, 42, 44, 48, 52, 54, 56, 60, 64, 66, 68, 70, 72, 76, 78, 80, 84, 88, 90, 92, 96, 98,
    ];
    const ODD: &[u64] = &[3, 5, 7, 9, 15, 21, 35];
    let afe = clock_khz as u64 * 1000 * 5;
    // (deviation in 1/10000, central frequency, divider)
    let mut best: Option<(u64, u64, u64)> = None;
    for list in [EVEN, ODD] {
        for central in [8_400_000_000u64, 9_000_000_000, 9_600_000_000] {
            for &p in list {
                let dco = p * afe;
                let off = 10_000 * dco.abs_diff(central) / central;
                // At most 1 % above, 6 % below.
                if off < if dco >= central { 100 } else { 600 } && best.is_none_or(|b| off < b.0) {
                    best = Some((off, central, p));
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    let (_, central, p) = best?;
    let (p0, p1, p2) = match p {
        3 | 9 => (3, 1, p / 3),
        5 | 7 => (p, 1, 1),
        15 => (3, 1, 5),
        21 => (7, 1, 3),
        35 => (7, 1, 5),
        _ => match p / 2 {
            h @ (1 | 2 | 3 | 5) => (2, 1, h),
            h if h % 2 == 0 => (2, h / 2, 2),
            h if h % 3 == 0 => (3, h / 3, 2),
            h => (7, h / 7, 2),
        },
    };
    let dco = p0 * p1 * p2 * afe;
    let integer = dco / 24_000_000;
    let fraction = (dco / 24 - integer * 1_000_000) * 0x8000 / 1_000_000;
    let pdiv = match p0 {
        1 => 0,
        2 => 1,
        3 => 2,
        _ => 4,
    };
    let kdiv = match p2 {
        5 => 0,
        2 => 1,
        3 => 2,
        _ => 3,
    };
    let central = match central {
        9_600_000_000 => 0,
        9_000_000_000 => 1,
        _ => 3,
    };
    Some(Pll {
        // Override, HDMI mode.
        ctrl: 1 | 1 << 5,
        cfgcr0: 1 << 31 | (fraction as u32) << 9 | integer as u32,
        cfgcr1: (p1 as u32) << 8 | ((p1 != 1) as u32) << 7 | kdiv << 5 | pdiv << 2 | central,
    })
}

/// Skylake, DisplayPort: the link rate (162000, 270000 or 540000).
pub fn skl_dp_pll(link_khz: u32) -> Option<Pll> {
    let rate = match link_khz {
        540_000 => 0,
        270_000 => 1,
        162_000 => 3,
        _ => return None,
    };
    Some(Pll { ctrl: 1 | rate << 1, cfgcr0: 0, cfgcr1: 0 })
}

fn combo(gen: Gen, ref_khz: u32, integer: u32, fraction: u32, pdiv: u32, qdiv: u32, kdiv: u32) -> Pll {
    // With a 38.4 MHz crystal some chips halve the fraction themselves.
    let halve = ref_khz == 38_400 && matches!(gen, Gen::Ehl | Gen::Tgl | Gen::Adls | Gen::Adlp);
    let fraction = if halve { fraction.div_ceil(2) } else { fraction };
    let central = if gen.ver() >= 12 { 0 } else { 3 };
    Pll { ctrl: 0, cfgcr0: fraction << 10 | integer, cfgcr1: qdiv << 10 | ((qdiv != 1) as u32) << 9 | kdiv << 6 | pdiv << 2 | central }
}

/// The combo PHYs' PLLs, HDMI and DVI.
pub fn combo_hdmi_pll(gen: Gen, ref_khz: u32, clock_khz: u32) -> Option<Pll> {
    const DIVIDERS: &[u64] = &[
        2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 24, 28, 30, 32, 36, 40, 42, 44, 48, 50, 52, 54, 56, 60, 64, 66, 68, 70, 72, 76, 78, 80, 84, 88, 90, 92, 96, 98,
        100, 102, 3, 5, 7, 9, 15, 21,
    ];
    let afe = clock_khz as u64 * 5;
    let d = DIVIDERS.iter().copied().filter(|d| (7_998_000..=10_000_000).contains(&(afe * d))).min_by_key(|d| (afe * d).abs_diff(8_999_000))?;
    let (p, q, k) = match d {
        2 => (2, 1, 1),
        3 | 5 | 7 => (d, 1, 1),
        9 | 15 | 21 => (d / 3, 1, 3),
        _ if d % 4 == 0 => (2, d / 4, 2),
        _ if d % 6 == 0 => (3, d / 6, 2),
        _ if d % 5 == 0 => (5, d / 10, 2),
        _ => (7, d / 14, 2),
    };
    let reference = if ref_khz == 38_400 { 19_200 } else { ref_khz } as u64;
    let dco = ((afe * d) << 15) / reference;
    let pdiv = match p {
        2 => 1,
        3 => 2,
        5 => 4,
        _ => 8,
    };
    let kdiv = if k == 3 { 4 } else { k as u32 };
    Some(combo(gen, ref_khz, (dco >> 15) as u32, (dco & 0x7FFF) as u32, pdiv, q as u32, kdiv))
}

/// The combo PHYs' PLLs, DisplayPort: the oscillator runs at 8.1 GHz.
pub fn combo_dp_pll(gen: Gen, ref_khz: u32, link_khz: u32) -> Option<Pll> {
    let (integer, fraction) = if ref_khz == 24_000 { (0x151, 0x4000) } else { (0x1A5, 0x7000) };
    let (pdiv, kdiv) = match link_khz {
        540_000 => (2, 1),
        270_000 => (2, 2),
        162_000 => (4, 2),
        _ => return None,
    };
    Some(combo(gen, ref_khz, integer, fraction, pdiv, 1, kdiv))
}

// ----------------------------------------------------------------------------
// DisplayPort

/// The two ratios a DisplayPort link is told: (M, N) of the data against
/// the link's capacity, (M, N) of the pixel clock against the link's.
pub fn link_ratios(clock_khz: u32, link_khz: u32, lanes: u32) -> ((u32, u32), (u32, u32)) {
    let ratio = |m: u64, n: u64, mut unit: u64| {
        let mut v = m * unit / n;
        while v > 0xFF_FFFF || unit > 0xFF_FFFF {
            v >>= 1;
            unit >>= 1;
        }
        (v as u32, unit as u32)
    };
    (ratio(clock_khz as u64 * 24, link_khz as u64 * lanes as u64 * 8, 0x800_0000), ratio(clock_khz as u64, link_khz as u64, 0x8_0000))
}

/// The (link rate, lanes) that carry `clock_khz` at 24 bits a pixel, the
/// slowest first.
pub fn link_choices(clock_khz: u32, max_link: u32, max_lanes: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for rate in [162_000, 270_000, 540_000] {
        for lanes in [1, 2, 4] {
            if rate <= max_link && lanes <= max_lanes && clock_khz as u64 * 3 <= rate as u64 * lanes as u64 {
                out.push((rate, lanes));
            }
        }
    }
    out
}

// ----------------------------------------------------------------------------
// Voltage swings

/// Skylake's kinds of chip: the tables differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skl {
    SkylakeH,
    SkylakeU,
    SkylakeY,
    KabyH,
    KabyU,
    KabyY,
}

pub fn skl_kind(device: u16) -> Skl {
    match device {
        0x190E | 0x1915 | 0x191E => Skl::SkylakeY,
        0x1906 | 0x1913 | 0x1916 | 0x1921 | 0x1923 | 0x1926 | 0x1927 => Skl::SkylakeU,
        0x1900..=0x19FF => Skl::SkylakeH,
        0x590E | 0x5915 | 0x591E | 0x591C | 0x87C0 | 0x87CA => Skl::KabyY,
        0x5906 | 0x5913 | 0x5916 | 0x5921 | 0x5923 | 0x5926 | 0x5927 => Skl::KabyU,
        0x3EA0..=0x3EA9 | 0x9B21 | 0x9BAA | 0x9BAC | 0x9B41 | 0x9BCA | 0x9BCC => Skl::KabyU,
        _ => Skl::KabyH,
    }
}

/// (first word, second word, current boost), one for each level: swing 0
/// with pre-emphasis 0-3, swing 1 with 0-2, swing 2 with 0-1.
pub fn skl_dp_levels(k: Skl) -> &'static [(u32, u32, u8); 9] {
    match k {
        Skl::SkylakeH => &[
            (0x0000_2016, 0xA0, 0),
            (0x0000_5012, 0x9B, 0),
            (0x0000_7011, 0x88, 0),
            (0x8000_9010, 0xC0, 1),
            (0x0000_2016, 0x9B, 0),
            (0x0000_5012, 0x88, 0),
            (0x8000_7011, 0xC0, 1),
            (0x0000_2016, 0xDF, 0),
            (0x8000_5012, 0xC0, 1),
        ],
        Skl::SkylakeU => &[
            (0x0000_201B, 0xA2, 0),
            (0x0000_5012, 0x88, 0),
            (0x8000_7011, 0xCD, 1),
            (0x8000_9010, 0xC0, 1),
            (0x0000_201B, 0x9D, 0),
            (0x8000_5012, 0xC0, 1),
            (0x8000_7011, 0xC0, 1),
            (0x0000_2016, 0x88, 0),
            (0x8000_5012, 0xC0, 1),
        ],
        Skl::SkylakeY => &[
            (0x0000_0018, 0xA2, 0),
            (0x0000_5012, 0x88, 0),
            (0x8000_7011, 0xCD, 3),
            (0x8000_9010, 0xC0, 3),
            (0x0000_0018, 0x9D, 0),
            (0x8000_5012, 0xC0, 3),
            (0x8000_7011, 0xC0, 3),
            (0x0000_0018, 0x88, 0),
            (0x8000_5012, 0xC0, 3),
        ],
        Skl::KabyH => &[
            (0x0000_2016, 0xA0, 0),
            (0x0000_5012, 0x9B, 0),
            (0x0000_7011, 0x88, 0),
            (0x8000_9010, 0xC0, 1),
            (0x0000_2016, 0x9B, 0),
            (0x0000_5012, 0x88, 0),
            (0x8000_7011, 0xC0, 1),
            (0x0000_2016, 0x97, 0),
            (0x8000_5012, 0xC0, 1),
        ],
        Skl::KabyU => &[
            (0x0000_201B, 0xA1, 0),
            (0x0000_5012, 0x88, 0),
            (0x8000_7011, 0xCD, 3),
            (0x8000_9010, 0xC0, 3),
            (0x0000_201B, 0x9D, 0),
            (0x8000_5012, 0xC0, 3),
            (0x8000_7011, 0xC0, 3),
            (0x0000_2016, 0x4F, 0),
            (0x8000_5012, 0xC0, 3),
        ],
        Skl::KabyY => &[
            (0x0000_1017, 0xA1, 0),
            (0x0000_5012, 0x88, 0),
            (0x8000_7011, 0xCD, 3),
            (0x8000_800F, 0xC0, 3),
            (0x0000_1017, 0x9D, 0),
            (0x8000_5012, 0xC0, 3),
            (0x8000_7011, 0xC0, 3),
            (0x0000_1017, 0x4C, 0),
            (0x8000_5012, 0xC0, 3),
        ],
    }
}

/// The default level for HDMI and DVI.
pub fn skl_hdmi_level(k: Skl) -> (u32, u32, u8) {
    match k {
        Skl::SkylakeY | Skl::KabyY => (0x8000_3015, 0xC0, 3),
        _ => (0x8000_3015, 0xCD, 1),
    }
}

/// A combo PHY's drive: swing, scalar, cursor, first post-cursor.
pub type Drive = (u8, u8, u8, u8);

pub const COMBO_HDMI: Drive = (0x6, 0x7F, 0x35, 0x0A);

/// The combo PHYs' levels: swing 0 with pre-emphasis 0-3, 1 with 0-2, 2
/// with 0-1, 3 with 0.
pub fn combo_dp_levels(gen: Gen, link_khz: u32, low_power: bool) -> &'static [Drive; 10] {
    let fast = link_khz > 270_000;
    match (gen, fast) {
        (Gen::Icl, _) => &[
            (0xA, 0x35, 0x3F, 0),
            (0xA, 0x4F, 0x37, 8),
            (0xC, 0x71, 0x2F, 0x10),
            (0x6, 0x7F, 0x2B, 0x14),
            (0xA, 0x4C, 0x3F, 0),
            (0xC, 0x73, 0x34, 0xB),
            (0x6, 0x7F, 0x2F, 0x10),
            (0xC, 0x6C, 0x3C, 3),
            (0x6, 0x7F, 0x35, 0xA),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (Gen::Ehl, _) => &[
            (0xA, 0x33, 0x3F, 0),
            (0xA, 0x47, 0x38, 7),
            (0xC, 0x64, 0x33, 0xC),
            (0x6, 0x7F, 0x2F, 0x10),
            (0xA, 0x46, 0x3F, 0),
            (0xC, 0x64, 0x37, 8),
            (0x6, 0x7F, 0x32, 0xD),
            (0xC, 0x61, 0x3F, 0),
            (0x6, 0x7F, 0x37, 8),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (Gen::Tgl | Gen::Adls, false) => &[
            (0xA, 0x32, 0x3F, 0),
            (0xA, 0x4F, 0x37, 8),
            (0xC, 0x71, 0x2F, 0x10),
            (0x6, 0x7D, 0x2B, 0x14),
            (0xA, 0x4C, 0x3F, 0),
            (0xC, 0x73, 0x34, 0xB),
            (0x6, 0x7F, 0x2F, 0x10),
            (0xC, 0x6C, 0x3C, 3),
            (0x6, 0x7F, 0x35, 0xA),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (Gen::Tgl, true) if low_power => &[
            (0xA, 0x35, 0x3F, 0),
            (0xA, 0x4F, 0x36, 9),
            (0xC, 0x60, 0x32, 0xD),
            (0xC, 0x7F, 0x2D, 0x12),
            (0xC, 0x47, 0x3F, 0),
            (0xC, 0x6F, 0x36, 9),
            (0x6, 0x7D, 0x32, 0xD),
            (0x6, 0x60, 0x3C, 3),
            (0x6, 0x7F, 0x34, 0xB),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (Gen::Tgl, true) => &[
            (0xA, 0x35, 0x3F, 0),
            (0xA, 0x4F, 0x37, 8),
            (0xC, 0x63, 0x2F, 0x10),
            (0x6, 0x7F, 0x2B, 0x14),
            (0xA, 0x47, 0x3F, 0),
            (0xC, 0x63, 0x34, 0xB),
            (0x6, 0x7F, 0x2F, 0x10),
            (0xC, 0x61, 0x3C, 3),
            (0x6, 0x7B, 0x35, 0xA),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (Gen::Rkl, false) => &[
            (0xA, 0x2F, 0x3F, 0),
            (0xA, 0x4F, 0x37, 8),
            (0xC, 0x63, 0x2F, 0x10),
            (0x6, 0x7D, 0x2A, 0x15),
            (0xA, 0x4C, 0x3F, 0),
            (0xC, 0x73, 0x34, 0xB),
            (0x6, 0x7F, 0x2F, 0x10),
            (0xC, 0x6E, 0x3E, 1),
            (0x6, 0x7F, 0x35, 0xA),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (Gen::Rkl, true) => &[
            (0xA, 0x35, 0x3F, 0),
            (0xA, 0x50, 0x38, 7),
            (0xC, 0x61, 0x33, 0xC),
            (0x6, 0x7F, 0x2E, 0x11),
            (0xA, 0x47, 0x3F, 0),
            (0xC, 0x5F, 0x38, 7),
            (0x6, 0x7F, 0x2F, 0x10),
            (0xC, 0x5F, 0x3F, 0),
            (0x6, 0x7E, 0x36, 9),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (Gen::Adls, true) => &[
            (0xA, 0x35, 0x3F, 0),
            (0xA, 0x4F, 0x37, 8),
            (0xC, 0x63, 0x31, 0xE),
            (0x6, 0x7F, 0x2C, 0x13),
            (0xA, 0x47, 0x3F, 0),
            (0xC, 0x63, 0x37, 8),
            (0x6, 0x73, 0x32, 0xD),
            (0xC, 0x58, 0x3F, 0),
            (0x6, 0x7F, 0x35, 0xA),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (_, false) => &[
            (0xA, 0x35, 0x3F, 0),
            (0xA, 0x4F, 0x37, 8),
            (0xC, 0x71, 0x31, 0xE),
            (0x6, 0x7F, 0x2C, 0x13),
            (0xA, 0x4C, 0x3F, 0),
            (0xC, 0x73, 0x34, 0xB),
            (0x6, 0x7F, 0x2F, 0x10),
            (0xC, 0x7C, 0x3C, 3),
            (0x6, 0x7F, 0x35, 0xA),
            (0x6, 0x7F, 0x3F, 0),
        ],
        (_, true) => &[
            (0xA, 0x35, 0x3F, 0),
            (0xA, 0x4F, 0x37, 8),
            (0xC, 0x71, 0x30, 0xF),
            (0x6, 0x7F, 0x2B, 0x14),
            (0xA, 0x4C, 0x3F, 0),
            (0xC, 0x73, 0x34, 0xB),
            (0x6, 0x7F, 0x30, 0xF),
            (0xC, 0x63, 0x3F, 0),
            (0x6, 0x7F, 0x38, 7),
            (0x6, 0x7F, 0x3F, 0),
        ],
    }
}

/// The table index of a voltage swing and a pre-emphasis.
pub fn level_index(swing: u8, pre: u8) -> usize {
    match swing {
        0 => pre.min(3) as usize,
        1 => 4 + pre.min(2) as usize,
        2 => 7 + pre.min(1) as usize,
        _ => 9,
    }
}

// ----------------------------------------------------------------------------
// The data buffer

/// Which slices (bit 0 the first) the buffer of `pipe` may use when `active`
/// pipes (a mask) are on.
pub fn buffer_slices(gen: Gen, active: u8, pipe: u8) -> u8 {
    match gen {
        Gen::Bdw | Gen::Skl => 1,
        Gen::Icl | Gen::Ehl => match (active & 7, pipe) {
            (1 | 2, _) => 1,
            (4, _) => 2,
            (_, 2) => 2,
            (3, 1) => 2,
            _ => 1,
        },
        Gen::Tgl | Gen::Rkl | Gen::Adls => {
            if active.count_ones() == 1 {
                return 3;
            }
            match active & 15 {
                // Only this pair is the other way round.
                0b0011 => [2, 1][pipe as usize & 1],
                0b0111 | 0b1011 | 0b1111 => [1, 1, 2, 2][pipe as usize & 3],
                // Else the lowest pipe has the first to itself.
                m if m.trailing_zeros() == pipe as u32 => 1,
                _ => 2,
            }
        }
        Gen::Adlp | Gen::Mtl | Gen::Lnl => [3, 12, 12, 3][pipe as usize & 3],
    }
}

/// Splits the buffer between the `active` pipes (pipe, width in pixels):
/// for each, (start, end) in blocks.
pub fn share_buffer(gen: Gen, active: &[(u8, u32)]) -> Vec<(u8, u32, u32)> {
    let mask = active.iter().fold(0u8, |m, p| m | 1 << p.0);
    active
        .iter()
        .map(|&(pipe, width)| {
            let slices = buffer_slices(gen, mask, pipe);
            let (start, size) = match (gen, slices) {
                (Gen::Skl, _) => (0, 892),
                // The second pair of slices counts from its own start.
                (_, 3 | 12) => (0, 2048),
                (_, 2) => (1024, 1024),
                _ => (0, 1024),
            };
            let same: Vec<_> = active.iter().filter(|p| buffer_slices(gen, mask, p.0) == slices).collect();
            let total: u32 = same.iter().map(|p| p.1.max(1)).sum();
            let before: u32 = same.iter().filter(|p| p.0 < pipe).map(|p| p.1.max(1)).sum();
            (pipe, start + size * before / total, start + size * (before + width.max(1)) / total)
        })
        .collect()
}

/// PLANE_WM for level 0: how many blocks and lines must be in the buffer so
/// that the picture survives `latency_us` without memory.
pub fn watermark(ver: u32, clock_khz: u32, htotal: u32, width: u32, latency_us: u32, blocks: u32) -> u32 {
    // Linear, 4 bytes a pixel, blocks of 512 bytes. Block counts are in
    // 1/65536; a line counts one block more.
    let line = ((width as u64 * 4).div_ceil(512) + 1) << 16;
    let fit = |us: u32| {
        let by_time = ((us as u64 * clock_khz as u64 * 4) << 16) / (1000 * 512) + if ver >= 10 { 1 << 16 } else { 0 };
        let by_lines = (us as u64 * clock_khz as u64).div_ceil(htotal.max(1) as u64 * 1000) * line;
        let need = if (blocks as u64) << 16 >= line { by_time.min(by_lines) } else { by_time };
        (need.div_ceil(1 << 16) as u32 + 1, need.div_ceil(line.max(1)) as u32)
    };
    // As much of the time as the buffer allows.
    let us = (1..=latency_us).rev().find(|&us| fit(us).0 < blocks && fit(us).1 <= 31).unwrap_or(1);
    let (b, l) = fit(us);
    1 << 31 | l.min(31) << 14 | b.min(blocks.saturating_sub(1)).min(0xFFF)
}

/// The scaler's starting phase for a ratio of `from` to `to` pixels.
pub fn scaler_phase(from: u32, to: u32) -> u32 {
    let scale = ((from as i64) << 16) / to.max(1) as i64;
    let mut phase = -0x8000 + scale / 2;
    let mut trip = 0;
    if phase < 0 {
        phase += 0x1_0000;
    } else {
        trip = 1;
    }
    (phase >> 2) as u32 & 0xFFFE | trip
}
