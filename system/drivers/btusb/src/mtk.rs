//! MediaTek Bluetooth (MT7921, MT7922, MT7920, MT7902, MT7925): the
//! firmware file and the WMT commands that carry it, as Linux's `btmtk`
//! sends them. No hardware access here: the device side is in `mtk_dev.rs`.
//!
//! The controller answers WMT commands (HCI vendor command 0xFC6F) with an
//! event 0xE4 that only comes on the control endpoint. The firmware file
//! has a 32-byte header, a 64-byte global descriptor (section count at 12)
//! and a 64-byte map per section; a section with a download size is sent
//! as: one WMT "patch download" with 0 then the map's 52 bytes from offset
//! 12, then the data in pieces of at most 250 bytes flagged start, continue
//! and end.

use alloc::string::String;
use alloc::vec::Vec;

pub const OP_WMT: u16 = 0xFC6F;
pub const EV_WMT: u8 = 0xE4;

pub const WMT_PATCH_DWNLD: u8 = 0x01;
pub const WMT_FUNC_CTRL: u8 = 0x06;

pub const FLAG_START: u8 = 1;
pub const FLAG_CONTINUE: u8 = 2;
pub const FLAG_END: u8 = 3;

/// Registers read with the vendor request 0x63.
pub const REG_DEV_ID_7663: u32 = 0x8000_0008;
pub const REG_DEV_ID: u32 = 0x7001_0200;
pub const REG_FW_VERSION: u32 = 0x8002_1004;
pub const REG_FW_FLAVOR: u32 = 0x7001_0020;
/// The endpoint reset option, written once the firmware runs.
pub const REG_EP_RST_OPT: u32 = 0x7401_1890;
pub const EP_RST_IN_OUT_OPT: u32 = 0x0001_0001;

const HEADER: usize = 32;
const GLOBAL: usize = 64;
const MAP: usize = 64;
const MAP_COMMON: usize = 12;
const MAP_SEND: usize = 52;
pub const PIECE: usize = 250;

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The chips this driver knows: their name.
pub fn chip_name(dev_id: u32) -> Option<&'static str> {
    Some(match dev_id & 0xffff {
        0x7961 => "MT7921",
        0x7922 => "MT7922",
        0x7902 => "MT7902",
        0x7925 => "MT7925",
        _ => return None,
    })
}

/// The firmware file of a chip, as `btmtk_fw_get_filename`.
pub fn fw_name(dev_id: u32, fw_ver: u32, flavor: bool) -> String {
    let id = dev_id & 0xffff;
    let v = (fw_ver & 0xff) + 1;
    match id {
        0x7925 => alloc::format!("mediatek/mt7925/BT_RAM_CODE_MT7925_1_{v:x}_hdr.bin"),
        0x7961 if flavor => alloc::format!("mediatek/BT_RAM_CODE_MT7961_1a_{v:x}_hdr.bin"),
        _ => alloc::format!("mediatek/BT_RAM_CODE_MT{id:04x}_1_{v:x}_hdr.bin"),
    }
}

/// The build time in the file's header (`YYYYMMDDhhmmss`).
pub fn build_time(fw: &[u8]) -> Option<&str> {
    let t = fw.get(..16)?;
    let n = t.iter().position(|&b| b == 0).unwrap_or(16);
    core::str::from_utf8(&t[..n]).ok()
}

/// One section to download: what goes in the first command, and the data.
#[derive(Debug, PartialEq, Eq)]
pub struct Section {
    pub map: [u8; MAP_SEND],
    pub offset: usize,
    pub size: usize,
}

