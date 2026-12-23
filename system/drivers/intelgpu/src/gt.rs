//! Intel integrated graphics, the parts that need no hardware: which chip a
//! PCI id is, how the graphics control word in configuration space is read,
//! the global GTT entries, the engine commands the driver writes into a
//! ring, and the logical ring context (the memory image an engine loads
//! when the driver submits work through the execlists).
//!
//! The register numbers and layouts follow the public Intel Graphics
//! Programmer's Reference Manuals and the Linux i915 driver
//! (i915_pciids.h, intel_gt_regs.h, intel_engine_regs.h, intel_lrc.c,
//! intel_ggtt.c), MIT licensed; written again in Rust for justOS.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod clocks;
pub mod display;
#[cfg(test)]
mod fake;
pub mod guc;
#[cfg(test)]
mod guc_fake;
pub mod monitor;
pub mod mst;
#[cfg(test)]
mod mst_fake;
pub mod setup;

use alloc::vec::Vec;

/// A chip family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Broadwell,
    Skylake,
    Broxton,
    KabyLake,
    GeminiLake,
    CoffeeLake,
    CometLake,
    IceLake,
    ElkhartLake,
    TigerLake,
    RocketLake,
    AlderLakeS,
    AlderLakeP,
    AlderLakeN,
    RaptorLakeS,
    RaptorLakeP,
    MeteorLake,
    ArrowLake,
    LunarLake,
}

/// What the driver needs to know about a chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    pub family: Family,
    /// The graphics IP version: 8, 9, 11, 12, or 12.7 for Meteor Lake (as 127)
    /// and 20 for Lunar Lake.
    pub graphics: u32,
}

impl Platform {
    pub fn name(&self) -> &'static str {
        match self.family {
            Family::Broadwell => "Broadwell",
            Family::Skylake => "Skylake",
            Family::Broxton => "Apollo Lake",
            Family::KabyLake => "Kaby Lake",
            Family::GeminiLake => "Gemini Lake",
            Family::CoffeeLake => "Coffee Lake",
            Family::CometLake => "Comet Lake",
            Family::IceLake => "Ice Lake",
            Family::ElkhartLake => "Elkhart Lake / Jasper Lake",
            Family::TigerLake => "Tiger Lake",
            Family::RocketLake => "Rocket Lake",
            Family::AlderLakeS => "Alder Lake-S",
            Family::AlderLakeP => "Alder Lake-P",
            Family::AlderLakeN => "Alder Lake-N",
            Family::RaptorLakeS => "Raptor Lake-S",
            Family::RaptorLakeP => "Raptor Lake-P",
            Family::MeteorLake => "Meteor Lake",
            Family::ArrowLake => "Arrow Lake",
            Family::LunarLake => "Lunar Lake",
        }
    }

    /// The marketing name of the graphics.
    pub fn graphics_name(&self) -> &'static str {
        match self.graphics {
            8 => "Intel HD/Iris Graphics (Gen8)",
            9 => "Intel HD/UHD Graphics (Gen9)",
            11 => "Intel UHD/Iris Plus Graphics (Gen11)",
            12 => "Intel UHD/Iris Xe Graphics (Xe-LP)",
            127 => "Intel Arc Graphics (Xe-LPG)",
            _ => "Intel Arc Graphics (Xe2)",
        }
    }

    /// The Mesa drivers for this chip: OpenGL, Vulkan.
    pub fn mesa(&self) -> (&'static str, &'static str) {
        ("iris", if self.graphics < 9 { "hasvk" } else { "anv" })
    }

    /// Whether the driver may submit work itself through the execlists;
    /// Meteor Lake and later only take work through the GuC firmware.
    pub fn execlists(&self) -> bool {
        self.graphics <= 12
    }

    /// Whether the driver submits work through the GuC firmware (`guc`).
    pub fn guc(&self) -> bool {
        self.graphics == 127
    }

    /// The offsets of the first registers of the render engine's context
    /// image, which differ by generation.
    fn rcs_ring_regs(&self) -> &'static [u16] {
        match self.graphics {
            8 | 9 => &[0x244, 0x034, 0x030, 0x038, 0x03c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118, 0x1c0, 0x1c4, 0x1c8],
            11 => &[0x244, 0x034, 0x030, 0x038, 0x03c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118, 0x1c0, 0x1c4, 0x1c8, 0x180],
            12 => &[0x244, 0x034, 0x030, 0x038, 0x03c, 0x168, 0x140, 0x110, 0x1c0, 0x1c4, 0x1c8, 0x180, 0x2b4],
            _ => &[0x244, 0x034, 0x030, 0x038, 0x03c, 0x168, 0x140, 0x110, 0x1c0, 0x1c4, 0x1c8, 0x180, 0x2b4, 0x120, 0x124],
        }
    }
}

const fn p(family: Family, graphics: u32) -> Platform {
    Platform { family, graphics }
}

/// The chips, by PCI device id (vendor 8086).
pub const IDS: &[(u16, Platform)] = &{
    use Family::*;
    const BDW: Platform = p(Broadwell, 8);
    const SKL: Platform = p(Skylake, 9);
    const BXT: Platform = p(Broxton, 9);
    const KBL: Platform = p(KabyLake, 9);
    const GLK: Platform = p(GeminiLake, 9);
    const CFL: Platform = p(CoffeeLake, 9);
    const CML: Platform = p(CometLake, 9);
    const ICL: Platform = p(IceLake, 11);
    const EHL: Platform = p(ElkhartLake, 11);
    const TGL: Platform = p(TigerLake, 12);
    const RKL: Platform = p(RocketLake, 12);
    const ADLS: Platform = p(AlderLakeS, 12);
    const ADLP: Platform = p(AlderLakeP, 12);
    const ADLN: Platform = p(AlderLakeN, 12);
    const RPLS: Platform = p(RaptorLakeS, 12);
    const RPLP: Platform = p(RaptorLakeP, 12);
    const MTL: Platform = p(MeteorLake, 127);
    const ARL: Platform = p(ArrowLake, 127);
    const LNL: Platform = p(LunarLake, 20);
    [
        (0x1602, BDW), (0x1606, BDW), (0x160A, BDW), (0x160B, BDW), (0x160D, BDW), (0x160E, BDW), (0x1612, BDW),
        (0x1616, BDW), (0x161A, BDW), (0x161B, BDW), (0x161D, BDW), (0x161E, BDW), (0x1622, BDW), (0x1626, BDW),
        (0x162A, BDW), (0x162B, BDW), (0x162D, BDW), (0x162E, BDW), (0x1632, BDW), (0x1636, BDW), (0x163A, BDW),
        (0x163B, BDW), (0x163D, BDW), (0x163E, BDW),
        (0x1902, SKL), (0x1906, SKL), (0x190A, SKL), (0x190B, SKL), (0x190E, SKL), (0x1912, SKL), (0x1913, SKL),
        (0x1915, SKL), (0x1916, SKL), (0x1917, SKL), (0x191A, SKL), (0x191B, SKL), (0x191D, SKL), (0x191E, SKL),
        (0x1921, SKL), (0x1923, SKL), (0x1926, SKL), (0x1927, SKL), (0x192A, SKL), (0x192B, SKL), (0x192D, SKL),
        (0x1932, SKL), (0x193A, SKL), (0x193B, SKL), (0x193D, SKL),
        (0x0A84, BXT), (0x1A84, BXT), (0x1A85, BXT), (0x5A84, BXT), (0x5A85, BXT),
        (0x5902, KBL), (0x5906, KBL), (0x5908, KBL), (0x590A, KBL), (0x590B, KBL), (0x590E, KBL), (0x5912, KBL),
        (0x5913, KBL), (0x5915, KBL), (0x5916, KBL), (0x5917, KBL), (0x591A, KBL), (0x591B, KBL), (0x591C, KBL),
        (0x591D, KBL), (0x591E, KBL), (0x5921, KBL), (0x5923, KBL), (0x5926, KBL), (0x5927, KBL), (0x593B, KBL),
        (0x87C0, KBL), (0x87CA, CFL),
        (0x3184, GLK), (0x3185, GLK),
        (0x3E90, CFL), (0x3E91, CFL), (0x3E92, CFL), (0x3E93, CFL), (0x3E94, CFL), (0x3E96, CFL), (0x3E98, CFL),
        (0x3E99, CFL), (0x3E9A, CFL), (0x3E9B, CFL), (0x3E9C, CFL), (0x3EA0, CFL), (0x3EA1, CFL), (0x3EA2, CFL),
        (0x3EA3, CFL), (0x3EA4, CFL), (0x3EA5, CFL), (0x3EA6, CFL), (0x3EA7, CFL), (0x3EA8, CFL), (0x3EA9, CFL),
        (0x9B21, CML), (0x9B41, CML), (0x9BA2, CML), (0x9BA4, CML), (0x9BA5, CML), (0x9BA8, CML), (0x9BAA, CML),
        (0x9BAC, CML), (0x9BC2, CML), (0x9BC4, CML), (0x9BC5, CML), (0x9BC6, CML), (0x9BC8, CML), (0x9BCA, CML),
        (0x9BCC, CML), (0x9BE6, CML), (0x9BF6, CML),
        (0x8A50, ICL), (0x8A51, ICL), (0x8A52, ICL), (0x8A53, ICL), (0x8A54, ICL), (0x8A56, ICL), (0x8A57, ICL),
        (0x8A58, ICL), (0x8A59, ICL), (0x8A5A, ICL), (0x8A5B, ICL), (0x8A5C, ICL), (0x8A70, ICL), (0x8A71, ICL),
        (0x4541, EHL), (0x4551, EHL), (0x4555, EHL), (0x4557, EHL), (0x4570, EHL), (0x4571, EHL),
        (0x4E51, EHL), (0x4E55, EHL), (0x4E57, EHL), (0x4E61, EHL), (0x4E71, EHL),
        (0x9A40, TGL), (0x9A49, TGL), (0x9A59, TGL), (0x9A60, TGL), (0x9A68, TGL), (0x9A70, TGL), (0x9A78, TGL),
        (0x9AC0, TGL), (0x9AC9, TGL), (0x9AD9, TGL), (0x9AF8, TGL),
        (0x4C80, RKL), (0x4C8A, RKL), (0x4C8B, RKL), (0x4C8C, RKL), (0x4C90, RKL), (0x4C9A, RKL),
        (0x4680, ADLS), (0x4682, ADLS), (0x4688, ADLS), (0x468A, ADLS), (0x468B, ADLS), (0x4690, ADLS),
        (0x4692, ADLS), (0x4693, ADLS),
        (0x46A0, ADLP), (0x46A1, ADLP), (0x46A2, ADLP), (0x46A3, ADLP), (0x46A6, ADLP), (0x46A8, ADLP),
        (0x46AA, ADLP), (0x462A, ADLP), (0x4626, ADLP), (0x4628, ADLP), (0x46B0, ADLP), (0x46B1, ADLP),
        (0x46B2, ADLP), (0x46B3, ADLP), (0x46C0, ADLP), (0x46C1, ADLP), (0x46C2, ADLP), (0x46C3, ADLP),
        (0x46D0, ADLN), (0x46D1, ADLN), (0x46D2, ADLN), (0x46D3, ADLN), (0x46D4, ADLN),
        (0xA780, RPLS), (0xA781, RPLS), (0xA782, RPLS), (0xA783, RPLS), (0xA788, RPLS), (0xA789, RPLS),
        (0xA78A, RPLS), (0xA78B, RPLS),
        (0xA7A0, RPLP), (0xA7A1, RPLP), (0xA7A8, RPLP), (0xA7A9, RPLP), (0xA720, RPLP), (0xA721, RPLP),
        (0xA7AA, RPLP), (0xA7AB, RPLP), (0xA7AC, RPLP), (0xA7AD, RPLP),
        (0x7D40, MTL), (0x7D45, MTL), (0x7D55, MTL), (0x7D60, MTL), (0x7DD5, MTL),
        (0x7D41, ARL), (0x7D51, ARL), (0x7D67, ARL), (0x7DD1, ARL),
        (0x6420, LNL), (0x64A0, LNL), (0x64B0, LNL),
    ]
};

