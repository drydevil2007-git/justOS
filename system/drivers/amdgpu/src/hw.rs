//! What the amdgpu driver knows about AMD's RDNA1 and RDNA2 chips, kept free of
//! hardware access so that it is tested on the build machine: the device
//! table, the IP discovery table, the firmware headers, the commands of the
//! platform security processor (PSP) and the packets of the SDMA engine.
//!
//! Every layout here follows Linux's amdgpu driver (`amdgpu_ucode.h`,
//! `psp_gfx_if.h`, `discovery.h`, `navi10_sdma_pkt_open.h` and the register
//! headers of GC 10.3, MP0 11.0, NBIO 2.3, MMHUB 2.0 and HDP 5.0).

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod atom;
mod audio;
pub mod dcn;
pub mod dcn_out;
pub mod dcn_regs;
mod dce;
mod dce_pll;
mod hub;
#[path = "../../intelgpu/src/mst.rs"]
pub mod mst;
#[cfg(test)]
#[path = "../../intelgpu/src/mst_fake.rs"]
mod mst_fake;
pub mod dmub;
#[cfg(test)]
mod dcn_test;
#[allow(dead_code)]
#[path = "../../intelgpu/src/monitor.rs"]
pub mod monitor;
pub mod gc090;
pub mod gc101;
pub mod gc103;
pub mod gc110;
pub mod gfx;

use alloc::vec::Vec;

// ----------------------------------------------------------------------------
// The chips

/// The RDNA2 chips: cards (Navi 2x), then graphics inside a processor; the
/// RDNA1 cards (Navi 1x); RDNA3; and the last GCN, Vega, cards first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Chip {
    /// Navi 21: RX 6800, 6800 XT, 6900 XT, 6950 XT, PRO W6800.
    SiennaCichlid,
    /// Navi 22: RX 6700, 6700 XT, 6750 XT, 6800M.
    NavyFlounder,
    /// Navi 23: RX 6600, 6600 XT, 6650 XT, PRO W6600.
    DimgreyCavefish,
    /// Navi 24: RX 6400, 6500 XT, PRO W6400.
    BeigeGoby,
    /// Inside the processor of the Steam Deck.
    VanGogh,
    /// Radeon 660M and 680M, inside the Ryzen 6000 and 7035.
    Rembrandt,
    /// Inside the desktop Ryzen 7000 and 9000.
    Raphael,
    /// Radeon 610M, inside the Ryzen 7020.
    Mendocino,
    /// RX 5600, 5700, 5700 XT, PRO W5700.
    Navi10,
    /// PRO 5600M and V520.
    Navi12,
    /// RX 5300, 5500, 5500 XT, PRO W5500.
    Navi14,
    /// RX 7900 GRE, 7900 XT, 7900 XTX, PRO W7800, W7900.
    Navi31,
    /// RX 7700 XT, 7800 XT, PRO W7700.
    Navi32,
    /// RX 7600, 7600 XT, 7700S, PRO W7500, W7600.
    Navi33,
    /// Radeon 760M and 780M, inside the Ryzen 7040, 8040 and 8000G.
    Phoenix,
    /// Radeon 740M, inside the smaller of the same Ryzen.
    Phoenix2,
    /// Radeon 880M and 890M, inside the Ryzen AI 9 (GC 11.5).
    Strix,
    /// RX Vega 56 and 64, Vega Frontier Edition, PRO WX 8200 and 9100.
    Vega10,
    /// PRO Vega 16 and 20.
    Vega12,
    /// Radeon VII, PRO Vega II, Instinct MI50 and MI60.
    Vega20,
    /// Inside the Ryzen 2000 with graphics.
    Raven,
    /// Inside the Athlon 3000 and the smallest Ryzen of then.
    Raven2,
    /// Inside the Ryzen 3000 with graphics.
    Picasso,
    /// Inside the Ryzen 4000 and some 5000 with graphics.
    Renoir,
    /// Inside the Ryzen 5000 with graphics and the 7030.
    Cezanne,
}

/// The chip whose graphics block, by the discovery table, is `gc`.
pub fn chip_of(gc: (u8, u8, u8)) -> Option<Chip> {
    use Chip::*;
    let (10, 3, step) = gc else {
        return match gc {
            (10, 1, 10) => Some(Navi10),
            (10, 1, 2) => Some(Navi12),
            (10, 1, 1) => Some(Navi14),
            (11, 0, 0) => Some(Navi31),
            (11, 0, 1) => Some(Phoenix),
            (11, 0, 2) => Some(Navi33),
            (11, 0, 3) => Some(Navi32),
            (11, 0, 4) => Some(Phoenix2),
            (11, 5, 0) => Some(Strix),
            (9, 0, 1) => Some(Vega10),
            (9, 2, 1) => Some(Vega12),
            (9, 4, 0) => Some(Vega20),
            (9, 1, 0) => Some(Raven),
            (9, 2, 2) => Some(Raven2),
            (9, 3, 0) => Some(Renoir),
            _ => None,
        };
    };
    [SiennaCichlid, VanGogh, NavyFlounder, Rembrandt, DimgreyCavefish, BeigeGoby, Raphael, Mendocino].get(step as usize).copied()
}

/// The chip behind an AMD PCI device ID, from Linux's `amdgpu_drv.c`.
pub fn chip(device: u16) -> Option<Chip> {
    use Chip::*;
    Some(match device {
        0x73a0 | 0x73a1 | 0x73a2 | 0x73a3 | 0x73a5 | 0x73a8 | 0x73a9 | 0x73ab | 0x73ac | 0x73ad | 0x73ae | 0x73af | 0x73bf => {
            SiennaCichlid
        }
        0x73c0 | 0x73c1 | 0x73c3 | 0x73da | 0x73db | 0x73dc | 0x73dd | 0x73de | 0x73df => NavyFlounder,
        0x73e0 | 0x73e1 | 0x73e2 | 0x73e3 | 0x73e8 | 0x73e9 | 0x73ea | 0x73eb | 0x73ec | 0x73ed | 0x73ef | 0x73ff => {
            DimgreyCavefish
        }
        0x7420 | 0x7421 | 0x7422 | 0x7423 | 0x7424 | 0x743f => BeigeGoby,
        0x7310 | 0x7312 | 0x7318 | 0x7319 | 0x731a | 0x731b | 0x731e | 0x731f => Navi10,
        0x7360 | 0x7362 => Navi12,
        0x7340 | 0x7341 | 0x7347 | 0x734f => Navi14,
        _ => return None,
    })
}

impl Chip {
    /// The same chip, told by its PCI device from those with the same graphics
    /// block.
    pub fn refine(self, device: u32) -> Chip {
        match (self, device) {
            (Chip::Raven, 0x15d8) => Chip::Picasso,
            (Chip::Renoir, 0x15e7 | 0x1638) => Chip::Cezanne,
            _ => self,
        }
    }

    /// The code name, which is also the prefix of its firmware files.
    pub fn fw_name(self) -> &'static str {
        match self {
            Chip::SiennaCichlid => "sienna_cichlid",
            Chip::NavyFlounder => "navy_flounder",
            Chip::DimgreyCavefish => "dimgrey_cavefish",
            Chip::BeigeGoby => "beige_goby",
            Chip::VanGogh => "vangogh",
            Chip::Rembrandt => "yellow_carp",
            Chip::Raphael => "gc_10_3_6",
            Chip::Mendocino => "gc_10_3_7",
            Chip::Navi10 => "navi10",
            Chip::Navi12 => "navi12",
            Chip::Navi14 => "navi14",
            Chip::Navi31 => "gc_11_0_0",
            Chip::Navi32 => "gc_11_0_3",
            Chip::Navi33 => "gc_11_0_2",
            Chip::Phoenix => "gc_11_0_1",
            Chip::Phoenix2 => "gc_11_0_4",
            Chip::Strix => "gc_11_5_0",
            Chip::Vega10 => "vega10",
            Chip::Vega12 => "vega12",
            Chip::Vega20 => "vega20",
            Chip::Raven => "raven",
            Chip::Raven2 => "raven2",
            Chip::Picasso => "picasso",
            Chip::Renoir => "renoir",
            Chip::Cezanne => "green_sardine",
        }
    }

    /// Whether it is of the first generation of RDNA (GC 10.1).
    pub fn first(self) -> bool {
        matches!(self, Chip::Navi10 | Chip::Navi12 | Chip::Navi14)
    }

    /// Whether it is of the third generation of RDNA (GC 11).
    pub fn third(self) -> bool {
        matches!(self, Chip::Navi31 | Chip::Navi32 | Chip::Navi33 | Chip::Phoenix | Chip::Phoenix2 | Chip::Strix)
    }

    /// Whether it is a Vega (GC 9).
    pub fn ninth(self) -> bool {
        use Chip::*;
        matches!(self, Vega10 | Vega12 | Vega20 | Raven | Raven2 | Picasso | Renoir | Cezanne)
    }

    /// Where its graphics engine has a register of `gc103.rs`.
    pub fn place(self, reg: gc103::Reg) -> gc103::Reg {
        if self.first() {
            gc101::place(reg)
        } else if self.third() {
            gc110::place(self, reg)
        } else if self.ninth() {
            gc090::place(reg)
        } else {
            reg
        }
    }

    /// What ends the names of its command processors' firmware files: the
    /// Navi 14 cards take another set, but for the later RX 5500.
    pub fn cp_suffix(self, device: u32, revision: u32) -> &'static str {
        if self == Chip::Navi14 && !(device == 0x7340 && revision != 0) { "_wks" } else { "" }
    }

    /// What ends the name of its RLC's firmware file, by the PCI revision and
    /// the version of the power manager's firmware, where that is running.
    pub fn rlc_suffix(self, revision: u32, smu: u32) -> &'static str {
        match self {
            Chip::Navi31 if revision == 0xce => "rlc_1",
            // In a desktop's socket.
            Chip::Picasso if matches!(revision, 0xc8..=0xcf | 0xd8..=0xdf) => "rlc_am4",
            Chip::Raven if smu >= 0x4_1e2b => "kicker_rlc",
            _ => "rlc",
        }
    }

    /// The file of its SDMA engine's firmware.
    pub fn sdma_fw(self) -> &'static str {
        match self {
            Chip::SiennaCichlid => "sienna_cichlid_sdma",
            Chip::NavyFlounder => "navy_flounder_sdma",
            Chip::DimgreyCavefish => "dimgrey_cavefish_sdma",
            Chip::BeigeGoby => "beige_goby_sdma",
            Chip::VanGogh => "vangogh_sdma",
            Chip::Rembrandt => "yellow_carp_sdma",
            Chip::Raphael => "sdma_5_2_6",
            Chip::Mendocino => "sdma_5_2_7",
            Chip::Navi10 => "navi10_sdma",
            Chip::Navi12 => "navi12_sdma",
            Chip::Navi14 => "navi14_sdma",
            Chip::Navi31 => "sdma_6_0_0",
            Chip::Navi32 => "sdma_6_0_3",
            Chip::Navi33 => "sdma_6_0_2",
            Chip::Phoenix | Chip::Phoenix2 => "sdma_6_0_1",
            Chip::Strix => "sdma_6_1_0",
            Chip::Vega10 => "vega10_sdma",
            Chip::Vega12 => "vega12_sdma",
            Chip::Vega20 => "vega20_sdma",
            Chip::Raven => "raven_sdma",
            Chip::Raven2 => "raven2_sdma",
            Chip::Picasso => "picasso_sdma",
            Chip::Renoir => "renoir_sdma",
            Chip::Cezanne => "green_sardine_sdma",
        }
    }

    /// Whether it is inside a processor: its video memory is a part of the
    /// computer's, and the computer's firmware starts its security processor.
    pub fn inside(self) -> bool {
        use Chip::*;
        matches!(self, VanGogh | Rembrandt | Raphael | Mendocino | Phoenix | Phoenix2 | Strix | Raven | Raven2 | Picasso | Renoir | Cezanne)
    }

    /// Whether its L2 translation cache wants to know the missing arrays.
    pub fn bypasses(self) -> bool {
        matches!(self, Chip::VanGogh | Chip::Rembrandt)
    }

    /// The upper and lower halves of the 100 MHz clock every timestamp counts
    /// (SMUIO segment 1); none where the RLC counts them, from GC 9's reference
    /// clock. `smuio`: that block's version.
    pub fn clock(self, smuio: (u8, u8, u8)) -> Option<(u32, u32)> {
        Some(match self {
            _ if self.third() && smuio >= (15, 0, 0) => (0x30, 0x31),
            Chip::VanGogh | Chip::Rembrandt | Chip::Mendocino | Chip::Renoir | Chip::Cezanne => (0x25, 0x26),
            Chip::Raphael => (0x2d, 0x2e),
            _ if self.third() => (0x2d, 0x2e),
            _ if self.ninth() => return None,
            _ => (0x102, 0x103),
        })
    }

    /// AMD's number for its family (`amdgpu_drm.h`).
    pub fn family(self) -> u32 {
        match self {
            Chip::VanGogh => 144,
            Chip::Rembrandt => 146,
            Chip::Raphael => 149,
            Chip::Mendocino => 151,
            Chip::Navi31 | Chip::Navi32 | Chip::Navi33 => 145,
            Chip::Phoenix | Chip::Phoenix2 => 148,
            Chip::Strix => 150,
            Chip::Vega10 | Chip::Vega12 | Chip::Vega20 => 141,
            _ if self.ninth() => 142,
            _ => 143,
        }
    }

    /// The revision programs tell it by, from the chip's own (`nv.c`,
    /// `soc21.c`, `soc15.c`).
    pub fn external_revision(self, device: u32, revision: u32) -> u32 {
        match self {
            Chip::Rembrandt if device == 0x1681 => 0x20,
            Chip::SiennaCichlid => revision + 0x28,
            Chip::NavyFlounder => revision + 0x32,
            Chip::DimgreyCavefish => revision + 0x3c,
            Chip::BeigeGoby => revision + 0x46,
            Chip::Navi12 => revision + 0xa,
            Chip::Navi14 => revision + 0x14,
            Chip::Navi33 => revision + 0x10,
            Chip::Navi32 => revision + 0x20,
            Chip::Phoenix2 => revision + 0x80,
            Chip::Strix if revision != 0 => revision + 0x10,
            Chip::Vega10 => 1,
            Chip::Vega12 => revision + 0x14,
            Chip::Vega20 => revision + 0x28,
            Chip::Raven if revision == 1 => 0x21,
            Chip::Raven2 => revision + 0x79,
            Chip::Picasso => revision + 0x41,
            Chip::Renoir => revision + 0x91,
            Chip::Cezanne => revision + 0xa1,
            _ => revision + 1,
        }
    }

    pub fn navi(self) -> &'static str {
        match self {
            Chip::SiennaCichlid => "Navi 21",
            Chip::NavyFlounder => "Navi 22",
            Chip::DimgreyCavefish => "Navi 23",
            Chip::BeigeGoby => "Navi 24",
            Chip::VanGogh => "Van Gogh",
            Chip::Rembrandt => "Rembrandt",
            Chip::Raphael => "Raphael",
            Chip::Mendocino => "Mendocino",
            Chip::Navi10 => "Navi 10",
            Chip::Navi12 => "Navi 12",
            Chip::Navi14 => "Navi 14",
            Chip::Navi31 => "Navi 31",
            Chip::Navi32 => "Navi 32",
            Chip::Navi33 => "Navi 33",
            Chip::Phoenix => "Phoenix",
            Chip::Phoenix2 => "Phoenix 2",
            Chip::Strix => "Strix Point",
            Chip::Vega10 => "Vega 10",
            Chip::Vega12 => "Vega 12",
            Chip::Vega20 => "Vega 20",
            Chip::Raven => "Raven",
            Chip::Raven2 => "Raven 2",
            Chip::Picasso => "Picasso",
            Chip::Renoir => "Renoir",
            Chip::Cezanne => "Cezanne",
        }
    }

    pub fn cards(self) -> &'static str {
        match self {
            Chip::SiennaCichlid => "Radeon RX 6800/6900",
            Chip::NavyFlounder => "Radeon RX 6700",
            Chip::DimgreyCavefish => "Radeon RX 6600",
            Chip::BeigeGoby => "Radeon RX 6400/6500",
            Chip::VanGogh => "Radeon graphics of the Steam Deck",
            Chip::Rembrandt => "Radeon 660M/680M",
            Chip::Raphael => "Radeon graphics of the Ryzen 7000/9000",
            Chip::Mendocino => "Radeon 610M",
            Chip::Navi10 => "Radeon RX 5600/5700",
            Chip::Navi12 => "Radeon PRO 5600M",
            Chip::Navi14 => "Radeon RX 5300/5500",
            Chip::Navi31 => "Radeon RX 7900",
            Chip::Navi32 => "Radeon RX 7700/7800",
            Chip::Navi33 => "Radeon RX 7600",
            Chip::Phoenix => "Radeon 760M/780M",
            Chip::Phoenix2 => "Radeon 740M",
            Chip::Strix => "Radeon 880M/890M",
            Chip::Vega10 => "Radeon RX Vega 56/64",
            Chip::Vega12 => "Radeon PRO Vega 16/20",
            Chip::Vega20 => "Radeon VII",
            Chip::Raven => "Radeon Vega graphics of the Ryzen 2000",
            Chip::Raven2 => "Radeon Vega 3",
            Chip::Picasso => "Radeon Vega graphics of the Ryzen 3000",
            Chip::Renoir => "Radeon graphics of the Ryzen 4000/5000",
            Chip::Cezanne => "Radeon graphics of the Ryzen 5000/7030",
        }
    }

    /// SDMA engines on the chip (only the first is used).
    pub fn sdma_engines(self) -> u32 {
        match self {
            Chip::SiennaCichlid => 4,
            Chip::NavyFlounder | Chip::DimgreyCavefish | Chip::Navi10 | Chip::Navi12 | Chip::Navi14 => 2,
            Chip::Navi31 | Chip::Navi32 | Chip::Navi33 | Chip::Vega10 | Chip::Vega12 | Chip::Vega20 => 2,
            _ => 1,
        }
    }
}

