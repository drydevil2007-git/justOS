//! Intel Bluetooth controllers, as Linux's btintel starts them: what the
//! version command says, which firmware file the chip wants, and how the
//! file goes to the chip. No hardware access here, so it is tested on the
//! build machine.
//!
//! An Intel controller starts in its bootloader. The driver reads the
//! version (vendor command 0xFC05), picks `intel/ibt-….sfi`, and sends it
//! with "secure send" (0xFC09): the signed headers first, then the command
//! buffer in pieces that end on 4-byte boundaries. The bootloader reports
//! the result with vendor event 0x06; an Intel reset (0xFC01) with the boot
//! address from the file then starts the firmware, which says so with
//! vendor event 0x02. The `.ddc` file's settings follow (0xFC8B).

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

pub mod mtk;
pub mod qca;

pub const OP_READ_VERSION: u16 = 0xFC05;
pub const OP_RESET: u16 = 0xFC01;
pub const OP_SECURE_SEND: u16 = 0xFC09;
pub const OP_READ_BOOT_PARAMS: u16 = 0xFC0D;
pub const OP_WRITE_BOOT_PARAMS: u16 = 0xFC0E;
pub const OP_WRITE_DDC: u16 = 0xFC8B;
/// Vendor event codes (the first parameter of event 0xFF).
pub const EV_BOOTUP: u8 = 0x02;
pub const EV_SECURE_SEND_RESULT: u8 = 0x06;

pub const IMG_BOOTLOADER: u8 = 1;
pub const IMG_IML: u8 = 2;
pub const IMG_OPERATIONAL: u8 = 3;

const RSA_HEADER_LEN: usize = 644;
const ECDSA_HEADER_LEN: usize = 320;
const CSS_HEADER_OFFSET: usize = 8;
const RSA_HEADER_VER: u32 = 0x0001_0000;
const ECDSA_HEADER_VER: u32 = 0x0002_0000;
const HYBRID_HEADER_VER: u32 = 0x0006_9700;
const CMD_BUFFER_OFFSET: usize = 2116;

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The old version answer (8260 to AX201): ten bytes, status first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Legacy {
    pub hw_variant: u8,
    pub hw_revision: u8,
    /// 0x06: bootloader; 0x23: operational firmware.
    pub fw_variant: u8,
    pub fw_revision: u8,
    pub build: (u8, u8, u8),
}

pub fn parse_legacy(ret: &[u8]) -> Option<Legacy> {
    (ret.len() == 10 && ret[0] == 0 && ret[1] == 0x37).then(|| Legacy {
        hw_variant: ret[2],
        hw_revision: ret[3],
        fw_variant: ret[4],
        fw_revision: ret[5],
        build: (ret[6], ret[7], ret[8]),
    })
}

/// The TLV version answer (AX210 and newer).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tlv {
    pub cnvi_top: u32,
    pub cnvr_top: u32,
    pub cnvi_bt: u32,
    pub img_type: u8,
    pub sbe_type: u8,
    /// Build number, week and year of the firmware the chip has or wants.
    pub min_fw: (u8, u8, u8),
    pub fw_id: String,
}

pub fn parse_tlv(ret: &[u8]) -> Option<Tlv> {
    if ret.first() != Some(&0) {
        return None;
    }
    let mut v = Tlv::default();
    let mut p = 1;
    while p < ret.len() {
        let (t, n) = (*ret.get(p)?, *ret.get(p + 1)? as usize);
        let val = ret.get(p + 2..p + 2 + n)?;
        let u32v = || le32(val, 0).unwrap_or(0);
        match t {
            0x10 => v.cnvi_top = u32v(),
            0x11 => v.cnvr_top = u32v(),
            0x12 => v.cnvi_bt = u32v(),
            0x1c if n >= 1 => v.img_type = val[0],
            0x1d if n >= 2 => v.min_fw = (v.min_fw.0, val[0], val[1]),
            0x1f if n >= 1 => v.min_fw.0 = val[0],
            0x2d if n >= 3 => v.min_fw = (val[0], val[1], val[2]),
            0x2f if n >= 1 => v.sbe_type = val[0],
            0x50 => v.fw_id = val.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect(),
            _ => {}
        }
        p += 2 + n;
    }
    Some(v)
}

pub fn hw_platform(cnvi_bt: u32) -> u8 {
    (cnvi_bt >> 8) as u8
}

pub fn hw_variant(cnvi_bt: u32) -> u8 {
    ((cnvi_bt >> 16) & 0x3f) as u8
}