/// A name for Intel graphics this driver does not start, by the device id
/// ranges in Linux's i915_pciids.h and xe_pciids.h.
pub fn other_name(device: u16) -> &'static str {
    match device {
        0x5690..=0x56cf => "Arc A-series (Alchemist)",
        0xe202..=0xe2ff => "Arc B-series (Battlemage)",
        0x0402..=0x0d2f => "HD Graphics (Haswell)",
        0x0152..=0x016a => "HD Graphics (Ivy Bridge)",
        0x0f30..=0x0f33 | 0x22b0..=0x22b3 => "HD Graphics (Bay Trail, Cherry Trail)",
        _ => "graphics",
    }
}

pub fn platform(device: u16) -> Option<Platform> {
    IDS.iter().find(|(id, _)| *id == device).map(|(_, p)| *p)
}

// ----------------------------------------------------------------------------
// Configuration space

/// The graphics control word (16 bits).
pub const GMCH_CTRL: u16 = 0x50;
/// Base of stolen memory: 32 bits before Gen11, 64 bits from Gen11 on.
pub const BDSM: u16 = 0x5C;
pub const BDSM_GEN11: u16 = 0xC0;

/// The size of the global GTT's page table (the "GTT stolen memory"),
/// from the graphics control word.
pub fn gsm_size(gmch_ctrl: u16) -> u64 {
    match (gmch_ctrl >> 6) & 3 {
        0 => 0,
        n => 1 << (20 + n),
    }
}

/// The size of the stolen memory the firmware gave the graphics.
pub fn stolen_size(gmch_ctrl: u16) -> u64 {
    let gms = (gmch_ctrl >> 8) as u64 & 0xFF;
    if gms < 0xF0 {
        gms * (32 << 20)
    } else {
        (gms - 0xF0 + 1) * (4 << 20)
    }
}

/// A global GTT entry mapping a page of system memory. From Meteor Lake on
/// the entry also says how the page is cached, and 0 is "in the GPU's own
/// cache": what the processor writes is shown only uncached (2; on Lunar
/// Lake 3, that `screen_pat` sets).
pub fn ggtt_pte(graphics: u32, phys: u64) -> u64 {
    (phys & 0x7F_FFFF_F000) | 1 | match graphics {
        20 => 3 << 52,
        13.. => 2 << 52,
        _ => 0,
    }
}

/// Lunar Lake's page attributes start with no uncached entry a GTT entry
/// can name: the register and value that make 3 one, in no cache. The other
/// entries stay as they are, the firmware's picture uses them.
pub fn screen_pat(graphics: u32) -> Option<(usize, u32)> {
    (graphics == 20).then_some((0x480C, 3 << 4 | 3 << 2))
}

/// The same for memory the render engine and the GuC share with the
/// processor: on Meteor Lake through the processor's caches (entry 3 of
/// the page attributes, `pat_setup`).
pub fn ggtt_pte_shared(graphics: u32, phys: u64) -> u64 {
    if graphics == 127 {
        (phys & 0x7F_FFFF_F000) | 1 | 3 << 52
    } else {
        ggtt_pte(graphics, phys)
    }
}

/// The physical page a global GTT entry maps, if it is present.
pub fn pte_page(pte: u64) -> Option<u64> {
    (pte & 1 != 0).then_some(pte & 0x7F_FFFF_F000)
}

// ----------------------------------------------------------------------------
// Registers (offsets in the first BAR)

pub mod reg {
    /// Base of the render engine's registers.
    pub const RCS_BASE: usize = 0x2000;
    pub const RING_TAIL: usize = 0x30;
    pub const RING_HEAD: usize = 0x34;
    pub const RING_START: usize = 0x38;
    pub const RING_CTL: usize = 0x3C;
    pub const RING_IPEHR: usize = 0x68;
    pub const RING_ACTHD: usize = 0x74;
    pub const RING_HWS_PGA: usize = 0x80;
    pub const RING_HWSTAM: usize = 0x98;
    pub const RING_MI_MODE: usize = 0x9C;
    pub const RING_RESET_CTL: usize = 0xD0;
    pub const RING_INSTDONE: usize = 0x6C;
    pub const RING_ELSP: usize = 0x230;
    pub const RING_EXECLIST_STATUS_LO: usize = 0x234;
    pub const RING_EXECLIST_STATUS_HI: usize = 0x238;
    pub const RING_CONTEXT_STATUS_PTR: usize = 0x3A0;
    pub const RING_MODE: usize = 0x29C;
    pub const RING_EXECLIST_SQ_LO: usize = 0x510;
    pub const RING_EXECLIST_SQ_HI: usize = 0x514;
    pub const RING_EXECLIST_CONTROL: usize = 0x550;
    pub const RING_TIMESTAMP: usize = 0x358;

    /// MI_MODE: the engine stops at the next command.
    pub const STOP_RING: u32 = 1 << 8;
    /// GFX_MODE before Gen11: execlists instead of the legacy ring.
    pub const GFX_RUN_LIST_ENABLE: u32 = 1 << 15;
    /// GFX_MODE from Gen11 on.
    pub const GEN11_GFX_DISABLE_LEGACY_MODE: u32 = 1 << 3;
    pub const RESET_CTL_REQUEST_RESET: u32 = 1 << 0;
    pub const RESET_CTL_READY_TO_RESET: u32 = 1 << 1;