// ----------------------------------------------------------------------------
// Registers: dword offsets inside an IP block's segment

/// IP hardware IDs in the discovery table (`soc15_hw_ip.h`).
pub mod hwid {
    pub const MP1: u16 = 1;
    pub const SMUIO: u16 = 4;
    pub const GC: u16 = 11;
    pub const MMHUB: u16 = 34;
    pub const OSSSYS: u16 = 40;
    pub const HDP: u16 = 41;
    pub const SDMA0: u16 = 42;
    pub const NBIF: u16 = 108;
    pub const MP0: u16 = 255;
    /// The display engine.
    pub const DMU: u16 = 271;
}

/// The segment bases Navi 2x uses when the discovery table cannot be read
/// (`sienna_cichlid_ip_offset.h`; the other Navi 2x chips share them, and Navi 1x
/// those that `navi10_ip_offset.h` has).
pub fn default_base(hw_id: u16, seg: usize) -> Option<u32> {
    let segs: &[u32] = match hw_id {
        hwid::GC => &[0x1260, 0xa000, 0x1_c000, 0x0240_2c00],
        hwid::HDP => &[0x0f20, 0x0240_a400],
        hwid::MMHUB => &[0x1_a000, 0x0240_8800],
        hwid::MP0 => &[0x1_6000, 0x00dc_0000, 0x00e0_0000, 0x00e4_0000, 0x0243_fc00],
        hwid::SMUIO => &[0x1_6800, 0x1_6a00, 0x44_0000, 0x0240_1000],
        hwid::NBIF => &[0x0, 0x14, 0xd20, 0x1_0400, 0x0241_b000],
        hwid::DMU => &[0x12, 0xc0, 0x34c0, 0x9000, 0x0240_3c00],
        _ => &[],
    };
    segs.get(seg).copied()
}

pub mod reg {
    // Direct registers, the same on every SOC15 chip (absolute dwords).
    pub const MM_INDEX: u32 = 0x0;
    pub const MM_DATA: u32 = 0x1;
    pub const MM_INDEX_HI: u32 = 0x6;
    pub const RCC_CONFIG_MEMSIZE: u32 = 0xde3;

    // NBIO segment 2.
    pub const HDP_MEM_COHERENCY_FLUSH_CNTL: u32 = 0xf7;
    // HDP segment 0.
    pub const HDP_READ_CACHE_INVALIDATE: u32 = 0xd1;

    // MP0 segment 0: the PSP mailbox.
    pub const C2PMSG_35: u32 = 0x63;
    pub const C2PMSG_36: u32 = 0x64;
    pub const C2PMSG_64: u32 = 0x80;
    pub const C2PMSG_67: u32 = 0x83;
    pub const C2PMSG_69: u32 = 0x85;
    pub const C2PMSG_70: u32 = 0x86;
    pub const C2PMSG_71: u32 = 0x87;
    pub const C2PMSG_81: u32 = 0x91;

    // MMHUB segment 0.
    pub const MMMC_VM_FB_OFFSET: u32 = 0x857;
    pub const MMMC_VM_SYSTEM_APERTURE_DEFAULT_ADDR_LSB: u32 = 0x858;
    pub const MMMC_VM_SYSTEM_APERTURE_DEFAULT_ADDR_MSB: u32 = 0x859;
    pub const MMMC_VM_FB_LOCATION_BASE: u32 = 0x86c;
    pub const MMMC_VM_FB_LOCATION_TOP: u32 = 0x86d;
    pub const MMMC_VM_AGP_TOP: u32 = 0x86e;
    pub const MMMC_VM_AGP_BOT: u32 = 0x86f;
    pub const MMMC_VM_AGP_BASE: u32 = 0x870;
    pub const MMMC_VM_SYSTEM_APERTURE_LOW_ADDR: u32 = 0x871;
    pub const MMMC_VM_SYSTEM_APERTURE_HIGH_ADDR: u32 = 0x872;
    pub const MMMC_VM_MX_L1_TLB_CNTL: u32 = 0x873;

    // GC segment 0: the graphics hub.
    pub const GCVM_L2_CNTL: u32 = 0x15bc;
    pub const GCMC_VM_FB_OFFSET: u32 = 0x16e7;
    pub const GCMC_VM_SYSTEM_APERTURE_DEFAULT_ADDR_LSB: u32 = 0x16e8;
    pub const GCMC_VM_SYSTEM_APERTURE_DEFAULT_ADDR_MSB: u32 = 0x16e9;
    pub const GCMC_VM_FB_LOCATION_BASE: u32 = 0x16fc;
    pub const GCMC_VM_FB_LOCATION_TOP: u32 = 0x16fd;
    pub const GCMC_VM_AGP_TOP: u32 = 0x16fe;
    pub const GCMC_VM_AGP_BOT: u32 = 0x16ff;
    pub const GCMC_VM_AGP_BASE: u32 = 0x1700;
    pub const GCMC_VM_SYSTEM_APERTURE_LOW_ADDR: u32 = 0x1701;
    pub const GCMC_VM_SYSTEM_APERTURE_HIGH_ADDR: u32 = 0x1702;
    pub const GCMC_VM_MX_L1_TLB_CNTL: u32 = 0x1703;
    pub const GRBM_STATUS: u32 = 0xda4;
    pub const GRBM_SOFT_RESET: u32 = 0xda8;
    pub const CP_STAT: u32 = 0xf40;

    // GC segment 0: SDMA engine 0.
    pub const SDMA0_CNTL: u32 = 0x1c;
    pub const SDMA0_SEM_WAIT_FAIL_TIMER_CNTL: u32 = 0x21;
    pub const SDMA0_STATUS_REG: u32 = 0x25;
    pub const SDMA0_F32_CNTL: u32 = 0x2a;
    pub const SDMA0_UTCL1_CNTL: u32 = 0x3c;
    pub const SDMA0_GFX_RB_CNTL: u32 = 0x80;
    pub const SDMA0_GFX_RB_BASE: u32 = 0x81;
    pub const SDMA0_GFX_RB_BASE_HI: u32 = 0x82;
    pub const SDMA0_GFX_RB_RPTR: u32 = 0x83;
    pub const SDMA0_GFX_RB_RPTR_HI: u32 = 0x84;
    pub const SDMA0_GFX_RB_WPTR: u32 = 0x85;
    pub const SDMA0_GFX_RB_WPTR_HI: u32 = 0x86;
    pub const SDMA0_GFX_RB_WPTR_POLL_CNTL: u32 = 0x87;
    pub const SDMA0_GFX_RB_RPTR_ADDR_HI: u32 = 0x88;
    pub const SDMA0_GFX_RB_RPTR_ADDR_LO: u32 = 0x89;
    pub const SDMA0_GFX_IB_CNTL: u32 = 0x8a;
    pub const SDMA0_GFX_DOORBELL: u32 = 0x92;
    pub const SDMA0_GFX_RB_WPTR_POLL_ADDR_HI: u32 = 0xb2;
    pub const SDMA0_GFX_RB_WPTR_POLL_ADDR_LO: u32 = 0xb3;
    pub const SDMA0_GFX_MINOR_PTR_UPDATE: u32 = 0xb5;

    // Fields.
    pub const SOFT_RESET_SDMA0: u32 = 1 << 23;
    pub const SDMA_CNTL_UTC_L1_ENABLE: u32 = 1 << 1;
    pub const SDMA_CNTL_MIDCMD_PREEMPT_ENABLE: u32 = 1 << 5;
    pub const SDMA_F32_HALT: u32 = 1 << 0;
    pub const SDMA6_TH1_RESET: u32 = 1 << 13;
    pub const SDMA6_CTXEMPTY_INT_ENABLE: u32 = 1 << 28;
    pub const SDMA6_LLC_NOALLOC: u32 = 1 << 24;
    pub const SDMA6_FREEZE: u32 = 1 << 4;
    // The power manager's mailbox (MP1).
    pub const SMU_MESSAGE: u32 = 0x282;
    pub const SMU_PARAMETER: u32 = 0x292;
    pub const SMU_ANSWER: u32 = 0x29a;
    /// Messages of a Ryzen 2000 to 5000 (`rv_ppsmc.h`, `smu_v12_0_ppsmc.h`).
    pub const SMU9_VERSION: u32 = 0x2;
    pub const SMU9_DISABLE_GFX_OFF: u32 = 0x8;
    pub const SMU9_POWER_UP_SDMA: u32 = 0xe;
    /// The way to the registers of the other processors (absolute dwords), and
    /// where the power manager of a Vega 10 or 12 says that it runs (bit 0).
    pub const PCIE_INDEX2: u32 = 0x0e;
    pub const PCIE_DATA2: u32 = 0x0f;
    pub const SMC9_FLAGS: u32 = 0x03b0_0000 | 0x0301_0028;
    /// HDP 4: where it takes video memory to start, and whether a flush also
    /// drops what it read.
    pub const HDP4_NONSURFACE_BASE: u32 = 0x40;
    pub const HDP4_NONSURFACE_BASE_HI: u32 = 0x42;
    pub const HDP4_MISC_CNTL: u32 = 0xd3;
    pub const SDMA4_UTCL1_TIMEOUT: u32 = 0x47;
    pub const SDMA4_AUTO_CTXSW_ENABLE: u32 = 1 << 18;
    /// Turns the graphics engine on through the chip's own IMU.
    pub const SMU_ENABLE_GFX_IMU: u32 = 0x16;
    pub const RB_ENABLE: u32 = 1 << 0;
    pub const RPTR_WRITEBACK_ENABLE: u32 = 1 << 12;
    pub const IB_ENABLE: u32 = 1 << 0;
    pub const DOORBELL_ENABLE: u32 = 1 << 28;
    pub const F32_POLL_ENABLE: u32 = 1 << 2;
    pub const L2_CACHE_ENABLE: u32 = 1 << 0;
}

/// SDMA0_GFX_RB_CNTL with the ring size and the read pointer write-back
/// timer set, the other fields of `old` kept.
pub fn sdma_rb_cntl(old: u32, ring_bytes: u32) -> u32 {
    let order = (ring_bytes / 4).trailing_zeros();
    (old & !(0x3e | 0x1f_0000 | reg::RB_ENABLE)) | (order << 1) | (4 << 16)
}

/// SDMA0_UTCL1_CNTL with RESP_MODE 3 and REDO_DELAY 9, as Linux sets it.
pub fn sdma_utcl1_cntl(old: u32) -> u32 {
    (old & !(0x3e | 0xe00)) | (9 << 1) | (3 << 9)
}

/// SDMA0_UTCL1_PAGE of GC 10.1: reads do not allocate in the L2 cache, writes
/// bypass it.
pub fn sdma_utcl1_page(old: u32) -> u32 {
    old & 0xff_0fff | 2 << 12 | 3 << 14
}

/// SDMA0_QUEUE0_RB_CNTL of SDMA 6, for a ring of this size, not on yet: the
/// engine writes its read pointer to memory and may read the write pointer
/// there; the ring is the kernel's.
pub fn sdma6_rb_cntl(old: u32, ring_bytes: u32) -> u32 {
    let order = (ring_bytes / 4).trailing_zeros();
    old & !(0x3e | 1 << 8 | reg::RB_ENABLE) | order << 1 | 1 << 11 | reg::RPTR_WRITEBACK_ENABLE | 1 << 23
}

/// SDMA0_UTCL1_CNTL of SDMA 6 with RESP_MODE 3 and REDO_DELAY 9.
pub fn sdma6_utcl1_cntl(old: u32) -> u32 {
    old & !(0x1f | 0x600) | 9 | 3 << 9
}

/// xxMC_VM_MX_L1_TLB_CNTL: L1 TLB on, system aperture first, advanced driver
/// model, unmapped access to the default page, uncached.
pub fn l1_tlb_cntl(old: u32) -> u32 {
    (old & !(0x1 | 0x18 | 0x20 | 0x40 | 0x3800)) | 0x1 | (3 << 3) | (1 << 6) | (3 << 11)
}