/// The 16-bit name part of a CNVi or CNVr: type and step, byte-swapped.
fn top_name(top: u32) -> u16 {
    ((((top & 0xfff) << 4) | ((top >> 24) & 0xf)) as u16).swap_bytes()
}

/// `intel/ibt-<cnvi>-<cnvr>[-<fw id>|-iml].<suffix>`.
pub fn fw_name_tlv(v: &Tlv, suffix: &str) -> String {
    let (cnvi, cnvr) = (top_name(v.cnvi_top), top_name(v.cnvr_top));
    if hw_variant(v.cnvi_bt) >= 0x1e {
        if v.img_type == IMG_BOOTLOADER {
            return format!("intel/ibt-{cnvi:04x}-{cnvr:04x}-iml.{suffix}");
        }
        if !v.fw_id.is_empty() {
            return format!("intel/ibt-{cnvi:04x}-{cnvr:04x}-{}.{suffix}", v.fw_id);
        }
    }
    format!("intel/ibt-{cnvi:04x}-{cnvr:04x}.{suffix}")
}

/// The file of a legacy bootloader chip; `dev_revid` comes from the boot
/// parameters (0xFC0D).
pub fn fw_name_legacy(v: &Legacy, dev_revid: u16, suffix: &str) -> Option<String> {
    match v.hw_variant {
        0x0b | 0x0c => Some(format!("intel/ibt-{}-{dev_revid}.{suffix}", v.hw_variant)),
        0x11..=0x14 => Some(format!("intel/ibt-{}-{}-{}.{suffix}", v.hw_variant, v.hw_revision, v.fw_revision)),
        _ => None,
    }
}

/// The device revision in the boot parameters answer, and whether the
/// chip asks for the "limited CCE" loading (not supported, as in Linux).
pub fn boot_params(ret: &[u8]) -> Option<(u16, bool)> {
    (ret.first() == Some(&0)).then_some(())?;
    Some((le16(ret, 4)?, *ret.get(21)? != 0))
}

/// The HCI commands in a firmware's command buffer: (offset, opcode,
/// parameters).
fn commands(fw: &[u8], from: usize) -> impl Iterator<Item = (usize, u16, &[u8])> {
    let mut p = from;
    core::iter::from_fn(move || {
        let op = le16(fw, p)?;
        let n = *fw.get(p + 2)? as usize;
        let params = fw.get(p + 3..p + 3 + n)?;
        let at = p;
        p += 3 + n;
        Some((at, op, params))
    })
}

/// The boot address and the firmware version (build, week, year) the file
/// sets with Write Boot Params.
pub fn file_version(fw: &[u8]) -> Option<(u32, (u8, u8, u8))> {
    commands(fw, cmd_offset(fw)?)
        .find(|(_, op, p)| *op == OP_WRITE_BOOT_PARAMS && p.len() >= 7)
        .map(|(_, _, p)| (le32(p, 0).unwrap_or(0), (p[4], p[5], p[6])))
}

/// Where the command buffer starts: after the RSA header, after the RSA
/// and ECDSA headers, or after the hybrid header.
fn cmd_offset(fw: &[u8]) -> Option<usize> {
    match le32(fw, CSS_HEADER_OFFSET)? {
        RSA_HEADER_VER if fw.get(RSA_HEADER_LEN) == Some(&0x06) && le32(fw, RSA_HEADER_LEN + CSS_HEADER_OFFSET) == Some(ECDSA_HEADER_VER) => {
            Some(RSA_HEADER_LEN + ECDSA_HEADER_LEN)
        }
        RSA_HEADER_VER => Some(RSA_HEADER_LEN),
        HYBRID_HEADER_VER => Some(CMD_BUFFER_OFFSET),
        _ => None,
    }
}

/// One secure send: a fragment type and the bytes of the file it carries.
pub type Send = (u8, Range<usize>);

/// Splits the command buffer into data fragments (type 1) that end on a
/// 4-byte boundary, as the bootloader requires.
fn data_fragments(fw: &[u8], from: usize, out: &mut Vec<Send>) -> Result<(), &'static str> {
    let mut start = from;
    let mut p = from;
    while p < fw.len() {
        let n = *fw.get(p + 2).ok_or("command buffer cut short")? as usize;
        if p + 3 + n > fw.len() {
            return Err("command buffer cut short");
        }
        p += 3 + n;
        if (p - start).is_multiple_of(4) {
            out.push((1, start..p));
            start = p;
        }
    }
    if start != p {
        return Err("command buffer does not end on a 4-byte boundary");
    }
    Ok(())
}

