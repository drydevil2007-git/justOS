//! The baseband and radio tables in the firmware file's elements, and the
//! conditional format they are written in: a table starts with
//! "headlines" (one per board variant: RFE type and chip cut), then its
//! entries sit between IF/ELIF/ELSE/END markers that say which variant they
//! are for. [`select`] keeps the entries of this card's variant, in order.
//!
//! The format follows the Linux rtw89 driver (phy.c rtw89_phy_init_reg and
//! its headline helpers, fw.c rtw89_build_phy_tbl_from_elm, fw.h),
//! Copyright(c) 2019-2022 Realtek Corporation, used under BSD-3-Clause;
//! written again in Rust, no code copied.

use alloc::vec::Vec;

/// Element ids (RTW89_FW_ELEMENT_ID_*).
pub const ELM_BB_REG: u32 = 2;
pub const ELM_BB_GAIN: u32 = 3;
pub const ELM_RADIO_A: u32 = 4;
pub const ELM_RADIO_B: u32 = 5;
pub const ELM_RF_NCTL: u32 = 8;

/// A table out of an element: which radio path it is for (radio tables
/// only), the "aid" it is restricted to (0 for every chip variant), and its
/// (address, value) pairs.
pub struct Table {
    pub path: u8,
    pub aid: u16,
    pub regs: Vec<(u32, u32)>,
}

/// The table of an element whose body (after its 32-byte header) starts at
/// `offset` in `file` and is `size` bytes long.
pub fn table(file: &[u8], offset: usize, size: usize) -> Option<Table> {
    if offset < 32 || file.len() < offset + size {
        return None;
    }
    let hdr = &file[offset - 32..offset];
    let aid = u16::from_le_bytes([hdr[12], hdr[13]]);
    let path = hdr[24];
    let regs = file[offset..offset + size]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| (u32::from_le_bytes([c[0], c[1], c[2], c[3]]), u32::from_le_bytes([c[4], c[5], c[6], c[7]])))
        .collect();
    Some(Table { path, aid, regs })
}

/// The tables of a chip whose firmware file carries none (the 8852A):
/// rtw89's C tables turned into a blob, "R52T", the number of tables, then
/// for each its element id, radio path and entry count, then its
/// (address, value) pairs; little-endian 32-bit words throughout.
pub fn blob_tables(blob: &[u8]) -> Vec<(u32, Table)> {
    let w = |i: usize| blob.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let mut out = Vec::new();
    if blob.get(..4) != Some(b"R52T") {
        return out;
    }
    let Some(n) = w(4) else { return out };
    let mut at = 8;
    for _ in 0..n {
        let (Some(id), Some(path), Some(count)) = (w(at), w(at + 4), w(at + 8)) else { break };
        at += 12;
        let len = count as usize * 8;
        let Some(body) = blob.get(at..at + len) else { break };
        let regs = body
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| (u32::from_le_bytes([c[0], c[1], c[2], c[3]]), u32::from_le_bytes([c[4], c[5], c[6], c[7]])))
            .collect();
        out.push((id, Table { path: path as u8, aid: 0, regs }));
        at += len;
    }
    out
}

const COND_IF: u32 = 0x8;
const COND_ELIF: u32 = 0x9;
const COND_ELSE: u32 = 0xA;
const COND_END: u32 = 0xB;
const COND_CHECK: u32 = 0x4;
const HEADLINE: u32 = 0xF;
const DONT_CARE: u32 = 0xFF;

fn cond(addr: u32) -> u32 {
    addr >> 28
}

fn rfe_of(t: u32) -> u32 {
    (t >> 16) & 0xFF
}

fn cv_of(t: u32) -> u32 {
    t & 0xFF
}

/// The headline that fits the board (rtw89_phy_sel_headline): the exact
/// RFE type and cut; else that RFE type for any cut; else that RFE type
/// at its highest cut; else any RFE type at the highest cut.
fn headline(heads: &[(u32, u32)], rfe: u8, cv: u8) -> Option<u32> {
    let targets: Vec<u32> = heads.iter().map(|&(a, _)| a & 0x0FFF_FFFF).collect();
    let (rfe, cv) = (rfe as u32, cv as u32);
    let want = rfe << 16 | cv;
    if let Some(&t) = targets.iter().find(|&&t| t == want) {
        return Some(t);
    }
    if let Some(&t) = targets.iter().find(|&&t| t == (rfe << 16 | DONT_CARE)) {
        return Some(t);
    }
    if let Some(&t) = targets.iter().filter(|&&t| rfe_of(t) == rfe).max_by_key(|&&t| cv_of(t)) {
        return Some(t);
    }
    targets.iter().filter(|&&t| rfe_of(t) == DONT_CARE).max_by_key(|&&t| cv_of(t)).copied()
}