/// The sections of a firmware file that have something to download.
/// None if the file is not laid out as it says.
pub fn sections(fw: &[u8]) -> Option<Vec<Section>> {
    let n = le32(fw, HEADER + 12)? as usize;
    if n == 0 || n > 64 || fw.len() < HEADER + GLOBAL + MAP * n {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..n {
        let m = HEADER + GLOBAL + MAP * i;
        let offset = le32(fw, m + 4)? as usize;
        let size = le32(fw, m + MAP_COMMON + 4)? as usize;
        if size == 0 {
            continue;
        }
        if offset > fw.len() || size > fw.len() - offset {
            return None;
        }
        let mut map = [0u8; MAP_SEND];
        map.copy_from_slice(&fw[m + MAP_COMMON..m + MAP_COMMON + MAP_SEND]);
        out.push(Section { map, offset, size });
    }
    Some(out)
}

/// A WMT command: the parameters of HCI command 0xFC6F.
pub fn wmt(op: u8, flag: u8, data: &[u8]) -> Vec<u8> {
    let mut c = Vec::with_capacity(5 + data.len());
    c.push(1); // to the controller
    c.push(op);
    c.extend_from_slice(&(data.len() as u16 + 1).to_le_bytes());
    c.push(flag);
    c.extend_from_slice(data);
    c
}

/// The first command of a section.
pub fn section_start(s: &Section) -> Vec<u8> {
    let mut d = Vec::with_capacity(1 + MAP_SEND);
    d.push(0); // legacy download mode
    d.extend_from_slice(&s.map);
    wmt(WMT_PATCH_DWNLD, 0, &d)
}

/// The pieces of a section's data, with their flag.
pub fn pieces(s: &Section) -> Vec<(u8, core::ops::Range<usize>)> {
    let mut out = Vec::new();
    let mut at = s.offset;
    let end = s.offset + s.size;
    while at < end {
        let n = PIECE.min(end - at);
        let flag = if at == s.offset {
            FLAG_START
        } else if at + n == end {
            FLAG_END
        } else {
            FLAG_CONTINUE
        };
        out.push((flag, at..at + n));
        at += n;
    }
    out
}

/// A WMT event (`E4 len 02 op dlen dlen flag ...`): its operation and flag.
pub fn parse_event(ev: &[u8]) -> Option<(u8, u8)> {
    if ev.len() < 7 || ev[0] != EV_WMT || ev[2] != 2 {
        return None;
    }
    Some((ev[3], ev[6]))
}

/// What a "patch download" answer says (flag): 2 already there (or
/// done), 1 another one is loading it, 0 go on.
pub const PATCH_DONE: u8 = 2;
pub const PATCH_PROGRESS: u8 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(fw_name(0x7961, 1, false), "mediatek/BT_RAM_CODE_MT7961_1_2_hdr.bin");
        assert_eq!(fw_name(0x7961, 1, true), "mediatek/BT_RAM_CODE_MT7961_1a_2_hdr.bin");
        assert_eq!(fw_name(0x7922, 0, false), "mediatek/BT_RAM_CODE_MT7922_1_1_hdr.bin");
        assert_eq!(fw_name(0x0001_7925, 0, false), "mediatek/mt7925/BT_RAM_CODE_MT7925_1_1_hdr.bin");
        assert_eq!(chip_name(0x7922), Some("MT7922"));
        assert_eq!(chip_name(0x7668), None);
    }

    fn file(secs: &[(u32, u32)]) -> Vec<u8> {
        let mut f = alloc::vec![0u8; HEADER + GLOBAL + MAP * secs.len()];
        f[..14].copy_from_slice(b"20261202143719");
        f[HEADER + 12..HEADER + 16].copy_from_slice(&(secs.len() as u32).to_le_bytes());
        for (i, &(off, size)) in secs.iter().enumerate() {
            let m = HEADER + GLOBAL + MAP * i;
            f[m + 4..m + 8].copy_from_slice(&off.to_le_bytes());
            f[m + 8..m + 12].copy_from_slice(&size.to_le_bytes());
            f[m + 12..m + 16].copy_from_slice(&0x900000u32.to_le_bytes());
            f[m + 16..m + 20].copy_from_slice(&size.to_le_bytes());
        }
        f.resize(f.len() + 600, 0xAB);
        f
    }

    #[test]
    fn layout() {
        let f = file(&[(224, 501), (725, 0), (725, 99)]);
        assert_eq!(build_time(&f), Some("20261202143719"));
        let s = sections(&f).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].offset, s[0].size), (224, 501));
        assert_eq!(&s[0].map[..4], &0x900000u32.to_le_bytes());
        let p = pieces(&s[0]);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0], (FLAG_START, 224..474));
        assert_eq!(p[1], (FLAG_CONTINUE, 474..724));
        assert_eq!(p[2], (FLAG_END, 724..725));
        let c = section_start(&s[0]);
        assert_eq!(&c[..6], &[1, 1, 54, 0, 0, 0]);
        assert_eq!(c.len(), 5 + 53);
        // Truncated: refused.
        assert!(sections(&f[..700]).is_none());
        assert_eq!(parse_event(&[0xE4, 5, 2, 1, 1, 0, 2]), Some((1, 2)));
        assert_eq!(parse_event(&[0x0E, 5, 2, 1, 1, 0, 2]), None);
    }
}