/// The frame buffer's range in the GPU's address space from a hub's
/// FB_LOCATION_BASE and TOP registers (in 16 MiB units).
pub fn fb_range(base: u32, top: u32) -> (u64, u64) {
    (((base & 0xff_ffff) as u64) << 24, (((top & 0xff_ffff) as u64) << 24) | 0xff_ffff)
}

/// Whether a hub's system aperture (in 256 KiB units) covers `[start, end]`.
pub fn aperture_covers(low: u32, high: u32, start: u64, end: u64) -> bool {
    low <= high && (low as u64) << 18 <= start && (((high as u64) << 18) | 0x3_ffff) >= end
}

// ----------------------------------------------------------------------------
// The IP discovery table

pub const DISCOVERY_OFFSET: u64 = 64 << 10;
pub const DISCOVERY_SIZE: usize = 10 << 10;
const BINARY_SIGNATURE: u32 = 0x2821_1407;
const DISCOVERY_TABLE_SIGNATURE: u32 = 0x5344_5049;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ip {
    pub hw_id: u16,
    pub instance: u8,
    pub version: (u8, u8, u8),
    pub bases: Vec<u32>,
}

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

pub fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn byte_sum(b: &[u8]) -> u16 {
    b.iter().fold(0u16, |s, &x| s.wrapping_add(x as u16))
}

/// Parses the discovery binary the firmware leaves 64 KiB below the top of
/// video memory: every IP block of die 0 with its version and segment bases.
pub fn parse_discovery(bin: &[u8]) -> Result<Vec<Ip>, &'static str> {
    if u32_at(bin, 0) != Some(BINARY_SIGNATURE) {
        return Err("no discovery signature");
    }
    let size = u16_at(bin, 10).ok_or("short")? as usize;
    let sum = u16_at(bin, 8).ok_or("short")?;
    if size < 12 || size > bin.len() || byte_sum(&bin[10..size]) != sum {
        return Err("discovery checksum mismatch");
    }
    // table_list[IP_DISCOVERY] (major versions 1 and 2 differ after it only).
    let table = if u16_at(bin, 4) == Some(2) { 16 } else { 12 };
    let off = u16_at(bin, table).ok_or("short")? as usize;
    if u32_at(bin, off) != Some(DISCOVERY_TABLE_SIGNATURE) {
        return Err("no IP discovery table");
    }
    let version = u16_at(bin, off + 4).ok_or("short")?;
    let dies = u16_at(bin, off + 12).ok_or("short")?;
    if dies == 0 || dies > 16 {
        return Err("bad die count");
    }
    let wide = version >= 4 && bin.get(off + 14 + 16 * 4).is_some_and(|b| b & 1 != 0);
    let die = u16_at(bin, off + 16).ok_or("short")? as usize;
    let count = u16_at(bin, die + 2).ok_or("short")?;
    let mut ips = Vec::new();
    let mut p = die + 4;
    for _ in 0..count {
        let hw_id = u16_at(bin, p).ok_or("truncated IP list")?;
        let n = *bin.get(p + 3).ok_or("truncated IP list")? as usize;
        let mut bases = Vec::with_capacity(n);
        for k in 0..n {
            let b = if wide {
                u32_at(bin, p + 8 + k * 8).ok_or("truncated IP list")? & 0x3fff_ffff
            } else {
                u32_at(bin, p + 8 + k * 4).ok_or("truncated IP list")?
            };
            bases.push(b);
        }
        ips.push(Ip { hw_id, instance: bin[p + 2], version: (bin[p + 4], bin[p + 5], bin[p + 6]), bases });
        p += 8 + n * if wide { 8 } else { 4 };
    }
    Ok(ips)
}

/// The graphics generation of a GC (graphics and compute) block version.
pub fn gc_family(major: u8, minor: u8) -> Option<&'static str> {
    Some(match (major, minor) {
        (6, _) => "GCN 1 (Radeon HD 7700 to 7900, R7 240, R9 270 and 280)",
        (7, _) => "GCN 2 (Radeon R7 260, R9 290 and 390)",
        (8, _) => "GCN 3 and 4 (Radeon R9 285 to RX 500)",
        (9, _) => "Vega (GCN 5)",
        (10, 1) => "RDNA1 (Radeon RX 5000)",
        (10, 3) => "RDNA2",
        (11, 5) => "RDNA3.5 (Ryzen AI 300)",
        (11, _) => "RDNA3 (Radeon RX 7000)",
        (12, _) => "RDNA4 (Radeon RX 9000)",
        _ => return None,
    })
}

/// The first instance of an IP block.
pub fn find_ip(ips: &[Ip], hw_id: u16) -> Option<&Ip> {
    ips.iter().find(|i| i.hw_id == hw_id && i.instance == 0)
}

/// What Raven and Picasso (Ryzen 2000 and 3000 with graphics) hold: they carry
/// no discovery table, and their registers are where `vega10_ip_offset.h` says.
/// `strap` is register `RAVEN_STRAP`, which tells the small Raven2.
pub fn raven(device: u16, strap: u32) -> Option<Vec<Ip>> {
    if !matches!(device, 0x15dd | 0x15d8) {
        return None;
    }
    let small = strap >> 24 & 0xf >= 8;
    let ip = |hw_id, version, bases: &[u32]| Ip { hw_id, instance: 0, version, bases: bases.to_vec() };
    let step = small as u8;
    let mut ips = alloc::vec![
        ip(hwid::GC, if small { (9, 2, 2) } else { (9, 1, 0) }, &[0x2000, 0xa000]),
        ip(hwid::MMHUB, (9, 1 + step, 0), &[0x1_a000]),
        ip(hwid::DMU, (1, 0, step), &[0x12, 0xc0, 0x34c0]),
        ip(hwid::SDMA0, (4, 1, step), &[0x1260]),
        ip(hwid::HDP, (4, 1, step), &[0x0f20]),
    ];
    ips.extend(ninth_ips((7, 0, step), (10, 0, step)));
    Some(ips)
}

/// What Vega's cards and Raven have in the same places: the way to the bus, and
/// the two processors for security and power, of the same version.
fn ninth_ips(nbif: (u8, u8, u8), mp: (u8, u8, u8)) -> [Ip; 3] {
    let ip = |hw_id, version, bases: &[u32]| Ip { hw_id, instance: 0, version, bases: bases.to_vec() };
    [ip(hwid::NBIF, nbif, &[0x0, 0x14, 0xd20, 0x1_0400]), ip(hwid::MP0, mp, &[0x1_6000]), ip(hwid::MP1, mp, &[0x1_6000])]
}

/// The same for Vega's cards: Vega 10 (RX Vega 56 and 64), 12 and 20
/// (Radeon VII).
pub fn vega(device: u16) -> Option<Vec<Ip>> {
    let (gc, mmhub, display, smu, sdma, nbif, mp) = match device {
        0x6860..=0x6864 | 0x6867..=0x686f | 0x687f => ((9, 0, 1), (9, 0, 0), (12, 0, 0), (9, 0, 0), (4, 0, 0), (6, 1, 0), (9, 0, 0)),
        0x69a0..=0x69a3 | 0x69af => ((9, 2, 1), (9, 3, 0), (12, 0, 1), (9, 0, 1), (4, 0, 1), (6, 2, 0), (9, 0, 0)),
        0x66a0..=0x66a4 | 0x66a7 | 0x66af => ((9, 4, 0), (9, 4, 0), (12, 1, 0), (11, 0, 2), (4, 2, 0), (7, 4, 0), (11, 0, 2)),
        _ => return None,
    };
    let ip = |hw_id, version, bases: &[u32]| Ip { hw_id, instance: 0, version, bases: bases.to_vec() };
    let mut ips = alloc::vec![
        ip(hwid::GC, gc, &[0x2000, 0xa000]),
        ip(hwid::MMHUB, mmhub, &[0x1_a000]),
        ip(hwid::DMU, display, &[0x12, 0xc0, 0x34c0]),
        ip(hwid::SMUIO, smu, &[0x1_6800]),
        ip(hwid::SDMA0, sdma, &[0x1260]),
        // The same version as SDMA's, on all three.
        ip(hwid::HDP, sdma, &[0x0f20]),
    ];
    ips.extend(ninth_ips(nbif, mp));
    Some(ips)
}

/// The same for what came before (HD 7700 to RX 500, and the APUs of then),
/// whose registers all count from 0.
pub fn older(device: u16) -> Option<Vec<Ip>> {
    let (gc, display) = match device {
        // Tahiti, Pitcairn and Cape Verde (HD 7700 to 7900, R9 270 and 280),
        // then Oland (R7 240 and 250) with two pipes.
        0x6780 | 0x6784 | 0x6788 | 0x678a | 0x6790..=0x6792 | 0x6798..=0x679b | 0x679e | 0x679f => ((6, 0, 0), (6, 0, 0)),
        0x6800..=0x6802 | 0x6806 | 0x6808..=0x6811 | 0x6816..=0x6819 => ((6, 0, 1), (6, 0, 0)),
        0x6820..=0x6831 | 0x6835 | 0x6837..=0x6839 | 0x683b | 0x683d | 0x683f => ((6, 0, 1), (6, 0, 0)),
        0x6600..=0x6608 | 0x6610 | 0x6611 | 0x6613 | 0x6617 | 0x6620 | 0x6621 | 0x6623 | 0x6631 => ((6, 0, 2), (6, 4, 0)),
        // Bonaire (R7 260 and 360) and Hawaii (R9 290 and 390).
        0x6640 | 0x6641 | 0x6646 | 0x6647 | 0x6649 | 0x6650 | 0x6651 | 0x6658 | 0x665c | 0x665d | 0x665f => ((7, 2, 0), (8, 0, 0)),
        0x67a0..=0x67a2 | 0x67a8..=0x67aa | 0x67b0 | 0x67b1 | 0x67b8..=0x67ba | 0x67be => ((7, 3, 0), (8, 0, 0)),
        // Kaveri, then Kabini and Mullins with two pipes.
        0x1304..=0x1307 | 0x1309..=0x1313 | 0x1315..=0x1318 | 0x131b..=0x131d => ((7, 1, 0), (8, 0, 1)),
        0x9830..=0x983f | 0x9850..=0x985f => ((7, 2, 1), (8, 0, 3)),
        // Tonga (R9 285 and 380) and Fiji (R9 Fury).
        0x6920 | 0x6921 | 0x6928 | 0x6929 | 0x692b | 0x692f | 0x6930 | 0x6938 | 0x6939 => ((8, 0, 2), (10, 0, 0)),
        0x7300 | 0x730f => ((8, 0, 3), (10, 0, 0)),
        // Carrizo and Bristol Ridge, and Stoney with a pipe less.
        0x9870 | 0x9874..=0x9877 => ((8, 0, 1), (11, 0, 0)),
        0x98e4 => ((8, 1, 0), (11, 0, 1)),
        // Polaris 10 and 20, and the one inside Intel's Kaby Lake-G.
        0x67c0..=0x67c2 | 0x67c4 | 0x67c7..=0x67ca | 0x67cc | 0x67cf | 0x67d0 | 0x67df | 0x6fdf => ((8, 0, 3), (11, 2, 0)),
        0x694c | 0x694e | 0x694f => ((8, 0, 3), (11, 2, 0)),
        // Polaris 11 and 12: a pipe less.
        0x67e0 | 0x67e1 | 0x67e3 | 0x67e7..=0x67e9 | 0x67eb | 0x67ef | 0x67ff => ((8, 0, 4), (11, 2, 1)),
        0x6980 | 0x6981 | 0x6985..=0x6987 | 0x6995 | 0x6997 | 0x699f => ((8, 0, 4), (11, 2, 1)),
        _ => return None,
    };
    let ip = |hw_id, version| Ip { hw_id, instance: 0, version, bases: alloc::vec![0; 5] };
    let mut ips = alloc::vec![ip(hwid::GC, gc), ip(hwid::MMHUB, (8, 1, 0)), ip(hwid::DMU, display)];
    // The APUs have no flash of their own.
    match display {
        (8, 0, 1 | 3) | (11, 0, _) => {}
        (6, ..) => ips.push(ip(hwid::SMUIO, (6, 0, 0))),
        (8, ..) => ips.push(ip(hwid::SMUIO, (7, 0, 0))),
        _ => ips.push(ip(hwid::SMUIO, (7, 1, 3))),
    }
    Some(ips)
}

/// Their CONFIG_MEMSIZE, in MiB, MC_VM_FB_LOCATION, where the video memory is
/// (first and last 16 MiB), and MC_VM_FB_OFFSET, where the APUs have it in the
/// computer's (4 MiB).
pub const OLDER_MEMSIZE: u32 = 0x150a;
pub const OLDER_FB_LOCATION: u32 = 0x809;
pub const OLDER_FB_OFFSET: u32 = 0x81a;
/// The index of the flash's own index and data registers.
pub const OLDER_ROM_INDEX: u32 = 0xc060_0010;
pub const OLDER_ROM_DATA: u32 = 0xc060_0014;

/// RCC_DEV0_EPF0_STRAP0, with the chip's revision.
pub const RAVEN_STRAP: u32 = 0xd2f;

// ----------------------------------------------------------------------------
// The display engine and the video BIOS

/// The registers of display engine `version` and how many pipes it was made
/// with; 8 to 12 are DCE, before DCN. Those from 3.1 on leave their transmitters to a microcontroller: see
/// [`display_firmware`].
pub fn display_engine(version: (u8, u8, u8)) -> Option<(&'static dcn_regs::Version, usize)> {
    Some(match version {
        (6, 0, 0) => (&dcn_regs::DCE_6_0, 6),
        (6, 4, 0) => (&dcn_regs::DCE_6_0, 2),
        (8, 0, 0) => (&dcn_regs::DCE_8_0, 6),
        (8, 0, 1) => (&dcn_regs::DCE_8_0, 4),
        (8, 0, 3) => (&dcn_regs::DCE_8_0, 2),
        (10, 0, 0) => (&dcn_regs::DCE_10_0, 6),
        (11, 0, 0) => (&dcn_regs::DCE_11_0, 3),
        (11, 0, 1) => (&dcn_regs::DCE_11_0, 2),
        (11, 2, 0) => (&dcn_regs::DCE_11_2, 6),
        (11, 2, 1) => (&dcn_regs::DCE_11_2, 5),
        (1, 0, 0) => (&dcn_regs::DCN_1_0, 4),
        (1, 0, 1) => (&dcn_regs::DCN_1_0, 3),
        (2, 0, 0) => (&dcn_regs::DCN_2_0_0, 6),
        (2, 0, 2) => (&dcn_regs::DCN_2_0_0, 5),
        (2, 1, 0) => (&dcn_regs::DCN_2_1_0, 4),
        (3, 0, 0) => (&dcn_regs::DCN_3_0_0, 6),
        (3, 0, 1) => (&dcn_regs::DCN_3_0_1, 4),
        (3, 0, 2) => (&dcn_regs::DCN_3_0_2, 5),
        (3, 0, 3) => (&dcn_regs::DCN_3_0_3, 2),
        (3, 1, 2 | 3) => (&dcn_regs::DCN_3_1_2, 4),
        (3, 1, 4) => (&dcn_regs::DCN_3_1_4, 4),
        (3, 1, 5) => (&dcn_regs::DCN_3_1_5, 4),
        (3, 1, 6) => (&dcn_regs::DCN_3_1_6, 4),
        (3, 2, 0) => (&dcn_regs::DCN_3_2_0, 4),
        (3, 2, 1) => (&dcn_regs::DCN_3_2_1, 4),
        (3, 5, 0) => (&dcn_regs::DCN_3_5_0, 4),
        (12, 0, 0 | 1) | (12, 1, 0) => (&dcn_regs::DCE_12_0, 6),
        _ => return None,
    })
}