/// What to send for a firmware file: headers (CSS 0, public key 3,
/// signature 2, LMS key 5, LMS signature 4), then the command buffer.
pub fn download_plan(fw: &[u8], hw_variant: u8, sbe_type: u8) -> Result<Vec<Send>, &'static str> {
    if fw.len() < RSA_HEADER_LEN {
        return Err("file too short");
    }
    let css = le32(fw, CSS_HEADER_OFFSET).unwrap_or(0);
    let mut out = Vec::new();
    let rsa = |out: &mut Vec<Send>| {
        out.push((0, 0..128));
        out.push((3, 128..384));
        out.push((2, 388..644));
    };
    if css == RSA_HEADER_VER && hw_variant <= 0x14 {
        if sbe_type != 0 {
            return Err("this chip only takes RSA signed firmware");
        }
        rsa(&mut out);
        data_fragments(fw, RSA_HEADER_LEN, &mut out)?;
    } else if css == RSA_HEADER_VER && hw_variant >= 0x17 {
        if fw.get(RSA_HEADER_LEN) != Some(&0x06) || le32(fw, RSA_HEADER_LEN + CSS_HEADER_OFFSET) != Some(ECDSA_HEADER_VER) {
            return Err("no ECDSA header after the RSA one");
        }
        match sbe_type {
            0 => rsa(&mut out),
            1 => {
                let e = RSA_HEADER_LEN;
                out.push((0, e..e + 128));
                out.push((3, e + 128..e + 224));
                out.push((2, e + 224..e + 320));
            }
            _ => return Err("unknown secure boot engine"),
        }
        data_fragments(fw, RSA_HEADER_LEN + ECDSA_HEADER_LEN, &mut out)?;
    } else if css == HYBRID_HEADER_VER && hw_variant >= 0x20 {
        if fw.len() < CMD_BUFFER_OFFSET {
            return Err("file too short");
        }
        out.push((0, 0..128));
        out.push((3, 128..224));
        out.push((2, 224..320));
        out.push((5, 320..372));
        out.push((4, 372..2116));
        data_fragments(fw, CMD_BUFFER_OFFSET, &mut out)?;
    } else {
        return Err("unknown CSS header version");
    }
    Ok(out)
}

/// The records of a `.ddc` file: length, id and value, each sent whole
/// with Write DDC.
pub fn ddc_records(ddc: &[u8]) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut p = 0;
    while p < ddc.len() {
        let n = ddc[p] as usize + 1;
        if n < 3 || p + n > ddc.len() {
            return None;
        }
        out.push(&ddc[p..p + n]);
        p += n;
    }
    Some(out)
}

/// The file a linux-firmware link points to, from the `LINKS` list
/// ("name -> file" per line; names without the `intel/` folder).
pub fn resolve_link<'a>(links: &'a str, name: &str) -> Option<&'a str> {
    let short = name.strip_prefix("intel/").unwrap_or(name);
    links.lines().find_map(|l| {
        let (a, b) = l.split_once(" -> ")?;
        (a.trim() == short).then(|| b.trim())
    })
}

