//! The Intel Wi-Fi firmware, taken apart, and the structures the card reads:
//! the `.ucode` file (a list of TLVs: the sections the card runs, the image
//! loader, the capabilities, the command versions), the `.pnvm` file (the
//! radio's settings for a SKU), which file a chip needs, and the context
//! information that tells the card's boot ROM where everything is.
//!
//! The layouts follow the Linux iwlwifi driver (fw/file.h, fw/img.c,
//! fw/pnvm.c, iwl-drv.c, iwl-context-info.h, iwl-context-info-gen3.h,
//! pcie/ctxt-info.c, pcie/ctxt-info-gen3.c), Copyright(C) 2005-2024 Intel
//! Corporation, licensed "GPL-2.0 OR BSD-3-Clause" and used here under
//! BSD-3-Clause; written again in Rust for justOS, no code copied. See
//! ../README.md.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod cmd;
pub mod ctxt;
pub mod legacy;
pub mod rx;
pub mod tx;

use alloc::vec::Vec;

/// TLV types of the firmware files (fw/file.h).
pub const TLV_SEC_RT: u32 = 19;
pub const TLV_SEC_INIT: u32 = 20;
pub const TLV_DEF_CALIB: u32 = 22;
pub const TLV_PHY_SKU: u32 = 23;
pub const TLV_API: u32 = 29;
pub const TLV_CAPA: u32 = 30;
pub const TLV_PAGING: u32 = 32;
pub const TLV_FW_VERSION: u32 = 36;
pub const TLV_CMD_VERSIONS: u32 = 48;
pub const TLV_IML: u32 = 52;
pub const TLV_HW_TYPE: u32 = 58;
pub const TLV_PNVM_VERSION: u32 = 62;
pub const TLV_PNVM_SKU: u32 = 64;

/// Section offsets that separate the LMAC sections from the UMAC ones, and
/// the UMAC ones from the paging ones.
pub const SEPARATOR_CPU: u32 = 0xFFFF_CCCC;
pub const SEPARATOR_PAGING: u32 = 0xAAAA_BBBB;
/// The context information has room for this many sections of each kind.
pub const MAX_DRAM_ENTRY: usize = 64;

/// Capabilities used here (`IWL_UCODE_TLV_CAPA_*`).
pub const CAPA_DQA: u32 = 12;
pub const CAPA_LAR_MULTI_MCC: u32 = 29;
pub const CAPA_FRAGMENTED_PNVM: u32 = 32;
pub const CAPA_SOC_LATENCY: u32 = 37;
pub const CAPA_MLD_API: u32 = 110;
pub const CAPA_STA_EXP_MFP: u32 = 114;
/// API flags used here (`IWL_UCODE_TLV_API_*`).
pub const API_WIFI_MCC_UPDATE: u32 = 9;

/// The firmware's way of saying "version not listed".
pub const CMD_VER_UNKNOWN: u8 = 99;

/// `fw_phy_config`: the antennas the card has.
pub fn phy_tx_chains(phy_config: u32) -> u8 {
    ((phy_config >> 16) & 0xF) as u8
}
pub fn phy_rx_chains(phy_config: u32) -> u8 {
    ((phy_config >> 20) & 0xF) as u8
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// Walks a TLV list: (type, value) pairs, each value padded to 4 bytes.
pub struct Tlvs<'a> {
    data: &'a [u8],
    at: usize,
    /// Set when a TLV said it was longer than the file.
    pub broken: bool,
}

