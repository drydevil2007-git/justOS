//! Qualcomm Atheros controllers, as Linux's btusb starts them: QCA6174 and
//! QCA9377 (ROME), WCN6855 and WCN785x. No hardware access here, so it is
//! tested on the build machine.
//!
//! The chip says its ROM version through vendor request 0x09 and whether it
//! still needs its patch and its settings through vendor request 0x05. The
//! driver then sends `qca/rampatch_usb_<rom>.bin` and
//! `qca/nvm_usb_<rom>[...].bin`, each the same way: its header as a vendor
//! control request (0x01), the rest in 4096-byte pieces on bulk endpoint
//! 0x02. The chip applies them by itself; after that it is an ordinary
//! HCI controller.

use alloc::format;
use alloc::string::String;

pub const REQ_GET_TARGET_VERSION: u8 = 0x09;
pub const REQ_CHECK_STATUS: u8 = 0x05;
pub const REQ_DFU_DOWNLOAD: u8 = 0x01;
/// Bytes of the version answer.
pub const VERSION_LEN: usize = 18;
/// Status bits: the patch and the settings are already in.
pub const PATCH_UPDATED: u8 = 0x80;
pub const SYSCFG_UPDATED: u8 = 0x40;
/// Bytes of the body per bulk transfer.
pub const DFU_PACKET_LEN: usize = 4096;
const FLAG_MULTI_NVM: u8 = 0x80;
const WCN6855_2_0_RAM_VERSION_GF: u32 = 0x400c_1200;
const WCN6855_2_1_RAM_VERSION_GF: u32 = 0x400c_1211;

/// What vendor request 0x09 answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub rom: u32,
    pub patch: u32,
    pub ram: u32,
    pub chip_id: u8,
    pub platform_id: u8,
    pub flag: u16,
}

impl Version {
    pub fn parse(b: &[u8]) -> Option<Version> {
        if b.len() < 12 + 4 {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Some(Version {
            rom: u32_at(0),
            patch: u32_at(4),
            ram: u32_at(8),
            chip_id: b[12],
            platform_id: b[13],
            flag: u16::from_le_bytes([b[14], b[15]]),
        })
    }
}

/// How the files of one ROM version are laid out (Linux's
/// `qca_devices_table`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    pub rom: u32,
    /// Bytes of the rampatch that go in the control request.
    pub rampatch_hdr: usize,
    /// Bytes of the NVM file that go in the control request.
    pub nvm_hdr: usize,
    /// Where the rampatch's version is.
    pub ver_offset: usize,
    pub name: &'static str,
}

pub const CHIPS: &[Chip] = &[
    Chip { rom: 0x0000_0100, rampatch_hdr: 20, nvm_hdr: 4, ver_offset: 8, name: "QCA ROME 1.0" },
    Chip { rom: 0x0000_0101, rampatch_hdr: 20, nvm_hdr: 4, ver_offset: 8, name: "QCA ROME 1.1" },
    Chip { rom: 0x0000_0200, rampatch_hdr: 28, nvm_hdr: 4, ver_offset: 16, name: "QCA ROME 2.0" },
    Chip { rom: 0x0000_0201, rampatch_hdr: 28, nvm_hdr: 4, ver_offset: 16, name: "QCA ROME 2.1" },
    Chip { rom: 0x0000_0300, rampatch_hdr: 28, nvm_hdr: 4, ver_offset: 16, name: "QCA ROME 3.0" },
    Chip { rom: 0x0000_0302, rampatch_hdr: 28, nvm_hdr: 4, ver_offset: 16, name: "QCA ROME 3.2" },
    Chip { rom: 0x0013_0100, rampatch_hdr: 40, nvm_hdr: 4, ver_offset: 16, name: "WCN6855 1.0" },
    Chip { rom: 0x0013_0200, rampatch_hdr: 40, nvm_hdr: 4, ver_offset: 16, name: "WCN6855 2.0" },
    Chip { rom: 0x0013_0201, rampatch_hdr: 40, nvm_hdr: 4, ver_offset: 16, name: "WCN6855 2.1" },
    Chip { rom: 0x0019_0200, rampatch_hdr: 40, nvm_hdr: 4, ver_offset: 16, name: "WCN785x 2.0" },
];

/// What to do with a chip that says this ROM version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    Load(&'static Chip),
    /// A newer chip this table does not know: it needs no files.
    Ready,
    Unknown,
}

pub fn plan(rom: u32) -> Plan {
    match CHIPS.iter().find(|c| c.rom == rom) {
        Some(c) => Plan::Load(c),
        None if rom & !0xFFFF != 0 => Plan::Ready,
        None => Plan::Unknown,
    }
}