/// The segment and offset in the NBIF, after RDNA2, of the register that says
/// at which byte address the one that flushes the HDP appears.
pub fn flush_place(nbif: (u8, u8, u8)) -> (usize, u32) {
    match nbif {
        (7, 11, _) => (5, 0x8e4d),
        _ => (2, 0x12d),
    }
}

/// The register of NBIF segment 2 with the chip's revision (bits 24 to 27).
pub fn revision_place(nbif: (u8, u8, u8)) -> u32 {
    match nbif {
        (7, 2, 1) | (7, 3, 0) | (7, 5, 0) | (7, 7, _) => 0x15,
        (4, 3, _) => 0x16,
        (6, ..) | (7, 0, _) => 0xf,
        _ => 0x11,
    }
}

/// Whether the HDP (`version`) has a read cache to drop.
pub fn hdp_read_cache(version: (u8, u8, u8)) -> bool {
    version < (5, 2, 1)
}

/// The firmware of display engine `version`'s microcontroller, a file of
/// linux-firmware's `amdgpu` folder.
pub fn display_firmware(version: (u8, u8, u8)) -> Option<&'static str> {
    Some(match version {
        (3, 1, 2 | 3) => "yellow_carp_dmcub",
        (3, 1, 4) => "dcn_3_1_4_dmcub",
        (3, 1, 5) => "dcn_3_1_5_dmcub",
        (3, 1, 6) => "dcn_3_1_6_dmcub",
        (3, 2, 0) => "dcn_3_2_0_dmcub",
        (3, 2, 1) => "dcn_3_2_1_dmcub",
        (3, 5, 0) => "dcn_3_5_dmcub",
        _ => return None,
    })
}

/// What security processor (MP0) `version` needs before it loads firmware:
/// the segment of its mailbox, the file, and whether the file is the
/// processor's whole firmware (cards) or only its table of contents (inside
/// a processor, where the computer's firmware started it).
pub fn security_firmware(version: (u8, u8, u8)) -> Option<(usize, &'static str, bool)> {
    Some(match version {
        (13, 0, 0) => (0, "psp_13_0_0_sos", true),
        (13, 0, 7) => (0, "psp_13_0_7_sos", true),
        (13, 0, 10) => (0, "psp_13_0_10_sos", true),
        (13, 0, 1 | 3) => (0, "yellow_carp_toc", false),
        (13, 0, 4) => (1, "psp_13_0_4_toc", false),
        (13, 0, 5) => (0, "psp_13_0_5_toc", false),
        (13, 0, 8) => (0, "psp_13_0_8_toc", false),
        (13, 0, 11) => (0, "psp_13_0_11_toc", false),
        (14, 0, 0) => (0, "psp_14_0_0_toc", false),
        (11, 5, 0) => (0, "vangogh_toc", false),
        _ => return None,
    })
}

/// The power manager's firmware of an RX 7000, a file of linux-firmware's
/// `amdgpu` folder, and whether the security processor must have it before its
/// own memory region (`amdgpu_psp.c`).
pub fn power_firmware(mp0: (u8, u8, u8)) -> Option<(&'static str, bool)> {
    match mp0 {
        (13, 0, 0) => Some(("smu_13_0_0", true)),
        (13, 0, 7) => Some(("smu_13_0_7", true)),
        (13, 0, 10) => Some(("smu_13_0_10", false)),
        _ => None,
    }
}

impl Chip {
    /// The versions of its display engine and memory hub, for a card whose
    /// discovery table cannot be read.
    pub fn display_versions(self) -> ((u8, u8, u8), (u8, u8, u8)) {
        let engine = match self {
            Chip::SiennaCichlid | Chip::NavyFlounder => (3, 0, 0),
            Chip::DimgreyCavefish => (3, 0, 2),
            Chip::BeigeGoby => (3, 0, 3),
            Chip::VanGogh => (3, 0, 1),
            Chip::Rembrandt => (3, 1, 2),
            Chip::Raphael => (3, 1, 5),
            Chip::Mendocino => (3, 1, 6),
            Chip::Navi10 | Chip::Navi12 => (2, 0, 0),
            Chip::Navi14 => (2, 0, 2),
            // These are only found by their discovery table.
            Chip::Navi31 | Chip::Navi32 => (3, 2, 0),
            Chip::Navi33 => (3, 2, 1),
            Chip::Phoenix | Chip::Phoenix2 => (3, 1, 4),
            Chip::Strix => (3, 5, 0),
            Chip::Vega10 => (12, 0, 0),
            Chip::Vega12 => (12, 0, 1),
            Chip::Vega20 => (12, 1, 0),
            Chip::Raven | Chip::Picasso => (1, 0, 0),
            Chip::Raven2 => (1, 0, 1),
            Chip::Renoir | Chip::Cezanne => (2, 1, 0),
        };
        let hub = match self {
            Chip::Navi31 => (3, 0, 0),
            Chip::Navi32 | Chip::Navi33 => (3, 0, 2),
            Chip::Phoenix | Chip::Phoenix2 => (3, 0, 1),
            Chip::Strix => (3, 3, 0),
            _ if self.ninth() => (9, 0, 0),
            _ if self.inside() => (2, 4, 0),
            _ if self.first() => (2, 0, 0),
            _ => (2, 1, 0),
        };
        (engine, hub)
    }
}

/// Where memory hub `version` says how the GPU sees video memory: segment,
/// and the registers of its base, top and offset.
pub fn memory_place(version: (u8, u8, u8)) -> Option<(usize, u32, u32, u32)> {
    Some(match version {
        (9, ..) => (0, 0x82c, 0x82d, 0x817),
        (2, 0 | 1, _) => (0, 0x86c, 0x86d, 0x857),
        (2, 3 | 4, _) => (1, 0x8ec, 0x8ed, 0x8d7),
        (3, 0, 0) => (0, 0x8ec, 0x8ed, 0x8d7),
        (3, 0, 1) => (1, 0x8ec, 0x8ed, 0x8d7),
        (3, 0, 2) => (0, 0x86c, 0x86d, 0x857),
        (3, 3, 0) => (1, 0x9ec, 0x9ed, 0x9d7),
        _ => return None,
    })
}

/// The index and data registers of the video BIOS's flash (SMUIO segment 0).
pub fn rom_place(version: (u8, u8, u8)) -> Option<(u32, u32)> {
    match version {
        (6, 0, 0) => Some((0x2a, 0x2b)),
        (7, 0, 0) => Some((0x80, 0x81)),
        (7, 1, 3) => Some((0x1ac, 0x1ad)),
        (9, 0, 0 | 1) => Some((0x28, 0x29)),
        (11, 0, 0 | 2 | 3 | 4 | 7 | 8) => Some((0xe4, 0xe5)),
        (11, 0, 6 | 10 | 11) | (11, 5, 0) | (13, 0, 1 | 2 | 9 | 10) => Some((0xe5, 0xe6)),
        (13, 0, 6 | 8) | (14, 0, 0) => Some((0xe4, 0xe5)),
        _ => None,
    }
}

/// How long the video BIOS that starts like this is.
pub fn bios_len(start: &[u8]) -> Option<usize> {
    (start.get(..2)? == [0x55, 0xaa] && *start.get(2)? != 0).then(|| start[2] as usize * 512)
}

/// The video BIOS of a card, from the ACPI table "VFCT" the firmware leaves
/// it in (the only place, for graphics inside a processor).
pub fn vfct_image(t: &[u8], place: (u32, u32, u32), ids: (u16, u16)) -> Option<Vec<u8>> {
    let mut at = u32_at(t, 52)? as usize;
    loop {
        let word = |n: usize| u32_at(t, at.checked_add(n * 4)?);
        let len = word(6)? as usize;
        let image = at.checked_add(28)?;
        let next = image.checked_add(len)?;
        if (word(0)?, word(1)?, word(2)?) == place && word(3)? == ids.0 as u32 | (ids.1 as u32) << 16 {
            let i = t.get(image..next)?;
            return bios_len(i).filter(|&n| n <= len).map(|_| i.to_vec());
        }
        at = next;
    }
}

// ----------------------------------------------------------------------------
// Firmware files

/// `common_firmware_header`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FwHeader {
    pub size: u32,
    pub version: (u16, u16),
    pub ucode_version: u32,
    pub ucode_size: u32,
    pub array_offset: u32,
}

pub fn fw_header(f: &[u8]) -> Option<FwHeader> {
    let h = FwHeader {
        size: u32_at(f, 0)?,
        version: (u16_at(f, 8)?, u16_at(f, 10)?),
        ucode_version: u32_at(f, 16)?,
        ucode_size: u32_at(f, 20)?,
        array_offset: u32_at(f, 24)?,
    };
    (h.size as usize <= f.len()).then_some(h)
}

fn slice(f: &[u8], off: u32, size: u32) -> Option<&[u8]> {
    f.get(off as usize..(off as usize).checked_add(size as usize)?)
}

/// The microcode most files carry right after their header.
pub fn payload(f: &[u8]) -> Option<&[u8]> {
    let h = fw_header(f)?;
    slice(f, h.array_offset, h.ucode_size)
}

/// The compute (MEC) microcode without its jump table, which the PSP does
/// not take when the RLC loads the rest itself.
pub fn mec_payload(f: &[u8]) -> Option<&[u8]> {
    let h = fw_header(f)?;
    let jt = u32_at(f, 40)?;
    slice(f, h.array_offset, h.ucode_size.checked_sub(jt * 4)?)
}

/// Its jump table, which the PSP takes apart otherwise.
pub fn mec_jump_table(f: &[u8]) -> Option<&[u8]> {
    let h = fw_header(f)?;
    let (at, words) = (u32_at(f, 36)?, u32_at(f, 40)?);
    slice(f, h.array_offset.checked_add(at.checked_mul(4)?)?, words.checked_mul(4)?)
}

/// The parts of the PSP's own firmware (`psp_firmware_header_v1_3` and
/// `v2_0`).
#[derive(Debug)]
pub struct Sos<'a> {
    pub sys: &'a [u8],
    pub sos: &'a [u8],
    pub kdb: Option<&'a [u8]>,
    pub spl: Option<&'a [u8]>,
    pub toc: Option<&'a [u8]>,
    pub soc: Option<&'a [u8]>,
    pub intf: Option<&'a [u8]>,
    pub dbg: Option<&'a [u8]>,
    pub ras: Option<&'a [u8]>,
}

pub fn sos_parts(f: &[u8]) -> Option<Sos<'_>> {
    let h = fw_header(f)?;
    match h.version.0 {
        1 => {}
        2 => return sos_parts_v2(f, h.array_offset),
        _ => return None,
    }
    let start = h.array_offset;
    let sos_off = u32_at(f, 36)?;
    let part = |desc: usize| -> Option<&[u8]> {
        let (off, size) = (u32_at(f, desc + 4)?, u32_at(f, desc + 8)?);
        if size == 0 {
            return None;
        }
        slice(f, start.checked_add(off)?, size)
    };
    Some(Sos {
        sys: slice(f, start, sos_off)?,
        sos: slice(f, start.checked_add(sos_off)?, u32_at(f, 40)?)?,
        kdb: if h.version.1 >= 1 { part(56) } else { None },
        spl: if h.version.1 >= 3 { part(68) } else { None },
        // Version 1.2 has no table of contents.
        toc: if h.version.1 == 1 || h.version.1 >= 3 { part(44) } else { None },
        soc: None,
        intf: None,
        dbg: None,
        ras: None,
    })
}