    /// The GT's reset domains.
    pub const GDRST: usize = 0x941C;
    pub const GRDOM_RENDER: u32 = 1 << 1;

    pub const FORCEWAKE_RENDER: usize = 0xA278;
    pub const FORCEWAKE_ACK_RENDER: usize = 0x0D84;
    pub const FORCEWAKE_GT: usize = 0xA188;
    pub const FORCEWAKE_ACK_GT: usize = 0x13_0044;
    /// From Meteor Lake on.
    pub const FORCEWAKE_ACK_GT_127: usize = 0x0DFC;
    pub const FORCEWAKE_KERNEL: u32 = 1 << 0;

    /// Flushes the GPU's view of the global GTT after entries change.
    pub const GFX_FLSH_CNTL: usize = 0x10_1008;

    /// The frequencies the chip can run at, in units of 50 MHz.
    pub const RP_STATE_CAP: usize = 0x14_0000 + 0x5998;

    pub const GEN8_FUSE2: usize = 0x9120;
    pub const GEN11_EU_DISABLE: usize = 0x9134;
    pub const GEN11_GT_SLICE_ENABLE: usize = 0x9138;
    pub const GEN11_GT_SUBSLICE_DISABLE: usize = 0x913C;
    pub const GEN11_GT_VEBOX_VDBOX_DISABLE: usize = 0x9140;
    /// Meteor Lake: the banks of the L3.
    pub const FUSE4: usize = 0x9114;
    /// Where the timestamp's clock comes from.
    pub const RPM_CONFIG0: usize = 0x0D00;
    pub const CTC_MODE: usize = 0xA26C;
    pub const TIMESTAMP_OVERRIDE: usize = 0x4_4074;
    /// Meteor Lake: which unit reads of the per-unit registers go to, and
    /// the lock shared with the firmware.
    pub const MCR_LOCK: usize = 0x0FD0;
    /// Meteor Lake: 1 when the BIOS lets the driver reach the global GTT's
    /// entries where they are in memory, and where that is.
    pub const STOLEN_ACCESS: usize = 0x13_8914;
    pub const GSMBASE: usize = 0x10_8100;

    /// Display: per pipe, 0x1000 apart.
    pub const PIPESRC: usize = 0x6_001C;
    pub const TRANSCONF: usize = 0x7_0008;
    pub const PLANE_CTL: usize = 0x7_0180;
    pub const PLANE_STRIDE: usize = 0x7_0188;
    pub const PLANE_SIZE: usize = 0x7_0190;
    pub const PLANE_SURF: usize = 0x7_019C;
    pub const PLANE_POS: usize = 0x7_018C;
    pub const PLANE_OFFSET: usize = 0x7_01A4;
    pub const PIPE_STRIDE: usize = 0x1000;
    pub const PLANE_ENABLE: u32 = 1 << 31;
    pub const TRANSCONF_ENABLE: u32 = 1 << 31;
}

/// How a linear plane's surface must be aligned in the global GTT.
pub const PLANE_SURF_ALIGN: u64 = 256 << 10;
/// The widest stride a linear plane takes, in bytes.
pub const PLANE_MAX_STRIDE: u32 = 32 << 10;

/// A pipe the firmware left lit: its number and its size in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LitPipe {
    pub pipe: usize,
    pub width: u32,
    pub height: u32,
}

/// What one plane is set to: its registers' values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneSetting {
    pub pipe: usize,
    /// PLANE_STRIDE, in 64-byte units.
    pub stride: u32,
    /// PLANE_OFFSET: y << 16 | x, in pixels.
    pub offset: u32,
    /// PLANE_SIZE: (height - 1) << 16 | (width - 1).
    pub size: u32,
    pub surf: u32,
}

/// The planes that show `heads` (output index, x, y, width, height) of a
/// 32-bit framebuffer `width` pixels wide mapped at global GTT `surf`, on
/// the lit `pipes` (output n is `pipes[n]`). A head may be smaller than its
/// pipe (the rest stays black) but not larger: the driver does not change
/// modes. None when it cannot be shown.
pub fn plan_planes(pipes: &[LitPipe], width: u32, surf: u64, heads: &[(u32, u32, u32, u32, u32)]) -> Option<Vec<PlaneSetting>> {
    let pitch = width.checked_mul(4)?;
    if pitch == 0 || pitch > PLANE_MAX_STRIDE || !pitch.is_multiple_of(64) || !surf.is_multiple_of(PLANE_SURF_ALIGN) || surf > u32::MAX as u64 {
        return None;
    }
    let mut out: Vec<PlaneSetting> = Vec::new();
    for &(output, x, y, w, h) in heads {
        let p = pipes.get(output as usize)?;
        if w == 0 || h == 0 || w > p.width || h > p.height || x.checked_add(w)? > width || x > 0x1FFF || y > 0x1FFF {
            return None;
        }
        if out.iter().any(|s| s.pipe == p.pipe) {
            return None;
        }
        out.push(PlaneSetting { pipe: p.pipe, stride: pitch / 64, offset: y << 16 | x, size: (h - 1) << 16 | (w - 1), surf: surf as u32 });
    }
    Some(out)
}

/// Meteor Lake: the subslice (group, unit) reads of the per-unit registers
/// go to, from the fuses: one that exists, in a group whose number is also
/// a bank of the L3 that exists, so that one choice serves for both.
pub fn steering_127(subslices: u32, fuse4: u32) -> (u32, u32) {
    // Every bit of the fuse is two banks.
    let banks = (0..3).filter(|b| fuse4 >> (4 + b) & 1 != 0).fold(0u32, |m, b| m | 3 << (2 * b));
    let there = |n: &u32| subslices >> n & 1 != 0;
    let n = (0..32).filter(there).find(|n| banks >> (n / 4) & 1 != 0).or((0..32).find(there)).unwrap_or(0);
    (n / 4, n % 4)
}

/// Meteor Lake's timestamp frequency: divided from the display's reference
/// clock or, as on the others, from the crystal.
pub fn timestamp_hz_127(plat: &Platform, ctc_mode: u32, over: u32, rpm_config0: u32) -> u64 {
    if ctc_mode & 1 == 0 {
        return timestamp_hz(plat, rpm_config0);
    }
    ((over & 0x3FF) as u64 + 1) * 1_000_000 + 1_000_000 / ((over >> 12 & 0xF) as u64 + 1)
}

/// A masked register write: the upper half says which bits change.
pub const fn masked_enable(bits: u32) -> u32 {
    bits << 16 | bits
}

pub const fn masked_disable(bits: u32) -> u32 {
    bits << 16
}

// ----------------------------------------------------------------------------
// Commands

pub const MI_NOOP: u32 = 0;
pub const MI_USER_INTERRUPT: u32 = 0x02 << 23;
pub const MI_BATCH_BUFFER_END: u32 = 0x0A << 23;
const MI_LOAD_REGISTER_IMM: u32 = 0x22 << 23;
const MI_LRI_FORCE_POSTED: u32 = 1 << 12;
const MI_LRI_LRM_CS_MMIO: u32 = 1 << 19;
const MI_STORE_DATA_IMM: u32 = 0x20 << 23;
const MI_USE_GGTT: u32 = 1 << 22;
const MI_STORE_REGISTER_MEM: u32 = 0x24 << 23;

/// Stores `value` at global GTT address `addr` (4-byte aligned).
pub fn store_dword(addr: u32, value: u32) -> [u32; 4] {
    [MI_STORE_DATA_IMM | MI_USE_GGTT | 2, addr, 0, value]
}

/// Stores register `reg` at global GTT address `addr`.
pub fn store_register(reg: u32, addr: u32) -> [u32; 4] {
    [MI_STORE_REGISTER_MEM | MI_USE_GGTT | 2, reg, addr, 0]
}

const MI_BATCH_BUFFER_START: u32 = 0x31 << 23;
/// MI_BATCH_BUFFER_START: the address is in the context's own page tables.
const MI_BB_PPGTT: u32 = 1 << 8;

/// Stores `value` at `addr` in the context's own page tables.
pub fn store_dword_ppgtt(addr: u64, value: u32) -> [u32; 4] {
    [MI_STORE_DATA_IMM | 2, addr as u32, (addr >> 32) as u32, value]
}

/// Runs the batch buffer at `addr` in the context's own page tables.
pub fn batch_start(addr: u64) -> [u32; 3] {
    [MI_BATCH_BUFFER_START | MI_BB_PPGTT | 1, addr as u32, (addr >> 32) as u32]
}

/// An entry of the per-process page tables (any level): present, writable.
pub fn ppgtt_entry(phys: u64) -> u64 {
    (phys & 0x7F_FFFF_F000) | 3
}