/// The USB ids of the controllers Linux starts this way.
pub const USB_IDS: &[(u16, u16)] = &[
    // ROME (QCA6174, QCA9377)
    (0x0CF3, 0x535B), (0x0CF3, 0xE007), (0x0CF3, 0xE009), (0x0CF3, 0xE010), (0x0CF3, 0xE300), (0x0CF3, 0xE301),
    (0x0CF3, 0xE360), (0x0CF3, 0xE500), (0x0489, 0xE092), (0x0489, 0xE09F), (0x0489, 0xE0A2), (0x04CA, 0x3011),
    (0x04CA, 0x3015), (0x04CA, 0x3016), (0x04CA, 0x301A), (0x04CA, 0x3021), (0x13D3, 0x3491), (0x13D3, 0x3496),
    (0x13D3, 0x3501),
    // WCN6855, WCN785x
    (0x0CF3, 0xE600), (0x0489, 0xE0CC), (0x0489, 0xE0D6), (0x0489, 0xE0E3), (0x10AB, 0x9309), (0x10AB, 0x9409),
    (0x0489, 0xE0D0), (0x10AB, 0x9108), (0x10AB, 0x9109), (0x10AB, 0x9208), (0x10AB, 0x9209), (0x10AB, 0x9308),
    (0x10AB, 0x9408), (0x10AB, 0x9508), (0x10AB, 0x9509), (0x10AB, 0x9608), (0x10AB, 0x9609), (0x10AB, 0x9F09),
    (0x04CA, 0x3022), (0x0489, 0xE0C7), (0x0489, 0xE0C9), (0x0489, 0xE0CA), (0x0489, 0xE0CB), (0x0489, 0xE0CE),
    (0x0489, 0xE0DE), (0x0489, 0xE0DF), (0x0489, 0xE0E1), (0x0489, 0xE0EA), (0x0489, 0xE0EC), (0x04CA, 0x3023),
    (0x04CA, 0x3024), (0x04CA, 0x3A22), (0x04CA, 0x3A24), (0x04CA, 0x3A26), (0x04CA, 0x3A27), (0x0CF3, 0xE700),
];

pub fn is_qca(vendor: u16, product: u16) -> bool {
    USB_IDS.contains(&(vendor, product))
}

pub fn rampatch_name(rom: u32) -> String {
    format!("qca/rampatch_usb_{rom:08x}.bin")
}

/// The settings file for this chip and board.
pub fn nvm_name(v: &Version) -> String {
    if (v.flag >> 8) as u8 != FLAG_MULTI_NVM {
        return format!("qca/nvm_usb_{:08x}.bin", v.rom);
    }
    let board = (v.chip_id as u16) << 8 | v.platform_id as u16;
    let variant = match v.ram {
        WCN6855_2_0_RAM_VERSION_GF | WCN6855_2_1_RAM_VERSION_GF => "_gf",
        _ => "",
    };
    if board == 0 {
        format!("qca/nvm_usb_{:08x}{variant}.bin", v.rom)
    } else {
        format!("qca/nvm_usb_{:08x}{variant}_{board:04x}.bin", v.rom)
    }
}

/// The ROM and patch versions a rampatch is for.
pub fn rampatch_version(fw: &[u8], chip: &Chip, rom: u32) -> Option<(u32, u16)> {
    let o = chip.ver_offset;
    let at = |i: usize| -> Option<u16> { Some(u16::from_le_bytes([*fw.get(o + i)?, *fw.get(o + i + 1)?])) };
    let (high, low, patch) = (at(0)?, at(2)?, at(4)?);
    let r = if rom & !0xFFFF != 0 { (high as u32) << 16 | low as u32 } else { low as u32 };
    Some((r, patch))
}

/// Whether a rampatch fits the chip: the same ROM and a newer patch than
/// the one it runs.
pub fn rampatch_fits(fw: &[u8], chip: &Chip, v: &Version) -> Result<(), String> {
    let Some((rom, patch)) = rampatch_version(fw, chip, v.rom) else { return Err("the file is too short".into()) };
    if fw.len() <= chip.rampatch_hdr {
        return Err("the file is too short".into());
    }
    if rom != v.rom || patch as u32 <= v.patch {
        return Err(format!("the file is for ROM {rom:#x} patch {patch:#x}, the chip is ROM {:#x} patch {:#x}", v.rom, v.patch));
    }
    Ok(())
}