impl<'a> Tlvs<'a> {
    pub fn new(data: &'a [u8]) -> Tlvs<'a> {
        Tlvs { data, at: 0, broken: false }
    }
}

impl<'a> Iterator for Tlvs<'a> {
    type Item = (u32, &'a [u8]);

    fn next(&mut self) -> Option<(u32, &'a [u8])> {
        if self.at + 8 > self.data.len() {
            return None;
        }
        let t = le32(self.data, self.at);
        let len = le32(self.data, self.at + 4) as usize;
        let start = self.at + 8;
        if len > self.data.len() - start {
            self.broken = true;
            self.at = self.data.len();
            return None;
        }
        self.at = start + len.next_multiple_of(4).min(self.data.len() - start);
        Some((t, &self.data[start..start + len]))
    }
}

/// One firmware section: where the card puts it, and its bytes.
#[derive(Clone, Copy, Debug)]
pub struct Section<'a> {
    pub offset: u32,
    pub data: &'a [u8],
}

/// A `.ucode` file, taken apart (the "regular" image: the unified
/// firmware of 22000 and later chips has only that one).
pub struct Ucode<'a> {
    /// The file's human-readable version ("release/core86:...").
    pub human: &'a str,
    /// major.minor (from FW_VERSION, or the header).
    pub major: u32,
    pub minor: u32,
    /// Every SEC_RT section in order, separators included.
    pub sections: Vec<Section<'a>>,
    /// The SEC_INIT sections: the calibration image of the 9000 family.
    pub init_sections: Vec<Section<'a>>,
    /// DEF_CALIB: (flow, event) triggers, for the RT and the INIT image.
    pub calib: [(u32, u32); 2],
    /// The image loader that 22000-gen3 (AX210) cards run first.
    pub iml: Option<&'a [u8]>,
    pub phy_config: u32,
    pub paging_size: u32,
    api: [u32; 8],
    capa: [u32; 8],
    /// (group, command, version, notification version).
    pub cmd_versions: Vec<[u8; 4]>,
}

impl<'a> Ucode<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Ucode<'a>, &'static str> {
        if data.len() < 88 || le32(data, 0) != 0 || &data[4..8] != b"IWL\n" {
            return Err("not an iwlwifi TLV firmware file");
        }
        let text = &data[8..72];
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        let human = core::str::from_utf8(&text[..end]).unwrap_or("?");
        let ver = le32(data, 72);
        let mut u = Ucode {
            human,
            major: ver >> 24,
            minor: (ver >> 16) & 0xFF,
            sections: Vec::new(),
            init_sections: Vec::new(),
            calib: [(0, 0); 2],
            iml: None,
            phy_config: 0,
            paging_size: 0,
            api: [0; 8],
            capa: [0; 8],
            cmd_versions: Vec::new(),
        };
        let mut tlvs = Tlvs::new(&data[88..]);
        for (t, v) in tlvs.by_ref() {
            match t {
                TLV_SEC_RT if v.len() >= 4 => u.sections.push(Section { offset: le32(v, 0), data: &v[4..] }),
                TLV_SEC_INIT if v.len() >= 4 => u.init_sections.push(Section { offset: le32(v, 0), data: &v[4..] }),
                TLV_DEF_CALIB if v.len() >= 12 => {
                    if let Some(c) = u.calib.get_mut(le32(v, 0) as usize) {
                        *c = (le32(v, 4), le32(v, 8));
                    }
                }
                TLV_PHY_SKU if v.len() >= 4 => u.phy_config = le32(v, 0),
                TLV_API | TLV_CAPA if v.len() >= 8 => {
                    let i = le32(v, 0) as usize;
                    let bits = le32(v, 4);
                    let set = if t == TLV_API { &mut u.api } else { &mut u.capa };
                    if let Some(w) = set.get_mut(i) {
                        *w |= bits;
                    }
                }
                TLV_PAGING if v.len() >= 4 => u.paging_size = le32(v, 0),
                TLV_FW_VERSION if v.len() >= 8 => {
                    u.major = le32(v, 0);
                    u.minor = le32(v, 4);
                }
                TLV_CMD_VERSIONS => {
                    for c in v.as_chunks::<4>().0 {
                        u.cmd_versions.push([c[1], c[0], c[2], c[3]]);
                    }
                }
                TLV_IML => u.iml = Some(v),
                _ => {}
            }
        }
        if tlvs.broken {
            return Err("a TLV runs past the end of the file");
        }
        if u.sections.is_empty() {
            return Err("no runtime sections");
        }
        Ok(u)
    }

    pub fn has_api(&self, n: u32) -> bool {
        self.api.get(n as usize / 32).is_some_and(|w| w & (1 << (n % 32)) != 0)
    }

    pub fn has_capa(&self, n: u32) -> bool {
        self.capa.get(n as usize / 32).is_some_and(|w| w & (1 << (n % 32)) != 0)
    }

    /// The version of command `cmd` of `group` the firmware speaks, or
    /// `default` when it does not say. The firmware lists the commands of
    /// group 0 under group 1 (the "long" group: same commands, wide header).
    pub fn cmd_version(&self, group: u8, cmd: u8, default: u8) -> u8 {
        let group = if group == 0 { 1 } else { group };
        match self.cmd_versions.iter().find(|c| c[0] == group && c[1] == cmd) {
            Some(c) if c[2] != CMD_VER_UNKNOWN => c[2],
            _ => default,
        }
    }

    /// The sections, split as the context information lists them: LMAC,
    /// UMAC, paging (each without its 4-byte offset).
    pub fn split(&self) -> Result<[Vec<&'a [u8]>; 3], &'static str> {
        let mut parts: [Vec<&'a [u8]>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut part = 0;
        for s in &self.sections {
            if s.offset == SEPARATOR_CPU || s.offset == SEPARATOR_PAGING {
                part += 1;
                if part > 2 {
                    return Err("too many section separators");
                }
                continue;
            }
            parts[part].push(s.data);
        }
        if parts[0].is_empty() || parts.iter().any(|p| p.len() > MAX_DRAM_ENTRY) {
            return Err("unexpected section layout");
        }
        Ok(parts)
    }
}

/// The PNVM payload chunks for a card: the section of the `.pnvm` file for
/// the SKU the ALIVE notification named, if it is for this MAC and radio
/// (`mac_type` = HW_REV bits 4-15, `rf_type` = RF_ID bits 12-23).
pub fn pnvm_chunks(data: &[u8], sku: [u32; 3], mac_type: u16, rf_type: u16) -> Result<Vec<&[u8]>, &'static str> {
    let mut tlvs = Tlvs::new(data);
    let mut in_sku = false;
    let mut hw_match = false;
    let mut chunks = Vec::new();
    let mut found = false;
    for (t, v) in tlvs.by_ref() {
        if t == TLV_PNVM_SKU {
            if in_sku {
                break;
            }
            if v.len() >= 12 && [le32(v, 0), le32(v, 4), le32(v, 8)] == sku {
                in_sku = true;
                found = true;
            }
            continue;
        }
        if !in_sku {
            continue;
        }
        match t {
            TLV_HW_TYPE if v.len() >= 4 && !hw_match => hw_match = le16(v, 0) == mac_type && le16(v, 2) == rf_type,
            TLV_SEC_RT if v.len() >= 4
                && le32(v, 0) != 0xDDDD_EEEE => {
                    chunks.push(&v[4..]);
                }
            _ => {}
        }
    }
    if tlvs.broken {
        return Err("a TLV runs past the end of the file");
    }
    if !found {
        return Err("no section for this SKU");
    }
    if !hw_match {
        return Err("the SKU's section is for another chip");
    }
    if chunks.is_empty() || chunks.len() > MAX_DRAM_ENTRY {
        return Err("the SKU's section has no usable payload");
    }
    Ok(chunks)
}