/// What the entries of programs' pages say besides the address: on Meteor
/// Lake, page attribute 3 (the GPU looks into the processor's caches, so
/// that every mapping of a program's stays right).
pub fn page_attributes(plat: &Platform) -> u64 {
    if plat.graphics == 127 {
        3 << 3
    } else {
        0
    }
}

/// The four table indices (PML4, PDP, PD, PT) of a 48-bit address.
pub fn ppgtt_indices(addr: u64) -> [usize; 4] {
    [(addr >> 39) as usize & 511, (addr >> 30) as usize & 511, (addr >> 21) as usize & 511, (addr >> 12) as usize & 511]
}

// ----------------------------------------------------------------------------
// Contexts

/// Dwords of the register state, where the values the driver sets are.
pub mod ctx {
    pub const CONTEXT_CONTROL: usize = 0x03;
    pub const RING_HEAD: usize = 0x05;
    pub const RING_TAIL: usize = 0x07;
    pub const RING_START: usize = 0x09;
    pub const RING_CTL: usize = 0x0B;
    pub const BB_STATE: usize = 0x11;
    pub const INDIRECT_CTX: usize = 0x1B;
    pub const INDIRECT_CTX_OFFSET: usize = 0x1D;
    pub const TIMESTAMP: usize = 0x23;
    pub const PDP0_UDW: usize = 0x31;
    pub const PDP0_LDW: usize = 0x33;
}

/// The page of the context image the register state starts on; the first
/// is the per-process status page.
pub const LRC_STATE_PAGE: usize = 1;
/// Pages of a render engine context image (Gen12 needs 22 after the status
/// page; Gen9 and Gen11 fewer).
pub const LRC_PAGES: usize = 23;

const CTX_CTRL_ENGINE_CTX_RESTORE_INHIBIT: u32 = 1 << 0;
const CTX_CTRL_RS_CTX_ENABLE: u32 = 1 << 1;
const CTX_CTRL_ENGINE_CTX_SAVE_INHIBIT: u32 = 1 << 2;
const CTX_CTRL_INHIBIT_SYN_CTX_SWITCH: u32 = 1 << 3;
const RING_BB_PPGTT: u32 = 1 << 5;
const RING_VALID: u32 = 1;

/// What a context asks for besides its ring.
#[derive(Clone, Copy, Default)]
pub struct ContextSetup {
    /// The units to keep on (`units_request`).
    pub units: u32,
    /// The commands the engine runs while it switches to the context: their
    /// global GTT address and bytes (none on Gen11 and later).
    pub on_switch: (u32, u32),
}

/// The register state of a fresh render context: the ring context and the
/// page table pointers, laid out the way the engine saves them, with
/// everything else left to the engine (its restore is inhibited, so the
/// engine starts from its reset state).
pub fn lrc_state(plat: &Platform, ring: u32, ring_size: u32, tail: u32, pml4: u64, set: ContextSetup) -> Vec<u32> {
    let mut s = Vec::new();
    let lri = |n: usize, posted: bool| {
        let mut h = MI_LOAD_REGISTER_IMM | (2 * n as u32 - 1);
        if posted {
            h |= MI_LRI_FORCE_POSTED;
        }
        if plat.graphics >= 11 {
            h |= MI_LRI_LRM_CS_MMIO;
        }
        h
    };
    let base = reg::RCS_BASE as u32;
    s.push(MI_NOOP);
    let regs = plat.rcs_ring_regs();
    s.push(lri(regs.len(), true));
    for &r in regs {
        s.push(base + r as u32);
        s.push(0);
    }
    // Padding up to the second block, which always starts at dword 0x21.
    while s.len() < 0x21 {
        s.push(MI_NOOP);
    }
    s.push(lri(9, true));
    for r in [0x3a8u32, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270] {
        s.push(base + r);
        s.push(0);
    }
    // The units' power, in a block that always starts at dword 0x41.
    while s.len() < 0x41 {
        s.push(MI_NOOP);
    }
    if plat.graphics == 127 {
        s[0x36..0x3B].copy_from_slice(&[lri(2, true), base + 0x5A8, 0, base + 0x5AC, 0]);
    }
    s.extend_from_slice(&[lri(1, false), base + 0xC8, set.units]);
    s.push(if plat.graphics >= 11 { MI_BATCH_BUFFER_END | 1 } else { MI_BATCH_BUFFER_END });

    let mut ctl = masked_enable(CTX_CTRL_INHIBIT_SYN_CTX_SWITCH | CTX_CTRL_ENGINE_CTX_RESTORE_INHIBIT);
    if plat.graphics < 11 {
        ctl |= masked_disable(CTX_CTRL_ENGINE_CTX_SAVE_INHIBIT | CTX_CTRL_RS_CTX_ENABLE);
    }
    s[ctx::CONTEXT_CONTROL] = ctl;
    s[ctx::RING_HEAD] = 0;
    s[ctx::RING_TAIL] = tail;
    s[ctx::RING_START] = ring;
    s[ctx::RING_CTL] = ((ring_size - 4096) & 0x1F_F000) | RING_VALID;
    s[ctx::BB_STATE] = RING_BB_PPGTT;
    s[ctx::PDP0_UDW] = (pml4 >> 32) as u32;
    s[ctx::PDP0_LDW] = pml4 as u32;
    if plat.graphics < 11 && set.on_switch.1 != 0 {
        s[ctx::INDIRECT_CTX] = set.on_switch.0 | (set.on_switch.1 / 64);
        s[ctx::INDIRECT_CTX_OFFSET] = if plat.graphics == 8 { 0x17 << 6 } else { 0x26 << 6 };
    }
    s
}

/// R_PWR_CLK_STATE: Gen9 and later may leave units off unless a context asks
/// for all of them. `slices` and `subslices` are how many there are.
pub fn units_request(plat: &Platform, slices: u32, subslices: u32) -> u32 {
    const ENABLE: u32 = 1 << 31;
    const EIGHT_EUS: u32 = ENABLE | 8 << 4 | 8;
    let slice = |n: u32, shift: u32| ENABLE | 1 << 18 | n << shift;
    let subslice = ENABLE | 1 << 11 | subslices << 8;
    match plat.graphics {
        8 | 127 => 0,
        9 if matches!(plat.family, Family::Broxton | Family::GeminiLake) => EIGHT_EUS | if subslices > 1 { subslice } else { 0 },
        9 => EIGHT_EUS | if slices > 1 { slice(slices, 15) } else { 0 },
        // The subslices' field is too small: all of them are "two slices".
        11 if subslices > (subslices / 2).min(4) => EIGHT_EUS | slice(slices * 2, 12),
        11 => EIGHT_EUS | slice(slices, 12) | subslice,
        _ => slice(slices, 12),
    }
}

/// The commands Broadwell and Gen9 need at every context switch, a whole
/// number of cache lines: the coherent lines of the L3 written back, the
/// shared local memory cleared. `scratch` is a qword and `save` a dword in the
/// global GTT; `pool` for Broxton's with all three subslices.
pub fn on_switch(plat: &Platform, scratch: u32, save: u32, pool: bool) -> Vec<u32> {
    const L3SQCREG4: u32 = 0xB118;
    const GLOBAL: u32 = 1 << 22;
    let mut v = Vec::new();
    if plat.graphics >= 11 {
        return v;
    }
    v.push(MI_ARB_ON_OFF);
    v.extend_from_slice(&[0x24 << 23 | 2 | GLOBAL, L3SQCREG4, save, 0]);
    v.extend_from_slice(&[MI_LOAD_REGISTER_IMM | 1, L3SQCREG4, 0x4040_0000 | 1 << 21]);
    v.extend_from_slice(&[GFX_OP_PIPE_CONTROL, PC_CS_STALL | PC_DC_FLUSH, 0, 0, 0, 0]);
    v.extend_from_slice(&[0x29 << 23 | 2 | GLOBAL, L3SQCREG4, save, 0]);
    v.extend_from_slice(&[GFX_OP_PIPE_CONTROL, PC_FLUSH_L3 | PC_GLOBAL_GTT | PC_CS_STALL | PC_QW_WRITE, scratch, 0, 0, 0]);
    if plat.graphics == 9 {
        v.extend(load_registers(&[
            (0x7014, masked_disable(1 << 12)),
            (0x2088, masked_enable(1 << 1)),
            (0x2090, masked_enable(1 << 12)),
        ]));
        v.push(MI_NOOP);
        if pool {
            v.extend_from_slice(&[0x7005_0004, 1 << 31, 0x0077_7000, 0, 0, 0]);
        }
    }
    v.push(MI_ARB_ON_OFF | 1);
    while v.len() % 16 != 0 {
        v.push(MI_NOOP);
    }
    v
}