/// The file a linux-firmware link points to, from the `LINKS` list
/// ("name -> file" per line; names without the `qca/` folder).
pub fn resolve_link<'a>(links: &'a str, name: &str) -> Option<&'a str> {
    let short = name.strip_prefix("qca/").unwrap_or(name);
    links.lines().find_map(|l| {
        let (a, b) = l.split_once(" -> ")?;
        (a.trim() == short).then(|| b.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(rom: u32, patch: u32, ram: u32, chip: u8, platform: u8, flag: u16) -> [u8; VERSION_LEN] {
        let mut b = [0u8; VERSION_LEN];
        b[0..4].copy_from_slice(&rom.to_le_bytes());
        b[4..8].copy_from_slice(&patch.to_le_bytes());
        b[8..12].copy_from_slice(&ram.to_le_bytes());
        b[12] = chip;
        b[13] = platform;
        b[14..16].copy_from_slice(&flag.to_le_bytes());
        b
    }

    #[test]
    fn reads_the_version() {
        let v = Version::parse(&version(0x302, 0x111, 0x222, 0x0A, 0x01, 0x8000)).unwrap();
        assert_eq!((v.rom, v.patch, v.ram, v.chip_id, v.platform_id, v.flag), (0x302, 0x111, 0x222, 0x0A, 0x01, 0x8000));
        assert!(Version::parse(&[0; 10]).is_none());
    }

    #[test]
    fn plans_by_rom() {
        assert!(matches!(plan(0x302), Plan::Load(c) if c.rampatch_hdr == 28 && c.ver_offset == 16));
        assert!(matches!(plan(0x101), Plan::Load(c) if c.rampatch_hdr == 20 && c.ver_offset == 8));
        assert!(matches!(plan(0x0013_0201), Plan::Load(c) if c.rampatch_hdr == 40));
        assert_eq!(plan(0x0020_0100), Plan::Ready);
        assert_eq!(plan(0x0400), Plan::Unknown);
    }

    #[test]
    fn names_the_files() {
        assert_eq!(rampatch_name(0x302), "qca/rampatch_usb_00000302.bin");
        let rome = Version::parse(&version(0x302, 0, 0, 0, 0, 0)).unwrap();
        assert_eq!(nvm_name(&rome), "qca/nvm_usb_00000302.bin");
        let board = Version::parse(&version(0x0013_0201, 0, 0, 0x0A, 0x01, 0x8000)).unwrap();
        assert_eq!(nvm_name(&board), "qca/nvm_usb_00130201_0a01.bin");
        let gf = Version::parse(&version(0x0013_0201, 0, WCN6855_2_1_RAM_VERSION_GF, 0x01, 0x0A, 0x8000)).unwrap();
        assert_eq!(nvm_name(&gf), "qca/nvm_usb_00130201_gf_010a.bin");
        let none = Version::parse(&version(0x0013_0200, 0, 0, 0, 0, 0x8000)).unwrap();
        assert_eq!(nvm_name(&none), "qca/nvm_usb_00130200.bin");
    }

    #[test]
    fn checks_the_rampatch() {
        // The header of linux-firmware's rampatch_usb_00000302.bin.
        let mut fw = std::vec![0u8; 64];
        fw[16..22].copy_from_slice(&[0x08, 0x00, 0x02, 0x03, 0xE8, 0x03]);
        let chip = match plan(0x302) {
            Plan::Load(c) => c,
            _ => unreachable!(),
        };
        let mut v = Version::parse(&version(0x302, 0x100, 0, 0, 0, 0)).unwrap();
        assert_eq!(rampatch_version(&fw, chip, v.rom), Some((0x302, 0x3E8)));
        assert!(rampatch_fits(&fw, chip, &v).is_ok());
        v.patch = 0x3E8;
        assert!(rampatch_fits(&fw, chip, &v).is_err());
        // WCN6855 2.1: the ROM's high half counts too.
        let mut w = std::vec![0u8; 64];
        w[16..22].copy_from_slice(&[0x13, 0x00, 0x01, 0x02, 0x4D, 0x99]);
        let wcn = match plan(0x0013_0201) {
            Plan::Load(c) => c,
            _ => unreachable!(),
        };
        let wv = Version::parse(&version(0x0013_0201, 0x10, 0, 0, 0, 0)).unwrap();
        assert_eq!(rampatch_version(&w, wcn, wv.rom), Some((0x0013_0201, 0x994D)));
        assert!(rampatch_fits(&w, wcn, &wv).is_ok());
        assert!(rampatch_fits(&w, chip, &v).is_err());
    }

    #[test]
    fn follows_links() {
        let links = "nvm_usb_00000201.bin -> nvm_usb_00000200.bin\nnvm_usb_00130201_010a.bin -> nvm_usb_00130201.bin\n";
        assert_eq!(resolve_link(links, "qca/nvm_usb_00130201_010a.bin"), Some("nvm_usb_00130201.bin"));
        assert_eq!(resolve_link(links, "qca/nvm_usb_00000302.bin"), None);
    }

    #[test]
    fn knows_the_ids() {
        assert!(is_qca(0x0CF3, 0xE300));
        assert!(is_qca(0x0489, 0xE0D0));
        assert!(!is_qca(0x0489, 0xE0D8)); // a MediaTek MT7922
    }
}