/// The generations of the transport this driver knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    /// 9000: 9260 (th), 9560 (pu): the older transport, INIT and RT images.
    Gen1,
    /// 22000: AX200 (cc), AX201 (Qu, QuZ).
    Gen2,
    /// AX210: AX210 (ty), AX211 (so).
    Ax210,
    /// Bz: BE200 (gl), Wi-Fi 7.
    Bz,
}

/// The firmware a chip needs: (ucode file, pnvm file) under
/// `iwlwifi/` in the firmware directory, from CSR_HW_REV and CSR_HW_RF_ID.
pub fn firmware_for(hw_rev: u32, rf_id: u32) -> Option<(Family, &'static str, Option<&'static str>)> {
    let mac = hw_rev & 0xFFF0;
    // Since the 8000 family the step is the low nibble (B0 = 1, C0 = 2).
    let step = hw_rev & 0xF;
    let rf = (rf_id >> 12) & 0xFFF;
    // Radios: HR (0x10A, 0x10B) with the 22000 MACs, GF (0x10D) with the
    // AX210 ones; the cc MAC comes with its own.
    match (mac, rf) {
        // The 9000 MACs, with the JF radio (cfg/9000.c).
        (0x320, _) => Some((Family::Gen1, "iwlwifi/iwlwifi-9260-th-b0-jf-b0-46.ucode", None)),
        (0x310, _) => Some((Family::Gen1, "iwlwifi/iwlwifi-9000-pu-b0-jf-b0-46.ucode", None)),
        (0x330, 0x10A | 0x10B) if step >= 2 => Some((Family::Gen2, "iwlwifi/iwlwifi-Qu-c0-hr-b0-77.ucode", None)),
        (0x330, 0x10A | 0x10B) => Some((Family::Gen2, "iwlwifi/iwlwifi-Qu-b0-hr-b0-77.ucode", None)),
        (0x350, 0x10A | 0x10B) => Some((Family::Gen2, "iwlwifi/iwlwifi-QuZ-a0-hr-b0-77.ucode", None)),
        (0x340, _) => Some((Family::Gen2, "iwlwifi/iwlwifi-cc-a0-77.ucode", None)),
        // The JF radio (Wi-Fi 5: 9461, 9462, 9560) with the 22000 and AX211
        // MACs: the same MLD firmware, no PNVM (cfg/22000.c, cfg/ax210.c).
        (0x330, 0x105 | 0x108) if step >= 2 => Some((Family::Gen2, "iwlwifi/iwlwifi-Qu-c0-jf-b0-77.ucode", None)),
        (0x330, 0x105 | 0x108) => Some((Family::Gen2, "iwlwifi/iwlwifi-Qu-b0-jf-b0-77.ucode", None)),
        (0x350, 0x105 | 0x108) => Some((Family::Gen2, "iwlwifi/iwlwifi-QuZ-a0-jf-b0-77.ucode", None)),
        (0x370, 0x105 | 0x108) => Some((Family::Ax210, "iwlwifi/iwlwifi-so-a0-jf-b0-77.ucode", None)),
        (0x370, 0x10D) => Some((Family::Ax210, "iwlwifi/iwlwifi-so-a0-gf-a0-89.ucode", Some("iwlwifi/iwlwifi-so-a0-gf-a0.pnvm"))),
        (0x420, 0x10D) => Some((Family::Ax210, "iwlwifi/iwlwifi-ty-a0-gf-a0-89.ucode", Some("iwlwifi/iwlwifi-ty-a0-gf-a0.pnvm"))),
        (0x470, 0x112) => Some((Family::Bz, "iwlwifi/iwlwifi-gl-c0-fm-c0-92.ucode", Some("iwlwifi/iwlwifi-gl-c0-fm-c0.pnvm"))),
        _ => None,
    }
}