impl<'a> Sos<'a> {
    /// What the PSP's bootloader is given, in order: name, command, image.
    pub fn steps(&self) -> Vec<(&'static str, u32, &'a [u8])> {
        let part = |name, cmd, data: Option<&'a [u8]>| data.map(|d| (name, cmd, d));
        [
            part("key database", bl::LOAD_KEY_DATABASE, self.kdb),
            part("SPL table", bl::LOAD_TOS_SPL_TABLE, self.spl),
            part("system driver", bl::LOAD_SYSDRV, Some(self.sys)),
            part("SoC driver", bl::LOAD_SOCDRV, self.soc),
            part("interface driver", bl::LOAD_INTFDRV, self.intf),
            part("debug driver", bl::LOAD_DBGDRV, self.dbg),
            part("RAS driver", bl::LOAD_RASDRV, self.ras),
            part("secure OS", bl::LOAD_SOSDRV, Some(self.sos)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// `psp_firmware_header_v2_0`: a list of parts, each with its type.
fn sos_parts_v2(f: &[u8], start: u32) -> Option<Sos<'_>> {
    let count = u32_at(f, 32)?;
    if count > 64 {
        return None;
    }
    let part = |kind: u32| -> Option<&[u8]> {
        let at = (0..count as usize).map(|i| 36 + i * 16).find(|&at| u32_at(f, at) == Some(kind))?;
        slice(f, start.checked_add(u32_at(f, at + 8)?)?, u32_at(f, at + 12)?).filter(|p| !p.is_empty())
    };
    Some(Sos {
        sos: part(1)?,
        sys: part(2)?,
        kdb: part(3),
        toc: part(4),
        spl: part(5),
        soc: part(7),
        intf: part(8),
        dbg: part(9),
        ras: part(10),
    })
}

/// PSP firmware types (`enum psp_gfx_fw_type`).
pub mod fw {
    pub const CP_ME: u32 = 1;
    pub const CP_PFP: u32 = 2;
    pub const CP_CE: u32 = 3;
    pub const CP_MEC: u32 = 4;
    pub const CP_MEC_ME1: u32 = 5;
    pub const CP_MEC_ME2: u32 = 6;
    pub const RLC_V: u32 = 7;
    pub const RLC_G: u32 = 8;
    pub const SDMA0: u32 = 9;
    pub const SDMA1: u32 = 10;
    pub const SMU: u32 = 18;
    pub const RLC_RESTORE_LIST_GPM_MEM: u32 = 20;
    pub const RLC_RESTORE_LIST_SRM_MEM: u32 = 21;
    pub const RLC_RESTORE_LIST_SRM_CNTL: u32 = 22;
    pub const RLC_P: u32 = 25;
    pub const RLC_IRAM: u32 = 26;
    pub const GLOBAL_TAP_DELAYS: u32 = 27;
    pub const SE0_TAP_DELAYS: u32 = 28;
    pub const SE1_TAP_DELAYS: u32 = 29;
    pub const CP_MES: u32 = 33;
    pub const MES_STACK: u32 = 34;
    pub const RLC_DRAM_BOOT: u32 = 48;
    pub const DMUB: u32 = 51;
    pub const SE2_TAP_DELAYS: u32 = 65;
    pub const SE3_TAP_DELAYS: u32 = 66;
    pub const IMU_I: u32 = 68;
    pub const IMU_D: u32 = 69;
    pub const SDMA_TH0: u32 = 71;
    pub const SDMA_TH1: u32 = 72;
    pub const CP_MES_KIQ: u32 = 81;
    pub const MES_KIQ_STACK: u32 = 82;
    pub const RS64_PFP: u32 = 87;
    pub const RS64_ME: u32 = 88;
    pub const RS64_MEC: u32 = 89;
    pub const RS64_PFP_P0_STACK: u32 = 90;
    pub const RS64_PFP_P1_STACK: u32 = 91;
    pub const RS64_ME_P0_STACK: u32 = 92;
    pub const RS64_ME_P1_STACK: u32 = 93;
    pub const RS64_MEC_P0_STACK: u32 = 94;
    pub const RS64_MEC_P1_STACK: u32 = 95;
    pub const RS64_MEC_P2_STACK: u32 = 96;
    pub const RS64_MEC_P3_STACK: u32 = 97;
}

/// One image to hand to the PSP.
#[derive(Debug, PartialEq, Eq)]
pub struct Load<'a> {
    pub fw_type: u32,
    pub name: &'static str,
    pub data: &'a [u8],
}

/// The firmware files of one chip.
pub struct Files<'a> {
    pub smc: Option<&'a [u8]>,
    pub sdma: &'a [u8],
    /// Where the second engine has its own.
    pub sdma1: Option<&'a [u8]>,
    pub ce: &'a [u8],
    pub pfp: &'a [u8],
    pub me: &'a [u8],
    pub mec: &'a [u8],
    pub mec2: Option<&'a [u8]>,
    pub rlc: &'a [u8],
}

/// The images in the order Linux loads them when the RLC autoloads the
/// graphics engines: after RLC_G the driver sends AUTOLOAD_RLC.
pub fn load_plan<'a>(f: &Files<'a>) -> Result<Vec<Load<'a>>, &'static str> {
    let mut out = Vec::new();
    if let Some(smc) = f.smc {
        out.push(Load { fw_type: fw::SMU, name: "SMC", data: payload(smc).ok_or("bad SMC firmware")? });
    }
    out.push(Load { fw_type: fw::SDMA0, name: "SDMA0", data: payload(f.sdma).ok_or("bad SDMA firmware")? });
    if let Some(sdma1) = f.sdma1 {
        out.push(Load { fw_type: fw::SDMA1, name: "SDMA1", data: payload(sdma1).ok_or("bad SDMA1 firmware")? });
    }
    out.push(Load { fw_type: fw::CP_CE, name: "CE", data: payload(f.ce).ok_or("bad CE firmware")? });
    out.push(Load { fw_type: fw::CP_PFP, name: "PFP", data: payload(f.pfp).ok_or("bad PFP firmware")? });
    out.push(Load { fw_type: fw::CP_ME, name: "ME", data: payload(f.me).ok_or("bad ME firmware")? });
    out.push(Load { fw_type: fw::CP_MEC, name: "MEC1", data: mec_payload(f.mec).ok_or("bad MEC firmware")? });
    if let Some(mec2) = f.mec2 {
        out.push(Load { fw_type: fw::CP_MEC, name: "MEC2", data: mec_payload(mec2).ok_or("bad MEC2 firmware")? });
    }
    rlc_parts(f.rlc, &mut out)?;
    Ok(out)
}

/// The same for GC 9, whose RLC loads nothing: the jump table of each compute
/// microcode follows it.
pub fn load_plan9<'a>(f: &Files<'a>) -> Result<Vec<Load<'a>>, &'static str> {
    let mut out = load_plan(f)?;
    for (after, name, fw_type, file) in [("MEC1", "MEC1_JT", fw::CP_MEC_ME1, Some(f.mec)), ("MEC2", "MEC2_JT", fw::CP_MEC_ME2, f.mec2)] {
        if let (Some(file), Some(at)) = (file, out.iter().position(|l| l.name == after)) {
            out.insert(at + 1, Load { fw_type, name, data: mec_jump_table(file).ok_or("bad MEC firmware")? });
        }
    }
    Ok(out)
}

/// The firmware files of one chip with GC 11.
pub struct Files11<'a> {
    /// The power manager's, unless the PSP has it already.
    pub smc: Option<&'a [u8]>,
    pub sdma: &'a [u8],
    pub pfp: &'a [u8],
    pub me: &'a [u8],
    pub mec: &'a [u8],
    /// The scheduler, and the one for the kernel's queues.
    pub mes: &'a [u8],
    pub kiq: &'a [u8],
    pub imu: &'a [u8],
    pub rlc: &'a [u8],
}

/// A part of a file whose place its header gives: the offset's at `at`, the
/// size's at `size`.
fn part_at(f: &[u8], at: usize, size: usize) -> Option<&[u8]> {
    slice(f, u32_at(f, at)?, u32_at(f, size)?)
}

/// Where a command processor of the RS64 kind starts, in its own memory; the
/// older kind starts by itself.
pub fn rs64_start(f: &[u8]) -> Option<u64> {
    fw_header(f).filter(|h| h.version.0 == 2)?;
    Some((u32_at(f, 56)? as u64) << 32 | u32_at(f, 52)? as u64)
}

/// The same as [`load_plan`] for GC 11.
pub fn load_plan11<'a>(f: &Files11<'a>) -> Result<Vec<Load<'a>>, &'static str> {
    let mut out = Vec::new();
    let mut add = |fw_type, name: &'static str, data: Option<&'a [u8]>| -> Result<(), &'static str> {
        out.push(Load { fw_type, name, data: data.filter(|d| !d.is_empty()).ok_or(name)? });
        Ok(())
    };
    if let Some(smc) = f.smc {
        add(fw::SMU, "SMC", payload(smc))?;
    }
    let sdma = fw_header(f.sdma).filter(|h| h.version.0 == 2).ok_or("SDMA")?;
    let size = |at| u32_at(f.sdma, at);
    add(fw::SDMA_TH0, "SDMA_TH0", size(36).and_then(|n| slice(f.sdma, sdma.array_offset, n)))?;
    add(fw::SDMA_TH1, "SDMA_TH1", part_at(f.sdma, 48, 52))?;
    if rs64_start(f.pfp).is_some() {
        // The code, then each pipe's copy of the data.
        let code = |f: &'a [u8]| rs64_start(f).and_then(|_| slice(f, fw_header(f)?.array_offset, u32_at(f, 36)?));
        let data = |f: &'a [u8]| part_at(f, 48, 44);
        add(fw::RS64_PFP, "RS64_PFP", code(f.pfp))?;
        add(fw::RS64_ME, "RS64_ME", code(f.me))?;
        add(fw::RS64_MEC, "RS64_MEC", code(f.mec))?;
        add(fw::RS64_PFP_P0_STACK, "RS64_PFP_P0_STACK", data(f.pfp))?;
        add(fw::RS64_PFP_P1_STACK, "RS64_PFP_P1_STACK", data(f.pfp))?;
        add(fw::RS64_ME_P0_STACK, "RS64_ME_P0_STACK", data(f.me))?;
        add(fw::RS64_ME_P1_STACK, "RS64_ME_P1_STACK", data(f.me))?;
        add(fw::RS64_MEC_P0_STACK, "RS64_MEC_P0_STACK", data(f.mec))?;
        add(fw::RS64_MEC_P1_STACK, "RS64_MEC_P1_STACK", data(f.mec))?;
        add(fw::RS64_MEC_P2_STACK, "RS64_MEC_P2_STACK", data(f.mec))?;
        add(fw::RS64_MEC_P3_STACK, "RS64_MEC_P3_STACK", data(f.mec))?;
    } else {
        add(fw::CP_PFP, "PFP", payload(f.pfp))?;
        add(fw::CP_ME, "ME", payload(f.me))?;
        add(fw::CP_MEC, "MEC1", mec_payload(f.mec))?;
    }
    add(fw::CP_MES, "MES", part_at(f.mes, 40, 36))?;
    add(fw::MES_STACK, "MES_STACK", part_at(f.mes, 52, 48))?;
    add(fw::CP_MES_KIQ, "MES_KIQ", part_at(f.kiq, 40, 36))?;
    add(fw::MES_KIQ_STACK, "MES_KIQ_STACK", part_at(f.kiq, 52, 48))?;
    let imu = fw_header(f.imu).ok_or("IMU")?.array_offset;
    let (code, data) = (u32_at(f.imu, 32).ok_or("IMU")?, u32_at(f.imu, 40).ok_or("IMU")?);
    add(fw::IMU_I, "IMU_I", slice(f.imu, imu, code))?;
    add(fw::IMU_D, "IMU_D", imu.checked_add(code).and_then(|at| slice(f.imu, at, data)))?;
    rlc_parts(f.rlc, &mut out)?;
    Ok(out)
}

/// The parts of the RLC's file, itself last.
fn rlc_parts<'a>(rlc: &'a [u8], out: &mut Vec<Load<'a>>) -> Result<(), &'static str> {
    let h = fw_header(rlc).ok_or("bad RLC firmware")?;
    if h.version.0 != 2 {
        return Err("RLC firmware is not version 2");
    }
    let minor = h.version.1;
    let mut part = |min: u16, size_at: usize, fw_type: u32, name: &'static str| -> Result<(), &'static str> {
        if minor < min {
            return Ok(());
        }
        let size = u32_at(rlc, size_at).ok_or("short RLC header")?;
        if size == 0 {
            return Ok(());
        }
        let off = u32_at(rlc, size_at + 4).ok_or("short RLC header")?;
        out.push(Load { fw_type, name, data: slice(rlc, off, size).ok_or("RLC part out of the file")? });
        Ok(())
    };
    part(4, 204, fw::GLOBAL_TAP_DELAYS, "GLOBAL_TAP_DELAYS")?;
    part(4, 212, fw::SE0_TAP_DELAYS, "SE0_TAP_DELAYS")?;
    part(4, 220, fw::SE1_TAP_DELAYS, "SE1_TAP_DELAYS")?;
    part(4, 228, fw::SE2_TAP_DELAYS, "SE2_TAP_DELAYS")?;
    part(4, 236, fw::SE3_TAP_DELAYS, "SE3_TAP_DELAYS")?;
    part(1, 116, fw::RLC_RESTORE_LIST_SRM_CNTL, "RLC_RESTORE_LIST_CNTL")?;
    part(1, 132, fw::RLC_RESTORE_LIST_GPM_MEM, "RLC_RESTORE_LIST_GPM")?;
    part(1, 148, fw::RLC_RESTORE_LIST_SRM_MEM, "RLC_RESTORE_LIST_SRM")?;
    part(2, 156, fw::RLC_IRAM, "RLC_IRAM")?;
    part(2, 164, fw::RLC_DRAM_BOOT, "RLC_DRAM")?;
    part(3, 180, fw::RLC_P, "RLC_P")?;
    part(3, 196, fw::RLC_V, "RLC_V")?;
    out.push(Load { fw_type: fw::RLC_G, name: "RLC_G", data: payload(rlc).ok_or("bad RLC firmware")? });
    Ok(())
}

// ----------------------------------------------------------------------------
// The PSP

/// Bootloader commands written to C2PMSG_35.
pub mod bl {
    pub const LOAD_SYSDRV: u32 = 0x1_0000;
    pub const LOAD_SOSDRV: u32 = 0x2_0000;
    pub const LOAD_KEY_DATABASE: u32 = 0x8_0000;
    pub const LOAD_SOCDRV: u32 = 0xb_0000;
    pub const LOAD_DBGDRV: u32 = 0xc_0000;
    pub const LOAD_INTFDRV: u32 = 0xd_0000;
    pub const LOAD_RASDRV: u32 = 0xe_0000;
    pub const LOAD_TOS_SPL_TABLE: u32 = 0x1000_0000;
}

/// The bootloader or the ring is ready: bit 31 set, status 0.
pub fn psp_ready(v: u32) -> bool {
    v & 0x8000_ffff == 0x8000_0000
}

pub const RING_TYPE_KM: u32 = 2;
pub const RING_BYTES: u32 = 0x1000;
pub const FRAME_DWORDS: u32 = 16;
pub const TMR_SIZE: u32 = 0x40_0000;

pub const CMD_SETUP_TMR: u32 = 5;
pub const CMD_LOAD_IP_FW: u32 = 6;
pub const CMD_LOAD_TOC: u32 = 0x20;
pub const CMD_AUTOLOAD_RLC: u32 = 0x21;
/// The response status inside the command buffer.
pub const RESP_STATUS: usize = 864;
/// How big a trusted memory region the table of contents asks for.
pub const RESP_TMR_SIZE: usize = 880;
pub const CMD_BYTES: usize = 1024;

fn lo(v: u64) -> u32 {
    v as u32
}

fn hi(v: u64) -> u32 {
    (v >> 32) as u32
}

/// A `psp_gfx_cmd_resp` (its first 1024 bytes, as dwords).
pub fn psp_cmd(id: u32, args: &[u32]) -> [u32; CMD_BYTES / 4] {
    let mut c = [0u32; CMD_BYTES / 4];
    c[2] = id;
    c[7..7 + args.len()].copy_from_slice(args);
    c
}

/// SETUP_TMR: the trusted memory region, by GPU address and by its place in
/// video memory.
pub fn cmd_setup_tmr(mc: u64, size: u32, vram_pa: u64) -> [u32; CMD_BYTES / 4] {
    psp_cmd(CMD_SETUP_TMR, &[lo(mc), hi(mc), size, 1 << 1, lo(vram_pa), hi(vram_pa)])
}

pub fn cmd_load_ip_fw(mc: u64, size: u32, fw_type: u32) -> [u32; CMD_BYTES / 4] {
    psp_cmd(CMD_LOAD_IP_FW, &[lo(mc), hi(mc), size, fw_type])
}

/// A `psp_gfx_rb_frame` on the kernel-mode ring.
pub fn rb_frame(cmd_mc: u64, fence_mc: u64, fence: u32) -> [u32; FRAME_DWORDS as usize] {
    let mut f = [0u32; FRAME_DWORDS as usize];
    f[0] = lo(cmd_mc);
    f[1] = hi(cmd_mc);
    f[3] = lo(fence_mc);
    f[4] = hi(fence_mc);
    f[5] = fence;
    f
}

/// The frame slot (in dwords) for the write pointer read from C2PMSG_67, and
/// the write pointer to write back after filling it.
pub fn ring_slot(wptr: u32) -> (u32, u32) {
    let dw = RING_BYTES / 4;
    let slot = wptr % dw;
    (slot, (slot + FRAME_DWORDS) % dw)
}