/// CONTEXT_CONTROL for the next submissions of a context the engine has
/// saved: it loads its state back.
pub fn context_control_restore(plat: &Platform) -> u32 {
    let mut ctl = masked_enable(CTX_CTRL_INHIBIT_SYN_CTX_SWITCH) | masked_disable(CTX_CTRL_ENGINE_CTX_RESTORE_INHIBIT);
    if plat.graphics < 11 {
        ctl |= masked_disable(CTX_CTRL_ENGINE_CTX_SAVE_INHIBIT | CTX_CTRL_RS_CTX_ENABLE);
    }
    ctl
}

/// The descriptor that submits a context: its image at global GTT address
/// `lrca`, with 4-level page tables, privileged (so it may use the global
/// GTT), with software id `id`.
pub fn descriptor(plat: &Platform, lrca: u32, id: u32) -> u64 {
    const VALID: u64 = 1;
    const ADDRESSING_64B: u64 = 3 << 3;
    const L3LLC_COHERENT: u64 = 1 << 5;
    const PRIVILEGE: u64 = 1 << 8;
    /// The normal priority, for the GuC.
    const NORMAL: u64 = 1 << 9;
    if plat.guc() {
        return VALID | ADDRESSING_64B | PRIVILEGE | NORMAL | (lrca as u64 & 0xFFFF_F000);
    }
    let low = VALID | ADDRESSING_64B | L3LLC_COHERENT | PRIVILEGE | (lrca as u64 & 0xFFFF_F000);
    if plat.graphics >= 11 {
        low | ((id as u64 & 0x7FF) << 37)
    } else {
        low | ((id as u64 & 0x1F_FFFF) << 32)
    }
}

/// The status page dword the engine writes its context switch events to,
/// and where it says how far it wrote.
pub fn csb_index(plat: &Platform) -> (usize, usize) {
    if plat.graphics >= 11 {
        (0x10, 0x2F)
    } else {
        (0x10, 0x1F)
    }
}

/// The units, subslices and frequencies, read from the fuses.
#[derive(Debug, PartialEq, Eq)]
pub struct Topology {
    pub slices: u32,
    pub subslices: u32,
    pub eus: u32,
}

/// Gen12: the enabled dual subslices and the disabled pairs of EUs.
pub fn topology_gen12(dss_enable: u32, eu_disable: u32) -> Topology {
    let dss = dss_enable.count_ones();
    let pairs = 8 - (eu_disable & 0xFF).count_ones();
    Topology { slices: 1, subslices: dss, eus: dss * pairs * 2 }
}

/// Gen11: one slice, subslices given as disabled, 8 EUs each.
pub fn topology_gen11(subslice_disable: u32, eu_disable: u32) -> Topology {
    let ss = 8 - (subslice_disable & 0xFF).count_ones();
    let eus = 8 - (eu_disable & 0xFF).count_ones();
    Topology { slices: 1, subslices: ss, eus: ss * eus }
}

/// Broadwell and Gen9: the enabled slices, the subslices each has, and the
/// disabled EUs, from FUSE2 (0x9120) and the three words from 0x9134 on.
/// Gives the slices' and the subslices' masks and the EUs of a subslice.
pub fn units_gen8(plat: &Platform, fuse2: u32, eu_disable: [u32; 3]) -> (u32, u32, u32) {
    let atom = matches!(plat.family, Family::Broxton | Family::GeminiLake);
    let slices = (fuse2 >> 25) & 7;
    let e = eu_disable;
    let (subslices, disabled) = if plat.graphics == 8 {
        // 24 bits a slice, one after the other.
        (!(fuse2 >> 21) & 7, [e[0] & 0xFF_FFFF, e[0] >> 24 | (e[1] & 0xFFFF) << 8, e[1] >> 16 | (e[2] & 0xFF) << 16])
    } else {
        (!(fuse2 >> 20) & if atom { 7 } else { 0xF }, e)
    };
    let (mut eus, mut count) = (0, 0);
    for s in (0..3).filter(|s| slices & (1 << s) != 0) {
        for ss in (0..4).filter(|ss| subslices & (1 << ss) != 0) {
            eus += 8 - ((disabled[s] >> (ss * 8)) & 0xFF).count_ones();
            count += 1;
        }
    }
    // One EU may be missing in some subslices: round up.
    (slices, subslices, eus.div_ceil(count.max(1)))
}

// ----------------------------------------------------------------------------
// Running programs' batches

impl Platform {
    /// Whether the GPU shares the processor's last-level cache (the Atom
    /// chips do not: they look into the processor's caches when the page
    /// attributes say so, except for the page tables).
    pub fn llc(&self) -> bool {
        !matches!(self.family, Family::Broxton | Family::GeminiLake | Family::ElkhartLake) && self.graphics <= 12
    }
}

/// The page attribute table: register writes that make PAT index 0 (the one
/// the page table entries use) cached write-back in the LLC, the others as
/// Linux sets them.
pub fn pat_setup(plat: &Platform) -> Vec<(usize, u32)> {
    const UC: u32 = 0;
    const WC: u32 = 1;
    const WT: u32 = 2;
    const WB: u32 = 3;
    const LLC: u32 = 1 << 2;
    const LLCELLC: u32 = 2 << 2;
    let age = |a: u32| a << 4;
    const SNOOP: u32 = 1 << 6;
    let screen = if plat.graphics == 8 { WT | LLCELLC } else { WB };
    match plat.graphics {
        9 if !plat.llc() => alloc::vec![(0x40E0, SNOOP), (0x40E4, SNOOP * 0x0101_0101)],
        8 | 9 => {
            let v: [u32; 8] = [WB | LLC, WC | LLCELLC, screen, UC, WB | LLCELLC, WB | LLCELLC | age(1), WB | LLCELLC | age(2), WB | LLCELLC | age(3)];
            let pack = |a: &[u32]| a.iter().enumerate().fold(0u32, |acc, (i, &x)| acc | x << (i * 8));
            alloc::vec![(0x40E0, pack(&v[..4])), (0x40E4, pack(&v[4..]))]
        }
        11 => {
            let v = [WB | LLC, WC | LLCELLC, screen, UC, WB | LLCELLC, WB | LLCELLC | age(1), WB | LLCELLC | age(2), WB | LLCELLC | age(3)];
            v.iter().enumerate().map(|(i, &x)| (0x40E0 + i * 4, x)).collect()
        }
        // Write-back, write-through, uncached, and write-back looking into
        // the processor's caches one way and both ways.
        127 => [0, 1 << 2, 3 << 2, 2, 3].iter().enumerate().map(|(i, &x)| (0x4800 + i * 4, x)).collect(),
        _ => [WB, WC, WT, UC, WB, WB, WB, WB].iter().enumerate().map(|(i, &x)| (0x4800 + i * 4, x)).collect(),
    }
}

/// The command streamer's timestamp frequency in Hz, from RPM_CONFIG0
/// (0xD00) on Gen11 and later; Broadwell counts at 12.5 MHz, Gen9 at 12
/// (its Atoms at 19.2).
pub fn timestamp_hz(plat: &Platform, rpm_config0: u32) -> u64 {
    if plat.graphics < 11 {
        return match plat.graphics {
            8 => 12_500_000,
            _ if !plat.llc() => 19_200_000,
            _ => 12_000_000,
        };
    }
    let crystal = match (rpm_config0 >> 3) & 7 {
        0 => 24_000_000,
        1 => 19_200_000,
        2 => 38_400_000,
        _ => 25_000_000,
    };
    crystal >> (3 - ((rpm_config0 >> 1) & 3))
}