/// The cards older than the 9000 family, on the same transport but with
/// the single receive queue and the firmware chosen by the device id.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Old {
    #[default]
    No,
    /// 8260, 8265, 8275, 4165: the 9000 loader, the MAC address in
    /// registers (or the NVM's override section).
    F8000,
    /// 7260, 3160, 7265, 3165, 3168: CSR_RESET starts the CPU, the APMG
    /// power block, the MAC address in the NVM; `hiom` is the host interrupt
    /// operation mode of the 7260 and 3160.
    F7000 { hiom: bool },
}

/// The firmware of the 7000 and 8000 families, from the device id (and, for
/// the 7265D that shares the 7265's ids, the MAC type): pcie/drv.c,
/// cfg/7000.c, cfg/8000.c. Their newest API each.
pub fn firmware_old(device: u16, hw_rev: u32) -> Option<&'static str> {
    Some(match device {
        0x08B1 | 0x08B2 => "iwlwifi/iwlwifi-7260-17.ucode",
        0x08B3 | 0x08B4 => "iwlwifi/iwlwifi-3160-17.ucode",
        0x095A | 0x095B if hw_rev & 0xFFF0 != 0x210 => "iwlwifi/iwlwifi-7265-17.ucode",
        0x095A | 0x095B | 0x3165 | 0x3166 => "iwlwifi/iwlwifi-7265D-29.ucode",
        0x24FB => "iwlwifi/iwlwifi-3168-29.ucode",
        0x24F3..=0x24F6 => "iwlwifi/iwlwifi-8000C-36.ucode",
        0x24FD => "iwlwifi/iwlwifi-8265-36.ucode",
        _ => return None,
    })
}