// ----------------------------------------------------------------------------
// SDMA packets

pub const SDMA_OP_NOP: u32 = 0;
pub const SDMA_OP_WRITE: u32 = 2;
pub const SDMA_SUBOP_WRITE_LINEAR: u32 = 0;

/// WRITE_LINEAR of one dword, padded with NOPs to 8 dwords.
pub fn sdma_write(addr: u64, value: u32) -> [u32; 8] {
    [SDMA_OP_WRITE | SDMA_SUBOP_WRITE_LINEAR << 8, lo(addr), hi(addr), 0, value, SDMA_OP_NOP, SDMA_OP_NOP, SDMA_OP_NOP]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put32(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn raven_without_a_table() {
        let of = |device, strap| raven(device, strap).map(|l| (find_ip(&l, hwid::DMU).unwrap().version, find_ip(&l, hwid::GC).unwrap().version));
        assert_eq!(of(0x15dd, 0), Some(((1, 0, 0), (9, 1, 0))));
        assert_eq!(of(0x15d8, 0x0800_0000), Some(((1, 0, 1), (9, 2, 2))));
        assert_eq!(of(0x1636, 0), None);
        assert_eq!(display_engine((1, 0, 1)).map(|e| e.1), Some(3));
        for (device, gc) in [(0x687f, (9, 0, 1)), (0x69af, (9, 2, 1)), (0x66af, (9, 4, 0))] {
            let l = vega(device).unwrap();
            assert_eq!(find_ip(&l, hwid::GC).unwrap().version, gc);
            assert_eq!(display_engine(find_ip(&l, hwid::DMU).unwrap().version).map(|e| e.0.name), Some("DCE 12.0"));
            assert!(rom_place(find_ip(&l, hwid::SMUIO).unwrap().version).is_some());
        }
        assert_eq!(vega(0x67df), None);
        for (device, pipes) in [(0x67df, 6), (0x67ff, 5), (0x699f, 5)] {
            let l = older(device).unwrap();
            assert_eq!(display_engine(find_ip(&l, hwid::DMU).unwrap().version).map(|e| (e.0.name, e.1)), Some(("DCE 11.2", pipes)));
            assert!(rom_place(find_ip(&l, hwid::SMUIO).unwrap().version).is_some());
        }
        for (device, name, pipes) in [(0x6798, "DCE 6.0", 6), (0x6818, "DCE 6.0", 6), (0x683d, "DCE 6.0", 6), (0x6613, "DCE 6.0", 2), (0x6658, "DCE 8.0", 6), (0x67b1, "DCE 8.0", 6), (0x130f, "DCE 8.0", 4), (0x9830, "DCE 8.0", 2), (0x9851, "DCE 8.0", 2), (0x6939, "DCE 10.0", 6), (0x7300, "DCE 10.0", 6), (0x9874, "DCE 11.0", 3), (0x98e4, "DCE 11.0", 2)] {
            let l = older(device).unwrap();
            assert_eq!(display_engine(find_ip(&l, hwid::DMU).unwrap().version).map(|e| (e.0.name, e.1)), Some((name, pipes)));
        }
        assert_eq!(older(0x687f), None);
    }

    #[test]
    fn finds_the_video_bios() {
        let mut t = vec![0u8; 76];
        put32(&mut t, 52, 76);
        for (bus, id, fill) in [(3u32, 0x73bf_1002u32, 1u8), (8, 0x1638_1002, 2)] {
            for w in [bus, 0, 0, id, 0, 0, 512] {
                t.extend_from_slice(&w.to_le_bytes());
            }
            t.extend_from_slice(&[0x55, 0xaa, 1, fill]);
            t.resize(t.len() + 508, 0);
        }
        assert_eq!(vfct_image(&t, (8, 0, 0), (0x1002, 0x1638)).unwrap()[3], 2);
        assert_eq!(vfct_image(&t, (3, 0, 0), (0x1002, 0x73bf)).unwrap().len(), 512);
        assert!(vfct_image(&t, (9, 0, 0), (0x1002, 0x1638)).is_none());
        put32(&mut t, 76 + 24, u32::MAX);
        assert!(vfct_image(&t, (8, 0, 0), (0x1002, 0x1638)).is_none());
        assert_eq!((bios_len(&[0x55, 0xaa, 128]), bios_len(&[0x55, 0xaa]), bios_len(&[0; 8])), (Some(65536), None, None));
    }

    fn put16(b: &mut [u8], off: usize, v: u16) {
        b[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn chips() {
        assert_eq!(chip(0x73ff), Some(Chip::DimgreyCavefish));
        assert_eq!(chip(0x73bf), Some(Chip::SiennaCichlid));
        assert_eq!(chip(0x73df), Some(Chip::NavyFlounder));
        assert_eq!(chip(0x743f), Some(Chip::BeigeGoby));
        assert_eq!([0x731f, 0x7362, 0x7340].map(chip), [Some(Chip::Navi10), Some(Chip::Navi12), Some(Chip::Navi14)]);
        assert_eq!(chip(0x7311), None);
        assert_eq!(Chip::DimgreyCavefish.fw_name(), "dimgrey_cavefish");
        assert_eq!(Chip::BeigeGoby.sdma_engines(), 1);
    }

    #[test]
    fn bases_match_linux_constants() {
        // RCC_CONFIG_MEMSIZE (0xde3) is NBIO segment 2 + 0xc3, C2PMSG_33
        // (0x16061) is MP0 segment 0 + 0x61.
        assert_eq!(default_base(hwid::NBIF, 2).unwrap() + 0xc3, reg::RCC_CONFIG_MEMSIZE);
        assert_eq!(default_base(hwid::MP0, 0).unwrap() + 0x61, 0x16061);
        assert_eq!(default_base(hwid::GC, 1), Some(0xa000));
        assert_eq!(default_base(hwid::OSSSYS, 0), None);
    }

    #[test]
    fn fields() {
        // 4 KiB ring = 1024 dwords: RB_SIZE 10.
        assert_eq!(sdma_rb_cntl(0x1, 4096), (10 << 1) | (4 << 16));
        assert_eq!(sdma_utcl1_cntl(0xffff_ffff) & 0xe3e, (9 << 1) | (3 << 9));
        assert_eq!(l1_tlb_cntl(0), 0x1859);
        let (s, e) = fb_range(0x8000, 0x83ff);
        assert_eq!((s, e), (0x80_0000_0000, 0x83_ffff_ffff));
        assert!(aperture_covers((s >> 18) as u32, (e >> 18) as u32, s, e));
        assert!(!aperture_covers(0x3f_ffff, 0, s, e));
    }

    fn discovery() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        put32(&mut b, 0, BINARY_SIGNATURE);
        put16(&mut b, 4, 1);
        let t = 0x60;
        put16(&mut b, 12, t as u16);
        put32(&mut b, t, DISCOVERY_TABLE_SIGNATURE);
        put16(&mut b, t + 4, 3);
        put16(&mut b, t + 12, 1);
        let die = 0x100;
        put16(&mut b, t + 16, die as u16);
        put16(&mut b, die + 2, 2);
        // GC 10.3.2 with two bases, then MP0 11.0.11 with one.
        let p = die + 4;
        put16(&mut b, p, hwid::GC);
        b[p + 3] = 2;
        b[p + 4..p + 7].copy_from_slice(&[10, 3, 2]);
        put32(&mut b, p + 8, 0x1260);
        put32(&mut b, p + 12, 0xa000);
        let p = p + 16;
        put16(&mut b, p, hwid::MP0);
        b[p + 3] = 1;
        b[p + 4..p + 7].copy_from_slice(&[11, 0, 11]);
        put32(&mut b, p + 8, 0x16000);
        let size = 0x140u16;
        put16(&mut b, 10, size);
        let sum = byte_sum(&b[10..size as usize]);
        put16(&mut b, 8, sum);
        b
    }

    #[test]
    fn discovery_table() {
        let b = discovery();
        let ips = parse_discovery(&b).unwrap();
        assert_eq!(ips.len(), 2);
        let gc = find_ip(&ips, hwid::GC).unwrap();
        assert_eq!(gc.version, (10, 3, 2));
        assert_eq!(gc.bases, vec![0x1260, 0xa000]);
        assert_eq!(find_ip(&ips, hwid::MP0).unwrap().bases, vec![0x16000]);
        assert_eq!(gc_family(10, 3), Some("RDNA2"));
        assert_eq!(gc_family(11, 0), Some("RDNA3 (Radeon RX 7000)"));
        assert_eq!(gc_family(5, 0), None);
        let mut bad = b.clone();
        bad[0x120] ^= 1;
        assert_eq!(parse_discovery(&bad), Err("discovery checksum mismatch"));
        assert!(parse_discovery(&[0; 16]).is_err());
    }

    fn header(total: usize, major: u16, minor: u16, ucode: u32, array: u32) -> Vec<u8> {
        let mut f = vec![0u8; total];
        put32(&mut f, 0, total as u32);
        put16(&mut f, 8, major);
        put16(&mut f, 10, minor);
        put32(&mut f, 20, ucode);
        put32(&mut f, 24, array);
        f
    }

    #[test]
    fn firmware_parts() {
        let mut mec = header(0x200, 1, 0, 0x100, 0x100);
        put32(&mut mec, 40, 0x10); // 16 dwords of jump table
        assert_eq!(payload(&mec).unwrap().len(), 0x100);
        assert_eq!(mec_payload(&mec).unwrap().len(), 0xc0);
        assert!(payload(&header(0x100, 1, 0, 0x100, 0x100)).is_none());

        let mut sos = header(0x400, 1, 3, 0, 0x100);
        put32(&mut sos, 36, 0x80); // sos at +0x80
        put32(&mut sos, 40, 0x40);
        put32(&mut sos, 60, 0x100); // kdb at +0x100, 0x20 bytes
        put32(&mut sos, 64, 0x20);
        put32(&mut sos, 72, 0x200); // spl at +0x200, 0x10 bytes
        put32(&mut sos, 76, 0x10);
        sos[0x100] = 0xaa;
        sos[0x180] = 0xbb;
        sos[0x200] = 0xcc;
        sos[0x300] = 0xdd;
        let p = sos_parts(&sos).unwrap();
        assert_eq!((p.sys.len(), p.sys[0]), (0x80, 0xaa));
        assert_eq!((p.sos.len(), p.sos[0]), (0x40, 0xbb));
        assert_eq!(p.kdb.unwrap()[0], 0xcc);
        assert_eq!(p.spl.unwrap()[0], 0xdd);
    }

    #[test]
    fn parses_a_list_of_psp_parts() {
        let mut f = vec![0u8; 0x400];
        put32(&mut f, 0, 0x400);
        put16(&mut f, 8, 2);
        put32(&mut f, 24, 0x100);
        put32(&mut f, 32, 5);
        for (i, kind) in [2u32, 1, 4, 7, 9].into_iter().enumerate() {
            put32(&mut f, 36 + i * 16, kind);
            put32(&mut f, 36 + i * 16 + 8, i as u32 * 0x40);
            put32(&mut f, 36 + i * 16 + 12, if kind == 9 { 0 } else { 0x40 });
            f[0x100 + i * 0x40] = kind as u8;
        }
        let p = sos_parts(&f).unwrap();
        assert_eq!(p.toc.unwrap()[0], 4);
        let order: Vec<_> = p.steps().iter().map(|s| (s.1, s.2[0])).collect();
        assert_eq!(order, [(bl::LOAD_SYSDRV, 2), (bl::LOAD_SOCDRV, 7), (bl::LOAD_SOSDRV, 1)]);
        put32(&mut f, 36 + 12, 0x1000);
        assert!(sos_parts(&f).is_none());
    }

    /// Every engine with a microcontroller has its firmware's name.
    #[test]
    fn microcontroller_files() {
        assert_eq!((flush_place((7, 7, 0)), flush_place((7, 11, 0))), ((2, 0x12d), (5, 0x8e4d)));
        for (a, b, c) in (1..5).flat_map(|a| (0..8).flat_map(move |b| (0..8).map(move |c| (a, b, c)))) {
            let recent = display_engine((a, b, c)).is_some() && (a, b) >= (3, 1);
            assert_eq!(display_firmware((a, b, c)).is_some(), recent, "{a}.{b}.{c}");
        }
        assert!(security_firmware((11, 0, 7)).is_none());
    }

    /// The first words of the real sienna_cichlid_me.bin.
    #[test]
    fn real_header() {
        let mut f = vec![0u8; 0x4_0500];
        let words = [0x4_0500, 0x2c, 1, 0x3_000a, 0x40, 0x4_0400, 0x100, 0x427b_d5dc];
        for (i, w) in words.iter().enumerate() {
            put32(&mut f, i * 4, *w);
        }
        let h = fw_header(&f).unwrap();
        assert_eq!((h.version, h.ucode_version, h.ucode_size, h.array_offset), ((1, 0), 0x40, 0x4_0400, 0x100));
        assert_eq!(payload(&f).unwrap().len(), 0x4_0400);
    }

    /// Every file of linux-firmware for these chips, when `AMDGPU_FIRMWARE`
    /// names a folder that has them.
    #[test]
    fn real_files() {
        let Ok(dir) = std::env::var("AMDGPU_FIRMWARE") else { return };
        for chip in ["sienna_cichlid", "navy_flounder", "dimgrey_cavefish", "beige_goby"] {
            let get = |p: &str| std::fs::read(format!("{dir}/{chip}_{p}.bin")).unwrap_or_else(|e| panic!("{chip} {p}: {e}"));
            let (smc, sdma, ce, pfp, me, mec, mec2, rlc, sos) =
                (get("smc"), get("sdma"), get("ce"), get("pfp"), get("me"), get("mec"), get("mec2"), get("rlc"), get("sos"));
            let files = Files {
                smc: Some(&smc),
                sdma: &sdma,
                sdma1: None,
                ce: &ce,
                pfp: &pfp,
                me: &me,
                mec: &mec,
                mec2: Some(&mec2),
                rlc: &rlc,
            };
            let plan = load_plan(&files).unwrap();
            let p = sos_parts(&sos).unwrap();
            println!("{chip}: {:?}", plan.iter().map(|l| (l.name, l.data.len())).collect::<Vec<_>>());
            println!("  sys {} sos {} kdb {:?} spl {:?}", p.sys.len(), p.sos.len(), p.kdb.map(|v| v.len()), p.spl.map(|v| v.len()));
            assert!(plan.len() >= 15 && p.kdb.is_some() && p.spl.is_some());
        }
        // The first generation: two SDMA files, and the PSP's table of contents.
        for (chip, wks) in [(Chip::Navi10, ""), (Chip::Navi12, ""), (Chip::Navi14, ""), (Chip::Navi14, "_wks")] {
            let get = |p: &str| std::fs::read(format!("{dir}/{}_{p}.bin", chip.fw_name())).unwrap_or_else(|e| panic!("{chip:?} {p}: {e}"));
            let cp = |p: &str| get(&format!("{p}{wks}"));
            let (smc, sdma, sdma1, rlc, sos) = (get("smc"), get("sdma"), get("sdma1"), get("rlc"), get("sos"));
            let (ce, pfp, me, mec) = (cp("ce"), cp("pfp"), cp("me"), cp("mec"));
            assert_eq!(chip.sdma_fw(), format!("{}_sdma", chip.fw_name()));
            let files =
                Files { smc: Some(&smc), sdma: &sdma, sdma1: Some(&sdma1), ce: &ce, pfp: &pfp, me: &me, mec: &mec, mec2: Some(&mec), rlc: &rlc };
            let plan = load_plan(&files).unwrap();
            assert_eq!(plan[..8].iter().map(|l| l.name).collect::<Vec<_>>(), ["SMC", "SDMA0", "SDMA1", "CE", "PFP", "ME", "MEC1", "MEC2"]);
            assert_eq!(plan.last().unwrap().name, "RLC_G");
            assert!(plan.iter().map(|l| l.data.len().next_multiple_of(4096)).sum::<usize>() <= 10 << 20);
            let p = sos_parts(&sos).unwrap();
            let toc = p.toc.unwrap();
            println!("{chip:?}: toc {} {:x?} kdb {:?}", toc.len(), &toc[..16], p.kdb.map(|v| v.len()));
            assert!(p.kdb.is_some() && p.spl.is_none() && toc.len() == 0x600);
        }
        // Inside processors: no power manager's nor PSP's own firmware.
        for chip in [Chip::VanGogh, Chip::Rembrandt, Chip::Raphael, Chip::Mendocino] {
            let file = |name: &str| std::fs::read(format!("{dir}/{name}.bin")).unwrap_or_else(|e| panic!("{name}: {e}"));
            let get = |p: &str| file(&format!("{}_{p}", chip.fw_name()));
            let (sdma, ce, pfp, me, mec, rlc) = (file(chip.sdma_fw()), get("ce"), get("pfp"), get("me"), get("mec"), get("rlc"));
            let files = Files { smc: None, sdma: &sdma, sdma1: None, ce: &ce, pfp: &pfp, me: &me, mec: &mec, mec2: Some(&mec), rlc: &rlc };
            let plan = load_plan(&files).unwrap();
            println!("{chip:?}: {:?}", plan.iter().map(|l| (l.name, l.data.len())).collect::<Vec<_>>());
            assert_eq!(plan[..6].iter().map(|l| l.name).collect::<Vec<_>>(), ["SDMA0", "CE", "PFP", "ME", "MEC1", "MEC2"]);
            assert!(plan.len() >= 10 && plan.last().unwrap().name == "RLC_G");
            // What main.rs has room for.
            assert!(plan.iter().map(|l| l.data.len().next_multiple_of(4096)).sum::<usize>() <= 10 << 20);
        }
    }

    /// The same for GC 11.
    #[test]
    fn real_files_of_the_third_generation() {
        let Ok(dir) = std::env::var("AMDGPU_FIRMWARE") else { return };
        let file = |name: &str| std::fs::read(format!("{dir}/{name}.bin")).unwrap_or_else(|e| panic!("{name}: {e}"));
        for chip in [Chip::Navi31, Chip::Navi32, Chip::Navi33, Chip::Phoenix, Chip::Phoenix2, Chip::Strix] {
            let get = |p: &str| file(&format!("{}_{p}", chip.fw_name()));
            let (sdma, pfp, me, mec, rlc) = (file(chip.sdma_fw()), get("pfp"), get("me"), get("mec"), get("rlc"));
            let (mes, kiq, imu) = (get("mes_2"), get("mes1"), get("imu"));
            let files = Files11 { smc: None, sdma: &sdma, pfp: &pfp, me: &me, mec: &mec, mes: &mes, kiq: &kiq, imu: &imu, rlc: &rlc };
            let plan = load_plan11(&files).unwrap();
            println!("{chip:?}: {:?}", plan.iter().map(|l| (l.name, l.data.len())).collect::<Vec<_>>());
            let rs64 = !chip.inside();
            assert_eq!([&pfp, &me, &mec].map(|f| rs64_start(f)), [rs64.then_some(0x7_0000_0000_3000); 3], "{chip:?}");
            assert_eq!(plan.iter().filter(|l| l.name.starts_with("RS64_")).count(), if rs64 { 11 } else { 0 });
            assert_eq!([plan[0].name, plan[1].name, plan.last().unwrap().name], ["SDMA_TH0", "SDMA_TH1", "RLC_G"]);
            // The two parts of the IMU's file fill it.
            let part = |n: &str| plan.iter().find(|l| l.name == n).unwrap().data;
            assert_eq!(part("IMU_I").len() + part("IMU_D").len() + 256, imu.len());
            assert!(["RLC_IRAM", "RLC_DRAM", "RLC_P"].iter().all(|n| !part(n).is_empty()), "{chip:?}");
            // Empty in the files of the ones inside processors.
            assert_eq!(plan.iter().any(|l| l.name == "RLC_V"), rs64);
            assert!(plan.iter().map(|l| l.data.len().next_multiple_of(4096)).sum::<usize>() <= 10 << 20);
        }
        let other = file("gc_11_0_0_rlc_1");
        assert!(rlc_parts(&other, &mut Vec::new()).is_ok());
        for v in [0, 7, 10] {
            let (name, _) = power_firmware((13, 0, v)).unwrap();
            assert!((200 << 10..1 << 20).contains(&payload(&file(name)).unwrap().len()));
        }
    }

    /// The same for GC 9.
    #[test]
    fn real_files_of_the_ninth_generation() {
        let Ok(dir) = std::env::var("AMDGPU_FIRMWARE") else { return };
        let file = |name: &str| std::fs::read(format!("{dir}/{name}.bin")).unwrap_or_else(|e| panic!("{name}: {e}"));
        for chip in NINTH {
            let get = |p: &str| file(&format!("{}_{p}", chip.fw_name()));
            let (sdma, ce, pfp, me, mec, rlc) = (file(chip.sdma_fw()), get("ce"), get("pfp"), get("me"), get("mec"), get("rlc"));
            let card = !chip.inside();
            let (smc, sdma1) = (card.then(|| get("smc")), card.then(|| get("sdma1")));
            let mec2 = (!matches!(chip, Chip::Renoir | Chip::Cezanne)).then(|| get("mec2"));
            let files = Files {
                smc: smc.as_deref(),
                sdma: &sdma,
                sdma1: sdma1.as_deref(),
                ce: &ce,
                pfp: &pfp,
                me: &me,
                mec: &mec,
                mec2: mec2.as_deref(),
                rlc: &rlc,
            };
            let plan = load_plan9(&files).unwrap();
            println!("{chip:?}: {:?}", plan.iter().map(|l| (l.name, l.data.len())).collect::<Vec<_>>());
            let part = |n: &str| plan.iter().find(|l| l.name == n);
            // The microcode and its jump table fill the file.
            for (name, table, kind, f) in [("MEC1", "MEC1_JT", 5, Some(&mec)), ("MEC2", "MEC2_JT", 6, mec2.as_ref())] {
                assert_eq!(part(table).is_some(), f.is_some(), "{chip:?}");
                let Some(f) = f else { continue };
                assert_eq!(part(name).unwrap().data.len() + part(table).unwrap().data.len(), payload(f).unwrap().len());
                assert_eq!(part(table).unwrap().fw_type, kind);
            }
            assert_eq!(plan.last().unwrap().name, "RLC_G");
            if card {
                let sos = get("sos");
                let s = sos_parts(&sos).unwrap();
                assert!(!s.sys.is_empty() && !s.sos.is_empty(), "{chip:?}");
            }
            if !matches!(chip, Chip::Renoir | Chip::Cezanne | Chip::Vega20) {
                assert!(gfx::gpu_info(payload(&get("gpu_info")).unwrap()).is_some(), "{chip:?}");
            }
        }
        for (chip, revision, smu) in [(Chip::Picasso, 0xc8, 0), (Chip::Raven, 0, 0x4_1e2b)] {
            let name = chip.rlc_suffix(revision, smu);
            assert_ne!(name, "rlc");
            assert!(rlc_parts(&file(&format!("{}_{name}", chip.fw_name())), &mut Vec::new()).is_ok());
        }
        assert!(payload(&file("vega10_acg_smc")).is_some());
    }

    const NINTH: [Chip; 8] =
        [Chip::Vega10, Chip::Vega12, Chip::Vega20, Chip::Raven, Chip::Raven2, Chip::Picasso, Chip::Renoir, Chip::Cezanne];

    #[test]
    fn ninth_generation() {
        use Chip::*;
        let of = |v, device| chip_of(v).map(|c| c.refine(device));
        let found = [
            ((9, 0, 1), 0x687f),
            ((9, 2, 1), 0x69af),
            ((9, 4, 0), 0x66af),
            ((9, 1, 0), 0x15dd),
            ((9, 2, 2), 0x15d8),
            ((9, 1, 0), 0x15d8),
            ((9, 3, 0), 0x1636),
            ((9, 3, 0), 0x1638),
        ];
        assert_eq!(found.map(|(v, d)| of(v, d).unwrap()), NINTH);
        assert_eq!(of((9, 4, 3), 0), None);
        assert_eq!(Navi10.refine(0x15d8), Navi10);
        assert!(NINTH.iter().all(|c| c.ninth() && !c.third() && !c.first() && !c.bypasses()));
        assert!(!Navi10.ninth() && !Phoenix.ninth() && !SiennaCichlid.ninth());
        assert_eq!(NINTH.map(|c| c.inside()), [false, false, false, true, true, true, true, true]);
        assert_eq!(NINTH.map(|c| c.clock((9, 0, 0)).is_some()), [false, false, false, false, false, false, true, true]);
        assert_eq!(NINTH.map(|c| c.family()), [141, 141, 141, 142, 142, 142, 142, 142]);
        assert_eq!(NINTH.map(|c| c.external_revision(0, 1)), [1, 0x15, 0x29, 0x21, 0x7a, 0x42, 0x92, 0xa2]);
        assert_eq!(NINTH.map(|c| c.sdma_engines()), [2, 2, 2, 1, 1, 1, 1, 1]);
        assert_eq!(
            [
                (Raven, 0, 0x4_1e2a),
                (Raven, 0, 0x4_1e2b),
                (Picasso, 0xcf, 0),
                (Picasso, 0xd0, 0),
                (Picasso, 0xd8, 0),
                (Navi31, 0xce, 0),
                (Navi31, 0, 0)
            ]
            .map(|(c, r, s)| c.rlc_suffix(r, s)),
            ["rlc", "kicker_rlc", "rlc_am4", "rlc", "rlc_am4", "rlc_1", "rlc"]
        );
        assert!(NINTH.iter().all(|c| display_engine(c.display_versions().0).is_some() && memory_place(c.display_versions().1).is_some()));
        // Everything the start needs has a place, where no table says it.
        for l in [vega(0x687f), vega(0x69af), vega(0x66af), raven(0x15dd, 0), raven(0x15d8, 8 << 24)].map(Option::unwrap) {
            for id in [hwid::GC, hwid::MMHUB, hwid::DMU, hwid::SDMA0, hwid::HDP, hwid::NBIF, hwid::MP0, hwid::MP1] {
                assert!(find_ip(&l, id).is_some(), "{id}");
            }
            let of = |id| find_ip(&l, id).unwrap();
            let chip = chip_of(of(hwid::GC).version).unwrap();
            assert!(chip.ninth());
            assert_eq!(chip.display_versions().0, of(hwid::DMU).version);
            assert_eq!(
                (of(hwid::GC).bases[0], of(hwid::SDMA0).bases[0], of(hwid::HDP).bases[0], of(hwid::MP0).bases[0]),
                (0x2000, 0x1260, 0xf20, 0x1_6000)
            );
        }
        // Registers elsewhere, and the same.
        assert_eq!(Vega10.place(gc103::r::GRBM_STATUS), (0, 4));
        assert_eq!(Vega10.place(gc103::r::RLC_CNTL), gc103::r::RLC_CNTL);
        for own in [
            gc090::RLC_LB_CNTL,
            gc090::RLC_CAPTURE_GPU_CLOCK_COUNT,
            gc090::RLC_SERDES_CU_MASTER_BUSY,
            gc090::RLC_CGCG_CGLS_CTRL,
            gc090::VGT_INDEX_TYPE,
        ] {
            assert_eq!(Vega10.place(own), own);
        }
        let hub = [memory_place((9, 1, 0)), memory_place((9, 3, 0)), memory_place((9, 4, 0))];
        assert_eq!(hub, [Some((0, 0x82c, 0x82d, 0x817)); 3]);
    }

    #[test]
    fn third_generation() {
        use Chip::*;
        let all = [0, 1, 2, 3, 4].map(|s| chip_of((11, 0, s)).unwrap());
        assert_eq!(all, [Navi31, Phoenix, Navi33, Navi32, Phoenix2]);
        assert!(all.iter().all(|c| c.third()
            && !c.first()
            && !c.bypasses()
            && c.clock((13, 0, 0)) == Some((0x2d, 0x2e))
            && c.cp_suffix(0, 0).is_empty()));
        assert!((0..8).all(|s| !chip_of((10, 3, s)).unwrap().third()) && !Navi10.third());
        assert_eq!(all.map(|c| c.inside()), [false, true, false, false, true]);
        assert_eq!(all.map(|c| c.family()), [145, 148, 145, 145, 148]);
        assert_eq!(all.map(|c| c.external_revision(0, 1)), [2, 2, 0x11, 0x21, 0x81]);
        assert_eq!(all.map(|c| c.sdma_engines()), [2, 1, 2, 2, 1]);
        assert_eq!(all.map(|c| c.sdma_fw()), ["sdma_6_0_0", "sdma_6_0_1", "sdma_6_0_2", "sdma_6_0_3", "sdma_6_0_1"]);
        assert!(all.iter().all(|c| display_engine(c.display_versions().0).is_some() && memory_place(c.display_versions().1).is_some()));
        assert_eq!([0, 7, 10].map(|v| power_firmware((13, 0, v)).unwrap().1), [true, true, false]);
        assert!([(11, 0, 7), (13, 0, 4)].iter().all(|&v| power_firmware(v).is_none()));
        // Registers elsewhere, by chip and generation.
        let place = |c: Chip, reg| c.place(reg);
        assert_eq!([Navi31, Navi32, SiennaCichlid].map(|c| place(c, (0, reg::GCVM_L2_CNTL)).1), [0x15bc, 0x15c0, 0x15bc]);
        assert_eq!([Navi31, Phoenix, SiennaCichlid].map(|c| place(c, gc103::r::RLC_RLCS_BOOTLOAD_STATUS).1), [0x4e82, 0x4e7e, 0x4e8d]);
        assert_eq!([Navi31, Navi32].map(|c| place(c, (0, reg::GCMC_VM_MX_L1_TLB_CNTL)).1), [0x167f, 0x168f]);
        assert_eq!(place(Navi33, (0, reg::SDMA0_F32_CNTL)), (1, 0x589a));
        // GC 11.5: the memory hub is 4 registers further, the rest where it was.
        assert_eq!(chip_of((11, 5, 0)), Some(Strix));
        assert_eq!([(11, 5, 1), (11, 5, 2), (11, 5, 3)].map(chip_of), [None; 3]);
        assert!(Strix.third() && Strix.inside() && !Strix.bypasses());
        assert_eq!((Strix.family(), Strix.sdma_engines(), Strix.sdma_fw()), (150, 1, "sdma_6_1_0"));
        assert_eq!([0, 1, 4].map(|r| Strix.external_revision(0x150e, r)), [1, 0x11, 0x14]);
        assert_eq!([(14, 0, 0), (15, 0, 0)].map(|v| Strix.clock(v)), [Some((0x2d, 0x2e)), Some((0x30, 0x31))]);
        assert_eq!(SiennaCichlid.clock((15, 0, 0)), Some((0x102, 0x103)));
        let (engine, hub) = Strix.display_versions();
        assert!(display_engine(engine).is_some());
        assert_eq!(memory_place(hub), Some((1, 0x9ec, 0x9ed, 0x9d7)));
        use gc103::r;
        for (reg, at) in [
            (r::GCVM_L2_CNTL, 0x15c0),
            (r::GCVM_L2_CNTL4, 0x15d8),
            (r::GCVM_L2_CNTL5, 0x15de),
            (r::GCVM_L2_PROTECTION_FAULT_STATUS, 0x15cc),
            (r::GCVM_CONTEXT0_CNTL, 0x168c),
            (r::GCVM_INVALIDATE_ENG0_REQ, 0x16af),
            (r::GCVM_CONTEXT0_PAGE_TABLE_BASE_ADDR_LO32, 0x16f7),
            (r::GCVM_CONTEXT0_PAGE_TABLE_END_ADDR_HI32, 0x1738),
            (r::GCUTCL2_HARVEST_BYPASS_GROUPS, 0x15ba),
            ((0, reg::GCMC_VM_MX_L1_TLB_CNTL), 0x1683),
            ((0, reg::GCMC_VM_AGP_TOP), 0x167e),
            ((0, reg::GCMC_VM_SYSTEM_APERTURE_LOW_ADDR), 0x1681),
        ] {
            assert_eq!(place(Strix, reg), (0, at));
        }
        assert_eq!(place(Strix, r::RLC_RLCS_BOOTLOAD_STATUS).1, 0x4e7e);
        assert_eq!(place(Strix, (0, reg::SDMA0_F32_CNTL)), (1, 0x589a));
        // GC 11's own are already at their place.
        use gc110::*;
        for own in [
            CP_PFP_PRGRM_CNTR_START,
            CP_PFP_PRGRM_CNTR_START_HI,
            CP_ME_PRGRM_CNTR_START,
            CP_ME_PRGRM_CNTR_START_HI,
            CP_MEC_RS64_PRGRM_CNTR_START,
            CP_MEC_RS64_PRGRM_CNTR_START_HI,
            CP_MEC_RS64_CNTL,
            CP_DEBUG,
            SDMA0_FREEZE,
            SDMA0_UTCL1_PAGE,
            SDMA0_QUEUE0_PREEMPT,
        ] {
            assert!(all.iter().all(|c| c.place(own) == own), "{own:?}");
        }
        assert_eq!(sdma6_rb_cntl(0, 0x1000), 10 << 1 | 0x80_1800);
        assert_eq!(sdma6_rb_cntl(u32::MAX, 0x1000), 0xffff_fed4);
        assert_eq!(sdma6_utcl1_cntl(0), 0x609);
        assert_eq!(sdma6_utcl1_cntl(u32::MAX), 0xffff_ffe9);
    }

    /// The parts of GC 11's files, where their headers say, in the order AMD
    /// loads them.
    #[test]
    fn plan_of_the_third_generation() {
        // 256 bytes of header, then `parts` bytes numbered by part.
        let make = |major: u16, fields: &[(usize, u32)], len: usize| {
            let mut f = vec![0u8; 256 + len];
            let mut put = |at: usize, v: u32| f[at..at + 4].copy_from_slice(&v.to_le_bytes());
            put(0, 256 + len as u32);
            put(8, major as u32);
            put(20, len as u32);
            put(24, 256);
            for &(at, v) in fields {
                put(at, v);
            }
            for i in 0..len {
                f[256 + i] = (i / 16) as u8;
            }
            f
        };
        let sdma = make(2, &[(36, 0x20), (48, 0x120), (52, 0x10)], 0x30);
        let rs = make(2, &[(36, 0x20), (40, 0), (44, 0x10), (48, 0x120), (52, 0x3000), (56, 7)], 0x30);
        let old = make(1, &[], 0x30);
        let mes = make(1, &[(36, 0x10), (40, 0x100), (48, 0x20), (52, 0x110)], 0x30);
        let imu = make(1, &[(32, 0x10), (40, 0x20)], 0x30);
        let rlc = make(2, &[], 0x20);
        let mut files = Files11 { smc: Some(&old), sdma: &sdma, pfp: &rs, me: &rs, mec: &rs, mes: &mes, kiq: &mes, imu: &imu, rlc: &rlc };
        let plan = load_plan11(&files).unwrap();
        let types: Vec<_> = plan.iter().map(|l| l.fw_type).collect();
        assert_eq!(types, [18, 71, 72, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 33, 34, 81, 82, 68, 69, 8]);
        let part = |n: &str| plan.iter().find(|l| l.name == n).map(|l| (l.data[0], l.data.len())).unwrap();
        assert_eq!([part("SDMA_TH0"), part("SDMA_TH1")], [(0, 0x20), (2, 0x10)]);
        assert_eq!([part("RS64_ME"), part("RS64_ME_P1_STACK")], [(0, 0x20), (2, 0x10)]);
        assert_eq!([part("MES"), part("MES_STACK"), part("MES_KIQ"), part("MES_KIQ_STACK")], [(0, 0x10), (1, 0x20), (0, 0x10), (1, 0x20)]);
        assert_eq!([part("IMU_I"), part("IMU_D")], [(0, 0x10), (1, 0x20)]);
        assert_eq!(rs64_start(&rs), Some(0x7_0000_3000));
        // The older kind of command processor.
        (files.smc, files.pfp, files.me, files.mec) = (None, &old, &old, &old);
        let names: Vec<_> = load_plan11(&files).unwrap().iter().map(|l| l.name).take(6).collect();
        assert_eq!(names, ["SDMA_TH0", "SDMA_TH1", "PFP", "ME", "MEC1", "MES"]);
        // One of each kind is a mistake.
        files.pfp = &rs;
        assert_eq!(load_plan11(&files).err(), Some("RS64_ME"));
    }

    /// The same for the display microcontrollers and what the PSP needs first.
    #[test]
    fn real_display_files() {
        let Ok(dir) = std::env::var("AMDGPU_FIRMWARE") else { return };
        let get = |n: &str| std::fs::read(format!("{dir}/{n}.bin")).unwrap_or_else(|e| panic!("{n}: {e}"));
        for v in [(3, 1, 2), (3, 1, 4), (3, 1, 5), (3, 1, 6), (3, 2, 0), (3, 2, 1), (3, 5, 0)] {
            let name = display_firmware(v).unwrap();
            let f = dmub::Firmware::parse(&get(name)).unwrap();
            println!("{name}: image {}, state {:#x}, trace {:#x}", f.image.len(), f.state, f.trace);
            assert!((1 << 16..1 << 20).contains(&f.image.len()));
        }
        for v in [0, 1, 3, 4, 5, 7, 8, 10, 11].map(|c| (13, 0, c)).into_iter().chain([(14, 0, 0), (11, 5, 0)]) {
            let (_, name, whole) = security_firmware(v).unwrap();
            let f = get(name);
            let sos = whole.then(|| sos_parts(&f).unwrap());
            let toc = sos.as_ref().map_or_else(|| payload(&f), |s| s.toc).unwrap();
            println!("{name}: contents {}, {:?}", toc.len(), sos.map(|s| s.steps().iter().map(|p| (p.0, p.2.len())).collect::<Vec<_>>()));
            assert!(!toc.is_empty() && toc.len() < 1 << 20);
        }
    }

    #[test]
    fn plan_order() {
        let small = header(0x200, 1, 0, 0x40, 0x100);
        let mut rlc = header(0x1000, 2, 4, 0x100, 0x100);
        put32(&mut rlc, 116, 0x20); // restore list cntl
        put32(&mut rlc, 120, 0x800);
        put32(&mut rlc, 180, 0x30); // RLC_P
        put32(&mut rlc, 184, 0x900);
        put32(&mut rlc, 204, 0x10); // global tap delays
        put32(&mut rlc, 208, 0xa00);
        let files = Files {
            smc: Some(&small),
            sdma: &small,
            sdma1: Some(&small),
            ce: &small,
            pfp: &small,
            me: &small,
            mec: &small,
            mec2: None,
            rlc: &rlc,
        };
        let plan = load_plan(&files).unwrap();
        let names: Vec<_> = plan.iter().map(|l| l.name).collect();
        assert_eq!(
            names,
            ["SMC", "SDMA0", "SDMA1", "CE", "PFP", "ME", "MEC1", "GLOBAL_TAP_DELAYS", "RLC_RESTORE_LIST_CNTL", "RLC_P", "RLC_G"]
        );
        assert_eq!(plan[9].data.len(), 0x30);
        assert_eq!(plan[2].fw_type, 10);
        assert_eq!(plan.last().unwrap().fw_type, fw::RLC_G);
    }

    #[test]
    fn graphics_inside_processors() {
        use Chip::*;
        assert_eq!([1, 3, 6, 7].map(|s| chip_of((10, 3, s)).unwrap()), [VanGogh, Rembrandt, Raphael, Mendocino]);
        assert_eq!([0, 2, 4, 5].map(|s| chip_of((10, 3, s)).unwrap()), [SiennaCichlid, NavyFlounder, DimgreyCavefish, BeigeGoby]);
        assert!([(10, 1, 3), (11, 3, 1), (10, 3, 8)].iter().all(|&v| chip_of(v).is_none()));
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7].map(|s| chip_of((10, 3, s)).unwrap().inside()), [false, true, false, true, false, false, true, true]);
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7].map(|s| chip_of((10, 3, s)).unwrap().bypasses()), [false, true, false, true, false, false, false, false]);
        assert_eq!([SiennaCichlid, VanGogh, Rembrandt, Raphael, Mendocino].map(|c| c.family()), [143, 144, 146, 149, 151]);
        assert_eq!([VanGogh, Rembrandt, Raphael, Mendocino, BeigeGoby].map(|c| c.clock((13, 0, 0)).unwrap().0), [0x25, 0x25, 0x2d, 0x25, 0x102]);
        assert_eq!(Rembrandt.external_revision(0x1681, 2), 0x20);
        assert_eq!(Rembrandt.external_revision(0x164d, 2), 3);
        assert_eq!([SiennaCichlid, NavyFlounder, DimgreyCavefish, BeigeGoby, Raphael].map(|c| c.external_revision(0, 1)), [0x29, 0x33, 0x3d, 0x47, 2]);
        assert_eq!([(7, 2, 0), (7, 2, 1), (7, 3, 0), (7, 5, 0), (3, 3, 1)].map(revision_place), [0x11, 0x15, 0x15, 0x15, 0x11]);
        assert_eq!([(4, 3, 0), (4, 3, 1), (7, 7, 0), (7, 7, 1)].map(revision_place), [0x16, 0x16, 0x15, 0x15]);
        assert!(hdp_read_cache((5, 0, 3)) && !hdp_read_cache((5, 2, 1)) && !hdp_read_cache((6, 0, 0)));
        assert_eq!(
            [VanGogh, Rembrandt, Raphael, Mendocino].map(|c| c.sdma_fw()),
            ["vangogh_sdma", "yellow_carp_sdma", "sdma_5_2_6", "sdma_5_2_7"]
        );
        assert_eq!(security_firmware((11, 5, 0)), Some((0, "vangogh_toc", false)));
        let first = [(10, 1, 10), (10, 1, 2), (10, 1, 1)].map(|v| chip_of(v).unwrap());
        assert_eq!(first, [Navi10, Navi12, Navi14]);
        assert!(first.iter().all(|c| c.first() && !c.inside() && !c.bypasses() && c.sdma_engines() == 2 && c.family() == 143));
        assert!((0..8).all(|s| !chip_of((10, 3, s)).unwrap().first()));
        assert_eq!(first.map(|c| c.external_revision(0, 1)), [2, 0xb, 0x15]);
        assert_eq!(first.map(|c| c.cp_suffix(0x7340, 0)), ["", "", "_wks"]);
        assert_eq!([Navi14.cp_suffix(0x7340, 0xc5), Navi14.cp_suffix(0x7341, 0xc5), Navi10.cp_suffix(0x731f, 0)], ["", "_wks", ""]);
        assert!(first.iter().all(|c| display_engine(c.display_versions().0).is_some() && c.display_versions().1 == (2, 0, 0)));
        assert_eq!(sdma_utcl1_page(u32::MAX), 0xff_efff);
        assert_eq!(gfx::bypass_groups(0), 0);
        assert_eq!(gfx::bypass_groups(0b1010), 0b1100_1100);
        // Only their own tables set how addresses are spread over memory.
        for s in 0..8 {
            let c = chip_of((10, 3, s)).unwrap();
            assert_eq!(gfx::golden(c).iter().any(|g| g.0 == gc103::r::GB_ADDR_CONFIG), c.inside(), "{c:?}");
        }
    }

    #[test]
    fn psp_encoding() {
        let c = cmd_setup_tmr(0x80_0020_0000, TMR_SIZE, 0x20_0000);
        assert_eq!(&c[2..3], &[CMD_SETUP_TMR]);
        assert_eq!(&c[7..13], &[0x0020_0000, 0x80, TMR_SIZE, 2, 0x20_0000, 0]);
        let c = cmd_load_ip_fw(0x1_0000_1000, 0x500, fw::RLC_G);
        assert_eq!(&c[7..11], &[0x1000, 1, 0x500, 8]);
        let f = rb_frame(0x80_0000_2000, 0x80_0000_1000, 7);
        assert_eq!(&f[..6], &[0x2000, 0x80, 0, 0x1000, 0x80, 7]);
        assert_eq!(ring_slot(0), (0, 16));
        assert_eq!(ring_slot(1008), (1008, 0));
        assert!(psp_ready(0x8000_0000));
        assert!(!psp_ready(0x8000_0001));
        assert!(!psp_ready(0));
        assert_eq!(RESP_STATUS / 4, 216);
    }

    #[test]
    fn sdma_packet() {
        let p = sdma_write(0x80_1234_5678, 0xdead_beef);
        assert_eq!(&p[..5], &[2, 0x1234_5678, 0x80, 0, 0xdead_beef]);
    }
}