/// The Intel Reset parameters that boot the loaded firmware.
pub fn reset_params(boot_addr: u32) -> [u8; 8] {
    let a = boot_addr.to_le_bytes();
    [0x00, 0x01, 0x00, 0x01, a[0], a[1], a[2], a[3]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_names() {
        // An AX201 in its bootloader.
        let l = parse_legacy(&[0, 0x37, 0x13, 0x00, 0x06, 0x04, 0x01, 0x02, 0x03, 0x00]).unwrap();
        assert_eq!(fw_name_legacy(&l, 0, "sfi").unwrap(), "intel/ibt-19-0-4.sfi");
        let l = Legacy { hw_variant: 0x0c, ..l };
        assert_eq!(fw_name_legacy(&l, 16, "ddc").unwrap(), "intel/ibt-12-16.ddc");
        assert_eq!(parse_legacy(&[0, 0x36, 0, 0, 0, 0, 0, 0, 0, 0]), None);

        // An AX210: CNVi and CNVr type 0x410, step 0 -> 0x4100 swapped.
        let mut r = vec![0u8];
        r.extend_from_slice(&[0x10, 4, 0x10, 0x04, 0, 0]);
        r.extend_from_slice(&[0x11, 4, 0x10, 0x04, 0, 0]);
        r.extend_from_slice(&[0x12, 4, 0x00, 0x37, 0x17, 0x00]);
        r.extend_from_slice(&[0x1c, 1, 1]);
        r.extend_from_slice(&[0x2f, 1, 0]);
        r.extend_from_slice(&[0x99, 2, 7, 7]);
        let v = parse_tlv(&r).unwrap();
        assert_eq!((hw_platform(v.cnvi_bt), hw_variant(v.cnvi_bt)), (0x37, 0x17));
        assert_eq!(fw_name_tlv(&v, "sfi"), "intel/ibt-0041-0041.sfi");
        // Newer chips: the IML first, then the firmware by its id.
        let mut w = Tlv { cnvi_bt: 0x1e3700, ..v.clone() };
        assert_eq!(fw_name_tlv(&w, "sfi"), "intel/ibt-0041-0041-iml.sfi");
        w.img_type = IMG_IML;
        w.fw_id = "usb".into();
        assert_eq!(fw_name_tlv(&w, "sfi"), "intel/ibt-0041-0041-usb.sfi");
        assert!(parse_tlv(&[0, 0x10, 9]).is_none());
    }

    fn file(css: u32, cmds: &[&[u8]]) -> Vec<u8> {
        let mut f = vec![0u8; RSA_HEADER_LEN];
        f[8..12].copy_from_slice(&css.to_le_bytes());
        for c in cmds {
            f.extend_from_slice(c);
        }
        f
    }

    #[test]
    fn plans() {
        // Write Boot Params (7 bytes + 3 = 10) and a 2-byte NOP pad (5):
        // 15 bytes do not end on a boundary; a 1-byte NOP (4) makes 19, the
        // next 1-byte NOP 23 ... use sizes that add up to 4-byte multiples.
        let wbp: &[u8] = &[0x0e, 0xfc, 7, 0x00, 0x08, 0x00, 0x00, 5, 30, 21];
        let nop: &[u8] = &[0x00, 0xfc, 3, 0, 0, 0]; // 6 bytes: 10 + 6 = 16
        let f = file(RSA_HEADER_VER, &[wbp, nop, &[0x01, 0xfc, 1, 9]]);
        assert_eq!(file_version(&f), Some((0x800, (5, 30, 21))));
        let plan = download_plan(&f, 0x13, 0).unwrap();
        assert_eq!(plan[..3], [(0, 0..128), (3, 128..384), (2, 388..644)]);
        assert_eq!(plan[3..], [(1, 644..660), (1, 660..664)]);
        assert!(download_plan(&f, 0x13, 1).is_err());
        // A buffer that does not end on a boundary.
        let bad = file(RSA_HEADER_VER, &[&[0x01, 0xfc, 2, 9, 9]]);
        assert!(download_plan(&bad, 0x13, 0).is_err());
        // ECDSA after RSA, for the AX210 with the ECDSA engine.
        let mut e = file(RSA_HEADER_VER, &[]);
        e.resize(RSA_HEADER_LEN + ECDSA_HEADER_LEN, 0);
        e[RSA_HEADER_LEN] = 6;
        e[RSA_HEADER_LEN + 8..RSA_HEADER_LEN + 12].copy_from_slice(&ECDSA_HEADER_VER.to_le_bytes());
        e.extend_from_slice(&[0x01, 0xfc, 1, 9]);
        let plan = download_plan(&e, 0x17, 1).unwrap();
        assert_eq!(plan[0], (0, 644..772));
        assert_eq!(plan[3], (1, 964..968));
    }

    #[test]
    fn ddc_and_links() {
        assert_eq!(ddc_records(&[2, 1, 0, 3, 5, 0, 7]).unwrap(), vec![&[2u8, 1, 0][..], &[3, 5, 0, 7][..]]);
        assert!(ddc_records(&[1, 1]).is_none());
        let links = "ibt-19-0-1.sfi -> ibt-19-0-4.sfi\nibt-19-0-1.ddc -> ibt-19-0-4.ddc\n";
        assert_eq!(resolve_link(links, "intel/ibt-19-0-1.ddc"), Some("ibt-19-0-4.ddc"));
        assert_eq!(resolve_link(links, "intel/ibt-20-1-3.sfi"), None);
        assert_eq!(boot_params(&[0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 0, 0, 0, 0, 0]), Some((16, false)));
        assert_eq!(reset_params(0x1234), [0, 1, 0, 1, 0x34, 0x12, 0, 0]);
    }
}