const GFX_OP_PIPE_CONTROL: u32 = (3 << 29) | (3 << 27) | (2 << 24) | (6 - 2);
const PC_DEPTH_CACHE_FLUSH: u32 = 1 << 0;
const PC_STATE_CACHE_INVALIDATE: u32 = 1 << 2;
const PC_CONST_CACHE_INVALIDATE: u32 = 1 << 3;
const PC_VF_CACHE_INVALIDATE: u32 = 1 << 4;
const PC_DC_FLUSH: u32 = 1 << 5;
const PC_FLUSH_ENABLE: u32 = 1 << 7;
const PC_TEXTURE_CACHE_INVALIDATE: u32 = 1 << 10;
const PC_INSTRUCTION_CACHE_INVALIDATE: u32 = 1 << 11;
const PC_RENDER_TARGET_CACHE_FLUSH: u32 = 1 << 12;
const PC_DEPTH_STALL: u32 = 1 << 13;
const PC_QW_WRITE: u32 = 1 << 14;
const PC_TLB_INVALIDATE: u32 = 1 << 18;
const PC_CS_STALL: u32 = 1 << 20;
const PC_GLOBAL_GTT: u32 = 1 << 24;
const PC_FLUSH_L3: u32 = 1 << 27;
const PC_TILE_CACHE_FLUSH: u32 = 1 << 28;
const PC_COMMAND_CACHE_INVALIDATE: u32 = 1 << 29;
/// In the command's first dword, Gen12.
const PC0_HDC_PIPELINE_FLUSH: u32 = 1 << 9;
/// The same, Meteor Lake: the compression's cache.
const PC0_CCS_FLUSH: u32 = 1 << 13;
/// Meteor Lake wants an empty depth flush before every other flush.
const DEPTH_FLUSH_FIRST: [u32; 6] = [GFX_OP_PIPE_CONTROL, PC_DEPTH_CACHE_FLUSH, 0, 0, 0, 0];
const MI_ARB_ON_OFF: u32 = 0x08 << 23;
const MI_ARB_CHECK: u32 = 0x05 << 23;
const MI_LRI_MMIO_REMAP: u32 = 1 << 17;
/// MI_SEMAPHORE_WAIT, with a token, polling a register until it is equal.
const MI_SEMAPHORE_WAIT_REGISTER_EQUAL: u32 = 0x1C << 23 | 3 | 1 << 16 | 1 << 15 | 4 << 12;
/// The render engine's invalidation of the compression table's TLB.
const GEN12_AUX_INV: u32 = 0x4208;
/// MI_ARB_ON_OFF, on: the engine may switch contexts between commands.
pub const MI_ARB_ENABLE: u32 = (0x08 << 23) | 1;

/// Sets registers from the ring (at most 128 at once).
pub fn load_registers(list: &[(u32, u32)]) -> Vec<u32> {
    if list.is_empty() {
        return Vec::new();
    }
    let mut v = alloc::vec![MI_LOAD_REGISTER_IMM | (2 * list.len() as u32 - 1)];
    v.extend(list.iter().flat_map(|&(r, x)| [r, x]));
    v
}

/// Before a batch: invalidate the TLBs and the read caches (the TLB
/// invalidation needs a write after it: a qword at `scratch`, a global GTT
/// address).
pub fn invalidate(plat: &Platform, scratch: u32) -> Vec<u32> {
    let mut flags = PC_CS_STALL
        | PC_TLB_INVALIDATE
        | PC_INSTRUCTION_CACHE_INVALIDATE
        | PC_TEXTURE_CACHE_INVALIDATE
        | PC_VF_CACHE_INVALIDATE
        | PC_CONST_CACHE_INVALIDATE
        | PC_STATE_CACHE_INVALIDATE
        | PC_QW_WRITE
        | PC_GLOBAL_GTT;
    let mut v = Vec::new();
    if plat.graphics == 9 {
        // Gen9 wants an empty one before the vertex cache's invalidation.
        v.extend_from_slice(&[GFX_OP_PIPE_CONTROL, 0, 0, 0, 0, 0]);
    }
    if plat.graphics >= 11 {
        flags |= PC_COMMAND_CACHE_INVALIDATE;
    }
    if plat.graphics == 127 {
        v.extend_from_slice(&DEPTH_FLUSH_FIRST);
        let flush = PC_TILE_CACHE_FLUSH | PC_RENDER_TARGET_CACHE_FLUSH | PC_DEPTH_CACHE_FLUSH | PC_DEPTH_STALL | PC_DC_FLUSH;
        let flush = flush | PC_FLUSH_ENABLE | PC_QW_WRITE | PC_GLOBAL_GTT | PC_CS_STALL;
        v.extend_from_slice(&[GFX_OP_PIPE_CONTROL | PC0_HDC_PIPELINE_FLUSH | PC0_CCS_FLUSH, flush, scratch, 0, 0, 0]);
        v.extend_from_slice(&DEPTH_FLUSH_FIRST);
    }
    if plat.graphics >= 12 {
        // Without the parser reading ahead: it would see the old entries.
        v.push(MI_ARB_CHECK | 1 << 8 | 1);
    }
    v.extend_from_slice(&[GFX_OP_PIPE_CONTROL, flags, scratch, 0, 0, 0]);
    if plat.graphics >= 12 {
        // The table of compressed surfaces has a TLB of its own.
        v.extend_from_slice(&[MI_LOAD_REGISTER_IMM | MI_LRI_MMIO_REMAP | 1, GEN12_AUX_INV, 1]);
        v.extend_from_slice(&[MI_SEMAPHORE_WAIT_REGISTER_EQUAL, 0, GEN12_AUX_INV, 0, 0]);
        v.push(MI_ARB_CHECK | 1 << 8);
    }
    v
}

/// After a batch: write back the render caches, then store `seqno` at
/// global GTT address `addr` once everything before is done. Two commands:
/// all in one is not reliable on Kaby Lake.
pub fn flush_and_store(plat: &Platform, addr: u32, seqno: u32) -> Vec<u32> {
    let mut flags = PC_CS_STALL | PC_TLB_INVALIDATE | PC_RENDER_TARGET_CACHE_FLUSH | PC_DEPTH_CACHE_FLUSH | PC_DC_FLUSH;
    let mut first = GFX_OP_PIPE_CONTROL;
    if plat.graphics >= 11 {
        flags |= PC_TILE_CACHE_FLUSH;
    }
    if plat.graphics >= 12 {
        first |= PC0_HDC_PIPELINE_FLUSH;
        flags |= PC_FLUSH_ENABLE;
    }
    if plat.graphics == 12 {
        flags |= PC_FLUSH_L3 | PC_DEPTH_STALL;
    }
    let store = PC_FLUSH_ENABLE | PC_CS_STALL | PC_QW_WRITE | PC_GLOBAL_GTT;
    let mut v = Vec::new();
    if plat.graphics == 127 {
        v.extend_from_slice(&DEPTH_FLUSH_FIRST);
    }
    v.extend_from_slice(&[first, flags, 0, 0, 0, 0, GFX_OP_PIPE_CONTROL, store, addr, 0, seqno, 0]);
    v
}

/// Where per-process page tables live: what a [`Ppgtt`] needs of memory.
pub trait Tables {
    /// A zeroed page for a table: its physical address.
    fn alloc(&mut self) -> Option<u64>;
    fn read(&self, table: u64, index: usize) -> u64;
    fn write(&mut self, table: u64, index: usize, v: u64);
}

/// A 4-level per-process GTT (48-bit addresses), as the PML4's address.
pub struct Ppgtt {
    pub root: u64,
    /// `page_attributes`.
    pub attributes: u64,
}

impl Ppgtt {
    pub fn new(t: &mut impl Tables, attributes: u64) -> Option<Ppgtt> {
        Some(Ppgtt { root: t.alloc()?, attributes })
    }

    /// The page table holding `addr`'s entry, made if `make`.
    fn table(&self, t: &mut impl Tables, addr: u64, make: bool) -> Option<u64> {
        let idx = ppgtt_indices(addr);
        let mut table = self.root;
        for &i in &idx[..3] {
            let e = t.read(table, i);
            table = if e & 1 != 0 {
                e & 0x7F_FFFF_F000
            } else if make {
                let next = t.alloc()?;
                t.write(table, i, ppgtt_entry(next));
                next
            } else {
                return None;
            };
        }
        Some(table)
    }

    /// Maps `pages` from `addr` on (page aligned). False if out of memory.
    pub fn map(&self, t: &mut impl Tables, addr: u64, pages: &[u64]) -> bool {
        let mut table = None;
        for (n, &page) in pages.iter().enumerate() {
            let a = addr + n as u64 * 4096;
            let i = ppgtt_indices(a)[3];
            if i == 0 || table.is_none() {
                table = self.table(t, a, true);
            }
            let Some(pt) = table else { return false };
            t.write(pt, i, ppgtt_entry(page) | self.attributes);
        }
        true
    }