/// The entries of `regs` meant for a board with RFE type `rfe` and chip
/// cut `cv`, in table order, markers and headlines left out. Err when no
/// headline fits.
pub fn select(regs: &[(u32, u32)], rfe: u8, cv: u8) -> Result<Vec<(u32, u32)>, &'static str> {
    let nheads = regs.iter().take_while(|&&(a, _)| cond(a) == HEADLINE).count();
    let cfg = if nheads > 0 { headline(&regs[..nheads], rfe, cv).ok_or("no headline fits the RFE type and cut")? } else { 0 };
    let mut out = Vec::with_capacity(regs.len());
    let mut matched = true;
    let mut found = false;
    let mut target = 0;
    for &(a, d) in &regs[nheads..] {
        match cond(a) {
            COND_IF | COND_ELIF => target = a & 0x0FFF_FFFF,
            COND_ELSE => {
                matched = false;
                if !found {
                    return Err("an ELSE with no branch taken");
                }
            }
            COND_END => {
                matched = true;
                found = false;
            }
            COND_CHECK => {
                if found {
                    matched = false;
                } else {
                    matched = target == cfg;
                    found = matched;
                }
            }
            _ => {
                if matched {
                    out.push((a, d));
                }
            }
        }
    }
    Ok(out)
}

/// What a baseband table entry asks for (rtw89_phy_config_bb_reg).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BbOp {
    /// A pause of so many microseconds.
    Delay(u32),
    /// Nothing ("0xBABECAFE").
    Skip,
    /// The value into the register at this offset from the baseband's base.
    Write(u32, u32),
}

pub fn bb_op(addr: u32, data: u32) -> BbOp {
    match addr {
        0xFE => BbOp::Delay(50_000),
        0xFD => BbOp::Delay(5_000),
        0xFC => BbOp::Delay(1_000),
        0xFB => BbOp::Delay(50),
        0xFA => BbOp::Delay(5),
        0xF9 => BbOp::Delay(1),
        _ if data == 0xBABE_CAFE => BbOp::Skip,
        _ => BbOp::Write(addr, data),
    }
}

/// The 2.4 GHz CCK detection thresholds per channel 1-14
/// (rtw8852bx_ctrl_sco_cck): Barker, then CCK.
pub const SCO_BARKER: [u32; 14] =
    [0x1cfea, 0x1d0e1, 0x1d1d7, 0x1d2cd, 0x1d3c3, 0x1d4b9, 0x1d5b0, 0x1d6a6, 0x1d79c, 0x1d892, 0x1d988, 0x1da7f, 0x1db75, 0x1ddc4];
pub const SCO_CCK: [u32; 14] =
    [0x27de3, 0x27f35, 0x28088, 0x281da, 0x2832d, 0x2847f, 0x285d2, 0x28724, 0x28877, 0x289c9, 0x28b1c, 0x28c6e, 0x28dc1, 0x290ed];

/// The carrier frequency compensation for a centre channel
/// (rtw8852bx_sco_mapping).
pub fn sco_mapping(ch: u8) -> u32 {
    match ch {
        1 => 109,
        2..=6 => 108,
        7..=10 => 107,
        11..=14 => 106,
        36 | 38 => 51,
        40..=58 => 50,
        60..=64 => 49,
        100 | 102 => 48,
        104..=126 => 47,
        128..=151 => 46,
        153..=177 => 45,
        _ => 0,
    }
}

/// The radio's channel register (RF 0x18) for a 20 MHz channel
/// (rtw8852b _ch_setting then _bw_setting): channel number, band bits for
/// 5 GHz, the 20 MHz width, the BW2 bit, the lock bits cleared.
pub fn rf18(old: u32, ch: u8) -> u32 {
    let mut v = old & 0xFFFFF;
    v &= !(0x3 << 16 | 1 << 15 | 1 << 14 | 1 << 13 | 0x3 << 8 | 0xFF);
    v |= ch as u32;
    if ch > 14 {
        v |= 1 << 16 | 1 << 8;
    }
    v &= !(0x3 << 10 | 1 << 12);
    v |= 3 << 10 | 1 << 12;
    v
}