/// What the PCI device id says about the card: integrated in the chipset
/// (CNVi) or a discrete card, and the SoC latency settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TransCfg {
    pub integrated: bool,
    pub low_latency_xtal: bool,
    /// The crystal's latency in µs (SOC_CONFIGURATION).
    pub xtal_latency: u32,
    /// LTR delay code (SOC_FLAGS_LTR_APPLY_DELAY_*).
    pub ltr_delay: u32,
    /// The Bz family (BE200 and later): other wake and reset registers.
    pub bz: bool,
    /// The 9000 family and older: the older transport.
    pub gen1: bool,
    pub old: Old,
}

/// The device ids this driver matches, with their transport settings
/// (pcie/drv.c, cfg/22000.c, cfg/ax210.c).
pub fn trans_cfg(device: u16) -> Option<TransCfg> {
    let int = |xtal_latency, ltr_delay, low| TransCfg { integrated: true, low_latency_xtal: low, xtal_latency, ltr_delay, ..TransCfg::default() };
    let gen1 = |integrated, xtal_latency| TransCfg { integrated, xtal_latency, gen1: true, ..TransCfg::default() };
    let old = |old| TransCfg { gen1: true, old, ..TransCfg::default() };
    match device {
        // 7260 and 3160 (cfg/7000.c: host interrupt operation mode).
        0x08B1..=0x08B4 => Some(old(Old::F7000 { hiom: true })),
        // 7265 (and 7265D), 3165, 3168.
        0x095A | 0x095B | 0x3165 | 0x3166 | 0x24FB => Some(old(Old::F7000 { hiom: false })),
        // 8260, 4165, 8265, 8275 (cfg/8000.c).
        0x24F3..=0x24F6 | 0x24FD => Some(old(Old::F8000)),
        // 9260 (discrete) and 9560 (CNVi in the chipset), cfg/9000.c.
        0x2526 | 0x271B | 0x271C => Some(gen1(false, 0)),
        0x30DC => Some(gen1(true, 2820)),
        0x31DC => Some(gen1(true, 670)),
        0x9DF0 | 0xA370 => Some(gen1(true, 650)),
        // Qu, QuZ; and so, whose settings Linux also gives the AX210 (ty).
        0x02F0 | 0x06F0 | 0x2725 | 0x7AF0 | 0x7F70 => Some(int(500, 1, false)),
        0x34F0 | 0x3DF0 | 0x4DF0 => Some(int(1820, 3, false)),
        0x43F0 | 0xA0F0 | 0x7A70 | 0x51F0 | 0x51F1 | 0x54F0 => Some(int(12000, 2, true)),
        0x2723 => Some(TransCfg::default()),
        // BE200 (gl), cfg/bz.c: discrete, the long crystal latency.
        0x272B => Some(TransCfg { low_latency_xtal: true, xtal_latency: 12000, bz: true, ..TransCfg::default() }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn file(name: &str) -> Vec<u8> {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../rootfs/system/firmware").join(name);
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    #[test]
    fn jf_firmware() {
        for (mac, rf, fam) in [(0x331, 0x105, Family::Gen2), (0x332, 0x108, Family::Gen2), (0x350, 0x105, Family::Gen2), (0x370, 0x105, Family::Ax210)] {
            let (f, name, pnvm) = firmware_for(mac, rf << 12).unwrap();
            assert!(f == fam && pnvm.is_none(), "{name}");
            let data = file(name);
            let u = Ucode::parse(&data).unwrap();
            let [lmac, umac, _] = u.split().unwrap();
            assert!(!lmac.is_empty() && !umac.is_empty(), "{name}");
            assert!(u.has_capa(CAPA_MLD_API), "{name}: no MLD API");
            assert_eq!(u.iml.is_some(), fam != Family::Gen2, "{name}");
            assert!(matches!(u.cmd_version(0, 0x08, 0), 4 | 5), "{name}: PHY_CONTEXT");
            assert_eq!(u.cmd_version(5, 0x17, 0), 3, "{name}: SCD_QUEUE_CONFIG");
            assert!(matches!(u.cmd_version(0, 0x1C, 0), 9 | 10), "{name}: TX_CMD");
        }
    }

    #[test]
    fn every_firmware_parses() {
        for (mac, rf) in [(0x332, 0x10A), (0x331, 0x10B), (0x350, 0x10A), (0x340, 0x10A), (0x370, 0x10D), (0x420, 0x10D), (0x472, 0x112)] {
            let (fam, name, pnvm) = firmware_for(mac, rf << 12).unwrap();
            let data = file(name);
            let u = Ucode::parse(&data).unwrap();
            let [lmac, umac, paging] = u.split().unwrap();
            assert!(!lmac.is_empty() && !umac.is_empty(), "{name}");
            assert!(u.has_capa(CAPA_MLD_API), "{name}: no MLD API");
            assert_eq!(u.iml.is_some(), fam != Family::Gen2, "{name}");
            assert_eq!(pnvm.is_some(), fam != Family::Gen2);
            assert!(phy_tx_chains(u.phy_config) != 0, "{name}");
            // The commands the radio sends, in the versions it encodes.
            assert!(matches!(u.cmd_version(0, 0x08, 0), 4 | 5), "{name}: PHY_CONTEXT");
            assert_eq!(u.cmd_version(5, 0x17, 0), 3, "{name}: SCD_QUEUE_CONFIG");
            assert!(matches!(u.cmd_version(3, 0x08, 0), 1 | 2), "{name}: MAC_CONFIG");
            assert!(matches!(u.cmd_version(3, 0x0A, 1), 1 | 2), "{name}: STA_CONFIG");
            assert!(matches!(u.cmd_version(3, 0x09, 1), 1 | 2), "{name}: LINK_CONFIG");
            assert!(matches!(u.cmd_version(0, 0x1C, 0), 9 | 10), "{name}: TX_CMD");
            assert!(matches!(u.cmd_version(2, 0x01, 0), 1 | 2), "{name}: SOC_CONFIG");
            let _ = paging;
        }
    }

    #[test]
    fn gen1_firmware() {
        for (hw, name) in [(0x324, "9260"), (0x312, "9000-pu")] {
            let (fam, file_name, pnvm) = firmware_for(hw, 0x105 << 12).unwrap();
            assert!(fam == Family::Gen1 && pnvm.is_none() && file_name.contains(name));
            let data = file(file_name);
            let u = Ucode::parse(&data).unwrap();
            assert!(!u.init_sections.is_empty(), "{name}: no INIT image");
            let rt = legacy::split(&u.sections).unwrap();
            let init = legacy::split(&u.init_sections).unwrap();
            assert!(!rt.cpu1.is_empty() && !rt.cpu2.is_empty() && !init.cpu1.is_empty(), "{name}");
            // RT pages: the CSS block, then the paging data the size asks for.
            assert!(u.paging_size > 0 && rt.paging.len() == 2, "{name}");
            assert_eq!(rt.paging[1].len() as u32, u.paging_size, "{name}");
            assert!(init.paging.is_empty(), "{name}");
            assert!(u.calib[0] != (0, 0) && u.calib[1] != (0, 0), "{name}");
            assert!(u.has_capa(CAPA_DQA) && !u.has_capa(CAPA_MLD_API), "{name}");
            assert_eq!(u.cmd_version(0, 0x1C, 6), 6, "{name}: TX_CMD");
            assert_eq!(u.cmd_version(0, 0x08, 1), 2, "{name}: PHY_CONTEXT");
            assert_eq!(u.cmd_version(0, 0x18, 10), 10, "{name}: ADD_STA");
            assert!(u.has_api(legacy::API_STA_TYPE), "{name}");
        }
        let data = file("iwlwifi/iwlwifi-9260-th-b0-jf-b0-46.ucode");
        let u = Ucode::parse(&data).unwrap();
        assert_eq!(u.phy_config, 0x330018);
    }

    #[test]
    fn so_firmware_layout() {
        let data = file("iwlwifi/iwlwifi-so-a0-gf-a0-89.ucode");
        let u = Ucode::parse(&data).unwrap();
        assert_eq!(u.major, 89);
        let [lmac, umac, paging] = u.split().unwrap();
        assert_eq!((lmac.len(), umac.len(), paging.len()), (15, 17, 26));
        assert_eq!(lmac[0].len(), 1656);
        assert!(u.has_capa(CAPA_FRAGMENTED_PNVM) && u.has_capa(CAPA_SOC_LATENCY));
        assert_eq!(phy_tx_chains(u.phy_config), 3);
    }

    #[test]
    fn pnvm_sections() {
        let data = file("iwlwifi/iwlwifi-so-a0-gf-a0.pnvm");
        // Every SKU of the file has a section for the so MAC and GF radio.
        let mut skus = Vec::new();
        for (t, v) in Tlvs::new(&data) {
            if t == TLV_PNVM_SKU {
                skus.push([le32(v, 0), le32(v, 4), le32(v, 8)]);
            }
        }
        assert!(!skus.is_empty());
        for sku in &skus {
            let c = pnvm_chunks(&data, *sku, 0x37, 0x10D).unwrap();
            assert!(c.iter().all(|c| !c.is_empty()));
        }
        assert!(pnvm_chunks(&data, skus[0], 0x42, 0x10D).is_err());
        assert!(pnvm_chunks(&data, [0x1234, 0, 0], 0x37, 0x10D).is_err());
        let ty = file("iwlwifi/iwlwifi-ty-a0-gf-a0.pnvm");
        let first = Tlvs::new(&ty).find(|t| t.0 == TLV_PNVM_SKU).unwrap().1;
        assert!(pnvm_chunks(&ty, [le32(first, 0), le32(first, 4), le32(first, 8)], 0x42, 0x10D).is_ok());
    }

    #[test]
    fn old_firmware() {
        for (dev, rev) in [(0x08B1, 0x144), (0x08B3, 0x164), (0x095A, 0x200), (0x095A, 0x210), (0x3165, 0x210), (0x24FB, 0x230), (0x24F3, 0x201), (0x24FD, 0x211)] {
            let name = firmware_old(dev, rev).unwrap();
            let c = trans_cfg(dev).unwrap();
            assert!(c.gen1 && c.old != Old::No, "{name}");
            let data = file(name);
            let u = Ucode::parse(&data).unwrap();
            assert!(!u.init_sections.is_empty(), "{name}: no INIT image");
            let rt = legacy::split(&u.sections).unwrap();
            let init = legacy::split(&u.init_sections).unwrap();
            assert!(!rt.cpu1.is_empty() && !init.cpu1.is_empty(), "{name}");
            assert!(u.calib[0] != (0, 0) && u.calib[1] != (0, 0), "{name}");
            assert!(u.has_capa(CAPA_DQA) && !u.has_capa(CAPA_MLD_API), "{name}");
            assert!(phy_tx_chains(u.phy_config) != 0, "{name}");
            let is_8000 = c.old == Old::F8000;
            assert_eq!(u.has_api(legacy::API_STA_TYPE), is_8000, "{name}: station type");
            assert_eq!(!rt.paging.is_empty(), is_8000 && u.paging_size > 0, "{name}: paging");
        }
        assert_eq!(firmware_old(0x095B, 0x200), Some("iwlwifi/iwlwifi-7265-17.ucode"));
        assert_eq!(firmware_old(0x095B, 0x213), Some("iwlwifi/iwlwifi-7265D-29.ucode"));
        assert_eq!(trans_cfg(0x08B2).map(|c| c.old), Some(Old::F7000 { hiom: true }));
        assert_eq!(trans_cfg(0x3166).map(|c| c.old), Some(Old::F7000 { hiom: false }));
        assert!(firmware_old(0x2526, 0x320).is_none());
    }

    #[test]
    fn device_ids() {
        assert!(trans_cfg(0x2723).is_some_and(|c| !c.integrated));
        assert!(trans_cfg(0x2725).is_some_and(|c| c.integrated && c.ltr_delay == 1));
        assert_eq!(trans_cfg(0xA0F0).map(|c| c.xtal_latency), Some(12000));
        assert!(trans_cfg(0x272B).is_some_and(|c| c.bz && !c.integrated));
        assert!(trans_cfg(0x2526).is_some_and(|c| c.gen1 && !c.integrated));
        assert_eq!(trans_cfg(0x31DC).map(|c| (c.gen1, c.integrated, c.xtal_latency)), Some((true, true, 670)));
        assert!(trans_cfg(0x2723).is_some_and(|c| !c.gen1));
        assert!(trans_cfg(0x1234).is_none());
        assert!(firmware_for(0x370, 0x10A << 12).is_none());
    }
}