    /// The page `addr` maps, if any.
    pub fn lookup(&self, t: &mut impl Tables, addr: u64) -> Option<u64> {
        let pt = self.table(t, addr, false)?;
        let e = t.read(pt, ppgtt_indices(addr)[3]);
        (e & 1 != 0).then_some(e & 0x7F_FFFF_F000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_names() {
        assert_eq!(other_name(0x56a0), "Arc A-series (Alchemist)");
        assert_eq!(other_name(0xe20b), "Arc B-series (Battlemage)");
        assert_eq!(other_name(0x0416), "HD Graphics (Haswell)");
        assert_eq!(other_name(0x1234), "graphics");
    }

    #[test]
    fn known_ids() {
        assert_eq!(platform(0x9A49).unwrap().family, Family::TigerLake);
        assert_eq!(platform(0x46A6).unwrap().graphics, 12);
        assert_eq!(platform(0x3E92).unwrap().name(), "Coffee Lake");
        assert!(platform(0x7D55).is_some_and(|p| !p.execlists()));
        assert!(platform(0x1234).is_none());
        // No id twice.
        for (i, (a, _)) in IDS.iter().enumerate() {
            assert!(IDS[i + 1..].iter().all(|(b, _)| a != b), "{a:#x} twice");
        }
    }

    #[test]
    fn graphics_control_word() {
        // A typical Tiger Lake: GGMS 3 (8 MiB of entries), GMS 0x05 (160 MiB).
        let ctrl = 0x05C0;
        assert_eq!(gsm_size(ctrl), 8 << 20);
        assert_eq!(stolen_size(ctrl), 160 << 20);
        assert_eq!(stolen_size(0xF000), 4 << 20);
        assert_eq!(gsm_size(0), 0);
    }

    #[test]
    fn planes() {
        let pipes = [LitPipe { pipe: 0, width: 1920, height: 1080 }, LitPipe { pipe: 2, width: 2560, height: 1440 }];
        // Side by side: 3840 wide, the second monitor from x = 1920.
        let s = plan_planes(&pipes, 3840, 0x1000_0000, &[(0, 0, 0, 1920, 1080), (1, 1920, 0, 1920, 1080)]).unwrap();
        assert_eq!(s[0], PlaneSetting { pipe: 0, stride: 240, offset: 0, size: 1079 << 16 | 1919, surf: 0x1000_0000 });
        assert_eq!(s[1].pipe, 2);
        assert_eq!(s[1].offset, 1920);
        // Mirror: both show 0,0.
        let m = plan_planes(&pipes, 1920, 0x1000_0000, &[(0, 0, 0, 1920, 1080), (1, 0, 0, 1920, 1080)]).unwrap();
        assert_eq!(m[1].offset, 0);
        // Larger than the pipe, an unknown output, a misaligned surface, too wide.
        assert!(plan_planes(&pipes, 2560, 0x1000_0000, &[(0, 0, 0, 2560, 1440)]).is_none());
        assert!(plan_planes(&pipes, 1920, 0x1000_0000, &[(2, 0, 0, 1920, 1080)]).is_none());
        assert!(plan_planes(&pipes, 1920, 0x1000_1000, &[(0, 0, 0, 1920, 1080)]).is_none());
        assert!(plan_planes(&pipes, 3 * 3840, 0x1000_0000, &[(0, 0, 0, 1920, 1080)]).is_none());
    }

    #[test]
    fn ptes() {
        assert_eq!(ggtt_pte(12, 0x1234_5000), 0x1234_5001);
        assert_eq!(ggtt_pte(127, 0x1234_5000), 0x20_0000_1234_5001);
        assert_eq!(pte_page(ggtt_pte(127, 0x1234_5000)), Some(0x1234_5000));
        assert_eq!(ggtt_pte(20, 0x1234_5000), 0x30_0000_1234_5001);
        assert_eq!((screen_pat(20), screen_pat(127)), (Some((0x480C, 0x3C)), None));
        assert_eq!(pte_page(0x1234_5003), Some(0x1234_5000));
        assert_eq!(pte_page(0x1234_5000), None);
    }

    #[test]
    fn commands() {
        assert_eq!(store_dword(0x100, 7), [0x1040_0002, 0x100, 0, 7]);
        assert_eq!(store_register(0x2358, 0x80), [0x1240_0002, 0x2358, 0x80, 0]);
        assert_eq!(masked_enable(1 << 3), 0x0008_0008);
    }

    #[test]
    fn context_image_layout() {
        for dev in [0x1616u16, 0x1912, 0x8A52, 0x9A49] {
            let plat = platform(dev).unwrap();
            let s = lrc_state(&plat, 0x10_0000, 4 * 4096, 0x40, 0xABCD_E000, ContextSetup { units: 7, on_switch: (0x4400, 128) });
            assert_eq!(s[0x41..0x44], [s[0x41], 0x20C8, 7]);
            if plat.graphics < 11 {
                assert_eq!((s[0x1A], s[0x1B], s[0x1C]), (0x21C4, 0x4402, 0x21C8));
                assert_eq!(s[0x1D], if plat.graphics == 8 { 0x5C0 } else { 0x980 });
            }
            // The ring registers sit where the engine expects them.
            assert_eq!(s[ctx::CONTEXT_CONTROL - 1], 0x2244);
            assert_eq!(s[ctx::RING_HEAD - 1], 0x2034);
            assert_eq!(s[ctx::RING_TAIL - 1], 0x2030);
            assert_eq!(s[ctx::RING_START - 1], 0x2038);
            assert_eq!(s[ctx::RING_CTL - 1], 0x203C);
            assert_eq!(s[ctx::BB_STATE - 1], 0x2110);
            assert_eq!(s[ctx::TIMESTAMP - 1], 0x23A8);
            assert_eq!(s[ctx::PDP0_UDW - 1], 0x2274);
            assert_eq!(s[ctx::PDP0_LDW - 1], 0x2270);
            assert_eq!(s[ctx::RING_CTL], 0x3001);
            assert_eq!(s[ctx::PDP0_LDW], 0xABCD_E000);
            assert_eq!(s[ctx::RING_TAIL], 0x40);
            // LRI headers: the count of registers.
            assert_eq!(s[1] & 0xFF, 2 * plat.rcs_ring_regs().len() as u32 - 1);
            assert_eq!(s[0x21] & 0xFF, 17);
            assert_eq!(s[0x21] >> 23, 0x22);
            assert_eq!(*s.last().unwrap() >> 23, 0x0A);
        }
    }

    #[test]
    fn meteor_lake() {
        let mtl = platform(0x7D55).unwrap();
        let tgl = platform(0x9A49).unwrap();
        assert!(mtl.guc() && !mtl.execlists() && !mtl.llc() && !tgl.guc() && tgl.llc());
        // Memory shared with the processor: attribute 3.
        assert_eq!(ggtt_pte_shared(127, 0x1234_5678), 0x30_0000_1234_5001);
        assert_eq!(ggtt_pte_shared(12, 0x1234_5000), 0x1234_5001);
        assert_eq!((page_attributes(&mtl), page_attributes(&tgl)), (0x18, 0));
        assert_eq!(pat_setup(&mtl), [(0x4800, 0), (0x4804, 4), (0x4808, 0xC), (0x480C, 2), (0x4810, 3)]);
        // For the GuC: no number, normal priority.
        assert_eq!(descriptor(&mtl, 0x00FF_0000, 5), 0x00FF_0319);
        assert_eq!(units_request(&mtl, 1, 8), 0);

        let s = lrc_state(&mtl, 0x10_0000, 4 * 4096, 0x40, 0xABCD_E000, ContextSetup { units: 0, on_switch: (0, 0) });
        assert_eq!(s[1] & 0xFF, 2 * 15 - 1);
        assert_eq!((s[ctx::RING_TAIL - 1], s[ctx::RING_TAIL], s[ctx::BB_STATE - 1]), (0x2030, 0x40, 0x2110));
        assert_eq!((s[ctx::TIMESTAMP - 1], s[ctx::PDP0_LDW]), (0x23A8, 0xABCD_E000));
        assert_eq!(s[0x36..0x3B], [0x1108_1003, 0x25A8, 0, 0x25AC, 0]);
        let s = lrc_state(&tgl, 0x10_0000, 4 * 4096, 0x40, 0xABCD_E000, ContextSetup { units: 0, on_switch: (0, 0) });
        assert_eq!(s[0x36], 0);

        // Depth flush, all the caches with the compression's, depth flush.
        const DEPTH: [u32; 6] = [0x7A00_0004, 1, 0, 0, 0, 0];
        let v = invalidate(&mtl, 0x80);
        assert_eq!(v[..6], DEPTH);
        assert_eq!(v[6..12], [0x7A00_2204, 0x1110_70A1, 0x80, 0, 0, 0]);
        assert_eq!(v[12..18], DEPTH);
        assert_eq!(v[18..], invalidate(&tgl, 0x80));
        let (f, t) = (flush_and_store(&mtl, 0x80, 9), flush_and_store(&tgl, 0x80, 9));
        assert_eq!(f[..6], DEPTH);
        assert_eq!((f[6], f[7] | 1 << 27 | 1 << 13), (t[0], t[1]));
        assert_eq!(f[7] & (1 << 27 | 1 << 13), 0);
        assert_eq!(f[8..], t[2..]);

        // Subslices 0 to 3 are off, and so are banks 0 and 1 of the L3.
        assert_eq!(steering_127(0xFF0, 0x70), (1, 0));
        assert_eq!(steering_127(0xFFF, 0x60), (2, 0));
        assert_eq!(steering_127(0x040, 0x40), (1, 2));
        assert_eq!(steering_127(0, 0), (0, 0));

        assert_eq!(timestamp_hz_127(&mtl, 0, 0, (2 << 3) | (2 << 1)), 19_200_000);
        // 38.4 MHz from the display's: 37 + 1, and 2 fifths.
        assert_eq!(timestamp_hz_127(&mtl, 1, 37 | 4 << 12, 0), 38_200_000);
        // Two halves of 64 EUs: every bit of the fuse is a pair.
        let t = topology_gen12(0xFF, !0xFFu32);
        assert_eq!((t.subslices, t.eus), (8, 128));
    }

    #[test]
    fn descriptors() {
        let tgl = platform(0x9A49).unwrap();
        let d = descriptor(&tgl, 0x00FF_0000, 1);
        assert_eq!(d as u32, 0x00FF_0000 | 0x139);
        assert_eq!(d >> 37, 1);
        let skl = platform(0x1916).unwrap();
        assert_eq!(descriptor(&skl, 0x1000, 5) >> 32, 5);
    }

    #[test]
    fn ppgtt() {
        assert_eq!(ppgtt_indices(0x10000), [0, 0, 0, 16]);
        assert_eq!(ppgtt_indices(0x0000_8040_2010_3000), [256, 256, 256, 259]);
        assert_eq!(ppgtt_entry(0x5000), 0x5003);
        assert_eq!(batch_start(0x10000), [0x1880_0101, 0x10000, 0]);
        assert_eq!(store_dword_ppgtt(0x2_0000_0040, 9), [0x1000_0002, 0x40, 2, 9]);
    }

    #[test]
    fn units_and_switches() {
        let [bdw, skl, bxt, icl, tgl] = [0x1616, 0x1912, 0x5A84, 0x8A52, 0x9A49].map(|d| platform(d).unwrap());
        assert_eq!(units_request(&bdw, 2, 3), 0);
        assert_eq!(units_request(&skl, 1, 3), 0x8000_0088);
        assert_eq!(units_request(&skl, 2, 3), 0x8005_0088);
        assert_eq!(units_request(&bxt, 1, 3), 0x8000_0B88);
        assert_eq!(units_request(&icl, 1, 8), 0x8004_2088);
        assert_eq!(units_request(&tgl, 1, 6), 0x8004_1000);
        for p in [&bdw, &skl, &bxt] {
            let v = on_switch(p, 0x220, 0x228, true);
            assert!(v.len() % 16 == 0 && v.len() <= 64);
            assert_eq!(v[..5], [0x0400_0000, 0x1240_0002, 0xB118, 0x228, 0]);
            assert!(v.contains(&0x0400_0001));
        }
        assert!(on_switch(&tgl, 0, 0, false).is_empty());
    }

    #[test]
    fn topologies() {
        // Tiger Lake GT2: 6 dual subslices, 16 EUs each.
        assert_eq!(topology_gen12(0x3F, 0), Topology { slices: 1, subslices: 6, eus: 96 });
        assert_eq!(topology_gen11(0xF0, 0), Topology { slices: 1, subslices: 4, eus: 32 });
        // Skylake GT2: the fourth subslice off. GT3: two slices, one EU off.
        let skl = platform(0x1916).unwrap();
        assert_eq!(units_gen8(&skl, 1 << 25 | 1 << 23, [0xFF00_0000, 0, 0]), (1, 7, 8));
        assert_eq!(units_gen8(&skl, 3 << 25 | 1 << 23, [0, 1, 0]), (3, 7, 8));
        // Broadwell GT1: two subslices of 6 EUs; GT3: the second slice's EUs
        // across two words.
        let bdw = platform(0x1606).unwrap();
        assert_eq!(units_gen8(&bdw, 1 << 25 | 1 << 23, [0x00FF_C0C0, 0, 0]), (1, 3, 6));
        assert_eq!(units_gen8(&bdw, 3 << 25, [0xC000_0000 | 0xC0_C0C0, 0xC0C0, 0]), (3, 7, 6));
    }

    struct Mem(alloc::collections::BTreeMap<u64, [u64; 512]>);

    impl Tables for Mem {
        fn alloc(&mut self) -> Option<u64> {
            let p = (self.0.len() as u64 + 1) << 12;
            self.0.insert(p, [0; 512]);
            Some(p)
        }
        fn read(&self, table: u64, index: usize) -> u64 {
            self.0[&table][index]
        }
        fn write(&mut self, table: u64, index: usize, v: u64) {
            self.0.get_mut(&table).unwrap()[index] = v;
        }
    }

    #[test]
    fn page_tables() {
        let mut m = Mem(Default::default());
        let vm = Ppgtt::new(&mut m, 0).unwrap();
        // Across a page table boundary (2 MiB) and high in the space.
        let base = 0x7FFF_001F_E000u64;
        assert!(vm.map(&mut m, base, &[0xA000, 0xB000, 0xC000, 0xD000]));
        assert_eq!(vm.lookup(&mut m, base), Some(0xA000));
        assert_eq!(vm.lookup(&mut m, base + 0x3000), Some(0xD000));
        assert_eq!(vm.lookup(&mut m, base + 0x4000), None);
        assert_eq!(vm.lookup(&mut m, 0x1000), None);
        // PML4, PDP, PD, then two page tables.
        assert_eq!(m.0.len(), 5);
        // With attributes the page found is the same, and every page has them.
        let mut n = Mem(Default::default());
        let with = Ppgtt::new(&mut n, 0x18).unwrap();
        assert!(with.map(&mut n, 0x5000, &[0xA000]));
        assert_eq!(with.lookup(&mut n, 0x5000), Some(0xA000));
        assert_eq!(n.0.values().map(|t| t[5]).max(), Some(0xA01B));
        // Mapping again changes entries only.
        assert!(vm.map(&mut m, base + 0x1000, &[0xE000]));
        assert_eq!(vm.lookup(&mut m, base + 0x1000), Some(0xE000));
        assert_eq!(m.0.len(), 5);
    }

    #[test]
    fn batch_commands() {
        let tgl = platform(0x9A49).unwrap();
        let skl = platform(0x1916).unwrap();
        let bdw = platform(0x1616).unwrap();
        assert_eq!(invalidate(&bdw, 0x80).len(), 6);
        assert_eq!(invalidate(&bdw, 0x80)[..3], [0x7A00_0004, 0x0114_4C1C, 0x80]);
        assert_eq!(invalidate(&skl, 0x80)[1], 0);
        assert_eq!(invalidate(&skl, 0x80)[7], 0x0114_4C1C);
        let t = invalidate(&tgl, 0x80);
        assert_eq!((t[0], t[2], t[7], t[8]), (0x0280_0101, 0x2114_4C1C, 0x1102_0001, 0x4208));
        assert_eq!((t[10], *t.last().unwrap()), (0x0E01_C003, 0x0280_0100));
        let f = flush_and_store(&tgl, 0x200, 5);
        assert_eq!(f[..2], [0x7A00_0204, 0x1814_30A1]);
        assert_eq!(f[6..], [0x7A00_0004, 0x0110_4080, 0x200, 0, 5, 0]);
        assert_eq!(flush_and_store(&skl, 0x200, 5)[1], 0x0014_1021);
        assert_eq!(load_registers(&[(0x7034, 1), (0x7020, 2)]), [0x1100_0003, 0x7034, 1, 0x7020, 2]);
        assert!(load_registers(&[]).is_empty());
        assert_eq!(timestamp_hz(&bdw, 0), 12_500_000);
        assert_eq!(timestamp_hz(&platform(0x5A84).unwrap(), 0), 19_200_000);
        assert_eq!(bdw.mesa(), ("iris", "hasvk"));
        // Tiger Lake: 19.2 MHz crystal, no divider shift (3).
        assert_eq!(timestamp_hz(&tgl, (1 << 3) | (3 << 1)), 19_200_000);
        assert_eq!(timestamp_hz(&tgl, (2 << 3) | (2 << 1)), 19_200_000);
        assert_eq!(timestamp_hz(&skl, 0), 12_000_000);
        assert_eq!(pat_setup(&tgl)[0], (0x4800, 3));
        assert_eq!(pat_setup(&skl)[0], (0x40E0, 0x0003_0907));
        assert_eq!(pat_setup(&bdw)[0], (0x40E0, 0x000A_0907));
        assert_eq!(pat_setup(&platform(0x5A84).unwrap()), [(0x40E0, 0x40), (0x40E4, 0x4040_4040)]);
        assert_eq!(pat_setup(&platform(0x8A52).unwrap()).len(), 8);
        assert!(tgl.llc() && !platform(0x4E61).unwrap().llc());
    }
}