/// The channel index the baseband wants (rtw89_encode_chan_idx): a base
/// in bits 7:4 (0 for 2.4 GHz; 2-5 for the 5 GHz groups starting at 36,
/// 100, 132, 149) and the offset from it in bits 3:0 (the channel itself
/// at 2.4 GHz, half the distance at 5 GHz).
pub fn chan_idx(ch: u8) -> u32 {
    if ch <= 14 {
        return ch as u32;
    }
    const BASES: [(u32, u8); 4] = [(2, 36), (3, 100), (4, 132), (5, 149)];
    let Some(&(idx, first)) = BASES.iter().rev().find(|&&(_, f)| ch >= f) else { return 0 };
    idx << 4 | (((ch - first) as u32 >> 1) & 0xF)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IF: u32 = 0x8000_0000;
    const ELIF: u32 = 0x9000_0000;
    const ELSE: u32 = 0xA000_0000;
    const END: u32 = 0xB000_0000;
    const CHECK: u32 = 0x4000_0000;
    const HEAD: u32 = 0xF000_0000;

    fn tbl() -> Vec<(u32, u32)> {
        alloc::vec![
            (HEAD | 1 << 16 | 0, 0),
            (HEAD | 1 << 16 | 1, 0),
            (HEAD | 0xFF << 16 | 2, 0),
            (0x100, 1),
            (IF | 1 << 16 | 1, 0),
            (CHECK, 0),
            (0x200, 2),
            (ELIF | 0xFF << 16 | 2, 0),
            (CHECK, 0),
            (0x200, 3),
            (ELSE, 0),
            (0x200, 4),
            (END, 0),
            (0x300, 5),
        ]
    }

    #[test]
    fn picks_branch() {
        let t = tbl();
        assert_eq!(select(&t, 1, 1).unwrap(), alloc::vec![(0x100, 1), (0x200, 2), (0x300, 5)]);
        // RFE 1, cut 0: headline 1/0 exists but the IF wants 1/1 and the
        // ELIF 0xFF/2: no branch; the ELSE is only taken after one matched,
        // so nothing in between is written (rtw89 stops with an error).
        assert!(select(&t, 1, 0).is_err());
        // RFE 7 has no headline of its own: the highest cut of "any".
        assert_eq!(select(&t, 7, 0).unwrap(), alloc::vec![(0x100, 1), (0x200, 3), (0x300, 5)]);
    }

    #[test]
    fn headlines() {
        let h = [(HEAD | 2 << 16 | 0, 0), (HEAD | 2 << 16 | 3, 0), (HEAD | 5 << 16 | 0xFF, 0)];
        assert_eq!(headline(&h, 2, 0), Some(2 << 16));
        assert_eq!(headline(&h, 2, 1), Some(2 << 16 | 3));
        assert_eq!(headline(&h, 5, 1), Some(5 << 16 | 0xFF));
        assert_eq!(headline(&h, 9, 1), None);
        assert_eq!(select(&[(0x10, 1)], 3, 3).unwrap(), alloc::vec![(0x10, 1)]);
    }

    #[test]
    fn bb_ops() {
        assert_eq!(bb_op(0xFE, 0), BbOp::Delay(50_000));
        assert_eq!(bb_op(0xF9, 0), BbOp::Delay(1));
        assert_eq!(bb_op(0x804, 0xBABECAFE), BbOp::Skip);
        assert_eq!(bb_op(0x804, 7), BbOp::Write(0x804, 7));
    }

    #[test]
    fn channels() {
        assert_eq!(rf18(0, 6), 6 | 3 << 10 | 1 << 12);
        assert_eq!(rf18(0xFFFFF, 36), 0xC0000 | 1 << 16 | 1 << 8 | 3 << 10 | 1 << 12 | 36);
        assert_eq!(sco_mapping(1), 109);
        assert_eq!(sco_mapping(149), 46);
        assert_eq!(chan_idx(11), 11);
        assert_eq!(chan_idx(36), 2 << 4);
        assert_eq!(chan_idx(40), 2 << 4 | 2);
        assert_eq!(chan_idx(140), 4 << 4 | 4);
        assert_eq!(chan_idx(165), 5 << 4 | 8);
    }

    #[test]
    fn rtl8852a_tables() {
        let blob = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/firmware/rtw8852a_tables.bin")).unwrap();
        let t = blob_tables(&blob);
        let ids: Vec<u32> = t.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [ELM_BB_REG, ELM_RADIO_A, ELM_RADIO_B, ELM_RF_NCTL]);
        assert_eq!(t[2].1.path, 1);
        assert_eq!(t[0].1.regs.len(), 1267);
        // RFE types the 8852A's radio headlines name, cuts B and C.
        for (_, tbl) in &t {
            for rfe in [1, 2, 3, 0x25, 0x26, 0x32, 0x36] {
                for cv in [1, 2] {
                    let s = select(&tbl.regs, rfe, cv).unwrap();
                    assert!(!s.is_empty() && s.len() < tbl.regs.len() + 1);
                }
            }
        }
        assert!(blob_tables(b"nope").is_empty());
    }

    #[test]
    fn real_tables() {
        let file = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/firmware/rtw8852b_fw-2.bin")).unwrap();
        let mut seen = 0;
        for e in crate::elements(&file) {
            if ![ELM_BB_REG, ELM_RADIO_A, ELM_RADIO_B, ELM_RF_NCTL].contains(&e.id) {
                continue;
            }
            let t = table(&file, e.offset, e.size).unwrap();
            assert!(!t.regs.is_empty());
            // RFE type 1 (the usual laptop card), cut B and C.
            for cv in [1, 2] {
                let s = select(&t.regs, 1, cv).unwrap();
                assert!(!s.is_empty() && s.len() <= t.regs.len());
            }
            if e.id == ELM_RADIO_B {
                assert_eq!(t.path, 1);
            }
            seen += 1;
        }
        assert!(seen >= 4, "BB, radio A and B, NCTL tables in the firmware file");
    }
}
